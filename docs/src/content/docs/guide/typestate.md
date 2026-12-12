---
title: 型で操作の順序を守る
description: 測定の開始と終了を例に、状態を型で表し、古いハンドルの再使用を検出します。
---

[Playground で模擬デバイスを開く](../../playground/?example=typestate)

測定を始めた後にもう一度開始したらどうなるでしょう。状態を型に含めると、実行前にこの誤りを見つけられます。ここでは番号を 10 倍した値を測定値とする模擬デバイスを使います。外部機器との通信はありません。

## 同じ値に別の型を付ける

`newtype` は基底型が同じでも名前の違う型を作ります。例えば次の `DeviceId` と `Int` は区別されます。明示的に包み、`.value()` で取り出します。

```shiki
newtype DeviceId = Int

fn main() effects { Console } {
  let id = DeviceId(7)
  println(id.value())
}
```
```text title="実行結果"
7
```

状態にデータが不要なら基底型に `Unit` を使えます。作成時に条件を調べる場合は [`where` と `try_from`](../contracts/) を使います。

## 測定の前後で型を変える

`Device[Connected]` は接続済み、`Device[Measuring]` は測定中です。`State` はフィールドに保存しません。各関数の戻り値の型から、次に受け付ける操作が決まります。

```shiki title="device.shiki"
module device

pub newtype Connected = Unit
pub newtype Measuring = Unit

pub affine struct Device[State] {
  id: Int,
}

pub fn connect(id: Int) -> Result[Device[Connected], String] {
  if id <= 0 || id > 99 {
    return Err("invalid device id")
  }
  Ok(Device { id: id })
}

pub fn start(device: Device[Connected]) -> Device[Measuring] {
  Device { id: device.id }
}

pub fn finish(device: Device[Measuring]) -> (Device[Connected], Int) {
  let id = device.id
  (Device { id: id }, id * 10)
}

pub fn close(device: Device[Connected]) -> Int {
  device.id
}
```

`affine struct` の値は定義したモジュール内でだけ作れます。読み出すとその束縛を使い切ります。たとえば `start(ready)` の後は返ってきた `active` を使ってください。`finish` は次の操作に使えるハンドルと測定値をまとめて返します。

```shiki title="main.shiki"
import device

fn measure(id: Int) -> Result[Int, String] {
  let ready = device.connect(id)?
  let active = device.start(ready)
  let (idle, sample) = device.finish(active)
  assert device.close(idle) == id
  Ok(sample)
}

fn main() effects { Console } {
  println(measure(7))
  println(measure(0))
}
```
```text title="実行結果"
Ok(70)
Err(invalid device id)
```

[配布 ZIP](../rc/) のルートで `./shiki run examples/typestate/main.shiki` を実行しても同じ結果を確認できます。

## 型検査で試す

Playground の `let active = device.start(ready)` の直後に、次の行を一つずつ追加して「型検査」を押してください。

| 追加する行 | 検出される誤り |
| --- | --- |
| `device.close(active)` | `SHK-T001`。測定中のため、先に `finish` が必要です。 |
| `device.close(ready)` | `SHK-T013`。`ready` はすでに `start` に渡しました。 |

## 一度だけ使える範囲

- フィールドの参照や表示も値全体を消費します。タプル、`Option`、`Result` で包んでもこの制限が残ります。
- `if` や `match` の別々の分岐で同じハンドルを使えます。後続の処理に進む分岐で一度でも使ったら、合流後には使えません。
- ループの外のハンドルは繰り返し部分で消費できません。各反復で新しく作ったものは使えます。
- この開発版では可変束縛、配列、普通の構造体、列挙型、総称関数の型引数、クロージャへの取り込み、契約やガードでの消費に制限があります。

値を使わず破棄することはできます。必ず閉じることや、別の接続が同じ装置を指していないことは保証しません。状態遷移を定義するモジュールの実装は別途検査してください。
