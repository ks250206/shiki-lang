# ADR 0150 — 明示的な型引数の残り、組み立ての連鎖の期待される型、`pub import` と配列の定数の扱い

採用。対象は型検査器と構文解析器。新しい予約語と演算子は追加しない。実行時の表現は変わらない（型検査器が既存の形に書き換える）。Issue #216 の残りの項目、#230 の既知の制限、#192 の残りの診断に対応する。

```shiki
struct Box[T] { v: T }

impl[T] Box[T] {
  fn of(v: T) -> Box[T] { Box { v: v } }
  fn map[U](self: Self, f: fn(T) -> U) -> Box[U] { Box { v: f(self.v) } }
}

fn id[T](x: T) -> T { x }

fn main() effects { Console } {
  let show = id[String]
  let b = Box[U8].of(200).map[String](fn(x) { x.to_string() })
  let m: Map[U8, String] = Map.new().insert(250, "a")
  println((show("x"), b, m))
}
```

```text title="実行結果"
("x", Box { v: "200" }, Map{250: "a"})
```

## 背景

[ADR 0140](0140-positional-structs-slices-and-selective-imports.md) は、型引数を明示したメソッド呼び出し `b.map[String](f)`、型の具体化 `Box[Int].of(3)`、総称関数を値として具体化する `id[String]`、選んだ名前の再公開 `pub import`、配列の定数を見送った。従来は、それぞれ「struct Box has no field 'map'」「unknown name 'Box'」「type arguments are written only on calls」「imports must come before other declarations」になっていた。

