# ADR 0333 — Native Slots のスカラー値を SSA で渡す

## 決定

Issue #545。Shiki 0.6.0 の Native オブジェクトと JIT に同じ変換を適用する。
呼び出し規約はモジュール単位で選ぶ。Slots を選んだモジュールでも、各関数の
スカラー値を Cranelift の変数に割り当てる。実レジスタ割り当てと必要な退避は
Cranelift が行う。公開 ABI 3、内部 Slots 2、Core の形式は変えない。

- `Int`、`Bool`、`Char`、`Unit` は i64、`F64` は f64。リテラルを即値で作り、
  通常の辺では全スカラー引数の値を取得してから宛先を定義する。これにより
  後退辺での交換や同じ値の複数使用を並列代入として扱える。SIMD の途中終了でも
  現在の添字と累積値を同じ変数に戻す。後退辺のキャンセル検査は維持する。
- 関数への入口、呼び出し・ランタイム操作の成功時、列挙型のペイロード展開後に
  スカラー値をロードする。呼び出し、コンストラクタ、エフェクト、比較アサートの
  診断、戻り値など、実際にスロットを読む箇所で `word` と `kind` を同期する。
  同期済みの記録は基本ブロックをまたいで使わない。失敗時だけのストアも
  成功経路に引き継がない。
- 所有権の移動・解放と列挙型のペイロードの展開には従来の `shiki_rt_edge`
  を使う。展開はフィールド番号を維持するため、先頭のスカラーも含めて
  ペイロード全体を元の順で転送する。通常のスカラー引数だけの辺で解放対象が
  なければ、この呼び出しは発生しない。
- `EnumTag` は表示に必要な記述子をスロットに残して `word` を直接読む。
  `NicheOption` は `owner != NULL` で判定する。配列・スライスの長さ、
  構造体と捕捉環境のスカラー要素、検査済みの添字によるスカラー要素と文字列の
  バイトを直接ロードする。スライスの基点は `ptr`。添字は符号なしで長さと比較し、
  範囲外のときだけ既存のヘルパーで位置と長さを含む診断を作る。
- Issue #607 以降、最終的に検証した Core で関数ごとに計算し直した
  [ADR 0282](0282-core-ir-iterator-fusion-and-bounds-check-elimination.md) の
  証明を使う。証明済みの `Index` では長さのロード、比較、冷たい分岐と診断用の
  Site だけを省き、`ptr` の基点、stride、狭い・広い要素、バイト列ビューの処理は
  残す。`StrByte` には適用しない。ループの増分 `CheckedAdd(i, 1)` は、
  `i < Length(seq)` の真の後続ブロックが定義位置を支配する場合だけ
  `iadd` にする。この証明は加算の検査を仮定しない。`SHIKI_OPT_DISABLE=bce` で
  両方を無効にする。省いた件数は Core の証明 ID 数とは別に `Generated` が数える。
  `Generated::elided_bounds_checks` と `Generated::elided_overflow_checks` は
  コード生成時に省いた命令の静的な件数で、#598 の `SHIKI_NATIVE_INSTRUMENT=1` が
  実行時に数える `Counts::vector_checks_elided`（一括ガードで省いた要素ごとの検査回数）
  とは別の値である。
- `compiler/native_abi.shiki` と `compiler/native_clif.shiki` は
  `--emit clif` の先頭に、最適化前の記号的な計画として SSA 型、演算、
  同期が必要なオペランド、分岐、ブロック引数を表示する。最適化後の命令列は
  後続の CLIF 本体で確認する。

## レイアウトと失敗経路

64 ビットの C レイアウトで `Frame.slots` は +32、各 `Slot` は 48 バイト。
`word`、`kind`、`owner`、`ptr`、`u` は順に +0、+8、+24、+32、+40。
`memory.c` でサイズ、オフセット、種別定数をコンパイル時に検査する。
8 バイト境界のワードと 4 バイト境界の種別をターゲットのバイト順で扱う。
Core 検証器は各 ID に一つの定義と型を要求する。`shiki_rt_frame` は
全スロットをゼロ初期化し、辺の一時領域を ID 領域の後ろに置く。
プリミティブの ID に所有者を持つ値が入ることはなく、ループ反復でも
所有者の上書きや二重解放は起きない。

加減乗算と負号はオーバーフローを検査する。除算と剰余はゼロ除数で
`SHK-R002`、`Int.MIN` と `-1` の組でどちらも `SHK-R001` になる。
これは `math.c` の 25・26 番と評価器の checked remainder に従う。
シフトは Core プリミティブの下位 6 ビットを使い、右シフトは算術シフト。
ソース言語の範囲検査は従来の lowering に残る。浮動小数点の比較は NaN で
`!=` が真になる。整数への変換はゼロ方向への切り捨てと飽和を行い、NaN は
0 にする。超越関数や丸め規則が異なる演算はヘルパーに残す。

検査失敗の冷たい分岐で元の命令の span と診断コードを持つ Site を渡す。
ランタイムは現在のフレームを記録し、既存の失敗経路が ADR 0269 の
`unwind` と `resume` に従って後始末を実行する。最後に `shiki_rt_finish`
が残った所有者を解放する。比較アサートは失敗時だけ両辺を同期する。

## 比較アサートの診断（#585）

