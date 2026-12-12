---
title: Map・Set と for ループ
description: 色を数えるプログラムで辞書と集合の基本操作、範囲、繰り返しを学びます。
---

「赤、青、赤」という記録から、赤が何回出たか、何種類の色があるかを調べます。回数はキーに値を対応させる `Map` に、色の種類は重複を取り除く `Set` に記録します。

[Playground で色の集計を試す](../../playground/?example=collections)

## 色ごとの回数を数える

```shiki
fn main() effects { Console } {
  let mut counts: Map[String, Int] = Map.new()
  let mut colors: Set[String] = Set.new()
  for color in ["赤", "青", "赤"] {
    let n = match counts.get(color) {
      Some(value) => value,
      None => 0,
    }
    counts = counts.insert(color, n + 1)
    colors = colors.insert(color)
  }
  println(counts.get("赤"))
  println(colors.len())

  let mut total = 0
  for i in 1..<6 {
    total += i
  }
  println(total)
}
```

```text title="実行結果"
Some(2)
2
15
```

1. `Map.new()` と `Set.new()` で空の辞書と集合を作ります。空のままでは要素の型が分からないので、左辺に型を書いています。
2. `get` はキーがあれば `Some(値)`、なければ `None` を返します。初めて見る色は回数を0から数えます。
3. `insert` は更新した値を返します。`counts = counts.insert(...)` のように代入して次の周回で使います。集合に同じ色を何度追加しても、種類は増えません。
4. `1..<6` は1から5までの整数を順に生成します。合計は15です。

配列に `"緑"` と `"赤"` を1つずつ追加してみましょう。先頭の2行が `Some(3)` と `3` に変わります。

## 更新前の値を残す

```shiki
fn main() effects { Console } {
  let monday = Map.new().insert("本", 3)
  let tuesday = monday.insert("本", 5)
  println(monday.get("本"))
  println(tuesday.remove("本").get("本"))
  println(tuesday.contains_key("本"))
}
```

```text title="実行結果"
Some(3)
None
true
```

`tuesday.remove("本")` の結果だけが空の辞書です。`monday` と `tuesday` は変化しません。

| 操作 | `Map[K, V]` | `Set[T]` |
| --- | --- | --- |
| 追加・置換 | `insert(key, value)` | `insert(item)` |
| 削除 | `remove(key)` | `remove(item)` |
| 存在の検査 | `contains_key(key)` | `contains(item)` |
| 件数 | `len()` | `len()` |
| イテレータ | `keys()`、`values()`、`entries()` | `iter()` |

キーと集合の要素には [固定幅整数](../../guide/values/)（`Int` を含む）、`Bool`、`Char`、`String` が使えます。`Map` の値には配列や構造体も指定できます。

## 繰り返す範囲を選ぶ

`a..<b` は上端の `b` を含まず、`a..=b` は含みます。開始値が終了値より大きければどちらも空です。どちらの範囲も `Iterator[Int]` なので、必要な分だけ取り出せます。

```shiki
fn main() effects { Console } {
  println((1..<4).collect())
  println((1..=4).collect())
  for n in (1..=100).filter(fn(x: Int) { x % 2 == 0 }).take(2) {
    println(n)
  }
}
```

```text title="実行結果"
[1, 2, 3]
[1, 2, 3, 4]
2
4
```

`for` は開始時に走査対象を一度だけ評価します。配列・集合では要素を、辞書ではキーを取り出します。値だけ使う場合は `for v in counts.values()` と書きます。キーと値を同時に使う場合は `entries()` を呼びます。キーの昇順で組を受け取れます。

```shiki
fn main() effects { Console } {
  let counts: Map[String, Int] = Map.new()
  let totals = counts.insert("Na", 3).insert("Li", 1)
  for (name, n) in totals.entries() {
    println((name, n))
  }
}
```

```text title="実行結果"
(Li, 1)
(Na, 3)
```

ループ変数は本体の中だけで使えます。すべての要素に一致するパターンが必要です。`Option` の配列から `Some` だけを処理する場合は、ループ内で [match](../../guide/match/) を使います。
