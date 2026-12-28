---
title: 文法早見表
description: 型、宣言、式、制御フロー、パターンの記法を一覧で確認します。
---

## 宣言と束縛

| 書き方 | 用途 |
| --- | --- |
| `module main` | ファイル先頭のモジュール名 |
| `fn inc(x: Int) -> Int { x + 1 }` | [関数の定義](../../guide/functions/) |
| `fn main() effects { Console } { ... }` | 端末に出力するエントリーポイント |
| `let x = 42` | [型を推論する束縛](../../guide/values/) |
| `let mut x: Int = 0` | 型を指定し、更新を許す束縛 |
| `fn len(local v: StrView) -> Int`、`let local w = v.trim()` | [外へ出ないことを検査する引数と束縛](../../guide/local-views/#local-で外へ出ないことを示す) |
| `xs.view(1, 3)`、`s.as_view()`、`Slice[T]`、`StrView` | [複写しない配列と文字列のビュー](../../guide/local-views/) |
| `pub const MAX: Int = 4 * 256` | [コンパイル時の定数](../../guide/values/#定数を宣言する) |
| `const PRIMES: Array[Int] = [2, 3, 5, 7]` | [配列の定数](../../guide/values/#配列の定数) |
| `struct Point { x: Int, y: Int }` | [構造体](../../guide/data/) |
| `Point { x, y }` | [フィールド名を省略して作る](../../guide/data/#フィールド名を省略して作る) |
| `struct Pixel(Int, Int)` / `struct Marker` | [タプル構造体とユニット構造体](../../guide/data/#タプル構造体とユニット構造体) |
| `import math.geometry.{Point, norm2}` | [名前を選んで読み込む](../../next/modules/#名前を選んで読み込む) |
| `pub import math.geometry.{Point, norm2}` | [選んだ名前を再公開する](../../next/modules/#選んだ名前を再公開する) |
| `newtype Ready = Unit` | [名前で区別する型](../../guide/typestate/) |
| `affine struct Token { id: Int }` | [一度だけ使える値](../../guide/typestate/) |
| `affine enum Slot[T] { Full(T), Vacant }` | [ハンドルを格納する列挙型](../../guide/typestate/#ハンドルを入れ物ごと渡す) |
| `linear struct Tx { id: Int }`、`linear enum` | [必ず 1 回消費する値](../../guide/typestate/#必ず消費する-linear-型stage-2)（Stage 2） |
| `affine newtype Nonce = String where self.len() > 0`、`linear newtype Token[T] = T`、`Oneshot[T]`、`MustConsume[T]` | [1 回限り・厳密 1 回消費の newtype と標準ワンショット型](../../guide/typestate/#affine-newtype--linear-newtype-と-oneshottstage-2)（Stage 2） |
| `fn run(local once f: fn() -> Int) -> Int` | [ちょうど 1 回呼ぶコールバック](../../guide/typestate/#コールバックと-use---の中で借用するstage-2)（Stage 2） |
| `let mut s = session`、`s = send(s)?` | [ループでハンドルを更新する](../../guide/typestate/#ループでハンドルを更新する) |
| `enum Color { Red, Green, Blue }` | 列挙型 |
| `enum Shape { Rect { w: F64, h: F64 }, Empty }` | [フィールドに名前を付けた列挙子](../../guide/match/#フィールドに名前を付けた列挙子) |
| `@derive(Eq, Hash, Ord, Default, Display)` | [標準トレイトの実装を生成する](../../next/traits/#標準トレイトと-derive) |
| `pub derive Label for T { ... }` | [独自の `derive` テンプレートを定義する](../../next/traits/#宣言からトレイトの実装を作る) |
| `@command(name = "app") struct Args { @arg(short = "n") n: Int }` | [構造体・列挙型から CLI 引数パーサーを宣言する](../../guide/cli-tools/)（`import std.cli as cli` して `await cli.parse[Args]()?`） |
| `generator fn squares(n: Int) -> Iterator[Int] { for i in 1..=n { yield i * i } }` | [値を 1 つずつ生成するジェネレーターと `yield`](../../guide/generator/) |
| `@test` | [テスト関数の指定](../../guide/contracts/) |
| `@test(cases = [(1, 2), (3, 4)], timeout_ms = 500, snapshot)` | [パラメーター化・タイムアウト・スナップショット](../../guide/contracts/#パラメーター化テスト) |
| `@describe("name") { ... }` | [テストのグループ](../../guide/contracts/#グループと前後処理) |
| `@before_each` / `@after_each` | [各テストの前後処理とフィクスチャ](../../guide/contracts/#グループと前後処理) |

文字列の `len()` は Unicode スカラー値の数、`byte_len()` は UTF-8 のバイト数です。[文字列処理と安全な整数演算](../../guide/text/)と [Edition 2026 の互換性](../compatibility/)も参照してください。

## 開発版の文法

| 書き方 | 用途 |
| --- | --- |
| `async fn f() effects { Async } {}` | [非同期関数を定義する](../../guide/async/) |
| `await Task.join(f(), g())` | 2つの処理の完了を待つ |
| `await Task.select(f(), g())` | [2つの非同期処理のうち先に完了した方を選ぶ](../../guide/concurrency/#複数の入力から1つ選ぶ)（即座に完了する枝が複数あれば引数順の先頭を選び、待機に入った枝どうしは先に完了した方が勝つ・[ADR 0462](https://github.com/ks250206/shiki-lang/blob/main/specification/0462-select-order.md)） |
| `let (a, b) = await Task.zip(f(), g())` | 型の異なる2つの処理の結果をタプルで受け取る |
| `await Task.all(xs, 4, fn(x) { f(x, k) })` | [配列の要素ごとの処理を最大4件ずつ並べて待つ](../../guide/concurrency/#件数が実行時に決まるタスクをまとめて待つ) |
| `theorem same(n: Nat): n == n by { rfl }` | [論理宣言と証明](../../guide/kernel/) |
| `Map.new().insert("本", 3)` | [キーと値を対応付ける](../../next/collections/) |
| `Set.new().insert(3)` | 集合を作る |
| `EnumSet.from_array([Perm.Read])`、`EnumMap { Read: "r", ... }` | [ユニット列挙型のビットセット集合と全列挙子マップ](../../next/collections/#列挙型の集合-enumset-と全列挙子マップ-enummap) |
| `Soa.new()`、`Soa.from_columns(P { x: xs, ... })`、`ps.x` | [構造体の配列をフィールドごとの列配列として保持する `Soa[T]`](../../next/collections/#構造体の配列を列ごとに持つ)（[API リファレンス](../std/builtin/Soa/)） |
| `for i in 0..<n { ... }` | 0 から `n` の手前まで繰り返す |
| `1..=5` | 1 から 5 を含む整数の範囲 |
| `'a'..='e'`、`0u8..<10u8` | 文字と固定幅整数の範囲 |
| `xs[1..<3]`、`s[0..=2]` | [配列と文字列を範囲で取り出す](../../next/arrays/#範囲で取り出す) |
| `xs[1..]`、`xs[..<2]`、`xs[..=2]` | [片方の端を省いて取り出す](../../next/arrays/#範囲で取り出す) |
| `[0, ..xs, 3]` | [配列を展開してつなぐ](../../next/arrays/#配列を展開してつなぐ) |
| `(a, b) = (b, a)`、`(xs[i], xs[j]) = (xs[j], xs[i])` | [値を同時に入れ替える](../../next/arrays/#値を同時に入れ替える) |
| `if let Some(x) = o && x > 0 { ... }` | [パターンに条件を続ける](../../guide/match/#一つのパターンに注目する) |
| `if let Some(x) = a && let Some(y) = b { ... }` | [複数のパターンを続ける](../../guide/match/#一つのパターンに注目する) |
| `import math.geometry as geo` | [別ファイルを読み込む](../../next/modules/) |
| `fn f(path: String) { path.len() }` | [引数や変数でモジュールの別名を隠す](../../next/modules/#別名で読み込む) |
| `pub fn square(n: Int) -> Int { n * n }` | 関数を公開する |
| `struct Box[T] { value: T }` | [総称データ型](../../next/generic-data/) |
| `let (x, y) = (1, true)` | タプルの分解 |
| `break`、`continue` | ループの終了と次の反復 |
| `await Fs.read_text(path)?` | [権限付きファイル操作](../../guide/files/)（`(await f())?` と同じ） |
| `let (v, g) = p.value_and_grad(loss)?` | [値と勾配を一度に求める](../../guide/autodiff/) |
| `let x = a.least_squares(b)?` | [観測値に最もよく合う係数を求める](../../guide/linear/) |
| `let bins = samples.fft()?` | [単位を保ったまま周波数に分解する](../../guide/fft/) |
| `let rows: Array[Row] = Csv.decode(text)?` | [CSV と JSON の型付き変換](../../guide/data-exchange/) |
| `let row: Row = Csv.decode_record(reader.header, cells, reader.options)?` | [CSV を 1 行ずつ読む](../../guide/data-exchange/) |
| `fn id[T](x: T) -> T { x }` | [型パラメータを持つ関数](../../next/functions/) |
| `id[Int](3)` | 関数の型引数を明示する |
| `pair[Int, String]`、`b.map[String](f)`、`Pair[U8, String].of(1, "a")`、`xs.iter().map[String](f)` | [関数の値・メソッド・関連関数・標準のメソッドの型引数を明示する](../../next/functions/#呼び出すときに型を指定する) |
| `Batch.try_from[Int]([1, 2])` | [総称型の不変条件を確かめる](../../guide/checked-records/) |
| `@bitfield(U16Be, msb0) struct F { @bits(4) x: U8, ... }` | [ビットの配置を宣言する](../../guide/bitfields/) |
| `@packet struct H { len: U16Be, ... }`、`H.from_bytes(bytes)` | [固定長のバイト列と変換する](../../guide/bitfields/#パケットを読み書きする) |
| `fn(x: Int) { x * 2 }` | クロージャを作る |
| `fn add((a, b): (Int, Int)) -> Int { a + b }` | [引数をパターンで受け取る](../../guide/functions/#引数をパターンで受け取る) |
| `fn main() { fn helper() { ... } ... }` | [関数の中で関数を宣言する](../../guide/functions/#関数の中で関数を宣言する) |
| `xs.iter().find(p)` | [条件を満たす最初の値を探す](../../next/iterator-search/) |
| `xs.iter().try_fold(0, f)` | [最初のエラーで集約を止める](../../next/iterator-search/) |
| `xs.iter().take(2).collect()` | [配列の先頭から最大2つの要素を集める](../../next/arrays/) |
| `trait Area { fn area(self: Self) -> Int }` | [必要なメソッドを宣言する](../../next/traits/) |
| `impl Area for Rect { ... }` | トレイトを実装する |
| `impl[T] Box[T] { ... }` | 総称型にメソッドを定義する |
| `impl Point[F64] { ... }` | 特定の型引数の総称型にだけメソッドを定義する |
| `fn show[T: Named + Counted](x: T) { ... }` | 複数のトレイトを要求する |
| `impl Rect { ... }` | 型固有のメソッドを定義する |
| `impl P { fn new(x: Int) -> P { ... } }`、`P.new(1)` | [関連関数で値を作る](../../next/traits/#関連関数で値を作る) |
| `trait Greeter: Named { ... }` | [親トレイトを要求する](../../next/traits/#親トレイトを要求する) |
| `fn map[U](self: Self, f: fn(T) -> U) -> Box[U]` | [メソッドに型引数を付ける](../../next/traits/#メソッドに型引数を付ける) |
| `struct Sorted[T: Ord] { items: Array[T] }` | [構造体の型引数に制約を付ける](../../next/traits/#構造体の型引数に制約を付ける) |
| `impl From[Int] for Meters { ... }` | [型引数を持つトレイトを実装する](../../next/traits/#変換解析反復) |
| `trait Conv[T] { ... }`、`impl Conv[String] for P`、`X: Conv[String]` | [型引数を持つトレイトを宣言する](../../next/traits/#型引数を持つトレイト) |
| `trait Holder[T: Eq] { ... }`、`fn map[U: Clone](self: Self, x: U) -> U` | [トレイトとメソッドの型引数に制約を付ける](../../next/traits/#トレイトとメソッドの型引数に制約を付ける) |
| `impl Display for Box[Int] { ... }` | [型引数ごとにトレイトを実装する](../../next/traits/#型引数ごとにトレイトを実装する) |
| `Named.name(x)`、`Conv[Int].conv(p)` | [トレイトを指定してメソッドを呼ぶ](../../next/traits/#同名のメソッド) |
| `impl Mul[Vec2] for F64 { type Output = Vec2 ... }` | [演算子を定義する](../../next/traits/#演算子を定義する) |
| `"42".parse[Int]()` / `T.default()` | [文字列の解析と既定値](../../next/traits/#標準トレイトと-derive) |
| `fn measure[T: Area](x: T) -> Int { x.area() }` | 型パラメータに制約を付ける |
| `let xs: Array[dyn Area] = [Rect { ... }, Square { ... }]` | [異なる型の値を 1 つの配列にまとめる](../../next/traits/#異なる型を-1-つの配列にまとめる) |

## 式と制御

| 書き方 | 用途 |
| --- | --- |
| `{ let a = 3; a * a }` | [値を返すブロック](../../guide/expressions/) |
| `if ok { 1 } else { 0 }` | 条件によって値を選ぶ |
| `while i < 10 { i += 1 }` | 繰り返す |
| `if let Some(n) = x { ... }` | 一致したときだけ分岐する |
| `while let Some(n) = xs.get(i) { ... }` | 一致する間だけ繰り返す |
| 行頭の `.with_body(b)`、`.len()` | [前の行の式にメソッドの呼び出しやフィールドの参照を続ける](../../guide/expressions/) |
| `Some(x) => yield x,` | [`match` の腕で値を渡す](../../guide/generator/#途中で列を終える) |
| `let n = loop { ... break value }` | [ループの終了時に値を返す](../../guide/match/) |
| `2 ** 3` | べき乗を求める |
| `~x`、`x.count_ones()` | [ビットを反転する、数える](../../guide/values/#ビットを操作する) |
| `let b: U8 = 200` | [幅を指定した整数にリテラルを書く](../../guide/values/#整数の幅と範囲を選ぶ) |
| `match x { Some(n) => n, None => 0 }` | [パターンで分岐する](../../guide/match/) |
| `n if n > 0 => n` | 分岐にガードを付ける |
| `A \| B => ...`、`Some(1 \| 2)` | [複数のパターンをまとめる](../../guide/match/#複数のパターンをまとめる) |
| `let Some(v) = x else { return }` | [一致しなければ抜ける](../../guide/match/#一致しなければ抜ける) |
| `P { x, y: 0, .. }`、`1..=9`、`'a'..='z'`、`[first, ..rest]`、`n @ 1..=9` | [構造体・範囲・配列のパターン](../../guide/match/#構造体範囲配列のパターン) |
| `let (mut a, mut b) = (1, 2)` | 書き換えられる複製として束縛する |
| `'outer: for ...`、`break 'outer`、`continue 'outer` | [外側のループを抜ける](../../guide/match/#外側のループを抜ける) |
| `xs.iter().map(fn(x) { x * 2 })` | [引数の型を省略したクロージャー](../../guide/functions/#引数の型を省略したクロージャー) |
| `"""..."""`、`r"C:\dir"`、`r#"a "b""#` | [複数行の文字列と生文字列](../../guide/text/#複数行の文字列と生文字列) |
| `return x` | 関数から早く戻る |
| `x \|> f(a)`、`x \|> f(a, _, b)` | `f(x, a)` / `f(a, x, b)` を呼ぶ |
| `.Variant`、`user?.profile?.name ?? "guest"` | [暗黙ドット・オプショナルチェーン・null 合体](../../guide/expressions/#暗黙ドットオプショナルチェーンnull-合体) |
| `0 <= i < n`、`c in 'a'..='z'`、`x in xs` | [比較の連鎖と `in` 演算子](../../guide/expressions/#比較の連鎖と-in-演算子) |
| `s is .Running(_)`、`"Bearer " .. token` | [`is` 式と文字列プレフィックスパターン](../../guide/match/#is-式と文字列プレフィックスパターン) |
| `errdefer { ... }`、`use x <- f(arg)` | [失敗時クリーンアップと `use` 式](../../guide/errors/#失敗時のみ実行する-errdefer-と-use-式) |
| `comptime { pure_fn(N) }` | [純粋関数のコンパイル時実行](../../guide/comptime/#純粋なユーザー関数をコンパイル時に呼ぶ) |
| `Point { x: 1, y: 2 }`、`p.x` | 構造体を作る、フィールドを読む |
| `p.x = 3`、`s.points[i].y += 1` | [`let mut` の変数のフィールドや要素を書き換える](../../guide/data/#フィールドを書き換える) |
| `Point { y: 0, ..p }` | [一部のフィールドだけ変えた値を作る](../../guide/data/#一部のフィールドだけ変えた値を作る) |

条件や `match` の対象に構造体リテラルを書くときは丸括弧で囲みます。[演算子の優先順位](../../guide/expressions/#演算子の優先順位)も参照してください。

## 失敗と契約

| 書き方 | 用途 |
| --- | --- |
| `Option[T]` | `Some(value)` または `None` |
| `Result[T, E]` | `Ok(value)` または `Err(error)` |
| `?name` | [式に必要な型を調べる](../../guide/assist/) |
| `value?` | [欠損や失敗を呼び出し元に伝える](../../guide/errors/) |
| `impl From[String] for AppError { ... }` | [`?` でエラー型を変換する](../../guide/errors/#エラー型を-from-で変換する) |
| `@test fn t() -> Result[Unit, E] { ...? ... }` | [テストの中で `?` を使う](../../guide/contracts/#実行例をテストにする) |
| `requires x > 0` | 引数の条件を検査する |
| `ensures result >= 0` | 戻り値の条件を検査する |
| `assert condition` | 実行中に条件を検査する |
| `ghost fn sum_to(n: Int) -> Int` | [仕様だけで使う関数を定義する](../../guide/proof/) |
| `lemma fn append_nil(xs: List)` | [補題を帰納法で証明して使う](../../guide/proof/) |
| `@no_alloc fn dot(a: Array[F64], b: Array[F64]) -> F64` | [ヒープに割り当てないことを検査する](../../guide/no-alloc/) |

[設計仕様書](https://github.com/ks250206/shiki-lang/blob/main/SPECIFICATION.md) には将来の機能も含まれます。利用可能な機能は [CLI](../../reference/cli/) の `shiki doctor` で確認してください。