Native Core では左辺が `Int`、`Unit`、`Bool`、`F64` の比較を
`contract` の分岐に下ろす。失敗時は操作 31 が両辺を表示する。
このためだけに完全な prelude を読み込むことはない。
配列・構造体・列挙型・Map などの比較では両辺を左から一度ずつ評価し、
失敗時だけ元の比較位置で各値を最大 80 文字に切り詰め、超過時は `...` を付ける。
Stage 2 は非公開の prelude の `assertion_message` を使う。
Rust ホストも Map のためにこの prelude を読み込んだ場合は同じ関数を使い、
単独の Core では同等の処理を失敗側のブロックに生成する。

## 検証と測定方法

Apple M4 Max、macOS 27.2.1、Apple Clang 21.0.0、Rust 1.100.0 の release
ビルドで、基点 `6bcaffa3bed126f2e0de119e051c1f38e3b5d3fe` と変更版を比較した。
ブートストラップで生成した各版の CLI に、同じ版の Stage 2 を
`SHIKI_STAGE2_BIN` で指定した。並行ビルドのある環境での経過時間であり、
倍率は基点の時間を変更後の時間で割った値である。

- `shiki bench benchmarks/native/slots.shiki --target native,jit --warmup 5 --iterations 50 --format=json`
  と、同じ引数で `slots_f64.shiki` を実行した。各 10 サンプルの
  `medianNs` を 3 回取得して中央値を使った。1 回の main で文字列と配列を持つ
  構造体を作り、10,000 反復の結果を `bench.black_box` に渡す。
  整数版はループの前後で配列を読み、浮動小数点版は毎回異なる要素を読む。
- `python3 scripts/bench_arrays.py --cli <各版のCLI>` の `nativeMedianNs`
  はコンパイルを除き、実行ファイルの起動を含む。初回を捨てた後の 3 回の
  中央値を使い、標準出力を全回で照合した。
- `shiki check compiler/main.shiki` はプロセス起動を含む 3 回の中央値。
  `python3 scripts/selfhost_bootstrap.py --release` は各版 1 回の
  `buildMs` を記録した。各版が自分自身をビルドするため、Shiki 側の
  計画の記述量と Cranelift のコンパイル時間も測定値に含む。

### 混在ループ

| 入力 | 対象 | 基点 (ns/回) | 変更後 (ns/回) | 倍率 |
|---|---|---:|---:|---:|
| [slots.shiki](../benchmarks/native/slots.shiki) | Native | 433,650.0 | 23,380.0 | 18.55 倍 |
| 同上 | JIT | 433,094.2 | 19,954.2 | 21.70 倍 |
| [slots_f64.shiki](../benchmarks/native/slots_f64.shiki) | Native | 542,240.0 | 105,370.0 | 5.15 倍 |
| 同上 | JIT | 538,180.8 | 106,720.0 | 5.04 倍 |

### 配列ベンチマークの経路

標準スクリプトの実測を示す。`SHIKI_PIPELINE_TRACE` を指定して同じ入力を
再ビルドしたところ、両版とも全 5 件が `legacy_fallback`、理由は
`core_unsupported` だった。`--pipeline core` を指定すると初期化に使う
範囲式の `.map(...).collect()` で拒否される。これらの時間には起動と
フォールバック先の処理が含まれる。Slots の性能評価からは除外する。

| 元の入力 | 基点 (ms) | 変更後 (ms) | 倍率 |
|---|---:|---:|---:|
| matmul | 38.235 | 100.365 | 0.38 倍 |
| diffusion | 30.610 | 31.070 | 0.99 倍 |
| dijkstra | 245.383 | 316.104 | 0.78 倍 |
| poisson | 3,514.717 | 3,987.240 | 0.88 倍 |
| md | 939.517 | 1,278.954 | 0.73 倍 |

別途、指定 4 件の配列初期化を次の形に展開し、数値計算の本体と反復数を
保った。poisson だけは最後の `to_string()` も Core の対象外だったので
`print("iterations ")`、`print(it)`、`print(" center ")`、
`println(u[(n / 2) * n + n / 2])` に分けた。

```shiki
let mut a: Array[F64] = []
for i in 0..<(n * n) { a = a.push((i % 13).to_f64()) }
```

両版で `shiki build <入力> --target native --pipeline core -o <出力>` を実行した。
トレースで経路を確認し、カウンタ付きで 1 回実行した後、カウンタなしで
基点→変更後、変更後→基点、基点→変更後の順で実行した。全回で元の
標準出力との一致を確認した。表は起動を含む各 3 回の中央値。

| Core 強制の入力 | 基点 (ms) | 変更後 (ms) | 倍率 |
|---|---:|---:|---:|
| matmul | 179.618 | 14.081 | 12.76 倍 |
| diffusion | 142.402 | 39.923 | 3.57 倍 |
| dijkstra | 1,808.780 | 357.825 | 5.05 倍 |
| poisson | 19,872.175 | 4,267.596 | 4.66 倍 |

配列の更新・共有解除には従来のランタイムを使う。例えば poisson では
両版とも確保・解放は各 7,505 回、diffusion は各 5,001 回だった。
スカラー演算の比率が高い matmul と、毎反復で配列を複製する 2 件で
効果に差があった。各要因の寄与は個別に測定していない。

