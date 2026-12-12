---
title: ビルドと実行
description: 同じ Shiki プログラムをインタプリタ、WebAssembly、ネイティブで実行します。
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

## 3つの方法で実行する

`shiki run` は標準でインタプリタを使用します。ネイティブ実行には安定版の Rust とリンカー、Wasm 実行にはさらに Node.js 24 と Rust の WASI ターゲットが必要です。

```sh
rustup target add wasm32-wasip1
shiki run square.shiki
shiki run square.shiki --target native
shiki run square.shiki --target wasm
```

どのコマンドも `49` を出力します。コンパイルする場合も、整数のオーバーフローや契約違反は実行時に検査します。

## 成果物を保存する

```sh
shiki build square.shiki --target wasm -o square.wasm
shiki build square.shiki --target native -o square
./square
```

Windows では実行ファイル名を `square.exe` にします。`wasm` は WASI Preview 1 に対応したモジュールです。Node.js の WebAssembly API で検証してから保存します。ブラウザ上の [Playground](../../playground/) は、入力を直接評価する WebAssembly 版インタプリタを使っています。

[実行時間の測定と ABI](../profile/) では、ビルド時の情報を JSON に保存して照合する方法を紹介します。

## 中間表現を調べる

`shiki build square.shiki --target mir -o square.mir` で、生成コードの制御フローと値の受け渡しを読めます。MIR の表記は Rust のバージョンによって変わります。
