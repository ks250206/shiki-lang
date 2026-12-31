---
title: ビルドと実行
description: 同じ Shiki プログラムをインタプリタ、WebAssembly、ネイティブ、JavaScript で実行します。
---

配布 ZIP と依存パッケージを手元に用意すれば、インターネット接続も Rust ツールチェーン（`rustc`、`cargo`、`rustup`）も不要です。Native・JIT（実行のみ）・WASI・WasmGC・JS をオフラインでビルド・実行できます。Native と WASI では拡張標準ライブラリと型付き Serde も利用できます。 Native のリンクには C ツールチェーンと OS の SDK、`shiki run --target wasm` には Wasmtime 51、JS と WasmGC の実行には Node.js 24.2 以上を用意してください。 配布 CLI には計算系プロバイダー v1 のネイティブ用アーカイブ、WASI リアクターと実行系を埋め込みます。CI はリポジトリ外に ZIP を展開し、生成した実行ファイルの出力を期待値と照合します。

[CLI をインストール](../start/)したら、次のコードを `square.shiki` に保存します。

```shiki title="square.shiki"
fn square(n: Int) -> Int { n * n }

fn main() effects { Console } {
  println(square(7))
}
```

```text title="実行結果"
49
```

## ネイティブと WASI の単体配布

配布版 CLI のネイティブビルドは、Shiki 自身で書かれた Stage 2 コンパイラから始まります。開発やデバッグには、ポリシーの範囲で全ホスト I/O を使える参照実装の Rust インタプリタ（`shiki run`）が便利です。`@test` 関数は `shiki test`、証明義務は `shiki prove` で確認します。

```text
.shiki
├─ shiki run → Rust interpreter
└─ shiki build (Stage 2)
   ├─ Core IR
   │  ├─ native  → Cranelift → object + shiki-rt → executable
   │  ├─ wasm    → WASI Preview 1 module (default)
   │  ├─ wasip2  → WASI Preview 2 component
   │  └─ wasm-gc → WasmGC module
   └─ js → transpile → standalone ES module (+ optional WebGPU)
```

