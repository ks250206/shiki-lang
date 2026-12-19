# ADR 0278 — Shiki で構文解析と整形を検証する

- **状態** 承認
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
比較時点は `file_body` の直後で、`expand_generic_traits` による実体化より前とする。
Shiki の `parser.parse_syntax` は成功時に `ast.Program` を返す。
`Program.arena` の添字で式、文、パターン、型注釈を参照する。子は親より前に置く。
マクロ呼び出しと `comptime` は専用の式として残す。`parse_tree` は整形用で、
`parse_recovering` は失敗した箇所も含む木と診断を保持する。

## 表現と回復

- `Tree.input` は trivia、改行、コメント、EOF を含む字句解析結果を保持する。
  `Node` は後順に並ぶ。CST の `kind start end` は次の有効トークン直前までの
  UTF-8 バイト半開区間である。入れ子は区間の包含と後順で表す。
- `parse` は CST に続いて区切り行 `--` と `ast.describe_program` の出力を返す。
  通常の CLI は引き続き Rust 版を使う。
- `is` は真偽値を返す match、`let ... else` は残りの文を成功側に移した match
  に変換する。構造体フィールドの既定値は `R@default$field` の本体に置く。
  `derive.shiki` は比較、既定値、newtype の実装を生成する。
  `layout.shiki` はビットフィールドとパケットの変換関数および合成範囲を生成する。
- `recover` は宣言境界や文境界まで読み飛ばした区間を Error とし、
  `! code start end message` を付ける。同じ範囲の診断は先頭を残す。
  メッセージには字句解析器の escape を使う。

## 正規化した Program の交換形式

Rust の差分テストと Shiki の `describe_program` が独立に同じ行形式のデータを作る。
各行は UTF-8 で、項目の区切りは半角空白、行末は LF とする。順序は次のとおり。

1. モジュール名、合成範囲と生成元、属性と引数、import と選択した名前。
2. 型別名、構造体、列挙型、トレイト、効果、定数、証明、マクロ、関数、impl。
   名前は `種別 名前 start end` を基本とし、型引数は角括弧で再帰的に表す。
   型パラメータと引数は宣言順、`local` は 0 始まりの引数番号で示す。
   効果はラベルをソートし、`|` の右に行変数を置く。省略した戻り型は `-` とする。
3. 関数、impl メソッド、トレイト既定実装の順に `body`、型制約と関連型の等式、
   requires、ensures、decreases、本体を出す。各式は子を先に出し、親の行の末尾に
   `start end` を置く。可変長の子は個数またはフィールド名列で表す。
   `Pat` はパターン、`Stmt` は文、`annotation` は型注釈、`arm` はガードと
   暗黙の分岐および let-else の有無を示す。リテラルは字句解析器と同じ形式にする。
4. #494 用に `macro-call` と `comptime` の未評価範囲、`macro-body` と
   `init` の式を出す。Rust が保持する Call と Block に合わせて本体を比較し、
   Shiki の専用ノードは評価せずに残す。

実ソースの範囲は UTF-8 バイト半開区間で、末尾の trivia を含めない。
合成ノードは元の宣言の範囲または予約領域の位置を使う。アリーナの添字や
メモリ上の共有関係には依存しない。CST は Program を含めて全ノードの種別と範囲を後順で照合する。

## 整形の不変条件

BOM を除き、既存の文を区切る改行を維持し、括弧を開いた行からの相対位置で
インデントする。コメントも比較対象に含める。`(await f())?` の括弧除去を
先に判定し、残ったトークンと再字句解析結果の綴りが違えば SHK-F001 を返す。
出力が入力と異なる場合は構文検査も繰り返す。

## 検証範囲

`selfhost_parser` は `compiler/`、`examples/`、`tests/conformance/`
内の全 .shiki ファイルを再帰的に列挙し、正規化した Program と整形結果をバイト単位で比較する。
空入力、BOM・CRLF と日本語、演算子、ガード、文字列とスライスに加え、属性や可視性、ローカル宣言も検査する。
全入力で再整形の冪等性と、Rust で整形前後に再解析した AST の一致を検査する。
後者は位置、CST、ソースマップを除き、未評価の入力と生成した本体を含む。

バッチ内の各出力には Unicode スカラー値の個数を前置し、ソース中の文字列と区切りの衝突を防ぐ。
式の個別検査は原文と整形後を使う。回復の検査は正常系も含めて
CST の全ノード、Error の範囲、診断の順序と内容、整形時の診断を比較する。
複数宣言・複数文でのエラー、入れ子の閉じ忘れ、match、impl、trait、型引数、
クロージャ、パターン、契約、入れ子の深さ制限を含む。未解決マクロも単独で確認する。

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
