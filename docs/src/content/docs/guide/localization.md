---
title: 日英の測定レポート
description: 同じ測定データを日英の表示に切り替え、保存用の JSON が変わらないことを検査します。
---

同じ測定データを日英の表示に切り替え、保存用の JSON が変わらないことを検査します。

[Playground で実行](../../playground/?example=localization) または `shiki run examples/localization.shiki` で確認できます。

```shiki
import std.time as time
import std.i18n as tr

struct Reading { volts: F64, at: String }

fn report(row: Reading, language: String) -> Result[String, String] {
  let loc = tr.locale(language)?
  let fallback = tr.locale("en")?
  let messages = [
    tr.Message { tag: "ja", key: "count", one: "件", other: "件" },
    tr.Message { tag: "en", key: "count", one: " reading", other: " readings" },
  ]
  let label = tr.translate(messages, loc, fallback, "count", 2)?
  let volts = tr.unit(loc, row.volts, 2, "V")?
  let when = tr.datetime(loc, time.parse(row.at)?, "Asia/Tokyo")?
  Ok(when + "  2" + label + "  " + volts)
}

fn main() effects { Console } {
  let row = Reading { volts: 1234.5, at: "2024-02-29T03:00:00Z" }
  let raw = Json.encode(row)
  println(report(row, "ja-JP"))
  println(report(row, "en-US"))
  assert raw == Json.encode(row)
}
```

```text title="実行結果"
Ok(2024年02月29日 12:00:00+09:00  2件  1,234.50 V)
Ok(02/29/2024 12:00:00+09:00  2 readings  1,234.50 V)
```

## 表示にだけロケールを使う

`tr.locale` が扱うのは ja、ja-JP、en、en-US、en-GB です。翻訳は地域付きのタグ、言語、代替言語の地域付きタグ、代替言語の順で検索します。見つからないキーは `Err` です。英語の整数は絶対値 1 で `one`、それ以外で `other`、日本語は常に `other` を使います。

`tr.number` は桁区切り、`tr.unit` は数値と単位記号、`tr.currency` は USD と JPY を表示します。為替や物理量の単位変換は行いません。`tr.datetime` は指定した地域の時計に変換した後、日付の順序を整えます。en-GB に変更して月と日の順番を比較してください。

この版は日英用の限定的な規則を実装しています。CLDR 全体の規則や任意の地域には対応していません。

この例は CLI のインタプリタと Playground で動きます。単体の native・Wasm ファイルへのコンパイルには未対応です。
