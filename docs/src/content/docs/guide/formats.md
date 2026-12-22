---
title: TOML・YAML と型付き変換
description: センサーの設定を TOML から読み、名前と単位をそろえ、YAML に書き出します。
---

センサーの設定を TOML から読み、名前と単位をそろえ、YAML に書き出します。

[Playground で実行](../../playground/?example=formats) または `shiki run examples/formats.shiki` で確認できます。

```shiki
import std.serde as serde

struct Wire { sensor_id: String, millivolts: Int, label: Option[String] }
struct Reading { id: String, volts: F64, label: String }

fn read(text: String) -> Result[Wire, String] { Toml.decode(text) }

fn normalize(w: Wire) -> Result[Reading, String] {
  if w.millivolts < 0 {
    return Err("negative voltage")
  }
  Ok(Reading { id: w.sensor_id, volts: w.millivolts.to_f64() / 1000.0, label: w.label.unwrap_or("V") })
}

fn convert() -> Result[String, String] {
  let row = serde.decode("sensor_id = \"A\"\nmillivolts = 1250\n", read, normalize)?
  let yaml = Yaml.encode(row)?
  let parsed: Result[Reading, String] = Yaml.decode(yaml)
  let copy = parsed?
  assert row == copy
  let toml = Toml.encode(row)?
  let saved: Result[Reading, String] = Toml.decode(toml)
  assert row == saved?
  Ok(row.id + " " + row.volts.to_string() + " " + row.label)
}

fn main() effects { Console } {
  println(convert())
}
```

```text title="実行結果"
Ok("A 1.25 V")
```

## 変換を関数で指定する

`Wire` はファイルに書かれた型で、`Reading` は計算に使う型です。`normalize` で `sensor_id` を `id` に対応させ、ミリボルトをボルトに直します。`label` が省略された場合の既定値は V です。

`serde.decode(text, read, normalize)` は 2 つの純粋な関数を順に適用します。独自形式を追加するには `read` を同じ型の関数に差し替えます。逆向きの `serde.encode(value, adapt, write)` も、変換と書式化をそれぞれ関数で渡します。ファイルへの保存には別途 [書き込み権限](../rc/) が必要です。

## 不正な入力を試す

`millivolts` を二度書く、値を文字列にする、未知のキーを加えると、型付きの値を作る前に失敗します。負の値は変換関数で拒否しています。必須の項目と省略できる項目を `Option` で区別する規則は [JSON と CSV](../data-exchange/) も参照してください。

入力は 4 MiB 以内です。JSON と相互変換できる値を使い、TOML はテーブルを根とし、日時は引用符付き文字列にします。YAML は 1 文書で、アンカー、別名、マージキーは使えません。YAML の引用符なしの値は、受け取る型が `String` のときは書いたとおりの文字列になります。`no`、`0123`、`1.50` は `"no"`、`"0123"`、`"1.50"` として読みます。`Int`、`Bool`、`F64` のフィールドでは従来どおり YAML の数値や真偽値として解釈します。`~` や `null` を `String` で受けると失敗するので、省略できる値は `Option[String]` にします。TOML と YAML は JavaScript ターゲットでも同じ結果と上限で動きます。

この例は CLI と Playground のほか、[単体の native（`--pipeline core` の静的コーデック生成を含む）・Wasm](../build/) でも実行できます。時計の読み取りやファイル操作はホスト側の実行基盤で扱います。

## 同じ型のフィールドをまとめて扱う

`serde.rename([("sensor_id", 42)], "sensor_id", "id")?` は `[("id", 42)]` を返します。変換元が見つからない場合と、変換先がすでにある場合は `Err` です。`serde.with_default(fields, "gain", 1)?` はフィールドが存在しないときだけ末尾に追加します。対象のキーが複数ある場合は曖昧なので拒否します。異なる型を持つレコードには上の `normalize` を使えます。
