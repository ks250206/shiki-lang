# ADR 0278 — Shiki で構文解析と整形を検証する

- **状態** 実装中
- **日付** 2026-12-19
- **対象** [#492](https://github.com/ks250206/shiki-lang/issues/492)、Epic #455 Phase 5.1。字句解析は ADR 0259 を使う。

## 比較の境界

Rust の `parse_syntax` は `module_info` と同様に `inspect = true` で
`file_body` を呼び、CST を保持する。既存の `parse`、リンク、実行経路は変更しない。
この Program は未解決の参照を含み得る。実行や型検査には使わない。
`parse_recovering` には別の比較入口が必要になる。診断収集中の Rust 版は
`constant::evaluate_best_effort` と代入を試みる場合があるためである。

Shiki の `parser.parse_syntax` は成功時に `ast.Tree` を返す。
`parse_recovering` は診断と木を一緒に返す。どちらも定数式を実行しない。
#494 の評価器には構文解析成功後、元のトークン列と式の区間を渡す。
定数の依存解決、comptime の評価、インスタンス生成は整形経路に入れない。

## 表現と回復

- `Tree.input` は trivia、改行、コメント、EOF を含む字句解析結果を保持する。
  `Node` は後順に並ぶ。CST の `kind start end` は次の有効トークン直前までの
  UTF-8 バイト半開区間である。入れ子は区間の包含と後順で表す。
- `parse` は CST に続いて `--` と式の `tag [name/op] start span_end` を出す。
  式の末尾は trivia を除く。例えば `a+b*c` は変数3個、`Binary *`、
  `Binary +` の順になる。リテラルの綴りは元の区間にある。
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
トップレベル宣言の種類・範囲と整形結果を比較する。整形で変化した入力は再整形し、
Rust の関数・メソッド本体について整形前後の式の種類、演算子、ブロック構造を比較する。
Pratt 式の AST、回復を含む CST 全ノードと診断、整形時の診断は個別の例で直接比較する。

この段階では宣言内部の網羅的な AST 一致を保証しない。特に trait/impl、
効果、契約、クロージャ、マクロの内部構造、derive/layout の合成ノードと
糖衣構文の展開には追加実装が必要である。入れ子のエラー伝播や複数の区切り記号が
欠けた場合も Rust 版と差があり得る。通常の CLI の構文検査は引き続き Rust 版が担う。

## 再現

```sh
cargo build -p shiki-cli --bin shiki
./target/debug/shiki fmt --check compiler
./target/debug/shiki check compiler/main.shiki
./target/debug/shiki test compiler
./target/debug/shiki run compiler/main.shiki --stdin -- parse < examples/hello.shiki
printf 'fn f(){let x = ; 2}' | ./target/debug/shiki run compiler/main.shiki --stdin -- recover
./target/debug/shiki run compiler/main.shiki --stdin -- fmt < examples/hello.shiki
cargo test -p shiki-cli --test selfhost_lexer --test selfhost_ir --test selfhost_parser
```
