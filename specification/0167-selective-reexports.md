# ADR 0167 — 選んだ名前の再公開 `pub import`

採用。対象は構文解析器、名前解決（リンカー）、`comptime` の定数とトレイトの表、言語サーバー、`shiki doc` と `shiki lint`。新しい予約語は追加しない。実行時の表現は変わらない（名前解決が元の宣言の名前に置き換える）。Issue #216 の「`pub import`」に対応し、[ADR 0150](0150-explicit-type-arguments-and-builder-hints.md) が見送った再公開を、名前を選ぶ形に限って採用する。

```shiki
// shapes/src/lib.shiki
pub import geo.{Shape, Dir}
pub import geo.core.{area}

pub fn unit() -> Shape { Shape.Square(1) }
```

```shiki
// app/src/main.shiki
import shapes.{Shape, Dir, area, unit}

fn main() effects { Console } {
  let s: Shape = Shape.Square(3)
  match s {
    Shape.Square(n) => println(n),
    _ => println("other"),
  }
  println((area(s), area(unit()), Dir.North))
}
```

## 背景

[ADR 0140](0140-positional-structs-slices-and-selective-imports.md) は `import geo.{Shape, Dir}` で選んだ名前を修飾なしで使えるようにしたが、ライブラリの `lib.shiki` が下位のモジュールの名前をまとめて公開する手段はなかった。ADR 0150 は、公開表に「別のモジュールの名前を指す項目」を加えると、名前解決、関連関数、列挙子、定数、マクロ、型記述子を受け取るトレイトのすべての経路で辿る必要があるとして見送り、`pub import` を SHK-P001 にしていた。利用者は元のモジュールを直接取り込むか、`pub fn` や型の別名で包む必要があった。

## 決定

### 構文

- `pub import パス.{名前, ...}` だけを書ける。選んだ名前は、このモジュールの公開する名前にもなる。名前は通常の `import` と同じく波括弧の中で改行でき、最後にカンマを置ける。
- `pub import geo` と `pub import geo as g`（モジュール全体の再公開）は「`pub import` re-exports selected names only, not a whole module; list them, as in `pub import geo.{Name}`」（SHK-P001）とする。公開表の全体を別名で写すと、どの名前がこのモジュールの API かが宣言から読めなくなるためである。
- `pub import geo.*` は「`pub import` re-exports the names it lists; write them in braces」（SHK-P001）とする。グロブ import はそもそも持たない。
- `pub import geo.{Pt as P}` は「a re-exported name keeps its name: `pub import` adds no new aliases」（SHK-P001）とする。再公開は新しい名前を作らない。別の名前で公開したい型には `pub type P = geo.Pt` を使う。
- `pub import` は他の `import` と同じくファイルの先頭に書く。宣言の後に書くと「imports must come before other declarations」とする。

### 意味

- 再公開した名前は元の宣言と同じ実体である。型は等しく、`impl`・メソッド・トレイトの実装・列挙子のパターン・関連関数・`pub const`・型記述子を受け取るトレイト（[ADR 0149](0149-trait-associated-functions-and-bound-equalities.md)、[ADR 0163](0163-fixed-width-integers-in-operator-bounds.md)）はそのまま働く。名前解決は再公開の名前を元の宣言の修飾名に置き換えるので、型検査器と 4 つのバックエンド（インタープリター、ネイティブ AOT、WASM、JavaScript）には変更が要らない。
- 再公開は連鎖できる。A が B から、B が C から再公開した名前は C の宣言を指す。パッケージをまたいでもよく、依存パッケージの `lib.shiki` が自分の下位のモジュールから再公開した名前を、利用者は `import 依存名.{名前}` と `依存名.名前` のどちらでも使える。
- 再公開した名前は、同じモジュールの中でも修飾なしで使える（通常の選んだ import と同じ）。

### 誤り

- 再公開した名前が同じファイルの宣言、別の `import` で選んだ名前、別の `pub import` の名前と重なると SHK-N002 とする。
- 公開されていない名前は SHK-N004、存在しない名前は SHK-N001 とする。B が `import C.{X}` と選んだだけの `X` を `B.X` として使おうとすると、SHK-N001 に「B imports it without re-exporting it (`pub import` there re-exports it)」を加える。

### 道具

- 言語サーバーの定義への移動とホバーは、再公開の連鎖を辿って元の宣言を示す。
- `shiki doc` は再公開した名前を JSON の `reexports`（`name`・`from`・`declaredIn`・`signature`・`documentation`）に、Markdown では「Re-exported from `geo`; declared in `geo.core`.」として元の宣言と説明を出す。
- `shiki lint` の未使用の import（SHK-W005）は再公開した名前を対象にしない。公開すること自体が使い道だからである。

## 理由

再公開を名前を選ぶ形に限ると、モジュールの公開する名前がすべてファイルの中に書かれたままになる。利用者が `shapes.Shape` を読んだとき、`shapes` の先頭を見れば元のモジュールが分かる。別名を作らないので、同じ実体に 2 つの名前が付くことも、エラーメッセージと言語サーバーで名前が食い違うこともない。

公開表には「名前 → 元の宣言のモジュール」の対応だけを加え、名前解決の入口（型・値・関連関数の所有者・列挙子・定数）がこの対応で元のモジュールへ移る。ADR 0150 が懸念した経路はどれもこの入口を通るので、経路ごとの特例は要らない。

## 費用

- 名前解決の入口は、選んだ名前の表に加えて再公開の表を調べる。モジュールあたりの表の大きさは選んだ名前の数に比例する。
- 静的なトレイト（関連関数を持つトレイト）を名前で選んだ import（`import geo.{Zero}` の後の `T: Zero`）は、これまで型記述子の隠れた引数を受け取れなかった。再公開でトレイトを選ぶことが増えるため、選んだ名前も静的なトレイトとして扱うように直した。

## 見送った項目

- モジュール全体の再公開、グロブ、`as` による改名（上記の理由で採用しない）。
- 再公開した型を、再公開したモジュールで `impl` すること。元の型と同じ実体なので、他のモジュールの型への固有の `impl` として従来どおり拒否する（SHK-T007）。

## 検証

- `crates/shiki-interpreter/tests/packages.rs` で、パッケージをまたぐ連鎖（アプリ → `shapes` の `lib.shiki` → `geo` → `geo.core`）の型の同一性、メソッド、トレイトの実装、列挙子のパターン、定数、関連関数を持つトレイトを確かめ、誤り（重なり、非公開、存在しない名前、選んだだけの名前、モジュール全体・グロブ・`as`、宣言の後の `pub import`）の診断を確かめる。
- `examples/reexports` を、インタープリター、ネイティブ、WASM、JavaScript で実行し、同じ出力になることを確かめる（`crates/shiki-cli/tests/backends.rs` と `crates/shiki-cli/tests/javascript.rs`）。
- `crates/shiki-cli/tests/lsp.rs` で定義への移動とホバー、`crates/shiki-cli/tests/development.rs` で `shiki doc` と `shiki lint` を確かめる。
- `crates/shiki-interpreter/tests/diagnostics.rs` の `pub import` の項目を、モジュール全体の再公開の診断に改めた。