また [#230](https://github.com/ks250206/shiki-lang/pull/230) の既知の制限として、`let m: Map[U8, String] = Map.new().insert(1, "a")` の `1` が `Int` と読まれ、型の不一致（SHK-T001）になっていた。

## 決定

### 総称関数の値 `id[String]`

- 呼び出さずに `id[String]` と書くと、型引数を決めた関数の値になる。`let f = id[String]`、`xs.iter().map(id[Int])`、`apply(id[U8], 200)` のように使える。
- 型引数は型の名前と入れ子の型引数（`first[Array[U8]]`）で書く。添字の式として読み、角括弧の中が大文字で始まる名前で、左が総称関数のときに型引数とする。関数を入れた配列の `fs[i]` は従来どおり添字である（定数は構文解析の時点でリテラルに置き換わるので、`fs[N]` と区別できる）。
- 1 つの型引数を取る関数に限る。型引数が 2 つ以上の関数は「pair takes 2 type arguments; ... annotate the binding with its function type」とする。角括弧の中に複数の型を書く式の構文がないためである。
- 型引数を持たない関数に `f[String]` と書くと「f has no type parameters, so f[String] names nothing」とする。
- `Default`・`Parse`・関連関数を持つトレイトの制約がある関数は、従来どおり値にできない（呼び出し時に型の記述子を受け渡すため、[ADR 0149](0149-trait-associated-functions-and-bound-equalities.md)）。

型検査器は `id[String]` を関数名 `id` に書き換える。実行時の関数の値は型引数を持たないので、4 つのバックエンドに変更は要らない。

### メソッドの型引数 `b.map[String](f)`

- 利用者の型の固有の `impl` に宣言したメソッドに限り、メソッドの名前の後に、そのメソッド自身の型引数を 1 つ書ける。`impl` の型引数は受け手から推論する。
- メソッド自身の型引数がないと「method 'get' has no type parameters of its own; remove the type argument」、2 つ以上なら「explicit type arguments are supported on methods with one」とする。
- 標準の型のメソッド（`xs.iter().map[String](f)`）は「explicit type arguments are supported on methods declared in an impl of a user type」とする。組み込みのメソッドの型は型検査器の中の規則で決まり、宣言された型引数の並びを持たないためである。クロージャーの引数の型か、束縛の型注釈で決める。
- 構文は `b.map[String](f)` を「フィールド `map` の添字の呼び出し」と読む既存の木のまま、型検査器が受け手の型を調べてメソッド呼び出しに書き換える。関数のフィールドの添字 `h.fs[i](x)` は従来どおりである。

### 型引数を付けた型の関連関数 `Box[U8].of(200)`

- 型の名前の後の型引数は `impl` の型引数を決める。`Box[U8].of(200)` は `Box.of[U8](200)` と同じで、`200` を `U8` として読む。
- 標準トレイトの関数（`Pair[String].default()` など）は、結果の型が `Pair[String]` であることを使う。
- 1 つの型引数を取る型に限る（`Pair[Int, String].of(...)` は角括弧の中の式の構文がない）。他のモジュールの型は `geo.Box[Int].of(3)` ではなく、選んで取り込む（`import geo.{Box}`）。

### 組み立ての連鎖の期待される型

`Map.new().insert(k, v)`、`Set.new().insert(x)`、`[].push(x)` のように新しい入れ物から始まる組み立ての連鎖は、[ADR 0080](0080-dyn-trait.md) で期待される型を連鎖の始まりへ渡していた。これを幅を指定した整数にも広げ、受け手が期待される型を引数の検査の前に受け取る。`let m: Map[U8, String] = Map.new().insert(250, "a")` の `250` は `U8` として読み、`300` は範囲外（SHK-T001）になる。対象は `Map`・`Set`・`Deque`・`BinaryHeap` と、その中身に幅を指定した整数を含む型である。既存の入れ物の変数は従来どおり自身の型を保つ（共変性はない）。

### `pub import` は見送り、理由を示す

（名前を選ぶ形の `pub import` は [ADR 0167](0167-selective-reexports.md) で採用した。）

選んだ名前の再公開には、モジュールの公開表に「別のモジュールの名前を指す項目」を加え、名前解決、関連関数、列挙子、定数、マクロ、関連関数を持つトレイト（ADR 0149 の型記述子）のすべての経路で辿る必要がある。今回は見送り、`pub import` を「`pub import` (re-exporting imported names) is not supported yet; importers import the original module, or wrap the item in a pub fn or pub type alias」（SHK-P001）とする。型は `pub type Point = geo.Point` の別名で公開できる。

### 配列の定数は採用しない

（[ADR 0168](0168-array-constants.md) で置き換えた。使う場所ごとに配列を一度だけ作る。）

定数は使う場所でリテラルに置き換わる（[ADR 0099](0099-syntax-completion.md)）。配列を置き換えると、使うたびに新しい配列を作ることになり、`const` が「一度だけ計算した値」に見えることと合わない。共有される配列（使うたびに同じ値）にするには、定数を実行時の値として各バックエンドで初期化する仕組みが要る。関数 `fn levels() -> Array[Int] { [1, 2, 4] }` か `let` で十分に書けるので採用しない。`const XS: Array[Int] = ...` の診断に「for an array, declare a function (`fn xs() -> ... { [...] }`) or a local `let`」を加えた。

### 診断（#192 の残り）

Issue #192 の項目の多くは既存の変更で直っていた。残りとして次を直した。

- 不変の変数への代入：「'x' is immutable」に「declare it with `let mut x = ...` to assign to it (for a parameter, shadow it with `let mut x = x`)」を加えた。
- `Option`・`Result` の算術（`o + 1`）：右辺に期待される型（「expected Option[Int], found Int」）ではなく、「operator '+' is not defined for Option[Int]; take the value out first with match, `?` or .unwrap_or(...)」とする。
- トレイトの実装と宣言の不一致、型パラメータの `T.Output` は ADR 0149 で直した。

## 見送った項目

- `pub import`（上記）。
- 2 つ以上の型引数を角括弧の中に並べる式（`pair[Int, String]` を値として使う、`Pair[Int, String].of(...)`）。[ADR 0169](0169-type-argument-lists-and-standard-methods.md) で採用した。
- 標準の型のメソッドの型引数。ADR 0169 で採用した。
- 他のモジュールの型を修飾したままの `geo.Box[Int].of(3)`。

## 検証

- `tests/conformance/explicit-type-arguments.shiki` を、インタープリター、ネイティブ、WASM、JavaScript で実行し、同じ出力になることを確かめる。
- `crates/shiki-interpreter/tests/diagnostics.rs` で、それぞれの診断を確かめる。従来の「type arguments are written only on calls」を期待していた試験は、`id[String]` が動くことと、型引数のない関数の新しい診断を確かめるように改めた。`Pair[String].default()` を拒否すると期待していた項目は、型だけを値として書く `let p = Pair[String]` に改めた。
