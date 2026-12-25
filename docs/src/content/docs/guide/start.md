---
title: 最初のプログラム
description: 配布 CLI またはソースから Shiki を用意し、最初のファイルを実行します。
---

配布 ZIP と依存パッケージを手元に用意すれば、インターネット接続も Rust ツールチェーン（`rustc`、`cargo`、`rustup`）も不要です。Native・JIT（実行のみ）・WASI・WasmGC・JS をオフラインでビルド・実行できます。Native と WASI では拡張標準ライブラリと型付き Serde も利用できます。

## Shiki とは

[なぜ Shiki？](../why/) では、電圧と電流から抵抗を求める例を使って、型と契約でどんな間違いを見つけられるか試せます。

Shiki（式）は、計算の前提をコードに書き、結果が意図したものか確かめながら開発できる静的型付きの汎用言語です。現在は開発版で、文字列やファイルの処理から、[測定データの分析](../data-exchange/)や[ニューラルネットワークの学習](../neural/)まで試せます。

- **式を組み合わせる**。数式も `if` による分岐も値を返します。関数の最後の式が戻り値になり、`let` で名前を付けた値は既定で不変です。
- **計算の前提を明示する**。[物理量の単位や行列の形](../science/)を型で表し、引数や結果が満たす条件を[契約](../contracts/)に書けます。
- **入出力を宣言する**。関数は既定で純粋です。画面に文字を出す関数には `effects { Console }` を添えるので、計算と外部への操作を見分けられます。

[電力の計算](../../playground/?example=power)では、電圧と電流を掛けて `10 Watt` を得ます。ここでは、まず文字列を表示し、数値を計算する関数を追加してみましょう。

[Playground で最初のプログラムを開く](../../playground/?example=hello)と、ブラウザだけで実行できます。

## 処理系を用意する

通常利用では、[GitHub Releases](https://github.com/ks250206/shiki-lang/releases)（または [開発版 CLI を試す](../rc/)）から OS に合う配布 ZIP をダウンロード・検証して展開し、中の `shiki`（Windows は `shiki.exe`）に PATH を通してください。

```sh
shiki --version --verbose
shiki doctor
```

エディタで型を調べたり保存時に整形したりするには、[VS Code と開発ツール](../tools/)を設定します。

### ソースからビルドする（開発者向け・Stage 0）

:::caution[Stage 0 ビルドに関する注意]
`SHIKI_STAGE2_DIR` を指定せずに `cargo install --locked --path crates/shiki-cli` を実行すると、Stage 2 を埋め込まない **Stage 0 ビルド** が入ります。公式配布 CLI とは挙動や対応パイプラインが異なるため（`shiki doctor` が警告を表示します）、コンパイラ開発以外の用途では上記の配布アーカイブを利用してください。
:::

[安定版の Rust と Cargo](https://rustup.rs/)、Git、C コンパイラを用意してソースから試す場合は、リポジトリのルートで `cargo run --locked -- run examples/hello.shiki` などを実行します。開発者向けに Stage 0 CLI を導入する場合のみ `cargo install --locked --path crates/shiki-cli` を使います。

## 文字を表示する

UTF-8 で `hello.shiki` を保存します。

```shiki title="hello.shiki"
fn main() effects { Console } {
  println("こんにちは、式！")
}
```

```sh
shiki check hello.shiki
shiki run hello.shiki
```

`check` は型と副作用を検査し、成功すると何も表示しません。`run` は検査後に引数なしの `main` を呼び出します。画面に「こんにちは、式！」が表示されれば成功です。

## 計算を追加する

半径から円の面積を求めます。計算だけを行う `area` と、出力する `main` に分けます。

```shiki title="area.shiki"
fn area(radius: F64) -> F64 {
  3.14 * radius * radius
}

fn main() effects { Console } {
  println(area(2.0))
}
```

```text title="実行結果"
12.56
```

最後の式が関数の戻り値です。`area(2.0)` の引数を `2` に変えると、`F64` が必要な場所に `Int` を渡したというエラーを確認できます。

:::tip[このガイドの対象]
このガイドは開発版を対象にしています。手元の CLI の対応範囲は `shiki doctor` と[対応表](../../reference/status/)で、公開ビルドの試験結果は [Edition 2026 の互換性](../../reference/compatibility/) で確認できます。
:::

## 関数を返す

`fn(Int) -> Int` は、整数を一つ受け取り整数を返す関数の型です。
次の例では、`make_adder` を呼ぶたびに、そのときの `a` を覚えたクロージャを返します。

```shiki
fn make_adder(a: Int) -> fn(Int) -> Int {
  fn(b: Int) -> Int { a + b }
}

fn main() effects { Console } {
  let a = 10
  let first = make_adder(a)
  let a = 20
  let second = make_adder(a)
  println(first(1))
  println(second(1))
}
```

```text title="実行結果"
11
21
```

同じ名前の `a` をもう一度束縛しても、`first` が使う値は 10 のままです。
`make_adder(10)(1)` と書くと、返された関数をその場で呼び出せます。

## 名前付き引数とデフォルト引数

末尾の引数には既定値を指定できます。位置で渡す引数を先に書けば、
残りは名前を指定して好きな順に渡せます。変数名と引数名が同じなら
`host: host` を `host:` と省略できます。

```text title="address.shiki"
fn address(host: String, port: Int = 80) -> String {
  f"{host}:{port}"
}

fn main() effects { Console } {
  let host = "localhost"
  println(address(host:))             // localhost:80
  println(address(host, port: 8080))  // localhost:8080
}
```

明示した引数は書いた順に左から評価します。省略した引数の既定式は
呼び出しのたびに評価されます。既定式には他の引数を参照しない純粋な式を使います。

## メソッドの結果を再代入する・式の値を確認する

`let mut xs = [1]` に対して `xs .= push(2)` と書くと、`xs.push(2)` の結果を
`xs` に再代入します。先に保存しておいた配列の要素は `1` のままです。
更新したレコードを返すメソッドにも同じ書き方が使えます。

`dbg!(xs.len())` はファイル名、行番号、式と値を標準エラー出力に書きます。
式は一度だけ評価され、その値が返ります。表示のために `Console` を追加する
必要はありません。`--no-dbg` で出力を省くか、実行時に `SHIKI_NO_DBG=1` を
指定します。WASI モジュールを直接起動する場合は
`wasmtime run --env SHIKI_NO_DBG=1 app.wasm` とします。

## スーパートレイトを受け取る関数に渡す

`trait Sub: Base` と宣言した場合、`item: dyn Base` を受け取る関数に
`dyn Sub` の値を渡せます。`describe(item: service)` のように名前を指定しても、
元の具体型の実装が呼び出されます。`Send` や `Sync` の保証は外せますが、
追加はできません。`Array[dyn Sub]` 全体を `Array[dyn Base]` に変換することもできません。
