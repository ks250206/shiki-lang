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

`Map` のキーや `Set` の要素にしたり、並べ替えたりするには、宣言の前に `@derive(Eq, Hash, Ord)` を書きます。比較とハッシュは基底型の `Int` のものを使います。基底型が持たないトレイト（`F64` の `Hash` など）を指定すると `SHK-T007` になります。

```shiki
@derive(Eq, Hash, Ord)
newtype DeviceId = Int

fn main() effects { Console } {
  let names: Map[DeviceId, String] = Map.new().insert(DeviceId(7), "probe")
  println(names.get(DeviceId(7)))
  println([DeviceId(9), DeviceId(2)].sorted())
}
```
```text title="実行結果"
Some("probe")
[DeviceId(2), DeviceId(9)]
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
Err("invalid device id")
```

[配布 ZIP](../rc/) のルートで `./shiki run examples/typestate/main.shiki` を実行しても同じ結果を確認できます。

## 型検査で試す

Playground の `let active = device.start(ready)` の直後に、次の行を一つずつ追加して「型検査」を押してください。

| 追加する行 | 検出される誤り |
| --- | --- |
| `device.close(active)` | `SHK-T001`。測定中のため、先に `finish` が必要です。 |
| `device.close(ready)` | `SHK-T013`。`ready` はすでに `start` に渡しました。 |

## ハンドルを入れ物ごと渡す

接続済みの装置を、測定待ちの箱に入れて別の関数に渡してみましょう。箱を `affine struct`、予約の有無を `affine enum` で宣言すると、どちらも値全体を一度だけ使えます。先ほどの `device.shiki` と次の `main.shiki` を組み合わせます。

```shiki title="main.shiki"
import device

affine struct Box[T] { item: T }
affine enum Slot[T] { Full(T), Vacant }

fn finish(slot: Slot[Box[device.Device[device.Connected]]]) -> Int {
  match slot {
    Full(box) => device.close(box.item),
    Vacant => 0,
  }
}

fn reserve(id: Int) -> Result[Int, String] {
  let ready = device.connect(id)?
  let box = Box { item: ready }
  let slot = Full(box)
  Ok(finish(slot))
}

fn main() effects { Console } {
  println(reserve(7))
  println(finish(Vacant))
}
```
```text title="実行結果"
Ok(7)
0
```

`Full(box)` で箱を移し、`finish(slot)` で予約を移します。その後に同じ箱や予約をもう一度読むと `SHK-T013` になります。空の `Vacant` でも型全体にこの規則が適用されます。公開された列挙型なら、別のモジュールで `match` によって中身を取り出せます。値を作るのは定義元のモジュールです。

## 一度だけ使える範囲

- フィールドの参照や表示も値全体を消費します。タプル、`Option`、`Result` で包んでもこの制限が残ります。
- `if` や `match` の別々の分岐で同じハンドルを使えます。後続の処理に進む分岐で一度でも使ったら、合流後には使えません。
- ループの外のハンドルは繰り返し部分で消費できません。各反復で新しく作ったものは使えます。
- 可変束縛、配列、通常の構造体や列挙型、総称関数の型引数には複製可能な値が必要です。`affine struct Batch[T] { items: Array[T] }` のように配列を内包する場合も、`T` にハンドルを使えません。クロージャによる捕捉、契約やガードでの消費も検査します。

値を使わず破棄することはできます。必ず閉じることや、別の接続が同じ装置を指していないことは保証しません。状態遷移を定義するモジュールの実装は別途検査してください。
