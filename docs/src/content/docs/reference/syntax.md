---
title: 文法早見表
description: 型、宣言、式、制御フロー、パターンの記法を一覧で確認します。
---

## 宣言と束縛

| 書き方 | 用途 |
| --- | --- |
| `module main` | ファイル先頭のモジュール名 |
| `fn inc(x: Int) -> Int { x + 1 }` | [関数の定義](/guide/functions/) |
| `fn main() effects { Console } { ... }` | 端末に出力するエントリーポイント |
| `let x = 42` | [型を推論する束縛](/guide/values/) |
| `let mut x: Int = 0` | 型を指定し、更新を許す束縛 |
| `struct Point { x: Int, y: Int }` | [構造体](/guide/data/) |
| `enum Color { Red, Green, Blue }` | 列挙型 |
| `@test` | [テスト関数の指定](/guide/contracts/) |

現在は1ファイル単位で検査します。`module` と `pub` は構文として認識しますが、ファイル間の `import` は未対応です。トップレベルの実行文は関数に移してください。

## 式と制御

| 書き方 | 用途 |
| --- | --- |
| `{ let a = 3; a * a }` | [値を返すブロック](/guide/expressions/) |
| `if ok { 1 } else { 0 }` | 条件によって値を選ぶ |
| `while i < 10 { i += 1 }` | 繰り返す |
| `match x { Some(n) => n, None => 0 }` | [パターンで分岐する](/guide/match/) |
| `n if n > 0 => n` | 分岐にガードを付ける |
| `return x` | 関数から早く戻る |
| `x \|> f(a)` | `f(x, a)` を呼ぶ |
| `Point { x: 1, y: 2 }`、`p.x` | 構造体を作る、フィールドを読む |

条件や `match` の対象に構造体リテラルを書くときは丸括弧で囲みます。[演算子の優先順位](/guide/expressions/#演算子の優先順位)も参照してください。

## 失敗と契約

| 書き方 | 用途 |
| --- | --- |
| `Option[T]` | `Some(value)` または `None` |
| `Result[T, E]` | `Ok(value)` または `Err(error)` |
| `value?` | [欠損や失敗を呼び出し元に伝える](/guide/errors/) |
| `requires x > 0` | 引数の条件を検査する |
| `ensures result >= 0` | 戻り値の条件を検査する |
| `assert condition` | 実行中に条件を検査する |

[設計仕様書](https://github.com/ks250206/shiki-lang/blob/main/SPECIFICATION.md) には将来の機能も含まれます。利用可能な機能は [CLI](/reference/cli/) の `shiki doctor` で確認してください。
