---
title: 総称データ型とタプル
description: 型引数のある構造体と列挙型で観測値を表し、配列とタプルを組み合わせて処理します。
---

[Playground で観測値の例を開く](../../playground/?example=readings)

## 観測値を型ごとに扱う

`Reading[T]` の `T` は値の型です。ラベルは常に `String` です。`Sample[T]` の `Missing` を使えば、欠損と観測値のゼロを区別できます。

```shiki
struct Reading[T] { label: String, value: T }
enum Sample[T] { Valid(Reading[T]), Missing }

fn extract[T](s: Sample[T]) -> Option[T] {
  match s {
    Valid(r) => Some(r.value),
    Missing => None,
  }
}

fn main() effects { Console } {
  let a = Valid(Reading { label: "室温", value: 22.5 })
  let b: Sample[Int] = Missing
  println(extract(a))
  println(extract(b))
}
```

```text
Some(22.5)
None
```

構築時に型引数を推論します。`Missing` 単独では型が決まらないので `Sample[Int]` と書きます。総称型の操作は `extract` のような関数にまとめます。型引数のある型への `impl` は未対応です。

## 配列を組にする

タプルは 2 要素以上です。`pair.0` は先頭の値、`let (x, y) = pair` は分解です。`for` と `let` には全ての値で成功するパターンを使います。

```shiki
fn main() effects { Console } {
  let data = [30, 10].push(20)
  let pair: (String, Int) = ("点数", data.len())
  let (name, count) = pair
  println((name, count))
  for (i, (label, value)) in ["x", "y", "z"].zip(data).iter().enumerate() {
    if value < 20 { continue }
    println((i, label, value))
    if i == 2 { break }
  }
  println(data.sorted().slice(0, 2))
  println(data)
}
```

```text
(点数, 3)
(0, x, 30)
(2, z, 20)
Some([10, 20])
[30, 10, 20]
```

- `push` は末尾に追加した配列を返し、`sorted` は昇順の配列を返します。元の配列は変わりません。整列対象は `Int`、`F64`、`Bool`、`Char`、`String` です。
- `slice(start, end)` は終端を含みません。範囲外や逆順なら `None` です。
- `zip` は短い方の長さで止まります。`enumerate` は走査ごとに 0 から番号を付けます。
- `continue` は次の反復へ進み、`break` は最も内側のループを抜けます。`while` の `continue` でも不変条件と減少量が検査されます。

[実行例のソース](https://github.com/ks250206/shiki-lang/blob/main/examples/readings.shiki)
