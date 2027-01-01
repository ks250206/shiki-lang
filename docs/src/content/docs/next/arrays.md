---
title: 配列とイテレータ
description: Array の値セマンティクス、配列全体の一括演算とステンシル、map、filter、take、fold の遅延評価、配列とイテレータの使い分け。
---

## 配列の作成と更新

`Array[T]` は同じ型の値を並べたものです。添字は0から始まります。空の配列は `let xs: Array[Int] = []` のように要素型を指定できます。

```shiki
fn main() effects { Console } {
  let mut xs = [10, 20, 30]
  let original = xs
  xs[1] += 2
  println(original)
  println(xs)
  println(xs.get(3))
}
```

```text title="実行結果"
[10, 20, 30]
[10, 22, 30]
None
```

`xs.len()` は要素数を返します。`xs[i]` の範囲外アクセスは実行時エラー `SHK-R007` になります。添字が有効か分からないときは `xs.get(i)` で `Option[T]` を受け取れます。

`xs[1] += 2` は `xs` だけを新しい値に置き換えます。代入の前に `original` が同じ配列を指していても、`original` は元の要素のままです。記憶域を複写するのは、ほかの値と共有しているときだけです。`--pipeline core` で実行する中間表現でも、要素の代入は「更新した配列を新しく定義する」論理的な操作として表します。範囲外の添字は代入する値を評価する前に、添字の位置で `SHK-R007` になります。共有の有無は実行時に確かめ、共有していれば複写します。代入の前に行う添字の確認は配列を読むだけなので、代入した後に古い値をどこからも使わず、別名やビューとも共有していなければ、`xs[i] = v` は記憶域をそのまま書き換えます。エラーの位置と文面は従来の評価器と一致します（[ADR 0268](https://github.com/ks250206/shiki-lang/blob/main/specification/0268-core-arrays-strings-and-views.md)）。

## 範囲で取り出す

`xs[1..<3]` は添字 1 から 3 の手前まで、`xs[0..=1]` は 0 から 1 までの要素を新しい配列として返します。文字列では `s[1..<3]` が Unicode スカラー値の位置で部分文字列を返します。範囲が値の外にあると、添字と同じく実行時エラー（`SHK-R003`）で止まります。外れる可能性があるときは `xs.slice(lo, hi)` と `s.substring(lo, hi)` で `Option` を受け取れます。`s.slice(lo, hi)` は `substring` と同じです。範囲の添字は配列と文字列だけに使えます。`Map` や自分で定義した型に `m[1..<3]` と書くと、その型に `slice` メソッドがあっても型エラー（`SHK-T001`）になるので、`x.slice(lo, hi)` を明示して呼びます。

```shiki
fn main() effects { Console } {
  let xs = [10, 20, 30, 40]
  println((xs[1..<3], xs[0..=1], xs[2..<2]))
  println(("こんにちは"[2..<5], xs.slice(3, 9)))
}
```

```text title="実行結果"
([20, 30], [10, 20], [])
("にちは", None)
```

先頭か末尾までの範囲では、片方の端を省けます。`xs[1..]` は `xs[1..<xs.len()]`、`xs[..<2]` は `xs[0..<2]`、`xs[..=2]` は `xs[0..=2]` と同じです。`xs` が関数の呼び出しなどの式でも、評価は一度だけです。

```text title="half-open.shiki"
fn main() effects { Console } {
  let xs = [10, 20, 30, 40]
  println((xs[1..], xs[..<2], xs[..=2]))
  println("こんにちは"[2..])
}
```

```text title="実行結果"
([20, 30, 40], [10, 20], [10, 20, 30])
にちは
```

上端を書くときは、含むかどうかを `..<` か `..=` で示します。`xs[1..3]` と、両端のない `xs[..]` は構文エラー（`SHK-P001`）です。`let r = 1..` のように添字の外で端を省くこともできません。詳しくは [ADR 0140](https://github.com/ks250206/shiki-lang/blob/main/specification/0140-positional-structs-slices-and-selective-imports.md) と [ADR 0359](https://github.com/ks250206/shiki-lang/blob/main/specification/0359-practical-syntax-and-stdlib-additions.md) にあります。

## 配列を展開してつなぐ

配列リテラルの中に `..xs` と書くと、その位置に `xs` の要素が並びます。

```text title="spread.shiki"
fn main() effects { Console } {
  let xs = [1, 2]
  println([0, ..xs, 3])
  println([..xs, ..xs[..<1], ..(5..<8).collect()])
}
```

```text title="実行結果"
[0, 1, 2, 3]
[1, 2, 1, 5, 6, 7]
```

要素は左から順に評価し、長さの合計が決まってから結果の配列を一度だけ作ります。展開できるのは `Array[T]` だけです。イテレータは `collect()` で配列にします。定数の初期化式には使えません（`SHK-C001`）。

## 値を同時に入れ替える

括弧の中に代入先を並べると、一時変数なしで値を入れ替えられます。

```text title="swap.shiki"
fn main() effects { Console } {
  let mut a = 0
  let mut b = 1
  let mut xs = [10, 20, 30]
  for _ in 0..<10 { (a, b) = (b, a + b) }
  (xs[0], xs[2]) = (xs[2], xs[0])
  println((a, b))
  println(xs)
}
```

```text title="実行結果"
(55, 89)
[30, 20, 10]
```

左辺の添字、右辺のすべての値、左から順の書き込み、という順で進みます。添字が範囲外なら `SHK-R007` で止まり、どの変数も変わりません。ほかから参照されていない配列は、入れ替えても複写しません。

代入先は `let mut` の変数と、そのフィールドか要素です。右辺は同じ個数のタプルで、個数か型が違えば `SHK-T001` です。同じ変数やフィールドを二度書くと `SHK-N002` になります。`(xs[i], xs[j])` の `i` と `j` が実行時に等しいときは、右側の値が残ります。`(a, b) += (1, 2)` のような複合代入と、組の入れ子は書けません。

## 位置を指定して更新する

配列は値なので、更新するメソッドは新しい配列を返します。`xs = xs.insert(i, x)` のように同じ変数へ代入し直すと、ほかから参照されていない配列はコピーせずにその場で更新されます（`push` と同じです）。

```shiki
fn main() effects { Console } {
  let mut xs = [10, 20, 30]
  xs = xs.insert(1, 15)
  xs = xs.remove_at(0)
  xs = xs.swap(0, 2)
  println(xs)
  match xs.pop() {
    Some((last, rest)) => println((last, rest)),
    None => println("empty"),
  }
  println(xs.split_at(1))
  println((xs.rotate_left(1), xs.rotate_right(1)))
  println((xs.fill(0), xs.is_sorted(), xs.sorted().is_sorted()))
  println([[1, 2], [], [3]].flatten())
  println(Array.filled(3, '-'))
  println(Array.from_fn(4, fn(i: Int) { i * i }))
}
```

```text title="実行結果"
[30, 20, 15]
(15, [30, 20])
([30], [20, 15])
([20, 15, 30], [15, 30, 20])
([0, 0, 0], false, true)
[1, 2, 3]
['-', '-', '-']
[0, 1, 4, 9]
```

- `insert(i, x)` は位置 `i` に `x` を入れます。`i` は 0 から長さまでです。`remove_at(i)` は位置 `i` の要素を除き、`swap(i, j)` は2つの要素を入れ替えます。添字が範囲外なら `xs[i]` と同じく `SHK-R007` です。`remove_at` という名前は、キーで削除する `Map.remove` と区別するためです。取り除いた値が必要なら先に `xs[i]` で読みます。
- `pop()` は末尾の要素と残りの配列を `Option[(T, Array[T])]` で返し、空なら `None` です。`Deque.pop_back` と同じ形です。
- `split_at(i)` は先頭の `i` 個と残りに分けます。`i` が長さを超えると `SHK-R007` です。`rotate_left(n)` と `rotate_right(n)` は要素を回転させます。回転数は長さで割った余りを使い、負の数は逆向きです。
- `fill(x)` は同じ長さですべてが `x` の配列を返します。`is_sorted()` は `sorted()` と同じ順序で昇順に並んでいるかを調べます。`flatten()` は `Array[Array[T]]` を1段つなげます。
- `Array.filled(n, x)` は `x` を `n` 個並べ、`Array.from_fn(n, f)` は `f(0)` から `f(n - 1)` までを並べます。`n` は 0 から 16,777,216 までで、範囲外は `SHK-R007` です（[ADR 0221](https://github.com/ks250206/shiki-lang/blob/main/specification/0221-larger-standard-library-limits.md)）。
- `Array.with_capacity(n)` は、これから `n` 個ほど `push` する空の配列を作ります。`n` の範囲は `Array.filled` と同じです。容量は速度のためのヒントで、長さは 0 のままです。ネイティブの実行ファイルは `n` 個分の領域を一度に確保します。`n` を超えて `push` してもかまいません。

## 探す、重複を取り除く、区切る

`contains` は値が含まれているかを調べます。`index_of` は最初の位置を `Some` で返し、見つからないと `None` を返します。`dedup` は連続した重複をまとめ、`unique` は離れて現れる重複も除いて最初の値を残します。

```shiki
fn main() effects { Console } {
  let xs = [3, 3, 1, 3, 2]
  println((xs.contains(1), xs.index_of(3), xs.index_of(9)))
  println((xs.dedup(), xs.unique()))
  println(xs.windows(2))
  println(xs.chunks(2))
  println(xs.reverse().concat([0]).extend([7, 8]))
}
```

```text title="実行結果"
(true, Some(0), None)
([3, 1, 3, 2], [3, 1, 2])
[[3, 3], [3, 1], [1, 3], [3, 2]]
[[3, 3], [1, 3], [2]]
[2, 3, 1, 3, 3, 0, 7, 8]
```

`windows(n)` は1要素ずつ開始位置をずらして長さ `n` の部分配列を作ります。要素が足りなければ結果は空です。出力の要素数は部分配列の長さの合計で 1,048,576 までです。`chunks(n)` は重ならないように区切り、末尾の短い部分も残します。どちらも `n` は1以上です。

`reverse` は逆順の配列を、`concat` と `extend` は後ろに別の配列を連結した配列を返します。元の値は変わりません。

```shiki
fn main() effects { Console } {
  let xs = [3, 8, 1, 9, 4, 8]
  println(xs.retain(fn(x: Int) { x > 3 }))
  println((xs.starts_with([3, 8]), xs.ends_with([8]), xs.last_index_of(8)))
  println(xs.chunks_exact(4))
  println((xs.dedup_by_key(fn(x: Int) { x % 2 }), xs.unique_by_key(fn(x: Int) { x % 3 })))
  println(xs.set(0, 0).join(", "))
}
```

```text title="実行結果"
[8, 9, 4, 8]
(true, true, Some(5))
[[3, 8, 1, 9]]
([3, 8, 1, 4], [3, 8, 1])
0, 8, 1, 9, 4, 8
```

- `retain(p)` は `p` が `true` を返す要素だけを残した配列を返します。`p` は呼び出しの中で使い終えるので、エフェクトを持つ関数も渡せます。
- `starts_with(ys)` と `ends_with(ys)` は先頭・末尾が `ys` と `==` で一致するかを調べます。空の配列はどの配列の先頭にも一致します。`last_index_of(x)` は最後に現れた位置です。
- `chunks_exact(n)` は `chunks(n)` と同じく区切りますが、長さが `n` に足りない末尾は捨てます。`n` は1以上です。
- `dedup_by_key(f)` は `f` の値が連続して等しい要素をまとめ、`unique_by_key(f)` は `f` の値が初めて現れた要素だけを残します。キーは `==` で比べます（`F64` の NaN はどれとも等しくありません）。
- `set(i, x)` は位置 `i` を `x` にした配列を返し、`xs[i] = x` と同じく範囲外は `SHK-R007` です。`xs = xs.set(i, x)` は他から参照されていなければその場で書き換えます。
- `join(sep)` は `Array[String]` のほか、`Char`、`Int`、`F64`、`Bool` の配列にも使えます。要素は `println` と同じ表記になります。

## 配列全体をまとめて計算する

`Array[F64]` の `add`、`sub`、`mul`、`div` は同じ位置の要素どうしを計算します。`scale(k)` は全要素に k を掛け、`add_scaled(k, b)` は `a[i] + k * b[i]` を計算します。`shift(k, fill)` は位置 i に `a[i + k]` を置き、範囲外を `fill` で埋めます。`Array[Bool]` の `select(a, b)` は、真の位置で a、偽の位置で b の要素を選びます。

```shiki
fn main() effects { Console } {
  let a = [1.0, 2.0, 3.0, 4.0]
  let b = [0.5, 0.5, 2.0, 2.0]
  println(a.add(b))
  println(a.mul(b).scale(10.0))
  println(a.add_scaled(-2.0, b))
  println(a.shift(1, 0.0))
  let big = a.iter().map(fn(x: F64) { x > 2.5 }).collect()
  println(big.select(a, b))
}
```

```text title="実行結果"
[1.5, 2.5, 5, 6]
[5, 10, 60, 80]
[0, 1, -1, 0]
[2, 3, 4, 0]
[0.5, 0.5, 3, 4]
```

2 次元の格子は、列数 `nx` を決めて行優先の配列で表します。`shift2d(nx, dx, dy, fill)` は列 `x + dx`、行 `y + dy` の値を置き、格子の外を `fill` で埋めます。`roll2d(nx, dx, dy)` は端を反対側につなげてずらします。`stencil2d(nx, weights, fill)` は 3 × 3 の重みを行優先（下の行から上の行）で受け取り、内部の点で近傍との積の和を計算します。外周の点は `fill` になります。

```shiki
fn main() effects { Console } {
  // 4 列 × 3 行の格子を行優先で並べる
  let u = [0.0, 0.0, 0.0, 0.0,
           0.0, 1.0, 2.0, 0.0,
           0.0, 0.0, 0.0, 0.0]
  println(u.shift2d(4, 1, 0, -1.0))
  println(u.roll2d(4, 0, 1))
  let five = [0.0, 1.0, 0.0, 1.0, -4.0, 1.0, 0.0, 1.0, 0.0]
  println(u.stencil2d(4, five, 0.0))
}
```

```text title="実行結果"
[0, 0, 0, -1, 1, 2, 0, -1, 0, 0, 0, -1]
[0, 1, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0]
[0, 0, 0, 0, 0, -2, -7, 0, 0, 0, 0, 0]
```

長さが違う配列どうしの演算や、要素数を割り切らない `nx` は実行時エラー `SHK-R007` です。どの演算も元の配列を変えず、同じ長さの新しい配列を返します。各要素は決まった順で計算するので、インタプリタ、ネイティブ、WebAssembly、JavaScript で同じビット列になります。

境界条件を関数にまとめて `let at = fn(i: Int, j: Int) { ... }` と書く方法も速く動きます。インタプリタは数値のループから呼ぶクロージャーを展開し、ネイティブコードも値を箱詰めしない経路（[ビルド](../../guide/build/)）に入ります。偏微分方程式の時間発展は [std.pde](../../guide/pde/) の関数も使えます。

## 要素ごとの演算子と Vector・Matrix

`+ - * /` と単項の `-` は配列の要素ごとに計算します。片方がスカラーなら、すべての要素に同じ値を使います。`< <= > >=` は `Bool` の配列を返します。`==` と `!=` は今までどおり配列全体を比べ、`Bool` を 1 つ返します。

`Vector[T, N]` は長さ `N` の配列、`Matrix[T, M, N]` は `M` 行 `N` 列の行列で、長さを型で検査します。行列積は `matmul`、行列とベクトルの積は `mul_vec` で書きます。単位付きの量の配列は、要素ごとに次元を組み合わせます。

```shiki
fn main() effects { Console } {
  let a = [1.0, 2.0, 3.0]
  let b = [0.5, 0.25, 4.0]
  println(a + b)
  println(2.0 * a - 1.0)
  println(a < b)
  println(a == [1.0, 2.0, 3.0])
  let mut acc = a
  acc *= 10.0
  println(acc)
  let v: Vector[F64, 3] = [1.0, 2.0, 2.0]
  println((v.dot(v), v.norm()))
  let m: Matrix[F64, 2, 3] = [[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]]
  println(m.mul_vec(v))
  println(m.matmul(m.transpose()))
  let d = [Quantity[F64, Meter](1.0), Quantity[F64, Meter](3.0)]
  let t = [Quantity[F64, Second](2.0), Quantity[F64, Second](4.0)]
  println(d / t)
}
```

```text title="実行結果"
[1.5, 2.25, 7]
[1, 3, 5]
[false, false, true]
true
[10, 20, 30]
(9, 3)
[11, 26]
[[14, 32], [32, 77]]
[0.5 MeterPerSecond, 0.75 MeterPerSecond]
```

`Vector` と `Matrix` の形状が合わない式は型エラー `SHK-T009` です。`Array` どうしの長さの違いは実行時エラー `SHK-R007` です。`Vector` と、リテラル以外の `Array` を混ぜるときは `to_array()` で変換します。演算子はクロージャーを使わずに一括で計算するので、上の一括演算のメソッドと同じくらい速く、全ターゲットで同じビット列になります（[ADR 0107](https://github.com/ks250206/shiki-lang/blob/main/specification/0107-elementwise-vectors-matrices.md)）。

## 遅延評価

`iter()` はその時点の配列を基にイテレータを作ります。`map` と `filter` は変換や絞り込みを登録し、`collect` や `fold` で必要な要素だけを順に処理します。

```shiki
fn main() effects { Console } {
  let xs = [1, 2, 3]
  let ys = xs.iter().map(fn(x: Int) { x * 2 }).collect()
  println(ys)
  let even = xs.iter().filter(fn(n: Int) { n % 2 == 0 })
  println(even.fold(0, fn(sum: Int, n: Int) { sum + n }))
}
```

```text title="実行結果"
[2, 4, 6]
2
```

| 操作 | 結果 |
| --- | --- |
| `map(f)` | `f` の戻り型を要素型とする新しいイテレータ |
| `filter(p)` | `p` が真を返す要素だけを残すイテレータ |
| `take(n)` | 先頭から最大 `n` 個。負の個数はエラー |
| `collect()` | 結果を格納した配列 |
| `fold(init, f)` | 初期値から順に `f(累積値, 要素)` を適用した結果 |

`fold` で配列・`Map`・`Set` を育てるときも、累積値はコピーせずにその場で更新されます。`(0..<n).fold([], fn(acc: Array[Int], i: Int) { acc.push(i) })` は要素数に比例する時間で終わります。JavaScript への出力では、`f` をクロージャーとして `fold` の引数に直接書き、累積値を本体の末尾（`if` や `match` の各分岐の末尾を含む）で 1 回だけ更新するか、そのまま返す場合に限ります。それ以外の書き方では、更新のたびに累積値をコピーします。

条件を満たす最初の値を探す場合や、エラーで処理を止めたい場合は [イテレータの検索と集約](../iterator-search/) に進んでください。

## 配列とイテレータの使い分け

`Array[T]` は長さが決まった有限の値です。操作はすぐに実行され、結果も新しい配列になるので、どこでメモリを確保するかがコードから読み取れます。`Iterator[T]` は処理の手順だけを持ち、要素は `collect`、`fold`、`for` などで必要になったときに1つずつ作られます。ジェネレータは終わらない列も表せるため、全要素を先に揃える必要がある並べ替えや長さ、添字はイテレータにはありません。`collect()` で明示的に配列へ変えてから使います。

```shiki
generator fn naturals() -> Iterator[Int] {
  let mut n = 0
  loop {
    yield n
    n = n + 1
  }
}

fn main() effects { Console } {
  let xs = [5, 3, 8, 1, 9]
  println((xs.take(2), xs.skip(3), xs.take(10)))
  println(xs.iter().enumerate().skip(3).collect())
  let digits = naturals().map(fn(n: Int) { (n * 7) % 10 }).take(5)
  println(digits.collect().sorted())
}
```

```text title="実行結果"
([5, 3], [1, 9], [5, 3, 8, 1, 9])
[(3, 1), (4, 9)]
[0, 1, 4, 7, 8]
```

配列の `take(n)` と `skip(n)` は先頭の `n` 個、または先頭の `n` 個を除いた残りを新しい配列で返します。`n` が長さより大きければ長さで止まるので、結果が元の配列より長くなることはありません。負の個数はイテレータと同じく実行時エラー `SHK-R007` です。無限のジェネレータには `take` で上限を付けてから `collect` します。

| やりたいこと | `Array[T]`（即時・長さあり） | `Iterator[T]`（遅延・先頭から順に） |
| --- | --- | --- |
| 要素数 | `len()`、`is_empty()` | `count()`（最後まで走査） |
| 位置で取り出す | `xs[i]`、`get(i)` | `nth(i)` |
| 先頭と末尾 | `first()`、`last()` | `first()`、`last()` |
| 末尾を取り除く | `pop()` で `Option[(T, Array[T])]` | ― |
| 位置を指定して更新する | `insert(i, x)`、`remove_at(i)`、`swap(i, j)`、`fill(x)` | ― |
| 先頭から `n` 個、`n` 個を飛ばす | `take(n)`、`skip(n)`（新しい配列） | `take(n)`、`skip(n)`（遅延） |
| 範囲を切り出す | `slice(a, b)`、`split_at(i)` | `skip(a).take(b - a)` |
| 条件で区切る | ― | `take_while(p)`、`skip_while(p)` |
| 変換と絞り込み | ― | `map`、`filter`、`filter_map`、`flat_map` |
| 入れ子をほどく | `flatten()` | `flatten()` |
| 途中経過を流す | ― | `scan(init, f)` |
| 繰り返す | `Array.filled(n, x)` | `cycle()`（`take` などで止める） |
| 番号を付ける | ― | `enumerate()` |
| 2つを組にする | `zip(ys)` で `Array[(T, U)]` | `zip(it)` で `Iterator[(T, U)]` |
| 組を2つに分ける | ― | `unzip()` で `(Array[T], Array[U])` |
| 逆順・回転 | `reverse()`、`rotate_left(n)`、`rotate_right(n)` | `rev()` |
| つなげる | `push(x)`、`concat(ys)`、`extend(ys)` | `chain(it)` |
| 間引く・区切る | ― | `step_by(n)`、`intersperse(sep)` |
| 並べ替え | `sorted()`、`sorted_desc()`、`sort_by(f)`、`sort_by_key(f)`、`is_sorted()` | ―（`collect()` してから） |
| 整列済みの配列を探す | `binary_search(x)`、`binary_search_by_key(k, f)` | ―（`collect()` して並べ替えてから） |
| 上位・下位 `k` 件 | `top_k(k)`、`bottom_k(k)`、`top_k_by_key(k, f)`、`bottom_k_by_key(k, f)` | 同じ名前（1回の走査で `k` 件だけ保持し、配列を返す） |
| 条件で2つに分ける | `partition(p)` | `partition(p)`（走査して配列の組を返す） |
| 全体を同じキーごとにまとめる | `group_by(f)` で `Map[K, Array[T]]` | `group_by(f)`（走査して `Map` を返す） |
| 連続する同じキーをまとめる | `group_by_key(f)` | `group_by_key(f)`（走査して配列を返す） |
| 重複を除く | `dedup()`、`unique()`、`dedup_by_key(f)`、`unique_by_key(f)` | ―（`collect()` してから） |
| 部分配列に区切る | `windows(n)`、`chunks(n)`、`chunks_exact(n)` | ―（`collect()` してから） |
| 条件で残す | `retain(p)` | `filter(p)`（遅延） |
| 探す | `contains(x)`、`index_of(x)`、`last_index_of(x)`、`starts_with(ys)`、`ends_with(ys)` | `any`、`all`、`find`、`position`、`rfind`、`rposition`、`find_map` |
| 集約する | ―（`iter()` してから） | `sum`、`product`、`min`、`max`、`min_by`、`max_by`、`min_by_key`、`max_by_key`、`fold`、`reduce`、`try_fold` |
| 要素ごとに処理する | `for x in xs` | `for_each(f)`、`try_for_each(f)`、`for x in it` |
| 相手の型へ変える | `iter()` | `collect()`、`try_collect()`、`to_sorted_set()`、`to_map()`、`to_sorted_map()`、`collect_string()` |

一方にしかないメソッドを呼ぶと、型検査が `SHK-T001` で `.iter()` や `.collect()`、または対応する既存のメソッドを提案します。

```text title="診断"
no method 'len' on Iterator[Int]; an Iterator has no stored length; use .count() to traverse it, or .collect() to materialize an Array
no method 'sort_by_key' on Iterator[Row]; sort_by_key needs every element at once; call .collect() first to materialize a finite Array explicitly
no method 'binary_search' on Iterator[Int]; binary_search needs random access to a sorted Array; call .collect() first, then sort it
no method 'map' on Array[Int]; map is a lazy Iterator method; call .iter() first, then .collect() for an Array
no method 'rev' on Array[Int]; use .reverse() for a reversed Array, or .iter().rev() to stay lazy
indexing is not defined for Iterator[Int]; use .nth(i), or .collect() to materialize an Array
```

変換を何段も重ねるときは `xs.iter()` から始めて最後に1回だけ `collect()` すると、途中の配列を作りません。結果を何度も使う、長さや添字が必要、並べ替える、といった場合は配列のまま扱います。

## 失敗をまとめて集める

`Result` や `Option` を返す変換の結果は、期待される型が `Result[Array[T], E]` や `Option[Array[T]]` のとき、`collect()` でまとめて受け取れます。反復子を先頭から順に進め、最初の `Err` や `None` で止まり、それがそのまま結果になります。それより後の要素は取り出さないので、`map` の関数も呼ばれず、`cycle()` のような終わらない反復子でも失敗した時点で終わります。期待される型は `let` の注釈や戻り値のほか、関数の引数、`if` や `match` の分岐からも決まり、`xs.iter().collect()?` は関数の戻り値の `Result` や `Option` に合わせて集めてから `?` を適用します。すべて成功すれば、中身を並べた配列を `Ok` や `Some` で包みます。

```shiki
fn parse_all(xs: Array[String]) -> Result[Array[Int], String] {
  xs.iter().map(fn(s) { s.parse[Int]().map_err(fn(e) { format("bad {}", s) }) }).collect()
}

fn main() effects { Console } {
  println((parse_all(["1", "2"]), parse_all(["3", "x"])))
  let halves: Option[Array[Int]] = [2, 4].iter().map(fn(x) { if x % 2 == 0 { Some(x / 2) } else { None } }).collect()
  println(halves)
}
```

```text title="実行結果"
(Ok([1, 2]), Err("bad x"))
Some([1, 2])
```

期待される型がない `collect()` は従来どおり `Array[Result[T, E]]` を返します。詳しくは [ADR 0141](https://github.com/ks250206/shiki-lang/blob/main/specification/0141-collect-into-result-and-compound-operator-traits.md) にあります。

## 並べ替えの補助

`std.order` の `Reverse` でキーを包むと、その部分だけ逆順に並びます。タプルのキーは左の要素から順に比べるので、`(p.team, order.Reverse(p.score))` はチーム名の昇順、同じチームの中では点数の降順です。キーが等しい要素は元の順序を保ちます。

```shiki
import std.order

struct Player { name: String, team: String, score: Int }

fn names(ps: Array[Player]) -> Array[String] {
  ps.iter().map(fn(p: Player) { p.name }).collect()
}

fn main() effects { Console } {
  let ps = [
    Player { name: "ana", team: "red", score: 7 },
    Player { name: "bo", team: "blue", score: 9 },
    Player { name: "cy", team: "red", score: 9 },
    Player { name: "di", team: "blue", score: 7 },
  ]
  let key = fn(p: Player) { (p.team, order.Reverse(p.score)) }
  let ranked = ps.sort_by_key(key)
  println(names(ranked))
  println(ranked.binary_search_by_key(("red", order.Reverse(7)), key))
  println(names(ps.top_k_by_key(2, fn(p: Player) { p.score })))
  let xs = [5, 1, 4, 1, 5, 9, 2, 6]
  println((xs.top_k(3), xs.bottom_k(3)))
  let sorted = xs.sorted()
  println((sorted.binary_search(5), sorted.binary_search(3)))
  println(xs.partition(fn(x: Int) { x % 2 == 0 }))
  println(sorted.group_by_key(fn(x: Int) { x / 4 }))
}
```

```text title="実行結果"
["bo", "di", "cy", "ana"]
Ok(3)
["bo", "cy"]
([9, 6, 5], [1, 1, 2])
(Ok(4), Err(3))
([4, 2, 6], [5, 1, 1, 5, 9])
[(0, [1, 1, 2]), (1, [4, 5, 5, 6]), (2, [9])]
```

- 順序を持つキーは数値、`Bool`、`Char`、`String`、それらのタプル・配列・`Option`、`order.Reverse` で包んだキーです。配列は先頭の要素から順に比べ、短い方が前、`None` は `Some` の前です。`sorted`、`is_sorted`、`sort_by_key`、`min_by_key`、`max_by_key` と下の補助はすべてこの順序を使います。浮動小数点数は `-0.0` が `0.0` の前、NaN がすべての数の後ろです。`<` などの比較演算子は数値・文字・文字列と、それらのタプル（左から順に比較）、同じ単位の物理量に使えます。配列どうしの `<` は要素ごとの比較で、`Array[Bool]` を返します。
- `binary_search(x)` は昇順に並んだ配列から `x` を探し、見つかれば `Ok(添字)`、なければ挿入すれば順序が保たれる位置を `Err(添字)` で返します。同じ値が複数あるときは最も左の添字です。`binary_search_by_key(k, f)` は `f` で取り出したキーで探し、`f` は調べる位置でだけ（最大で約 log2(長さ) 回）呼ばれます。配列が同じ順序で並んでいないときの結果は意味を持ちませんが、どの実行先でも同じ値になります。
- `top_k(k)` は大きい順、`bottom_k(k)` は小さい順に最大 `k` 件を返します。等しい要素は元の順序を保つので、`xs.bottom_k(k) == xs.sorted().take(k)` です。全体を並べ替えず、`k` 件の二分ヒープで O(n log k) 時間、O(k) の記憶域で処理します。`k` が長さ以上なら全件、`k = 0` なら入力もキー関数も使わずに空の配列、負の `k` は `take` と同じく `SHK-R007` です。`_by_key` 版はキー関数を各要素に1回ずつ呼びます。
- `partition(p)` は `p` が真になる要素と偽になる要素を、それぞれ元の順序のまま `(配列, 配列)` で返します。`group_by_key(f)` は隣り合う要素のうちキーが `==` で等しいものを `(キー, 配列)` にまとめます。離れた位置にある同じキーは別の組になります。全体でまとめるときは次の `group_by(f)` を使います。NaN のキーは自分自身とも等しくないため、それぞれ別の組になります。
- `group_by(f)` は離れた位置にある要素も含めて、キーごとの配列を `Map[K, Array[T]]` で返します。組の中は元の順序のままです。キーには `Map` のキーにできる型を使います。`group_by_key(f)` の結果をそのまま `Map` にすると同じキーの前の組が失われるので、`shiki lint` は `SHK-W010` で警告します。
- `sorted_desc()` は `sorted()` の逆の順序で並べます。等しい要素は元の順序を保ちます。複数のキーで並べるときは `sort_by` の比較関数で `then` を使います。`a.cmp(b)` が 0 のときだけ次の比較の結果になります。

```shiki
struct Row { name: String, team: String, score: Int }

fn main() effects { Console } {
  let words = ["a", "bb", "c"]
  println(words.group_by(fn(s) { s.len() }))
  println(words.group_by_key(fn(s) { s.len() }))
  println([3, 1, 2].sorted_desc())
  let rows = [
    Row { name: "ana", team: "red", score: 7 },
    Row { name: "bo", team: "blue", score: 5 },
    Row { name: "cy", team: "red", score: 9 },
  ]
  let ranked = rows.sort_by(fn(a, b) { a.team.cmp(b.team).then(b.score.cmp(a.score)) })
  println(ranked.iter().map(fn(r) { r.name }).collect())
}
```

```text title="実行結果"
Map{1: ["a", "c"], 2: ["bb"]}
[(1, ["a"]), (2, ["bb"]), (1, ["c"])]
[3, 2, 1]
["bo", "cy", "ana"]
```

イテレータの `top_k`、`bottom_k`、`partition`、`group_by_key` は1回だけ走査して配列を返します。`group_by` も1回の走査で `Map` を返します。上位 `k` 件の場合は保持するのが `k` 件だけなので、長い列から少数を選ぶときは `collect()` せずにイテレータのまま呼び出します。`binary_search` は添字で要素を読むので配列だけにあります。

## 要素型を変換する

型パラメータを2つ使うと、入力と出力で異なる型を扱えます。

```shiki
fn map[T, U](xs: Array[T], f: fn(T) -> U) -> Array[U] {
  xs.iter().map(f).collect()
}

fn main() effects { Console } {
  println(map([1, 2, 3], fn(x: Int) { x > 1 }))
}
```

```text title="実行結果"
[false, true, true]
```

## 循環する参照をたどる

`values.reachable(links, roots)` は、始点から矢印をたどって到達できる値だけを元の配列順に返します。`links[i]` は `i` 番目の値から直接進める先の添字です。A と B、C と D がそれぞれ互いを参照する例を試しましょう。

```shiki
fn main() effects { Console } {
  let labels = ["A", "B", "C", "D"]
  let links = [[1], [0], [3], [2]]
  println(labels.reachable(links, [1]))
  println(labels.reachable(links, [3, 0, 0]))
  println(labels.reachable(links, []))
  println(labels.reachable(links, [4]))
}
```

```text title="実行結果"
Ok(["A", "B"])
Ok(["A", "B", "C", "D"])
Ok([])
Err("graph index out of range")
```

[Playground で試す](../../playground/?example=cycles)。同じ要素へ何度到達しても、結果には一度だけ現れます。実行時に一時的なグラフを作り、到達できない循環を回収します。元の値は変わりません。要素と始点はそれぞれ最大 65,536 個、矢印は合計 262,144 本までです。個数の不一致、上限超過、範囲外の添字は `Err` になります。`reachable` はインタープリター・Wasm・ネイティブ・JavaScript のどれでも同じ結果になります。

## 純粋関数による並列処理

`par_map` は入力順に結果を返し、`par_filter` は条件を満たす要素の順序を保ちます。
次の関数に `[1, 2, 3, 4]` を渡すと、偶数の二乗の和 `20` が得られます。

```shiki
fn even_squares(xs: Array[Int]) -> Int {
  let evens = xs.par_filter(fn(x) { x % 2 == 0 })
  evens.par_map(fn(x) { x * x }).par_reduce(0, fn(a, b) { a + b })
}
```

コールバックには純粋な関数かインラインクロージャを渡します。
要素・結果・取り込む値はすべて再利用可能で、`Send` を満たす必要があります。`await` は不要です。
`Parallel.map(xs, f)`、`Parallel.filter(xs, p)`、`Parallel.reduce(xs, init, op)` も使えます。

画像の行のように連続した範囲ごとに計算するときは、`std.collections` の `collections.par_flat_map_chunks(count, size, f)` を使います。
0 以上 `count` 未満の添字を `size` 個ずつに区切り、`f(start, end)` が返す配列を `start` の小さい順に連結します。スレッドの数や終わる順序で結果は変わりません。
`start` と `end` は元の配列での位置で、`end` は範囲に含まれません。最後の範囲は `size` より短いことがあり、`f` が返す配列の長さは範囲ごとに違っても、空でもかまいません。
`count` か `size` が 0 以下なら、エラーにはならず、`f` を呼ばずに空配列を返します。`size` を計算で求める場合は先に確かめてください。
`f` の条件は `par_map` と同じです。純粋な関数の名前かインラインクロージャを直接渡し、結果の要素と取り込む値は再利用可能で `Send` を満たす必要があります。取り込む値は複製されるので、`Sync` は要りません。`Cell` を取り込むと `SHK-T007` になります。
[画像を行ごとに二値化する例](../../reference/std/collections/)があります。

`par_reduce` は先頭から256要素ずつ左畳み込みし、隣り合う部分結果を左から対にして結合します。
余った末尾は次の段に引き継ぎ、最後に一度だけ `op(init, root)` を計算します。
空配列では `init` を返します。減算などでは逐次の左畳み込みと結果が異なることがあります。

ネイティブ実行ファイルでは、512要素以上の入力を複数のワーカースレッドで分担します。
`Int`・`Bool`・`F64`・`F32`・`Complex` とその他の要素型の配列では、各ワーカーは自分の範囲を元の配列から直接読み、コピーしません。
コールバック内で取り込んだ入力を更新すると、その時点で配列がコピーされるため、呼び出し側の配列は変わりません。
データフレーム操作から得た欠損値を含む列とテキスト列は、従来どおり範囲ごとにコピーします。
`SHIKI_NATIVE_COUNTS=1` を指定すると、分割した呼び出しごとに `parallel_workers=N` と `parallel_input=window input_allocs=0 input_bytes=0`（コピー時は `copy` と確保数・バイト数）を標準エラーに出力します（[ADR 0327](https://github.com/ks250206/shiki-lang/blob/main/specification/0327-deterministic-data-parallel-array-operations.md)）。
