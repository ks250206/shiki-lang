# Phase 12：外部ベンチマークでの Stage 2 Native Core

[English](phase-12.md)

[Phase 12](https://github.com/ks250206/shiki-lang/issues/567) の最終計測です（#580、2026-12-22 実施）。全 12 プログラムが、`--pipeline auto` と `--pipeline core` のどちらでも Stage 2 Native Core でビルド・実行できます。

- Phase 12 開始直前のコミットと比べ、9 プログラムの実行時間が短くなり、SciMark の MFLOPS は 2.7 倍になりました。K-Nucleotide は 3%、PiDigits は 2.3 倍に延びました。
- 数値目標のうち、第1目標は K-Nucleotide を除いて達成しました。第2目標の多くと、CPython・Go に対する相対目標は未達です。
- LangArena の大きい入力（`run.js`）では、50 項目中 25 項目で Core が速い一方、合計は 1,666 秒から 2,374 秒に増えました。差の大半は CSV と JSON です。

## 計測環境

| 項目 | 値 |
|---|---|
| マシン | Apple M4 Max、14 コア、36 GB |
| OS | macOS 27.2.1（26B131） |
| Shiki | `093331c3`、release ビルド。Stage 2 の SHA-256 は `92d1eef7fdfc…` |
| 変更前 | `ece3ba4`（2026-12-21）、release ビルド、既定の経路 |
| ツールチェーン | rustc 1.100.0、Apple clang 21.0.0 |
| 比較対象 | Go 1.27.5、CPython 3.14.0 |
| その他 | Z3 5.5.0、wrk 4.2.0 |
| プログラム | [benchmarks-shiki `5c9e6c6`](https://github.com/ks250206/benchmarks-shiki/tree/5c9e6c6)、[LangArena `d16f6f6`](https://github.com/kostya/LangArena/tree/d16f6f6)。どちらも無変更 |

各プログラムを 1 回ウォームアップしてから 5 回計測し、実装の順序を 1 回ごとに逆にしました。表は中央値で、括弧内は最小値と最大値です。コンパイル時間は含みません。計測したすべての出力を期待値と照合しました。`SHIKI_DATA_THREADS=2` を設定しています。

列の意味は次のとおりです。

- **Core**：このリビジョンの `--pipeline core`
- **同梱実行系**：このリビジョンの `--pipeline legacy`。インタプリタを同梱します
- **変更前**：`ece3ba4`。12 プログラムすべてが同梱インタプリタに切り替わっていました（`legacy_fallback`、理由は `core_unsupported`）

計測中も、ほかのセッションとセキュリティソフトが動いていました。外部プログラムの計測前後で、1 分間の平均負荷は 3.4 と 5.2 でした。

## 再現手順

```sh
cargo build --release --locked -p shiki-cli
python3 scripts/selfhost_bootstrap.py --release --keep-stage2-standalone target/selfhost-bootstrap/standalone
export SHIKI_STAGE2_BIN=$PWD/target/selfhost-bootstrap/standalone/stage2 SHIKI_DATA_THREADS=2

# 経路と出力、失敗時のメッセージ、実行時間の順
python3 scripts/bench_external.py --external EXTERNAL --check
python3 scripts/bench_external.py --external EXTERNAL --diagnostics
python3 scripts/bench_external.py --external EXTERNAL --langarena LANGARENA \
  --baseline-cli BEFORE/target/release/shiki --stage0 --warmup 1 --iterations 5 --json report.json

# run.js の 1 項目。task.js はその項目だけを入れた JSON 配列で、policy.json と同じ場所に置く
target/release/shiki build benchmarks/langarena/main.shiki --target native --pipeline core -o langarena
(cd benchmarks/langarena && ../../langarena --policy policy.json -- task.js)

# Web。先に EXTERNAL/techempower で `python3 seed.py` を実行する
python3 scripts/bench_web.py --external EXTERNAL --wrk wrk --rounds 5 --duration 2 --json web.json \
  --server "shiki=$PWD/target/release/shiki run server.shiki --policy policy.json" \
  --server "baseline=BEFORE/target/release/shiki run server.shiki --policy policy.json" \
  --server "go=PATH/TO/techserver" --server "python=python3 -B python/server.py"
```

## 実行時間

起動を含むプロセス全体の時間です。単位はミリ秒です。

| プログラム | Core | 同梱実行系 | 変更前 | Go | CPython |
|---|---:|---:|---:|---:|---:|
| LangArena | 1,212 (1,200–1,225) | 1,438 (1,423–1,445) | 1,436 (1,418–1,450) | 91.2 (89.1–95.4) | 987 (955–992) |
| Wasm Micro | 154 (152–157) | 502 (500–505) | 505 (500–510) | 33.9 (32.8–35.8) | 979 (972–991) |
| SciMark | 13,564 (13,416–13,708) | 13,176 (13,088–13,485) | 13,192 (13,017–13,307) | 13,084 (11,345–15,105) | 14,846 (14,835–14,901) |
| Julia Micro | 218 (217–219) | 743 (741–755) | 718 (717–724) | 52.3 (51.6–54.8) | 1,932 (1,913–1,935) |
| ADBench | 28.4 (27.6–30.0) | 56.7 (55.8–60.1) | 55.5 (54.9–56.8) | 9.3 (8.2–10.9) | 82.4 (80.5–86.0) |
| PiDigits | 4,951 (4,911–5,097) | 2,139 (2,111–2,178) | 2,144 (2,118–2,200) | 892 (850–928) | 4,614 (4,538–4,671) |
| FASTA | 48.1 (47.7–49.0) | 66.1 (65.6–71.1) | 67.6 (65.3–69.6) | 12.2 (11.7–12.5) | 75.3 (71.2–76.8) |
| Reverse-Complement | 81.1 (80.5–82.4) | 85.9 (85.1–86.5) | 86.9 (86.4–87.9) | 11.4 (11.0–12.7) | 73.8 (72.6–76.9) |
| K-Nucleotide | 562 (554–581) | 547 (542–549) | 546 (542–568) | 28.4 (26.1–28.6) | 119 (116–122) |
| Regex-Redux | 31.9 (30.9–32.4) | 44.0 (42.2–44.4) | 44.8 (43.8–46.0) | 92.2 (90.3–95.8) | 85.7 (77.5–91.1) |
| DB Benchmark (1M) | 857 (856–875) | 2,418 (2,387–2,442) | 2,427 (2,404–2,501) | 204 (194–210) | 1,529 (1,481–1,538) |
| 1BRC (100k) | 131 (129–133) | 71.9 (70.7–77.2) | 670 (663–677) | 11.2 (11.0–12.5) | 46.0 (44.4–48.4) |

1BRC だけは同梱実行系が Core より速くなっています。Phase 12 では、この処理についてインタプリタも高速化したためです（#581）。

SciMark は一定時間実行するプログラムなので、MFLOPS で比べてください。

| | Core | 同梱実行系 | 変更前 | Go | CPython |
|---|---:|---:|---:|---:|---:|
| MFLOPS | 359.9 (357.2–365.7) | 133.2 (130.6–133.8) | 132.8 (131.2–134.4) | 3,753.2 (3,638.1–3,787.1) | 71.3 (70.5–71.7) |

arm64 の Go は `x*y+z` を 1 命令にまとめることがあり、SciMark と Julia Micro が検査する末尾の桁が変わります。そのため Go は `-gcflags=all=-d=fmahash=n` を付けてビルドしました。そのため、既定のビルドより遅くなる可能性があります。

## 経路とメモリー

`=` は `auto` と `core` の実行ファイルが同一で、計測を 1 回にまとめたことを示します。残り 3 つは別々に計測しました。

| プログラム | `auto` の経路 | `core` の経路 | `auto` の実行時間（ms） | 最大 RSS（MiB）：Core / 変更前 / Go / CPython |
|---|---|---|---:|---:|
| LangArena | stage2 `core` | stage2 `core` | 1,211 (1,199–1,260) | 14 / 38 / 16 / 44 |
| Wasm Micro | stage2 `core` | stage2 `core` | = | 6 / 27 / 6 / 31 |
| SciMark | stage2 `core` | stage2 `core` | = | 3 / 21 / 11 / 19 |
| Julia Micro | stage2 `core` | stage2 `core` | = | 4 / 14 / 11 / 21 |
| ADBench | stage2 `core` | stage2 `core` | = | 4 / 14 / 13 / 23 |
| PiDigits | stage2 `core` | stage2 `core` | 4,993 (4,888–5,073) | 9 / 18 / 12 / 21 |
| FASTA | stage2 `core` | stage2 `core` | = | 4 / 18 / 5 / 19 |
| Reverse-Complement | stage2 `core` | stage2 `core` | = | 10 / 24 / 9 / 22 |
| K-Nucleotide | stage2 `core` | stage2 `core` | = | 45 / 56 / 18 / 44 |
| Regex-Redux | stage2 `core` | stage2 `core` | 32.1 (31.9–35.9) | 6 / 18 / 10 / 21 |
| DB Benchmark (1M) | stage2 `core` | stage2 `core` | = | 568 / 411 / 305 / 423 |
| 1BRC (100k) | stage2 `core` | stage2 `core` | = | 4 / 18 / 6 / 17 |

## LangArena

ランナー自身の計測値で、起動と入力の準備を含みません。`test.js` の 50 項目の合計（秒）は次のとおりです。

| | Core | 同梱実行系 | 変更前 | Go | CPython |
|---|---:|---:|---:|---:|---:|
| 合計 | 0.744 (0.738–0.756) | 0.605 (0.600–0.609) | 0.609 (0.600–0.616) | 0.033 (0.032–0.035) | 0.460 (0.454–0.465) |

この値では Core は変更前より 22% 遅くなっています。それでもプロセス全体が速いのは、60 MB の同梱インタプリタを起動しないためです。

次の表の `test.js` は、上と同じ 5 回の計測値で、単位はミリ秒です。ランナーは整数のミリ秒で出力するため、0 は約 0.5 ミリ秒未満を表します。`run.js` は各項目 **1 回だけ** の計測で、単位は秒です。項目ごとに別プロセスとし、3 つずつ並行して実行したため、小さな差は誤差と考えてください。CPython の `run.js` は計測していません。チェックサムはすべて一致しました。比は Core ÷ 変更前です。

| 項目 | `test.js` Core | 変更前 | Go | CPython | `run.js` Core | 変更前 | Go | 比 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Binarytrees::Obj | 0 (0–0) | 0 | 0 | 0 | 11.46 | 28.02 | 0.65 | 0.41 |
| Binarytrees::Arena | 0 (0–0) | 0 | 0 | 0 | 18.69 | 34.82 | 0.21 | 0.54 |
| Brainfuck::Array | 1 (1–1) | 0 | 0 | 0 | 14.83 | 30.32 | 1.21 | 0.49 |
| Brainfuck::Recursion | 1 (1–1) | 0 | 0 | 0 | 76.90 | 130.49 | 1.07 | 0.59 |
| Matmul::Single | 1 (1–1) | 2 | 0 | 4 | 5.42 | 58.85 | 4.99 | 0.09 |
| Matmul::T4 | 1 (1–1) | 1 | 0 | 5 | 5.37 | 16.13 | 1.44 | 0.33 |
| Matmul::T8 | 1 (1–1) | 1 | 0 | 5 | 6.37 | 9.90 | 0.99 | 0.64 |
| Matmul::T16 | 1 (1–1) | 1 | 0 | 6 | 6.97 | 8.41 | 0.92 | 0.83 |
| Base64::Encode | 24 (24–25) | 8 | 0 | 1 | 15.44 | 1.64 | 1.04 | 9.40 |
| Base64::Decode | 18 (17–18) | 9 | 0 | 1 | 0.73 | 0.52 | 0.71 | 1.41 |
| Json::Generate | 0 (0–0) | 0 | 0 | 0 | 22.99 | 0.63 | 0.93 | 36.49 |
| Json::ParseDom | 2 (2–3) | 0 | 0 | 0 | 80.13 | 6.68 | 0.65 | 12.00 |
| Json::ParseMapping | 3 (3–3) | 0 | 0 | 0 | 202.41 | 1.48 | 0.96 | 136.85 |
| CSV::Parse | 2 (2–2) | 0 | 0 | 0 | 364.04 | 15.09 | 1.59 | 24.12 |
| Etc::Sieve | 0 (0–0) | 0 | 0 | 0 | 28.57 | 21.55 | 1.06 | 1.33 |
| Etc::TextRaytracer | 36 (36–39) | 62 | 0 | 46 | 77.94 | 137.46 | 0.73 | 0.57 |
| Etc::NeuralNet | 218 (217–230) | 116 | 1 | 43 | 190.59 | 102.42 | 0.94 | 1.86 |
| Etc::CacheSimulation | 19 (19–19) | 11 | 0 | 1 | 98.64 | 29.97 | 0.81 | 3.29 |
| Etc::GameOfLife | 0 (0–0) | 0 | 0 | 0 | 44.23 | 36.24 | 0.52 | 1.22 |
| Etc::Words | 2 (2–2) | 1 | 0 | 0 | 28.59 | 7.97 | 0.76 | 3.59 |
| Etc::LogParser | 2 (2–2) | 0 | 0 | 0 | 1.95 | 1.10 | 1.06 | 1.77 |
| Template::Regex | 0 (0–0) | 0 | 0 | 0 | 28.93 | 8.96 | 6.83 | 3.23 |
| Template::Parse | 2 (2–2) | 1 | 0 | 0 | 179.34 | 82.52 | 0.58 | 2.17 |
| Sort::Quick | 52 (50–52) | 82 | 9 | 105 | 5.42 | 8.70 | 1.03 | 0.62 |
| Sort::Merge | 181 (180–184) | 205 | 11 | 180 | 20.61 | 22.47 | 1.22 | 0.92 |
| Sort::Self | 132 (131–132) | 2 | 9 | 17 | 15.29 | 0.19 | 1.07 | 81.33 |
| Graph::BFS | 0 (0–0) | 0 | 0 | 0 | 19.32 | 8.93 | 0.67 | 2.16 |
| Graph::DFS | 0 (0–0) | 0 | 0 | 0 | 32.75 | 61.02 | 0.73 | 0.54 |
| Graph::AStar | 0 (0–0) | 0 | 0 | 0 | 36.41 | 41.84 | 2.14 | 0.87 |
| Hash::SHA256 | 0 (0–0) | 0 | 0 | 1 | 25.30 | 31.10 | 0.86 | 0.81 |
| Hash::CRC32 | 0 (0–0) | 0 | 0 | 2 | 4.08 | 13.26 | 2.49 | 0.31 |
| Calculator::Ast | 1 (1–1) | 2 | 0 | 0 | 59.76 | 114.19 | 0.24 | 0.52 |
| Calculator::Interpreter | 4 (4–4) | 12 | 0 | 4 | 11.68 | 32.78 | 0.39 | 0.36 |
| Maze::Generator | 10 (10–10) | 29 | 0 | 8 | 19.31 | 88.53 | 0.51 | 0.22 |
| Maze::BFS | 3 (3–3) | 18 | 0 | 3 | 9.37 | 38.72 | 0.54 | 0.24 |
| Maze::AStar | 8 (8–9) | 26 | 0 | 5 | 22.90 | 49.91 | 1.14 | 0.46 |
| CLBG::Fannkuchredux | 0 (0–0) | 0 | 0 | 0 | 14.42 | 13.41 | 0.72 | 1.08 |
| CLBG::Mandelbrot | 1 (1–1) | 2 | 0 | 4 | 5.52 | 9.49 | 0.60 | 0.58 |
| CLBG::Nbody | 13 (13–14) | 9 | 0 | 5 | 138.12 | 92.12 | 1.39 | 1.50 |
| CLBG::Spectralnorm | 1 (1–1) | 2 | 0 | 6 | 6.70 | 16.25 | 0.73 | 0.41 |
| Compress::BWTEncode | 1 (1–1) | 0 | 0 | 0 | 169.65 | 23.26 | 0.97 | 7.29 |
| Compress::BWTDecode | 0 (0–0) | 0 | 0 | 0 | 12.47 | 6.92 | 0.80 | 1.80 |
| Compress::HuffEncode | 0 (0–0) | 0 | 0 | 0 | 16.48 | 13.43 | 0.78 | 1.23 |
| Compress::HuffDecode | 0 (0–0) | 0 | 0 | 0 | 83.16 | 70.27 | 0.68 | 1.18 |
| Compress::ArithEncode | 0 (0–0) | 0 | 0 | 0 | 31.84 | 17.83 | 0.73 | 1.79 |
| Compress::ArithDecode | 0 (0–0) | 0 | 0 | 0 | 32.90 | 74.03 | 0.61 | 0.44 |
| Compress::LZWEncode | 1 (1–1) | 0 | 0 | 0 | 5.14 | 8.34 | 0.66 | 0.62 |
| Compress::LZWDecode | 0 (0–0) | 0 | 0 | 0 | 40.51 | 12.95 | 0.63 | 3.13 |
| Distance::Jaro | 0 (0–0) | 0 | 0 | 0 | 14.54 | 10.16 | 0.64 | 1.43 |
| Distance::NGram | 1 (1–1) | 1 | 0 | 0 | 10.24 | 14.51 | 0.44 | 0.71 |

`run.js` の幾何平均は、Core ÷ 変更前が 1.35、Core ÷ Go が 25.7 です。Go の 3 倍以内に収まるのは Matmul::Single、Base64::Decode、Etc::LogParser、Hash::CRC32 の 4 項目です。

## Web

ネイティブ出力はまだ HTTP サーバーになれません。`Http.listen` がインタプリタを必要とするため、Shiki は `shiki run` で計測しました。この結果は Native Core の性能を示しません。負荷生成と同じマシンで、4 スレッド・32 接続、1 秒のウォームアップ後に 2 秒の計測を 5 回行いました。

| エンドポイント | サーバー | req/s | p50（ms） | p99（ms） |
|---|---|---:|---:|---:|
| /plaintext | Shiki | 94,682 (93,919–95,515) | 0.338 | 0.460 |
| /plaintext | Shiki ece3ba4 | 61,684 (58,782–63,096) | 0.508 | 0.661 |
| /plaintext | Go | 137,742 (136,569–138,030) | 0.163 | 0.555 |
| /plaintext | CPython | 36,882 (34,484–41,622) | 0.825 | 3.220 |
| /json | Shiki | 92,552 (90,290–99,574) | 0.347 | 0.473 |
| /json | Shiki ece3ba4 | 59,449 (59,058–60,813) | 0.529 | 0.671 |
| /json | Go | 136,404 (135,874–138,535) | 0.163 | 0.544 |
| /json | CPython | 34,623 (34,419–34,921) | 0.880 | 3.350 |
| /db | Shiki | 3,503 (3,233–3,762) | 8.960 | 11.620 |
| /db | Shiki ece3ba4 | 3,563 (3,157–3,683) | 8.760 | 10.700 |
| /db | Go | 111,072 (110,495–111,525) | 0.220 | 0.811 |
| /db | CPython | 13,785 (13,642–13,860) | 2.190 | 5.710 |
| /fortunes | Shiki | 3,429 (2,997–3,508) | 9.090 | 13.540 |
| /fortunes | Shiki ece3ba4 | 2,290 (1,306–2,418) | 11.450 | 34.900 |
| /fortunes | Go | 34,313 (33,800–35,071) | 0.900 | 2.130 |
| /fortunes | CPython | 3,275 (3,112–3,360) | 9.550 | 16.600 |

## 正しさの確認

- LangArena：`test.js` と `run.js` のどちらも 50 項目すべてでチェックサムが一致
- 外部プログラム：`auto` と `core` の両方で、11 件すべての出力が一致
- 失敗時のメッセージ：17 個の検査を 1 つずつ反転し、インタプリタと同じ失敗になることを確認
- PiDigits：10,000 桁が、別に実装したマチンの公式と一致
- FASTA と Reverse-Complement：全出力が Python 版と一致
- 1BRC：10 万行と 100 万行で、164 地点すべてが有理数による厳密な計算と一致
- DB Benchmark：100 万行の全結果（25,723,753 バイト）が、インタプリタと、ネイティブの 1・4 スレッドで一致
- Web：4 つのエンドポイントがベンチマーク側の検査に合格
- VerifyThis：6 プログラムすべてが `shiki test` と `shiki prove` に合格。証明は Z3 を信頼します

## 目標

| プログラム | Core | 第1目標 | 第2目標 |
|---|---:|---|---|
| LangArena `test.js` 合計 | 0.744 秒 | 0.8 秒、達成 | 0.2 秒、未達 |
| Wasm Micro | 0.154 秒 | 0.3 秒、達成 | 0.1 秒、未達 |
| SciMark | 360 MFLOPS | 300、達成 | 1,000、未達 |
| Julia Micro | 0.218 秒 | 0.5 秒、達成 | 0.2 秒、未達 |
| 1BRC（10 万行） | 0.131 秒 | 0.5 秒、達成 | 0.05 秒、未達 |
| K-Nucleotide | 0.562 秒 | 0.3 秒、未達 | 0.1 秒、未達 |
| DB Benchmark（100 万行） | 0.857 秒 | 2.5 秒、達成 | 1 秒、達成 |

相対目標は 2 つとも未達です。LangArena の合計は CPython（0.460 秒）を上回り、計算主体の項目の多くは Go の 3 倍を超えます。

## Core のほうが遅い処理

Phase 12 より前は、これらのプログラムがインタプリタで動き、組み込み関数は Rust で実装されていました。Core では同じ関数もコンパイル済みの Shiki コードになり、操作ごとに費用がかかります。

- **JSON・CSV・文字列**：`run.js` で最も遅くなったのは Json::ParseMapping（137 倍）、Json::Generate（36 倍）、CSV::Parse（24 倍）、Json::ParseDom（12 倍）です。
- **Sort::Self、Base64::Encode、Compress::BWTEncode**：ソートと符号化に Rust の組み込み関数を使っていました。
- **PiDigits**：多倍長整数の演算ごとに、値をプロバイダとの間でコピーします。
- **入れ子の配列**：`a[i].xs[j] = v` と `a[i][j] = v` は、書き込みのたびに内側の配列をコピーします。

Phase 14（#597）では、Slot の割り当て、ランタイム呼び出し、配列ループ、参照カウントを改善します。JSON と CSV については、Wasm と共有する静的コーデックを #644 で計画しています。

正規表現の上限は、ネイティブでもインタプリタに合わせました。一致数は 65,536 件から 1,048,576 件に増え、一致位置の出力は 256 MiB までです（ADR 0313）。

## 計測していないもの

- ネイティブの Web 性能。ネイティブの `Http.listen` が必要です（#590）
- CPython の `run.js` と、`run.js` の繰り返し計測
- Linux、Windows、x86-64
