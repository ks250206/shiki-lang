# ADR 0204 — 型引数のまま JSON・TOML・YAML に変換する `Codec` 制約

採用。対象は型検査器（標準トレイト `Codec`、変換の呼び出しの証人、総称関数を通した形の列挙）、構文解析（`Codec` を静的な制約として扱う）、インタープリター、ネイティブ AOT、WASM AOT、JavaScript。新しい予約語と演算子は追加しない。prelude に標準トレイトの名前 `Codec` を加える。Issue #254 の「総称関数で `Json.decode` を使えない」に対応する。

```shiki
struct Page[T] {
  items: Array[T],
  total: Int,
}

fn decode[T: Codec](text: String) -> Result[T, String] {
  Json.decode(text)
}

fn page[T: Codec](text: String) -> Result[Page[T], String] {
  decode[Page[T]](text)
}

fn roundtrip[T: Codec](x: T) -> Result[T, String] {
  Yaml.decode(Yaml.encode(x)?)
}

fn main() effects { Console } {
  println(page[Int]("{\"items\":[1,2],\"total\":2}"))
  println(page[String]("{\"items\":[1],\"total\":1}"))
  println(roundtrip((1, "a: b")))
}
```

```text title="実行結果（interpreter・js・native・wasm）"
Ok(Page { items: [1, 2], total: 2 })
Err("JSON byte 10: items: expected '\"'")
Ok((1, "a: b"))
```

## 背景

`Json.decode`・`Json.encode` などの変換は、呼び出し位置の具体的な型からデータの形（`Shape`）を検査時に作る（[ADR 0078](0078-json-codec.md)、[ADR 0112](0112-unified-serde-attributes.md)）。型引数 `T` のままでは形が決まらないため、`fn get[T](...)` の中で `Json.decode` を呼ぶと `unsupported data type T` で止まり、HTTP クライアントや設定の読み込みのような共通の関数を型ごとに書き分ける必要があった。Issue では `@derive` によらずに書けることが求められている（利用者の確認済み）。

## 決定

### `Codec` 制約

- 標準トレイト `Codec` を加える。`T: Codec` の型引数を持つ同期の総称関数は、`T` と `T` を含む型（`Page[T]`、`Array[T]`、`Option[T]` など）を `Json.encode`・`Json.decode`・`Json.encode_pretty`（[ADR 0205](0205-recursive-and-pretty-data.md)）・`Json.encode_declared`・`Json.decode_lenient`・`Toml`・`Yaml` で変換できる。
- `Codec` は構造的に決まる。JSON・TOML・YAML で変換できる型はすべて `Codec` を実装しており、`@derive` も `impl` も要らない。`impl Codec for T` は `SHK-T007`「Codec cannot be implemented: every type that Json, Toml and Yaml can convert implements it already (ADR 0204)」。
- 制約を満たさない型（関数、`Map[Int, V]`、不変条件のある構造体を含む型など）を渡すと、呼び出し位置で `SHK-T007`「F does not implement Codec: Json, Toml and Yaml cannot convert it, or a record in it has an invariant (ADR 0204)」。不変条件のある構造体は読み込みで `try_from` を通す必要があるため（[ADR 0205](0205-recursive-and-pretty-data.md)）、`Codec` を実装しない。
- 制約のない型引数を変換すると、従来の `unsupported data type T` に「Json, Toml and Yaml convert a type parameter that has the bound T: Codec (ADR 0204)」を加える。
- CSV は対象外とする。CSV の列の形は行の構造体から検査時に決まり、型引数の行を表す規則がまだないためである。

### 実行時の型の受け渡し

- `Default` と `Parse` の静的な制約（[ADR 0104](0104-standard-traits-and-derive.md)、[ADR 0149](0149-trait-associated-functions-and-bound-equalities.md)）と同じく、`T: Codec` の型引数ごとに、型の記述子を隠れた引数として渡す。変換の呼び出しは記述子を最後の引数に加えた呼び出しに書き換える。
- 検査器は、型引数を持たない関数とメソッドから総称関数の呼び出しを辿り、変換されうる具体的な型をすべて列挙して、記述子ごとに形を作る。実行時は記述子で形の表を引く。表は名前付きの形（[ADR 0205](0205-recursive-and-pretty-data.md) の再帰型と共有する）として、インタープリター・ネイティブ・WASM は Rust の `codec.rs` に、JavaScript は `codecNamedShape` に置く。どの実行先も同じ形で変換するので、出力と誤りの文言は同じである。
- 総称関数を関数値として渡す場合（`apply(decode)`）や、総称関数の中のクロージャー（`fn(s: String) { decode[T](s) }`）も同じ記述子を使う。
- 自分自身を大きくなる型引数で呼ぶ総称関数（`f[T]` が `f[Array[T]]` を呼ぶ）は具体的な型が無限になる。形の大きさの上限（`recursive or excessively large data schema`）か、辿る深さの上限 64（`generic conversions here instantiate too many types: a generic function that calls itself with a growing type argument cannot convert data (ADR 0204)`）のどちらか先に達した方の `SHK-T011` で止める。
- `async fn` の総称関数も同様に `T: Codec` で型記述子を受け取り、本体および内部のクロージャーから変換できる。メソッド固有の型引数や `impl` の型引数は隠れた引数を受け取らないため、従来どおり拒否する（「only a top-level generic function with the bound T: Codec receives」）。

## 互換性

- 型引数のない変換の形と結果は変わらない。
- `Codec` は prelude の標準トレイト名に加わる。利用者が同名のトレイトを宣言した場合は、ほかの標準トレイトと同じく利用者の宣言が優先する。

## 試験

`tests/conformance/generic-codecs.shiki` と `tests/conformance/generic-codecs-only.shiki`（4 つの実行先で同じ出力）、`crates/shiki-interpreter/tests/codecs.rs` の `generic_conversions_use_the_codec_bound` と拒否の一覧。
