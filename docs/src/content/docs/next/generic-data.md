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

構築時に型引数を推論します。`Missing` 単独では型が決まらないので `Sample[Int]` と書きます。同じ呼び出しを `extract[Int](Missing)` とも書けます。

## 総称型にメソッドを定義する

`impl[T] Reading[T]` の最初の `[T]` で、実装の中で使う型パラメータを宣言します。`Self` は型引数を含む `Reading[T]` です。例ではラベルを付け替えても、観測値は同じ型を保ちます。

```shiki
struct Reading[T] { label: String, value: T }
impl[T] Reading[T] {
  fn rename(self: Self, label: String) -> Self {
    Self { label: label, value: self.value }
  }
  fn read(self: Self) -> T { self.value }
}

fn main() effects { Console } {
  let a = Reading { label: "温度", value: 22.5 }
  let b = Reading { label: "状態", value: "正常" }
  println((a.rename("室温").read(), b.read()))
}
```

```text title="実行結果"
(22.5, 正常)
```

列挙型にも同じ形式で定義できます。型パラメータは受け手の宣言順にすべて並べます。具体的な型だけを対象にする特殊化や、メソッド固有の追加の型パラメータには対応していません。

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
