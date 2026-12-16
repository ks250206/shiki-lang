# ADR 0205 — 再帰型、`Option[Option[T]]` のフィールド、不変条件のある構造体の書き出し、整形した JSON

採用。対象は JSON・TOML・YAML の変換（`codec.rs`・`standard/formats.rs`、JavaScript の `codec.mjs`・`formats.mjs`・`yamlread.mjs`）、型検査器の形の構築（`schema.rs`）、prelude（`Json.encode_pretty`）。新しい構文、予約語、演算子は追加しない。Issue #254 の残りの制限のうち、意味の定まるものに対応する。

```shiki
enum Tree {
  Leaf(Int),
  Node(Array[Tree]),
}

struct Patch {
  name: Option[Option[String]],
  age: Option[Int],
}

struct Positive {
  n: Int,
  invariant n > 0
}

fn main() effects { Console } {
  let tree = Tree.Node([Tree.Leaf(1), Tree.Node([])])
  println(Json.encode(tree))
  for text in ["{}", "{\"name\":null}", "{\"name\":\"x\"}"] {
    let patch: Patch = Json.decode(text).unwrap()
    println((patch, Json.encode(patch).unwrap()))
  }
  println(Json.encode(Positive.try_from(5).unwrap()))
  println(Json.encode_pretty(tree).unwrap())
}
```

```text title="実行結果（interpreter・js・native・wasm）"
Ok("{\"Node\":[[{\"Leaf\":[1]},{\"Node\":[[]]}]]}")
(Patch { age: None, name: None }, "{\"age\":null}")
(Patch { age: None, name: Some(None) }, "{\"age\":null,\"name\":null}")
(Patch { age: None, name: Some(Some("x")) }, "{\"age\":null,\"name\":\"x\"}")
Ok("{\"n\":5}")
{
  "Node": [
    [
      {
        "Leaf": [
          1
        ]
      },
      {
        "Node": [
          []
        ]
      }
    ]
  ]
}
```

## 背景

[ADR 0078](0078-json-codec.md) と [ADR 0112](0112-unified-serde-attributes.md) は、形が有限に展開できる型だけを変換し、再帰型、二重の `Option`、不変条件のある構造体を拒否していた。木構造のコメントや設定、PATCH 要求の「キーがない」と「`null` で消す」の区別、検査済みの値の書き出しが書けなかった。読みやすい JSON を書き出す手段もなかった。

## 決定

### 再帰型

- 構造体と列挙型が自分自身を（直接、または `Array`・`Option`・`Map`・タプル・ほかの型を通して）含むとき、その型の形を名前付きの形として 1 つだけ作り、内側からは名前で参照する。相互に再帰する型も同じである。
- 値の入れ子は 128 段までとする。書き出しで超えると `Err("recursive values nest deeper than 128 levels")`、読み込みで超えると JSON では位置を付けて `Err("JSON byte 1280: recursive values nest deeper than 128 levels")` になる。最上位の値も 1 段に数える。値の深さの上限（[§5.2](../SPECIFICATION.md#52-gc-と値参照セマンティクス)）より先に、変換の再帰が呼び出しの深さを使い切らないようにするためである。
- AI の構造化出力が使う JSON Schema（`std.ai`）では、再帰する部分を任意の値 `{}` として表す。

### `Option[Option[T]]` のフィールド

- 構造体のフィールドに限って `Option[Option[T]]` を許す。キーがなければ `None`、`null` なら `Some(None)`、値があれば `Some(Some(v))` である。
- 書き出しでは `None` のフィールドを省き（`@serde(skip_if_none)` を自動で付ける）、`Some(None)` を `null` にする。外側の `None` と内側の `None` が同じ `null` にならないため、往復で値が変わらない。
- フィールド以外（配列の要素、タプル、列挙型の引数、最上位）の `Option[Option[T]]` は `SHK-T011`「Option[Option[T]] is supported only as a struct field, where a missing key is None and null is Some(None)」。キーのない位置では 2 つの `None` を区別できないからである。
- TOML には `null` がないので、`Some(None)` の書き出しは従来の `Err("TOML does not support null values; use @serde(skip_if_none)")` になる。YAML は `null`（`~`）で JSON と同じ規則に従う。

### 不変条件のある構造体

- 不変条件のある構造体（[ADR 0166](0166-invariant-literals-task-zip-and-readable-counterexamples.md) など）を含む値の書き出しを許す。値はすでに検査済みなので、ほかの構造体と同じ形で書き出す。
- 読み込みは従来どおり拒否する（`SHK-T011`、「convert a plain record and use try_from to check its invariant」）。読み込んだ値を検査せずに作ることになるからである。不変条件のない構造体に読み込み、`try_from` を呼ぶ。この非対称のため、不変条件のある構造体は `Codec`（[ADR 0204](0204-codec-bound.md)）を実装しない。

### `Json.encode_pretty`

- `Json.encode_pretty(value) -> Result[String, String]` を加える。キーの順と値の書き方は `Json.encode` と同じで、要素ごとに改行し、1 段に 2 個の空白で字下げし、キーの後に `": "` を置く。空のオブジェクトと配列は `{}` と `[]` のまま書く。
- 出力の上限は `Json.encode` と同じで、字下げを含めた長さで数える。

## 互換性

- これまで受け付けていたプログラムの形と結果は変わらない。拒否していた型の一部を受け付けるだけである。
- prelude の `Json` 名前空間に `encode_pretty` が加わる。

## 試験

`tests/conformance/generic-codecs.shiki`（4 つの実行先で同じ出力）と `crates/shiki-interpreter/tests/codecs.rs` の `recursive_types_and_double_options`・`invariant_records_encode_and_json_pretty_prints`。
