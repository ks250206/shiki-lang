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

値を使わず破棄することはできます。必ず消費させるには、下の [`linear` 型](#必ず消費する-linear-型stage-2)を使います。ただし、別の接続が同じ装置を指していないことは保証しません。状態遷移を定義するモジュールの実装は別途検査してください。

## `affine struct` と `invariant` の併用（Stage 2）

Stage 2 では、`affine struct` にも `invariant` を宣言できます。述語はコピー可能フィールドに対する純粋な観測式に限定され、非コピー（アフィン）フィールドの消費・参照やエフェクト呼び出しはコンパイル時に拒否されます（`SHK-T013` / `SHK-E001`）。

```shiki stage2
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
```text title="実行結果"
42
true
```

- `Session.try_from(...)` は各引数を所有権移動で受け取ります。検証に失敗して `Err` を返す場合でも、渡したアフィン引数はすでに消費済みとなり、呼び出し元では再利用できません。
- `affine struct` の `invariant` および下記の `local` アフィン借用は Stage 2 専用機能であり、Stage 0 のみビルドでは `SHK-B002` で明示的に拒否されます（[ADR 0401](https://github.com/ks250206/shiki-lang/blob/main/specification/0401-affine-invariant-local-borrow-result-lint.md)）。

## `local` 引数による直接同期の非移動借用

直接呼び出しの同期関数・メソッドで引数を `local` にすると、アフィン値を移動（消費）せずに読み取り専用で借用できます。呼び出し元は所有権を保ったまま複数回観測し、最後に消費できます。

```shiki stage2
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
```text title="実行結果"
84
```

- 借用した `local` 引数からはコピー可能フィールドの読み取りと、別の直接同期 `local` 引数への転送だけが可能です。借用引数からの move、アフィンフィールドの取り出し、再代入、非 `local` 引数への転送、返却・脱出は `SHK-T013` / `SHK-T016`（および Core 検証器の `LocalEscape`）で拒否されます。
- `inspect(s, consume(s))` や `pair(consume(s), s)` のように、同じ呼び出しの中で同じアフィン値を借用しつつ消費・変更する競合も拒否されます。
- `async` 関数、`extern "C"` 関数、`@generator`、および `dyn` トレイトオブジェクト経由の呼び出しは対象外です。

## コールバックと `use <-` の中で借用する（Stage 2）

後続の処理をコールバックとして受け取る関数の中でも、外側のハンドルを使えます。引数の宣言が、コールバックの使われ方を約束します。

| 引数の宣言 | 呼び出し側のクロージャができること |
| --- | --- |
| `f: fn(Int) -> Int` | 外側のハンドルは使えません。 |
| `local f: fn(Int) -> Int` | 読み取り専用の借用ができます。何回呼ばれるかは決まっていません。 |
| `local once f: fn() -> Int` | ちょうど 1 回呼ばれるので、消費もできます。 |

次の例は、`each` の中でセッションを 2 回観測し、`run` の中で閉じます。

```shiki stage2
affine struct Session { id: Int }

fn inspect(local s: Session) -> Int { s.id }
fn close(s: Session) -> Int { s.id * 10 }

fn each(n: Int, local f: fn(Int) -> Int) -> Int { f(n) + f(n + 1) }
fn run(local once f: fn() -> Int) -> Int { f() }

fn main() effects { Console } {
  let s = Session { id: 7 }
  let sum = {
    use x <- each(1)
    inspect(s) + x
  }
  println(sum)
  let last = {
    use <- run()
    close(s)
  }
  println(last)
}
```
```text title="実行結果"
17
70
```

- 借用した値は、`use` を含むブロックの後もそのまま使えます。`local once` のコールバックで消費した値は、呼び出しの後では使えません。
- `local` の引数は、返却・格納・タスクへの受け渡しができないので、呼び出しが戻った後に呼ばれることはありません。違反は `SHK-T016` です。
- `local once` を受け取る関数は、`?` や `return` を含むすべての経路で、引数をちょうど 1 回呼ぶか、別の `local once` 引数へ渡します。守らないと `SHK-T016` になります。名前のない `local once _` も宣言できません。
- コールバックが実行されるのは、すべての引数を評価した後です。`run(fn() { close(s) }, step()?)` の `?` で抜けると `s` は消費されないので、`linear` の値なら拒否されます。
- WIT の `resource` を持つ値は、まだクロージャで捕捉できません（`SHK-B001`）。引数として渡します。
- 直接呼び出しの引数に書いたクロージャか `use` だけが対象です。変数に入れたクロージャ、`async` 関数、`dyn` のメソッド、`extern "C"` 関数、`Console.capture` や `map` のような組み込み操作では、これまでどおり `SHK-T013` になります。

## 必ず消費する `linear` 型（Stage 2）

`affine struct` の値は、使わずに捨てることもできます。閉じ忘れやコミット忘れを見つけたいときは `linear struct` か `linear enum` にします。`linear` の値は、どの経路でもちょうど 1 回消費しなければなりません。

```shiki stage2
linear struct Tx { id: Int }

fn begin(id: Int) -> Tx { Tx { id } }
fn finish(tx: Tx) -> Unit effects { Console } {
  let Tx { id } = tx
  println(f"finish {id}")
}
fn rollback(tx: Tx) -> Unit effects { Console } {
  let Tx { id } = tx
  println(f"rollback {id}")
}
fn commit(tx: Tx) -> Int effects { Console } {
  let Tx { id } = tx
  println(f"commit {id}")
  id
}
fn step(n: Int) -> Result[Int, String] {
  if n > 0 { Ok(n) } else { Err("step failed") }
}

fn always(n: Int) -> Result[Int, String] effects { Console } {
  let tx = begin(1)
  defer { finish(tx) }
  let a = step(n)?
  Ok(a + tx.id)
}

fn transaction(n: Int) -> Result[Int, String] effects { Console } {
  let tx = begin(2)
  errdefer { rollback(tx) }
  let _ = step(n)?
  Ok(commit(tx))
}

fn main() effects { Console } {
  println(always(1))
  println(always(0))
  println(transaction(1))
  println(transaction(0))
}
```
```text title="実行結果"
finish 1
Ok(2)
finish 1
Err("step failed")
commit 2
Ok(2)
rollback 2
Err("step failed")
```

`defer` はすべての脱出で、`errdefer` は `Err` を返す脱出でだけ実行されます。

| 脱出 | `defer` | `errdefer` |
| --- | --- | --- |
| ブロックの末尾や `return` で `Err(e)` を返す | 実行する | 実行する |
| `Result` の `?` が `Err(e)` で抜ける | 実行する | 実行する |
| ブロックの末尾や `return` で `Ok(v)`・`Some(v)`・`None` を返す | 実行する | 実行しない |
| `Option` の `?` が `None` で抜ける | 実行する | 実行しない |
| `break`・`continue` | 実行する | 実行しない |

`None` は `errdefer` にとって失敗ではありません。`Option` を返す関数で `errdefer` だけが消費する値は、`?` が `None` で抜けると消費されないまま残るので拒否されます。その場合は `defer` を使います。

型検査は経路ごとに、後始末と本体の消費を合わせて数えます。`transaction` は、成功すれば `commit`、失敗すれば `rollback` だけが `tx` を消費します。

| 書き方 | 結果 |
| --- | --- |
| 使わないまま終わる、`let _ = tx`、`begin(1);`、`match` の `_` | `SHK-T013`。値を捨てています。 |
| `if` の片方だけで消費する、消費する前に `?` や `return` で抜ける | `SHK-T013`。消費しない経路があります。 |
| `errdefer` だけで消費して `Ok` を返す | `SHK-T013`。成功の経路で消費していません。 |
| `defer` で消費する値を本体や `errdefer` でも消費する | `SHK-T013`。2 回消費しています。 |
| `defer`・`errdefer` の中から `return` や `?` で抜ける | `SHK-T013`。後始末を実行している脱出を置き換えてしまいます。 |
| `lemma` の呼び出しや、`ghost fn` で宣言した関数を使う `assert` の中で消費する | `SHK-T013`。証明は消去され、実行されません。 |
| `Some(tx)?.close()` のように `?.` で消費する | `SHK-T013`。`None` のとき呼ばれません。`match` を使います。 |

- 値を最後に消費するには `let Tx { id } = tx` か `match` で分解します。`tx.id` を読むだけでは消費になりません。
- `linear` の値を含む `affine struct`・タプル・`Option`・`Result` も `linear` として扱います。通常の `struct` のフィールドには置けません。
- `errdefer { rollback(tx) }` の後で、`Result` を返す `commit(tx)` をブロックの末尾に置くと拒否されます。`commit` が `Err` を返すと `rollback` が 2 回目の消費になるからです。失敗しうる `commit` では、`errdefer` の代わりに、途中の失敗を `match` で受けて `rollback(tx)` を呼びます。
- 非同期タスクのキャンセルやトラップ（`panic` など）で中断した場合の消費は、この版では保証しません。

`linear` 型とコールバックでの借用は Stage 2 専用です。Stage 0 のみのビルドでは `SHK-B002` で止まります。詳しくは [ADR 0405](https://github.com/ks250206/shiki-lang/blob/main/specification/0405-linear-types-and-non-escaping-use-borrow.md) を参照してください。

## `affine newtype` / `linear newtype` と `Oneshot[T]`（Stage 2）

単一の基底値に 1 回限り消費（`affine`）または厳密 1 回消費（`linear`）の名目ラッパを 1 行で定義したいときは `affine newtype` / `linear newtype` を使えます（`pub`、ジェネリクス、`where self ...` 述語と併用可能）。

```shiki stage2
pub affine newtype Nonce = String where self.len() > 0
pub linear newtype Token[T] = T

fn use_nonce(n: Nonce) -> String { n.value() }

fn main() effects { Console } {
  match Nonce.try_from("abc-123") {
    Ok(n) => println(use_nonce(n)),
    Err(e) => println(e),
  }
  let tok = Token(42)
  println(tok.value())
}
```
```text title="実行結果"
abc-123
42
```

- `where` なしはコンストラクタ `Token(v)`、`where` ありは `Nonce.try_from(v) -> Result[Nonce, String]` を自動生成します。
- 自動生成される `.value()`（および `let Nonce(s) = n` のパターン分解）はレシーバを消費して中身を取り出します。2 回目の使用は `SHK-T013` となり、`linear newtype` では未消費破棄も `SHK-T013` で検出されます。

局所的に既存の値を一時的なワンショット値にしたい場合は、標準の `Oneshot[T]`（`affine`）または `MustConsume[T]`（`linear`）をインポートなし（または `import std.oneshot`）で使えます。

```shiki stage2
fn main() effects { Console } {
  let one = Oneshot(21).map(fn(x: Int) -> Int { x * 2 })
  println(one.take())

  let must = MustConsume("committed")
  println(must.take())
}
```
```text title="実行結果"
42
committed
```

- `Oneshot(v)` / `MustConsume(v)` で構築し、`.take()`（`.into_inner()` / `.value()` / パターン分解）で 1 回だけ消費します。`.map(f)` は純粋関数 `f: fn(T) -> U`（コピー可能な戻り値型 `U`）で中身を変換して新しいラッパへ引き継ぎます。
- 既存の線形代数名前空間 `Linear.*` との衝突を避けるため、`linear` 版の名称は `MustConsume[T]` です。詳しくは [ADR 0409](https://github.com/ks250206/shiki-lang/blob/main/specification/0409-affine-linear-newtype-and-oneshot.md) を参照してください。
