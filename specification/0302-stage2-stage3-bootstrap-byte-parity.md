# ADR 0302 — Stage 2 と Stage 3 のバイト一致を CI で検証する

- 対象　[#503](https://github.com/ks250206/shiki-lang/issues/503)、Epic #455 Phase 5.4
- 前提　ADR 0297–0301

## 判定と再現

同じ作業ツリーの `compiler/main.shiki` を毎回読み込む。Stage 0 は Rust CLI、ライブラリと専用ビルダー。ビルダーが生成した Rust を rustc でコンパイルして Stage 1 を作る。Stage 1 と Stage 2 がそれぞれ `--profile compiler-bootstrap --compiler-host LIB` で次世代を生成する。Stage 2 と Stage 3 の出力先は長さの違う別ディレクトリとする。両方とも同じコンパイラ用共有ライブラリを必要とする。

```sh
rustup target add wasm32-wasip1
python3 scripts/selfhost_bootstrap.py --release --report target/selfhost-bootstrap/report.json --failure-artifacts target/selfhost-bootstrap/failure-repro
python3 -B -m unittest discover -s scripts -p test_selfhost_bootstrap.py
```

Rust stable、C コンパイラ、Python 3、Node 24 以上を使う。ADR 0301 の比較から生成元の SHA-256 だけを除く。ツールチェーンが違えば manifest の相違項目を報告する。続いて Core テキスト、Core JSON、プログラムとランタイムのオブジェクト、リンク結果を順に直接比較する。差があれば終了値 1 とし、最初の相違の段階、ファイル、0 始まりの位置、両側のバイト（または EOF）、行番号と前後の16進表示を保存する。再現用ディレクトリにはソースを含むので取り扱いに注意する。5 ファイルそれぞれのオフセット 5 を 0x35 から 0x58 に変更する試験では、後段の故障を残したまま全 5 箇所を正しく特定した。

## コンパイラ専用の処理

通常プロファイルの Core にはコンパイラ用の外部関数を追加しない。コンパイラ用の操作表、Rust の検証、専用リンクの三段階でホスト操作を制限する。Cli.read_frame は既存の長さ制限付き読み取りを使い、Fs.list は名前を整列し、Clock.monotonic_nanos は単調時計から経過時間を得る。LSP とテスト結果の JSON は wire_json で読み書きする。

Stage 2 のサンプリングでは、型情報を蓄積する Map と到達性を調べる Set の挿入で、配列の前半と後半をループで複製して連結していた。コンパイラ専用ビルドでは、検証済みのプレリュードの単一ブロック関数 `<prelude>::insert_at(Array[T], Int, T) -> Array[T]` に限り、C アダプターで一度の割り当てにまとめる。入力の共有を保ち、各要素の参照を保持する。コンパイラ用 C オブジェクトは -O2 で生成する。挿入コストは依然として配列長に比例する。

## 適合試験

| ケース | 件数 | 比較対象 |
|---|---:|---|
| 値・コレクション | 1 | Int、文字列、配列の sort_by_key、Map。Stage 0 はインタプリタ、以降は Native |
| 複数ファイル | 1 | examples/modules/main.shiki の出力 25 |
| ディスパッチ | 1 | ジェネリクス、trait、dyn、enum、ガード付き match、クロージャ |
| 後始末 | 1 | ? による早期復帰と errdefer、defer の順序 |
| 実行時診断 | 4 | SHK-R002、R003、R004、R007 の終了値、標準出力、コード、ファイルと開始・終了バイト |
| 静的診断 | 3 | 型、効果、循環 import の終了値と先頭の SHK-T001、E001、I003 |
| ツール | 2 | fmt --check の両出力と test --format=json の durationMs を除く JSON |
| バックエンド | 3 | emit-js、emit-wasmgc、emit-rust の出力全体。WasmGC は Node で Char と F64 の出力も検証 |

Stage 0 の emit は Rust CLI で Shiki ドライバーを解釈実行する。各段階の成功数、失敗数と上記の観測値を正規化した SHA-256 を記録する。全件成功し、かつ Stage 0 と一致することを要求する。これは選定した 16 ケースについての検証であり、異なる OS、SDK 間のバイト一致や言語全体の等価性は主張しない。

## CI

scope の後で rust、release、selfhost を並行実行する。rust の Clippy は全ターゲットを検査する。通常のデバッグ・リリース試験では nextest の binary フィルタで selfhost_ を除外し、doc test を別に実行する。selfhost は release で 4 段階を検証し、同じジョブ内の Stage 1 を WASI 必須の差分テストに再利用する。独立した二重ビルド試験 stage2_self_build はローカルで別途実行できる。CI は shiki-selfhost-bootstrap にレポートを保存し、失敗時は shiki-selfhost-bootstrap-repro に再現資料を保存する。deploy は selfhost の成功も必要とする。

## Epic #455 の測定環境

Apple M4 Max、arm64、macOS 27.2.1 (26B131)、Apple clang 21.0.0 (clang-2100.4.1.1)、rustc 1.100.0、Node 26.13.0、Python 3.14.0。別のビルドと並行したローカル観測で、速度の合否基準には使わない。

```sh
cargo build --release --locked -p shiki-cli --bin shiki
python3 -B scripts/bench_jit.py --runs 11 --iterations 100 --depth 10
python3 scripts/bench_native_object.py
python3 -B scripts/bench_selfhost.py
```

| 測定対象 | 中央値 | p95 |
|---|---:|---:|
| 深さ 10 の JIT、プロセス起動から終了 | 16.587 ms | 20.917 ms |
| 同、コード生成・確定 | 3374.334 µs | 4625.250 µs |
| 同、コンパイル済み main の反復 | 12.208 µs | 19.416 µs |
| Native dev、ランタイムキャッシュなし | 213.4 ms | 268.7 ms |
| 同、キャッシュあり | 95.8 ms | 142.6 ms |
| std.geometry、インタプリタ実行 | 26.60 ms | 35.94 ms |
| 同、WasmGC ビルド | 46.49 ms | 56.84 ms |
| 同、WasmGC run（ビルドと Node 起動込み） | 140.61 ms | 187.96 ms |

JIT は 11 プロセス、反復は各 100 回の中央値と p95 をそれぞれ 11 回の中央値で集計。Native は 25 組、geometry は各 11 回。geometry の実行出力は一致した。gzip はレベル 9 でファイル別に圧縮して合計した。

| 成果物 | 生バイト | gzip バイト |
|---|---:|---:|
| geometry.wasm | 68352 | 17484 |
| host.mjs | 17517 | 5634 |
| host.mjs と依存 4 モジュール | 94520 | 30126 |

## 4 段階の実測結果

同一ソースからの連続 1 回の測定。Stage 0 は依存関係をキャッシュ済みの Cargo ビルドで、サイズ欄は CLI のみ。共有ライブラリは 5,578,464 バイト。Stage 1 は生成と rustc、Stage 2・3 は生成、リンクとキャプチャを含む。適合試験を含むドライバーの経過時間は 879.63 秒。GitHub Actions 上の時間は未測定。

| コンパイラ | ビルド ms | 実行ファイルのバイト数 | 適合 | 失敗 |
|---|---:|---:|---:|---:|
| Stage 0 | 4062 | 57078064 | 16/16 | 0 |
| Stage 1 | 239323 | 49852952 | 16/16 | 0 |
| Stage 2 | 69689 | 27824568 | 16/16 | 0 |
| Stage 3 | 546721 | 27824568 | 16/16 | 0 |

SDK 27.2 でツールチェーンの記録と次の全成果物が一致した。`stage2EqualsStage3` は true、`firstDifference` は null。

| 成果物 | バイト数 | SHA-256（両世代共通） |
|---|---:|---|
| core.txt | 11604802 | `d29dc08cd7b6fbfa5225ed04124d9c8eca5c2dee4c7524c7b08e16cbccc7c781` |
| core.json | 27994496 | `3ce4c38e39e8a7c7b521df46b12d53364f4774d71ce39ba4a5b12c94cadb7cbd` |
| program.o | 33199336 | `30a7dd50b333424149a954e2ff4024c8493be02b04bae456f4ce2fd01a7f2d5c` |
| runtime.o | 286936 | `58dd27d2f2f3b417bbc32fcfffcf57433a4e698e2893ed3395fa7157c7d696a1` |
| executable | 27824568 | `5ce334b130932e3fccccc569af51bd4b1d41bc7acc87d28f8d5016dc6ba858bb` |
