---
title: 計測 CSV から JSON へ
description: CSV を型の付いた配列として読み、電圧と電流から電力を集計する。JSON で構造体と列挙型を保存する。
---

[Playground で計測値を編集して試す](../../playground/?example=exchange)

ブラウザ版では CSV を文字列で渡し、各行の電力を JSON で表示します。電流の値を変えると出力がどう変わるか試せます。

[CLI の開発版](../rc/) には、[計測プログラム](https://github.com/ks250206/shiki-lang/blob/main/examples/measurements.shiki) と次のデータを同梱しています。

```csv title="examples/measurements.csv"
name,voltage_v,current_a
"cell, A",3.5,2
電池B,4,1.5
cell-C,2.5,2
```

## 電力のレポートを作る

展開したフォルダで、次の設定を `files.json` として保存します。`examples` に読み取り、`reports` に新規作成の権限を与えます。

```json title="files.json"
{"files":{"root":".","allow":["read","create"]}}
```

```sh
mkdir reports
./shiki run examples/measurements.shiki --policy files.json -- examples/measurements.csv reports/report.json
```

標準出力と `reports/report.json` に、測定点の数と電力の最大値、算術平均、最小値が出ます。電力の単位は W です。

```json
{"count":3,"max_w":7.0,"mean_w":6.0,"min_w":5.0}
```

入力元に `-` を指定すると、[標準入力](../files/) も使えます。次は macOS と Linux の例です。既存ファイルを保護するため、出力先の名前を変えています。

```sh
./shiki run examples/measurements.shiki --policy files.json --stdin -- - second.json <examples/measurements.csv
```

## CSV の列から型を決める

`Csv.decode(text)` は `Result[Array[T], String]` を返します。`T` は列名に対応するフィールドを持つ構造体です。次の例では `?` でエラーを呼び出し元に返すため、変数には成功時の型を指定します。入力の末尾の空行は読み飛ばします（途中の空行は列数が合わないので `Err` です）。

```shiki
struct Measurement { name: String, voltage_v: F64, current_a: F64 }

fn power(v: Quantity[F64, Volt], i: Quantity[F64, Ampere]) -> Quantity[F64, Watt] {
  v * i
}

fn first_watts(text: String) -> Result[F64, String] {
  let rows: Array[Measurement] = Csv.decode(text)?
  let row = rows.first().ok_or("no measurements")?
  let v = Quantity[F64, Volt](row.voltage_v)
  let i = Quantity[F64, Ampere](row.current_a)
  Ok(power(v, i).value())
}

fn main() effects { Console } {
  println(first_watts("name,voltage_v,current_a\n\"cell, A\",3.5,2"))
}
```

```text title="実行結果"
Ok(7)
```

`voltage_mv` のように異なる見出しは読み込み時に拒否されます。値の単位は見出しの宣言を前提とします。数値だけから実際の単位を判定したり、自動換算したりはしません。`power` に電流と電圧を逆順で渡すと[単位の検査](../science/)で失敗します。

- 先頭行は見出しです。列順は自由で、全列が 1 回ずつ必要です。`Csv.encode(rows)` は構造体のフィールドを宣言した順に書き出し、見出しと CRLF を含む `Result[String, String]` を返します。以前のフィールド名の昇順を保つには `Csv.encode_sorted(rows)` を使います。
- 列は `Int`、有限な `F64`、`Bool`、`Char`、`String` と、それぞれを包む `Option` に対応します。空白は保存します。`Option[String]` の空欄は `None`、`""` は `Some("")` です。
- LF と CRLF、先頭の UTF-8 BOM、引用符内の改行とカンマ、`""` で表す二重引用符を扱えます。不正な数値の例では `CSV record 2, current_a: expected finite F64` のように、見出しから数えたレコード番号と列名で場所を示します。

## 装置の列名と小数点に合わせる

`@csv("time/s")` を付けると、Shiki では `time` というフィールド名を使いながら、CSV では `time/s` という見出しを読み書きできます。ラベルは空にできず、別名のないフィールドも含めて列ごとに異なる名前が必要です。JSON のキーは `@csv` の影響を受けません。JSON で別の名前を使うには [`@json(rename = ...)`](#外部の-json-に合わせる) を付けます。

```shiki title="examples/instrument-csv.shiki"
import std.data as data

struct Measurement {
  @csv("time/s") time: F64,
  @csv("<I>/mA") current: Option[F64],
  @csv("cycle number") cycle: Int,
}

fn main() -> Result[Unit, String] effects { Console } {
  let text = "cycle number\ttime/s\t<I>/mA\n1\t0,25\t-1,2e-3\n2\t1,5\t\n"
  let rows: Array[Measurement] = Csv.decode_with(text, '\t', ',')?
  let output = Csv.encode_with(rows, ';', ',')?
  assert Csv.decode_with(output, ';', ',') == Ok(rows)
  let df = data.read_csv_with(text, '\t', ',')?
  println(data.ints(df, "cycle number")?.values)
  println(data.floats(df, "<I>/mA")?.values)
  Ok(())
}
```

```text title="実行結果"
[Some(1), Some(2)]
[Some(-0.0012), None]
```

`Csv.decode_with(text, '\t', ',')` はタブを区切り文字、カンマを小数点として読みます。上の例では `-1,2e-3` が `-0.0012` になります。`Csv.encode_with(rows, ';', ',')` で出力すると、列は `time/s;<I>/mA;cycle number` の順になります。

第2引数と第3引数はいずれも `Char` です。区切りには二重引用符、改行、NUL、BOM を除く1文字を指定できます。小数点は `'.'` または `','` です。両方にカンマを使う場合、`"1,25"` のように引用したセルで小数を表します。数値以外の列のカンマやピリオドは変換しません。

公開する構造体では `@csv("time/s") pub time: F64` と書きます。別名を付けてもフィールドの公開範囲は変わりません。列名や型が事前に分からない場合は [`std.data.read_csv` で列を推定](../data-science/) できます。

## オプションで方言と列の対応を指定する

`import std.csv` の `csv.Options` は、区切り・引用符・小数点・見出しの有無・BOM・未知の列の扱いをまとめたオプションです。`csv.options()` が RFC 4180 の既定で、`with_delimiter(';')` などで 1 項目ずつ変えます。`Csv.decode_options(text, opts)` と `Csv.encode_options(rows, opts)` は、`Csv.decode` と同じく戻り値の型から構造体を決めます。

```shiki
import std.csv

struct Sample {
  @csv("time/s") time: F64,
  current: Option[F64],
  note: Option[String],
}

fn main() -> Result[Unit, String] effects { Console } {
  let opts = csv.options().with_delimiter(';').with_decimal(',').with_ignore_unknown(true)
  let text = "\u{feff}time/s;operator;note\r\n0,5;A;\"\"\r\n1,5;B;\"two\nlines\"\r\n"
  let rows: Array[Sample] = Csv.decode_options(text, opts)?
  println(rows[0].current)
  println(rows[0].note)
  println(rows[1].note == Some("two\nlines"))
  let output = Csv.encode_options(rows, opts.with_header(false))?
  println(output.replace("\r\n", "|"))
  let back: Array[Sample] = Csv.decode_options(output, opts.with_header(false))?
  assert back == rows
  Ok(())
}
```

```text title="実行結果"
None
Some("")
true
0,5;;""|1,5;;"two
lines"|
```

- `delimiter` と `decimal` の規則は `std.data.CsvOptions` と同じです。小数点は `'.'` か `','` で、区切りとは異なる文字にします。`quote` は区切りとも小数点とも異なる ASCII の記号です。`csv.tsv()` はタブ区切りの既定です。
- 見出しにない `Option` フィールドは、`Json.decode` で省略したキーと同じく全行 `None` になります。上の `current` がこの例です。見出しにない必須フィールドは `missing CSV column "time/s"`、フィールドのない列は `unknown CSV header "operator"` で拒否します。`with_ignore_unknown(true)` ではそうした列を読み飛ばします。重複した見出し、空の見出し、列数の違う行は常に `Err` です。
- `with_header(false)` では見出しを読み書きせず、セルを宣言順のフィールドに対応させます。
- 引用符のない空のセルは `None`、`""` は `Some("")` です。`Option[Int]` や `Option[F64]` の `""` は数値でないため `Err` になります。`NaN`、`inf`、範囲外の `Int` も `Err` です。
- 読み込みでは先頭の BOM を常に取り除きます。`with_bom(true)` は書き出しの先頭に BOM を付けます。表計算ソフトで UTF-8 として開かせたい場合に使います。

型を決めずにセルだけを取り出すには `Csv.records(text, opts)` を使います。見出しを含む全レコードを `Array[Array[Option[String]]]` で返します。

## 大きな CSV を 1 行ずつ読む

`csv.open(path, opts)` はファイルを開いて見出しを読み、`csv.next(reader)` のたびに次のレコードのセルを返します。引用符の中の改行は 1 つのレコードに含まれ、CRLF と LF もそのまま残ります。`Csv.decode_record(reader.header, cells, reader.options)` で 1 レコードを構造体に変換できます。ファイル全体を文字列にしないため、4 MiB を超えるファイルも読めます。

```shiki
import std.csv

struct Reading { @csv("time/s") time: F64, value: Option[F64] }

async fn mean(path: String) -> Result[F64, String] effects { Async, FileSystem } {
  let reader = await csv.open(path, csv.options())?
  let mut sum = 0.0
  let mut count = 0
  loop {
    match await csv.next(reader)? {
      Some(cells) => {
        let row: Reading = Csv.decode_record(reader.header, cells, reader.options)?
        sum += row.value.unwrap_or(0.0)
        count += 1
      }
      None => break
    }
  }
  if count == 0 { return Err("no records") }
  Ok(sum / count.to_f64())
}

async fn main() effects { Async, FileSystem, Console } {
  println(await mean("readings.csv"))
}
```

```sh
printf 'time/s,value\r\n0,1.5\r\n1,\r\n2,4.5\r\n' > readings.csv
shiki run mean.shiki --policy files.json
```

`files.json` に読み取りの権限があれば `Ok(2)` を表示します。

- 権限と対象は `fs.open_lines` と同じです。`read` の権限があるルート内の通常ファイルだけを開けます。
- 1 レコードの改行を除くバイト数の上限は `file_limit`（既定 4 MiB）で、引用符の中の改行も含めて数えます。1 レコードのセルは 65,536 個までです。
- 構文の誤りは `CSV record 3: unexpected end of input` のように、見出しを 1 番とするレコード番号を返します。誤り、ファイルの終わり、`csv.close(reader)` のいずれでもファイルを閉じ、その後の `csv.next` は `Err` です。
- 型の誤りは `CSV column value: expected finite F64` のように列名を返します。行番号が要る場合は呼び出し側で数えてください。
- `csv.read_all(path, opts, limit)` は見出し以外の全レコードを、件数の上限付きで返します。
- 下位の操作 `Fs.csv(path, delimiter, quote)`、`Fs.next_record(stream)`、`Fs.close_records(stream)` も使えます。見出しを含むすべてのレコードを返します。

### 文字列を 1 レコードずつ読む

すでに文字列にある CSV は `csv.open_text(text, opts)` で見出しを読み、`csv.next_text(reader)` で 1 レコードずつ読めます。`csv.next_text` は次のレコードのセルと、そのレコードの後に進んだリーダーを組にして返し、終わりでは `None` を返します。保持するのは今のレコードのセルだけなので、`Csv.records` のように全レコードを配列にせず、16 MiB を超える文字列も読めます（[ADR 0241](https://github.com/ks250206/shiki-lang/blob/main/specification/0241-csv-text-reader.md)）。

```shiki
import std.csv

struct Item { name: String, qty: Int }

fn total(text: String) -> Result[Int, String] {
  let mut reader = csv.open_text(text, csv.options())?
  let mut sum = 0
  loop {
    match csv.next_text(reader)? {
      Some((cells, next)) => {
        let item: Item = Csv.decode_record(next.header, cells, next.options)?
        sum += item.qty
        reader = next
      }
      None => return Ok(sum),
    }
  }
}

fn main() effects { Console } {
  println(total("name,qty\r\n\"bolt, M3\",40\r\nnut,25\r\n"))
  println(total("name,qty\nbolt,40\n\"nut"))
}
```

```text title="実行結果"
Ok(65)
Err("CSV record 3: unexpected end of input")
```

- 区切り、引用符、先頭の BOM、引用符の中の改行、末尾の空行は `Csv.records` と同じに読みます。1 レコードのセルは 65,536 個までです。
- 構文の誤りは、見出しを 1 番とするレコード番号を付けて返します。ファイルと違い閉じる操作はありません。
- 下位の操作 `Csv.record_at(text, at, opts)` は、Unicode のスカラー値で数えた位置 `at` から始まるレコードのセルと次の位置を返します。位置が文字列の範囲外なら `Err` です。

## JSON で構造体を往復する

`Json.encode(value)` は `Result[String, String]` を返します。`Json.decode(text)` は戻り値や変数の型から読み込む形を決めます。失敗の説明は `String` です。

型を直接指定すると、`let report = Json.decode[Report](json)?` や `match Json.decode[Report](json) { ... }` と書けます。Toml と Yaml も同様です。CSV では行の型を指定します。`Csv.decode[Row](text)` の戻り値は `Result[Array[Row], String]` です。エンコードにも `Json.encode[Report](report)` や `Csv.encode[Row](rows)` と書けます。

```shiki
enum Status[T] { Pending, Ready(T) }
struct Report { label: String, state: Status[Int], note: Option[String] }

fn main() effects { Console } {
  let value = Report { label: "電池B", state: Ready(3), note: None }
  let json = Json.encode(value).unwrap_or("")
  println(json)
  let result: Result[Report, String] = Json.decode(json)
  assert result == Ok(value)
}
```

```text title="実行結果"
{"label":"電池B","note":null,"state":{"Ready":[3]}}
```

構造体はオブジェクト、配列とタプルは配列、列挙型はバリアント名をキーとするオブジェクトです。引数のない `Pending` は `{"Pending":[]}` です。`Option` フィールドは省略または `null` なら `None` です。未知のキー、重複キー、必須項目の欠落、型の不一致は `Err` になります。`Json.encode` はキーを名前の昇順に並べます。

## 外部の JSON に合わせる

Web API の応答のように、キーの綴りや項目の数を自分で決められない JSON には、フィールドの `@json(...)` と 2 つの関数を使います（[ADR 0078](https://github.com/ks250206/shiki-lang/blob/main/specification/0078-json-codec.md)）。

```shiki
struct User {
  @json(rename = "user-id") id: Int,
  name: String,
  @json(default = []) tags: Array[String],
  @json(default = 0.0) score: F64,
  email: Option[String],
}

fn main() effects { Console } {
  let text = "{\"name\":\"式\",\"user-id\":7,\"created\":\"2026-01-01\"}"
  let strict: Result[User, String] = Json.decode(text)
  println(strict)
  let user: Result[User, String] = Json.decode_lenient(text)
  println(user)
  println(Json.encode_declared(user.unwrap_or(User { id: 0, name: "", tags: [], score: 0.0, email: None })))
}
```

```text title="実行結果"
Err("JSON byte 35: unknown field \"created\"")
Ok(User { email: None, id: 7, name: "式", score: 0, tags: [] })
Ok("{\"user-id\":7,\"name\":\"式\",\"tags\":[],\"score\":0.0,\"email\":null}")
```

- `@json(rename = "user-id")` は JSON のキーだけを変えます。読み書きの両方で `user-id` を使い、元の `id` というキーは受け付けません。外部名は空にできず、構造体の中で一意である必要があります。
- `@json(default = ...)` はキーが無いときの値です。`Int`、`F64`、`Bool`、`Char`、`String` のリテラルと、配列の `[]` を書けます。式は書けません。`null` は値なので、`Option` でないフィールドに `null` があれば `Err` です。`Option` のフィールドは省略すると `None` になるため、既定値を書けません。
- `Json.decode_lenient(text)` は構造体の未知のキーを読み飛ばします。読み飛ばす値も JSON として正しい必要があり、入れ子は 64 段まで、値の数は読み込み全体の上限に含まれます。`Json.decode` は従来どおり未知のキーを拒否します。
- `Json.encode_declared(value)` はキーをフィールドの宣言順に並べます。`Json.encode` は従来どおり（別名があれば別名の）昇順です。
- `@csv` と `@json` は 1 つのフィールドに両方書けます。CSV の見出しは `@csv`、JSON のキーは `@json` で決まります。

## 形式非依存の `@serde(...)` 属性

JSON・TOML・YAML・CSV の全 4 形式で同じ変換規則を共有するには、構造体・列挙型・フィールド・バリアントに `@serde(...)` を付けます（[ADR 0112](https://github.com/ks250206/shiki-lang/blob/main/specification/0112-unified-serde-attributes.md)）。既存の `@json(...)` と `@csv(...)` はそれぞれ JSON・CSV の上書きとして引き続き使えます。

```shiki
@derive(Eq)
@serde(rename_all = "camelCase", allow_unknown_fields)
struct Reading {
  device_id: String,
  @serde(unit = "ms") latency: Quantity[F64, Second],
  @serde(default) retries: Int,
  @serde(skip_if_none) note: Option[String],
  @serde(skip) internal_seq: Int,
}
```

- **フィールド**: `rename`、`default`（`Default` トレイトまたはリテラル・`[]`・`None`・`Some(...)`・純粋 0 引数関数）、`skip`、`skip_if_none`、`flatten`（入れ子構造体または `Map[String, V]`）、`unit = "..."`（物理量 `Quantity` の固定単位変換）、`with = "..."` / `serialize = ..., deserialize = ...`（純粋なカスタム変換関数）。
- **型・列挙型**: `rename_all`（`snake_case`・`camelCase`・`PascalCase`・`kebab-case`・`SCREAMING_SNAKE_CASE`）、`allow_unknown_fields` / `deny_unknown_fields`、列挙型の外部タグ（既定）・内部タグ `tag = "type"`・隣接タグ `tag = "type", content = "value"`・タグなし `untagged`・単位バリアント文字列 `unit = "string"`、およびバリアントの `@serde(rename = "...")`。
- **物理量 `Quantity`**: `@serde(unit = "km")` のように固定単位を指定すると数値として変換し（次元不一致は `SHK-T010`）、指定しない場合は JSON/TOML/YAML では `{"unit":"m","value":10.0}`、CSV では `"10.0 m"` として次元検証付きで往復します。

## 型引数のまま変換する

`T: Codec` の制約を付けた総称関数は、`T` や `Page[T]` のような型引数を含む型を JSON・TOML・YAML で変換できます。`Codec` は変換できる型すべてが実装しているので、`@derive` や `impl` は要りません（[ADR 0204](https://github.com/ks250206/shiki-lang/blob/main/specification/0204-codec-bound.md)）。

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

```text title="実行結果"
Ok(Page { items: [1, 2], total: 2 })
Err("JSON byte 10: items: expected '\"'")
Ok((1, "a: b"))
```

- 変換できない型（関数、`Int` をキーにした `Map`、不変条件のある構造体を含む型）を渡すと、呼び出し位置で `SHK-T007`「F does not implement Codec」になります。制約のない型引数を変換すると `SHK-T011` です。
- Stage 2 ではメソッドにも `[T: Codec]` を付けられます（[型付き JSON ハンドラー](../async/#型付き-json-ハンドラーを登録する)）。CSV には具体的な型を書きます。

## 木構造と PATCH を変換する

自分自身を含む構造体と列挙型（木構造やコメントのスレッド）も変換できます。構造体のフィールドの `Option[Option[T]]` は、キーがなければ `None`、`null` なら `Some(None)` です。不変条件のある構造体は書き出せます。`Json.encode_pretty` は字下げした JSON を返します（[ADR 0205](https://github.com/ks250206/shiki-lang/blob/main/specification/0205-recursive-and-pretty-data.md)）。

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

```text title="実行結果"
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

- 再帰する値の入れ子は 128 段までです。超えると `Err("recursive values nest deeper than 128 levels")` です。
- `Option[Option[T]]` は構造体のフィールドだけで使えます。書き出しでは `None` のフィールドを省き、`Some(None)` を `null` にします。TOML には `null` がないので `Some(None)` は書き出せません。
- 不変条件のある構造体は読み込めません。不変条件のない構造体に読み込み、`try_from` を呼びます。

## 対応範囲

変換部分は Playground、CLI のインタプリタ、ネイティブ（`--target native --pipeline core` のコンパイル時静的コーデック生成を含む）、Wasm、JavaScript の各ターゲットで共通です。ファイルを使うサンプル全体は CLI のインタプリタで実行します。`Csv.decode_options` などのオプション付きの変換も同じです。`csv.open` などのファイルの逐次読み込みは、`fs.open_lines` と同じく CLI のインタプリタで実行します。文字列を読む `csv.open_text` と `csv.next_text` はすべてのターゲットで使えます。詳細は [ADR 0112](https://github.com/ks250206/shiki-lang/blob/main/specification/0112-unified-serde-attributes.md)、[ADR 0079](https://github.com/ks250206/shiki-lang/blob/main/specification/0079-csv-stream.md)、[ADR 0078](https://github.com/ks250206/shiki-lang/blob/main/specification/0078-json-codec.md) を参照してください。

入出力は各 16 MiB までです。読み込む JSON の値と CSV のセルは、1 回の読み込みでそれぞれ 1,048,576 個までです。型引数は `T: Codec` の制約を通して変換します。関数、非 `String` キーの `Map`、`newtype` の直接変換、フィールド以外の二重の `Option` には対応していません（カスタム変換には `@serde(with = ...)` を使用できます）。不変条件のある型を作るときは基底型に読み込み、`try_from` を呼びます。
