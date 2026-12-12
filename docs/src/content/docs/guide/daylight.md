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
- `time.parse("2024-02-29T12:00:00+09:00")` は UTC 基準の `Timestamp` を返します。`time.format(t, "UTC")` で UTC 表示になります。RFC 3339 のうち秒の小数は最大 3 桁、区切りは T、UTC は Z です。うるう秒と −00:00 は未対応です。
- `time.elapsed(a, b)` と `time.add(a, d)` はミリ秒単位で計算します。1 か月のように長さが一定でない期間は含めません。

## 処理時間を測る

`shiki run examples/clock.shiki` は `Clock.now_millis()` で UTC の現在時刻、`Clock.monotonic_nanos()` の差で処理時間を表示します。どちらも [await](../async/) と `effects { Async, Clock }` が必要です。単調時計の原点はプロセス内の最初の読み取りで、他のプロセスや保存した日時との比較には使えません。

この例は CLI と Playground のほか、[単体の native・Wasm](../build/) でも実行できます。時計の読み取りやファイル操作はホスト側のインタプリタで扱います。

## 暦日を動かす

`time.add_days(time.date("2024-02-28")?, 1)?`（メソッド形式: `d.add_days(1)?`）は 2 月 29 日です。`d.sub_days(1)?` で前日に戻ります。`d.weekday()?` は月曜を 1、日曜を 7 とします。`Timestamp` や `Duration` にも `t.add(dur)?`、`t.elapsed(end)?`、`t.format("UTC")?`、`t.to_date("Asia/Tokyo")?`、`dur.add(other)?` のメソッドがあります。

`time.to_date(t, "Asia/Tokyo")?` で時点から現地の暦日を求めます。逆向きの `time.at_midnight(d, zone)?` は `Local` を返します。現地の午前 0 時が存在しない日や、同じ時刻が二度ある日は `Gap` と `Fold` を処理してください。

## ログのミリ秒をそろえる

`time.format_millis(t, "UTC")?` は秒の小数部分を常に 3 桁にします。例えば `19:31:58.41Z` は `19:31:58.410Z`、整数秒は `.000Z` になります。`time.format` は従来どおり末尾の 0 を省略します。どちらも指定した地域のオフセットを保ちます。
