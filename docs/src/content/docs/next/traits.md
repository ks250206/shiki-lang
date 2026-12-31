---
title: トレイトとメソッド
description: trait と impl でメソッドの仕様と実装を定義し、型パラメータに制約を付け、dyn で異なる型の値をまとめます。
---

長方形や正方形のように、計算方法が異なる図形を同じ関数で扱うには、必要な操作を `trait` で宣言します。

[Playground で面積の例を実行する](../../playground/?example=traits)

## 面積を求める

<!-- shiki-guide traits: 型に必要なメソッドを定義する -->

`Area` は、引数として自分自身を受け取って `Int` を返す `area` メソッドを要求します。`Self` は実装する型、`self` はメソッドを呼び出した値です。

```shiki
trait Area {
  fn area(self: Self) -> Int
}

struct Rect { width: Int, height: Int }

impl Area for Rect {
  fn area(self: Self) -> Int { self.width * self.height }
}

impl Rect {
  fn wider(self: Self, n: Int) -> Self {
    Rect { width: self.width + n, height: self.height }
  }
}

fn measure[T: Area](shape: T) -> Int { shape.area() }

fn main() effects { Console } {
  let r = Rect { width: 5, height: 7 }
  println(measure(r.wider(1)))
}
```

```text title="実行結果"
42
```

1. `impl Area for Rect` が長方形の面積を定義します。`self.width` と `self.height` は呼び出した長方形の幅と高さです。
2. `impl Rect` では長方形に固有のメソッドを定義します。`r.wider(1)` は幅を1増やした新しい長方形を返し、元の `r` はそのまま残ります。
3. `measure[T: Area]` の `T` には `Area` を実装した型を渡せます。ここでは幅6、高さ7の長方形なので、結果は `42` です。

## 別の型を追加する

次の例から `struct Square` と `impl Area for Square` だけを元のファイルに追加し、`main` の中で `println(measure(Square { side: 5 }))` を呼ぶと、`25` も表示されます。

```shiki
trait Area { fn area(self: Self) -> Int }

struct Square { side: Int }
impl Area for Square {
  fn area(self: Self) -> Int { self.side * self.side }
}
```

## 実装の検査

`impl Area for Rect` を `impl Rect` に変更すると、`r.area()` は呼び出せても `measure(r)` は `SHK-T007` になります。制約を満たすには `Area` を実装すると明示します。