### コンパイラ自身

| 対象 | 基点 (秒) | 変更後 (秒) |
|---|---:|---:|
| 各版の CLI と Stage 2 による check | 76.426 | 85.842 |
| Stage 1 → Stage 2 | 50.892 | 53.807 |
| Stage 2 → Stage 3 | 175.196 | 172.363 |

自己ビルドの短縮は 1.6% で、[ADR 0332](0332-stage2-core-optimization-and-runtime-cache.md)
の別測定 158.793 秒より長い。各版の check は基点 76.426、76.991、72.885 秒、
変更版 85.842、84.313、86.344 秒で、変更版では WASI のビルドなども重なった。

同一入力で比較するため、両版の Stage 2 実行ファイルに変更版の
`check compiler/main.shiki` を直接実行させた。基点、変更版、変更版、
基点の順に経過時間は 91.876、70.245、64.965、68.446 秒だった。
各 2 回の平均は 80.161 秒から 67.605 秒（1.19 倍）、子プロセスの
ユーザー時間とシステム時間の合計は平均 75.86 秒から 64.34 秒になった。
基点の 2 回の差が大きく、CLI 経由の測定とは増減の方向も異なる。
この環境での測定からコンパイラ全体の安定した高速化は主張できない。

### 検証結果

- `python3 scripts/check_stage0_freeze.py` で 33 ファイルの固定を確認した。
  `python3 scripts/selfhost_bootstrap.py --release` は Stage 0、1、2、3 が
  それぞれ 16/16。Stage 2 と 3 の Core テキスト、Core JSON、プログラムと
  ランタイムのオブジェクト、実行ファイルが全てバイト一致した。実行ファイルは
  30,937,320 バイトから 28,130,424 バイトになった。変更後の SHA-256 は
  `8c98dddddc67129c5700738382d18c535469f2c44b9dc6ec063e2cafe9b5e672`。
- この Stage 2 を組み込んだ CLI で `check compiler/main.shiki` と
  `fmt --check compiler` が成功し、`test compiler` は 49 件全て通過した。
  `SHIKI_NATIVE_COUNTS=1` と `SHIKI_BACKTRACE=full` で、文字列・配列を
  持つ関数の正常終了、オーバーフロー、ゼロ除算を確認した。両エラーで
  後始末ブロックを通る場合と直接伝播する場合を実行し、いずれも確保 2、
  解放 2。スカラー 5 種を格納・表示するケースも確保 7、解放 7 だった。
  トラップは元の式の位置と呼び出し元を示した。
- `native_opt_repr_simd` で算術エラー 8 通りの診断と解放を比較した。
  `native_clif` では浮動小数点ループを含む配列処理のオブジェクトに
  `shiki_rt_word`、`shiki_rt_edge`、`shiki_rt_value` への再配置がないことを検査する。
  64 ビットのレイアウト検査は Clang で arm64 と x86_64 の両方を通した。
  実行検証は arm64 で行った。
- release の `shiki-cli` では `backends`、`selfhost_check`、
  `selfhost_determinism`、`selfhost_native` の計 89 件と `native_object`、
  `jit` の計 21 件が成功した。`shiki-interpreter` の `native_clif`、
  `native_composites`、`native_jit`、`native_opt_repr_simd`、`native_rc_elision`
  は計 38 件成功、既存の手動ベンチマーク 1 件は対象外。`shiki-rt` は 5 件成功。
  `cargo fmt --all -- --check` とワークスペース全ターゲットの
  `cargo clippy --release --workspace --all-targets --locked -- -D warnings` も通過した。

## 追補 — Phase 13.0a の計測規約（#598）

Runtime ABI 3 と Slot ABI 3 を維持する。非公開の `Counts` は 64 ビットの
`size_t` 31 個（#606 で `inline_count`、#617 で末尾に `reuse_*` 5 個を追加）。C の宣言・ワーカーの加算・詳細表示は同じフィールド一覧を使う。
JIT はリンク先の C にサイズ、アラインメント、各フィールドのオフセットを問い合わせて
テストする。個々のワーカーは自分のフレームを解放してから親に一度だけ加算する。
並列化できず呼出元で処理した区間も同じ規則に従う。

### 再現と判定

```sh
python3 scripts/selfhost_bootstrap.py --release --keep-stage2-standalone target/standalone
export SHIKI_STAGE2_BIN="$PWD/target/standalone/stage2"
python3 -B scripts/bench_stage2_native.py --check
python3 -B scripts/bench_stage2_native.py --warmup 2 --iterations 5 --json target/native.json
python3 -B scripts/test_stage2_native.py
```

- PR は小さい 4 入力の経路と出力を検査する。main と手動実行では計測も行い、
  `shiki-native-baseline` を保存する。Slots は従来の整数版の結果を標準出力で照合し、
  配列は共有解除、ADT は子を持つ列挙型、並列は 256 要素の 4 区間を使う。
  `--suite arrays` と `--suite collections` は元の入力を使う。
  #580 の追加ケースは `--manifest paths.json` にファイル相対パスから期待する
  標準出力への JSON オブジェクトを指定する。例は `{"sum.shiki":"42\n"}`。
