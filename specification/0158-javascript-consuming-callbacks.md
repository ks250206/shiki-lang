# ADR 0158 — JavaScript で `fold` と `Cell.update` の累積値をその場で更新する

採用。対象は `shiki build --target js` と `shiki run --target js` の生成コードとランタイム（`runtime.mjs`）。構文、型、標準ライブラリの API、診断、出力は変えない。[ADR 0113](0113-javascript-in-place-updates.md) の「所有している入れ物の上書き」を、`let mut` の局所変数から `fold` と `Cell.update` のコールバックへ広げる。[ADR 0148](0148-shared-mutable-cells.md) の見送った項目「JavaScript での `update` のその場の更新」を解消する。

```shiki
fn main() effects { Console, State } {
  let xs = (0..<100000).fold([], fn(acc: Array[Int], i: Int) { acc.push(i) })
  let log = Cell.new([])
  for i in 0..<100000 {
    log.update(fn(ys: Array[Int]) { ys.push(i) })
  }
  println(xs.len() + log.get().len())
}
```

## 背景

JavaScript のランタイムは、ADR 0113 の印（`Symbol("owned")`）を `let mut` の局所変数にしか付けない。`fold` のコールバックの引数や `Cell` の中身はいつも共有されているとみなされ、`acc.push(i)` のたびに配列全体を複製していた。上の `fold` は 2 万要素で 1.6 秒、10 万要素で 53 秒かかった（要素数の 2 乗）。インタープリター、ネイティブ、WASM は参照の数で一意かどうかを判断するので線形時間である（`fold` は累積値を移して渡し、`Cell.update` は中身を取り出して渡す）。

## 決定

### 消費するコールバック

次の条件をすべて満たすクロージャーのリテラルを、第 1 引数を「消費する」コールバックとする。

- 組み込みの `fold`（受け手の型が `Array`・`Iterator`・`Map`・`Set`）の第 2 引数、または `c.update(f)` の `f` として直接書かれている。変数に入れたクロージャーや名前付き関数は対象にしない。
- 本体での第 1 引数の使い方がすべて末尾の位置にある。末尾の位置とは、本体、ブロックの末尾の式、`if` の各分岐、`match` の各腕の本体をたどった先である。そこで許すのは、引数そのもの（`acc`）と、ADR 0113 の表にある更新（`acc.push(x)`、`acc.insert(i, x)`、`m.insert(k, v)`、`m.update(k, f)`、`m.upsert(k, v, f)`、`s.insert(x)`、`remove` など）で、更新の引数は第 1 引数を含まない。
- 条件、`match` の対象と条件節、ブロックの文、入れ子のクロージャーは第 1 引数に触れず、パターンや `let` で同じ名前を束縛しない。`defer` を含まない。

消費するコールバックは、末尾の更新を `ownedMethod` で行い、引数をそのまま返す位置では `share` を通さない。生成コードはこのクロージャーに `consuming(f)` で印を付ける。

### ランタイム

- `fold` は累積値をコールバックに渡し、戻り値を次の累積値にする（従来どおり）。印の付いた累積値は `fold` とコールバックのどちらか一方だけが持つので、2 回目以降の `push` はその場で行う。最初の値（呼び出し側が渡した値）は印がないので、最初の更新で 1 回だけ複製する。`fold` は結果を `share` してから返す。
- `Cell.update` は、コールバックが消費するときだけ中身を印付きのまま渡し、戻り値を印付きのまま格納する。箱がその値の唯一の持ち主になる。`get` と `replace` は値を `share` してから返すので、読み出した値が後の `update` で変わることはない。`set` と `Cell.new` は従来どおり `share` を通して格納する。

### 値の意味

どの値も、ほかの束縛から見える変化は起きない。

- 印は「この参照を持つのは 1 か所だけ」を表し、ADR 0113 と同じく、印の付いた入れ物は `let mut` の局所変数、`fold` の実行中の累積値、`Cell` の中身にしかない。これらから値が外に出る経路（`share` を通らない読み出し）は、消費するコールバックの末尾の位置と、ADR 0113 の問い合わせだけである。
- 消費するコールバックを呼ぶのは `fold` と `Cell.update` だけである（リテラルが直接の引数なので、ほかからは呼べない）。
- 累積値が逃げる場合（ほかの変数・構造体・箱への格納、捕捉、途中の `return`、2 回以上の使用）は条件を満たさないので、従来どおり複製する。

## 影響

`fold` で配列・`Map`・`Set` を育てる処理と、`Cell.update` で箱の中の入れ物を育てる処理が、JavaScript でも線形時間になる。20 万要素の `fold` と `push` は 0.3 秒ほど、`push` を条件で選ぶ `fold`・`Set` の `fold`・`Cell.update` の `push` を合わせて各 20 万回でも 0.5 秒ほどで終わる。出力は変わらない。

名前付き関数や変数に入れたクロージャーを渡す場合、`try_fold` など `fold` 以外の高階関数、累積値がタプルや構造体の場合は、従来どおり更新のたびに複製する。

## 試験

`tests/conformance/consuming-callbacks.shiki` で、呼び出し側が渡した最初の値、`let mut` の局所変数を最初の値にした場合、累積値をそのまま返す分岐、名前付き関数、2 回使う累積値、`Map`・`Set`・`match`、入れ子の配列、箱から読み出した値と別名の箱、10 万要素の `fold` と `Cell.update` を、インタープリター、ネイティブ、WASM（`backends.rs`）と JavaScript（`javascript.rs`）で照合する。`javascript.rs` の `consuming_callbacks_lower_to_in_place_updates` が生成コードを、`consuming_callbacks_grow_in_linear_time` が 20 万要素での時間を確かめる。
