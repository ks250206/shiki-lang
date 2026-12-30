---
title: 日時と夏時間の境界
description: 暦日、UTC の時点、経過時間を区別し、夏時間の切り替えで時計の表示が飛ぶ場合と重なる場合を扱います。
---

暦日、UTC の時点、経過時間を区別し、夏時間の切り替えで時計の表示が飛ぶ場合と重なる場合を扱います。

[Playground で実行](../../playground/?example=daylight) または `shiki run examples/daylight.shiki` で確認できます。

```shiki
import std.time as time

fn check() -> Result[Int, String] {
  let zone = "America/New_York"
  let spring = time.resolve("2024-03-10T02:30:00", zone)?
  match spring {
    time.Gap => {},
    _ => return Err("expected a gap"),
  }
  let fall = time.resolve("2024-11-03T01:30:00", zone)?
  match fall {
    time.Fold(a, b) => {
      let d = time.elapsed(a, b)?
      assert time.add(a, d)? == b
      Ok(d.millis)
    },
    _ => Err("expected a fold"),
  }
}

fn main() effects { Console } {
  println(check())
}
```

```text title="実行結果"
Ok(3600000)
```

## 壁時計の時刻を解釈する

`time.resolve` はローカル時刻と IANA タイムゾーン名を受け取ります。ニューヨークでは春の 02:30 が存在せず `Gap` になります。通常なら `Unique(t)` です。秋の 01:30 は 2 回あり、`Fold(a, b)` が早い方から両方の時点を返します。存在しない地域名や壊れた日付は `Err` です。

- `time.date("2024-02-29")` は暦日を検査します。
- `time.parse("2024-02-29T12:00:00+09:00")` は UTC 基準の `Timestamp` を返します。`time.format(t, "UTC")` で UTC 表示になります。RFC 3339 のうち区切りは T、UTC は Z です。秒の小数は 1〜9 桁を受け付け、ミリ秒未満の桁は切り捨てます。うるう秒と −00:00 は未対応です。扱える時点は 0000-01-01T00:00:00Z から 9999-12-30T22:00:00.999Z までです。上限が 9999 年の末日より手前なのは、どの時点もオフセット ±25 時間以内の現地時刻が 9999 年以内に収まるようにしているためです。範囲外の日時は `Err` になります。
- `time.elapsed(a, b)` と `time.add(a, d)` はミリ秒単位で計算します。1 か月のように長さが一定でない期間は含めません。

## 処理時間を測る

`shiki run examples/clock.shiki` は `Clock.now_millis()` で UTC の現在時刻、`Clock.monotonic_nanos()` の差で処理時間を表示します。どちらも [await](../async/) と `effects { Async, Clock }` が必要です。単調時計の原点はプロセス内の最初の読み取りで、他のプロセスや保存した日時との比較には使えません。

この例は CLI と Playground のほか、[単体の native・Wasm](../build/) でも実行できます。時計の読み取りやファイル操作はホスト側のインタプリタで扱います。

## 暦日を動かす

`time.add_days(time.date("2024-02-28")?, 1)?`（メソッド形式: `d.add_days(1)?`）は 2 月 29 日です。`d.sub_days(1)?` で前日に戻ります。`d.weekday()?` は月曜を 1、日曜を 7 とします。`Timestamp` や `Duration` にも `t.add(dur)?`、`t.elapsed(end)?`、`t.format("UTC")?`、`t.to_date("Asia/Tokyo")?`、`dur.add(other)?` のメソッドがあります。

`time.to_date(t, "Asia/Tokyo")?` で時点から現地の暦日を求めます。逆向きの `time.at_midnight(d, zone)?` は `Local` を返します。現地の午前 0 時が存在しない日や、同じ時刻が二度ある日は `Gap` と `Fold` を処理してください。

## 書式を指定して表示・解析する

`t.format_with("%Y/%m/%d %H:%M", "Asia/Tokyo")?` は strftime 形式の書式で時点を表示します。逆向きの `time.parse_with(text, "%d/%m/%Y %H:%M", zone)?` は `Local` を返します。書式に `%z`、`%:z`、`%s` が含まれていれば文字列が時点を一つに決めるので `Unique` です。含まれていなければ `zone` の現地時刻として `time.resolve` と同じく `Gap`、`Unique`、`Fold` のいずれかになります。時刻を書式に含めない場合は 0 時になります。

使える指定子は次のとおりです。これ以外の指定子やフラグは `Err` です。書式は 256 バイト、解析する文字列は 1024 バイトまでです。

| 指定子 | 例 | 意味 |
| --- | --- | --- |
| `%Y` `%y` | `2024` `24` | 4 桁の年、2 桁の年（解析では 1969〜2068） |
| `%m` `%d` `%e` | `07` `05` ` 5` | 月、日（`%e` は空白埋め） |
| `%H` `%I` `%M` `%S` | `17` `05` `31` `59` | 24 時間制の時、12 時間制の時、分、秒 |
| `%p` `%P` | `PM` `pm` | 午前・午後 |
| `%f` `%3f` `%.f` `%.3f` | `041` `041` `.041` `.041` | 秒の小数（`%.f` は小数が 0 なら空） |
| `%j` | `197` | 年内の通算日 |
| `%a` `%A` `%b` `%B` | `Mon` `Monday` `Jul` `July` | 英語の曜日名と月名（解析では大文字小文字を区別しません） |
| `%F` `%T` `%R` | `2024-07-15` `02:31:59` `02:31` | `%Y-%m-%d`、`%H:%M:%S`、`%H:%M` |
| `%z` `%:z` | `+0900` `+09:00` | UTC からのオフセット |
| `%Z` | `JST` | タイムゾーンの略称（表示のみ。略称は地域間で重複するため解析には使えません） |
| `%s` | `1720978319` | Unix 時間の秒 |
| `%%` | `%` | `%` そのもの |

`%-m/%-d` のように `%` の直後に `-` を書くと、桁をそろえる 0 や空白を付けずに表示します。1 月 1 日は `%m/%d` で `01/01`、`%-m/%-d` で `1/1` です。`-` を付けられるのは数を表す `%Y`・`%y`・`%m`・`%d`・`%e`・`%H`・`%I`・`%M`・`%S`・`%j` だけです。`%-Z` や末尾の `%-` は `Err` になります。`time.parse_with` の書式には使えません。解析の `%m` や `%d` は、0 のない `1` もそのまま読みます。

解析では `%a` の曜日が日付と一致しなければ `Err` です。JavaScript ターゲットでも同じ結果になり、出力には時間帯データが含まれます。

## ログのミリ秒をそろえる

`time.format_millis(t, "UTC")?` は秒の小数部分を常に 3 桁にします。例えば `19:31:58.41Z` は `19:31:58.410Z`、整数秒は `.000Z` になります。`time.format` は従来どおり末尾の 0 を省略します。どちらも指定した地域のオフセットを保ちます。