- ビルドごとに新しい trace を読み、要求と対象の一致を確認する。記録が欠落・重複
  した場合は `unrecorded`。実行前は `executionStatus=not_run`。
  `autoReachability` と `directAot` は独立で、後者は新規の非計測コードに対する
  `stage2`・`native`・明示的な `core`・最終経路 `core`・全回出力一致が必要。
  予熱完了後に入力順を正逆交互にして最低 5 回測定する。途中で不一致や異常終了が
  あればその入力を丸ごと除外する。未対応、SHK-B001 による拒否、同梱経路は
  理由とともに保存する。JIT は別の `bench_jit.py` で測る。
- `--compare 前回.json` は双方の直接実行で入力、出力、CPU、設定、予熱、RSS
  の計測方法が一致する場合だけ、中央値・ピーク RSS・実行ファイルサイズの差
  （今回 − 前回）を出す。不一致の項目は `incompatible` として記録する。
  CI はローカルの Ryzen 環境と CPU が異なり、`CARGO_PROFILE_RELEASE_CODEGEN_UNITS=256`
  を指定する。定期計測の比較元には、直前に成功した main の CI 成果物
  `shiki-native-baseline` 内の `native-baseline.json` を使う。取得できない場合は
  今回の計測結果のみを保存する。
- `build` は CLI 起動からリンク終了まで。空の専用キャッシュから始める cold と、
  同じディレクトリで再ビルドする warm を分け、キャッシュの記録を残す。
  OS のページキャッシュは消去しない。`selfhost_bootstrap.py` の
  `measurements` は `compiler-bootstrap` の各 1 回（予熱なし）。
  従来の `buildMs` と同じ区間で、コンパイラの起動、成果物保存、ツール情報の取得を含む。
  Stage 2 → 3 の値は通常ビルドの系列に含めない。出力検証は Stage 2 と 3 の固定点比較。
- 単位は ns、バイト、回。`startup` は親の起動要求から子での main 呼び出し直前、
  `execution` は `shiki_program_main` のみ、`process` は終了待ちまで。
  時計の基準が合わない場合の起動時間は null。実行時間には明示的な出力と解放を含む。
  実行時の `peakRssBytes` は timing のみで記録する。Linux では main 終了直後の
  `/proc/self/status` の VmHWM を使い、取得不能なら null とする。
  `wait4` は exec 前の親のメモリも含み得るため、Linux ではビルドの
  `build.peakRssBytes` と自己ビルドの計測に限って使う。
  既存の `bench_arrays.py` の `nativeMedianNs` は引き続き起動込みの auto 経路。

### カウンタの意味

- 通常は AOT、JIT、並列ワーカーに null を渡す。C にはポインタ判定が残る。
  `SHIKI_NATIVE_INSTRUMENT=1` でビルドすると Slots に動的な加算を生成する。
  この実行ファイルはカウンタを指定しなくても時間比較には使わない。
  `SHIKI_NATIVE_COUNTS=1` の従来の 2 行を保ち、`full` の場合だけ詳細を追加する。
- `alloc_count` は生成に成功した所有オブジェクト。`malloc/calloc/realloc` は
  C ランタイムからの直接の要求回数と要求サイズ（失敗を含む）。
  ライブラリ内部、OS、Rust ホスト、外部プロバイダの確保や常駐量は含めない。
  `payload_bytes` は所有データの容量と拡張分、`zero_init_bytes` は成功した
  calloc、`frame_init_bytes` はフレームの Slot ゼロ初期化。これらは重なるため足さない。
  `chunk_reuse_count` は新しい Chunk を確保せずに置けたフレーム数。
  `inline_count` は `alloc_count` の内数で、ヘッダーと内容を 1 回の要求で
  確保した所有オブジェクト（下の追補）。
  `reuse_*` は死んだ ADT の領域の再利用
  （[ADR 0348](0348-liveness-and-ownership.md) の #617）。再利用した構築は
  `alloc_count`、`calloc_*`、`inline_count` に加えない。
- `copy_bytes` は明示的なバッファ転送、配列・HAMT の複製と並列分割・結合で
  書いたデータ量。共有解除に伴う `cow_bytes` はその内数。realloc 内部の移動、
  数値のビット変換、通常の Slot 代入、ライブラリ内部の転送は数えない。
  `retain_count/release_count` は所有オブジェクトの参照操作。子の解放も含む。
- Slots のフレームなし呼び出し率は `frameless_count` を
  `frameless_count + frame_count - worker_count` で割る（ワーカーの仮の親を除く）。
  分母となる呼び出し回数が 0 の場合、`framelessRate` は null。
  `opcode_count` は `shiki_rt_value` 呼び出し、
  `sync_count/reload_count` は実行したスカラーの書き戻し・再読込を数える。
  Stage 2 の `folded_checks` は境界検査除去パスで実際に消した Index 命令数。
  範囲の証明だけでは加算しない。`vector_checks_elided` は一括ガードを通って実行した
  ベクトル読み込みで省いた要素ごとの検査回数。静的な命令数とは別に扱う。

M3 では同じ入力 SHA、期待出力、CPU、設定、測定区間で再測定し、JSON と
bootstrap report を #620（#597）に渡す。この初期値を CI の時間制限には使わない。

### 初期値（Linux x86-64、d23cbd7）

