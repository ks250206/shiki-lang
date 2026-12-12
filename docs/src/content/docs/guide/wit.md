---
title: WIT から型付きの呼び出しを生成する
description: WebAssembly のインターフェース定義から Shiki のモジュールを生成し、許可した関数に文字列やレコードを渡します。
---

標準インタプリタで WebAssembly の関数を呼ぶには、関数の定義を記した `.wit`、実装を含む WebAssembly ファイル、実行を許可するポリシーの3つを用意します。生成した Shiki のモジュールは通常の `import` で使えます。

## 文字列とレコードを渡す

リポジトリの `examples/wit/labels.wit` は、文字列と個数を受け取ってラベルを作る関数と、ラベルから表示用の文字列を取り出す関数を公開しています。

```text title="examples/wit/labels.wit"
package samples:labels;

world service {
  record label {
    text: string,
    count: s64,
  }

  export make-label: func(text: string, count: s64) -> label;
  export caption: func(item: label) -> string;
}
```

リポジトリのルートで次のコマンドを実行します。1行目は生成結果を標準出力に表示します。2行目は同じ内容の `labels.shiki` を読み込んで「測定」と「42」を順に表示します。

```sh
shiki wit-bindings examples/wit/labels.wit
shiki run examples/wit/main.shiki --policy examples/wit/policy.json
```

自分のプロジェクトでは `shiki wit-bindings labels.wit -o labels.shiki` で新しいファイルを作れます。既存の出力先を指定すると失敗します。WIT の `make-label` は Shiki の `make_label`、`record label` は公開フィールドを持つ `Label` になります。

```text title="examples/wit/main.shiki"
import labels

async fn main() -> Result[Unit, String] effects { Async, Unsafe, Console } {
  let item = (await labels.make_label("測定", 42))?
  println((await labels.caption(item))?)
  println(item.count)
  Ok(())
}
```

生成した関数は `Async` と `Unsafe` を要求し、`Result[T, String]` を返します。引数の型や個数を間違えると Shiki の型検査で失敗します。結果のない関数は `Result[Unit, String]` です。

## 呼び出せる関数を絞る

```json title="examples/wit/policy.json"
{
  "wit_modules": {
    "samples:labels/service": {
      "interface": "labels.wit",
      "module": "labels.wat",
      "exports": ["make-label", "caption"]
    }
  }
}
```

`wit_modules` のキーにはパッケージと world をつなげた名前を指定します。バージョンがある場合は末尾に `@1.0.0` などが付きます。生成コードの先頭で確認できます。パスはポリシーファイルの位置を基準に解決します。`exports` には WIT 側の関数名を列挙します。

生成コード内部の `Wit.call` と `Wit.call_unit` は、呼び出すたびに許可、WIT の定義、Shiki の型、実装のシグネチャを確認します。許可がない場合や定義が変わった場合、ゲストの実行が失敗した場合は `Err` を返します。整数1個の既存の `Wit.apply` とその許可設定も引き続き利用できます。

## 対応範囲

| WIT | Shiki |
| --- | --- |
| `s64`, `f64`, `bool`, `char`, `string` | `Int`, `F64`, `Bool`, `Char`, `String` |
| `list<T>` | `Array[T]` |
| `option<T>` | `Option[T]` |
| 名前付きの空でない `record` | `pub struct` |

1ファイルに1つの world を定義し、同期関数を直接 export します。実行時の import、リソース、インターフェース単位の export、`variant`、`result`、直接入れ子にした `option` には対応していません。

実装には Shiki の `build --target component` が作る形式のコンポーネントを使えます。1個のコアモジュールの関数を同名で直接公開し、UTF-8 の Canonical ABI を使う構成が対象です。コンポーネントでは WIT の型も照合します。サンプルのように同じ ABI のコアモジュール（WAT または Wasm）を直接指定する場合、型情報は `.wit` が提供します。実装と定義を一緒に管理し、信頼する組み合わせだけを許可してください。

ゲストのインスタンスは呼び出しごとに作り直します。開始関数やホストへの import は実行できません。定義は 64 KiB まで、公開関数は256個まで、引数は各64個までです。モジュールは 4 MiB、ゲストのメモリは 32 MiB、可変長データの受け渡しは入力と出力それぞれ 64 KiB が上限です。実行には1回あたり 1,000 万 fuel の制限があります。
