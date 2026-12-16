# ADR 0190 — 名前を選んで読み込んだ列挙子とマクロを同じ書き方で使う

採用。対象は構文解析とモジュールの結合（すべてのバックエンドが同じ書き換え後のプログラムを受け取る）。新しい構文、予約語、演算子、prelude の名前は追加しない（Issue #248）。

```shiki title="geo.shiki"
module geo
pub enum Shape { Rect { w: Int, h: Int }, Dot }
pub macro clamp_u8(x: Int) -> Int {
  if x < 0 { 0 } else if x > 255 { 255 } else { x }
}
```

```shiki title="main.shiki"
import geo.{Rect, Dot, clamp_u8}

fn main() effects { Console } {
  let r = Rect { w: 3, h: clamp_u8!(300) }
  match r {
    Rect { w, .. } => println(w)
    Dot => println(0)
  }
  println(comptime { clamp_u8!(-3) })
}
```

```text title="実行結果"
3
0
```

## 背景

[ADR 0140](0140-positional-structs-slices-and-selective-imports.md) の `import パス.{名前, ...}` は関数、型、定数、トレイト、引数のない列挙子と位置の列挙子を修飾なしで使えるようにした。しかし名前付きのフィールドを持つ列挙子（[ADR 0120](0120-record-variants-and-nested-functions.md) の `Rect { w, h }`）を直接選ぶと、`Rect { w: 3, h: 4 }` は SHK-N001「unknown type 'types.Rect'」になり、同じ選択の `Dot` と非対称だった。`pub macro` は選択の対象にならず、`clamp_u8!(300)` は SHK-N001「expected a previously defined macro in this file」になった。`import` を書かずに `expr.clamp_u8!(300)` と書くと、`!` の位置の SHK-P001「expected statement separator」のような、原因を示さない構文エラーになった。

## 決定

- **列挙子**: `import geo.{Rect}` で選んだ名前が `geo` の名前付きのフィールドを持つ列挙子なら、`Rect { w: 3, h: 4 }`・`Rect { w: 3, .. }` は `geo.Shape.Rect { ... }` と同じ構築、パターンの `Rect { w, .. }` は同じ分解になる。同じ名前の局所変数があれば変数を優先する（同じファイルの列挙子と同じ規則）。
- **マクロ**: `import geo.{clamp_u8}` は `geo` の `pub macro clamp_u8` も選べ、`clamp_u8!(x)` は `geo.clamp_u8!(x)` と同じ展開になる（`comptime` の中でも同じ）。非公開のマクロを選ぶと SHK-N004「'geo.hidden' is private」、呼べば「macro 'geo.hidden!' is private」。選んだ名前と同じ名前のマクロをファイルで宣言すると SHK-N002「'clamp_u8' is imported or declared twice」。選んだ関数などをマクロとして呼ぶと SHK-N001「unknown macro 'geo.area!'」。
- **再公開しない**: マクロは定義元のモジュールで展開する（ADR 0167 の再公開は型・関数・定数・トレイトの名前を対象にする）。`pub import geo.{clamp_u8}` は SHK-P001「`pub import` cannot re-export the macro 'clamp_u8'; importers import it from geo itself」とし、黙って無視しない。
- **`import` のないマクロ呼び出し**: `geo` が `import` した別名でないのに `geo.clamp_u8!(...)` と書くと、SHK-N001「'geo' is not an imported module; add `import geo` to call geo.clamp_u8!(...), or `import geo.{clamp_u8}` to call clamp_u8!(...)」とする。

## 実装

- モジュールの結合（`link.rs`）は、選んだ名前 `Rect` が選択元のモジュールの値（列挙子）で、同名の型を持たず、隠れた payload の構造体 `Shape@Rect` がただ 1 つあるとき、構造体のリテラルとパターンを `Shape.Rect` の列挙子の呼び出しとパターンに書き換える。書き換えた後は修飾して書いた場合と同じ木なので、型検査とインタープリター、ネイティブ、WASM、JavaScript の各バックエンドに変更はない。
- 構文解析は選んだ名前と隠れた別名の表を持ち、`name!(...)` の `name` がファイルのマクロでなく選んだ名前なら、選択元のモジュールのマクロとして展開する。結合の段階の選択の検査は、公開マクロを存在する名前として扱う。

## 互換性

これまでエラーだったプログラムが受理されるだけで、既存のプログラムの意味は変わらない。`import` のないマクロ呼び出しの診断の番号と文が変わる（SHK-P001 から SHK-N001）。`shiki compat --against specification/edition-2026.json` の結果は変わらない。

## 試験

`crates/shiki-interpreter/tests/packages.rs` の `selected_record_variants_and_macros` で、選んだ列挙子の構築・パターン（フィールドの値の一致と `..`）、選んだマクロの呼び出しと `comptime` での展開、非公開のマクロ、宣言との重複、`pub import` での再公開、関数をマクロとして呼んだ場合、`import` のない呼び出しの診断を確かめる。4 つのターゲットで同じ出力になることは、同じ書き換えを経るため構造上保たれる（手元で interpreter・js・native・wasm の出力の一致を確認した）。
