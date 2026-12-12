---
title: エディターで名前や引数、契約を調べる
description: Shiki の言語サーバーで、安全にローカル変数の名前を変更し、推論した型や引数、契約違反の反例を表示します。
---

[VS Code 拡張をインストール](../tools/)し、信頼できるフォルダーで `sum.shiki` を開きます。他のエディターでは言語サーバーの起動コマンドに `shiki lsp --stdio` を指定します。サーバーは編集中のファイルと、開いているインポート先の未保存の変更を読み取ります。

```shiki title="sum.shiki"
fn add(a: Int, b: Int) -> Int { a + b }

fn main() effects { Console } {
  let base = 20
  let total = add(base, 22)
  println(total)
}
```

```text title="実行結果"
42
```

## 型と引数を表示する

- VS Code の設定で `editor.inlayHints.enabled` を `on` にすると、`base` と `total` の横に `: Int` が表示されます。型注釈のない単純な `let` と `let mut` が対象です。ファイルの内容は変わりません。
- `add(base, 22)` の `22` の位置で「パラメーター ヒントのトリガー」を実行すると、`add(a: Int, b: Int) -> Int` の第 2 引数が強調されます。`(` や `,` を入力したときにも表示できます。呼び出しが未完成の場合は、同じファイルで先に定義された、名前を特定できる関数を探します。

## 別の変数を参照しないように名前を変更する

`base` の上で F2 を押し、`initial` に変更します。宣言と `add` の第 1 引数が一緒に変わります。文字列、コメント、内側のブロックで別に宣言した同名の変数はそのままです。

対象は関数の引数とローカル変数です。言語サーバーは変更案の型を検査してから、すべての参照が元と同じ宣言を指すか確かめます。例えば次の `x` を `n` にすると、`x + n` の両方がクロージャの引数を指してしまうため、編集案を返しません。

```shiki
fn main() {
  let x = 1
  let add = fn(n: Int) { x + n }
  assert add(2) == 3
}
```

関数名などの公開範囲が広い名前、`self` や `result`、予約語への変更は対象外です。型エラーがある場合は先に修正してください。対応クライアントには文書のバージョンを添えて編集案を返します。

## 契約と反例を問い合わせる

`shiki/proof` は専用のリクエストを送れる LSP クライアント向けの拡張です。ファイルを開いたり入力したりするだけでは外部ソルバーを実行しません。Z3 を PATH に追加し、次のファイルを開きます。

```shiki title="bad.shiki"
fn bad(x: Int) -> Int
  ensures result > x
{ x }
```

初期化応答の `capabilities.experimental.shikiProof` が `true` なら、調べたい関数の中の位置を指定して問い合わせられます。URI は開いたファイルに合わせます。行と列は 0 から数え、列には UTF-16 コード単位を使います。

```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "method": "shiki/proof",
  "params": {
    "textDocument": { "uri": "file:///work/bad.shiki" },
    "position": { "line": 1, "character": 10 }
  }
}
```

応答の `goals` には `requires`、`ensures`、`decreases` の式と範囲が入ります。この例では返り値が常に `x` と等しいので、`status` は `disproven` です。`counterexample.model` で反例を、`violations` で違反箇所を確認できます。

Z3 が見つからない場合や検証対象外の構文を使った場合は `unknown` になります。`reason` を確認してください。1 秒の制限時間を超えると `timeout` になります。どちらも契約が成立するかは未確定です。
