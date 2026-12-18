# ADR 0278 — Shiki で構文解析と整形を検証する

- **状態** 実装中
- **日付** 2026-12-19
- **対象** [#492](https://github.com/ks250206/shiki-lang/issues/492)、Epic #455 Phase 5.1。字句解析は ADR 0259 を使う。

## 比較の境界

Rust の `parse_syntax` と `parse_syntax_recovering` は同じ構文解析器を使う。
前者は Program、後者は CST と診断を返す。どちらもマクロを展開せず、定数式や
`comptime` ブロックを評価しない。通常の `parse` と `parse_recovering` は従来の
経路を通る。特に後者は回復時に定数式の評価を試みる場合がある。

#494 が入力として使う式は Rust の `Program.syntax` に保存する。マクロ定義は
シグネチャと本体、定数は名前と初期化式、マクロ呼び出しと `comptime` は
元の式の範囲を保持する。検査用の `Const.value` は仮の Unit であり実行に使えない。
Shiki の `parser.parse_syntax` は成功時に `ast.Program` を返す。
`Program.arena` の添字で式、文、パターン、型注釈を参照する。子は親より前に置く。
マクロ呼び出しと `comptime` は専用の式として残す。`parse_tree` は整形用で、
`parse_recovering` は失敗した箇所も含む木と診断を保持する。

## 表現と回復

- `Tree.input` は trivia、改行、コメント、EOF を含む字句解析結果を保持する。
  `Node` は後順に並ぶ。CST の `kind start end` は次の有効トークン直前までの
  UTF-8 バイト半開区間である。入れ子は区間の包含と後順で表す。
- `parse` は CST に続いて `--`、関数と合成メソッドの情報、宣言、式を出す。
  式の行は `index kind start end children` で、末尾の trivia を含めない。
  リテラルは字句解析器の復号済み表現を使う。宣言の表示には Shiki の構造体の
  表示形式を使っており、Rust と共有する固定の交換形式は未確定である。
- `is` は真偽値を返す match、`let ... else` は残りの文を成功側に移した match
  に変換する。構造体フィールドの既定値は `R@default$field` の本体に置く。
  `derive.shiki` は比較、既定値の実装を生成する。
- `recover` は宣言境界や文境界まで読み飛ばした区間を Error とし、
  `! code start end message` を付ける。同じ範囲の診断は先頭を残す。
  メッセージには字句解析器の escape を使う。

## 整形の不変条件

BOM を除き、既存の文を区切る改行を維持し、括弧を開いた行からの相対位置で
インデントする。コメントも比較対象に含める。`(await f())?` の括弧除去を
先に判定し、残ったトークンと再字句解析結果の綴りが違えば SHK-F001 を返す。
出力が入力と異なる場合は構文検査も繰り返す。

## 検証範囲と残作業

`selfhost_parser` は examples、tests/conformance、compiler の全 Shiki ファイルで
トップレベル宣言の種類・範囲、関数名と型変数の範囲、引数の個数と local の位置、
async、derive のインターフェースとメソッド名、整形結果を比較する。整形で変化した入力は再整形し、
Rust の関数・メソッド本体について整形前後の式の種類、演算子、ブロック構造を比較する。
Pratt 式の AST、回復を含む CST 全ノードと診断、整形時の診断は個別の例で直接比較する。

この段階では宣言内部の網羅的な AST 一致を保証しない。特に trait/impl、
効果、契約、クロージャ、マクロの内部構造、derive/layout の合成ノードと
糖衣構文の展開には追加実装が必要である。入れ子のエラー伝播や複数の区切り記号が
欠けた場合も Rust 版と差があり得る。通常の CLI の構文検査は引き続き Rust 版が担う。

## 再現

```sh
cargo test -p shiki-syntax --test inspect
cargo build -p shiki-cli --bin shiki
./target/debug/shiki fmt --check compiler
./target/debug/shiki check compiler/main.shiki
./target/debug/shiki test compiler
./target/debug/shiki run compiler/main.shiki --stdin -- parse < examples/hello.shiki
printf 'fn f(){let x = ; 2}' | ./target/debug/shiki run compiler/main.shiki --stdin -- recover
./target/debug/shiki run compiler/main.shiki --stdin -- fmt < examples/hello.shiki
cargo test -p shiki-cli --test selfhost_lexer --test selfhost_ir --test selfhost_parser
```
