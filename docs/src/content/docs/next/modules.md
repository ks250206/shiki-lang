---
title: モジュールと公開範囲
description: 別のファイルに定義した型や関数を import で読み込み、pub で公開する範囲を選びます。
---

点の座標から、原点までの距離の二乗を計算します。計算を担当するファイルと結果を表示するファイルに分けてみましょう。

[Playground で2つのファイルを開く](../../playground/?example=modules)

## 型と関数を公開する

`main.shiki` と同じディレクトリに `math` フォルダを作り、その中に `geometry.shiki` を保存します。

```shiki title="math/geometry.shiki"
module math.geometry

pub struct Point { pub x: Int, pub y: Int }
fn square(n: Int) -> Int { n * n }

pub fn norm2(p: Point) -> Int {
  square(p.x) + square(p.y)
}
```

`pub` を付けた `Point` と `norm2` は外部から使えます。フィールドの公開範囲は型とは別に指定するため、別ファイルで `Point` を組み立てるには `x` と `y` にも `pub` が必要です。`square` はファイル内だけで使います。

## 別名で読み込む

`import` はファイルの先頭にまとめます。`module` を書くときは、その直後に置きます。

```shiki title="main.shiki"
module main
import math.geometry as geo

fn main() effects { Console } {
  let p = geo.Point { x: 3, y: 4 }
  println(geo.norm2(p))
}
```

```text title="実行結果"
25
```

`shiki run main.shiki` を実行すると、`3 * 3 + 4 * 4` を計算します。座標を `5` と `12` に変更し、結果が `169` になることを確認してみましょう。

`as geo` はこのファイルで使う別名です。`import math.geometry` とだけ書く場合は、最後の名前を使って `geometry.Point` と `geometry.norm2(p)` と書きます。

関数の引数やローカル変数には、別名と同じ名前を付けられます。その変数が見える範囲では、`path.len()` のような書き方は変数のメソッドやフィールドを指し、範囲の外では別名のままです。

```shiki
import std.path

fn describe(path: String) -> String { format("{} ({} 文字)", path, path.len()) }

fn main() effects { Console } {
  println(describe("logs/a.txt"))
  println(path.join("logs", "b.txt"))
}
```

```text title="実行結果"
logs/a.txt (10 文字)
logs/b.txt
```

変数が別名を隠している範囲でモジュールの関数（`path.join` など）を呼ぼうとすると、型の誤りに「the variable 'path' shadows the module alias 'path' of std.path here」と理由が添えられます。変数の名前を変えてください。同じファイルの関数・型・定数の名前は、従来どおり別名と重ねられません。

## 名前を選んで読み込む

`import パス.{名前, ...}` と書くと、選んだ型、関数、定数、トレイトをモジュール名なしで使えます。列挙型を選ぶと、その列挙子は `Shape.Circle` のように型名から書けます。

```shiki title="main.shiki"
module main
import math.geometry.{Point, norm2}

fn main() effects { Console } {
  let p = Point { x: 6, y: 8 }
  println(norm2(p))
}
```

```text title="実行結果"
100
```

選んだ型の関連関数（`Holder.new()`）や、名前付きのフィールドを持つ列挙子（`Shape.Rect { w: 5 }`）もそのまま使えます。列挙子を直接選ぶと（`import geo.{Rect, Dot}`）、同じモジュールの中と同じく `Rect { w: 5 }`・`Dot` と書け、`match` でも `Rect { w, .. }` と分解できます。公開マクロも選べ（`import geo.{clamp}`）、`clamp!(x)` と呼べます。名前が多いときは波括弧の中で改行でき、最後の名前の後にカンマを置いても構いません。同じモジュールから二度選ぶと、選んだ名前を合わせたものになります。波括弧の中で名前を変えること（`import geo.{Pt as P}`）はできないので、`import geo as g` として `g.Pt` と書きます。`shiki lint` は選んだ名前ごとに使われているかを調べ、使っていない名前だけを `SHK-W005` で報告します。

選んだ名前が同じファイルの宣言や別の `import` の名前と重なると `SHK-N002`、公開されていない名前や存在しない名前はそれぞれ `SHK-N004`、`SHK-N001` です。選んだ名前を他のモジュールにも公開するには、次の `pub import` を使います。

## 選んだ名前を再公開する

`pub import パス.{名前, ...}` と書くと、選んだ名前がこのモジュールの公開する名前にもなります。ライブラリの `lib.shiki` が下位のモジュールの型や関数をまとめて公開するときに使います。`math` フォルダの隣に `shapes.shiki` を保存します。

```shiki title="shapes.shiki"
module shapes
pub import math.geometry.{Point, norm2}

pub fn origin() -> Point {
  Point { x: 0, y: 0 }
}
```

```shiki title="main.shiki"
module main
import shapes.{Point, norm2, origin}

fn main() effects { Console } {
  let p = Point { x: 5, y: 12 }
  println(norm2(p))
  println(norm2(origin()))
}
```

```text title="実行結果"
169
0
```

再公開した名前は元の宣言そのものです。`shapes.Point` と `math.geometry.Point` は同じ型で、メソッド、トレイトの実装、列挙子のパターンもそのまま使えます。再公開をさらに `pub import` で再公開することも、依存パッケージの `lib.shiki` から再公開することもできます。言語サーバーの定義への移動とホバー、`shiki doc` は元の宣言を示します。

- 再公開できるのは `pub` の名前だけです。公開されていない名前は `SHK-N004` です。
- 再公開した名前が同じファイルの宣言や別の `import` の名前と重なると `SHK-N002` です。
- `pub import geo` のようにモジュール全体を再公開すること、`pub import geo.*`、`as` で名前を変えることはできず、`SHK-P001` になります。再公開は新しい名前を作りません。

型に別の名前を付けて公開するときは、`pub type Pt = geo.Point` の別名を使います（[ADR 0150](https://github.com/ks250206/shiki-lang/blob/main/specification/0150-explicit-type-arguments-and-builder-hints.md)、[ADR 0167](https://github.com/ks250206/shiki-lang/blob/main/specification/0167-selective-reexports.md)）。

## 読み込みの規則

- 単体ファイルの場合、パスの起点は CLI に渡したファイルのあるディレクトリです。[パッケージ](../../next/packages/) では各パッケージの `src` が起点です。
- `module` は省略できます。読み込み先に書くときは、`math.geometry` のようにパスと一致させます。
- 同じファイルを複数のモジュールが読み込んでも、検査は1回です。互いを読み込む循環は `SHK-I003` になります。
- `geo.square(3)` のように非公開の名前を参照すると `SHK-N004` になります。公開する必要がある処理だけに `pub` を付けましょう。
