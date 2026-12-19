---
title: ビルドと実行
description: 同じ Shiki プログラムをインタプリタ、WebAssembly、ネイティブ、JavaScript で実行します。
---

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

## 4つの方法で実行する

`shiki run` は標準でインタプリタを使用します。Stage 2 の直接出力ではネイティブ実行にリンカー、Wasm 実行に Wasmtime 51 以降を使います。Stage 0 の Wasm 経路には Rust の WASI ターゲットと Node.js が必要です。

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

Wasm モジュールの呼び出しの深さの上限はインタプリタと同じ 10,000、値の入れ子の深さの上限は 10,000 です（[ADR 0153](https://github.com/ks250206/shiki-lang/blob/main/specification/0153-wasi-depth-limits.md)）。`shiki run --target wasm` は 256 MiB のスタックを持つスレッドでモジュールを動かします。保存したモジュールを自分で動かすときは、ホストのスタックを 8 MiB 以上にしてください。Node.js なら `new Worker(..., { resourceLimits: { stackSizeMb: 8 } })` のワーカー、Wasmtime なら `wasmtime run -W max-wasm-stack=8388608` です。ホストのスタックが先に尽きると、`shiki run` は最後に入った関数の位置で `SHK-R005` を出しますが、ほかのホストではそのホストのエラーになります。

保存した実行ファイルや Wasm モジュール、`node` で実行した JavaScript モジュールも、実行時エラーを `shiki run` と同じ `square.shiki:3:9: error[SHK-R001]: integer overflow` の形で標準エラーに出し、終了コード `1` で終わります。成果物は位置の表示のために、読み込んだソースファイルのパスと各行の先頭の位置を持ちます（ソースの本文は含みません）。

## Cranelift で開発用の実行ファイルを作る

```sh
shiki build app.shiki --target native --pipeline core -o app
shiki build app.shiki --target native --pipeline core -o app.o
```

JIT と開発用オブジェクト出力は、Core IR に変換できる範囲で、検査付き整数演算、スカラーの比較とアサート、構造体、列挙型、ガード付き match、クロージャ、動的呼び出し、配列、文字列、ビュー、契約、`?`、`defer`、`errdefer`、Console 出力に対応します（[ADR 0277](https://github.com/ks250206/shiki-lang/blob/main/specification/0277-native-composites-cleanup-and-switchover.md)）。範囲外のプログラムは次の節の Core IR から Rust への経路でビルドし、そこでも未対応なら SHK-B001 で停止します。`.o` と `.obj` の出力は Cranelift だけが扱います。`.o` と `.obj` はリンク前のオブジェクトです。診断用のファイルパスを含みます。実行ファイルには `--format=json` を渡せます。

開発用の実行ファイルには `shiki-rt` の C99 ランタイムをリンクします。Cranelift はコンパイラだけが使用します。Console 出力には Regex や暗号のライブラリは不要です。リンク前と起動時に ABI の版を照合し、不一致なら `SHK-B002` で停止します。古いオブジェクトは同じコンパイラで再生成してください。起動時の診断も `--format=json` で取得できます。 ([ADR 0286](https://github.com/ks250206/shiki-lang/blob/main/specification/0286-shiki-rt-separation-and-abi-versioning.md))

初回は同梱の C99 ランタイムをコンパイルし、次回からそのオブジェクトを再利用します。どちらも rustc と Cargo は不要です。Linux は cc（GCC または Clang）、リンカと libc 開発ファイル、macOS は Xcode Command Line Tools、Windows は clang.exe、MSVC の link.exe、CRT と Windows SDK が必要です。`CC` でドライバ、`SHIKI_CACHE_DIR` でキャッシュの絶対パスを指定できます。

Apple M4 Max、macOS 27.2.1 で小規模例を各 25 回測定しました。CLI 起動からリンク完了までの中央値（p95）は空キャッシュで 99.5 ms（163.0 ms）、再利用時で 64.1 ms（123.3 ms）でした。[ADR 0275](https://github.com/ks250206/shiki-lang/blob/main/specification/0275-cranelift-object-emission-and-dev-linking.md) に再現手順があります。

既定の native と `--target native --release` は従来の Rust/LLVM 経路を使います。`--release` と `--pipeline core` は併用できません。WASI の手順は変わりません。

### Shiki から Core をリンクする

開発用の例は今回の実行に必要なポリシーを作り、Shiki の `link` を起動します。Shiki が `core.json` を書き、作業ディレクトリだけを `shiki_emit_v1` に渡して C99 ドライバーを実行し、成功時に出力をアトミックに置き換えます。Python は不要です。信頼できるチェックアウト、出力先、コンパイラライブラリ（macOS は `libshiki_compiler.dylib`、Linux は `libshiki_compiler.so`、Windows は `shiki_compiler.dll`）を使ってください。`CC` は単一の実行ファイルで、既定は `cc`、Windows は `clang` です。Windows では出力名を `demo.exe` にします。Core のエラーは `SHK-B001`、ABI・リンク・ファイル操作のエラーは `SHK-B002` です。 ([ADR 0292](https://github.com/ks250206/shiki-lang/blob/main/specification/0292-compiler-c-abi-and-shiki-linker-driver.md))

```sh
cargo build -p shiki-cli
cargo run -p shiki-cli --example link_core -- ./demo < crates/shiki-cli/tests/selfhost_link/minimal.json
./demo
```

## Rust・WASI の出力経路を選ぶ

`run` と `build` の `--target native` と `--target wasm` では、既定の `--pipeline auto` が `main` から到達する関数を検証済み Core IR から Rust に変換します。配列のビューは更新前の値を保持し、契約違反や範囲外アクセスでも `defer` と `errdefer` を逆順に実行します。

```sh
shiki run square.shiki --target native --pipeline core
shiki build square.shiki --target wasm --pipeline legacy -o square.wasm
```

`F64` など未対応の機能があると、`auto` は実行前にプログラム全体を従来の経路に切り替えます。`core` は `SHK-B001` で停止し、成果物を作りません。実行中のエラーで再実行することはありません。`--bindings` と `--target mir` は従来の経路を使います。`SHIKI_PIPELINE_TRACE=route.jsonl` で実際の経路を記録できます。

## 従来の経路での最適化を確認する

以下の `--explain` は従来の出力器の判定を示します。実際にその経路で比較するには `--pipeline legacy` を指定します。

スカラー、単位付きの量（`Quantity[F64, Meter]` など。温度の目盛りを除く）、平らな配列、タプル、フィールドがこれらの値か別の構造体である構造体、範囲の `for` ループ、精度指定の `format`、配列の一括演算（`add`、`stencil2d` など）、変更しない値だけを捕捉するクロージャーで書かれたプログラムは、値を箱詰めしない速い経路（direct）でネイティブコードになります。クロージャーは `let` で束縛するか、`fn(Int, Int) -> F64` のような関数型の引数に渡す使い方が対象です。名前付き関数も値として渡せます。関数からクロージャーを返す場合や、配列や構造体にクロージャーを入れる場合は完全な実行時の経路になります。

このほか、構造体の `impl` に書いたメソッド（`p.step(dt)`、`P { x: v, ..self }`）と関連関数、範囲・配列・`Map`・`Set` から始まるイテレータの連鎖（`map`・`filter`・`take`・`skip`・`enumerate` などと `collect`・`count`・`sum`・`fold`・`any`・`all`）、`sorted`・`join`・`split`、`Option`・`Result`・`?`・`match`、`return`・`break`・`continue`（ラベル付きを含む）、キーが `Int`・`Bool`・`Char`・`String` の `Map`・`Set`、`Array.filled`、シフト演算子 `<<`・`>>`、複合値の `println` も速い経路に入ります。ペイロードがこれらの値である列挙型（構造体風のヴァリアントを含む）の構築・`match`・`==`・表示・`impl` のメソッド、`Option`・`Result` の `map`・`map_err`・`and_then`・`ok_or`・`unwrap_or_else` などのメソッド、`String` の `to_int`・`to_f64`・`lines`、構造体や列挙型を比べる `assert` も対象です。`Result[構造体, String]` を返して `?` で伝える関数もそのまま速い経路に入ります（[ADR 0252](https://github.com/ks250206/shiki-lang/blob/main/specification/0252-direct-enums-and-result-methods.md)）。ジェネリックな列挙型、自分自身を含む列挙型、ジェネリック関数、契約、ジェネレータと非同期関数、`String` の `len` は対象外です。それ以外の構文が 1 つでもあると、プログラム全体が完全な実行時の経路になります。`--explain` を付けると、どちらになったかと、外れた原因の位置を示します。`--target wasm` も同じ速い経路を使い、`--explain` を付けられます。

```sh
shiki build square.shiki --target native --explain -o square
```

```text
square.shiki:3:3: note[SHK-B004]: native code uses the full runtime because of a for loop that is not over a range
```

この例では、配列を直接回す `for x in xs` を `for i in 0..<xs.len()` に書き換えると速い経路に入ります。

## 値のコピーが起きる場所を確かめる

配列や構造体は値なので、更新しても別の変数から見た値は変わりません。処理系は変数を最後に使う箇所で値を移動し、ほかに持ち主がいなければ `push` や `insert`、フィールドへの代入をコピーせずにその場で行います。関数に渡した配列や、ループで更新する構造体のフィールド、文字列の `s += t`、マップの `upsert` と `update` も対象で、JavaScript の Core 経路では配列の更新時にコピーを作ります（[ADR 0127](https://github.com/ks250206/shiki-lang/blob/main/specification/0127-in-place-collection-loops.md)）。注釈は要りません。

構造体の変数をこの後も使う場合でも、読んだフィールドを以降で読まなければ、そのフィールドだけを移動します。`p.xs = grow(p.xs)` のように同じフィールドへ代入し直す場合や、`let mut xs = self.xs` で取り出したあと `S { xs: xs, ..self }` で戻す場合は、配列をコピーせずに更新します（[ADR 0228](https://github.com/ks250206/shiki-lang/blob/main/specification/0228-field-moves.md)）。

プログラムで定義した関数の呼び出しでは、変数の引数をほかの引数の後に読みます。`nn = connect(nn, nn.ins, k)` のように変数を渡した後の引数でそのフィールドを読んでも、`nn` はこの呼び出しで最後に使われるので移動し、`connect` の中の更新はコピーしません（[ADR 0240](https://github.com/ks250206/shiki-lang/blob/main/specification/0240-late-variable-arguments.md)）。引数を評価する順は変わりますが、変数の読み取りには効果がないので結果は同じです。

配列や文字列の一部を読むだけなら、`substring` や `slice` で複写する代わりに、元の記憶域を共有するビュー `Slice[T]`・`StrView` を使えます。`local` を付けた引数や束縛は外へ出ないことを型検査器が確かめ、ネイティブと WASI では局所変数のビューのメソッドと添字を参照カウントを増減せずに実行します（[ゼロコピーのビューと local](../local-views/)）。ビューが生きている間に元の配列を更新すると、その記憶域は共有されているのでコピーになります。

`--explain` は、更新がコピーになる箇所と理由を `SHK-B005` の注記で示します。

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

理由には、後でまた使う（`used-later`）、ループの次の反復で使う（`next-iteration`）、別の変数と共有している（`shared`）、呼び出し元がまだ使う引数（`argument`）、`for` が古い値を走査中（`iterated`）、クロージャーの捕捉、`defer`、事後条件などがあります。`--format json` では各行が診断の JSON で、`copy` フィールドに変数、更新、理由、関係する位置が入ります。理由の位置が更新と別のファイルにあるときは、`line 29` ではなく `src/helper.shiki:29` のようにパス付きで示します。`Int`・`F64`・`Bool`・`String` やペイロードのない列挙型のように、更新でその場で書き換える部分を持たない値は、ほかの変数と共有しないので理由になりません（[ADR 0232](https://github.com/ks250206/shiki-lang/blob/main/specification/0232-explain-copies-without-storage.md)）。共有していても、更新が書き換える部分を共有していなければ理由になりません。`c = c.push(a[i])` が書き換えるのは `c` の外側の配列だけなので、行を `a` と共有していてもコピーしません（[ADR 0239](https://github.com/ks250206/shiki-lang/blob/main/specification/0239-explain-copies-by-written-type.md)）。コピーしても結果は同じなので、注記は性能を調べるときだけ気にすれば十分です。詳しい規則は [ADR 0105](https://github.com/ks250206/shiki-lang/blob/main/specification/0105-uniqueness-inference.md) にあります。

[実行時間の測定と ABI](../profile/) では、ビルド時の情報を JSON に保存して照合する方法を紹介します。

## 変更のないネイティブビルドを省く

`shiki build --target native` は毎回、インポートを解決し、型と契約を検査して Rust コードを生成します。前回と生成コード、ターゲット、ABI、処理系の版、`rustc -vV` の結果、ビルド引数や関連する環境変数が一致し、出力先の実行ファイルの SHA-256 も一致すれば、コンパイルとリンクを省きます。依存モジュールの変更も生成コードに反映されます。ファイルを削除した場合は再ビルドします。

記録はユーザーのキャッシュディレクトリ（Linux では通常 `~/.cache/shiki/native-v1`）に最大 256 件保存します。各記録は 96 バイトのハッシュだけです。記録が古い場合や読み書きできない場合もビルドできます。別の場所を使うには環境変数 `SHIKI_BUILD_CACHE` に絶対パスを指定します。

リンカーやシステムライブラリを同じパスで入れ替えた場合など、強制的にビルドし直したいときは `off` を指定してください。

```sh
SHIKI_BUILD_CACHE=off shiki build square.shiki --target native -o square
```

この再利用は rustc だけで作れる実行ファイルと、Cargo の依存を使い、下のライブラリにリンクした実行ファイルが対象です。`shiki run`、ライブラリにリンクできなかった Cargo の依存を使うプログラム、他言語のバインディング、Wasm、MIR は従来どおりビルドします。

## 完全な実行時の経路のライブラリ

完全な実行時の経路になるプログラムは、プログラムによらない汎用ランタイムの部分を、最適化した Rust のライブラリ（rlib）として一度だけビルドし、ビルドの記録と同じキャッシュディレクトリの `runtime-v1`（Linux では通常 `~/.cache/shiki/runtime-v1`）に保存します。以後のビルドではプログラムの部分だけを最適化レベル 1 でコンパイルしてこのライブラリにリンクするので、小さなプログラムのビルドは約 1 秒になり、実行も速くなります。`Int`・`F64`・`Bool`・`Char` の局所変数と演算、範囲とスカラーの配列の `for` ループ、スカラーの配列の要素の読み書きは、値を箱詰めせずに計算します。構造体のリテラルと列挙型のヴァリアントはフィールドの名前とタグをプログラム全体で共有して作り、局所変数の場所（`w.bodies[i].vel.x` など）の読み取りは途中の値を複製せずに参照し、スカラーを持つ場所への代入はフィールドを名前で探さずに書き込みます。`shiki run` と `shiki build` の `--target native` と `--target wasm` が対象で、出力、実行時エラー、深さの上限は変わりません（[ADR 0220](https://github.com/ks250206/shiki-lang/blob/main/specification/0220-optimized-runtime-library.md)・[ADR 0231](https://github.com/ks250206/shiki-lang/blob/main/specification/0231-full-runtime-scalar-code.md)・[ADR 0233](https://github.com/ks250206/shiki-lang/blob/main/specification/0233-full-runtime-records-and-places.md)）。

ライブラリは、ターゲットと、プログラムが使う Cargo の依存の組（ファイル、OS の乱数（`Random.bytes` など）、環境変数、TOML・YAML・正規表現など）ごとに 1 つです。Cargo の依存を使わないライブラリは約 16 MB で、最初の 1 回は作るのに 20 秒ほどかかります。Cargo の依存を使うライブラリは `shiki runtime fetch` で用意した依存と一緒に Cargo でビルドし、依存のライブラリも保存します（ファイル・バイナリ・正規表現の組で約 30 秒、約 64 MB）。Shiki や `rustc`・`cargo` を更新すると作り直し、ほかの版や組のライブラリは新しい順に 8 個まで残します。同時に動くほかのビルドはライブラリを待たず、従来どおりの方法でビルドします。`--target mir` と他言語のバインディングは従来どおりビルドします（[ADR 0230](https://github.com/ks250206/shiki-lang/blob/main/specification/0230-runtime-libraries-for-cargo-features.md)）。

ライブラリをリンクしないビルド（直接経路のプログラム、`--target mir`、ライブラリをまだ使えないとき）のうち Cargo の依存を使うものは、同じキャッシュディレクトリの `cargo-v1`（Linux では通常 `~/.cache/shiki/cargo-v1`）を Cargo の共有ターゲットディレクトリとして再利用し、2 回目以降の依存クレートの再コンパイルを省きます。ターゲットとツールチェーンの組ごとに最大 4 件（1 件あたり数百 MB になりえます）保持します。

キャッシュからコンパイル済みのコードを読み込むのは `runtime-v1`、`cargo-v1`、および Cranelift 開発ビルドの C99 ランタイムオブジェクトを保存する `dev-rt-v1` だけなので、次の場合にだけ使います。

- Unix では、`runtime-v1`・`cargo-v1`・`dev-rt-v1` とその中のディレクトリを現在のユーザーが所有し、ほかのユーザーが書き込めない（作るときは `0700`）。Windows では `%LOCALAPPDATA%` のユーザーごとの権限に任せます。
- `runtime-v1` では、ライブラリと、Cargo の依存のライブラリの SHA-256 が作ったときに保存した値と一致し、ビルドは照合した内容の写しを使います。`dev-rt-v1` でも保存した C99 ランタイムオブジェクトの SHA-256 を照合した写しを使います。`cargo-v1` では、排他ロックの下でビルドし、成果物を一時ディレクトリにコピーしてからロックを解放します（依存クレートごとの個別ハッシュ照合は行いません）。

条件を満たさないときもビルドは失敗せず、従来どおり一時ディレクトリでビルドします。壊れた `runtime-v1` や `dev-rt-v1` のエントリは作り直しますが、ほかのユーザーが書き込めるキャッシュディレクトリには何も書きません。同じユーザーとして動くプログラムによる差し替えは防げないので、`SHIKI_BUILD_CACHE` や `SHIKI_CACHE_DIR` に共有のディレクトリを指定しないでください。`runtime-v1` と `cargo-v1` を使わないときは `SHIKI_BUILD_CACHE=off` を指定します。

## 中間表現を調べる

`shiki build square.shiki --target mir -o square.mir` で、`--target native` が実際にコンパイルするコードの制御フローと値の受け渡しを読めます。プログラムが直接経路に収まれば直接経路のコードをネイティブと同じ最適化レベルで出力し、収まらなければ汎用ランタイムを使うコードを、上のライブラリを使わない最適化なしの 1 つのクレートとして出力します。どちらになるかは `shiki build square.shiki --target native --explain` で確かめられます。MIR の表記は Rust のバージョンによって変わります。

## 画像・日時・TOML・YAML を含むプログラム

[Playground の実行例](../../playground/?example=portable)は、設定を TOML から読み、YAML に変換し、RGB 画像を PNG と JPEG に変換します。最後に東京の日付と時刻を表示します。

```sh
shiki runtime fetch
shiki build examples/portable.shiki --target native -o report
shiki build examples/portable.shiki --target wasm -o report.wasm
shiki run examples/portable.shiki --target wasm
```

`runtime fetch` は CLI に同梱したロックファイルに従い、ビルド用の依存を Cargo のキャッシュに用意します。取得にはネットワークを使います。ビルド時は `cargo rustc --frozen` で必要な種類の依存だけを一時ディレクトリにコンパイルします。依存がないときは `SHK-B002` を返します。開発版の更新で依存が変わった場合は取得をやり直してください。通常のコア言語のプログラムは従来どおり rustc だけで生成できます。

どの実行先でも `Ok(2026年01月01日 09:00:00+09:00)` と表示されます。生成後の実行に Shiki や Cargo は不要です。Wasm には WASI Preview 1 対応の実行環境が必要です。[ジェネレータと後始末](../generator/) や [非同期関数とタイマー](../async/) もネイティブと WASI の両方で実行できます。ファイルの読み書きは `--target native` で実行でき、権限は `shiki run --target native --policy FILE`、またはビルドした実行ファイルの `./report --policy FILE --` で渡します（[ADR 0183](https://github.com/ks250206/shiki-lang/blob/main/specification/0183-aot-files-and-task-handlers.md)）。ファイルを使うプログラムのビルドには `shiki runtime fetch` で用意した依存が必要です。`Cli.args`・`Cli.stderr`・`Cli.exit` と、ポリシーの `environment` で許可した `Env.get`・`Env.list` も `--target native` で使えます。プログラム引数は `shiki run --target native app.shiki -- a b`、またはビルドした実行ファイルの `./app a b`（ポリシーと一緒なら `./app --policy FILE -- a b`）で渡し、`Cli.exit` の終了コードはそのまま実行ファイルと `shiki run` の終了コードになります（[ADR 0209](https://github.com/ks250206/shiki-lang/blob/main/specification/0209-native-cli-and-environment.md)）。ネットワークなどそのほかの権限を伴う処理は CLI のインタプリタで実行してください。

## 開発中の Native ABI

Cranelift JIT とオブジェクト出力では、検証済み Core IR から Native 専用の段階で値の配置と解放手順を決めます。貸し出した引数は呼び出し元が保持し、所有権を移した引数は呼び出された側が失敗時にも処理します。現行のビルド方法や実行経路は変わりません。[ADR 0272](https://github.com/ks250206/shiki-lang/blob/main/specification/0272-native-abi-and-ownership-conventions.md) の共有と早期失敗の例は、リポジトリのルートで `cargo test -p shiki-interpreter --test native_abi` を実行して確認できます。

[ADR 0273](https://github.com/ks250206/shiki-lang/blob/main/specification/0273-shared-cranelift-clif-generator.md) の共通生成器は、当初の Int・Bool・Unit に加えて複合値を扱う関数も Cranelift の中間表現（CLIF）に変換します。ホスト上で `cargo test -p shiki-interpreter --test native_clif` を実行すると、同じプログラムで JIT の実行結果とエラー位置、オブジェクトのシンボルと再配置を検査できます。`shiki run --target jit` と `shiki test --target jit` はこの生成器でプロセス内にコンパイルして実行します（[ADR 0274](https://github.com/ks250206/shiki-lang/blob/main/specification/0274-cranelift-jit-for-run-and-test.md)、[コマンドと診断](../../reference/cli/#cranelift-jit)）。`shiki build --target native --pipeline core` は同じ生成器からホスト向けのオブジェクトを出力し、キャッシュされた C99 開発ランタイムとリンクします（[ADR 0275](https://github.com/ks250206/shiki-lang/blob/main/specification/0275-cranelift-object-emission-and-dev-linking.md)、[Cranelift で開発用の実行ファイルを作る](#cranelift-で開発用の実行ファイルを作る)）。Playground の wasm ビルドには Cranelift を含めません。

## WasmGC （実験的機能）

```sh
echo 'fn main() effects { Console } { println(6 * 7) }' > scalar.shiki
shiki build scalar.shiki --target wasm-gc -o scalar.wasm
shiki run scalar.shiki --target wasm-gc --pipeline core
```

この例は `42` を出力します。ビルド時に検証済み Core から直接バイナリを生成し、検証します。実行には Node.js 24+ やブラウザ・エッジ環境（Cloudflare Workers・Deno・Bun）向けのポータブルな ES モジュールホスト（`shiki:host` と機能別 `shiki:json`・`shiki:regex`・`shiki:crypto`、Node 固有 API なし）を使います。どちらのコマンドにも rustc と WASI は不要です。生成物は `main` を公開し、`main() -> Result[T, E]` や `Option[T]` が `Err` / `None` を返した場合はインタプリタと同じ `SHK-R011`（終了コード `1`）を報告します。

検証済み Core の検査付き整数演算（ビット演算を含む）、`F64`、`Char`、Bool、Unit、ループ、再帰、契約、構造体、タプル、列挙型（Option・Result を含む）、ガード付き match、配列、UTF-8 文字列、ビュー、クロージャ、`dyn` 呼び出し、後始末ハンドラ、Console に対応します。配列を更新しても、既存の別名やビューからは元の値を読めます。文字列の範囲は Unicode スカラー値単位です。`--target wasm-gc` の `run` と `build` に限り、`Map`・`Set`・`Deque`・`BinaryHeap`・イテレータ・範囲・単位付き数量と、文字列・数値・コレクション・`Bytes.utf8`/`from_utf8`・ホスト境界メソッドを実装した組み込みプレリュードをリンクします。このため `std.geometry`・`std.graph`・`std.units`・`std.fsm`・`std.markdown` に加え、`std.schema`・`std.serde`（動的 `Value`）・`std.regex`・`std.crypto` を使うプログラムも書き換えなしでインタプリタと同じ出力・診断で動きます（[ADR 0288](https://github.com/ks250206/shiki-lang/blob/main/specification/0288-wasmgc-pure-standard-library.md)・[ADR 0290](https://github.com/ks250206/shiki-lang/blob/main/specification/0290-wasmgc-browser-and-edge-host-interop.md)）。

```sh
shiki run examples/units.shiki --target wasm-gc
```

対応が必要なのは `main` から到達するコードだけです。文字列がホスト境界を越える場合は既定で `wasm:js-string` 組み込み（非対応環境では自動 JS ポリフィル）を使い、`SHIKI_WASMGC_JS_STRING=off` で `wasm:js-string` なしの純粋 UTF-8 バイト橋渡しにも切り替えられます。`shiki:host.math`・`shiki:json`・`shiki:regex`・`shiki:crypto` は実際に到達した機能だけをインポートし、ホスト側で機能単位の権限を拒否した場合は実行前に `SHK-B002` で停止します。なお `wasm-gc` の `Regex` は高速経路でホスト JS の `RegExp` を使うバックトラック実行であり、信頼できないパターンに対して Rust `regex` のような線形時間最悪計算量保証は共有しません。型付き `@serde` コーデックや OS I/O などの未対応機能は `auto`・`core` とも実行前に `SHK-B001` で拒否します。`legacy` 経路はありません。WASI 版と WasmGC 版はともに既定の拡張子が `.wasm` なので、両方を保存するときは出力名を分けてください。
