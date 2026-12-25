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

## ループでハンドルを更新する

送信のたびに新しいセッションを返す関数で、多数のメッセージを順に送ってみましょう。ハンドルを `let mut` の変数に置くと、ループの中で関数に渡し、返ってきたハンドルを代入し直せます。

```shiki
newtype Authed = Unit

affine struct Session[State] { id: Int, seq: Int }

fn login(id: Int) -> Session[Authed] { Session { id: id, seq: 0 } }

fn send(s: Session[Authed], msg: String) -> Result[Session[Authed], String] {
  if msg == "" {
    return Err(format("session {} refused message {}", s.id, s.seq))
  }
  Ok(Session { seq: s.seq + 1, ..s })
}

fn send_all(initial: Session[Authed], count: Int) -> Result[Session[Authed], String] {
  let mut s = initial
  for i in 0..<count {
    let next = send(s, i.to_string())?
    s = next
  }
  Ok(s)
}

fn close(s: Session[Authed]) -> Int { s.seq }

fn main() effects { Console } {
  match send_all(login(7), 20000) {
    Ok(s) => println(close(s)),
    Err(e) => println(e),
  }
  println(send(login(8), "").is_err())
}
```

```text title="実行結果"
20000
true
```

`send(s, ...)` で `s` は移動済みになり、`s = next` で再び使えるようになります。反復の終わりまでに代入し直さないと、次の反復で移動済みの値を使うことになるため `SHK-T013` です。分岐の片方だけで代入する場合も同じです。`break` で抜ける場合は代入しなくてかまいませんが、ループの後で `s` を使うと `SHK-T013` になります。

`s.id` や `s.seq` のように、複製できる型のフィールドを読んでも値は移動しません。そのため `Session { seq: s.seq + 1, ..s }` は、`s.seq` を読んでから `..s` で値を一度だけ使います。

## 一度だけ使える範囲

- 値として読む（引数に渡す、別の変数に束縛する、照合する、表示する）と値全体を消費します。複製できる型のフィールドの参照だけは消費しません。タプル、`Option`、`Result` で包んでもこの制限が残ります。
- `if` や `match` の別々の分岐で同じハンドルを使えます。後続の処理に進む分岐で一度でも使ったら、合流後には使えません。
- `let mut` でない、ループの外のハンドルは繰り返し部分で消費できません。各反復で新しく作ったものは使えます。`let mut` の変数は、上のように反復ごとに代入し直せば消費できます。
- 配列、通常の構造体や列挙型、総称関数の型引数には複製可能な値が必要です。`affine struct Batch[T] { items: Array[T] }` のように配列を内包する場合も、`T` にハンドルを使えません。クロージャによる捕捉、契約やガードでの消費も検査します。

値を使わず破棄することはできます。必ず閉じることや、別の接続が同じ装置を指していないことは保証しません。状態遷移を定義するモジュールの実装は別途検査してください。

## `affine struct` と `invariant` の併用（Stage 2）

Stage 2 では、`affine struct` にも `invariant` を宣言できます。述語はコピー可能フィールドに対する純粋な観測式に限定され、非コピー（アフィン）フィールドの消費・参照やエフェクト呼び出しはコンパイル時に拒否されます（`SHK-T013` / `SHK-E001`）。

```shiki
affine struct Session {
  id: Int,
  invariant id > 0,
}

fn close(s: Session) -> Int { s.id }

fn main() effects { Console } {
  match Session.try_from(42) {
    Ok(s) => println(close(s)),
    Err(e) => println(e),
  }
  println(Session.try_from(0).is_err())
}
```

- `Session.try_from(...)` は各引数を所有権移動で受け取ります。検証に失敗して `Err` を返す場合でも、渡したアフィン引数はすでに消費済みとなり、呼び出し元では再利用できません。
- `affine struct` の `invariant` および下記の `local` アフィン借用は Stage 2 専用機能であり、Stage 0 のみビルドでは `SHK-B002` で明示的に拒否されます（[ADR 0401](https://github.com/ks250206/shiki-lang/blob/main/specification/0401-affine-invariant-local-borrow-result-lint.md)）。

## `local` 引数による直接同期の非移動借用

直接呼び出しの同期関数・メソッドで引数を `local` にすると、アフィン値を移動（消費）せずに読み取り専用で借用できます。呼び出し元は所有権を保ったまま複数回観測し、最後に消費できます。

```shiki
affine struct Session {
  id: Int,
  invariant id > 0,
}

fn inspect(local s: Session) -> Int { s.id }
fn consume(s: Session) -> Int { s.id * 10 }

fn main() effects { Console } {
  let s = Session { id: 7 }
  let a = inspect(s)
  let b = inspect(s)
  let c = consume(s)
  println(a + b + c)
}
```

- 借用した `local` 引数からはコピー可能フィールドの読み取りと、別の直接同期 `local` 引数への転送だけが可能です。借用引数からの move、アフィンフィールドの取り出し、再代入、非 `local` 引数への転送、返却・脱出は `SHK-T013` / `SHK-T016`（および Core 検証器の `LocalEscape`）で拒否されます。
- `inspect(s, consume(s))` や `pair(consume(s), s)` のように、同じ呼び出しの中で同じアフィン値を借用しつつ消費・変更する競合も拒否されます。
- `async` 関数、`extern "C"` 関数、`@generator`、および `dyn` トレイトオブジェクト経由の呼び出しは対象外です。
