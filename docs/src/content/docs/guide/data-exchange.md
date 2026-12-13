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

`Csv.decode(text)` は `Result[Array[T], String]` を返します。`T` は列名に対応するフィールドを持つ構造体です。次の例では `?` でエラーを呼び出し元に返すため、変数には成功時の型を指定します。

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

## JSON で構造体を往復する

`Json.encode(value)` は `Result[String, String]` を返します。`Json.decode(text)` は戻り値や変数の型から読み込む形を決めます。失敗の説明は `String` です。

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
Err(JSON byte 35: unknown field "created")
Ok(User { email: None, id: 7, name: 式, score: 0, tags: [] })
Ok({"user-id":7,"name":"式","tags":[],"score":0.0,"email":null})
```

- `@json(rename = "user-id")` は JSON のキーだけを変えます。読み書きの両方で `user-id` を使い、元の `id` というキーは受け付けません。外部名は空にできず、構造体の中で一意である必要があります。
- `@json(default = ...)` はキーが無いときの値です。`Int`、`F64`、`Bool`、`Char`、`String` のリテラルと、配列の `[]` を書けます。式は書けません。`null` は値なので、`Option` でないフィールドに `null` があれば `Err` です。`Option` のフィールドは省略すると `None` になるため、既定値を書けません。
- `Json.decode_lenient(text)` は構造体の未知のキーを読み飛ばします。読み飛ばす値も JSON として正しい必要があり、入れ子は 64 段まで、値の数は読み込み全体の上限に含まれます。`Json.decode` は従来どおり未知のキーを拒否します。
- `Json.encode_declared(value)` はキーをフィールドの宣言順に並べます。`Json.encode` は従来どおり（別名があれば別名の）昇順です。
- `@csv` と `@json` は 1 つのフィールドに両方書けます。CSV の見出しは `@csv`、JSON のキーは `@json` で決まります。

## 対応範囲

変換部分は Playground、CLI のインタプリタ、ネイティブと Wasm の各ターゲットで共通です。JavaScript ターゲットは `Json` に対応していません。ファイルを使うサンプル全体は CLI のインタプリタで実行します。

入出力は各 4 MiB までです。読み込み時は JSON の値や CSV のセル数にも上限があります。具体化済みの型を使ってください。再帰型、二重の `Option`、関数、`Map`、`newtype` や物理量の直接変換には対応していません。制約付きの型を作るときは基底型に読み込み、`try_from` を呼びます。