- メソッド名、引数と戻り値の型を宣言に合わせます。`effects` は宣言にあるものだけを使えます。`Console` を宣言したメソッドを、何も出力しない実装で `effects` なしに書くこともできます。実装の不足や重複、同じ型のフィールドとメソッドの名前の重複はエラーです。同じ名前のメソッドを宣言する 2 つのトレイトを 1 つの型に実装することもでき、`A.name(x)` のようにトレイトを指定して呼び分けます（[同名のメソッド](#同名のメソッド)）。
- `impl` を書けるのは、トレイトか型のどちらかを宣言したモジュールです（孤児規則）。`Box[Local]` のような受け手では、型引数にある型の宣言も数えます。自分のモジュールのトレイトは、組み込みの型や他のモジュールの型にも実装できます（[組み込みの型に実装する](#組み込みの型に実装する)）。固有の `impl` は型を宣言したモジュールにだけ書けます。固有メソッドの公開には `pub fn` を使います。トレイトのメソッドは `trait` の公開範囲に従います。
- [関連型](../../guide/type-system/)で実装ごとに戻り値の型を指定できます。トレイトのメソッドに本体を書くと既定の実装になります（[既定の実装](#既定の実装)）。トレイトのメソッドは固有の型パラメータ（`fn fold[A](...)`）を持てます（[メソッドに型引数を付ける](#メソッドに型引数を付ける)）。型パラメータを持つトレイト（`trait Conv[T]`）も宣言できます（[型引数を持つトレイト](#型引数を持つトレイト)）。

## 複数の制約を使う

`+` でつないだトレイトは、すべて実装する必要があります。ここでは要素の型にかかわらず、同じ方法で測定名と件数を取得します。

```shiki
trait Named { fn name(self: Self) -> String }
trait Counted { fn count(self: Self) -> Int }
struct Series[T] { label: String, values: Array[T] }

impl[T] Named for Series[T] {
  fn name(self: Self) -> String { self.label }
}
impl[T] Counted for Series[T] {
  fn count(self: Self) -> Int { self.values.len() }
}

fn summary[S: Named + Counted](s: S) -> (String, Int) {
  (s.name(), s.count())
}

fn main() effects { Console } {
  let data = Series { label: "室温", values: [22.5, 23.0] }
  println(summary[Series[F64]](data))
}
```

```text title="実行結果"
("室温", 2)
```

`Counted` を実装しない型を渡すと `SHK-T007` になります。制約の重複もエラーです。複数の制約が同名のメソッドを提供する場合は、`Counted.count(x)` のようにトレイトを指定して呼びます（「[同名のメソッド](#同名のメソッド)」）。

## 受け手の型引数に制約を付ける

`impl[T: Counted] Counted for Group[T]` は、中身の `T` が `Counted` を実装するときだけ、外側の `Group[T]` も件数を返せるという宣言です。グループを重ねたときも、一番内側まで制約を検査します。

```shiki
trait Counted { fn count(self: Self) -> Int }
struct Samples { xs: Array[Int] }
struct Group[T] { item: T }

impl Counted for Samples {
  fn count(self: Self) -> Int { self.xs.len() }
}
impl[T: Counted] Counted for Group[T] {
  fn count(self: Self) -> Int { self.item.count() }
}
fn count[T: Counted](x: T) -> Int { x.count() }

fn main() effects { Console } {
  let data = Samples { xs: [3, 5, 7] }
  println(count(Group { item: Group { item: data } }))
}
```

```text title="実行結果"
3
```

## 既定の実装

トレイトのメソッドに本体を書くと、実装がそのメソッドを書かなかったときに使われます。本体からは同じトレイトのほかのメソッドを呼べます。

```shiki
trait Describe {
  fn name(self: Self) -> String
  fn describe(self: Self) -> String { "<" + self.name() + ">" }
}

struct Cat {}
struct Dog {}

impl Describe for Cat {
  fn name(self: Self) -> String { "cat" }
}

impl Describe for Dog {
  fn name(self: Self) -> String { "dog" }
  fn describe(self: Self) -> String { "a loyal dog" }
}

fn main() effects { Console } {
  println(Cat {}.describe())
  println(Dog {}.describe())
}
```

```text title="実行結果"
<cat>
a loyal dog
```

## 標準トレイトと `@derive`

比較、`Map` のキー、表示、既定値のような操作は標準トレイトで利用者の型に開かれています。構造体・列挙型・`newtype` の宣言の前に `@derive(...)` を書くと、フィールドから実装を生成します。`newtype` では包んだ基底型の実装をそのまま使います。

```shiki
@derive(Eq, Hash, Ord, Default, Display)
struct Version { major: Int, minor: Int }

fn main() effects { Console } {
  let a = Version { major: 1, minor: 10 }
  let b = Version { major: 1, minor: 2 }
  println(a < b)
  println([a, b].sorted())
  let notes = Map.new().insert(a, "latest")
  println(notes.get(a))
  println(Version.default())
}
```

```text title="実行結果"
false
[Version { major: 1, minor: 2 }, Version { major: 1, minor: 10 }]
Some("latest")
Version { major: 0, minor: 0 }
```

| トレイト | できること |
| --- | --- |
| `Eq` | `==` と `!=`。`@derive` でだけ実装します |
| `Hash` | `Map` のキーと `Set` の要素。`@derive(Eq, Hash)` で実装します |
| `Ord` | `<` などの比較、`sorted`、`min`／`max`、`top_k`、`BinaryHeap`。`cmp` は負・0・正の `Int` を返します |
| `Display` | `println`、`format`、`to_string` での表示。実装しない型は従来どおり構造のまま表示します |
| `Default` | `T.default()`。`[T: Default]` の制約で総称関数から使えます |
| `Parse` | `text.parse[T]()` と `T.parse(text)` |
| `From[T]`／`TryFrom[T]` | `U.from(x)` と `x.into()`、`U.try_from(x)` と `x.try_into()` |
| `Codec` | `[T: Codec]` の制約で、総称関数から `Json`・`Toml`・`Yaml` の変換を使う。変換できる型はすべて実装済みで、`@derive` も `impl` も要りません（[データ交換](../../guide/data-exchange/#型引数のまま変換する)） |
| `Iterator`／`IntoIterator` | `for x in value` と `map`・`filter` などのメソッド |
| `Add`・`Sub`・`Mul`・`Div`・`Rem`・`Neg`・`Index` | `+ - * / %`、単項 `-`、`v[i]` |
| `Error` | エラーの説明 `message` と、既定で `None` を返す `source` |

`F64` には NaN があるので、`F64` のフィールドを持つ型に `Ord` や `Hash` を導出すると `SHK-T007` になります。順序が必要なら `F64.total_cmp` を使って `Ord` を手で実装します。`Ord` を手で実装するときも `@derive(Eq)` が必要です。

```shiki
@derive(Eq)
struct Job { cost: Int, name: String }

impl Ord for Job {
  fn cmp(self: Self, other: Self) -> Int { other.cost.cmp(self.cost) }
}

fn main() effects { Console } {
  let heap = BinaryHeap.max().push(Job { cost: 5, name: "a" }).push(Job { cost: 1, name: "b" })
  println(heap.peek())
}
```

```text title="実行結果"
Some(Job { cost: 1, name: "b" })
```

`a.total_cmp(b)` は `F64`・`F32`・`F16`・`BF16` の値を IEEE 754 の全順序で比べ、負・0・正の `Int` を返します。`-0.0` は `0.0` より前、NaN は符号に応じて両端に並びます。`a.cmp(b)` は `sorted()` と同じ順序で、`-0.0` は `0.0` より前、NaN は符号によらず互いに等しく最後です。`F64` は `cmp` を持ちますが、`Ord` は実装しません。

```shiki
@derive(Eq)
struct Reading { value: F64 }

impl Ord for Reading {
  fn cmp(self: Self, other: Self) -> Int { self.value.total_cmp(other.value) }
}

fn main() effects { Console } {
  let readings = [Reading { value: 2.5 }, Reading { value: -0.0 }, Reading { value: -1.0 }]
  println(readings.sorted())
  println((-0.0).total_cmp(0.0))
}
```

```text title="実行結果"
[Reading { value: -1 }, Reading { value: -0 }, Reading { value: 2.5 }]
-1
```

同じ名前のトレイト（`Display` など）を自分で宣言したプログラムでは、その宣言が優先します。

## 宣言からトレイトの実装を作る

Stage 2 の CLI では、トレイトと同じモジュールに導出用のテンプレートを書けます。次の例では 2 回とも `Pair/left=A/right=Int` と表示します。`Pair[A]` の宣言に対して 1 回だけ展開するため、フィールドの型名には宣言に書いた `A` が残ります。

```text title="labels.shiki"
pub trait Label { fn label(self: Self) -> String }

pub derive Label for T {
  fn label(self: T) -> String {
    let mut result = T.name
    comptime for f in T.fields {
      result += "/" + f.name + "=" + f.type
    }
    result
  }
}

@derive(Label)
struct Pair[A] { left: A, right: Int }

fn main() effects { Console } {
  println(Pair { left: "abc", right: 1 }.label())
  println(Pair { left: 42, right: 2 }.label())
}
```

公開した 2 つの宣言を `labels` モジュールに移すと、別のモジュールで `import labels.{Label}` と書いてトレイトとテンプレートを一緒に使えます。利用する型の後にテンプレートを定義しても構いません。ヘルパー関数はテンプレートの定義元で、受け手の型、フィールドの型、既定値は導出先で解決します。

同名のトレイトは `import labels as l` と `@derive(l.Label)` で区別できます。ヘルパー呼び出しは引数をすべて位置順に指定します。名前付き引数と既定引数の省略は使えません。不変条件を持つ構造体や `where` 付きの newtype を作るには `try_from` を使います。

- `T.name` は型名です。`comptime for f in T.fields` は構造体のフィールドを宣言順にたどります。`f.name`、`f.type`、`f.attributes` は文字列です。`f.get(self)` でフィールドの値を元の型のまま取り出せます。
- `f.has_default` は既定値の宣言があるかを返します。`f.default` は宣言した式を使い、省略時にはフィールドの型の `Default` を使います。通常の `if` は両方の分岐が型検査を受けます。
- `comptime for v in T.variants` は列挙型の各バリアントをたどります。`v.name`、`v.attributes`、入れ子の反復用の `v.fields` が使えます。該当しない一覧は空です。
- `derive Label for T: Display + Eq` と書くと導出先の各型パラメータに両方の制約が付きます。生成したメソッドは元のトレイトの宣言に従います。

生成できるのはこの実装の純粋なメソッドだけです。バイトオフセット、`T.size`、`T.align` の参照、ホスト入出力、インポートや大域宣言の生成、別の導出の要求はできません。展開時の診断は `@derive` の引数とテンプレート本体を示します。Stage 0 だけの CLI では `SHK-B002` になります。

### コーデックで使う型付きリフレクション

| テンプレートの式 | 意味 |
| --- | --- |
| `f.Type` | `read[f.Type](input)?` のように型の位置でフィールドの宣言型を使います。小文字の `f.type` はソース表記の文字列です。 |
| `f.attr.rename`、`v.attr.rename` | `attributes(...)` で宣言したフィールドまたはバリアントの属性値です。省略時は宣言した既定のリテラルを使います。 |
| `by_shape(record, enumeration)` | 構造体用と列挙型用の式から該当する一方だけを展開します。テンプレートのスコープに同名の関数やローカル変数があればそちらを優先します。 |
| `match_variants(self, comptime for v in T.variants { ... })` | 対象を一度評価し、バリアントごとに `match` の分岐を作ります。 |
| `f.value` | 一致した分岐の `v.fields` の反復内で、束縛したペイロードの値を読みます。 |
| `construct(comptime for f in v.fields { ... })` | 選択したバリアントを構築します。単位バリアントは値を必要とせず、位置引数と名前付き引数は宣言順に処理します。 |

属性の指定、タグの選択、エラー伝播は[外部パッケージで双方向コーデックを作る](../../guide/data/#外部パッケージで双方向コーデックを作る)を参照してください。

## 演算子を定義する

演算子のトレイトは、右辺の型を型引数で、結果の型を `type Output` で指定します。`impl Mul[Vec2] for F64` のように、組み込みの型を左辺にした実装も書けます。

```shiki
@derive(Eq, Display)
struct Vec2 { x: F64, y: F64 }

impl Add for Vec2 {
  type Output = Vec2
  fn add(self: Self, other: Vec2) -> Vec2 { Vec2 { x: self.x + other.x, y: self.y + other.y } }
}

impl Mul[Vec2] for F64 {
  type Output = Vec2
  fn mul(self: Self, v: Vec2) -> Vec2 { Vec2 { x: self * v.x, y: self * v.y } }
}

fn twice[T: Add](x: T) -> T.Output { x + x }

fn main() effects { Console } {
  let v = Vec2 { x: 1.0, y: 2.5 }
  println(v + v)
  println(2.0 * v)
  println(twice(v))
  println(twice(21))
}
```

```text title="実行結果"
Vec2 { x: 2, y: 5 }
Vec2 { x: 2, y: 5 }
Vec2 { x: 2, y: 5 }
42
```

演算子のトレイトを実装した型の変数やフィールドには、`v += w` や `b.pos *= 2` のような複合代入も使えます。`v = v + w` と同じ意味です。配列の要素（`vs[i] += w`）は `vs[i] = vs[i] + w` と書きます（[ADR 0141](https://github.com/ks250206/shiki-lang/blob/main/specification/0141-collect-into-result-and-compound-operator-traits.md)）。

制約 `T: Add` だけでは `x + y` の型は `T.Output` で、`T` とは限りません。`T: Add[T, Output = T]`（右辺の型を省いて `T: Add[Output = T]` とも書けます）のように結果の型を制約に書くと、総称関数の中でも `acc += x` で足し合わせられます。呼び出し側の型の `Output` が違うと `SHK-T007` です。

```shiki
fn total[T: Add[T, Output = T]](xs: Array[T], start: T) -> T {
  let mut acc = start
  for x in xs {
    acc += x
  }
  acc
}

fn dot[T: Add[Output = T] + Mul[Output = T]](a: Array[T], b: Array[T], zero: T) -> T {
  let mut acc = zero
  for i in 0..<a.len() {
    acc += a[i] * b[i]
  }
  acc
}

fn main() effects { Console } {
  println((total([1, 2, 3], 0), total(["b", "c"], "a"), dot([1.5, 2.0], [2.0, 4.0], 0.0)))
}
```

```text title="実行結果"
(6, "abc", 11)
```

等式は関連型を持つ利用者のトレイトにも書けます（`S: Source[Item = Int]`）。書けるのは関数の制約だけで、右辺の型は制約する型パラメータ自身に限ります。`U8` などの幅を指定した整数も演算子のトレイトを満たし、`total([200u8, 50u8], 5u8)` は `255` になります。総称関数の中の `+` は総称関数の外と同じく、幅を超えると `SHK-R001` で止まります。呼び出し側が型の情報を渡すので、`async fn` の制約や `impl` の制約では幅を指定した整数を使えません（[ADR 0163](https://github.com/ks250206/shiki-lang/blob/main/specification/0163-fixed-width-integers-in-operator-bounds.md)）。

新しい演算子や優先順位は追加できません。`?` は関数のエラー型への `From` の実装があればエラーを変換します（[エラー型を `From` で変換する](../../guide/errors/#エラー型を-from-で変換する)）。実装がない場合は `.map_err(fn(e: String) { AppError.from(e) })?` のように明示します。

## 変換、解析、反復

```shiki
struct Meters { value: Int }

impl From[Int] for Meters {
  fn from(value: Int) -> Meters { Meters { value: value } }
}

@derive(Eq, Display)
struct Rgb { r: Int, g: Int, b: Int }

impl Parse for Rgb {
  type Error = String
  fn parse(text: String) -> Result[Rgb, String] {
    let parts = text.split(",")
    if parts.len() != 3 {
      return Err("expected r,g,b")
    }
    Ok(Rgb { r: parts[0].parse[Int]()?, g: parts[1].parse[Int]()?, b: parts[2].parse[Int]()? })
  }
}

struct Countdown { n: Int }

impl Iterator for Countdown {
  type Item = Int
  fn next(self: Self) -> Option[(Int, Countdown)] {
    if self.n == 0 { None } else { Some((self.n, Countdown { n: self.n - 1 })) }
  }
}

fn main() effects { Console } {
  let m: Meters = 5.into()
  println(m.value)
  println("255,128,0".parse[Rgb]())
  println("42".parse[Int]())
  println(U8.try_from(300))
  let c = Countdown { n: 3 }
  for x in c { print(x) }
  println("")
  println(Countdown { n: 4 }.map(fn(x: Int) { x * 10 }).collect())
}
```

```text title="実行結果"
5
Ok(Rgb { b: 0, g: 128, r: 255 })
Ok(42)
Err("300 is out of range for U8")
321
[40, 30, 20, 10]
```

値が変わらない数値の拡大は組み込みの `From` です。`U16.from(u8)`、`I32.from(u16)`、`Int.from(u32)`、`I128.from(n)` のように固定幅の整数をより広い型へ、`F64.from(f32)`・`F32.from(f16)` のように浮動小数点数をより精度の高い型へ変換でき、失敗しません。負の値がありうる変換（`U64.from(i32)`）や桁が落ちる変換（`Int.from(u64)`、`F64.from(n)`）は `try_from` を使います。`to_int()` は従来どおり `Option[Int]` を返します（[ADR 0206](https://github.com/ks250206/shiki-lang/blob/main/specification/0206-lossless-widening-and-quantity-no-alloc.md)）。

`Iterator` の `next` は値と次の状態の組を返します。値は変更できないので、状態の更新を戻り値で表します。`Into` は `From` を実装すると使えるので、`Into` を直接実装することはできません。詳しい規則は [ADR 0104](https://github.com/ks250206/shiki-lang/blob/main/specification/0104-standard-traits-and-derive.md) を参照してください。

## 構造体フィールドの既定値と `Opts { .. }`

構造体のフィールド宣言に純粋な既定値式を書けます。構築時に末尾へ `..` を置くと、省略したフィールドが宣言済みの既定値で補われます。すべてのフィールドに既定値を持つ構造体は、明示的な `impl Default` や `@derive(Default)` を書かなくても自動で `Default` を実装します。

```shiki
struct Opts {
  pub tol: F64 = 1e-8,
  pub max_iter: Int = 100,
  pub verbose: Bool = false,
}

fn make_default[T: Default]() -> T { T.default() }

fn main() effects { Console } {
  let a = Opts { tol: 1e-6, .. }
  let b = Opts { .. }
  let c: Opts = make_default()
  println((a.tol, a.max_iter, b == c))
}
```

```text title="実行結果"
(0.000001, 100, true)
```

既定値を持たないフィールドを `..` で省略するとコンパイルエラーになり、`invariant` を持つ構造体では既定値の組が不変条件を満たすこともコンパイル時に検証されます。既存の更新構文 `Opts { tol: 1e-4, ..a }` もそのまま併用できます。詳しい規則は [ADR 0111](https://github.com/ks250206/shiki-lang/blob/main/specification/0111-struct-default-field-values.md) を参照してください。

## 親トレイトを要求する

`trait Greeter: Named` と書くと、`Greeter` を実装する型は `Named` も実装しなければなりません。代わりに、制約 `T: Greeter` だけで `Named` のメソッドも呼べ、`Greeter` の既定実装からも `self.name()` を使えます。`+` で複数の親トレイトを並べられます。

```shiki
trait Named {
  fn name(self: Self) -> String
}

trait Greeter: Named {
  fn greeting(self: Self) -> String { format("hello, {}", self.name()) }
}

struct Cat {}

impl Named for Cat {
  fn name(self: Self) -> String { "cat" }
}

impl Greeter for Cat {}

fn introduce[T: Greeter](x: T) -> String {
  format("{} / {}", x.name(), x.greeting())
}

fn main() effects { Console } {
  println(introduce(Cat {}))
}
```

```text title="実行結果"
cat / hello, cat
```

`impl Named for Cat` がなければ `impl Greeter for Cat` が `SHK-T007` になります。`dyn Greeter` からも親トレイトのメソッド（`name`）を呼べ、`dyn Greeter` の値を `T: Named` の引数に渡せます。

## メソッドに型引数を付ける

固有の `impl` のメソッドと関連関数は、`impl` の型引数に加えて自身の型引数を持てます。

```shiki
struct Box[T] { v: T }

impl[T] Box[T] {
  fn map[U](self: Self, f: fn(T) -> U) -> Box[U] { Box { v: f(self.v) } }
}

fn main() effects { Console } {
  let b = Box { v: 2 }
  println(b.map(fn(x: Int) { x > 1 }).v)
}
```

```text title="実行結果"
true
```

呼び出し側で `b.map[Bool](fn(x) { x > 1 })` のように型引数を明示することもできます。

トレイトのメソッドも自身の型引数を持てます。実装は同じ名前の型引数を宣言し、制約や `dyn` を通した呼び出しでは呼び出しごとに型引数が決まります。

```shiki
trait Container {
  fn size(self: Self) -> Int
  fn fold[A](self: Self, init: A, f: fn(A, Int) -> A) -> A
}

struct Bag { items: Array[Int] }

impl Container for Bag {
  fn size(self: Self) -> Int { self.items.len() }
  fn fold[A](self: Self, init: A, f: fn(A, Int) -> A) -> A {
    let mut acc = init
    for x in self.items {
      acc = f(acc, x)
    }
    acc
  }
}

fn digits[C: Container](c: C) -> String { c.fold("", fn(a, x) { a + x.to_string() }) }

fn main() effects { Console } {
  let b = Bag { items: [1, 2, 3] }
  println((b.fold(0, fn(a, x) { a + x }), digits(b)))
}
```

```text title="実行結果"
(6, "123")
```

型引数の宣言の規則は [ADR 0162](https://github.com/ks250206/shiki-lang/blob/main/specification/0162-trait-method-type-parameters-and-remaining-limits.md) にあります。

## トレイトとメソッドの型引数に制約を付ける

トレイトの型引数（`trait Holder[T: Eq]`）と、トレイトのメソッドの型引数（`fn map[U: Clone]`）にも制約を書けます。`+` で並べた制約や、型引数を持つトレイトの制約（`U: Conv[T]`）も使えます。既定の実装は、宣言した制約で使える操作だけを使います。

```text title="trait-bounds.shiki"
trait Clone { fn clone(self: Self) -> Self }
impl Clone for Int { fn clone(self: Self) -> Self { self } }

trait Mapper {
  fn map[U: Clone](self: Self, x: U) -> U
  fn both[U: Clone + Eq](self: Self, x: U) -> Bool { self.map(x) == x.clone() }
}
trait Holder[T: Eq] {
  fn item(self: Self) -> T
  fn holds(self: Self, x: T) -> Bool { self.item() == x }
}

struct Cup { v: Int }
impl Mapper for Cup { fn map[U: Clone](self: Self, x: U) -> U { x.clone() } }
impl Holder[Int] for Cup { fn item(self: Self) -> Int { self.v } }

fn main() effects { Console } {
  let c = Cup { v: 3 }
  println(c.both(5).to_string())
  println(c.holds(3).to_string())
}
```

```text title="出力"
true
true
```

- メソッドを呼ぶ型が制約を満たさなければ、直接の呼び出しでも `T: Mapper` を通した呼び出しでも `SHK-T007` です。
- `impl Holder[X] for P` と制約 `H: Holder[X]` では、`X` が `Eq` を実装していなければなりません。
- 実装のメソッドは、トレイトより強い制約を要求できません。弱い制約や、制約のない型引数で実装することはできます。
- この構文と次の[型引数ごとの実装](#型引数ごとにトレイトを実装する)は、配布版の Shiki CLI（Stage 2）だけが受け付けます。Stage 0 だけのビルドは `SHK-B002`、`shiki lint` や `--pipeline legacy` などの未対応の経路は `SHK-B001` で止まり、別の意味で実行することはありません（[ADR 0393](https://github.com/ks250206/shiki-lang/blob/main/specification/0393-trait-orthogonalization.md)）。

## 特定の型引数だけにメソッドを定義する

`impl Point[F64] { ... }` のように型引数の代わりに具体的な型を書くと、その型の値だけが使えるメソッドと関連関数を定義できます。中の `Self` は `Point[F64]` です。

```shiki
struct Point[T] { x: T, y: T }

impl Point[F64] {
  fn norm2(self: Self) -> F64 { self.x * self.x + self.y * self.y }
}

impl Point[Int] {
  fn manhattan(self: Self) -> Int { self.x.abs() + self.y.abs() }
}

fn main() effects { Console } {
  println(Point { x: 3.0, y: 4.0 }.norm2())
  println(Point { x: -1, y: 2 }.manhattan())
}
```

```text title="実行結果"
25
3
```

`Point { x: 1, y: 2 }.norm2()` は `SHK-T001` です。同じ型の `impl` どうしで同じ名前のメソッドは宣言できないので、`Point[F64]` と `Point[Int]` に別々の `norm2` は書けません。詳しくは [ADR 0142](https://github.com/ks250206/shiki-lang/blob/main/specification/0142-specification-examples-and-specialized-impls.md) にあります。型引数ごとに違う同じ名前のメソッドが必要なら、トレイトを使います。

## 型引数ごとにトレイトを実装する

`impl Tag for Box[Int]` のように、総称型の特定の型引数にだけトレイトを実装できます。`Box[Array[T]]` や `Pair[A, A]` のような形も書けます。呼び出しは値の型に合う実装を選び、既定の実装の `self` もその型です。

```text title="specialized-impls.shiki"
trait Tag {
  fn tag(self: Self) -> String
  fn twice(self: Self) -> String { self.tag() + self.tag() }
}
struct Box[T] { v: T }

impl Tag for Box[Int] { fn tag(self: Self) -> String { "n" + self.v.to_string() } }
impl Tag for Box[String] { fn tag(self: Self) -> String { self.v } }
impl[T: Tag] Tag for Box[Box[T]] { fn tag(self: Self) -> String { "[" + self.v.v.tag() + "]" } }

fn show[T: Tag](x: T) -> String { x.twice() }

fn main() effects { Console } {
  println(show(Box { v: 1 }))
  println(show(Box { v: "ab" }))
  println(Box { v: Box { v: Box { v: 2 } } }.tag())
}
```

```text title="出力"
n1n1
abab
[n2]
```

- 1 つの型に合う実装は 1 つだけです。`impl[T] Tag for Box[T]` と `impl Tag for Box[Int]` のように両方に合う型があれば、書いた順や制約に関係なく `SHK-T007` です。より具体的な実装を優先する規則はありません。`Pair[A, Int]` と `Pair[B, String]` のように重ならない実装は並べて書けます。
- 合う実装のない型（上の例の `Box[Bool]`）でメソッドを呼ぶか、制約に渡すと `SHK-T007` か `SHK-N001` です。
- 孤児規則では、受け手の型引数にある自分のモジュールの型も数えます。他のモジュールの `Tag` と `Box` に対して、`impl Tag for Box[Local]` は書けますが、`impl Tag for Box[Int]` は書けません。
- 受け手は型そのものの名前で書きます。型の別名には実装できません（[ADR 0393](https://github.com/ks250206/shiki-lang/blob/main/specification/0393-trait-orthogonalization.md)）。

## 構造体の型引数に制約を付ける

`struct Sorted[T: Ord]` のように構造体の型引数に制約を書くと、値を作るたびに制約を検査し、`impl[T] Sorted[T]` のメソッドは制約を書き直さずに `T` を比べられます。

```shiki
struct Sorted[T: Ord] { items: Array[T] }

impl[T] Sorted[T] {
  fn new(items: Array[T]) -> Sorted[T] { Sorted { items: items.sorted() } }
  fn largest(self: Self) -> Option[T] { self.items.iter().max() }
}

fn main() effects { Console } {
  println(Sorted.new([3, 1, 2]).largest())
}
```

```text title="実行結果"
Some(3)
```

`Sorted { items: [1.5] }` は `F64` が `Ord` を実装しないので `SHK-T007` です。

## 関連関数で値を作る

固有の `impl` に `self` を受け取らない関数を書くと、型の名前から `Counter.new()` のように呼び出せる関連関数になります。`impl` の中では `Self.new()` とも書けます。`pub` を付けた関連関数は、取り込んだモジュールから `geo.Point.new(3, 4)` のように呼べます。

```shiki
struct Counter { n: Int }

impl Counter {
  fn new() -> Counter { Counter { n: 0 } }
  fn starting(n: Int) -> Self { Self.new().add(n) }
  fn add(self: Self, k: Int) -> Counter { Counter { n: self.n + k } }
}

fn main() effects { Console } {
  let c = Counter.starting(5).add(2)
  let make = Counter.starting
  println((Counter.new().n, c.n, make(1).n))
}
```

```text title="実行結果"
(0, 7, 1)
```

関連関数はメソッドではないので `c.new()` とは呼べません。トレイトの実装（`impl T for P`）に書けるのはトレイトが要求するメンバーだけです。詳しい規則は [ADR 0119](https://github.com/ks250206/shiki-lang/blob/main/specification/0119-associated-functions-and-traits.md) を参照してください。

トレイトにも `self` のない関数を宣言できます。実装ごとに定義し、型パラメータ `M: Monoid` からは `M.zero()`、具体的な型からは `Sum.zero()` と呼びます。

```shiki
trait Monoid {
  fn zero() -> Self
  fn combine(self: Self, other: Self) -> Self
}

struct Sum { v: Int }

impl Monoid for Sum {
  fn zero() -> Self { Sum { v: 0 } }
  fn combine(self: Self, other: Self) -> Self { Sum { v: self.v + other.v } }
}

fn fold_all[M: Monoid](xs: Array[M]) -> M {
  let mut acc = M.zero()
  for x in xs {
    acc = acc.combine(x)
  }
  acc
}

fn main() effects { Console } {
  let none: Array[Sum] = []
  println((fold_all([Sum { v: 1 }, Sum { v: 2 }]), fold_all(none), Sum.zero()))
}
```

```text title="実行結果"
(Sum { v: 3 }, Sum { v: 0 }, Sum { v: 0 })
```

トレイトの関連関数には既定の本体を書けません。関連関数を持つトレイトは `dyn` にできず、`T: Monoid` を制約に持つ関数は呼び出し時に型の情報を受け取るので、`async fn` の制約には使えません（[ADR 0149](https://github.com/ks250206/shiki-lang/blob/main/specification/0149-trait-associated-functions-and-bound-equalities.md)）。

## 同名のメソッド

1 つの型は、同じ名前のメソッドを宣言する 2 つのトレイトを実装でき、トレイトのメソッドと同じ名前の固有のメソッドも持てます。

```shiki
trait Named {
  fn name(self: Self) -> String
}

trait Labeled {
  fn name(self: Self) -> String
}

struct Cat { age: Int }

impl Cat {
  fn name(self: Self) -> String { "cat" }
}

impl Named for Cat {
  fn name(self: Self) -> String { "Tama" }
}

impl Labeled for Cat {
  fn name(self: Self) -> String { "No. " + self.age.to_string() }
}

fn call[T: Named](x: T) -> String { x.name() }

fn main() effects { Console } {
  let c = Cat { age: 3 }
  println((c.name(), call(c), Named.name(c), Labeled.name(c)))
}
```

```text title="実行結果"
("cat", "Tama", "Tama", "No. 3")
```

- 具体的な型の値に `c.name()` と書くと、固有のメソッドが優先します。
- 制約 `T: Named` や `dyn Named` を通した呼び出しは、そのトレイトのメソッドです。
- `Named.name(c)` のように、トレイト名の後にメソッドを書き、受け手を最初の引数に渡すと、そのトレイトのメソッドを呼べます。取り込んだモジュールのトレイトは `geo.Named.name(c)` です。
- 固有のメソッドがなく、2 つのトレイトが同じ名前のメソッドを宣言しているときの `c.name()` や、両方を制約に持つ型パラメータの `x.name()` は `SHK-T007` になり、`Labeled.name(x) or Named.name(x)` のように書き方を示します。

`self` のない関連関数（`fn zero() -> Self`）は型と名前だけで呼ぶので、同じ名前の関連関数を宣言する 2 つのトレイトは同じ型に実装できません（[ADR 0160](https://github.com/ks250206/shiki-lang/blob/main/specification/0160-same-named-trait-methods.md)）。

## 型引数を持つトレイト

`trait Conv[T]` のようにトレイトに型引数を付けると、型引数ごとに別のトレイトになります。1 つの型が `Conv[String]` と `Conv[Int]` の両方を実装できます。

```shiki
trait Conv[T] {
  fn conv(self: Self) -> T
}

struct Point { x: Int, y: Int }

impl Conv[String] for Point {
  fn conv(self: Self) -> String { "(" + self.x.to_string() + ", " + self.y.to_string() + ")" }
}

impl Conv[Int] for Point {
  fn conv(self: Self) -> Int { self.x + self.y }
}

fn label[X: Conv[String]](x: X) -> String { "<" + x.conv() + ">" }

fn main() effects { Console } {
  let p = Point { x: 1, y: 2 }
  let s: String = p.conv()
  let n: Int = p.conv()
  println((s, n, label(p), Conv[Int].conv(p)))
}
```

```text title="実行結果"
("(1, 2)", 3, "<(1, 2)>", 3)
```

- どちらの `conv` を呼ぶかは、`let s: String = p.conv()` のような期待される型、制約 `X: Conv[String]`、または `Conv[Int].conv(p)` で決まります。決まらなければ `SHK-T007` です。
- `impl` と制約には具体的な型を書きます。`impl[T] Conv[T] for Wrapper[T]` や `fn f[T, X: Conv[T]]` のように型パラメータを書くと `SHK-T007` です。
- 型引数を持つトレイトは、関数とトレイトのメソッドの制約に書けます。構造体と `impl` の制約にはまだ使えません。`dyn` と親トレイトでの使い方は「[型引数を持つトレイトのオブジェクト](#型引数を持つトレイトのオブジェクト)」にあります。型引数の制約は「[トレイトとメソッドの型引数に制約を付ける](#トレイトとメソッドの型引数に制約を付ける)」にあります（[ADR 0161](https://github.com/ks250206/shiki-lang/blob/main/specification/0161-generic-traits.md)）。

## 組み込みの型に実装する

自分のモジュールで宣言したトレイトは、`Int`・`F64`・`Bool`・`Char`・`String`・`Unit`・固定幅整数（`U8` など）と、`Array[T]`・`Option[T]`・`Result[T, E]`・`Map[K, V]`・`Set[T]`・タプル（`(A, B)` から 12 要素まで）に実装できます。型引数を持つ型は、`impl[T: Show] Show for Array[T]` のようにすべての具体化に対して実装するか、[型引数ごとに実装](#型引数ごとにトレイトを実装する)します。

```shiki
trait Show {
  fn show(self: Self) -> String
}

impl Show for Int {
  fn show(self: Self) -> String { "#" + self.to_string() }
}

impl Show for String {
  fn show(self: Self) -> String { "'" + self + "'" }
}

impl[T: Show] Show for Array[T] {
  fn show(self: Self) -> String {
    "[" + self.iter().map(fn(x: T) { x.show() }).collect().join(" ") + "]"
  }
}

impl[A: Show, B: Show] Show for (A, B) {
  fn show(self: Self) -> String { self.0.show() + " => " + self.1.show() }
}

fn describe[T: Show](x: T) -> String { "<" + x.show() + ">" }

fn main() effects { Console } {
  println(5.show())
  println(describe([(1, "one"), (2, "two")]))
  let items: Array[dyn Show] = [3, "four", [5, 6]]
  for item in items {
    println(item.show())
  }
}
```

```text title="実行結果"
#5
<[#1 => 'one' #2 => 'two']>
#3
'four'
[#5 #6]
```

- `5.show()` のように値に対して呼べるほか、制約 `T: Show`、`dyn Show`、`Show.show(x)` からも呼べます。`T.zero()` のような関連関数は `Int.zero()` と書きます。
- 組み込みの型がすでに同じ名前のメソッドを持つときは、値に対する `"abc".len()` は組み込みのメソッドです。トレイトのメソッドは `Measure.len("abc")` や、制約と `dyn` を通して呼びます（[同名のメソッド](#同名のメソッド)と同じ規則）。
- 他のモジュールのトレイト（標準の `Display` や `Add` を含む）を組み込みの型や他のモジュールの型に実装すると `SHK-T007` です。自分のモジュールでトレイトを宣言して実装します。固有の `impl Int { ... }` も `SHK-T007` です。同じ型に同じトレイトを 2 回実装することもできません。
- JavaScript の実行時は、整数（`Int` と固定幅整数）を幅のない数で、`Char` を 1 文字の文字列で表します。そのため、1 つのトレイトを `Int` と `U8`、あるいは `Char` と `String` の両方に実装したときは、それらの値を制約・`dyn`・トレイトの既定の実装を通して使えず `SHK-T007` になります。`'x'.show()` のように型の決まった値に対する呼び出しは使えます。

詳しくは [ADR 0174](https://github.com/ks250206/shiki-lang/blob/main/specification/0174-traits-for-built-in-types.md) にあります。

## 異なる型を 1 つの配列にまとめる

`measure[T: Area]` の `T` は 1 回の呼び出しで 1 つの型に決まるので、円と長方形を混ぜた配列は渡せません。`dyn Shape` は「`Shape` を実装した何らかの型の値」を表す型（トレイトオブジェクト）です。具体的な型を消し、トレイトのメソッドだけを残します。

[Playground で図形の配列を実行する](../../playground/?example=dyn-shapes)

```shiki
trait Shape {
  fn area(self: Self) -> F64
  fn name(self: Self) -> String
}

struct Circle { r: F64 }
struct Rect { w: F64, h: F64 }

impl Shape for Circle {
  fn area(self: Self) -> F64 { 3.0 * self.r * self.r }
  fn name(self: Self) -> String { "円" }
}

impl Shape for Rect {
  fn area(self: Self) -> F64 { self.w * self.h }
  fn name(self: Self) -> String { "長方形" }
}

fn total(shapes: Array[dyn Shape]) -> F64 {
  let mut sum = 0.0
  for s in shapes {
    sum = sum + s.area()
  }
  sum
}

fn main() effects { Console } {
  let mixed: Array[dyn Shape] = [Circle { r: 1.0 }, Rect { w: 2.0, h: 3.0 }]
  for s in mixed {
    println((s.name(), s.area()))
  }
  println(total(mixed))
}
```

```text title="実行結果"
("円", 3)
("長方形", 6)
9
```

1. `let mixed: Array[dyn Shape] = [...]` の注釈があるので、`Circle` と `Rect` の値はそれぞれ `dyn Shape` に変換されます。`Shape` を実装しない型の値を入れると `SHK-T007` になります。
2. `s.area()` は、値の実際の型（ここでは `Circle` か `Rect`）の実装を実行時に選んで呼びます。
3. 注釈がない `[Circle { r: 1.0 }, Rect { w: 2.0, h: 3.0 }]` は、これまでどおり要素の型の不一致（`SHK-T001`）です。

型が `dyn Shape` と決まっている場所なら、引数、戻り値、構造体のフィールド、`if` と `match` の分岐でも同じように変換されます。

```shiki
trait Sensor {
  fn read(self: Self) -> F64
}

struct Fixed { value: F64 }
struct Scaled { raw: Int, factor: F64 }

impl Sensor for Fixed {
  fn read(self: Self) -> F64 { self.value }
}

impl Sensor for Scaled {
  fn read(self: Self) -> F64 { self.raw.to_f64() * self.factor }
}

struct Station { name: String, sensors: Array[dyn Sensor] }

fn choose(calibrated: Bool) -> dyn Sensor {
  if calibrated { Scaled { raw: 250, factor: 0.1 } } else { Fixed { value: 20.0 } }
}

fn main() effects { Console } {
  let station = Station { name: "屋上", sensors: [choose(true), choose(false), Fixed { value: 21.5 }] }
  let readings = station.sensors.iter().map(fn(s: dyn Sensor) -> F64 { s.read() }).collect()
  println((station.name, readings))
}
```

```text title="実行結果"
("屋上", [25, 20, 21.5])
```

トレイトオブジェクトでできないこと：

- トレイトにないメソッドとフィールドは使えません。`dyn Sensor` から `Fixed` を取り出す方法もありません。具体的な型ごとに処理を分けたい場合は列挙型と `match` を使います。
- `Array[Circle]` を `Array[dyn Shape]` に直接渡すことはできません。`xs.iter().map(fn(c: Circle) -> dyn Shape { c }).collect()` のように要素ごとに変換します。
- `==`、大小比較、`Map` のキー、`Json` などの変換には使えません。比べたい値はトレイトのメソッドで取り出します。
- [アフィン型](../../guide/typestate/)の値は入れられません（`SHK-T013`）。
- 並行タスクに渡すには `dyn Shape + Send`、共有するには `+ Sync` と型に書きます。変換するときに実際の型が条件を満たすか確かめます。

`dyn` にできるのは、値の型を知らなくても全メソッドを呼べるトレイトだけです。関連型を宣言するトレイト、`self` 以外の引数や戻り値に `Self` を使うトレイト（`fn merge(self: Self, other: Self) -> Self` など）、`self` のない関数を宣言するトレイト、`dyn` にできない親トレイトを持つトレイトは `SHK-T007` になります。こうしたトレイトも型パラメータの制約には使えます。詳しい規則は [ADR 0080](https://github.com/ks250206/shiki-lang/blob/main/specification/0080-dyn-trait.md) を参照してください。

`dyn` は型の位置でトレイト名の前に書いたときだけ特別な意味を持ちます。`dyn` という名前の変数や型を使う既存のコードはそのまま動きます。

## 型引数を持つトレイトのオブジェクト

`dyn Source[Int]` は、型引数を持つトレイトの 1 つの具体化のオブジェクトです。`dyn m.Source[Int]` のように別のモジュールのトレイトも使え、同じモジュールで制約としても使えます。

```text title="generic-objects.shiki"
trait Named { fn name(self: Self) -> String }
trait Source[T: Eq] {
  fn next(self: Self) -> T
  fn gives(self: Self, x: T) -> Bool { self.next() == x }
}
trait Sensor[T]: Source[T] + Named { fn unit(self: Self) -> String }

struct Thermo { celsius: Int }
struct Label { text: String }
impl Named for Thermo { fn name(self: Self) -> String { "thermo" } }
impl Source[Int] for Thermo { fn next(self: Self) -> Int { self.celsius } }
impl Sensor[Int] for Thermo { fn unit(self: Self) -> String { "C" } }
impl Source[String] for Label { fn next(self: Self) -> String { self.text } }

fn read(s: dyn Source[Int]) -> Int { s.next() }
fn same[T: Eq, S: Source[T]](s: S, x: T) -> Bool { s.gives(x) }

fn main() effects { Console } {
  let sensors: Array[dyn Sensor[Int]] = [Thermo { celsius: 20 }, Thermo { celsius: 25 }]
  for s in sensors { println(s.name() + " " + read(s).to_string() + s.unit()) }
  let label: dyn Source[String] = Label { text: "ok" }
  println(label.gives("ok"))
  println(same(sensors[0], 21))
}
```

```text title="実行結果"
thermo 20C
thermo 25C
true
false
```

- `dyn Source[Int]` と `dyn Source[String]` は別の型です。親トレイトへは、型引数を当てはめた形で変換できます。`dyn Sensor[Int]` は `dyn Source[Int]` や `dyn Named` になりますが、`dyn Source[String]` にはなりません（`SHK-T001`）。
- 型引数はトレイトの制約を満たす必要があります。`Eq` を実装しない `X` では、`dyn Source[X]` は `SHK-T007` です。
- `+ Send` と `+ Sync` はほかのオブジェクトと同じです。`dyn Source[Int] + Send` には `Send` を満たす値だけを入れられます。
- 型引数には決まった型だけを書けます。`fn f[T]` の中では、`dyn Source[T]` の代わりに制約 `S: Source[T]` を使います。`dyn Source[S.Item]` のようなパラメータの関連型も書けません。
- メソッド自身が型引数を持つもの、`Self` を返すもの、関連型を持つものは、型引数を持つトレイトでも `dyn` にできません（`SHK-T007`）。
- 1 つのオブジェクトが同じ親トレイトの 2 つの具体化を持つときは、`Source[Int].next(x)` のように指定して呼びます。

この書き方と、型引数を付けた親トレイトには、配布版の Shiki CLI（Stage 2）が必要です。Stage 0 だけのビルドは `SHK-B002` で停止します。詳しい規則は [ADR 0395](https://github.com/ks250206/shiki-lang/blob/main/specification/0395-structural-dyn-generic.md) を参照してください。