[全 16 記録と生データ](../benchmarks/native/baseline/linux-x86_64.json)。
AMD Ryzen 7 8745H、論理 CPU 12、Rust 1.100.0 release、GCC 15.2.0、Python 3.14.4。
Stage 1 は修正前のヘッダーを埋め込んでいたため、この Stage 2 の生成時だけ
`-D_POSIX_C_SOURCE=200809L` を C ドライバから指定した。計測対象のユーザー
プログラムは現在の共有ライブラリと通常のフラグでビルドした。
`auto` は 4/4 が直接経路に到達した。以下は強制 `core` のみで、
全回の標準出力が一致した。起動と実行は 2 回の予熱後に正逆交互で 5 回、
ビルドは各条件で 1 回、RSS は実行 5 回の最大値。

| 入力 | 実行中央値 [最小–最大] µs | 起動中央値 µs | ビルド cold / warm ms | RSS KiB | 実行ファイル B |
| --- | ---: | ---: | ---: | ---: | ---: |
| Slots | 79.0 [52.9–96.0] | 711.8 | 2323.7 / 66.0 | 2776 | 456072 |
| 配列 | 564.2 [508.9–679.3] | 750.0 | 2324.7 / 65.9 | 2760 | 451944 |
| ADT | 235.8 [216.3–343.7] | 723.8 | 2313.1 / 65.5 | 2772 | 451976 |
| 並列 map | 436.5 [419.0–545.9] | 693.4 | 2535.9 / 72.9 | 3304 | 464952 |

計測用に別ビルドした 1 回ずつの論理確保と解放は順に 3/3、3/3、
3000/3000、16/16。配列の realloc 要求は 14 回で計 25208 B、
明示的なコピーは共有解除 1 回の 8192 B。並列 map は 4 区間で
98304 B を分割・結合した。この 4 入力とは別に `Cli.args` を使う
非同期関数を測り、`auto` の同梱経路と `core` の拒否がいずれも
直接実行の集計に入らないことを確認した。

## 追補 — 読み取り専用ループの表現判定（#612）

通常の Native Slots（AOT、JIT）で、最終検証後の Core から #607 と同じ
`i < Length(a)` のループを選ぶ。ヘッダーは長さと比較だけ、真の辺から
ヘッダーに戻るまでは直線で、各ブロックの先行辺は例外辺を含めて一つ。
前向きの Jump だけをたどるので、最初の読み取りまでに後退辺の poll はない。
ブロック引数と演算結果はすべてスカラーで、配列・スライスはループの外で
定義された同一の SSA 値に限る。最初の `Index(a, i)`（for の束縛も可）より
前は定数だけを許し、以後もスカラー演算だけを許す。別名への書き込み、
CoW、幅拡張、push、再確保、呼び出し、別の Index、unwind のあるループ、
AD 追跡中、整数 SIMD とその比較用モードは対象外。
通常の `SlotBaseline` と Stage 2 がユーザー用オブジェクトを作る
`DotF64x2` で有効にする。後者では最初に `simd::dot` の対象を確保し、
同じ関数の残りのヘッダーから複製候補を選ぶ。

元のヘッダーで条件が初めて真になり、辺の転送が済んでから `ptr`、
`owner`、`owner->stride` を読む。空ならこの辺を通らない。型と stride
の組が Int/8、Bool/1 の場合だけ専用の本体に入る。Int のバイトビュー、
F32、圧縮・非圧縮 F64、Slot 配列などには従来の汎用経路を使う。
部分ビューの基点は常に Slot の `ptr`。外側のループから再び入るたびに
非空を確認して表現を判定し直す。
後退辺は汎用・専用それぞれのヘッダーに戻す。元の命令、辺、位置情報を
再利用し、各コピーで #607 の証明に従い、累積値のオーバーフロー検査と
後退辺の poll を残す。`SHIKI_OPT_DISABLE=bce` では各コピーの検査を残す。
Runtime ABI 3、Slot ABI 3、Provider 1、Host Provider ABI 2 は変更しない。

### Stage 0 の開発用 CLI による候補の比較

以下は `SlotBaseline` で F64 の複製も試した `0b7410d7` の測定値。
この時点では Stage 2 のユーザー用経路に複製は適用されていない。
Linux x86-64、Ryzen AI MAX+ 395、Rust 1.97.0 の debug CLI、Cranelift
0.138.2 の speed、比較元 `2d852f229815c9a8a30ee56da2268935f15b1113`。
`define_function` 後の `ctx.func.display()` を調査時のみ出力し、
`objdump -d --disassemble=shiki_fn_0` と照合した。for の長さは変更前から
ループ外にある。Int、Bool、F64 の汎用ループは毎回 Slot の +32 と +24、
Header の +64 を読み、`icmp ult`（cmp/jb）と可変 stride の imul を実行した。
専用ループではこれらを入口の 3 ロードと幅の等値比較に置き換え、
アドレス計算は Int と F64 が倍率 8、圧縮 F64 が 4、Bool が 1 の
インデックス付きロードになった。圧縮 F64 の変換と Bool のゼロ拡張は残る。
F64 の NaN 正規化を select のまま複製した試作では、poll をまたいで
両オペランドを退避し、圧縮 F64 の実行が約 45 ms から 78 ms に悪化した。
表の F64 版では同じ正規 NaN を返す分岐を cold にして、加算を poll の前に保った。