ネイティブ AOT では、システムのリンカーが Cranelift のオブジェクトと C99 ランタイム `shiki-rt` をリンクします。拡張標準ライブラリが必要な場合は Unix なら `libshiki_providers.a`、MSVC なら `shiki_providers.lib` もリンクします。Preview 1 の直接出力では必要に応じてリアクター `shiki_providers.wasm` をモジュールに組み込みます。これらの[ビルド済みプロバイダー](https://github.com/ks250206/shiki-lang/blob/main/specification/0313-prebuilt-stdlib-provider-archives.md)は CLI に同梱されています。Preview 1 の直接出力を実行するには、GC・関数参照・例外を有効にした Wasmtime 51 以降を使います。

[Host Provider ABI v2](https://github.com/ks250206/shiki-lang/blob/main/specification/0349-host-provider-abi-v2.md) は、ファイルリーダーなどの資源をネイティブコードが所有し、解放する手順を定めます。ファイル、ストリーム、子プロセスは C99 ランタイムが同じ規則で扱います。タスクや `Channel`・`Mutex` などを使うプログラムだけが、[タスク実行器](https://github.com/ks250206/shiki-lang/blob/main/specification/0352-native-task-executor.md)のアーカイブ `libshiki_host_providers.a`（MSVC では `shiki_host_providers.lib`）をリンクします。純粋な計算や計算系プロバイダー v1 のみを使うプログラムには不要です。

Stage 2 は `pub macro` を定義元のスコープで展開します。`import packing as p` なら `p.round_up!(37, 8)`、`import packing.{round_up}` なら `round_up!(37, 8)` と呼び出せます。マクロを `pub import` で再公開することはできません。定義元の非公開ヘルパーマクロだけを変更した場合も、次のビルドで呼び出し側が更新されます。

リポジトリのルートで `shiki build examples/imported-macro/main.shiki --target native --pipeline core -o round-up` を実行すると、生成したプログラムは `40`、`8`、`7` を順に出力します。

ネイティブ AOT は `F64` の `tan`・`asin`・`acos`・`atan`・`sinh`・`cosh`・`tanh`・`cbrt` を直接リンクします。これらの関数は [ADR 0135](https://github.com/ks250206/shiki-lang/blob/main/specification/0135-shared-transcendental-functions.md) に従い、インタープリターと同じ演算順で計算します。

### ビルド経路を確認する

```sh
shiki build square.shiki --target native --pipeline auto --explain
SHIKI_PIPELINE_TRACE=routes.jsonl shiki build square.shiki --target native --pipeline core
```

`shiki build --target native` は、既定で機械語だけの実行ファイルを作ります。インタプリタもソース本文も入りません。直接出力の対応範囲を超えたプログラムは、位置を示す `SHK-B001` でビルドを止め、実行ファイルを書きません（[ADR 0368](https://github.com/ks250206/shiki-lang/blob/main/specification/0368-native-aot-default-no-fallback.md)）。型エラーなど、プログラム自体の誤りでもビルドは止まります。`--pipeline core` は同じ経路を明示する指定で、`--explain` は選んだ経路を表示します。`SHIKI_PIPELINE_TRACE` で指定したファイルには、経路が JSON で 1 行ずつ追記されます。この記録はすべてのターゲットで使え、ビルドの内容には影響しません。

```text title="対応範囲を超えたとき"
$ shiki build wide.shiki --target native
wide.shiki:2:17: error[SHK-B001]: stage2 unsupported: unsupported native build: unsupported Core literal; `shiki run` can still run this program
```

ビルドが失敗したとき、`-o` の場所に以前の実行ファイルがあれば、そのまま残ります。新しいファイルができたかどうかは、ファイルの有無ではなく終了コードで確かめてください。

ネイティブビルドは Stage 2 の検査器を使います。ほとんどの誤りは `shiki check` と同じ診断になりますが、文面や位置が違うものや、`@no_alloc` の違反のように Stage 2 がまだ見つけない誤りもあります。配布の前には `shiki check` も実行してください。違いの一覧は ADR 0368 にあります。

開発中の実行と `@test` には、これまでどおり `shiki run` と `shiki test` を使います。どちらも参照実装のインタプリタで動くため、`SHK-B001` になるプログラムも実行できます。証明は `shiki prove` が Z3 などのソルバーで確かめます。プログラムは実行しません。

Preview 1 モジュール（`--target wasm` および `--target` 省略時の既定 `shiki build`）の `auto` も直接出力のみを行い、インタプリタ同梱へ自動では切り替えません（[ADR 0373](https://github.com/ks250206/shiki-lang/blob/main/specification/0373-phase15-no-wasip1-fallback.md)）。対応範囲を超えたプログラムや 50,000 式を超える単一関数は元ソースの位置を示す `SHK-B001` で終了し、出力ファイルを書きません（前回ビルドの古い `.wasm` ファイルがある場合も削除します）。`core` は同じ直接経路を明示し、`legacy` だけが明示的に [ADR 0314 の実行系](https://github.com/ks250206/shiki-lang/blob/main/specification/0314-zero-runtime-cargo-rustc-build-pipeline.md)を同梱します。

ネイティブの Core 経路では、明示した `const N: Nat` 引数ごとに関数を具体化し、異なるテンソルの次元を区別します。Stage 2 では自由関数、`impl[const N: Nat]` ブロック、および固有 `impl` メソッドの本体・契約・クロージャ内で `const N: Nat` を読み取り専用の `Int` 値として直接参照でき（[ADR 0394](https://github.com/ks250206/shiki-lang/blob/main/specification/0394-const-nat-value-reference.md)、`trait` 宣言・`trait` メソッド上の `const N: Nat` は引き続き `SHK-P001` 対象外）、単相化時に各具体値がそのまま整数リテラルへ置換されます（実行時引数の追加なし）。`size[3]()` と `size[5]()` のように異なる `Nat` 値は Native Core・WasmGC・WASI・JS Core・Core VM の全経路で常に別々に具体化されます。`N = 1` のような再代入は `SHK-T004` で拒否され、同名のモジュール `const N` は `const N: Nat` パラメータに隠蔽されます。`a ?? b` は `a` を一度だけ評価し、`None` のときだけ `b` を評価します。両辺が `Option[Int]` なら結果も `Option[Int]` です。`a` が `Option[Option[Int]]` の `Some(None)` で、`b` が `Option[Int]` なら、`b` を評価せずに `None` を返します。文字列の接頭辞、構造体、名前付きフィールドを持つ列挙型のバリアントにはガード付きパターンが使えます。ガードが偽なら、対象の式を評価し直さずに次の腕へ進みます。

Preview 1 の明示的な `--pipeline legacy` 同梱実行系は `shiki.wasm` です。パッケージ化の前に `check_bundle(wasm=true)` が、プログラム内で処理されずホストに届く `Fs`・`Http`・`Sql` などの呼び出しを拒否します。Preview 1 の直接出力では許可されたディレクトリを使えます。[Preview 2 と WasmGC](../../reference/targets/) は AOT 専用で、`--pipeline legacy` 自体を受け付けません。

明示的な `--pipeline legacy` で実行系を同梱した成果物は **ソース本文と診断用パス** を含み、元のプロジェクトがなくても実行できます。WASI のスナップショットは長さを含めて 16 MiB までです。既定の `shiki build`（`wasm`）で生成した直接モジュールを実行するには、Wasmtime 51 以降で GC・関数参照・例外を有効にします（`wasmtime run -W gc=y,function-references=y,exceptions=y app.wasm`）。WASI 0.2 のコマンドには `--target wasip2`、純粋な公開関数を持つ型付きライブラリには `--target component` を使います。どちらも直接生成できます。

### インタプリタを同梱する方式は非推奨

`shiki build --target native --pipeline legacy` および `shiki build --target wasm --pipeline legacy`（`--target` 省略時を含む）は、以前の版と同じく、インタプリタとソース本文を 1 つの成果物にまとめます。今後の版で廃止する予定のため、ビルドのたびに警告 `SHK-B007` を標準エラーへ表示します。`SHIKI_PIPELINE=legacy` を設定した場合も同じです（[ADR 0368](https://github.com/ks250206/shiki-lang/blob/main/specification/0368-native-aot-default-no-fallback.md)・[ADR 0373](https://github.com/ks250206/shiki-lang/blob/main/specification/0373-phase15-no-wasip1-fallback.md)）。

ビルドが `SHK-B001` で止まるようになったときは、次の順に対応してください。

1. 診断に応じてコードやターゲットを変更します。例えば、WASI でネットワークを使う場合は `--target wasm` から `--target wasip2` に切り替えます。50,000 式を超える関数は、複数の関数に分割するか、大きなテーブルを外部ファイルから読み込むようにします。
2. 配布が不要なら `shiki run` で実行します（`shiki run`、`shiki test`、`shiki prove` の挙動は変わりません）。
3. すぐに書き換えられない場合に限り `--pipeline legacy` を付け、対応してほしい機能を [Issue](https://github.com/ks250206/shiki-lang/issues) で知らせてください。

ネイティブの実行ファイルと、同梱した実行ファイルは、どちらも `--policy FILE`、`--format=json`、`--` 以降の引数を受け取ります。

[Phase 12](https://github.com/ks250206/shiki-lang/issues/567) ではネイティブビルドの主経路を Stage 2 に移し、性能を改善しました。[計測結果](https://github.com/ks250206/shiki-lang/blob/main/benchmarks/native/phase-12.ja.md)に、変更前・Go・CPython との比較と、まだ遅い処理をまとめています。[Phase 13](https://github.com/ks250206/shiki-lang/issues/582) では、既定のネイティブビルドからインタプリタへの自動の切り替えを廃止しました。実行ファイルの大きさ、起動時間、ビルド時間、実行時間の比較は [ADR 0368](https://github.com/ks250206/shiki-lang/blob/main/specification/0368-native-aot-default-no-fallback.md) にあります。

## GPU と WebGPU

リンカーが GPU プロバイダを見つけられるよう、ZIP 展開時のディレクトリ構成を保ちます。単体実行ファイルには `shiki build model.shiki --target gpu -o model` を使います。ブラウザ向けの [WebGPU](../../reference/targets/#webgpu) には `--target js --webgpu` または `--target wasm-gc --webgpu` を指定します。`@bench` の付いた関数は `shiki bench model.shiki --target cpu,gpu` で比較できます。

## 4つの方法で実行する

`shiki run` は標準でインタプリタを使用します。Stage 2 の直接出力ではネイティブ実行にリンカー、Wasm 実行に Wasmtime 51 以降を使います。

```sh
wasmtime --version
shiki run square.shiki
shiki run square.shiki --target native
shiki run square.shiki --target wasm
shiki run square.shiki --target js
```

どのコマンドも `49` を出力します。コンパイルする場合も、整数のオーバーフローや契約違反は実行時に検査します。

JavaScript を実行する場合は Node.js 24.2 以降を使います。ライブラリを作る場合は [ES Modules と TypeScript の型宣言](../javascript/) や [ブラウザ向け Wasm と他言語連携](../interop/) を参照してください。

### JavaScript の生成経路

`shiki run square.shiki --target js --pipeline core` で検証済みの Core IR から実行できます。`build` と TypeScript パッケージにも同じ指定が使えます。既定の `auto` はプログラム全体を実行前に判定し、F64 や自動微分など Core 未対応の機能があれば従来の生成器を使います。`core` はその場合、実行やファイル出力の前に `SHK-B001` で停止します。比較には `--pipeline legacy` を使います。

生成した ES モジュールを import するだけでは `main` は動きません。明示的に `main()` を呼ぶか、通常のビルド成果物を Node.js で直接実行します。`.js.map` の列は UTF-16 単位、JSON 診断の範囲は元の UTF-8 バイト位置です。

## 成果物を保存する

```sh
shiki build square.shiki --target wasm -o square.wasm
shiki build square.shiki --target native -o square
./square
```

Windows では実行ファイル名を `square.exe` にします。`wasm` は WASI Preview 1 に対応したモジュールです。Node.js の WebAssembly API で検証してから保存します。ブラウザ上の [Playground](../../playground/) は、入力を直接評価する WebAssembly 版インタプリタを使っています。

Wasm モジュールの呼び出しの深さの上限はインタプリタと同じ 10,000、値の入れ子の深さの上限は 10,000 です（[ADR 0153](https://github.com/ks250206/shiki-lang/blob/main/specification/0153-wasi-depth-limits.md)）。`shiki run --target wasm` は 256 MiB のスタックを持つスレッドでモジュールを動かします。保存したモジュールを Wasmtime で動かすときは、`-W max-wasm-stack=268435456` と `--env SHIKI_WASM_STACK=268435456` を一緒に指定してください。指定しない場合、モジュールは Wasmtime の既定の 512 KiB を仮定し、エンジンのスタックが尽きる前に `SHK-R005` で止まります。詳しくは [Wasm エンジンとスタック](../../reference/targets/#wasm-エンジンとスタック) を参照してください。

保存した実行ファイルや Wasm モジュール、`node` で実行した JavaScript モジュールも、実行時エラーを `shiki run` と同じ `square.shiki:3:9: error[SHK-R001]: integer overflow` の形で標準エラーに出し、終了コード `1` で終わります。成果物は位置の表示のために、読み込んだソースファイルのパスと各行の先頭の位置を持ちます（ソースの本文は含みません）。

## Cranelift で開発用の実行ファイルを作る

```sh
shiki build app.shiki --target native --pipeline core -o app
shiki build app.shiki --target native --pipeline core -o app.o
```

JIT と開発用オブジェクト出力は、Core IR に変換できる範囲で、検査付き整数演算、比較とアサート、構造体、列挙型、ガード付き match、クロージャ、動的呼び出し、配列、文字列、ビュー、契約、`?`、`defer`、`errdefer`、Console 出力に対応します（[ADR 0277](https://github.com/ks250206/shiki-lang/blob/main/specification/0277-native-composites-cleanup-and-switchover.md)）。未対応のプログラムは SHK-B001 で停止します。`.o` と `.obj` の出力は Cranelift だけが扱います。`.o` と `.obj` はリンク前のオブジェクトです。診断用のファイルパスを含みます。実行ファイルには `--format=json` を渡せます。

ネイティブビルドでは、次の基本操作も Stage 2 がそのまま変換します。結果、`Map`・`Set` の並び、診断の文面と位置はインタプリタと同じです（[ADR 0362](https://github.com/ks250206/shiki-lang/blob/main/specification/0362-native-basic-operations.md)）。

- `Int` の `**`・`gcd`・`clamp`・`checked_*` などと、`F64` の数学関数。
- `U8`〜`U128`、`I8`〜`I32`、`I128` の範囲検査付き演算。
- 単位付きの数と複素数の演算、`std.exact` の演算子。
- `cmp`・`min`・`max` と整列。利用者が実装した `Ord` にも従います。
- `sum`・`scan`・`windows`・`chunks`・`partition`・`group_by_key` など、`Array` と `Iterator` の操作。
- `Map.from`・`Set.from`・`EnumMap`・`Deque`・`BinaryHeap`・`SortedMap`・`SortedSet`。
- `{:>8.2f}` のような書式指定、`panic`・`todo`・`unreachable`。

Native と JIT では、`F64`、`Array[F64]`、F64 と F32 のテンソル、それらを含むタプルと構造体に `grad`・`value_and_grad`・`hvp` を使えます。1 階微分の入れ子は 2 階まで扱えます。`F64.second_derivative` と、スカラーおよびテンソルの `stop_gradient()` にも対応します。テンソルの要素ごとの四則演算、`sum`、`matmul` などは、スカラー演算ごとにテープに記録します。大きな行列の積ではテープの上限に達することがあります。

Native と `--target jit`（`shiki run` と `shiki test`）では、F32 と F64 のテンソルの行列分解、`solve`、`least_squares` に対応しています。

テンソルの行ごとの集約・`softmax`、テスト用のハンドラには対応していません。ドキュメントのどの例が動かないかは、理由とともに [`scripts/native_coverage.json`](https://github.com/ks250206/shiki-lang/blob/main/scripts/native_coverage.json) に記録しています。

ネイティブ AOT では、配列・構造体・列挙型・`Map` の比較を含む `assert` が失敗すると、比較式の位置に左右の値を表示します。各値は先頭 80 文字までで、続きがあるときは `...` が付きます。左右の式は左から順に 1 回ずつ評価し、失敗時だけ表示用の文字列を作ります。

開発用の実行ファイルには `shiki-rt` の C99 ランタイムをリンクします。Cranelift はコンパイラだけが使用します。Console 出力には Regex や暗号のライブラリは不要です。リンク前と起動時に ABI の版を照合し、不一致なら `SHK-B002` で停止します。古いオブジェクトは同じコンパイラで再生成してください。起動時の診断も `--format=json` で取得できます。 ([ADR 0286](https://github.com/ks250206/shiki-lang/blob/main/specification/0286-shiki-rt-separation-and-abi-versioning.md))

初回は同梱の C99 ランタイムをコンパイルし、次回からそのオブジェクトを再利用します。どちらも rustc と Cargo は不要です。Linux は cc（GCC または Clang）、リンカと libc 開発ファイル、macOS は Xcode Command Line Tools、Windows は clang.exe、MSVC の link.exe、CRT と Windows SDK が必要です。`CC` でドライバ、`SHIKI_CACHE_DIR` でキャッシュの絶対パスを指定できます。

Linux で文字列や `Map` を多く使うプログラムは、`--cc clang` を付けてビルドすると速くなることがあります。GCC 13 と Clang 18 を比べた測定では、[k_nucleotide と 1brc](https://github.com/ks250206/benchmarks-shiki) の実行時間が 3〜4 割短くなりました。計算結果は同じです。

Native と JIT の Cranelift 最適化は既定で `speed` です。比較測定には `SHIKI_CRANELIFT_OPT_LEVEL=none` または `speed_and_size` を指定できます。コンパイラの自己ビルドと `--save-temps` では再現性のため既定値を使います。

C ランタイムは `-O3` でコンパイルします。利用する標準ライブラリに応じた定義を含むソース、ターゲット、C ドライバ、コンパイル引数が変わると、別のキャッシュ項目を使います。キャッシュが書き込めない場合もビルドを続行します。ランタイムを再利用した場合も `--save-temps` の指定先には `runtime.c` と `runtime.o` の両方を保存します。

Stage 2 のビルドでモジュールの再利用を調べるには `SHIKI_CACHE_TRACE=1` を設定します。比較用にキャッシュを無効にする場合は `shiki build square.shiki --no-cache` を使います。保存先などは [CLI リファレンス](../../reference/cli/#インクリメンタルビルド) を参照してください。

Apple M4 Max、macOS 27.2.1 で小規模例を各 25 回測定しました。CLI 起動からリンク完了までの中央値（p95）は空キャッシュで 99.5 ms（163.0 ms）、再利用時で 64.1 ms（123.3 ms）でした。[ADR 0275](https://github.com/ks250206/shiki-lang/blob/main/specification/0275-cranelift-object-emission-and-dev-linking.md) に再現手順があります。

Native は Cranelift と C99 ランタイムを使用します。拡張標準ライブラリには同梱のプロバイダーをリンクします。

### Shiki から Core をリンクする

開発用の例は今回の実行に必要なポリシーを作り、Shiki の `link` を起動します。Shiki が `core.json` を書き、作業ディレクトリだけを `shiki_emit_v1` に渡して C99 ドライバーを実行し、成功時に出力をアトミックに置き換えます。Python は不要です。信頼できるチェックアウト、出力先、コンパイラライブラリ（macOS は `libshiki_compiler.dylib`、Linux は `libshiki_compiler.so`、Windows は `shiki_compiler.dll`）を使ってください。`CC` は単一の実行ファイルで、既定は `cc`、Windows は `clang` です。Windows では出力名を `demo.exe` にします。Core のエラーは `SHK-B001`、ABI・リンク・ファイル操作のエラーは `SHK-B002` です。 ([ADR 0292](https://github.com/ks250206/shiki-lang/blob/main/specification/0292-compiler-c-abi-and-shiki-linker-driver.md))

```sh
cargo build -p shiki-cli
cargo run -p shiki-cli --example link_core -- ./demo < crates/shiki-cli/tests/selfhost_link/minimal.json
./demo
```

## ホスト操作とポリシー

Stage 2 のネイティブビルドでは、ファイル、ストリーム、環境変数、子プロセス、OS の乱数、ホストの情報、シグナルを使えます。操作の結果、エラーの文言、後始末の順序はインタプリタと同じです。権限はビルド時ではなく、実行するたびに `--policy` で渡します。

```shiki
// report.shiki
import std.process as process

async fn report() -> Result[Unit, String] effects { Async, Console, Environment, FileSystem, Process } {
  let dir = await Fs.create_temp_dir("report-")?
  let out = await Fs.create_writer(dir + "/lines.txt")?
  defer { println(await Io.close(out)) }
  let lines = await Fs.lines("input.txt")?
  while true {
    match await Fs.next(lines)? {
      Some(line) => await Io.write(out, line.trim() + "\n")?,
      None => break,
    }
  }
  await Io.flush(out)?
  await Fs.replace_text("report.txt", await Fs.read_text(dir + "/lines.txt")?)?
  println(await Env.get("REPORT_NAME")?)
  println(await process.run(process.command("/bin/echo").with_args(["done"]))?.stdout)
  Ok(())
}

async fn main() effects { Async, Console, Environment, FileSystem, Process } {
  println(await report())
}
```

```text title="実行結果"
Err("permission denied: Fs.create_temp_dir")
```

ポリシーがないと最初の操作で止まり、ファイルは変わりません。次のポリシーを `policy.json` に保存して実行します。

```json
{
  "files": {"root": "data", "allow": ["read", "create", "modify"], "temp": "tmp"},
  "environment": ["REPORT_NAME"],
  "spawns": [{"argv": ["/bin/echo", "done"]}]
}
```

```sh
mkdir -p data/tmp && printf ' a \n b\n' > data/input.txt
shiki build report.shiki --target native --pipeline core -o report
REPORT_NAME=daily ./report --policy policy.json
```

```text
Some("daily")
done

Ok(())
Ok(())
```

`data/report.txt` ができ、一時ディレクトリはプログラムの終了時に消えます。

| ポリシーのキー | 許可する操作 |
| --- | --- |
| `files`、または `read_root`・`create_root`・`modify_root` | `Fs` と、`Fs` で開いたストリームの `Io`。一時ファイルには `files.temp` |
| `file_limit` | 1 回で読み書きする量の上限。既定は 4 MiB |
| `environment` | `Env.get`・`Env.list` に見せる変数名 |
| `processes`、`spawns` | `Process.run`、`Process.spawn`。引数全体、環境変数、作業ディレクトリ、標準入力の有無まで一致する場合だけ起動 |
| `starts` | [`std.process` の `start`](../process/)。ディレクトリ単位の許可、ファイルへの出力、最大 7 日の期限 |
| `timeout_ms` | 子プロセスを待つ時間。10 秒を超える値は `Task.sleep` の上限にもなる |
| `system`、`signals` | `Sys.*` の項目と、`Signal.listen` で受け取るシグナル |
| `random` | `Random.bytes`、`std.uuid`・`std.ulid`・`std.nanoid` の生成関数 |
| `clock` | `false` で時刻の読み取りを拒否 |
| `c_functions` | [`extern "C"` の関数](../async/)の呼び出し。配列の要素数の上限は関数ごとに `array_limit` で指定 |

相対パスはポリシーファイルのあるディレクトリが基準です。未知のキーや不正な値があると、プログラムを始めずに終了コード 2 で止まります。

ハンドル（`FileReader`・`FileWriter`・`FileLines` など）の複製は 1 つの読み書き位置を共有し、どれか 1 つを閉じるとすべて閉じます。閉じ忘れたハンドルと一時ファイルは、`Err`、トラップ、`Cli.exit` のどれで終わっても解放されます。ハンドル同士は比較できません。

- Windows の Native Core では、`Env.get`、`Env.list`、`Random.bytes`、`Uuid.v4`、`Sys.*` に加え、`fs.write_at`、一時ファイル・ディレクトリ、ストリーム圧縮・アーカイブのファイル出力を含む `Fs` 操作を利用できます。権限は `--policy` で指定します。読み取り専用のルートにはローカルの NTFS または ReFS、作成・変更・一時領域にはローカルの NTFS が必要です。`Process.*` と `Signal.*` は引き続き Core ビルドとオブジェクト出力で `SHK-B001` になります。
- Native、WASI Preview 1 / 2 のコマンド、Node.js では `std.cli.parse` が静的スキーマを生成します。ヘルプとバージョンの表示は終了コード 0、引数エラーは標準エラー出力と終了コード 2 です。型付き CLI の Preview 2 コマンドには `wasi:cli/exit@0.2.12` が必要です。Wasm-GC と HTTP プロキシでは `SHK-B001` になります。
- `shiki run --target js` と `node tool.mjs -- ARGS` は標準入力とプログラムの終了コードを引き継ぎます。モジュールをインポートしただけではコマンドは実行されません。型付きコマンドを組み込むときは `args`、`stdout`、`stderr`、`exit` を明示します。
- `Cli.stdin`、`Cli.read_frame`、文字コードを指定する `Fs.lines`、`std.sys.with_temp_dir`、テスト用のハンドラは未対応です。`--pipeline core` では `SHK-B001` になります。
- ネイティブのファイル操作はシンボリックリンクをたどりません。`cpu_count` は cgroup の割り当てではなく、使用できる CPU の数を返します。Windows では全プロセッサグループのアクティブな論理プロセッサを数えます。
- `std.parquet`・`std.netcdf`・`std.tiff`・`std.zarr`・`std.random` の計算は計算系プロバイダーを使います。`std.hdf5` の `inspect` と `decode` も同じです。`std.columnar` と `std.hdf5` の `Bridge` は従来どおり Python スクリプトを子プロセスで呼び出します。

## ネイティブのサーバーとデータベース

`Tcp`・`Udp`・`Dns`・`Http`・`Https`・`WebSocket`・`Sql`・`Db` と、それらを使う `std.net`・`std.http`・`std.web`・`std.sql`・`std.db` は、Linux、macOS、Windows の単体の実行ファイルでも動きます。Windows ではループバック接続とローカルのデータベースで動作を確認しています。macOS では、まだ `selfhost_net` を専用の CI ジョブで実行していません。SQLite と TLS の実装は実行ファイルに入るため、配布先に別のライブラリは要りません。

```shiki title="server.shiki"
module main

import std.http
import std.web

struct Note { id: Int, title: String }

async fn handle(req: http.Request) -> Result[http.Response, String] effects { Async, Database } {
  if req.path != "/notes" {
    return http.text(404, "not found")
  }
  let rows: Array[Note] = await Sql.transaction("notes", [[]])?
  http.json(200, Json.encode(rows)?)
}

async fn serve() -> Result[Unit, String] effects { Async, Database, Network } {
  let server = await Http.listen("127.0.0.1:18082")?
  await web.serve_async(server, handle, 0)
}

async fn main() effects { Async, Console, Database, Network } {
  println(await serve())
}
```

```json title="policy.json"
{
  "listen": ["127.0.0.1:18082"],
  "database": {
    "path": "notes.sqlite3",
    "transactions": {"notes": ["SELECT id, title FROM note ORDER BY id"]}
  }
}
```

```sh
python3 - <<'PY'
import sqlite3
with sqlite3.connect("notes.sqlite3") as db:
    db.executescript("""CREATE TABLE note(id INTEGER PRIMARY KEY, title TEXT NOT NULL);
INSERT INTO note(title) VALUES ('first'), ('second');""")
PY
shiki build server.shiki --target native --pipeline core -o server
./server --policy policy.json
```

別の端末で `curl http://127.0.0.1:18082/notes` を実行すると、2 件のメモが JSON で返ります。

```json
[{"id":1,"title":"first"},{"id":2,"title":"second"}]
```

ポリシーがなければ `Http.listen` が `Err("permission denied: Http.listen")` を返し、ポートを開きません。ポリシーのキーと検査の規則はインタプリタと同じです。

| ポリシーのキー | 許可する操作 |
| --- | --- |
| `network` | 接続先の `IP:ポート`。`Tcp`、`Http`、`WebSocket` のクライアント |
| `listen`、`http_clients` | 待ち受けるアドレスと、接続を受け付けるクライアントの範囲 |
| `tcp_listen` | `Tcp.listen` で待ち受けるアドレス、クライアントの範囲、同時接続数 |
| `tls`、`tls_listen` | TLS で接続する相手の名前と証明書、サーバーの証明書と鍵 |
| `dns`、`udp` | 調べてよい名前。UDP で使うアドレスと相手 |
| `body_limit`、`receive_limit`、`timeout_ms` | 送信する本文と受信する本文の上限、1 回の操作の待ち時間 |
| `stream_limit`、`idle_timeout_ms` | [ストリーミングする HTTP の本文](../http-streaming/)の合計サイズ、次のデータを待つ時間 |
| `sqlite`、`database` | `Sql` のメモリ内の問い合わせ、登録した操作 |
| `databases` | `Db` の接続先と文。`statements_from` を使うときは [`shiki policy bundle`](../database/) の出力を渡す |
| `http3` | `Http3` で接続する QUIC のアドレス。`network` と `tls` にも同じ相手が必要 |
| `smtp` | `std.email` が使うメールサーバー、通信の保護方法、資格情報を入れた環境変数の名前。アドレスは `network` にも必要 |
| `event_store` | `std.eventstore` が使う 1 つのファイル |
| `serial_ports` | `Serial`・`std.modbus`・`std.scpi` が開くデバイスのパス |
| `webrtc` | `WebRtc` で結ぶループバックアドレスの組 |
| `ai`、`ai_embed`、`ai_rerank`、`ai_stream`、`ai_tools` | `Ai` の操作ごとの接続先とモデル、実行してよいツール |

- 使う機能だけがリンクされます。HTTP だけのサーバーに SQLite や TLS は入りません。機能ごとの大きさは [ADR 0349](https://github.com/ks250206/shiki-lang/blob/main/specification/0349-host-provider-abi-v2.md) にあります。
- `await` で待つタスクはスレッドを手放します。`Sql`・`Db`・`EventStore`・`Serial` の操作と `TcpStream` に対する `Io` は、終わるまでスレッドを使います。
- `Task.timeout` で取り消した通信はその場で終わり、送受信用の領域も解放されます。ソケットは最後の参照がなくなると閉じ、未完了の `Db` のトランザクションは取り消されます。
- `std.email`・`std.eventstore`・`std.mqtt`・`std.modbus`・`std.opcua`・`std.scpi`・`std.ai` と、`Http2`・`Http3`・`Rpc`・`WebRtc` も同じ方法で使えます。
- `Http.serve_once` と、`Http.handle`・`Db.handle` などテスト用の置き換えは、`--pipeline core` では `SHK-B001` になります。サーバーには `web.serve_async` を使い、操作を置き換えるテストはインタプリタで実行します。

## Native と WASI の実行環境

配布版の Stage 2 は Native 向けに Cranelift でオブジェクトを生成し、システムの C コンパイラで同梱の C99 ランタイムをリンクします。`--target wasm` は Preview 1 モジュールを、`--target wasip2` は WASI 0.2 コンポーネントを直接生成します。

~~~sh
shiki build hello.shiki --target wasm -o hello.wasm
wasmtime run -W gc=y,function-references=y,exceptions=y hello.wasm
~~~

WASI でスループットを重視する場合は `wasmtime run` に `-C collector=copying` を追加します。特に起動時間が重要な場合は、実際の処理で既定の `drc` と比較してください。

Wasm への直接出力では JSON・CSV・TOML・YAML の型付きコーデックを生成します。`wasi:http` のハンドラーには `wasip2` を指定します。

`wasm`・`wasip2`・`wasm-gc` では、Stage 2 がビルドのたびに現在のソースを読みます。依存関係を含むグラフがキャッシュに一致すると、コード生成と計算ライブラリの検査を省きます。Preview 2 のコンポーネントは毎回組み立てます。`SHIKI_CACHE_TRACE=1` で再利用の有無を確認できます。`--no-cache` を付けると、キャッシュを読み書きせずに同じバイト列を生成します。保存先は [CLI リファレンス](../../reference/cli/) を参照してください。

## 値のコピーが起きる場所を確かめる

配列や構造体は値なので、更新しても別の変数から見た値は変わりません。処理系は変数を最後に使う箇所で値を移動し、ほかに持ち主がいなければ `push` や `insert`、フィールドへの代入をコピーせずにその場で行います。関数に渡した配列や、ループで更新する構造体のフィールド、文字列の `s += t`、マップの `upsert` と `update` も対象で、JavaScript の Core 経路では配列の更新時にコピーを作ります（[ADR 0127](https://github.com/ks250206/shiki-lang/blob/main/specification/0127-in-place-collection-loops.md)）。注釈は要りません。

構造体の変数をこの後も使う場合でも、読んだフィールドを以降で読まなければ、そのフィールドだけを移動します。`p.xs = grow(p.xs)` のように同じフィールドへ代入し直す場合や、`let mut xs = self.xs` で取り出したあと `S { xs: xs, ..self }` で戻す場合は、配列をコピーせずに更新します（[ADR 0228](https://github.com/ks250206/shiki-lang/blob/main/specification/0228-field-moves.md)）。

ネイティブの Core 経路では、フィールドが複数あっても、配列、タプル、`Option`、`Map` の中にあっても同じです。`s = St { xs: s.xs.push(i), ..s }`、`grid[r][c] = v`、`m[k] .= push(x)`、`g.nodes[u].edges .= push(e)`、`a = a.swap(i, j)`、`a = a.take(n)` は、ほかの変数がその値を持っていなければ要素をコピーしません。`defer` や効果ハンドラーが更新前の値を読む場合は、読む値を守るためにコピーします（[ADR 0348](https://github.com/ks250206/shiki-lang/blob/main/specification/0348-liveness-and-ownership.md)）。

プログラムで定義した関数の呼び出しでは、変数の引数をほかの引数の後に読みます。`nn = connect(nn, nn.ins, k)` のように変数を渡した後の引数でそのフィールドを読んでも、`nn` はこの呼び出しで最後に使われるので移動し、`connect` の中の更新はコピーしません（[ADR 0240](https://github.com/ks250206/shiki-lang/blob/main/specification/0240-late-variable-arguments.md)）。引数を評価する順は変わりますが、変数の読み取りには効果がないので結果は同じです。

`wasm`・`wasip2`・`wasm-gc` では、ループで `xs = xs.push(x)` と書き、更新前の値をもう使わないとき、同じバッファを再利用できます。`array-growth` が有効で再利用が続けば、要素数 2²⁴ まで 1 回の追加は償却 O(1) です。更新前の値やビューを残すと再びコピーが必要になることがあります。上限を超えると追加のたびに必要な長さだけ確保します。詳しくは [Wasm の標準ライブラリ](../../reference/targets/#wasm-の標準ライブラリ) を参照してください。

配列や文字列の一部を読むだけなら、`substring` や `slice` で複写する代わりに、元の記憶域を共有するビュー `Slice[T]`・`StrView` を使えます。`local` を付けた引数や束縛は外へ出ないことを型検査器が確かめ、ネイティブと WASI では局所変数のビューのメソッドと添字を参照カウントを増減せずに実行します（[ゼロコピーのビューと local](../local-views/)）。ビューが生きている間に元の配列を更新すると、その記憶域は共有されているのでコピーになります。

`--explain` は、更新がコピーになる箇所と理由を `SHK-B005` の注記で示します。篩型の検査を省いた箇所は [`SHK-B008`](../checked-records/#実行時の検査が省かれる場所を確かめる) で示します。

```shiki
fn main() effects { Console } {
  let xs = [1, 2]
  let ys = xs.push(3)
  println((xs, ys))
}
```

```text
copies.shiki:3:12: note[SHK-B005]: xs.push(..) copies 'xs' instead of updating it in place: 'xs' is used again at line 4
```

Native の `--explain` は、配列の要素から取り出した値も調べます。`let mut q = rs[0].items` の `q` に加えた後で `rs[0]` をまた使うと、「`'rs[0].items' (line 2) still belongs to 'rs[0]', which is used again at line 4`」のように、共有している式と次に使う行を示します（[ADR 0486](https://github.com/ks250206/shiki-lang/blob/main/specification/0486-native-fma-row-updates-and-scale-free-rank.md)）。

理由には、後でまた使う（`used-later`）、ループの次の反復で使う（`next-iteration`）、別の変数と共有している（`shared`）、呼び出し元がまだ使う引数（`argument`）、`for` が古い値を走査中（`iterated`）、クロージャーの捕捉、`defer`、事後条件などがあります。`--format json` では各行が診断の JSON で、`copy` フィールドに変数、更新、理由、関係する位置が入ります。理由の位置が更新と別のファイルにあるときは、`line 29` ではなく `src/helper.shiki:29` のようにパス付きで示します。`Int`・`F64`・`Bool`・`String` やペイロードのない列挙型のように、更新でその場で書き換える部分を持たない値は、ほかの変数と共有しないので理由になりません（[ADR 0232](https://github.com/ks250206/shiki-lang/blob/main/specification/0232-explain-copies-without-storage.md)）。共有していても、更新が書き換える部分を共有していなければ理由になりません。`c = c.push(a[i])` が書き換えるのは `c` の外側の配列だけなので、行を `a` と共有していてもコピーしません（[ADR 0239](https://github.com/ks250206/shiki-lang/blob/main/specification/0239-explain-copies-by-written-type.md)）。コピーしても結果は同じなので、注記は性能を調べるときだけ気にすれば十分です。詳しい規則は [ADR 0105](https://github.com/ks250206/shiki-lang/blob/main/specification/0105-uniqueness-inference.md) にあります。

[実行時間の測定と ABI](../profile/) では、ビルド時の情報を JSON に保存して照合する方法を紹介します。

## 開発中の Native ABI

Cranelift JIT とオブジェクト出力では、検証済み Core IR から Native 専用の段階で値の配置と解放手順を決めます。貸し出した引数は呼び出し元が保持し、所有権を移した引数は呼び出された側が失敗時にも処理します。現行のビルド方法や実行経路は変わりません。[ADR 0272](https://github.com/ks250206/shiki-lang/blob/main/specification/0272-native-abi-and-ownership-conventions.md) の共有と早期失敗の例は、リポジトリのルートで `cargo test -p shiki-interpreter --test native_abi` を実行して確認できます。

[ADR 0273](https://github.com/ks250206/shiki-lang/blob/main/specification/0273-shared-cranelift-clif-generator.md) の共通生成器は、当初の Int・Bool・Unit に加えて複合値を扱う関数も Cranelift の中間表現（CLIF）に変換します。ホスト上で `cargo test -p shiki-interpreter --test native_clif` を実行すると、同じプログラムで JIT の実行結果とエラー位置、オブジェクトのシンボルと再配置を検査できます。`shiki run --target jit` と `shiki test --target jit` はこの生成器でプロセス内にコンパイルして実行します（[ADR 0274](https://github.com/ks250206/shiki-lang/blob/main/specification/0274-cranelift-jit-for-run-and-test.md)、[コマンドと診断](../../reference/cli/#cranelift-jit)）。`shiki build --target native --pipeline core` は同じ生成器からホスト向けのオブジェクトを出力し、キャッシュされた C99 開発ランタイムとリンクします（[ADR 0275](https://github.com/ks250206/shiki-lang/blob/main/specification/0275-cranelift-object-emission-and-dev-linking.md)、[Cranelift で開発用の実行ファイルを作る](#cranelift-で開発用の実行ファイルを作る)）。Playground の wasm ビルドには Cranelift を含めません。

### 自己末尾再帰のフレーム再利用

Stage 2 はまず、固定の上限まで整数を 1 ずつ増やす純粋な関数など、有限の自己末尾再帰を探します。Native、Core JS、Wasm-GC と直接 WASI では、これを通常のループに変換できる場合があります。このとき 15,000 回反復してもバックトレースは 1 フレームです。構文木をたどるインタプリタは毎回の呼び出しを数えます。

この変換後に残る再帰について、`shiki build --target native` は関数の最後で自分自身を呼び、その結果をそのまま返す再帰を、1つのネイティブフレームを再利用するループに変換します。例えば `fn sum(n: Int, acc: Int) -> Int { if n <= 0 { acc } else { sum(n - 1, acc + n) } }` が対象です。変換後も呼び出しの深さは論理的に数えます。上限（10,000）、`SHK-R005` の位置、トラップ時のバックトレース、キャンセルとタイムアウトの検査は通常の呼び出しと同じです。変わるのは物理スタックの消費だけで、反復回数によらず一定になります。

対象は、ほかの呼び出し・効果の実行（`println` など）・`defer` を含まない関数です。条件を満たさない再帰、相互再帰、クロージャー経由の呼び出しは通常の呼び出しのままです。`SHIKI_OPT_DISABLE=tail-rec` で変換を止められます。規則の詳細は [ADR 0281](https://github.com/ks250206/shiki-lang/blob/main/specification/0281-core-ir-inlining-and-tail-recursion.md) にあります。

## WasmGC （実験的機能）

```sh
echo 'fn main() effects { Console } { println(6 * 7) }' > scalar.shiki
shiki build scalar.shiki --target wasm-gc -o scalar.wasm
shiki run scalar.shiki --target wasm-gc --pipeline core
```

この例は `42` を出力します。コンパイラが検証済み Core から直接バイナリを生成し、WebAssembly エンジンが読み込み時にモジュールを検証します。実行には Node.js 24.2+ やブラウザ・エッジ環境（Cloudflare Workers・Deno・Bun）向けのポータブルな ES モジュールホスト（`shiki:host` と機能別 `shiki:json`・`shiki:regex`・`shiki:crypto`、Node 固有 API なし）を使います。どちらのコマンドにも rustc と WASI は不要です。生成物は `main` を公開し、`main() -> Result[T, E]` や `Option[T]` が `Err` / `None` を返した場合はインタプリタと同じ `SHK-R011`（終了コード `1`）を報告します。

検証済み Core の検査付き整数演算（ビット演算を含む）、`F64`、`Char`、Bool、Unit、ループ、再帰、契約、構造体、タプル、列挙型（Option・Result を含む）、ガード付き match、配列、UTF-8 文字列、ビュー、クロージャ、`dyn` 呼び出し、後始末ハンドラ、Console に対応します。配列を更新しても、既存の別名やビューからは元の値を読めます。文字列の範囲は Unicode スカラー値単位です。3 つの Wasm ターゲットの `run` と `build` では、`Map`・`Set`・`Deque`・`BinaryHeap`・イテレータ・範囲・単位付き数量と、文字列・数値・コレクション・`Bytes.utf8`/`from_utf8`・ホスト境界メソッドを実装した組み込みプレリュードをリンクします。このため `std.geometry`・`std.graph`・`std.units`・`std.fsm`・`std.markdown` に加え、`std.schema`・`std.serde`（動的 `Value`）・`std.regex`・`std.crypto` を使うプログラムも書き換えなしでインタプリタと同じ出力・診断で動きます（[ADR 0288](https://github.com/ks250206/shiki-lang/blob/main/specification/0288-wasmgc-pure-standard-library.md)・[ADR 0290](https://github.com/ks250206/shiki-lang/blob/main/specification/0290-wasmgc-browser-and-edge-host-interop.md)）。

```sh
shiki run examples/units.shiki --target wasm-gc
```

通常の `wasm-gc` ビルドが出力するのはモジュールだけです。CLI は実行時に `host.mjs` を用意します。経過時間を測るには `Async` と `Clock` を宣言した非同期関数で `await Clock.monotonic_nanos()?` を使います。ホストに組み込む場合は権限を明示してください。詳しくは [WasmGC の時計と非同期処理](../../reference/targets/#wasmgc-の時計と非同期処理) を参照してください。

[自動微分](../autodiff/)（`grad`・`value_and_grad`・`hvp`・`second_derivative`）は `wasm-gc`・`wasm`・`wasip2` で直接生成します。微分する関数の中では `F64` と `F32`・`F64` のテンソルを使えますが、`solve`・`least_squares` と F16・BF16 のテンソルはビルド時に `SHK-B001` になります。微分の外で使えるテンソルの演算は、出力先の対応に従います（[ADR 0370](https://github.com/ks250206/shiki-lang/blob/main/specification/0370-wasm-automatic-differentiation.md)）。

対応が必要なのは `main` から到達するコードだけです。Stage 2 が直接生成するモジュールはホストとの文字列の受け渡しに UTF-8 を使います。`wasm:js-string` をインポートするモジュールでは、ホストが実行環境の対応状況を調べ、必要に応じて JavaScript のポリフィルを提供します。`shiki:host.math`・`shiki:json`・`shiki:regex`・`shiki:crypto`・`shiki:formats` は実際に到達した機能だけをインポートし、ホスト側で機能単位の権限を拒否した場合は実行前に `SHK-B002` で停止します。なお `wasm-gc` の `Regex` は高速経路でホスト JS の `RegExp` を使うバックトラック実行であり、信頼できないパターンに対して Rust `regex` のような線形時間最悪計算量保証は共有しません。型付きの `Json`・`Csv`・`Toml`・`Yaml` コーデックは型ごとに生成され、`Toml` と `Yaml` だけが文法の処理に `shiki:formats` を使います（[ADR 0371](https://github.com/ks250206/shiki-lang/blob/main/specification/0371-wasm-static-codecs.md)）。OS I/O などの未対応機能は `auto`・`core` とも実行前に `SHK-B001` で拒否します。`legacy` 経路はありません。WASI 版と WasmGC 版はともに既定の拡張子が `.wasm` なので、両方を保存するときは出力名を分けてください。
