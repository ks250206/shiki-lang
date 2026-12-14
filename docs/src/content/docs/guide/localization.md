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
Ok("2024年02月29日 12:00:00+09:00  2件  1,234.50 V")
Ok("02/29/2024 12:00:00 PM +09:00  2 readings  1,234.50 V")
```

## 表示にだけロケールを使う

翻訳は指定した地域のタグ、言語、代替言語の地域タグ、代替言語の順で検索します。見つからないキーは `Err` です。選ばれた翻訳の言語に従って整数の複数形を決めます。

| 言語と地域タグ | 12345.50 の表示 | `one` を選ぶ整数 |
| --- | --- | --- |
| ja、ja-JP | 12,345.50 | なし |
| en、en-US、en-GB | 12,345.50 | ±1 |
| de、de-DE | 12.345,50 | ±1 |
| fr、fr-FR | 12 345,50 | 0、±1 |
| es、es-ES | 12.345,50 | ±1 |
| zh、zh-CN | 12,345.50 | なし |
| ko、ko-KR | 12,345.50 | なし |

フランス語の桁区切りは U+202F、スペイン語では整数部が 5 桁以上で区切ります。`tr.unit` で単位記号を付け、`tr.datetime` で指定したタイムゾーンの日時を表示します。`tr.currency` は JPY・KRW を小数なし、USD・GBP・EUR・CNY を小数 2 桁で表示します。為替換算は行いません。このほかロシア語（ru-RU）、アラビア語（ar-EG）、ポーランド語（pl-PL）、イタリア語（it-IT）、ポルトガル語（pt-BR）、ウクライナ語（uk-UA）も指定できます。地域を省いた言語タグも使えます。

この例は CLI と Playground のほか、[単体の native・Wasm](../build/) でも実行できます。時計の読み取りやファイル操作はホスト側のインタプリタで扱います。

## 複数形が 3 種類以上ある場合

`tr.plural_category(tr.locale("ru")?, 22)?` は `"few"`、アラビア語の 0 は `"zero"` です。`tr.PluralMessage` に `tag`、`key`、`zero`、`one`、`two`、`few`、`many`、`other` を用意し、`tr.translate_plural(rows, loc, fallback, key, count)?` で表示します。選択した翻訳の言語で整数の絶対値を判定します。従来の `Message` では `one` 以外はすべて `other` になります。

`scripts/cldr.py` は Babel 2.17.0 経由で CLDR 46 の表を生成します。通常のビルドに Python は不要です。数値はラテン数字、日付は桁数を揃えた形式です。時刻は en-US などでは午前・午後を付け、en-GB などでは 24 時間で表示します。通貨は上記に加え RUB、EGP、PLN、BRL、CAD、AUD、CHF、INR、KWD が使えます。