入力は次の Int 版で、空・短い場合は長さ 0・1、反復 300000 に替える。
F64 版は要素と累積値の型を F64、初期値を 0.0、push の引数を 0.5（圧縮）
または 0.1（非圧縮）にする。Bool 版は初期値 false、要素 true、内外の
加算を `!=`、反復を 255 回にする。

```shiki
fn sum(a: Array[Int]) -> Int {
  let mut s = 0
  for i in 0..<a.len() { s = s + a[i] }
  s
}
fn main() effects { Console } {
  let mut xs: Array[Int] = []
  for i in 0..<65535 { xs = xs.push(i + 1) }
  let mut total = 0
  for j in 0..<256 { total += sum(xs) }
  println(total)
}
```

両版で `shiki build input.shiki --target native --pipeline core -o run`、
`SHIKI_NATIVE_TIMINGS=1 ./run` を別々に 2 回予熱し、順序を交互に変えて
15 回ずつ測定した。低優先度（nice 19、ionice idle）の共有ホストでの中央値。
実行は配列作成・出力込みの `shiki_main_ns`、ビルドはランタイムキャッシュ
予熱後の CLI 起動からリンク完了まで。サイズは `nm -S` の `shiki_fn_0`。
各回の標準出力は下表の順に 0、300000、549747425280、true、8388480、
1677696.0000016105 と照合した。

| 要素と長さ | 実行 ms 前 → 後 | 関数 B 前 → 後 | ビルド ms 前 → 後 |
| --- | ---: | ---: | ---: |
| Int 0 | 10.57 → 10.29 | 550 → 821 | 62.56 → 63.64 |
| Int 1 | 11.30 → 10.90 | 550 → 821 | 66.45 → 69.01 |
| Int 65535 | 24.35 → 23.14 | 550 → 821 | 64.88 → 67.37 |
| Bool 65535 | 25.45 → 22.58 | 506 → 755 | 65.83 → 67.75 |
| 圧縮 F64 65535 | 45.43 → 45.33 | 549 → 1143 | 66.34 → 69.75 |
| 非圧縮 F64 65535 | 44.65 → 44.48 | 549 → 1143 | 64.68 → 67.55 |

長い Int と Bool ではそれぞれ約 5%、11% 短縮した。短い Int は呼び出し込みで
範囲が重なるため、長さによる分岐は追加しない。Int と Bool の専用ループは
一つで 249–271 B 増え、ビルドは約 2 ms 延びた。
F64 は圧縮・非圧縮とも短縮が 0.2–0.4% と測定のばらつき内で、二つの
コピーで関数が 549 B から 1143 B に増え、ビルドも約 3 ms 延びた。
F64 の複製とそのための NaN 正規化の変更は採用しない。
さらに長い Int の右辺を `s + a[i] * i + i + i`（ループ全体で 8 命令）にすると
実行は 27.92 → 26.52 ms、関数は 705 → 1097 B、ビルドは 70.57 → 71.68 ms。
もう一つ `+ i` を加えた 9 命令では複製せず、両版の実行ファイルはバイト単位で一致した。
このため専用コピーはループ当たり一つ、関数当たり Int/Bool 合計二つまでとする。
対象は測定した for の 4 ブロック以内、ヘッダーと増分を含めて 8 命令以内、
各ブロック引数 3 個以内に限定する。これは Core 上の上限で、機械語の
バイト数を保証するものではない。別の CPU、他のバックエンド、複数配列、
SIMD との併用にはこの結果を外挿しない。

### Stage 2 のユーザー用 AOT 経路

`0b7410d7` の共有ライブラリと、`DotF64x2` でも Int/Bool の複製を有効にした
共有ライブラリを比較した。どちらも Rust 1.97.0 の debug ビルド。
同一の Stage 2 実行ファイルを各ライブラリの隣に置き、`ldd` で読み込み先を
確認した。上記と同じホスト、入力、実行コマンドで、両版のキャッシュを分離し、
各ビルドの `SHIKI_PIPELINE_TRACE` で `frontend=stage2`、`actualRoute=core` を確認。
2 回の予熱後、正逆交互にビルド 7 回、実行 15 回の中央値を取った。
この経路では main が先頭なので、対象関数は `nm -S` の `shiki_fn_1`。

ブリッジ単独の費用も分けて測った。セルフホストの Stage 1 から同じ入力を
`--emit core-json` で出力し、両ライブラリの `shiki_emit_v1` に同じ
`profile=user` の Core を渡した。各回の専用ディレクトリで
`deterministic` と `emit-clif` を指定せず、2 回予熱後の 15 回の中央値を取った。
この区間は JSON 読み込み、検証、`bridge_object`、オブジェクトと C ソースの
書き出しを含む。通常の Stage 2 はバイナリ形式で渡すため、この区間を
CLI 全体の時間から差し引くことはできない。

