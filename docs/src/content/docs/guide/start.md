---
title: 最初のプログラム
description: Rust と Cargo で Shiki をビルドし、最初のファイルを実行します。
---

Shiki（式）は、式を組み合わせてプログラムを書く静的型付き言語です。まずは文字列を表示し、数値を計算する関数を追加してみましょう。

[Playground で最初のプログラムを開く](../../playground/?example=hello)と、ブラウザだけで実行できます。

## 処理系を用意する

配布用の CLI を使う場合は [v1.0 RC1 を試す](../rc/) を参照してください。以下はソースからビルドする手順です。

[安定版の Rust と Cargo](https://rustup.rs/)、Git、C コンパイラが必要です。macOS では Xcode Command Line Tools、Linux では GCC や Clang を使えます。

```sh
git clone https://github.com/ks250206/shiki-lang.git
cd shiki-lang
cargo install --locked --path crates/shiki-cli
shiki --version
```

インストールせずに試す場合は、リポジトリのルートで `shiki` を `cargo run --` に置き換えてください。例えば `cargo run -- run examples/hello.shiki` で同梱のサンプルを実行できます。

エディタで型を調べたり保存時に整形したりするには、[VS Code と開発ツール](../tools/)を設定します。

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
このガイドは開発版を対象にしています。手元の CLI の対応範囲は `shiki doctor` で、公開ビルドの試験結果は [Edition 2026 の互換性](../../reference/compatibility/) で確認できます。
:::