| 入力 | Stage 2 生成物の実行 ms 前 → 後 | 関数 B 前 → 後 | Stage 2 ビルド ms 前 → 後 | ブリッジ単独 ms 前 → 後 |
| --- | ---: | ---: | ---: | ---: |
| Int 0 | 10.66 → 10.51 | 566 → 837 | 634.83 → 622.54 | 16.80 → 19.18 |
| Int 1 | 11.30 → 10.88 | 566 → 837 | 639.37 → 625.44 | 19.06 → 20.95 |
| Int 65535 | 30.01 → 23.99 | 566 → 837 | 635.99 → 628.35 | 18.66 → 20.77 |
| Bool 65535 | 28.00 → 22.74 | 519 → 774 | 640.93 → 627.91 | 17.98 → 19.69 |
| Int 65535、8 命令 | 29.96 → 23.06 | 721 → 1113 | 635.47 → 631.48 | 19.11 → 23.13 |
| Int 65535、9 命令 | 29.63 → 31.04 | 770 → 770 | 640.88 → 634.16 | 20.34 → 20.94 |

全回で標準出力を照合した。末尾 2 行の期待値は順に 24019197973496320、
24019747704144640。両経路で生成した対象関数の逆アセンブル結果は一致した。
Stage 2 の `--emit clif` で入口の幅の等値比較と専用ループの定数倍を確認し、
機械語では Int の倍率 8 の mov、Bool の倍率 1 の movzbq と、両方の poll を確認した。

長い Int は約 20%、Bool は約 19% 短縮した。空・長さ 1 の実行時間と
CLI ビルド時間は前後で範囲が重なる。ブリッジ単独では通常の Int と Bool で
約 2 ms、8 命令では約 4 ms 延びたため、複製の上限を維持する。
9 命令では Stage 2 が生成した実行ファイルが前後でバイト単位で一致し、
実行時間の差は共有ホストでの測定のばらつきを示す。

## 追補 — Phase 13.1b 固定長 ADT の単一確保（#606）

Runtime ABI 3、Slot ABI 3、Computational Provider ABI 1、Host Provider ABI 2
を維持する。`Header` は 64 ビットで `SHIKI_USER_HOST` の有無にかかわらず 80 バイト。
CLIF が読む `strong`・`capacity`・`fields`・`stride`（0/24/56/64）と Slot の
全オフセットは変えない。

### 配置の印

内容の置き場所を `Header.layout` に明示する。従来の 32 ビット `depth` の語を
`depth : 24` と `layout : 8` に分けた。`depth` は `SHIKI_VALUE_DEPTH + 2`
未満に収まることをコンパイル時に検査する。種類（kind）や descriptor から
置き場所を推測しない。解放は `layout` だけで分岐する。

| `layout` | 内容 | 解放 | 伸長 |
| --- | --- | --- | --- |
| `PAYLOAD_SEPARATE`（0） | `fields` は別の確保 | `free(fields)` の後に `free(h)` | `realloc` 可 |
| `PAYLOAD_INLINE`（1） | 同じブロック内、ヘッダー直後のアライン済み位置 | `free(h)` のみ | 不可。複製して別確保へ移る |
| `PAYLOAD_TABLE`（2） | `hash_tree` の Table。トライへのリンクを内包 | 共有 `Order` を減らして `free(h)` | 不可 |

ゼロ初期化の既定値は従来の別確保なので、`allocate` の全経路は変わらない。
従来の `allocate` は 0 要素でも 1 要素分の内容を確保したが、単一確保の
0 フィールド（捕捉のない ENV など）はヘッダーだけになる。
子の解放は従来どおり `pending` 連鎖による反復処理で、C の再帰はない。
ホストハンドル（ADR 0349）の最後の参照を解放するときは、配置に応じてメモリを
解放する前に `fields[0].word` を `host_drop` に渡す。

### 対象と除外

`allocate_inline(f, base, n, stride)` は積 `n * stride` と和 `base + payload` を
別々に検査し、1 回の `calloc` でゼロ初期化する。失敗時は要求を数えるが
`alloc_count` は増やさない。`len` は 0 で返し、呼び出し側は初期化済みの子だけを
`len` に反映する（一般構築では `fields[len++]`）。`base` は
`offsetof(FixedObject, slots)` や `offsetof(PairObject, pair)` から得るため、
アラインメントは型で決まる。

- 単一確保にする: 一般構築の RECORD・VARIANT・ENV・DYN、単体の `@Complex`
  （`PairObject`）、AD の `Ok`/`Err` と `(値, 勾配)`、Map 検索の箱入り Option、
  ホスト操作の結果を包む `Ok`/`Err` の箱、固定長の結果レコードと環境変数の対。`allocate_text` で作る
  短文字列（24 バイト以下のリテラル・連結・書式化など）は同じ関数で確保し、
  伸長時に一度だけ別確保へ複製して `PAYLOAD_SEPARATE` になる。
  HAMT ノードは従来から一体で、`PAYLOAD_INLINE` を明示した。
- 別確保のまま: すべての ARRAY（Slot・整数・実数・複素数の密配列、Tensor）、
  25 バイト以上の TEXT、長さによらず OCTETS とホスト操作が作る TEXT
  （`host_bytes`、`Fs.read_text`）および AD のエラー文、ホストハンドル（ADR 0349）、
  可変の `$Cell`（ADR 0148）、列指向の `@option_text`/`@selected_text` 等の特殊な所有者。
  密配列内の ComplexPair は配列の内容であり、単体の対とは区別する。
- 配列の在位置 `push`/`set` は、`layout == PAYLOAD_SEPARATE` を
  `realloc` の条件に加えた。種類の取り違えがあっても複製経路に入る。
- 72 バイト固定のフリーリスト、TEXT・可変 ARRAY の成長や幅の変更、#618 の型別
  配置は扱わない。Slot のパディングはハッシュと比較に入らない（値ごとの比較のみ）。

### 計数

別確保の所有オブジェクトは生成時に 2 回、単一確保は 1 回の要求を使う。
`2 * alloc_count - inline_count` は、生成に成功した所有オブジェクトの初回の
確保要求数を表す。失敗した要求、生成後の伸長（`realloc` と短文字列の移動先の
`malloc`）、フレームや作業領域の要求は含まず、別に加わる。
論理的な `alloc_count`、`free_count`、`payload_bytes` は変わらない。
1 フィールド以上ではヘッダーと内容の和が従来の 2 回の要求の合計と同じため、
`calloc_bytes` と `zero_init_bytes` も等しい。差はアロケータのブロック数と端数に
現れる。0 フィールドでは従来の 1 Slot 分（48 B）を確保しない。`Counts` が
8 B 増えたため、並列ワーカー表は 1 ワーカーあたり 8 B 大きい。

### 検証

`crates/shiki-rt/tests/fixed_objects.c` は 0/1/3 フィールドの RECORD・VARIANT・
ENV・DYN、単体と配列内の ComplexPair、インライン内容を伸長しないこと、
`SHIKI_VALUE_DEPTH` 段の連鎖の反復解放と 1 段超過の拒否、同じ子の二重参照と
複数の配列による共有、空と入れ子、確保失敗時に被演算子を保つこと、
積と和の溢れ、`len` を超える未初期化領域を読まないこと、呼出先のトラップによる
巻き戻し、Map の配置、別確保の `$Cell` の所有権を確認する。`host_ops.c` は
別確保のハンドルを包む結果の箱、メタデータと環境変数の対が単一確保であることを確認する。

```sh
cargo test -p shiki-rt --all-features -- --test-threads=1
SHIKI_RT_SANITIZE=1 cargo test -p shiki-rt --all-features -- --test-threads=1 sanitizers
```

後者は 6 つの C ハーネスを ASan・UBSan（リーク検出あり）で実行する。
Stage 2 Native の AOT は、C ドライバを
`cc -fsanitize=address,undefined -fno-sanitize-recover=all` で包んで確認した。
conformance 142 本と下の 5 入力のうち 103 本は強制 `core` が SHK-B001 で拒否し、
44 本を実行した。サニタイザーの報告はない。40 本が期待どおりに終了し、
`direct-enums`・`direct-results`・`scoped-variants` の標準出力の差と、50 億回の
ループを含む `direct-queries-and-counts` の時間切れは変更前のランタイムでも同じ。
時間切れの 1 本は終了時のリーク検査に達していない。別に `Fs.open_reader` の
早期 return・途中終了・トラップ・二重の別名、State と並列ワーカー、共有した
入れ子の列挙型を持つ関数の範囲外トラップを実行し、いずれも報告はない。

### 変更前後（Linux x86-64）

AMD Ryzen 7 8745H、Rust 1.100.0 release、GCC 15.2.0、glibc 2.43。
同じ Stage 2 と、C ランタイムだけを 3d55318 と本変更で入れ替えた CLI・ブリッジを
使った。`bench_stage2_native.py` で予熱 2 回、正逆交互に 10 回。計数は計測用の
別ビルドで 1 回。集中ケースは
[`benchmarks/native/fixed_adt/trees.shiki`](../benchmarks/native/fixed_adt/trees.shiki)
（深さ 12 の木 16 本、葉の構造体、捕捉クロージャ）で、
`--manifest benchmarks/native/fixed_adt/paths.json` で実行する。

| 入力 | `alloc_count` | calloc 要求 | calloc B | `inline_count` | 実行中央値 µs [最小–最大] | RSS KiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| ADT 前 | 3000 | 5001 | 368128 | — | 302.4 [212.7–355.3] | 2804 |
| ADT 後 | 3000 | 4001 | 368128 | 2000 | 320.2 [215.9–343.8] | 2804 |
| 集中 前 | 196608 | 393217 | 31456640 | — | 34919 [34646–37577] | 5088 |
| 集中 後 | 196608 | 196609 | 31456640 | 196608 | 33960 [32489–43401] | 4924 |

ADT は 1 反復あたり列挙型（単一確保へ）、短文字列（従来から単一）、
`Array[Int]`（別確保のまま）を 1 個ずつ作る。変更前の短文字列も 1 回の要求なので、
実際に減ったのは列挙型の 1000 回で、予測どおり。実行時間は分布が重なり差を
判定できない。集中ケースは全所有オブジェクトが対象で、要求数が半減し、
実行中央値は 2.7% 減、RSS は 164 KiB 減った。他の 3 入力の `alloc_count` は同じ。
Slots は構造体 1 個が単一確保になり要求 6 → 5（504 B のまま、`inline_count` 2 は
短文字列を含む）。並列 map は捕捉のない ENV 1 個で要求 34 → 33、要求バイトは
102056 → 102040（ENV の 48 B 減とワーカー表 4 × 8 B 増）。配列は 7 回・8616 B の
まま。この 3 入力の時間差は分布の範囲内で、RSS は 2804 / 2820 KiB で同じ、
並列 map は 3332 → 3296 KiB。
