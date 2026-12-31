# Shiki（式）言語仕様書 / Language Specification

> Express. Compose. Compute. Prove.
>
> A language for science, engineering, and verified intelligence.

- 文書バージョン: 0.1.0-draft
- 状態: 設計仕様ドラフト（2026-12-09）。[参照実装の対応状況](capabilities.json)・[実装上の選択](specification/0001-interpreter.md) は別途管理。
- 対象: Shiki の言語、処理系、標準ライブラリ、公式ツール、相互運用、適合性試験
- リポジトリ: ks250206/shiki-lang

本書はこれまでの設計合意を統合し、未確定の詳細に実装開始用の既定案を与える。本文の MUST / SHALL は当該機能を提供する版における規範要件、SHOULD は推奨、MAY は任意、TBD は未確定を表す。本書の `shiki` コード例は、参照実装の型検査を通ることを試験（`crates/shiki-interpreter/tests/guide.rs` の `specification_examples`）で確かめている。未実装の設計は例ではなく本文で将来の案として述べる。v0.1 から全機能を要求するものではない。実装状況は別途 capability manifest で公表し、未実装機能を成功したかのように扱わない。

### Edition 2026

v1.0 リリース候補の移植可能なコアには [規範文法と意味論](specification/edition-2026.md) と [標準 API の型一覧](specification/edition-2026.json) を適用する。本文の設計案と実装に差がある場合、対象範囲ではこの規定を優先する。[互換性方針とリリース条件](specification/0013-compatibility.md) に従い、[公開試験報告](https://ks250206.github.io/shiki-lang/reference/compatibility/) で検査したリビジョンを確認できる。[RC1 の検証手順と対象環境](specification/0014-release-candidate.md) も参照。

## 目次

1. [目的・原則](#1-目的原則)
2. [ソースと構文](#2-ソースと構文)
3. [型システム](#3-型システム)
4. [関数・データ・モジュール](#4-関数データモジュール)
5. [実行意味論とメモリ](#5-実行意味論とメモリ)
6. [エラー・副作用・並行性](#6-エラー副作用並行性)
7. [形式検証](#7-形式検証)
8. [数値・科学・データ](#8-数値科学データ)
9. [標準ライブラリとAI](#9-標準ライブラリとai)
10. [コンパイラ・ランタイム・ABI](#10-コンパイラランタイムabi)
11. [公式ツールとノートブック](#11-公式ツールとノートブック)
12. [パッケージと配布](#12-パッケージと配布)
13. [品質・セキュリティ・適合性](#13-品質セキュリティ適合性)
14. [実装計画と受入条件](#14-実装計画と受入条件)
15. [保留事項](#15-保留事項)
16. [統合例](#16-統合例)

## 1. 目的・原則

Shiki は、MoonBit に着想を得た静的型付き・式指向の汎用言語に、Lean 4 / Dafny に着想を得た仕様記述・形式検証、科学技術計算、AI エージェント向けの開発環境を統合する。物質や数学的構造を表現することから、実験装置、Web アプリケーション、分散システムを構築することまでを一つの言語で扱う。

| 柱 | 要件 |
| --- | --- |
| Type Native | 強い静的型付け、局所型推論、ADT、合成、網羅性検査 |
| Proof Native | 契約、型不変条件、停止性、SMT、自動・対話的証明 |
| AI Native | 機械可読診断、型付き Hole、検証可能な修正、型付き LLM 入出力 |
| Science Native | 数値型、単位、行列・テンソル、データ処理、GPU |
| Wasm Native | ポータブルな実行、サンドボックス、WIT による相互運用 |

非目標: Python の構文互換、C++ の機能完全互換、Rust の所有権注釈の強制、Lean の全機能を初版から再実装すること、すべてのプログラムの自動証明、全プラットフォームの完全な API 同一性。AI 出力や統計的な予測を証明と同一視しない。

設計上の優先順位は、健全な意味論 > 明瞭さ > 互換性 > 性能最適化。機能の別名・暗黙変換・特殊構文を無制限に増やさない。一般的な利用では GC を意識せず、純粋な関数を基本にする。性能上必要な領域に限りメモリ配置、局所可変性、アフィン型等を提供する。

名称: Shiki（式）、CLI: `shiki`、拡張子: `.shiki`、マニフェスト: `shiki.toml`、ロック: `shiki.lock`、標準名前空間: `std`（配布パッケージ名 `shiki.std`）、Shiki Compiler / Kernel / Runtime / Notebook / Hub。既存の同名シンタックスハイライターとは無関係。公開前の商標・レジストリ名の調査は TBD。

## 2. ソースと構文

### 2.1 字句規則

- UTF-8、改行 LF を正規化。BOM は読み込み時に許容して出力しない。識別子は Unicode XID_Start / XID_Continue と underscore、NFC 正規化。異種スクリプトや紛らわしい文字を lint。予約語は ASCII 小文字で区別する。
- コメント: `//` 行コメント、`/* ... */` 入れ子可能、`///` ドキュメント。文字列中ではコメント開始を認識しない。
- 文の区切り: 括弧外の改行または semicolon。行が文法的に継続を要求する場合は改行を無視する。後置呼び出し等の改行曖昧性を避けるため、formatter が正規形を生成する。ブロック末尾のセミコロンなし式が値。セミコロン付き式は Unit を返す。効果を持たない式（`xs.push(1)`、`a + b`、純粋な関数の呼び出しなど）を文として値を捨てると `SHK-T015` で、`Unit` を返す呼び出し、効果を持つ呼び出し、宣言済みの関数とメソッドの呼び出しは対象外（[ADR 0122](specification/0122-discarded-values.md)）。エフェクト付き呼び出しやユーザー定義関数の `Result` 戻り値を文として無言破棄すると、Stage 2 が lint 警告 `SHK-W011`（`unused_result`）を発出する（`let _ = ...`・`?`・束縛・`match` で解消、[ADR 0401](specification/0401-affine-invariant-local-borrow-result-lint.md)）。
- リテラル: 10/2/8/16 進整数、桁区切り underscore、指数付き浮動小数点、型サフィックス（例 `42i64`, `1.0f32`, `1.0bf16`）、bool、UTF-8 String、Unicode scalar Char、Byte、raw string、バイト列。デフォルト整数 Int、浮動 F64（文脈型がある場合はその型）。範囲外リテラルはエラー。
- 文字列: ダブルクォート、一般的なエスケープ、`\u{...}`。Char はシングルクォート。`"""..."""` は改行を含められる複数行文字列で、開始直後の改行、終わりの `"""` だけの行、共通の字下げを除く。`r"..."`、`r#"..."#`（`#` は 0〜255 個）はエスケープを処理しない生文字列で、`r"""..."""` は複数行の生文字列（[ADR 0099](specification/0099-syntax-completion.md)）。文字列補間 `f"{expr}"` の各式は左から一度ずつ評価し、表示形式を指定できる。波括弧は `{{` と `}}` で表す（[ADR 0318](specification/0318-string-interpolation.md)）。書式は基数、または幅・桁区切り `,`・精度をこの順に並べたもの（`{x:>12,.2}`、[ADR 0359](specification/0359-practical-syntax-and-stdlib-additions.md)）。
- ラベル: `'名前` は `for`・`while`・`loop` に付けるラベルで、`'a'` のように 1 文字の後に `'` が続く場合は Char。
- 可視性: private が既定、`pub` を明示。トップレベル実行文は Notebook / REPL に限定。
- 識別子規約: 型・コンストラクタ UpperCamelCase、値・モジュール snake_case（lint で検査）。

### 2.2 コア文法（簡略 EBNF）

以下は実装に先立つ構文の主要部分。角括弧は型引数として使用し、式内の添字と区別する。完全な字句規則、パターン文法、属性、量化式、改行の扱いは parser grammar と適合性テストで精密化する。これは完全な形式文法ではない。

~~~ebnf
program       = [ module_decl ], { import_decl | declaration | sep } ;
module_decl   = "module", path, sep ;
import_decl   = "import", path, ( [ "as", ident ] | ".", name_list ), sep
              | "pub", "import", path, ".", name_list, sep ;   (* 再公開 *)
name_list     = "{", ident, { ",", ident }, [ "," ], "}" ;
path          = ident, { ".", ident } ;
declaration   = { attribute }, [ "pub" ],
                ( fn_decl | struct_decl | enum_decl | type_decl
                | trait_decl | impl_decl | const_decl | theorem_decl
                | effect_decl ) ;
attribute     = "@", ident, [ "(", args, ")" ] ;
fn_decl       = [ "async" | "ghost" | "lemma" ], "fn", ident, [ generics ],
                "(", [ params ], ")", [ "->", type ],
                [ effect_clause ], { contract }, ( block | sep ) ;
generics      = "[", generic, { ",", generic }, "]" ;
generic       = ident, [ ":", type ] ;
params        = param, { ",", param }, [ "," ] ;
param         = [ "local" ], ( ident | single_pattern ), ":", type, [ "=", expr ] ;   (* local は文脈キーワード *)
effect_clause = "effects", effect_row ;
effect_row    = "{", [ effect_list | [ effect_list ], "|", ident ], "}" ;   (* { | e } は行変数だけ *)
effect_list   = effect, { ",", effect }, [ "," ] ;
effect        = path, [ "[", type, { ",", type }, "]" ] ;
effect_decl   = "effect", ident, [ generics ], "(", [ params ], ")", [ "->", type ], sep
              | "effect", ident, [ generics ], "{", operation, { sep, operation }, [ sep ], "}"
              | "effect", "group", ident, [ generics ], "=", "{", effect_list, "}" ;   (* 静的別名 *)
operation     = "fn", ident, "(", [ params ], ")", [ "->", type ] ;   (* 本体・エフェクト・契約・既定値は書けない *)
contract      = ( "requires" | "ensures" | "decreases" ), expr, sep
              | "modifies", path, { ",", path }, sep ;
struct_decl   = "struct", ident, [ generics ],
                ( "{", { field | invariant | sep }, "}"
                | "(", type, { ",", type }, ")" | sep ) ;
field         = [ "pub" ], ident, ":", type, sep ;
invariant     = "invariant", expr, sep ;
enum_decl     = "enum", ident, [ generics ], "{", { variant, sep }, "}" ;
variant       = ident, [ "(", type, { ",", type }, ")"
                       | "{", [ ident, ":", type, { sep, ident, ":", type } ], "}" ] ;
type_decl     = "type", ident, [ generics ], "=", type, sep
              | [ "affine" | "linear" ], "newtype", ident, [ generics ], "=", type,
                [ "where", expr ], sep ;
trait_decl    = "trait", ident, [ generics ], [ ":", path, { "+", path } ],
                "{", { declaration }, "}" ;
impl_decl     = "impl", [ generics ], type, [ "for", type ],
                "{", { declaration }, "}" ;
const_decl    = "const", ident, ":", type, "=", expr, sep ;
theorem_decl  = ( "theorem" | "lemma" ), ident, [ generics ],
                "(", [ params ], ")", ":", expr, "by", proof_block ;
type          = path, [ "[", type_arg, { ",", type_arg }, "]" ]
              | "(", [ type, { ",", type } ], ")"
              | [ "async" ], "fn", "(", [ type, { ",", type } ], ")", "->", type,
                [ effect_clause ]   (* async は引数の型だけ *)
              | "dyn", path, [ "[", type, { ",", type }, "]" ], { "+", ( "Send" | "Sync" ) } ;
type_arg      = type | const_expr ;
block         = "{", { statement, sep }, [ expr ], "}" ;
statement     = "let", [ "mut" ], pattern, [ ":", type ], "=", expr
              | "let", "local", [ "mut" ], ident, [ ":", type ], "=", expr
              | "let", pattern, "=", expr, "else", block
              | "ghost", "let", ident, "=", expr
              | "assert", expr | fn_decl | const_decl | assignment | expr ;
assignment    = place, ( "=" | "+=" | "-=" | "*=" | "/=" | "%=" | ".=" ), expr
              | "(", place, ",", place, { ",", place }, [ "," ], ")", "=", expr ;
place         = ident, { ".", ( ident | integer_literal ) | "[", expr, "]" } ;
                (* .= の右辺はメソッド呼び出しで始まる *)
expr          = prefix_expr, { infix_op, prefix_expr } ;
prefix_expr   = { "-" | "!" | "~" | "await" }, postfix_expr ;
postfix_expr  = primary, { "(" , [ call_args ], ")" | ".", ident
                        | "[", ( expr | half_range ), "]"
                        | "[", type, { ",", type }, "]"
                        | ".", "await" | "?" } ;   (* 型の並びは総称の関数・型・メソッドの後だけ *)
half_range    = expr, ".." | ( "..<" | "..=" ), expr ;   (* .. の直後は ] *)
array         = "[", [ element, { ",", element }, [ "," ] ], "]" ;
element       = [ ".." ], expr ;
primary       = literal | path | tuple | array | struct_literal | block
              | interpolated_string | "dbg", "!", "(", [ args ], ")"
              | if_expr | match_expr | loop_expr | closure | hole | quantifier
              | "break", [ label ], [ expr ] | "continue", [ label ]
              | "return", [ expr ] ;
label         = "'", ident ;
quantifier    = ( "forall" | "exists" ), ident, ":", type, "::", expr ;
condition     = cond_link, { "&&", cond_link } ;   (* && の直後が let なら新しい let *)
cond_link     = [ "let", pattern, "=" ], expr ;   (* let の後の && 以降はガード *)
if_expr       = "if", condition, block, [ "else", ( block | if_expr ) ] ;
match_expr    = "match", expr, "{",
                { pattern, [ "if", expr ], "=>", ( expr | "yield", expr ), sep }, "}" ;
loop_expr     = [ label, ":" ],
                ( "while", condition, { invariant | contract }, block
                | "for", pattern, "in", expr, { invariant | contract }, block
                | "loop", { invariant | contract }, block ) ;
pattern       = single_pattern, { "|", single_pattern } ;
single_pattern = "_" | [ "mut" ], ident | ident, "@", single_pattern
              | literal_pattern | range_bound, ( "..=" | "..<" ), range_bound
              | "(", ")" | "(", pattern, ")"
              | "(", pattern, ",", pattern, { ",", pattern }, ")"
              | path, [ "(", [ pattern, { ",", pattern } ], ")" ]
              | path, "{", [ field_pattern, { sep, field_pattern } ],
                [ sep, ".." ], "}"
              | "[", [ slice_item, { ",", slice_item } ], "]" ;
literal_pattern = [ "-" ], integer_literal | char_literal | string_literal
              | "true" | "false" ;
range_bound   = literal_pattern | path ;
field_pattern = [ "mut" ], ident | ident, ":", pattern ;
slice_item    = pattern | "..", [ ident ] ;
closure       = [ "async" ], "fn", "(", [ closure_param, { ",", closure_param } ], ")",
                [ "->", type ], [ effect_clause ], block ;   (* async は Async を含む effect_clause が必須 *)
closure_param = ( ident | single_pattern ), [ ":", type ] ;
struct_literal = path, "{", { ident, [ ":", expr ], sep },
                 [ "..", expr, [ sep ] ], "}" ;
call_args     = args | [ expr, { ",", expr }, "," ], named_arg, { ",", named_arg }, [ "," ] ;
named_arg     = ident, ":", [ expr ] ;
args          = expr, { ",", expr }, [ "," ] ;
sep           = ";" | NEWLINE | "," ;
~~~

`if let P = v && c` と `while let P = v && c` は、値の後の最初の `&&` 以降を、パターンで束縛した名前が見えるガードとして読む。`&&` の直後に `let` を書くと次のパターンを続け（`if let Some(x) = a && x > 0 && let Some(y) = b`、先頭は真偽値の条件でもよい）、前の `let` の名前は後の条件と本体で使える。行頭の `.名前` と `.数字` は前の行の式を続けるメソッド呼び出しかフィールドの参照で、前置の `await` は最初の後置 `?` の手前までを対象にする（`await f()?` は `(await f())?`）。後置の `e.await` は直前までの連なり `e` を待ち、`?` やメンバー、添字を続けられる（`make(1)?.go().await?`、[ADR 0469](specification/0469-postfix-await-expressions.md)）。`match` の腕には `=> yield 値` を書ける。関数の引数とローカル変数は、その範囲でモジュールの別名を隠せる（[ADR 0193](specification/0193-chains-await-let-chains-and-alias-shadowing.md)）。添字 `xs[lo..<hi]`・`xs[lo..=hi]` は配列と文字列の部分列で、範囲外は実行時エラーになる。`struct P(Int, Int)` のフィールド名は `0`、`1`、…で、`P(1, 2)` が構築、`P(x, y)` がパターンになる。`struct U` はフィールドのない構造体で、`U` が値とパターンになる。関数本体の `const` はそのブロックの終わりまで有効な定数である（[ADR 0140](specification/0140-positional-structs-slices-and-selective-imports.md)）。

EBNF の `prefix_expr` と `infix_op` は precedence parser によって解釈し、`proof_block` 等は別途詳細化する。型引数を明示した呼び出し `f[T](x)` は名前解決と文脈型で添字と区別し、曖昧な場合はエラーにする。同じ規則で、総称関数の値 `id[String]`、利用者の型のメソッドの型引数 `b.map[String](f)`、型引数を付けた型の関連関数 `Box[U8].of(200)` を書ける（[ADR 0150](specification/0150-explicit-type-arguments-and-builder-hints.md)）。型引数はカンマで区切って複数書け（`pair[Int, String](1, "a")`、`let g = pair[Int, String]`、`Pair[Int, String].of(1, "a")`、`p.map2[A, B](f, g)`）、すべて書くかすべて省略する。`_` は型引数に書けない。角括弧の中がすべて型で、左側が総称の関数・型・メソッドのときだけ型引数の並びで、それ以外の `a[i, j]` は添字として 1 つの式を要求する。標準の型のメソッドにもメソッド自身の型引数を書け（`xs.iter().map[String](f)`、`fold[Int](0, f)`、`opt.map[Int](f)`、`res.map_err[String](f)`）、書いた型で検査する（[ADR 0169](specification/0169-type-argument-lists-and-standard-methods.md)）。必要なら専用構文に改訂する（TBD）。構造体リテラルとブロックの曖昧性は条件式の文脈制限または括弧で解消する。型付きデコーダーやコレクションの構築では `Json.decode[Config](s)` や `Map.new[String, Int]()` のように型引数を明示できる（[ADR 0320](specification/0320-explicit-type-arguments-on-builtin-polymorphic-calls.md)）。

v0.2 開発版で利用できる関数の型パラメータ、クロージャ、配列の添字と組込みメソッドのサブセットは [ADR 0002](specification/0002-typed-map.md) に記載する。複数ファイルの名前解決、公開範囲、メソッド、`[T: Trait]` 制約は [ADR 0003](specification/0003-modules-traits-playground.md) に従う。開発版では `import` を宣言の前にまとめ、単体ファイルの場合は実行の起点となるファイルのディレクトリからパスを解決する。パッケージ単位の解決は第12節による。

### 2.3 演算子（優先順位・高→低）

| 優先順位 | 演算子 | 結合 |
| --- | --- | --- |
| 15 | 呼び出し、メンバー、添字、後置 ?、後置 .await | 左 |
| 14 | 単項 - ! ~ await、続いてべき乗 `**`（`await` の対象は最初の後置 `?` の手前まで） | 右 |
| 13 | * / % | 左 |
| 12 | + - | 左 |
| 11 | << >> | 左 |
| 10 | & | 左 |
| 9 | ^ | 左 |
| 8 | \| | 左 |
| 7 | < <= > >= | 非結合 |
| 6 | == != | 非結合 |
| 5 | && | 左、短絡 |
| 4 | \|\| | 左、短絡 |
| 3 | ..< ..= | 非結合 |
| 3 | ==>（含意、`!a \|\| b`） | 右、短絡 |
| 2 | \|> | 左 |
| 1 | = += -= 等 | 文のみ |

`forall x: T :: e` と `exists x: T :: e`（`T` は `Int` か `Bool`）は契約、ループ不変条件、`assert` の中だけで使える検証用の式で、本体は右へできるだけ長く取る。`forall` と `exists` は予約語ではなく、この形の場合だけ量化子になる。実行時には評価せず真とする（[ADR 0073](specification/0073-quantifiers-and-loops.md)）。

`ghost fn` は検証だけに使う純粋な関数で、契約、ループ不変条件、`assert`、量化子の本体、他の `ghost fn` から呼べる。再帰するなら `decreases` が要り、ループと作用は書けない。どのバックエンドも生成せず、`ghost fn` を呼ぶ節は実行時に評価しない（[ADR 0074](specification/0074-ghost-functions.md)）。

`lemma fn` は結果の型を持たない `ghost fn` で、`ensures` に書いた性質を本体（場合分け、`assert`、他の補題の呼び出し、帰納法の仮定としての再帰呼び出し）で証明する。補題は実行時の関数の本体と補題の本体から呼べ、呼び出しは `requires` を示したうえで `ensures` を仮定する証明の 1 歩になる。どのバックエンドでも補題の呼び出しは引数を評価せずに Unit となる。`decreases` には `Int` のほか列挙型の値を書け、再帰呼び出しのたびに構成子の数（同じ型の欄を通じて数える大きさ）が減ることを `shiki prove` が示す。列挙型の尺度は実行時には比べない（[ADR 0089](specification/0089-structural-induction-and-lemmas.md)）。

`@no_alloc` を付けた関数・メソッド・トレイトのメソッドは、正常に戻るどの実行経路でも新しいヒープの値（文字列・配列・Map・Set・構造体・タプル・列挙型の値・クロージャー・関数値・反復子・タスク）を作らないことを型検査器が示す。既存の値の読み出しと受け渡し、スカラーの演算、範囲と配列の `for`、割り当てない関数の呼び出しだけを許し、属性のない呼び出し先は本体から推論する（再帰は最大不動点）。型の制約やトレイトオブジェクトを通した呼び出しはトレイトのメソッドが `@no_alloc` のときだけ許し、その実装にも属性を求める。クロージャーや関数値の呼び出し、ホスト呼び出し、トレイトオブジェクトへの変換は拒否する。トラップの診断を作る割り当ては対象外で、エラーの値を作る経路は検査する。利用者の型の標準トレイトによる演算・比較・添字（[ADR 0104](specification/0104-standard-traits-and-derive.md)）は実装を辿らずに拒否し、`S { .. }` は構造体の構築として拒否する。違反は最初の操作または呼び出しの位置に理由を付けて `SHK-T014` とし、`check`・`run`・`build` で同じに扱う。`no_alloc` は予約語ではない（[ADR 0106](specification/0106-no-alloc.md)）。物理量 `Quantity[F64, U]` はスカラーとして扱い、複素数とテンソルは扱わない（[ADR 0206](specification/0206-lossless-widening-and-quantity-no-alloc.md)）。ビュー `Slice[T]`・`StrView` を作る・狭める・切り詰める操作と、ビューの添字・`len`・`for` は割り当てとみなさない（[ADR 0252](specification/0252-local-borrows-and-zero-copy-views.md)）。

引数の `local x: T` と `let local [mut] x = e` は、その値と、そこから借りた値（ビューの部分、捕捉したクロージャー、それらを含む構造体・タプル・列挙型の値）が宣言した関数・ブロックの外へ出ないことを型検査器が示す。戻り値・本体の末尾・`?` のエラー、`local` でない変数・より長く生きる `local` 変数への代入、`local` でない引数・関数値・作用の操作・共有値・`yield` への受け渡し、宣言したブロックの外へ出るブロックの値を `SHK-T016` とする。借用を含みえない型（数値・`String`・それらのコレクション、ビューも関数も含まない構造体）の値は常に外へ出せ、利用者の関数の呼び出しの結果は引数を借りない。トレイトのメソッドの `local` の引数は実装でも `local` にする。`async fn`・`generator fn`・`extern "C" fn` の引数は `local` にできない。検査は流れに依存しない保守的なもので、実行結果を変えない。`local` は予約語ではない（[ADR 0252](specification/0252-local-borrows-and-zero-copy-views.md)）。関数型の引数の `local` は、脱出せず同期に 0 回以上呼ばれるコールバックの契約も表す。Stage 2 では、直接呼び出しでその引数に書いたクロージャと `use <-` の後続が、外側の `affine`・`linear` 値を読み取り専用で借用できる。`local once f: fn(..) -> T` はちょうど 1 回呼ばれる契約で、外側の値の消費も許し、実装側が全経路で 1 回だけ呼ぶことを `SHK-T016` で検査する（[ADR 0405](specification/0405-linear-types-and-non-escaping-use-borrow.md)）。

`x |> f` は `f(x)`、`x |> f(a, b)` は `f(x, a, b)` に脱糖し、x を一度だけ先に評価する。組込み演算子は型検査され、必要に応じて所定のトレイトへ展開。利用者の型の `+ - * / %`・単項 `-`・読み出しの添字 `v[i]`・大小比較は、標準トレイト `Add`・`Sub`・`Mul`・`Div`・`Rem`・`Neg`・`Index`・`Ord` の実装で定義する（`impl Mul[Vec2] for F64` のように右辺の型と結果の型 `Output` を選べる。[ADR 0104](specification/0104-standard-traits-and-derive.md)）。独自演算子や優先順位の追加は原則禁止。比較の連鎖は括弧と && で明示する。

`**` は同じ型の `Int` 同士または `F64` 同士に使える。単項の後で、乗除の前に右結合する。`-2 ** 2` は `(-2) ** 2`、`2 ** 3 ** 2` は `2 ** (3 ** 2)`。整数の指数は非負で、負なら `SHK-R007`、結果が範囲外なら `SHK-R001`。ゼロのゼロ乗は 1。`F64` は負の指数や小数の指数も受け取る。`^` は引き続きビット XOR。

単項 `~` は `Int` と固定幅整数のビット反転で、結果は同じ型の 2 の補数として解釈する（`U8` の `~0x0f` は 240）。`!` は Bool 専用。整数型には幅に応じたビット操作メソッドがある。`count_ones`、`count_zeros`、`leading_zeros`、`trailing_zeros` は `Int` を返し、0 の場合は型の幅になる。`rotate_left(n)` と `rotate_right(n)` は回転数を幅で割った非負の剰余で回すため、どの `n` も有効で、負の数は逆向きに回る。`swap_bytes()` はバイト順を反転する。`bit(i)` は `Bool`、`with_bit(i, on)` はビットを設定した値を返し、`i` が `0..<幅` の外なら `SHK-R001`。

接尾辞のない整数リテラルは、`let b: U8 = 200`、引数、構造体のフィールド、戻り値、配列の要素、`if` と `match` の分岐の値のように期待される型が固定幅整数なら、範囲内のときその型になる。範囲外（`let b: U8 = 256`、`let x: I8 = 128`）は `SHK-T001`。`-128` のように負号を伴うリテラルは符号を含めて検査する。リテラルは `Int` の範囲で書くため、`Int.MAX` を超える値には接尾辞が要る。演算子のオペランドとマクロの戻り値は対象外で、同じ型どうしの演算を求める規則は変えない。期待される型が固定幅整数を含む `Some(3)`・`Ok(3)`・タプルの要素と、固定幅整数の値に対するパターンのリテラルと範囲の両端もその型になり、整数の範囲のパターンが型の最小値から最大値までを覆えば網羅的とする（[ADR 0138](specification/0138-literal-patterns-scoped-variants-and-unit-offsets.md)）。

ビットとバイトの配置は宣言で書く。`@bitfield(U16Be, msb0)` の構造体は背後の符号なし整数（`U8`〜`U64`、またはエンディアン付きの `U16Be` など）とビット順（`lsb0`／`msb0`）を指定し、`Bool` と `U8`〜`U64` のフィールドを `@bits(幅)`・`@bits(幅, at = 位置)` で並べる。幅の超過、背後の型からのはみ出し、重なりはコンパイル時の `SHK-T001`。値は `T.try_from(...)`、`T.from_bits(b)`、`x.with_f(v)`、`T.from_bytes(bytes)` が `Result[T, String]` で作り、収まらない値や 0 でない未使用ビットを黙って切り捨てずに `Err` にする。構造体リテラルと更新構文は値を作るときに同じ範囲を検査する（[ADR 0166](specification/0166-invariant-literals-task-zip-and-readable-counterexamples.md)）。`x.to_bits()` は背後の型の値、エンディアン付きなら `x.to_bytes()` が固定長の `Array[Int]` を返す。`@packet` の構造体は `U8`、`I8`、`Bool`、エンディアン付き整数、先に宣言したビットフィールドとパケットをバイト境界に並べ、`to_bytes`、長さと各バイトを検査する `T.from_bytes`、`T.byte_len()` を持つ。`U16Be`、`U16Le`、`U32Be`、`U32Le`、`U64Be`、`U64Le`、`I16Be`、`I16Le`、`I32Be`、`I32Le`、`I64Be`、`I64Le` は対応する固定幅整数の透過的な別名で、バイト順は配置の宣言にだけ意味を持つ（同名の型を宣言したモジュールではその型を指す）。バイト列は `std.binary` の `read_uN_be` などと同じ並び（[ADR 0108](specification/0108-bitfields-and-endian-integers.md)）。`@bitfield`・`@packet` の構造体には `@derive` を付けられず、`@bitfield` のフィールドは既定値を持てない（`@packet` は持てる）。

### 2.4 式と制御

if、match、ブロックは式。両分岐の型が一致するか Never から変換可能でなければならない。else がない if は Unit のみ。while / for は Unit、loop は break の値の統一型。return は Never として制御移動。match は順序付きで最初に一致するアームを選ぶ。到達不能アームは診断し、網羅性が証明できない場合はエラー（ガード付きアームは一般に網羅性に寄与しない）。

`if let PAT = EXPR` は値を一度評価して `PAT` と照合する。束縛は成功したブロックでのみ有効。失敗時には `else` を選び、省略時には `Unit` を返す。`while let` は反復ごとに再評価し、不一致で終了する。通常の `match` と同じ移動検査を行い、反復による外側のアフィン値の重複消費は認めない（`let mut` の変数を反復ごとに代入し直す場合を除く、[ADR 0195](specification/0195-affine-mutable-bindings-and-field-reads.md)）。

`'名前: for ...` のようにループにラベルを付けると、`break '名前` と `continue '名前` は外側のそのループを対象にする（同じ名前なら内側が優先。関数・クロージャー・`defer` の境界は越えない）。`p | q` の or パターンはどの選択肢でも同じ名前を同じ型で束縛する。構造体のパターン `P { x, y: 0, .. }`、整数・文字の範囲のパターン `1..=9`・`'a'..<'z'`、配列のパターン `[first, ..rest]`・`[.., last]`、`名前 @ パターン`、書き換えられる束縛 `mut x` を、`match`・`if let`・`while let`・let-else・`let`・`for` のどこでも使える。網羅性は構造体を唯一の構築子、配列を長さで分けた構築子として調べ、範囲とリテラルだけでは網羅しない（[ADR 0118](specification/0118-patterns.md)）。関数とクロージャーの引数には必ず一致するパターン（`fn f((a, b): (Int, Int))`、`fn(P { x, .. }) { x }`、`mut n: Int`）を書ける（[ADR 0118](specification/0118-patterns.md)）。`let パターン = 値 else { ... }` は一致しなければ発散するブロックを実行し、一致すればパターンの名前をブロックの残りで使える。期待される関数型がある位置のクロージャーは `fn(x) { x + 1 }` のように引数の型を省略できる。`[pub] const 名前: 型 = 式` は `Int`・`F64`・`Bool`・`Char`・`String`・固定幅整数の定数で、コンパイル時に評価し、式とパターンでリテラルに置き換える（[ADR 0099](specification/0099-syntax-completion.md)）。型は、それらを要素とする（入れ子の）配列 `Array[Int]`・`Array[Array[U8]]` でもよく、初期化式は配列リテラルと定数式から成り、要素を 1 つ以上含む。配列の定数は使う場所で配列リテラルになり、どこで使っても同じ値で、代入できない。各バックエンドは使う場所ごとに一度だけ配列を作る。パターンには書けない（[ADR 0168](specification/0168-array-constants.md)）。最上位のほか、ブロックの中にも書け、その場合はブロックの終わりまで有効（[ADR 0140](specification/0140-positional-structs-slices-and-selective-imports.md)）。

`break` は最内のループを抜ける。`break expr` は `loop` だけに使え、`expr` はクリーンアップより前に一度評価する。値のない `break` は `Unit`、脱出しない `loop` は `Never`。選択された関数を静的に検証するとき、`if let` は `match` と同様に扱う。`while let`、`loop`、`**` と下記の追加メソッドは検証対象外で、`unknown` と式の位置を返す。

~~~shiki
module main

fn classify(x: Int) -> String {
  match x {
    0 => "zero",
    n if n > 0 => "positive",
    _ => "negative",
  }
}

fn main() effects { Console } {
  let msg = 21 |> classify
  println(msg)
}
~~~

## 3. 型システム

### 3.1 基本型・数値型

| 分類 | 型 |
| --- | --- |
| 論理・空 | Bool, Unit, Never |
| 固定幅整数 | I8/I16/I32/I64/I128, U8/U16/U32/U64/U128 |
| 数学整数 | Int（既定 I64 相当）, BigInt, Nat（任意精度非負整数） |
| 浮動小数点 | F16, BF16, F32, F64, BigFloat |
| 厳密・金融 | Rational, Decimal |
| 文字・バイト | Char, Byte, String, Bytes |
| 基本積型 | Tuple, struct |
| 基本和型 | enum, Option[T], Result[T,E] |
| 集合・配列 | Array[T], Map[K,V], Set[T], EnumSet[E], EnumMap[E,T], Iterator[T], Stream[T], AsyncStream[T] |
| 時間・識別 | Date, Timestamp, Duration, UUID |
| 論理 | Prop, Proof[P]（証明領域）、型レベル Nat |

Int の既定幅はターゲットに依存させない。仕様論理における数学整数 Z と実行 Int を区別する（変換は明示または検証器が範囲を証明）。浮動小数点・機械整数を数学実数・数学整数と同一視しない。Unit は唯一の値 `()` を持つ。Never は値を持たない。

### 3.2 型付け・推論

- 静的・強い・名目的型付け。struct、enum、newtype、trait の識別は宣言に基づく。タプルと関数型は構造的。一般的な構造的サブタイピングやクラス継承は提供しない。
- 双方向型推論: 式の synthesize と期待型による check。ローカル let は可能な限り推論する。公開関数・公開データの引数と結果型は明示（Unit 省略可）。再帰・高階関数など曖昧な場合は注釈が必要。
- パラメトリック多相と制約付きジェネリクス。値制限または同等の健全性規則で、可変参照と多相化の不健全な組み合わせを排除。暗黙数値昇格、真偽値への暗黙変換、null、動的 any を禁止。
- 型エイリアス `type X = T` は透過的、`newtype X = T` は名目的で明示構築・展開が必要。`newtype` の基底型はスカラーのほか `Array[T]`・`Option[T]`・タプルなどの組み込み型でもよい。透過的な別名は述語を検査できないため `type X = T where ...` は構文エラーとし、`newtype` を案内する。where 付き宣言は refinement 型を表し、生成時に不変条件を確立する。Refinement の暗黙の基底型への忘却は許容し、逆方向には証明または検査が必要。Stage 2 では `affine newtype` と `linear newtype`（`pub`・ジェネリクス・`where` 述語併用可）および標準ワンショット型 `Oneshot[T]`（`affine`）・`MustConsume[T]`（`linear`、プレリュードおよび `std.oneshot`）を提供し、`.value()`・`.take()`・パターン分解でレシーバを消費する（[ADR 0409](specification/0409-affine-linear-newtype-and-oneshot.md)）。
- 定数ジェネリクス（Nat, Bool 等）、Phantom Type、Type State、関連型、sealed ADT。依存型は型レベルの値制約・索引型から開始し、完全な依存関数型・依存対は証明層で段階導入する。
- ユーザー定義 Union は原則 ADT で表現し、暗黙の無タグ union は採用しない。種類が開いた異なる型の値を 1 つの配列やフィールドで扱うには、型消去を明示するトレイトオブジェクト `dyn Trait`（`+ Send`、`+ Sync` で約束を追加）を使う。`dyn` は型の位置でトレイト名が続く場合だけの文脈依存の語で、予約語ではない。オブジェクト安全なトレイト（関連型を持たず、`Self` を受け取り側以外の引数と戻り値に使わない）に限り、実装する型の値は期待される型が `dyn Trait` の場所（注釈付き `let`、引数、戻り値、フィールド、配列の要素、分岐）でだけ暗黙に変換される。入れ物の共変性、ダウンキャスト、アフィン型の値の格納、等価・順序・直列化はない。詳細は [ADR 0080](specification/0080-dyn-trait.md)。`trait Sub: Base` のとき、`dyn Base` が期待される場所に `dyn Sub` を渡せる。変換で `Send` や `Sync` の保証は追加できない（[ADR 0322](specification/0322-trait-object-supertrait-upcasting.md)）。型引数を持つトレイトは、`dyn m.Conv[Int]` のように閉じた型引数を付けて `dyn` にできる（[ADR 0395](specification/0395-structural-dyn-generic.md)）。
- 型クラス探索は一貫性（coherence）を保証し、同じ制約に複数の適用候補がある場合はコンパイルエラー。
- ユーザーが要求した証明不能な型制約は、推測で受理しない。

~~~shiki
newtype UserId = String
newtype Positive = Int where self > 0
newtype Probability = F64 where 0.0 <= self && self <= 1.0

// prelude の Option と Result は次の形をしている（概念定義。再宣言はできない）
// enum Option[T] { Some(T), None }
// enum Result[T, E] { Ok(T), Err(E) }

struct Point[T] {
  x: T,
  y: T,
}

fn main() effects { Console } {
  println(Positive.try_from(3))
  println(Positive.try_from(0).is_err())
  println(Probability.try_from(0.5))
}
~~~

標準 Option と Result は prelude に入る（上記は概念定義）。Refinement 型の動的な値は、例えば `Positive.try_from(x)` が Result を返す。静的に条件を証明できるなら `Positive(x)` を許可する案とする。証明失敗と条件偽は別の診断。

### 3.3 コレクション

v0.2 開発版では `Map.new()` と `Set.new()` で空のコレクションを生成する。`insert` と `remove` は更新後の値を返す。キーは `Int`、`Bool`、`Char`、`String` と、`@derive(Eq, Hash)` で `Hash` を実装した構造体・列挙型・`newtype` に限定する（[ADR 0104](specification/0104-standard-traits-and-derive.md)、[ADR 0189](specification/0189-newtype-derive.md)）。`for` は一度だけ評価した配列、集合、辞書のキー、イテレータを順に走査する。整数範囲 `a..<b` と `a..=b` は、それぞれ上端を除外、包含する `Iterator[Int]` である。詳細は [ADR 0004](specification/0004-collections-packages.md) に従う。`Map.from([(k, v), ...])` と `Set.from([x, ...])`（`SortedMap`・`SortedSet` も同じ）は配列から作り、同じキーは後のものが残る（[ADR 0208](specification/0208-map-set-from.md)）。

Array は長さ可変の値セマンティクスを持つ統一シーケンス。従来の Wave と Array を別々の汎用コンテナとして残さず、連続数値データには Array の特殊化・Tensor・View を用いる。Wave が特定計測器形式・時系列メタデータを指す場合は `TimeSeries[T]` / `Signal[T]` で包む（Wave の原仕様は TBD）。固定長は `Vector[T,N]`。Array の添字は原則境界検査、`get` は Option。Map/Set のキーは Eq + Hash、順序付けは Ord を要求する。HashMap の走査順は契約しない。再現性が必要な場合は OrderedMap/OrderedSet を使用する。Iterator は map/filter/fold/zip/flat_map/take 等の遅延合成、`collect` で実体化。ジェネレータは yield と状態機械で遅延走査を行う（0048）。無限ストリームの collect は利用者が有限性を管理する。

`Slice[T]` と `StrView` は `Array[T]` の要素の範囲と `String` の文字の範囲を表す読み取り専用のビューで、元の記憶域を共有し、作る（`as_slice()`・`as_view()`・`view(lo, hi)`）・狭める・切り詰める・分割する操作は複写しない。位置は配列の要素と文字で数え、探索と分割は `String` の同名のメソッドと同じ結果を返し、部分はすべてビューである。`to_array()`・`to_string()` だけが複写する。表示・`==` は元の型と同じで、`StrView` は `String` と同じ順序を持つ。`Hash`・データ交換・`Send`・`Sync` は持たない。Edition 2026 の prelude の外に置く（[ADR 0252](specification/0252-local-borrows-and-zero-copy-views.md)）。

`Soa[T]` は構造体 `T` の行の並びを、フィールドごとの配列（列）で持つ組み込みの総称型である（Edition 2026 の prelude の外）。`Soa.new()`、`Soa.with_capacity(n)`、`Soa.from_array(rows)`、`Soa.from_columns(T { f: column, … })` で作り、行の `xs[i]`、`get`、`push`、`pop`、`iter`、`to_array`、`==` と、列の `xs.f`（記憶域を共有する `Array[F]`）、`xs.f = column`、`xs.f[i] = v` を持つ。書き込みは変更した列だけを複製し、別名とスナップショットは変わらない。`T` は affine でない具体的な構造体に限り、不変条件を持つ構造体の列は書き換えられない。`std.data` の `DataFrame` とは列のまま受け渡す（[ADR 0109](specification/0109-soa-layout.md)）。

## 4. 関数・データ・モジュール

関数は第一級で、高階関数、クロージャ、再帰、名前付きのトップレベル定義をサポートする。引数は左から右へ評価し、結果は式。パラメータ・let は immutable が既定。クロージャは捕捉する変数を作成時の値として捕捉する。`let mut` の変数も捕捉でき、後からの代入はクロージャ内の値に影響せず、クロージャ内から捕捉した変数へ代入すると `SHK-T004` になる（[ADR 0139](specification/0139-closure-capture-by-value.md)）。ブロックの中で `fn name(...) { ... }` と宣言した関数はそのブロック全体（宣言の前を含む）から呼べ、局所変数を捕捉しない（[ADR 0120](specification/0120-record-variants-and-nested-functions.md)）。関数オーバーロードは初期版では禁止、演算子は所定トレイトで実装。関数呼び出しでは位置引数の後に名前付き引数を置ける。`key:` は `key: key` の略記。明示した式は記述順に評価し、省略した引数には宣言元の純粋な既定式を使う（[ADR 0319](specification/0319-named-and-default-function-arguments.md)）。

~~~shiki
struct Point[T] {
  x: T,
  y: T,
}

fn map_twice[T](x: T, f: fn(T) -> T) -> T {
  f(f(x))
}

trait Additive {
  fn add(self: Self, other: Self) -> Self
}

impl Point[F64] {
  fn norm2(self: Point[F64]) -> F64 {
    self.x * self.x + self.y * self.y
  }
}

fn main() effects { Console } {
  let xs = [1, 2, 3]
  let ys = xs.iter().map(fn(x: Int) { x * 2 }).collect()
  println(ys)
  println(map_twice(3, fn(x: Int) { x + 1 }))
  println(Point { x: 3.0, y: 4.0 }.norm2())
}
~~~

- struct は原則値型。フィールド公開は個別に指定し、invariant がある型の構築・変更は検査済み経路のみ（`T.try_from`、または値を作るときに不変条件を検査し、偽なら `SHK-R004` で停止する構造体リテラルと更新構文。フィールドがすべて定数のリテラルはコンパイル時に検査して `SHK-T012`。[ADR 0166](specification/0166-invariant-literals-task-zip-and-readable-counterexamples.md)）。Stage 2 では `affine struct` にもコピー可能フィールドの純粋観測に限って `invariant` を宣言でき、`T.try_from` は失敗時も含めて入力アフィン値の所有権を消費する。また、直接同期呼び出しの `local` 引数へアフィン値を移動せずに読み取り専用借用として渡せる（`async`・`extern`・`dyn` は対象外、同一呼び出し内の借用・消費競合や借用引数からの move・所有フィールド抽出・脱出は禁止、[ADR 0401](specification/0401-affine-invariant-local-borrow-result-lint.md)）。Stage 2 の `linear struct` と `linear enum` は、`affine` の規則に加えて値を必ず 1 回消費することを要求する。`defer` はすべての脱出、`errdefer` は `Err` の脱出での消費として経路ごとに数え、未消費・二重消費・一部の経路だけでの消費・値を捨てるパターンや文を `SHK-T013` とする。`linear` 値を含む `affine` 型・タプル・`Option`・`Result` も `linear` として扱う。非同期タスクのキャンセルとトラップでの強制消費は保証しない（[ADR 0405](specification/0405-linear-types-and-non-escaping-use-borrow.md)）。`let mut` の変数ではフィールドや要素を経由した場所に代入でき（`p.a.xs[i].b += 1`）、`S { f: v, ..base }` は指定以外のフィールドを `base` から写した新しい値を作る。`p.f = v` は `p = S { f: v, ..p }` と同じ規則に従うが、invariant がある型（`SHK-T012`）、他モジュールの非公開フィールドを持つ型、定義モジュール外のアフィン型には使えない。添字を左から評価・範囲検査し、次に右辺を評価して書き込む（[ADR 0088](specification/0088-struct-field-updates.md)）。フィールド宣言に純粋な既定値（`tol: F64 = 1e-8`）を書け、`S { tol: 1e-6, .. }` と `S { .. }` で省略したフィールドを既定値で埋められる。全フィールドに既定値を持つ非アフィン構造体は標準トレイト `Default` を自動で実装し、`invariant` を持つ構造体の既定値の組はコンパイル時に不変条件を検証する（[ADR 0111](specification/0111-struct-default-field-values.md)）。enum はタグ付き和型で、positional payload（`Circle(F64)`）か名前付きフィールドの payload（`Rect { w: F64, h: F64 }`）を持つ。後者は `Shape.Rect { w: 1.0, h: 2.0 }` で構築し、構造体のパターン `Shape.Rect { w, .. }` で分解する（[ADR 0120](specification/0120-record-variants-and-nested-functions.md)）。列挙子の名前は列挙型ごとの名前空間に置き、同じモジュールの別の列挙型が同名の列挙子を持てる。そのような列挙子は `Light.Red` と修飾して書き、修飾しない `Red` は曖昧として拒否する（[ADR 0138](specification/0138-literal-patterns-scoped-variants-and-unit-offsets.md)）。
- struct は原則値型。フィールド公開は個別に指定し、invariant がある型の構築・変更は検査済み経路のみ（`T.try_from`、または値を作るときに不変条件を検査し、偽なら `SHK-R004` で停止する構造体リテラルと更新構文。フィールドがすべて定数のリテラルはコンパイル時に検査して `SHK-T012`。[ADR 0166](specification/0166-invariant-literals-task-zip-and-readable-counterexamples.md)）。Stage 2 では `affine struct` にもコピー可能フィールドの純粋観測に限って `invariant` を宣言でき、`T.try_from` は失敗時も含めて入力アフィン値の所有権を消費する。また、直接同期呼び出しの `local` 引数へアフィン値を移動せずに読み取り専用借用として渡せる（`async`・`extern`・`dyn` は対象外、同一呼び出し内の借用・消費競合や借用引数からの move・所有フィールド抽出・脱出は禁止、[ADR 0401](specification/0401-affine-invariant-local-borrow-result-lint.md)）。`let mut` の変数ではフィールドや要素を経由した場所に代入でき（`p.a.xs[i].b += 1`）、`S { f: v, ..base }` は指定以外のフィールドを `base` から写した新しい値を作る。`p.f = v` は `p = S { f: v, ..p }` と同じ規則に従うが、invariant がある型（`SHK-T012`）、他モジュールの非公開フィールドを持つ型、定義モジュール外のアフィン型には使えない。添字を左から評価・範囲検査し、次に右辺を評価して書き込む（[ADR 0088](specification/0088-struct-field-updates.md)）。フィールド宣言に純粋な既定値（`tol: F64 = 1e-8`）を書け、`S { tol: 1e-6, .. }` と `S { .. }` で省略したフィールドを既定値で埋められる。全フィールドに既定値を持つ非アフィン構造体は標準トレイト `Default` を自動で実装し、`invariant` を持つ構造体の既定値の組はコンパイル時に不変条件を検証する（[ADR 0111](specification/0111-struct-default-field-values.md)）。enum はタグ付き和型で、positional payload（`Circle(F64)`）か名前付きフィールドの payload（`Rect { w: F64, h: F64 }`）を持つ。後者は `Shape.Rect { w: 1.0, h: 2.0 }` で構築し、構造体のパターン `Shape.Rect { w, .. }` で分解する（[ADR 0120](specification/0120-record-variants-and-nested-functions.md)）。列挙子の名前は列挙型ごとの名前空間に置き、同じモジュールの別の列挙型が同名の列挙子を持てる。そのような列挙子は `Light.Red` と修飾して書き、修飾しない `Red` は曖昧として拒否する（[ADR 0138](specification/0138-literal-patterns-scoped-variants-and-unit-offsets.md)）。
- struct は原則値型。フィールド公開は個別に指定し、invariant がある型の構築・変更は検査済み経路のみ（`T.try_from`、または値を作るときに不変条件を検査し、偽なら `SHK-R004` で停止する構造体リテラルと更新構文。フィールドがすべて定数のリテラルはコンパイル時に検査して `SHK-T012`。[ADR 0166](specification/0166-invariant-literals-task-zip-and-readable-counterexamples.md)）。`let mut` の変数ではフィールドや要素を経由した場所に代入でき（`p.a.xs[i].b += 1`）、`S { f: v, ..base }` は指定以外のフィールドを `base` から写した新しい値を作る。`p.f = v` は `p = S { f: v, ..p }` と同じ規則に従うが、invariant がある型（`SHK-T012`）、他モジュールの非公開フィールドを持つ型、定義モジュール外のアフィン型には使えない。添字を左から評価・範囲検査し、次に右辺を評価して書き込む（[ADR 0088](specification/0088-struct-field-updates.md)）。フィールド宣言に純粋な既定値（`tol: F64 = 1e-8`）を書け、`S { tol: 1e-6, .. }` と `S { .. }` で省略したフィールドを既定値で埋められる。全フィールドに既定値を持つ非アフィン構造体は標準トレイト `Default` を自動で実装し、`invariant` を持つ構造体の既定値の組はコンパイル時に不変条件を検証する（[ADR 0111](specification/0111-struct-default-field-values.md)）。enum はタグ付き和型で、positional payload（`Circle(F64)`）か名前付きフィールドの payload（`Rect { w: F64, h: F64 }`）を持つ。後者は `Shape.Rect { w: 1.0, h: 2.0 }` で構築し、構造体のパターン `Shape.Rect { w, .. }` で分解する（[ADR 0120](specification/0120-record-variants-and-nested-functions.md)）。列挙子の名前は列挙型ごとの名前空間に置き、同じモジュールの別の列挙型が同名の列挙子を持てる。そのような列挙子は `Light.Red` と修飾して書き、修飾しない `Red` は曖昧として拒否する（[ADR 0138](specification/0138-literal-patterns-scoped-variants-and-unit-offsets.md)）。
- メソッドは impl で定義する。receiver に対する参照・所有権注釈は通常不要。ADT のメソッドも同様。trait は関連型（`type Item`、`Self.Item`、`T.Item`）と既定実装（本体を持つトレイトのメソッド）を持ち、`impl From[Int] for Meters` のように型引数を持つトレイトを実装できる。標準トレイト `Eq`・`Hash`・`Ord`・`Display`・`Default`・`From`/`TryFrom`・`Parse`・`Iterator`/`IntoIterator`・演算子・`Error` と、構造体・列挙型・`newtype` の宣言に付ける `@derive(Eq, Hash, Ord, Default, Display)` は [ADR 0104](specification/0104-standard-traits-and-derive.md) に従う。`F64` は `Ord`・`Hash` を持たない。`Result[T, E1]` の `?` は、関数の戻り値が `Result[U, E2]`（`E1` と異なる）で `impl From[E1] for E2` があればエラーを変換し、なければ SHK-T001 とする（[ADR 0194](specification/0194-try-from-conversion-and-result-tests.md)）。値の変わらない数値の拡大（より広い固定幅の整数へ、`Int` から `I128` へ、`F16`・`BF16`・`F32` から `F32`・`F64` へ）は組み込みの `From` で、`to_int()` は `Option[Int]` のままとする（[ADR 0206](specification/0206-lossless-widening-and-quantity-no-alloc.md)）。標準トレイト `Codec` は JSON・TOML・YAML で変換できるすべての型が構造的に実装し、`T: Codec` の同期の総称関数は `T` を含む型を変換できる（[ADR 0204](specification/0204-codec-bound.md)）。標準トレイトは prelude の名前を増やさず、同名の利用者のトレイトが優先する。固有の `impl P` に書いた `self` のない関数は関連関数で、`P.new(...)`・`Self.new(...)`・取り込んだモジュールからは `geo.P.new(...)` と呼ぶ。固有の `impl` のメソッドは自身の型引数（`fn map[U](self: Self, f: fn(T) -> U)`）を持てる。`impl Point[F64] { ... }` のように型引数を具体的な型にした固有の `impl` は、その型の値だけが使えるメソッドと関連関数を与え、中の `Self` は `Point[F64]` を指す。同じ型の固有の `impl` どうしで同じ名前のメソッドは宣言できない（[ADR 0142](specification/0142-specification-examples-and-specialized-impls.md)）。`Iterator[Result[T, E]]` と `Iterator[Option[T]]` の `collect()` は、期待される型が `Result[Array[T], E]` か `Option[Array[T]]` なら最初の失敗か全体の配列を返し、演算子トレイトを実装した利用者の型の変数とフィールドには `+=` などの複合代入を使える（[ADR 0141](specification/0141-collect-into-result-and-compound-operator-traits.md)）。`trait B: A` は親トレイトを宣言し、`B` の実装には `A` の実装が要り、`T: B` は `A` のメソッドも与える。`struct S[T: Ord]` の制約は構築時に検査され、`S` の `impl` が仮定する（[ADR 0119](specification/0119-associated-functions-and-traits.md)）。トレイトは `self` のない関数（`fn zero() -> Self`）を宣言でき、各実装が定義し、`T.zero()`・`Sum.zero()`・`Self.zero()` と呼ぶ。`dyn B` からは親トレイトのメソッドも呼べる。実装のメソッドは宣言より少ない効果を使ってよい。関数の制約には関連型の等式（`T: Add[T, Output = T]`、`S: Source[Item = Int]`）を書け、総称関数の中で `acc += x` が使える（[ADR 0149](specification/0149-trait-associated-functions-and-bound-equalities.md)）。1 つの型は、同名のメソッドを宣言する 2 つのトレイトや、トレイトのメソッドと同名の固有のメソッドを持てる。具体的な型の値では固有のメソッドが優先し、制約と `dyn` からはそのトレイトのメソッドを呼ぶ。`Named.name(x)` はトレイトを指定した呼び出しで、どれか決まらない呼び出しは SHK-T007 として書き方を示す（[ADR 0160](specification/0160-same-named-trait-methods.md)）。`trait Conv[T]` は型引数を持つトレイトで、`impl Conv[String] for P` と関数の制約 `X: Conv[String]` に具体的な型引数を書く。型引数ごとに別のトレイトとして扱い、同じ型が `Conv[String]` と `Conv[Int]` を実装したときは、期待される型か `Conv[Int].conv(p)` で選ぶ（[ADR 0161](specification/0161-generic-traits.md)）。トレイトのメソッドは制約のない自身の型引数（`fn fold[A](self: Self, init: A, f: fn(A, Int) -> A) -> A`）を持て、実装は同じ型引数を宣言する。1 つの具体化に対するトレイトの実装（`impl Display for Box[Int]`）は理由を示して拒否する（[ADR 0162](specification/0162-trait-method-type-parameters-and-remaining-limits.md)）。同期の総称関数の演算子のトレイトの制約（`T: Add[Output = T]` など）は呼び出し側から型記述子を受け取り、`U8` などの固定幅整数も満たす。総称関数の中の演算は総称関数の外と同じ幅の規則に従う。`async fn`・`struct`・`impl` の制約では固定幅整数を拒否する。型記述子を受け取る関数も値として使える（[ADR 0163](specification/0163-fixed-width-integers-in-operator-bounds.md)）。孤児規則: `impl` は trait または対象型を宣言したモジュールにだけ書ける。自分のモジュールの trait は、組み込みの型（`Int`・`F64`・`Bool`・`Char`・`String`・`Unit`・固定幅整数・`Array[T]`・`Option[T]`・`Result[T, E]`・`Map[K, V]`・`Set[T]`・タプル）や他のモジュールの型にも実装でき（`impl[T: Show] Show for Array[T]`、`impl[A: Show, B: Show] Show for (A, B)`）、値・制約・`dyn`・`Show.show(x)` から呼べる。組み込みの型が同名のメソッドを持てば、値に対する呼び出しはそちらが優先する。他のモジュールの trait（標準トレイトを含む）を組み込みの型や他のモジュールの型に実装すること、組み込みの型の固有の `impl` は SHK-T007。JavaScript で値を区別できない組み込みの型（`Int` と固定幅整数、`Char` と `String`）の 2 つ以上に同じ trait を実装したときは、それらを制約・`dyn`・既定の実装を通して使えない（[ADR 0174](specification/0174-traits-for-built-in-types.md)）。
- メソッドは impl で定義する。receiver に対する参照・所有権注釈は通常不要。ADT のメソッドも同様。trait は関連型（`type Item`、`Self.Item`、`T.Item`）と既定実装（本体を持つトレイトのメソッド）を持ち、`impl From[Int] for Meters` のように型引数を持つトレイトを実装できる。標準トレイト `Eq`・`Hash`・`Ord`・`Display`・`Default`・`From`/`TryFrom`・`Parse`・`Iterator`/`IntoIterator`・演算子・`Error` と、構造体・列挙型・`newtype` の宣言に付ける `@derive(Eq, Hash, Ord, Default, Display)` は [ADR 0104](specification/0104-standard-traits-and-derive.md) に従う。`F64` は `Ord`・`Hash` を持たない。`Result[T, E1]` の `?` は、関数の戻り値が `Result[U, E2]`（`E1` と異なる）で `impl From[E1] for E2` があればエラーを変換し、なければ SHK-T001 とする（[ADR 0194](specification/0194-try-from-conversion-and-result-tests.md)）。値の変わらない数値の拡大（より広い固定幅の整数へ、`Int` から `I128` へ、`F16`・`BF16`・`F32` から `F32`・`F64` へ）は組み込みの `From` で、`to_int()` は `Option[Int]` のままとする（[ADR 0206](specification/0206-lossless-widening-and-quantity-no-alloc.md)）。標準トレイト `Codec` は JSON・TOML・YAML で変換できるすべての型が構造的に実装し、`T: Codec` の同期の総称関数は `T` を含む型を変換できる（[ADR 0204](specification/0204-codec-bound.md)）。標準トレイトは prelude の名前を増やさず、同名の利用者のトレイトが優先する。固有の `impl P` に書いた `self` のない関数は関連関数で、`P.new(...)`・`Self.new(...)`・取り込んだモジュールからは `geo.P.new(...)` と呼ぶ。固有の `impl` のメソッドは自身の型引数（`fn map[U](self: Self, f: fn(T) -> U)`）を持てる。`impl Point[F64] { ... }` のように型引数を具体的な型にした固有の `impl` は、その型の値だけが使えるメソッドと関連関数を与え、中の `Self` は `Point[F64]` を指す。同じ型の固有の `impl` どうしで同じ名前のメソッドは宣言できない（[ADR 0142](specification/0142-specification-examples-and-specialized-impls.md)）。`Iterator[Result[T, E]]` と `Iterator[Option[T]]` の `collect()` は、期待される型が `Result[Array[T], E]` か `Option[Array[T]]` なら最初の失敗か全体の配列を返し、演算子トレイトを実装した利用者の型の変数とフィールドには `+=` などの複合代入を使える（[ADR 0141](specification/0141-collect-into-result-and-compound-operator-traits.md)）。`trait B: A` は親トレイトを宣言し、`B` の実装には `A` の実装が要り、`T: B` は `A` のメソッドも与える。`struct S[T: Ord]` の制約は構築時に検査され、`S` の `impl` が仮定する（[ADR 0119](specification/0119-associated-functions-and-traits.md)）。トレイトは `self` のない関数（`fn zero() -> Self`）を宣言でき、各実装が定義し、`T.zero()`・`Sum.zero()`・`Self.zero()` と呼ぶ。`dyn B` からは親トレイトのメソッドも呼べる。実装のメソッドは宣言より少ない効果を使ってよい。関数の制約には関連型の等式（`T: Add[T, Output = T]`、`S: Source[Item = Int]`）を書け、総称関数の中で `acc += x` が使える（[ADR 0149](specification/0149-trait-associated-functions-and-bound-equalities.md)）。1 つの型は、同名のメソッドを宣言する 2 つのトレイトや、トレイトのメソッドと同名の固有のメソッドを持てる。具体的な型の値では固有のメソッドが優先し、制約と `dyn` からはそのトレイトのメソッドを呼ぶ。`Named.name(x)` はトレイトを指定した呼び出しで、どれか決まらない呼び出しは SHK-T007 として書き方を示す（[ADR 0160](specification/0160-same-named-trait-methods.md)）。`trait Conv[T]` は型引数を持つトレイトで、`impl Conv[String] for P` と関数の制約 `X: Conv[String]` に具体的な型引数を書く。型引数ごとに別のトレイトとして扱い、同じ型が `Conv[String]` と `Conv[Int]` を実装したときは、期待される型か `Conv[Int].conv(p)` で選ぶ（[ADR 0161](specification/0161-generic-traits.md)）。トレイトのメソッドは自身の型引数（`fn fold[A](self: Self, init: A, f: fn(A, Int) -> A) -> A`）を持て、実装は同じ型引数を宣言する（[ADR 0162](specification/0162-trait-method-type-parameters-and-remaining-limits.md)）。トレイトとそのメソッドの型引数には制約（`trait Holder[T: Eq]`、`fn map[U: Clone]`）を書け、`impl Display for Box[Int]` のように特定の型引数にトレイトを実装できる。重なりうる実装は優先順位を付けずに拒否し、これらの構文は Stage 2 だけが受け付ける（[ADR 0393](specification/0393-trait-orthogonalization.md)）。同期の総称関数の演算子のトレイトの制約（`T: Add[Output = T]` など）は呼び出し側から型記述子を受け取り、`U8` などの固定幅整数も満たす。総称関数の中の演算は総称関数の外と同じ幅の規則に従う。`async fn`・`struct`・`impl` の制約では固定幅整数を拒否する。型記述子を受け取る関数も値として使える（[ADR 0163](specification/0163-fixed-width-integers-in-operator-bounds.md)）。孤児規則: `impl` は trait または対象型を宣言したモジュールにだけ書ける。自分のモジュールの trait は、組み込みの型（`Int`・`F64`・`Bool`・`Char`・`String`・`Unit`・固定幅整数・`Array[T]`・`Option[T]`・`Result[T, E]`・`Map[K, V]`・`Set[T]`・タプル）や他のモジュールの型にも実装でき（`impl[T: Show] Show for Array[T]`、`impl[A: Show, B: Show] Show for (A, B)`）、値・制約・`dyn`・`Show.show(x)` から呼べる。組み込みの型が同名のメソッドを持てば、値に対する呼び出しはそちらが優先する。他のモジュールの trait（標準トレイトを含む）を組み込みの型や他のモジュールの型に実装すること、組み込みの型の固有の `impl` は SHK-T007。JavaScript で値を区別できない組み込みの型（`Int` と固定幅整数、`Char` と `String`）の 2 つ以上に同じ trait を実装したときは、それらを制約・`dyn`・既定の実装を通して使えない（[ADR 0174](specification/0174-traits-for-built-in-types.md)）。
- 値の構造的な表示（`println`・`print`・`eprintln`・`to_string()`・`@derive(Display)`・失敗した `assert` の値）では、最上位の `String` と `Char` は中身をそのまま出し、配列・Map・Set・キュー・タプル・構造体・列挙型の中の `String` は `"…"`、`Char` は `'…'` で囲み、`\`・引用符・改行などの制御文字をエスケープする（`println(["a,b", "c"])` は `["a,b", "c"]`、`println(Some('x'))` は `Some('x')`。[ADR 0121](specification/0121-nested-string-display.md)）。
- `format` の `{}` と `to_string()` は `println` で表示できるすべての値を受け付ける。欄は `{位置:[[埋め文字]揃え][+][#][0][幅][桁区切り][.桁数][種類]}` で、位置は番号か名前（リテラルの書式で変数や定数を指す `{total}`）、幅と桁数は引数から取れる（`{:1$}`、`{:.digits$}`）。種類 `?` は入れ子の表示を最上位で示すデバッグ表示、`g`・`G` は有効数字の表記、桁区切りは `,` と `_`（[ADR 0123](specification/0123-format-every-value.md)）。
- パッケージはバージョン管理単位、モジュールは名前解決単位、名前空間はドット区切り。ファイルとモジュールの対応は src/foo/bar.shiki → foo.bar を既定にする。循環 import は初期版で禁止。値初期化は依存グラフで決まり、トップレベル副作用は原則禁止。const のみコンパイル時評価。
- import は明示的。prelude を最小化（基本型、Option/Result、基本トレイト等）。名前衝突は明示修飾または as で解消。グロブ import は限定的または lint。`import パス.{名前, ...}` は選んだ名前を修飾なしで使えるようにし（[ADR 0140](specification/0140-positional-structs-slices-and-selective-imports.md)）、選んだ名前付きのフィールドを持つ列挙子は `Rect { w: 1 }` と構築・分解でき、選んだ `pub macro` は `clamp!(x)` と呼べる（[ADR 0190](specification/0190-selected-record-variants-and-macros.md)）。`pub import パス.{名前, ...}` は選んだ `pub` の名前をこのモジュールの公開する名前にもする。再公開した名前は元の宣言と同じ実体（同じ型・同じ関数）で、連鎖とパッケージをまたぐ再公開もでき、言語サーバーと `shiki doc` は元の宣言を示す。モジュール全体・グロブ・`as` の再公開は書けず、宣言や他の import と重なる名前は SHK-N002、非公開の名前は SHK-N004 になる（[ADR 0167](specification/0167-selective-reexports.md)）。
- コンパイル時評価 `comptime`（0049）は純粋・停止性制限付き。型付き・衛生的マクロは AST と型情報の公式 API を使用し、名前捕捉や arbitrary IO を既定禁止。マクロ展開元の source span を追跡する。文字列置換マクロは採用しない。

## 5. 実行意味論とメモリ

### 5.1 評価

先行評価、左から右、call-by-value（値のコピーは観測できなければ省略可能）。純粋な式では同じ入力が同じ値・同じ定義済み failure を与えることを目指す。評価順に依存する副作用は保持する。最適化で例外的な trap、IO、浮動小数点意味論を変更しない。`F64` の超越関数（`sin`・`exp`・`ln`・`pow`・`hypot` など）は、すべてのターゲットが同じ fdlibm/musl 由来の実装でビット単位まで同じ結果を返す（[ADR 0135](specification/0135-shared-transcendental-functions.md)）。整数除算はゼロ方向への切り捨て、剰余は a = (a / b) * b + a % b を満たす。ゼロ除算や範囲外は下記 failure 規則。文字列の長さ・添字の単位は API 名で区別（byte_len, char_count, grapheme_count）。String に曖昧な整数添字を提供しない。

### 5.2 GC と値・参照セマンティクス

GC を標準採用する。所有権・ライフタイム注釈を通常のプログラムに要求しない。イミュータブル値束縛とオブジェクトの可変性は別概念であるため、次の規則を適用する。

| 対象 | 規則 |
| --- | --- |
| 数値、struct、ADT、Array、Map、Set | 値セマンティクス。代入や引数渡しによる観測可能な共有変更なし |
| let mut | 局所束縛の再代入・値更新（フィールドと要素への代入を含む）。別束縛への波及なし |
| Cell[T] | 明示的な共有状態、同一性あり。State effect。中身はデータだけで、タスクへ渡せない（[ADR 0148](specification/0148-shared-mutable-cells.md)） |
| Atomic/Mutex/Channel | 並行処理用の明示的共有 |
| Slice/View | 寿命を GC で保持する読み取り専用ビュー `Slice[T]`・`StrView`。`local` で外へ出ないことを示せる（[ADR 0252](specification/0252-local-borrows-and-zero-copy-views.md)） |
| MutableView | スコープ限定・排他的アクセスを保証するアフィンな借用（後期） |
| Tensor/Buffer | GC 管理ハンドル＋連続メモリ。CPU/GPU の大領域は専用 allocator |
| Resource[T] | file/socket/device 等の明示的クローズ、GC finalizer に依存しない |

実装は COW、構造共有、escape analysis、stack allocation、unboxing、unique reference の in-place update を自由に採用できる。ただし値の同一性・更新規則を変えない。処理系は局所変数を最後に読む箇所で値を移動し、ほかに持ち主のない配列・Map・Set・キュー・構造体を上書き更新する（`push`、`insert`、フィールドや要素への代入、更新構文）。最後の使用は関数ごとの生存解析で推論し、分岐、ループの次の反復、クロージャーの捕捉、`defer`、事後条件、関数やタスクへの引数を考慮する。コピーの要否は実行時の参照の数で決まるので、推論は性能だけに影響する。解放が観測できる値（クロージャー、イテレーター、リソース、型引数）は移動せず、有効範囲の終わりまで保持する。ただし、実装がどれもデータの構造体・列挙型であるソースのトレイトで制約した型引数はデータとして移動する（[ADR 0247](specification/0247-plain-type-parameters-and-native-variants.md)）。一意性の注釈はユーザーのコードにも標準ライブラリにも設けない。`shiki build --target native --explain` は更新がコピーになる箇所と理由を `SHK-B005` で示す（[ADR 0105](specification/0105-uniqueness-inference.md)）。ネイティブ GC の候補は世代別・並行 tracing GC、初期版は単純な実装または Rust の管理されたヒープを許容する。循環参照の解放、root 管理、write barrier、safepoint、FFI handle/pinning、外部メモリの会計を実装する。WasmGC ではホスト GC の利用を検討し、linear memory の buffer と managed object を区別する。linear-memory-only ターゲットには独自管理が必要。GC pause のリアルタイム上限は初期版の保証外。

`(a, xs[i]) = (x, y)` は複数の場所へ同時に代入する。左辺の添字を左から評価しながら範囲を確かめ、次に右辺をすべて評価し、最後に左の場所から順に書き込む。右辺は同じ個数のタプルで、個数か型が違えば `SHK-T001`、同じ変数やフィールドを 2 度書くと `SHK-N002`。添字の値が等しい場所は認め、右の代入が残る。範囲外の添字は `SHK-R007` で、どの場所も変わらない。`(xs[i], xs[j]) = (xs[j], xs[i])` は、ほかに持ち主のない配列を複製しない。組の入れ子と複合代入は認めない。`a[i..]`、`a[..<j]`、`a[..=j]` は `a[i..<a.len()]`、`a[0..<j]`、`a[0..=j]` と同じで、`a` を一度だけ評価してから書いた端を評価する。`a[..]` と、添字の外の `2..` は構文エラーになる。配列リテラルの `..e` は `Array[T]` の要素を展開する。要素を左から評価し、結果の配列を一度だけ確保する。定数の初期化式には書けない（`SHK-C001`）（[ADR 0359](specification/0359-practical-syntax-and-stdlib-additions.md)）。

`xs .= push(v)` は `xs = xs.push(v)` と同じ再代入を表す。`dbg!(expr)` は式を一度評価して標準エラー出力に記録し、元の値を返す。式自体のエフェクトは変わらない（[ADR 0321](specification/0321-reassignment-method-sugar-and-effect-transparent-dbg.md)）。

決定論的リソース管理には `using`/ `defer`（0048）またはスコープ付き API を用いる。解放は正常終了・エラー伝播・キャンセルで実行する。二重 close/use-after-close を防ぐため、リソースに限定してアフィン型（消費は高々一度）を使う。GC と型によるリソース管理は共存する。

### 5.3 数値 failure

固定幅演算のオーバーフローは debug/release で意味を変えない。標準 +,-,* は検査付きで失敗時に trap、`checked_add` は Result または Option、`wrapping_add` / `saturating_add` は明示。verified 関数で通常演算を使う場合はオーバーフローしないことを証明する。NaN は IEEE 754 の比較規則、F16/BF16 は対応する丸めを定義する。fast-math は明示 opt-in とし、厳密証明・再現性との非両立を診断する。未定義動作を safe code に認めない。

## 6. エラー・副作用・並行性

### 6.1 エラー

回復可能なエラーは Result[T,E]、欠損は Option[T]。例外による非局所的な制御フローを廃止する。後置 ? は Result の Err / Option の None を同じ種類の外側の関数へ早期返却。エラー型変換は明示 map_err または唯一の From 制約。エラーと不在を暗黙変換しない。panic/trap はバグ・資源枯渇・検査失敗等の回復不能な failure として区別し、通常の try/catch を設けない。ホスト例外は FFI 境界で Result に翻訳するか、翻訳できない場合 trap。実行時契約違反を通常の成功として扱わない。

`Option` と `Result` の `map` は成功値に純粋な関数を適用し、`and_then` は同種の型を返す関数を適用する。`Option.filter` は再利用可能な成功値を判定し、`or_else` は欠損時に代わりの `Option` を作る。`Result.ok()` と `err()` は対応する側の値を `Option` として取り出す。`unwrap_or_else` は欠損・失敗時だけ既定値を計算する。`unwrap()` と `expect(message)` は欠損・失敗時に `SHK-R003` のトラップを起こす。`map_or`・`is_some_and`・`is_ok_and`・`is_err_and`・`ok_or_else`・`xor`・`zip`・`flatten`・`unwrap_err`、`Int` の `isqrt`・`ilog2`・`gcd` など、`F64` の `mul_add`・`ln_1p` などはすべてのターゲットで同じ結果を返す（[ADR 0137](specification/0137-option-result-int-f64-methods.md)）。`Option.or`・`iter`、`Result.or_else`・`flatten`、`Iterator.map_while`・`counts`、`Array` の `retain`・`starts_with`・`last_index_of`・`chunks_exact`・`dedup_by_key`・`unique_by_key`・`set` と数値などの `join`、`Map.contains_value`、`String` の `char_indices`・`rsplit`・`count`・`trim_start_matches`、固定幅整数どうしの変換と `semver.Version` の順序も同様である（[ADR 0143](specification/0143-collection-text-and-conversion-methods.md)）。[Edition 2026 の型表](specification/edition-2026.json)に各メソッドの型を定める。

### 6.2 Effect System

v0.6 開発版で実装した非同期処理と外部操作の範囲は [ADR 0009](specification/0009-host.md) に記す。以下は長期の設計も含む。

型判定は概念的に Γ ⊢ e : T ! ε。ε は副作用の集合/行。局所可変値への観測不能な更新は純粋として許容し、外部へ逃げる可変状態は State。公開 API の effect は明示し、内部関数は推論可能。純粋関数の effect は空。上位効果への部分集合関係を許容する。高階関数は引数関数の effect を行変数で多相化（詳細推論は TBD）。

| Effect | 意味 |
| --- | --- |
| Console | 端末への IO |
| FileSystem | ファイル・ディレクトリ |
| Serial | シリアルポートの設定・受信・送信・終了。ホストポリシーの serial_ports でポート名を許可する |
| Network | TCP/UDP/HTTP 等 |
| Clock | 外部時刻 |
| Random | 外部エントロピー |
| Process | 子プロセス |
| Database | 外部 DB |
| LLM | AI 推論サービス |
| GPU | 外部デバイス操作 |
| State | 外部・共有状態の読み書き |
| Async | 非同期中断・タスク |
| Unsafe | 検査外操作・未検証 FFI |

~~~shiki
async fn read_text(path: String) -> Result[String, String]
  effects { Async, FileSystem }
{
  await Fs.read_text(path)
}

async fn get_data(address: String) -> Result[String, String]
  effects { Async, Network }
{
  await Http.get(address, "/data")
}
~~~

Effect は何をするかを示す静的契約であり権限そのものではない。実行は capability token とホスト policy によって制限する。ファイルは root/path、ネットワークは host/port、プロセスは executable/args 等に限定できる。デフォルト拒否。外部入力は検査し、制約付き型へ変換する。決定論的 seeded RNG は値として扱えば純粋に実装可能。外部 RNG は Random effect。

開発版の多相効果行と同期の Console 操作は [ADR 0050](specification/0050-effects.md)、型付きの独自操作と非同期タスクのハンドラーは [ADR 0060](specification/0060-host-effects.md) に従う。捕捉した操作だけを処理し、残る操作の効果と権限を検査する。継続は値として公開しない。同期の独自操作はネイティブ・WASM・JavaScript でも実行する（[ADR 0154](specification/0154-user-effects-on-every-backend.md)）。タスクを囲むハンドラーとホスト操作の差し替え、ポリシーで権限を渡すファイル操作はネイティブでも実行し、ハンドラーは WASM でも実行する（[ADR 0183](specification/0183-aot-files-and-task-handlers.md)）。ネイティブは `Cli.args`・`Cli.stderr`・`Cli.exit` と、ポリシーの `environment` で許可した `Env.get`・`Env.list` も実行し、`Cli.exit` の終了コードで終わる（[ADR 0209](specification/0209-native-cli-and-environment.md)）。`shiki check --policy` は名前をリテラルで書いた `Db.*` の呼び出しをポリシーの `databases` と照合する（[ADR 0210](specification/0210-database-policy-check.md)）。トレイトは `trait Handler[effect e]` のようにエフェクトパラメータを持てる。`impl Handler[Database] for App`、`dyn Handler[Database]`、`H: Handler[e]` が具体的なエフェクトを渡し、動的な呼び出しも引数のエフェクトを呼び出し元に求める。引数を省くとエフェクトなしになり、エフェクトの少ない実装は多い側のオブジェクトと制約に使える（[ADR 0470](specification/0470-trait-effect-parameters.md)）。

### 6.3 非同期・並行性

async fn の呼び出しは遅延 Task[T, ε] を返し、await または spawn で開始する（関数本体の副作用はその時点で発生）。型注釈の結果 T は await 後の型。Task を無制限に複製して同じ操作を二重実行しない。アフィンな Task/JoinHandle を推奨。構造化並行性を既定とし、親 scope は子タスク終了を待ち、失敗・キャンセル時に子をキャンセルして後始末する。タイムアウト、deadline、Channel、select、Semaphore、Mutex、Atomic、backpressure を提供する。`Task.join` は同じ型の結果を配列で、`Task.zip` は型の異なる結果をタプルで返す。`Task.all(items, limit, worker)` は要素ごとのタスクを最大 `limit` 個ずつの組で順に待ち、結果を要素の順の配列で返す。`worker` は名前付きの `async fn`、非同期クロージャー、または引数の位置に直接書いた、本体が非同期呼び出し1つのクロージャーで、後者は組を始める直前に要素ごとに適用してタスクの引数だけを評価する。保留中のタスクは値にならない（[ADR 0170](specification/0170-task-all-worker-closures.md)）。このクロージャーも引数をパターンで分解できる（[ADR 0223](specification/0223-task-all-worker-patterns.md)）。`async fn(x: T) -> R effects { Async, ... } { ... }` は非同期クロージャーで、値は async コールバックの型 `async fn(T) -> R effects { ... }` の関数になり、呼び出しは async コールバックと同じく `await` かスコープ付きのタスク操作に直接渡す。取り込みは同期のクロージャーと同じく作った時点の値の複製で、Send でなければならない。関数の本体にも `async fn` を宣言できる（[ADR 0199](specification/0199-async-closures-and-nested-async-functions.md)）。固有の `impl` と `trait` のメソッドも `async fn` にでき、`await x.m(...)` か `Task.join` などの引数に直接書く。トレイトの実装は宣言と同じく同期か非同期で、制約と `dyn` からも呼べる。`self` のない非同期のトレイトの関数は宣言できない（[ADR 0200](specification/0200-async-methods.md)）。`web.serve_async`・`web.serve_concurrent` のハンドラーの状態は非同期クロージャーで取り込み、`std.http` の `route_async`・`route_params_async`・`wrap_async` は要求を受け取って async コールバックを組み合わせる（[ADR 0201](specification/0201-async-routes-and-handler-state.md)）。タスク群の出力は引数の順に並び、先頭の終わっていないタスクの出力は実行中に書き出す（[ADR 0166](specification/0166-invariant-literals-task-zip-and-readable-counterexamples.md)）。チャネル・ロックの待ちと `Task.sleep` の上限は `max(10000, timeout_ms)` ミリ秒で、すべてのタスクがチャネル・ロック・子タスクを待って進めないときは待ちが `Err("deadlock: …")` で即座に終わる（[ADR 0136](specification/0136-wait-limits-and-deadlock-detection.md)）。ネイティブと WASM の AOT は 1 つのスレッドでタスクを順に進め、チャネル・`Mutex`・`Semaphore`・`Atomic` を同じ上限・文言・許可の順序・デッドロックの報告で動かす（[ADR 0181](specification/0181-aot-channels.md)、[ADR 0186](specification/0186-aot-locks-and-atomics.md)）。detached task は明示的な権限付き API に限定。

`Task.timeout(ms, task)` はほかのタスク操作に直接渡せる。入れ子の期限はそれぞれ `Result` を返し、内側だけが切れれば `Ok(Err("timeout"))` となる（[ADR 0323](specification/0323-composable-task-timeout.md)）。`Clock.handle` の中で開始した期限は、同じ時計で `Task.sleep(n)` が成功するたびに仮想時間で進む。JavaScript でも時計・乱数・ファイル読み取り・HTTP・データベースの操作をハンドラーで差し替えられる（[ADR 0324](specification/0324-js-builtin-effect-handlers-and-virtual-clock-timeouts.md)）。

`Iterator[T].next()` は `(Option[T], Iterator[T])` を返し、元の位置は再利用できる。効果を伴う `Stream[T]` と `async generator fn` が返す `AsyncStream[T]` は一度だけ走査し、`next()` と `await s.next()` はそれぞれ `Option[T]` を返す（[ADR 0325](specification/0325-effectful-async-generators-and-explicit-iter-cursor.md)）。

`Channel.try_send` と `Channel.try_recv` は空きや値を待たない。`Channel.select_from` は指定位置から巡回し、受信した元の添字を返す。`Watch[T]` は最新の値と世代を保持し、`Broadcast[T]` は購読ごとに読み取り位置を管理して、上書きで失った件数を `Lagged(k)` で通知する（[ADR 0326](specification/0326-nonblocking-channels-fair-select-watch-and-broadcast.md)）。

`Array[T]` の `par_map` と `par_filter` は入力順を保つ。`par_reduce` は 256 要素ごとに左から畳み込み、隣り合う部分結果を対にして結合し、最後に初期値と結合する。空配列では初期値を返す。コールバックは同期かつ純粋で、要素・結果・捕捉する値には `Send` と再利用可能性を要求する。`std.collections` の `collections.par_flat_map_chunks(count, size, f)` は `[0, count)` を `size` の倍数で区切り、`f(start, end)` が返す配列を `start` の昇順に連結する。境界は絶対位置で `end` を含まず、最後の範囲は短くてよい。`count` か `size` が 0 以下なら `f` を呼ばずに空配列を返す。コールバックの条件は `par_map` と同じで、`Sync` は要求しない（[ADR 0327](specification/0327-deterministic-data-parallel-array-operations.md)）。

共有可変値へのデータ競合を safe code で禁止し、Send/Sync 相当の trait と検査済み同期プリミティブを用いる。同期メモリモデルは初期版 sequential consistency の Atomics を既定とし、弱い順序は後期 RFC。await を跨ぐ排他借用・lock 保持は静的制限または lint。キャンセルは協調的、任意の瞬間の強制割り込みではない。ブラウザ・WASI の並列機能の有無によりシングルスレッド scheduler にフォールバック可能。デッドロック自由性は一般には保証せず、別の検証対象とする。

## 7. 形式検証

### 7.1 契約

v0.4 開発版は、`while` の入口・反復後の不変条件、`for` の各要素に対する条件、再帰とループの `decreases`、`newtype T = Int where ...` などの動的検査を提供する。`shiki prove` は純粋な整数・真偽値の関数を対象に、条件分岐・直接再帰・不変条件のある `while` から検証条件を生成する。[ADR 0007](specification/0007-verification.md) の対象外は未証明として扱う。

`shiki prove` は、`List` や二分木のような再帰的な列挙型について構造帰納法で性質を示せる。`decreases l` の列挙型の値は大きさ（構成子の数）で比べ、`lemma fn` の再帰呼び出しは帰納法の仮定になる。補題を呼ぶ関数は、補題が個別に証明されてはじめて証明済みになる（[ADR 0089](specification/0089-structural-induction-and-lemmas.md)）。

`std.proof.int` と `std.proof.array` は、`shiki prove` が証明した整数と `Array[Int]` の補題（除算と剰余の範囲、`abs`・`min`・`max`・`clamp`・`pow`、先頭 `n` 要素の和・個数・最大・最小、ソート済み、置換など）を持つ。`math.gcd`、`bytes.starts_with`・`ends_with`、`numeric.inf` は証明済みの `ensures` を持ち、呼び出し側はその結果について契約を仮定できる。再帰または早期 `return` のため契約だけで扱う呼び出し先に `ensures` がなく、証明に失敗したときは、その行に `hints`（テキストでは `hint:`）で呼び出し先を示す（[ADR 0094](specification/0094-verified-stdlib-contracts.md)）。

`shiki prove` は、要素が `Int` と `Bool` の配列を作る・書き換えるコードも検証する。対象は配列リテラル、`push`、`concat`、`slice`、`let mut` の配列、`a[j] = v` である。配列は値で、仮引数は常に入力の値を表す。`a.is_permutation_of(b)` は、同じ要素が同じ個数ずつあることを表す述語で、実行時にも評価する。検証では多重集合を公理なしの 1 段の展開で扱う（[ADR 0083](specification/0083-prove-arrays.md)）。

`shiki prove` は、文字列、`Map` と `Set`、`EnumSet` と `EnumMap`、固定幅整数とビット演算、invariant 付きの構造体と `newtype` も扱う。文字列は Unicode 文字列の理論で表し、`s.len()` は UTF-8 のバイト数ではなくスカラー値の個数として実行時と一致させる。`Map` と `Set` は表と長さの組で、長さはキーの有無が変わるときだけ変わる。`EnumSet[E]` は列挙子数 `N` のビットベクトル `(_ BitVec N)` で、`EnumMap[E, T]` は有限定義域 `D_e` 上の配列 `(Array D_e V)` で正確に表し、`m[e]` は常にトラップしない。固定幅整数はその幅のビットベクトルで、桁あふれ、ゼロ除算、範囲外のシフトを実行時と同じ検証条件にする。`S.try_from(...)` は不変条件が成り立つときだけ `Ok` になり、`unwrap` は `Some`／`Ok` であることを検証条件にする。反例は、入力の Map・Set を実在する有限の値に制限して確かめたものだけを報告する（[ADR 0092](specification/0092-prove-rich-types.md)、[ADR 0110](specification/0110-enum-set-and-map.md)）。ビットフィールドの入力はフィールドの上限を仮定し、`to_bits`、`from_bits`、`with_<フィールド>` は配置から直接ビットベクトルの式にするので、往復や書き込みの成否を証明できる（[ADR 0108](specification/0108-bitfields-and-endian-integers.md)）。

`shiki prove --proof-terms --trust checked|solver` は、線形整数のカーネルで閉じない VC（非線形算術、量化子、配列、列挙型、再帰関数）にも独立に検査した証拠を求める。関数ごとに `kernel`、`lean-checked`（出力した Lean 4 の定理をタクティクで閉じた）、`proof-tree-checked`（Z3 の証明木を Shiki が推論ごとに再検査した）、`solver-trusted`（`--solver z3|cvc5|z3,cvc5` の全ソルバーが unsat）の最も強い段階を報告し、スキーマ 3 の証明書に記録する。カーネル以外を `kernel_checked` と表示することはない。`--emit-lean` は一般の VC も Lean 4 の定理として出力し、閉じなかった定理だけを `sorry` にして数を報告する。`formal/Shiki/Semantics.lean` は純粋な整数・真偽値・分岐の核について、VC の妥当性から事後条件の成立を導く健全性定理を `sorry` なしで示す（[ADR 0095](specification/0095-proof-terms-and-lean4-export.md)）。

| 構文 | 意味 |
| --- | --- |
| requires P | 呼出時に P を成立させる |
| ensures Q | 正常に戻るとき Q が成立する。result を参照可 |
| invariant I | 型の安定境界またはループ開始・各反復で I |
| assert P | そのプログラム点の証明義務 |
| decreases t | well-founded measure による停止性。t は Int または列挙型の値（構成子の数、ADR 0089） |
| modifies r | 変更できる外部状態の範囲（frame condition） |
| old(e) | 関数開始時点の e。可変状態の論理スナップショット |
| ghost | 証明専用、実行結果に影響できない（`ghost fn`、ADR 0074） |
| theorem / lemma | 命題と証明（`lemma fn` は Z3 で示す補題、ADR 0089） |
| forall / exists | 量化式 |
| by | 明示証明ブロック |
| assume / axiom | 信頼境界として明示。通常の verified プロファイルで禁止 |

契約式は純粋、well-defined でなければならない。requires は caller の義務・callee の仮定、ensures はその逆。Result を返す関数では Err も正常な戻り値として契約対象、成功時のみの条件は match で表す。trap や divergence が可能な部分正当性証明を total correctness と混同しない。total を宣言する場合は停止性と trap 不在も要求する。invariant は生成・公開操作終了・外部への escape で成立し、内部の一時破壊は外部観測不能であると証明する。loop invariant は初期化・保存・終了条件との関係を検証。modifies に記載のない場所は不変、エイリアスも考慮する。外部状態を読む関数の ensures は環境仮定に依存するため、モデル化と信頼境界を明示する。

~~~shiki
fn divide(a: Int, b: Int) -> Int
  requires b != 0
  requires !(a == Int.MIN && b == -1)
  ensures result == a / b
{
  a / b
}

fn sum(n: Int) -> Int
  requires 0 <= n && n <= 1000
  ensures 2 * result == n * (n + 1)
{
  let mut total = 0
  for i in 0..<n
    invariant 0 <= i && i <= n && 0 <= total && total <= 500500
    invariant 2 * total == i * (i + 1)
    decreases n - i
  {
    total += i + 1
  }
  total
}
~~~

`shiki prove` は `divide` と `sum` を proven と報告する。`Int` は 64 ビットの整数なので、`sum` は `n` の範囲と途中の和の上限を不変条件に書いて、加算があふれないことを示す。

### 7.2 検証プロファイル

| プロファイル | 動作 |
| --- | --- |
| typed | 通常の型・effect・網羅性検査。実行可能な契約は checked と同様に実行時検査 |
| checked | 実行可能な契約を挿入し、失敗を ContractViolation trap として報告。動的 refinement の fallible constructor を提供 |
| verified | 注釈された検証対象の義務がすべて証明され、依存する仮定がポリシーで許可される場合のみ成功 |
| strict | verified に加え対象モジュールの trap 不在・要求された停止性、未証明依存や unsafe/axiom の禁止を要求 |

開発時に型付き Hole を許しても executable/release では失敗する。証明失敗・unknown・timeout は verified/strict でエラー。SMT の UNSAT は公理・翻訳・solver の信頼度に依存する。verified と kernel-checked は異なる status。証明義務のない通常コードは typed と表示し、プロジェクト全体が形式検証済みと誤表示しない。実行時に評価できない量化・証明式は checked では明示的な未検証状態とし、黙って成立と仮定しない。Refinement の生成は全プロファイルで安全性を保証する（動的検査または静的証明）。契約チェック削除は証明済みで対象意味論に整合する場合のみ。

### 7.3 証明機構・信頼境界

v0.8 開発版は自然数の加法等式を対象に、先行引数に依存する等式型、証明項検査、公理の追跡、証明書の再検査と証明の消去を提供する。有限グラフの安全性検査を別のコマンドで行う。[ADR 0011](specification/0011-kernel.md) に現在の範囲を記す。

1. Typed IR から Verification IR に SSA/制御フロー、型、effect、メモリ・整数・浮動小数点モデルを保存して lowering。
2. weakest precondition / symbolic execution による VC（verification condition）生成。呼出契約、loop invariant、alias/frame、境界・overflow の義務を含む。
3. SMT-LIB 2 を通じて Z3 等の外部 solver を使用。適用可能な理論（整数、bitvector、配列、ADT、浮動小数点）を正確に選択。実数近似は仮定として区別。
4. 結果は proven / disproven / unknown / timeout / assumed / kernel_checked 等の構造化状態。反例は抽象モデルからの候補であり、実行再現可能性を明記。
5. 長期的には小さな proof kernel が明示的証明項または外部証明書を独立検査する。証明証明書を検査できない solver 結果は solver-trusted と表示。証明キャッシュの鍵に IR、契約、依存、solver/kernel バージョン、理論、設定を含める。

Lean 風の Prop、Pi/Sigma 型、帰納型、等式、induction/intro/exact/apply/rewrite/simp/omega/auto を段階導入。論理体系は依存型理論（宇宙階層、positivity、停止性検査）を候補とし、具体的 calculus は TBD。証明項の検査を tactic 実行から分離。proof irrelevance と proof erasure は実行領域と証明領域の分離を条件とする。非停止の実行関数を無条件に論理内の全域関数としない。任意 IO・LLM・unsafe を論理上の公理に昇格させない。

~~~shiki
theorem add_comm(a: Nat, b: Nat): a + b == b + a
by {
  simp
}
~~~

現在の tactic は `exact`・`apply`・`trans`・`symm`・`rfl`・`simp` で、`shiki prove` は上の定理を kernel_checked と報告する。`induction`・`omega`・`auto` などは上記の段階導入の対象で、まだ使えない。

### 7.4 Shiki 自体の形式化

Lean 4 でコアの構文・型判定・小ステップ意味論・effect・契約規則を定義し、progress（定義された failure を含めた精密な定理）/preservation、substitution、effect soundness、VC soundness、proof erasure、選択した最適化の意味保存を証明する。Lean の仕様と Rust 実装の対応は、共通テストベクトル・参照 evaluator・差分テストで検証し、実装同値性の完全証明は別目標。言語仕様の証明だけで生成機械語まで検証済みとは主張しない。

### 7.5 状態機械・時間論理（後期）

Type State で許可される操作順序を型で記述。状態を変更するハンドルはアフィンにして旧ハンドルの再利用を防ぐ。外部装置の故障・通信切断・再起動は Result と状態遷移でモデル化する。TLA+ 的な state machine、temporal logic、Safety/Liveness、deadlock/termination を別層で導入。有限モデル検査と一般的な証明を区別し、fairness の仮定を明示する。ハードウェア安全性には物理的インターロックも必要で、プログラム証明だけでは保証しない。

## 8. 数値・科学・データ

v0.5 開発版は `Quantity[F64, U]`、固定形状の `Tensor[F32, ...]` と `Tensor[F64, ...]`、行列積、集約、数値 CSV を実装する。CPU は x86-64 の SSE2 またはスカラー実装を用いる。オプションの WebGPU 機能では F32 テンソルの要素ごとの加減乗算を提供する。[ADR 0008](specification/0008-science.md) に精度と比較試験を記す。テンソルと `F64` のスカラーは `+`・`-`・`*`・`/` で要素ごとに計算でき、スカラーを左に置けるのは `*` と `+` だけである（[ADR 0145](specification/0145-tensor-scalar-operators.md)）。以下には将来の設計も含む。

### 8.1 数値計算

整数意味論は第5.3節に従う。F32/F64 は IEEE 754 に準拠する意味論を既定とし、F16/BF16 はハードウェア非対応時に software emulation。BigInt/Nat/Rational の厳密演算、BigFloat の精度と丸めモード、Decimal の scale/rounding を明示。`std.exact` の BigInt・Rational・Decimal は同じ型どうしの四則（Decimal の除算は scale と丸めを明示するメソッドのみ）・比較演算子と数としての表示を持ち、0 除算と 1,048,576 バイトの上限超過はトラップ（[ADR 0245](specification/0245-larger-exact-numbers.md)）。汎用の数式処理は標準の中核に含めない（[ADR 0086](specification/0086-exact-arithmetic-and-quad.md)）。Complex[T]、Interval[T]（外向き丸め）、Uncertain[T]（不確かさと相関の扱いを明示）、統計・乱数 API。NaN/Infinity は明示分類、Hash/Eq/Ord の整合性のため float key には total-order wrapper を要求する案。浮動小数点の証明には bit-precise モデルまたは誤差境界証明を使用。

### 8.2 物理量・単位

`Quantity[T, U]` を型レベルの次元付き値として定義。U は SI の質量・長さ・時間・電流・温度・物質量・光度の指数ベクトルと scale、必要に応じて量の kind を持つ。加減算は同じ次元と互換 kind、乗除算は次元指数の加減。単位変換は明示し、Celsius のような affine unit と温度差を区別する。Celsius・Fahrenheit で書いた温度の積・商・累乗は拒否し、Kelvin の型に入れてから計算する（[ADR 0138](specification/0138-literal-patterns-scoped-variants-and-unit-offsets.md)）。角度・無次元量の区別は kind で検討。単位情報は静的に消去可能だが、I/O で単位メタデータを保持できる。

~~~shiki
fn main() effects { Console } {
  let voltage = Quantity[F64, Volt](3.7)
  let current = Quantity[F64, Ampere](2.0)
  let power: Quantity[F64, Watt] = voltage * current
  println(power)
}
~~~

`3.7 V` などのリテラル sugar は将来提案。誤差伝播は統計モデル・相関仮定を宣言し、単純な ± が厳密区間か標準不確かさかを曖昧にしない。

### 8.3 Array / Tensor / GPU

- `Bytes` は不変のバイト列で、`ByteBuf` で連結・編集する。`Bytes.from_utf8(text)` で符号化し、`b.to_utf8()` で検証して復号する。従来の `Array[Int]` との変換では各値を 0〜255 に制限する（[ADR 0342](specification/0342-dense-bytes-unified-image-and-rgba.md)）。
- `Array[F32]` は単精度、通常の `Array[Complex[F64]]` は実部・虚部の順に連続格納できる。添字とスライスの長さは要素単位で数える。`Complex.from_polar(r, theta)`、`z.sqrt()`、`z.exp()`、`z.to_polar()` などを提供する。単位や微分情報を持つ値は情報を保持する。
- `Matrix`、`NDArray`、`Tensor` は連続した行優先データを `as_slice()` で共有できる。変更時には共有元を保持する。非連続の配列、デバイスからの転送、型変換ではコピーを伴うことがある。`to_tensor(template)` は行数と列数を別々に照合する（[ADR 0343](specification/0343-packed-numeric-storage-and-complex-methods.md)）。
- `NDArray` と `linalg.Matrix` の `+`・`-`・`*`・`/`・単項 `-` は要素ごとの演算で、形が合わなければ `SHK-R012` で停止する。同名のメソッドは `Err` を返す。2 階の要素は `a[(i, j)]` で読む（[ADR 0485](specification/0485-array-operators-and-numpy-functions.md)）。
- Vector[T,N]、Matrix[T,M,N]、Tensor[T,Shape]。Shape は型レベル Nat のリスト。動的 shape は existential/dynamic tensor と Result による検査を提供。以下の形状引数の短縮表記は仕様案。
- DType: 整数、F16/BF16/F32/F64、complex、必要に応じ量子化型。Device: CPU、GPU backend、device id。CPU は contiguous row-major を既定、stride/transpose/view を明示。broadcast は静的計算可能なら型で、そうでなければ実行時検査。reshape は要素数一致を要求。
- v1.9 開発版では 1 次元の FFT・逆 FFT と [単位付きの信号解析例](examples/fft/signal.shiki) を実装した。正規化、長さ、丸めの規則は [ADR 0022](specification/0022-fourier.md) に従う。
- v1.10 開発版では、密行列の連立方程式と最小二乗法を CPU で実行する。[ADR 0023](specification/0023-linear-systems.md) に形状、数値ランク、丸めの規則を記す。
- SIMD は可搬な明示 SIMD 型 `Simd[T, N]`（[ADR 0328](specification/0328-portable-explicit-simd-types.md)）。全ターゲットで同じ結果になり、ネイティブでは C ランタイムがハードウェア SIMD 命令を使う。CPU BLAS/LAPACK、疎行列 CSR/CSC/COO、FFT、線形代数（分解・固有値・連立方程式）、ODE、最適化（勾配法、焼きなまし、ベイズ最適化等）、統計、補間、曲線フィッティング。
- v1.11 開発版では純粋な関数について、F64 とその配列を入力とするスカラー損失の逆モード自動微分を実装した。微分不能点と停止規則は [ADR 0024](specification/0024-autodiff.md) に従う。`grad`・`value_and_grad`・`hvp` の入力は、`F64`・`Array[F64]`・テンソルを入れ子にしたタプルと構造体（不変条件と非公開フィールドを持たないもの）にもでき、勾配は同じ形で返す。`t.map(f)` はテンソルの各要素に `F64` の純粋な関数を適用して精度 `D` に丸め、勾配も要素ごとに伝える（[ADR 0165](specification/0165-tensor-map-and-structured-gradients.md)）。
- v1.12 開発版では静的形状のテンソル、行列積と勾配を扱う。規則と GPU 対応範囲は [ADR 0025](specification/0025-tensor-grad.md) を参照。
- v1.13 開発版は純粋な Shiki の [標準モジュール](specification/0026-standard-modules.md) で学習、数値計算、回帰を提供する。
- `Array[F64]` の一括演算（`add`、`sub`、`mul`、`div`、`scale`、`add_scaled`）、ずらした配列（`shift`、`shift2d`、`roll2d`）、マスクによる選択（`Array[Bool].select`）、行優先の 2 次元格子の 3 × 3 ステンシル（`stencil2d`）を提供する。各要素は決まった順の IEEE 754 演算で計算し、全バックエンドで同じビット列になる。変更しない値だけを捕捉するクロージャーは、インタプリタの数値高速経路で呼び出し先に展開し、ネイティブの direct 経路でも Rust のクロージャーとしてコンパイルする。`std.pde` は行列を組み立てないラプラシアン、一次風上差分の移流、非線形問題の陽的時間発展（Euler、SSP-RK2、SSP-RK3）を持つ。格子は 1,048,576 セル、組み立てた演算子と疎行列は 262,144 行・非零要素 2,097,152 個まで（[ADR 0090](specification/0090-fast-closures-and-stencils.md)）。数値高速経路は名前付き関数の呼び出しも展開し、ループの中の `return`、`Int`・`Char`・`Bool` のリテラルの `match`、`<<`・`>>`、`F64` の `to_int().unwrap()` も命令列にする（[ADR 0224](specification/0224-numeric-path-functions-return-match.md)）。タスクと期限の中でも使い、取り消しは反復 256 回ごとに確かめる（[ADR 0226](specification/0226-numeric-path-in-tasks.md)）。木の評価器の軽量化は [ADR 0225](specification/0225-lighter-tree-walking-evaluator.md) に従う。
- 配列とその入れ子、`Vector[T, N]`、`Matrix[T, M, N]` に要素ごとの `+ - * /`、単項の `-`、`< <= > >=`（結果は `Bool` の配列）を使える。片方がスカラーなら全要素に広げる。`==` と `!=` は値全体を比べて `Bool` を返す。`Vector` と `Matrix` の形状の違いは型エラー `SHK-T009`、`Array` の長さの違いは実行時エラー `SHK-R007` になる。`Quantity` の配列は要素ごとに次元を検査する。行列積は `@` ではなく `m.matmul(b)` と `m.mul_vec(v)` で書き、スウィズルは扱わない。`Vector` と `Matrix` は実行時には `Array[T]` と行の配列で、全ターゲットがクロージャーを使わない一括の経路で計算する（[ADR 0107](specification/0107-elementwise-vectors-matrices.md)）。
- 自動微分: forward/reverse、純粋な関数を対象とし、不連続点、custom derivative、stop-gradient の意味を明示。GPU カーネルは制限された subset（GC allocation・任意 IO・動的 trait dispatch 等を禁止）。初期は CPU backend、WebGPU/CUDA/Metal を段階提供。同期、device transfer、in-place aliasing、mixed precision accumulation を明示。
- 並列 reduction の演算順、FMA、アルゴリズム、backend、seed を記録可能にする。bitwise reproducibility は明示プロファイルで対応し、異種 GPU 間に無条件で保証しない。

~~~shiki
fn matmul[const M: Nat, const K: Nat, const N: Nat](
  a: Tensor[F32, M, K],
  b: Tensor[F32, K, N]
) -> Tensor[F32, M, N] {
  a.matmul(b)
}
~~~

### 8.4 表形式・信号

DataFrame[Schema]、Series[T]、TimeSeries[T]、Signal[T]。Schema は列名・型・nullable を表現し、欠損は Option。列選択、filter、join、group_by、aggregate、lazy query、streaming。静的スキーマの列誤りは型エラー、動的データは schema validation。CSV/TSV、Arrow、Parquet、HDF5 等は公式拡張。Arrow / C Data Interface で zero-copy を検討し、owner lifetime と alignment を保証。Plot API は可視化仕様を値として返し、Notebook が描画する。時系列は timestamp、sample period、単位、校正情報を保持できる。波形データに別の汎用配列言語機構を作らない。

## 9. 標準ライブラリとAI

新しい公開 API の設計と既存 API の移行をレビューする際は、[ADR 0067・標準 API の設計規約](specification/0067-stdlib-api.md)を参照する。既存の宣言と挙動には各機能の仕様と[互換性方針](specification/0013-compatibility.md)を適用する。

[開発計画](docs/src/content/docs/reference/roadmap.md) に、現在使える機能、学習と推論の段階、分野別の検証例を記す。

`std.text` の単語分割と大文字・小文字は Unicode に従い、`std.regex` の `Match.start`・`end` は Unicode スカラー単位（`byte_start`・`byte_end` は UTF-8 のバイト位置）とする。`std.xml` の数値文字参照、`std.serde` の非有限値と整数値の浮動小数点数、CSV の末尾の空行、`gamma`・`binomial` などの扱いは [ADR 0134](specification/0134-std-unicode-numeric-and-format-fixes.md) に従う。`std.regex` は回数指定の繰り返しを始めない `{` を RE2 と同じく文字として読み、不正なパターンの `Err` に構文解析器の理由を付ける（[ADR 0222](specification/0222-regex-literal-braces.md)）。JSON・CSV の純粋な変換は 16 MiB と 1,048,576 個の値・セル、1 回のバイト列は 16 MiB（Wasm では 1 MiB）まで扱い、`serde.parse_json` はホストで読む（[ADR 0221](specification/0221-larger-standard-library-limits.md)）。

v1.14 開発版の型付き変換、日時、国際化の範囲を [ADR 0027](specification/0027-data-time.md) に記す。CSV の方言（引用符、見出しの有無、BOM、未知の列）を指定する型付き変換と、`FileSystem` 効果によるレコード単位の逐次読み込み（`std.csv`）は [ADR 0079](specification/0079-csv-stream.md) に従う。ファイル・標準入出力・TCP・メモリ上のバッファに共通の組み込みトレイト `Reader` / `Writer`（効果はハンドルの型と総称関数の具体化で決まる）、バッファ付きのファイル書き込み、`{a,b}` を展開し走査中に枝刈りする `fs.glob` は [ADR 0082](specification/0082-io-udp-glob.md) に従う。

v1.15 開発版の画像とファイルのバイト列操作は [ADR 0028](specification/0028-images.md) に従う。

v1.16 開発版の物理量と図の表示・保存は [ADR 0029](specification/0029-plot.md) に従う。

v1.18 開発版では [総称実装と契約](specification/0031-generics.md)、[整数幅と低精度の演算](specification/0032-precision.md)、[型付き外部応答とタスクグループ](specification/0033-host.md)、[複数ファイルの検査と計測](specification/0034-tools.md)、[代数的データ・依存型・時相条件の検証](specification/0035-verification.md)、[構文回復・複数診断と所有権](specification/0036-diagnostics.md)、[署名付きの取得](specification/0037-mirror.md)、[循環グラフの一時ヒープ](specification/0038-graph-lifetime.md) の範囲を実装する。各設計記録に対象と制限を示す。

v1.17 開発版は [ADR 0030](specification/0030-portable-science.md) に従い、2階微分、対応GPUでの倍精度、重回帰と多クラス分類、7言語への表示切替、形式変換・日時・画像処理の単体ビルドを提供する。

開発版の再現可能な乱数、OS 乱数および暗号処理は [ADR 0059](specification/0059-crypto.md) に従う。HTTP のメッセージ、接続、TLS 終端と HTTP/2 を [ADR 0061](specification/0061-http.md)、WebSocket のセッションを [ADR 0062](specification/0062-websocket.md) に定める。

実行中のホストの情報（プラットフォーム、ホスト名、PID、作業・ホーム・一時ディレクトリ）、`files.root` の中に作る一時ファイルと一時ディレクトリ、SIGINT・SIGTERM・SIGHUP の待機と HTTP サーバーの段階的な停止は [ADR 0081](specification/0081-os-system-signals.md) に従う。いずれもポリシーで項目ごとに許可し、対応しない実行環境ではビルド時に拒否する。

科学データとバイナリ形式（TIFF の多ページ読み込みと書き出し、Parquet、NetCDF classic・64 ビットオフセット、Zarr v2/v3、MessagePack、Protocol Buffers）、ファイルの単位文字列から静的な単位を持つ `Quantity` への変換、`std.geo` の EPSG 地図投影（UTM、Web メルカトル、横メルカトル、ランベルト正角円錐、アルベルス正積円錐）は [ADR 0100](specification/0100-scientific-and-binary-formats.md) に従う。新しい依存は加えず、パスを受け取る関数はすべて FileSystem 効果とファイル方針を通る。

独立に有効化できる通信機能の試作として [HTTP/3 クライアント](specification/0063-http3.md) と [WebRTC DataChannel のループバック](specification/0064-webrtc.md) を提供する。両者の UDP 権限は個別に指定する。許可した待受アドレスと相手とだけ通信する `Udp` ソケットは [ADR 0082](specification/0082-io-udp-glob.md) に従い、ポリシーの `udp` で許可する。

ドライバーに依存しないデータベース操作 `Db.query`・`Db.execute`・`Db.begin`・`Db.query_in`・`Db.execute_in`・`Db.commit`・`Db.rollback` は [ADR 0102](specification/0102-database-trait-and-drivers.md) に従う。ゲストはポリシーの `databases` に登録したデータベースと文の名前、型付きの位置パラメータ（`Int`・`F64`・`Bool`・`String`・バイト列・`time.Timestamp`・`Option`）だけを渡し、どのドライバーにも任意の SQL を実行する経路はない。SQLite のファイルと、TLS・SCRAM-SHA-256・接続プールを備えた PostgreSQL v3 プロトコルのドライバーを提供し、`Db.handle` でサーバーなしに同じ型付きの変換を試験できる。ライブラリは SQL を `shiki.toml` の `[statements]` で配布でき、アプリはポリシーの `statements_from` にそのライブラリの名前を書いて許可する。内容は `shiki.lock` が固定し、`shiki policy bundle` が実行ファイル用の完結したポリシーを書く（[ADR 0474](specification/0474-library-sql-policy.md)）。

### 9.1 レイヤー

Edition 2026 で標準の文字列メソッド、失敗を Option で返す Int 演算、Array・Map・Set・Iterator・Option・Result のメソッドを型検査器と共通の定義から公開する。並べ替えの補助として、配列の `binary_search`・`binary_search_by_key`（最も左の一致か挿入位置を `Result[Int, Int]` で返す）、配列とイテレータの `partition`・`group_by_key`・`top_k`・`bottom_k`（二分ヒープで O(n log k)）とその `_by_key` 版を持つ。`sort_by_key` などのキーにはタプルと `std.order.Reverse` を使え、`(a, order.Reverse(b))` で複数キー・降順に並べる（[ADR 0091](specification/0091-sorting-helpers.md)）。`group_by(f)` は離れた要素も含めて `Map[K, Array[T]]` にまとめ、隣り合う要素だけをまとめる `group_by_key` と区別する。`sorted_desc`、組のイテレータの `to_map`、比較の結果をつなぐ `Int.then`、`Deque.from(配列)` は [ADR 0359](specification/0359-practical-syntax-and-stdlib-additions.md) に従う。`shiki compat --against edition.json` は指定された基準にあるメソッドの削除や型変更を診断する。

core/prelude は小さく、OS 非依存。std は公式汎用機能、science/AI/SQL/GPU 等の重量級機能は同じ公式エコシステムの feature-gated packages に置ける。API の有無は target capability に基づく。下記名前空間は公開 API の目標であり、すべてが単一バイナリに組み込まれるという意味ではない。

| 名前空間 | 主な機能 |
| --- | --- |
| std.core, std.collections, std.iter | Option/Result、Array/Map/Set、iterator/generator |
| std.order | 降順・複数キーの並べ替えに使う `Reverse`（[ADR 0091](specification/0091-sorting-helpers.md)） |
| std.text, std.regex, std.bytes | Unicode、正規表現、バイナリ |
| std.i18n | ロケール、翻訳リソース、複数形、数値・通貨・日時の表示 |
| std.time, std.uuid, std.ulid, std.nanoid | Date、UTC Timestamp、Duration、timezone、UUID（v3/v4/v5/v7、nil/max）、ULID（単調生成）、nanoid |
| std.serde.json/yaml/toml | 型付き encode/decode、schema、versioning |
| std.hash, std.crypto | Hash、SHA-2/3、BLAKE3、xxHash（XXH64/XXH3-128）、SipHash-2-4、MD5・SHA-1（互換性専用）、逐次 Hasher、HMAC（SHA-256/512）、CSPRNG、TLS primitives |
| std.jwt | RS256・ES256 の署名と検証、JWKS からの鍵選択。鍵の種類・曲線・用途・アルゴリズムと指定された `kid` に一致する鍵が一つのときだけ検証する。`exp` の必須化、未来の `iat` の拒否、発行後の最大経過時間を指定できる（[ADR 0331](specification/0331-jwt-rs256-es256-jwks-and-claim-policies.md)） |
| std.fs, std.io, std.path, std.env | ファイル、バッファ、環境、ストリーム（Reader / Writer、バッファ付き書き込み、glob、[ADR 0082](specification/0082-io-udp-glob.md)）、位置を指定した読み書き（[ADR 0381](specification/0381-file-random-access.md)） |
| std.compress, std.archive | gzip・zstd・zlib・deflate・tar・zip、上限付きの一括処理とストリーム（[ADR 0382](specification/0382-streaming-compress-and-archive.md)） |
| std.process | argv ベース子プロセス、stdin/out/err、終了 status、timeout |
| std.ui | Notebook のウィジェット（既定値を返す純粋関数）と表・画像・Markdown 出力（[ADR 0101](specification/0101-interactive-notebook.md)） |
| std.sys | プラットフォーム・ホスト名・PID・作業ディレクトリ等の情報、files.root 内の一時ファイルと自動削除、SIGINT/SIGTERM の待機と HTTP の段階的停止（[ADR 0081](specification/0081-os-system-signals.md)） |
| std.async, std.sync | Task、Channel、Cancellation、同期 |
| std.net, std.http, std.websocket | DNS、TCP/UDP、TLS（`Tcp.connect_tls` を含む）、HTTP（`StatusCode` enum を含む、ADR 0093）、WS クライアント/サーバー |
| std.scpi, std.modbus, std.mqtt, std.opcua | 計測器・産業装置プロトコル（VISA/SCPI・USBTMC、Modbus TCP/RTU、MQTT 3.1.1、OPC UA 初期読み取り専用サブセット、[ADR 0103](specification/0103-instrument-protocols.md)） |
| std.rpc | 型付き RPC、WIT、gRPC/protobuf（拡張） |
| std.sql, std.db | typed parameters、transaction、SQLite と PostgreSQL の driver、構造化した `DbError`（[ADR 0102](specification/0102-database-trait-and-drivers.md)） |
| std.math, std.units, std.stats | 数値、単位（ファイルの単位文字列の解析と Quantity への変換、[ADR 0100](specification/0100-scientific-and-binary-formats.md)）、統計（確率分布トレイト・検定・多重比較・KDE・ブートストラップ・MCMC、[ADR 0096](specification/0096-stats-distributions-and-tests.md)）、整数論（冪剰余・逆元・素因数分解・篩、[ADR 0086](specification/0086-exact-arithmetic-and-quad.md)） |
| std.proof.int, std.proof.array | `shiki prove` が証明した整数と配列の補題・ghost fn（[ADR 0094](specification/0094-verified-stdlib-contracts.md)） |
| std.exact, std.numeric | 多倍長数の演算子と表示、外向き丸めの区間の初等関数と集合演算（[ADR 0391](specification/0391-interval-elementary-and-set-ops.md)）、補間・積分（適応型 Gauss–Kronrod、無限区間）・常微分方程式・範囲付き非線形最小二乗と共分散（[ADR 0086](specification/0086-exact-arithmetic-and-quad.md)、[ADR 0097](specification/0097-linalg-sparse-direct-and-constrained-opt.md)） |
| std.tensor, std.simd, std.linalg, std.sparse, std.pde | Tensor、SIMD、線形代数（対称・エルミート行列の昇順の固有値〔[ADR 0380](specification/0380-symmetric-and-hermitian-eigensolvers.md)〕、非対称固有値・SVD・擬似逆行列・ランク・条件数）、疎行列（反復法と fill-in 削減付き疎直接 Cholesky/LU）、PDE 直接・反復解法・ステンシル・風上移流（[ADR 0090](specification/0090-fast-closures-and-stencils.md)、[ADR 0097](specification/0097-linalg-sparse-direct-and-constrained-opt.md)） |
| std.optimize, std.gp, std.signal | 最適化（L-BFGS-B・制約付き最適化を含む、[ADR 0097](specification/0097-linalg-sparse-direct-and-constrained-opt.md)。段階実行は [ADR 0374](specification/0374-optimize-stateful-step.md)）、ガウス過程回帰・ベイズ最適化、信号処理、画像の平滑化と連結成分のラベル付け |
| std.geometry | 2 次元・3 次元の凸包、回転行列、四元数、剛体変換 |
| std.data | DataFrame、Arrow、Parquet、HDF5 |
| std.tiff, std.parquet, std.netcdf, std.zarr | 多ページ TIFF、Parquet（std.data と std.columnar に接続）、NetCDF classic、Zarr v2/v3 の純粋な読み書き（[ADR 0100](specification/0100-scientific-and-binary-formats.md)） |
| std.hdf5 | HDF5 のグループ・属性・数値と文字列のデータセットを Python なしで読む（[ADR 0379](specification/0379-hdf5-pure-rust-reader.md)）。等間隔の信号の書き込みは h5py を使う（[ADR 0054](specification/0054-timeseries.md)） |
| std.msgpack, std.protobuf | MessagePack、Protocol Buffers のワイヤー形式と `.proto` スキーマ（[ADR 0100](specification/0100-scientific-and-binary-formats.md)） |
| std.geo | 緯度経度、Geohash、GeoJSON、WGS 84・GRS80 楕円体と EPSG 地図投影（[ADR 0100](specification/0100-scientific-and-binary-formats.md)） |
| std.proof | 論理、定理、証明 tactic、契約 |
| std.test, std.log, std.trace | testing、property test、structured log、trace |
| std.ai, std.mcp | LLM、embedding、tool calling、MCP |
| std.vector | ベクトル演算、厳密・HNSW 近似検索、チャンク分割、BM25、RRF（[ADR 0077](specification/0077-vector-search.md)） |
| std.special, std.fft | 特殊関数・Voigt 分布・直交多項式、実数・複素数の多次元 FFT、周波数軸と Hilbert 変換 |
| std.integrate, std.autodiff | 標本列の積分（座標 x、値 y の順）、Gauss 求積、球面積分、双対数の前進モード、ヤコビ行列と疎な微分 |
| std.ffi | `extern "C"` 宣言用の C の `int`（`CInt`）と、呼び出し側が長さを決める出力配列 `Out[T]`、状態コードの判定（[ADR 0375](specification/0375-extern-c-output-arrays-and-handles.md)） |
| std.js | JavaScript が中身を見ずに保持する値 `Opaque[T]`。`--target js` の公開関数は変換せずに受け渡し、他の実行先では 1 フィールドの構造体として扱う（[ADR 0483](specification/0483-javascript-reachable-runtime-and-opaque-handles.md)） |
| std.plot, std.plot.export | 単位付き座標軸、論文用レイアウト、パス・テキスト・画像・クリップを保持する共通の `Scene`。用紙寸法は mm、描画座標は pt。`encode(scene, kind, dpi)` は SVG・PDF・EPS・PNG・TIFF・JPEG・BMP を `Result[bytes.Bytes, String]` で返す。`measure_text` は出力と同じ配置計算で文字列の幅・ascent・descent を返し、`encode_with` は Sans・Serif・Mono と代替書体を 4 スタイルで埋め込む（[ADR 0387](specification/0387-plot-export-fonts-and-primitives.md)）。系列・点数の上限、欠損値と範囲外の点、ラベルの数式は [ADR 0388](specification/0388-plot-accessors-limits-mathtext-preview.md) に従う |
| std.crystal, std.xps, std.eis, std.battery, std.spectroscopy | 0.9.0 で非推奨。Edition 2026 では維持し、各分野の解析は [zairyo](https://github.com/ks250206/zairyo) に移行する（[ADR 0347](specification/0347-materials-deprecation-and-shiki-ext-boundary.md)） |
| std.image, std.color | 共通の `Image` が Gray8・Gray16・Rgb8・Rgba8・F32 の画素形式、バイト列と DPI を保持する。`Rgba` は各成分が 0〜1 の sRGB と非乗算アルファを表す |
| std.ml, std.safetensors | モデル推論、学習、tokenizer、重みの安全な読込 |
| std.learn | k-means・DBSCAN、PCA、決定木・ランダムフォレスト・勾配ブースティング（回帰・分類）、k 近傍法、混同行列・適合率・再現率・F1・ROC AUC。std.random の Rng で再現可能 |
| std.notebook | リアクティブセル、可視化、UI widget |
| std.ffi | 明示的な外部関数、WIT、handle |

JSON/YAML/TOML/CSV の型付き変換は、未知フィールド・欠落・重複・型不一致・深さ・サイズの policy を明示し、Result を返す。形式非依存の `@serde(...)` 属性により、JSON・TOML・YAML・CSV の全 4 形式で `rename`・`rename_all`・`default`（`Default` トレイトおよび既定関数）・`skip`・`skip_if_none`・`flatten`・`with`/`serialize`/`deserialize`・`allow_unknown_fields`/`deny_unknown_fields`・列挙型のタグ表現（外部・内部・隣接・タグなし・単位文字列）・物理量 `Quantity`（単位付き形式および `@serde(unit = "...")`）を統一的に指定できる（[ADR 0112](specification/0112-unified-serde-attributes.md)）。従来の JSON 専用の `@json(rename = "key", default = リテラル)`、`Json.decode_lenient`、`Json.encode_declared`（[ADR 0078](specification/0078-json-codec.md)）および CSV 専用の `@csv("...")`（[ADR 0079](specification/0079-csv-stream.md)）は形式固有の上書きとして互換性を保つ。再帰型（入れ子 128 段まで）、構造体のフィールドの `Option[Option[T]]`（キーなしが `None`、`null` が `Some(None)`）、不変条件のある構造体の書き出し、`Json.encode_pretty` を扱う（[ADR 0205](specification/0205-recursive-and-pretty-data.md)）。Date は暦日、Timestamp は UTC instant、Duration は時間差（暦月は別 Period）。タイムゾーン変換と DST 曖昧時刻の扱いは Result。`time.format_with` と `time.parse_with` は限定した strftime 形式の指定子で時点を表示・解析し、`parse_with` はオフセットのない文字列を `Local` として解決する。秒の小数は 1〜9 桁を受け付けてミリ秒に切り捨て、扱える時点は 0000-01-01T00:00:00Z〜9999-12-30T22:00:00.999Z とする。`std.url` は userinfo、`file:///`、`mailto:` などの不透明な URL を受け付けてドットセグメントを取り除き、YAML は `String` を受ける位置の引用符のない値を書いたとおりの文字列として読む。`std.numpy` の配列は 1,048,576 要素までとする（[ADR 0144](specification/0144-std-module-limits-time-url-yaml.md)）。`std.data` の表の大きさは入力で決まり、結合の結果は左右の行数の和か 1,048,576 セルの多いほうまでとする（[ADR 0246](specification/0246-std-data-size-bounds.md)）。インタープリター・ネイティブ・WASI では、`std.data` の列（`Array[Option[T]]`）を値と有効ビットに詰めて持ち、集計・結合・絞り込みなどの重いループをホストで実行する。結果は JavaScript が実行する `data.shiki` の本体と同じである（[ADR 0329](specification/0329-packed-nullable-arrays-and-columnar-std-data.md)）。UUID は RFC 9562 準拠の parse/format と v3/v4/v5/v7・nil・max。ULID と nanoid は時刻と乱数を引数で受け取る純粋な構築関数と、Clock・Random 効果を宣言する生成関数を分け、nanoid は棄却法で剰余の偏りを避ける。MD5・SHA-1 は互換性専用としてセキュリティ用途を警告する。逐次ハッシュの状態は不変値で、合計長の上限を超える前に Err を返す。自作暗号を標準実装にしない。SQL はパラメータ束縛を既定とし、文字列補間で SQL を生成しない。スキーマから静的型を生成し、DB の実際のスキーマとの差は migration/schema hash により確認。Process は shell を既定で起動しない。タイムアウト、サイズ制限、cancel、監査を提供。Wasm ではホスト capability がない場合は明示エラーまたはビルド時拒否。

### 9.2 AI ネイティブ実行

v0.7 開発版はローカルモデルの整数出力、MCP の検査・変更案、型付き Hole、関数セルの依存再計算を提供する。[ADR 0010](specification/0010-assist.md) に境界を記す。

LLM は確率的な外部サービスとして扱う。モデル・provider・temperature・seed（対応時）・token budget・timeout・retry・rate limit・privacy policy を設定。Chat、streaming、embedding、rerank、structured output、tool calling、ローカル推論、tokenizer、safetensors、モデルメタデータ、quantization をサポート目標とする。自動ツール実行は capability と利用者承認に従う。secret をコード、ログ、診断、prompt に無断で埋め込まない。外部ドキュメントはデータとして扱い、命令や権限に昇格させない。

~~~shiki
struct MaterialCandidate {
  composition: String,
  conductivity: F64,
  reasoning: String,
}

async fn suggest(prompt: String) -> Result[MaterialCandidate, String]
  effects { LLM, Network, Async }
{
  await Ai.generate(prompt)
}
~~~

型から JSON Schema / tool schema を導出し、構文・型・refinement をローカルで検査。Result が Ok でも内容の物理的正しさ・新規性・測定結果の真実性は保証しない。safetensors は header/offset/shape/dtype/総サイズを検証し、任意コードを実行しない。モデルの import/pull には hash、license、provenance を保存。ネットワークを使わないローカル推論は Network effect を不要にできる。MCP client/server は型付き関数から tool description を生成できるが、実際の実行許可は別 policy。

## 10. コンパイラ・ランタイム・ABI

### 10.1 パイプライン

~~~text
.shiki sources
  -> Lexer / lossless CST / AST
  -> module resolution / macro expansion (restricted)
  -> HIR (desugared, resolved)
  -> Typed HIR (type, trait, effect, refinement checks)
       |-> Verification IR -> VC -> SMT / Proof Kernel
       |                         -> status / certificates
       |-> Execution IR (CFG/SSA, GC metadata, specialization)
              -> optimize / proof erasure (validated)
              -> backend
                   |-> Wasm Core (linear memory / WasmGC)
                   |-> LLVM IR -> native object -> linker
                   |-> JavaScript
                   |-> restricted GPU IR -> WGSL/SPIR-V/etc.
                   |-> interpreter (reference semantics)
~~~

Rust stable + Cargo Workspace を処理系の既定にする。LLVM backend、Wasm encoder、solver binding 等は既存ライブラリを評価して採用。LLVM IR はコンパイラ内部のターゲットであり、公開ポータブル ABI ではない。Wasm を第一級の配布実行形式とするが、WASI や Component Model は Core Wasm と別の機能。Native/JS/GPU で対応の違いを capability manifest と診断で明示。GC・async・例外なしの failure・整数意味論の差分を backend が吸収する。複数 backend の semantic equivalence を差分テストする。WasmGC や host API の具体的対応バージョンは実装時に固定し、feature detection と fallback を整備。

~~~text
shiki-lang/
  Cargo.toml
  crates/
    shiki-syntax/          # CST, lexer, parser, AST
    shiki-hir/             # desugaring, module resolution
    shiki-types/           # types, traits, inference
    shiki-effects/         # effects, resources
    shiki-ir/              # typed / execution IR
    shiki-interpreter/
    shiki-verifier/        # VCs, SMT, certificates
    shiki-proof-kernel/
    shiki-codegen-wasm/
    shiki-codegen-llvm/
    shiki-codegen-js/
    shiki-codegen-gpu/
    shiki-runtime/
    shiki-gc/
    shiki-lsp/
    shiki-fmt/
    shiki-lint/
    shiki-pkg/
    shiki-cli/
  std/
  formal/                  # Lean 4 semantics
  specification/
  examples/
  tests/
    conformance/
    compile-fail/
    proof/
    differential/
  notebook/
  playground/
~~~

最初から空 crate を大量生成する必要はない。v0.1 では必要な最小限の境界のみ作り、依存関係の循環を禁止する。型情報、診断、source map、package graph、incremental cache は CLI と LSP で共有する。

### 10.2 ターゲット

Stage 2 の Native・JIT・Core JS・WasmGC・直接 WASI では、コード生成前に Core IR の最適化と再検証を行う。Cranelift の既定は `speed`、C ランタイムは `-O3` とし、ネイティブの利用者ビルドでは同じ入力から作った `runtime.o` を再利用できる。[ADR 0332](specification/0332-stage2-core-optimization-and-runtime-cache.md) に最適化の条件、キャッシュの無効化、再現性の検査を記す。

Native・JIT の Slots モードでは複合値が混在する関数でも、スカラー演算と通常のブロック引数を Cranelift SSA で扱う。ランタイムとの同期、検査失敗時の巻き戻し、測定結果は [ADR 0333](specification/0333-native-slots-hybrid-ssa.md) を参照。

Stage 2 はバイナリ Core をメモリ上でホストに渡す。モジュール別の型検査結果と全入力に基づく Core の再利用条件、無効化、測定結果を [ADR 0334](specification/0334-binary-core-and-incremental-cache.md) に記す。

`--target wasip2` は、Shiki が直接出力する WASI コマンドと必要な標準ライブラリをリンクし、WASI 0.2 の Component に変換する。利用者のビルドに rustc・Cargo は不要。権限、終了状態、実行条件は [ADR 0335](specification/0335-wasip2-direct-component-target.md) に記す。

`--target component` と `--target browser` は、純粋な同期関数の WIT と Canonical ABI を Shiki で直接生成する。ビルドに rustc・Cargo は不要。型の変換、メモリの所有権、測定結果は [ADR 0336](specification/0336-pure-shiki-canonical-abi-components.md) に記す。

`--target wasip2` で `main` の代わりに `pub fn handle` を公開すると `wasi:http/incoming-handler@0.2.0` を生成する。HTTP・TCP・UDP・DNS の送信先はビルド時のポリシーで制限する。[ADR 0337](specification/0337-wasi-http-and-sockets-components.md) を参照。

Tensor と自動微分、量子化推論、CNN の Core 命令と Stage 2 の `--target gpu` 経路は [ADR 0338](specification/0338-core-ir-tensor-autodiff-and-stage2-gpu.md) を参照。
GPU 単体実行ファイルと配布用 C ABI プロバイダは [ADR 0339](specification/0339-prebuilt-wgpu-provider-archive.md) を参照。
JS と WasmGC で同じ WGSL を実行する `--webgpu` は [ADR 0340](specification/0340-webgpu-js-and-wasmgc-shared-wgsl.md) を参照。
v0.8.0 の GPU テンソル常駐、カーネル融合、CPU との比較測定は [ADR 0341](specification/0341-gpu-residency-fusion-and-bench.md) を参照。

v0.3 開発版は、型検査済みの関数から Rust を生成し、rustc の MIR と LLVM を介してホスト向け実行ファイルと WASI Preview 1 の Wasm を出力する。`shiki build --target mir` で実行 IR を確認できる。[ADR 0006](specification/0006-backends.md) に ABI、メモリ管理、実行条件を記す。生成するのはエントリ（JavaScript では公開した関数も）から到達する関数と `impl` のメソッドだけで、どこからも呼ばれない関数は型検査するが生成しない（[ADR 0211](specification/0211-lower-only-reachable-functions.md)）。

| ターゲット | 対象・制限 |
| --- | --- |
| Wasm Core | ブラウザ/サーバー/プラグイン/組込。host imports と capability |
| WASI / Component | OS 抽象化、WIT、canonical ABI。対応 host に限る |
| LLVM/native | x86-64, ARM64 を先行、RISC-V 等を順次。独自 GC runtime |
| JavaScript | Web UI / Node / edge。JS 数値では表現できない整数を BigInt 等で保持 |
| GPU | カーネル subset、WebGPU/WGSL を先行候補、CUDA/Metal 等は拡張 |
| Interpreter | REPL・テスト・Notebook・参照 evaluator |

コンパイラ自身の Wasm 化によりブラウザ Playground を目指す。LLVM や solver 等の外部ネイティブ依存はビルド feature で分離し、ブラウザ版で同等の証明ができない場合は表示。Web は必要に応じ worker/sandbox で実行。マイクロコントローラは小さな runtime profile、利用可能なメモリと API の制約を設ける。

### 10.3 ABI・FFI

[ADR 0039](specification/0039-javascript.md) は JavaScript 出力、ES Modules、ソースマップ、TypeScript 宣言、コールバックと Promise を定める。JavaScript 出力は最後に使う値を渡して集まりをその場で書き換え（[ADR 0171](specification/0171-javascript-handed-values.md)）、タスクの取り消し、`Json`・`Csv` の型付きの変換、チャネル（[ADR 0172](specification/0172-javascript-tasks-codecs-and-channels.md)）、`std.exact`（[ADR 0173](specification/0173-javascript-exact-numbers.md)）、`Toml`・`Yaml`・`std.time`・`Fs.replace_*`（[ADR 0178](specification/0178-javascript-formats-time-and-replace.md)）、`std.regex`・`std.hash`（[ADR 0179](specification/0179-javascript-regex-and-hash.md)）、密行列の分解と `Linear.*`（[ADR 0180](specification/0180-javascript-dense-linear-algebra.md)）をインタプリタと同じ結果で実行する。[ADR 0040](specification/0040-interop.md) は WIT、Component Model、ブラウザ向けライブラリと Python・Rust の CPU DLPack 境界を定める。対象外の型や副作用はビルド時に拒否する。

- C ABI: repr(C) と明示的な固定幅スカラー/ポインタ/長さ。Shiki の内部 GC オブジェクト layout を直接公開しない。handles、pinning、ownership/free 関数、thread affinity を定義。外部ポインタは unsafe の範囲に閉じ、checked wrapper を推奨。
- Wasm Component Model: WIT の record/variant/list/result/resource 等へ写像。内部型の表現と canonical ABI を分離。Refinement は受信境界で再検査する。例外/host error を Result に変換し、未対応型はコンパイル拒否。
- JS interop: JS undefined/null を明示 Option に変換、number の精度を検査、Promise を Task に写像。DOM は host bindings。
- TypeScript・Python・Rust・C#・WIT の境界型は、公開関数の検査済みシグネチャから生成する。固定幅整数、半精度浮動小数点数、タプル、マップ、集合、構造体、列挙型の変換規則は [ADR 0330](specification/0330-cross-target-ffi-boundary-type-unification.md) に従う。科学データは Arrow/DLPack 等の既存プロトコルの採用を検討し、ライフタイム・デバイス同期・型を保証する。
- ABI v1.0 以前は変更可能。バージョンと target を明示し、不整合な module を拒否。FFI を verified code で使用する場合は信頼する仕様と実装の対応が別途必要。

## 11. 公式ツールとノートブック

### 11.1 CLI

v0.2 開発版の [開発ツール](specification/0005-developer-tools.md) は `shiki fmt`、`shiki repl`、`shiki lsp` と VS Code 拡張を提供する。LSP は診断、型表示、補完、定義への移動、文書整形に対応する。以下の表には将来のコマンドも含む。

| コマンド | 役割 |
| --- | --- |
| shiki new / init | project scaffolding |
| shiki run / build | 実行・成果物生成 |
| shiki check | 型・effect・基本静的検査 |
| shiki prove | VC、solver、証明検査と機械可読結果 |
| shiki test / fuzz / bench | unit/integration/property/fuzz/performance |
| shiki fmt / lint | 一貫したフォーマット、診断・安全な修正 |
| shiki doc | API・契約・型・検証状態のドキュメント |
| shiki repl / notebook | 対話環境、リアクティブ実行 |
| shiki add / remove / update / publish | パッケージ管理 |
| shiki lsp / mcp | 公式 LSP、AI 用 API |
| shiki inspect / explain | CST/AST/HIR/IR、型、effect、証明義務 |
| shiki profile / debug | profiler、debugger |
| shiki doctor | toolchain と capability の検査 |

`--target wasm`、`--profile typed|checked|verified|strict`（optimization profile は別フラグ）、`--format json`、`--locked`、`--offline` を共通設計。標準出力と標準エラーを分離し、終了コード（0 成功、1 診断、2 CLI misuse、3 internal error 等）を固定。solver timeout/unknown は検証失敗として区別できる machine status を返す。formatter は単一の公式既定、idempotent、parse/format/parse で意味保持。lint は stable code、severity、suppression の理由を提供。LSP は diagnostics、hover、completion、goto、rename、semantic tokens、code action、inlay hints、signature help、proof goals、counterexamples を段階提供。

`shiki test` は `@test` 付き関数を宣言順に実行し、失敗後も残りを実行して件数と失敗名を要約する。`@describe("name") { ... }` はテストをグループにし、名前を `group/fn` とする。`@before_each` と `@after_each` はスコープごとにひとつまでで、入れ子のブロックと `defer` と同じ順序で実行する。`@before_each` が返す値（フィクスチャ）を、そのスコープのテストと後処理は最初の引数として受け取る。前後処理は共有状態を変更せず値を受け渡し、作用は通常どおり `effects` で宣言する。`@test(cases = [...])` は閉じたリテラル（数値・文字列・文字・真偽値とそのタプル・配列）だけをケースとし、引数の型を静的に検査する。`@test(snapshot)` は返した `String` をソースの隣の `__snapshots__/<stem>.snap.json` と比較する。`@test(timeout_ms = N)` と `--timeout-ms` は呼び出しごとの期限を協調的に中止する。`--filter`、`--failed`（失敗の記録はユーザーのキャッシュに保存）、`-u`、`--watch`、`--coverage-lcov`、`--junit` を提供し、`--format json` の要約にはテストごとの結果を含める（[ADR 0087](specification/0087-test-runner.md)）。`--policy FILE` は `shiki run` と同じポリシーをテストに与え、なければホストの操作をすべて拒否する。`@test` 関数は `Unit` のほか `Result[Unit, E]` と `Option[Unit]` を返せ、`Err(e)` と `None` は返した値を示す SHK-R011 の失敗になる（[ADR 0194](specification/0194-try-from-conversion-and-result-tests.md)）。

### 11.2 AI 向けコンパイラ API

公開 JSON schema のバージョンを持つ診断、Typed AST、semantic diff/patch、source span と symbol id、型付き Hole、証明 Hole、VC と反例、依存 graph、test results、profiling trace。編集用 patch は対象ファイル revision/hash を照合し、競合や型不一致なら拒否。変更後に parse/check/prove/test を実行可能な API を用意する。AI 生成コードは人間が書いたコードと同じ検査を受ける。未実装 Hole・未証明 Hole・assume の release 混入を防ぐ。

~~~json
{
  "schemaVersion": 1,
  "code": "SHK-V001",
  "severity": "error",
  "message": "precondition not established",
  "span": {"file":"src/main.shiki","startByte":64,"endByte":76},
  "function": "divide",
  "goal": "b != 0",
  "knownFacts": ["b >= 0"],
  "verificationStatus": "disproven",
  "counterexample": {"b": 0},
  "suggestedFixes": []
}
~~~

AI が証明候補を生成しても proof kernel/solver で検査。エージェント用の API は通常の処理系と同じポリシーを使用し、権限昇格やネットワークは既定拒否。

### 11.3 Notebook / Playground

v0.2 開発版では [Starlight ガイドの Playground](docs/src/content/docs/playground.mdx) でブラウザ内の整形・検査・実行を提供する。Rust 製 CLI を Wasm にコンパイルし、入力された Shiki プログラムをインタプリタで評価する。v0.3 の Wasm コード生成はネイティブ CLI から利用できる。

marimo 風リアクティブ notebook と Lean InfoView 風の proof panel。セルは宣言・式・markdown・可視化を表現し、静的に read/write symbol dependency DAG を構築。セルの変更で依存するセルのみ invalidate/recompute。循環依存・重複定義は診断。純粋なセルは入力・コード・環境 fingerprint によるキャッシュを許容。Effect のあるセルは自動再実行を既定禁止し、明示実行・承認・キャンセル、トランザクションや idempotency の情報を表示。出力に型・単位・shape・証明状態・反例を付与。Notebook は plain-text diff 可能なソース＋セル metadata（具体フォーマット TBD）を canonical とし、計算結果は別キャッシュ。秘密情報を保存しない。Notebook と通常プロジェクトの間で関数・型を共有。

`shiki notebook serve FILE` は `127.0.0.1` だけで待ち受けるトークン保護のローカル Notebook を提供する（[ADR 0101](specification/0101-interactive-notebook.md)）。形式は通常の `.shiki` のままで、引数のない関数がセル、直上の `///` がその説明、行頭の `//!` の連続が Markdown セルになる。ブラウザーでセルの編集・追加・削除・並べ替え・保存（書式とコメントを保持）を行い、外部での変更を検出して読み直す。セルの結果はソース・定義・モジュール・依存セルの値・ウィジェット値から成る内容アドレスの LRU キャッシュで再利用し、変更したセルと推移的な依存先だけを再計算する。セル数の上限は 1024。`std.ui` のスライダー・選択・テキスト・数値・チェックボックスは `shiki run` では既定値を返し、`serve` ではブラウザーの値に束縛される。表（`std.data` を含む）・グラフ・画像・Markdown を HTML として解釈せずに描画する。`--policy` と `--approve` による承認と Policy の判定は従来どおりで、`--app` はコードを隠した読み取り専用表示、`shiki notebook FILE --ipynb` は nbformat 4.5 への一方向の書き出し。`main` がなく、`module` を宣言せず、`//!` の Markdown セルか `import std.ui` を持つファイルは Notebook として `shiki run` で全セルを依存順に実行し、実行されなかったセルがあれば失敗する。それ以外の `main` のないファイルは従来どおり `SHK-N001` になる。

Playground は browser worker 上で parser/checker/interpreter/Wasm codegen を動かすことを目標とする。無限ループ・大量メモリ・外部通信を制限。エディタとコンパイラは同じバージョン。LSP/solver のブラウザ制約は UI に明記する。公式ガイドは Astro Starlight で静的に生成し、GitHub Actions から GitHub Pages に公開する。

## 12. パッケージと配布

v0.2 開発版のネイティブ CLI は `shiki new`、`init`、`add <alias> --path <directory>`、`remove <alias>` とパッケージ単位の `check`、`run`、`test` を提供する。マニフェストの `[dependencies]` で `numbers = { path = "../numbers" }` のようにローカルパスを記述する。`import numbers` は依存先の `src/lib.shiki` を指す。各パッケージは自分の `src` と直接依存だけから import を解決する。

v0.9 開発版では `publish --registry DIR` でディレクトリに公開し、`add numbers --version '^0.1'` と `lock --registry DIR` で直接・間接依存の版と SHA-256 を `shiki.lock` に記録する。`--locked` は一致するロックを必須とし、`--offline` はさらにレジストリの参照を禁止する。`sbom` は検査後の依存グラフを CycloneDX 1.6 JSON で出力する。さらに [ADR 0098](specification/0098-git-dependencies.md) により、中央レジストリなしで Git / GitHub リポジトリを直接依存として指定できる（`shiki add <alias> --git <url> [--tag|--rev|--branch|--version] [--subdir]`）。コミットハッシュとパッケージ内容の SHA-256 の両方を `shiki.lock` に記録し、`--locked` でリタグ改ざんを検出、`--offline` でキャッシュのみから解決し、`shiki add` 時に要求される効果と権限の要約を表示する。末尾の `.git` や `/`、ホスト名の大文字小文字だけが違う URL は同じリポジトリとして扱う。最上位の `shiki.toml` の `[patch]` は、依存全体で使う取得元をパッケージ名ごとに 1 つに決め、`shiki.lock` に元の版を残す。拒否された GitHub のトークンは、1 回だけ外して試す（[ADR 0484](specification/0484-package-patches-and-token-fallback.md)）。以下は将来の拡張を含む設計案である。

Semantic Versioning、workspace、依存解決、lockfile、再現可能ビルド、内容 hash、署名・provenance を設計に含める。source package を基本にし、prebuilt native/Wasm artifact は target・ABI・compiler version・features を記録。registry は namespaced package name（owner/name を候補）。依存は registry/git/path、git は commit pin。build script/macro は既定無権限で実行し、外部 IO を要求する場合は manifest で宣言して明示承認。依存パッケージが要求する effect と capability の一覧を表示し、lock 更新で権限が増える場合は警告。

~~~toml
[package]
name = "materials-demo"
version = "0.1.0"
edition = "2026"

[dependencies]
"shiki.std" = "0.1"

[build]
target = "wasm"
verification = "checked"

[capabilities]
console = true
network = []
filesystem = []
process = []
~~~

マニフェスト構文は案。offline/locked では未固定依存や解決変更を拒否。パッケージのライセンスと SBOM を生成できる。レジストリサービスの設置は初期版の前提にしない。ローカル path/workspace から開始する。

## 13. 品質・セキュリティ・適合性

### 13.1 テスト

- lexer/parser の golden、round-trip、fuzz、誤り回復、UTF-8。
- compile-pass / compile-fail: 型推論、型エイリアス/名目的型、match、null 禁止、mutability、effect、trait coherence、refinement、ABI。
- 実行試験: 正常/エラー/overflow/NaN/配列境界/評価順、クロージャ、ADT、GC stress、循環、FFI root、cancel、resource cleanup。
- 検証試験: 正しい/偽の契約、反例、unknown/timeout、ghost の消去、unsafe/assume の拒否、証明書の改ざん検出、機械整数の境界。solver がない環境を成功扱いしない。
- property-based / differential: interpreter と Wasm/native/JS の結果・failure・effect trace。数値 backend は誤差条件・再現性条件で比較。
- 科学: 既知解、単位不一致、shape 不一致、精度・丸め・NaN、統計 seed、FFT、線形代数、信号処理。
- Notebook: DAG、キャッシュ invalidation、副作用セルの承認、キャンセル、リソース制限。
- AI: malformed structured output、invariant 違反、tool permission、stale patch、secret redaction、prompt injection による権限逸脱防止。

### 13.2 信頼と安全

safe code で未定義動作・データ競合を許さない。unsafe/extern、axiom/assume、solver-trusted、ホスト API を明示的 TCB（trusted computing base）として報告。証明結果には検証範囲、前提、未検証依存、timeout、コンパイラ・solver の版を付与。プロファイル間のセマンティクス差は文書化。AI を信頼境界に置かない。暗号、外部プロセス、DB、ネットワークには既存の安全な実装を優先し、input validation・TLS 検証・timeouts・least privilege・sandbox を実装。診断とログは機密データを除外できる。

### 13.3 CI・性能

v0.9 開発版の `profile` は読み込み・検査・実行時間、関数ごとの呼び出し回数と呼び出し先を含む所要時間を測る。ABI 3 を維持し、`build --format json` の記録と成果物を `abi` で照合できる。ロック形式、信頼の前提、バックエンドの適合性と安定版に向けた課題は [v0.9 公開仕様レビュー](specification/0012-distribution.md) にまとめた。

Rust fmt/clippy/test、適合性、compile-fail、wasm validation、backend matrix を各 PR で検査。Lean 4 formal 部分は lake build を独立ジョブ。依存 audit、license/SBOM、fuzz regression、再現可能ビルドを順次追加。ベンチマークは compiler latency、incremental check、runtime、allocation/GC pause、Wasm size、tensor throughput、solver time を計測。性能目標は測定後に baseline と閾値を設定し、未測定の Rust/Julia/Python 比較値を保証しない。

## 14. 実装計画と受入条件

バージョンは計画上のマイルストーンであり、リリース日や実装完了を保証しない。後の機能を考慮した IR と型の設計を早期に行うが、完成した最小の垂直スライスを維持する。

開発版の各機能の範囲と受入条件は[対応表](README.ja.md#対応状況)で管理する。planned は未実装の設計項目、experimental は試験実装、partial は受入条件の一部を満たす実装、supported は記載範囲の仕様・正常系と異常系または境界値の試験・対象 CI が揃った実装とする。

| 版 | 実装範囲 | 受入条件 |
| --- | --- | --- |
| 0.1 | Rust workspace、lexer/parser/CST、名前解決、基本型・局所推論、式、関数、struct/enum、match、Option/Result、値束縛、interpreter、CLI | hello、再帰、ADT を実行、型違反と非網羅 match を拒否、golden/compile-fail、基本的 GC 管理または循環のない安全な参照モデル |
| 0.2 | modules、generics、traits、Array/Map/Set、Iterator、GC の一般化、effect の基礎、formatter、LSP 基礎、ローカル package | 型付き汎用 map、値セマンティクス・GC stress、import、fmt 冪等、effect mismatch の拒否 |
| 0.3 | execution IR、Wasm codegen/runner、native backend の初期版、GC/ABI、参照実行比較 | 同じ conformance suite を interpreter/Wasm/対応 native で実行、Wasm validation、target 不対応診断 |
| 0.4 | requires/ensures/invariant/assert/decreases、refinement、VC/SMT、verified status、Lean コア形式化 | 正しい/誤った契約、overflow、timeout、反例、動的 refinement 検査をテスト |
| 0.5 | 数値・Tensor・単位・科学データ、CPU SIMD、GPU subset | shape・単位不一致を拒否、CPU 参照計算と照合、誤差/seed を記録 |
| 0.6 | async/await、structured concurrency、HTTP/TCP/WS、RPC、SQL、Process、C/WIT FFI | キャンセル時の解放、権限拒否、型付き RPC/SQL、外部エラーの Result 化 |
| 0.7 | AI SDK、MCP、Notebook、Playground、型付き Hole、semantic patch、LSP 拡充 | 構造化出力の検査、stale patch 拒否、セル依存再計算、副作用承認 |
| 0.8 | 依存型証明層、小さな proof kernel、tactics、certificate integration、状態機械 | 証明項の受理/拒否、公理追跡、proof erasure、Lean 形式化の拡充 |
| 0.9 | パッケージ registry、プロファイラ、ABI/互換性、性能・セキュリティ | locked/offline、SBOM、backend conformance、公開仕様レビュー |
| 1.0 | 規範文法・意味論・stdlib/ABI・tooling の安定化 | release criteria 全件、互換性 policy、独立した試験報告 |

v0.1 の最初の実装課題:
1. 文法の最小サブセットをテストから定義し lossless parser を構築。
2. 型付き AST と resolver、基本型・関数の checker、診断 schema。
3. 参照 interpreter を実装し、エラー/評価順/整数 semantics を確立。
4. ADT・網羅性・Result/Option・? を実装。
5. CLI check/run/test と CI、examples、negative tests。
6. Shiki core の Lean 4 モデルを小さな型付きラムダ計算から開始（以降の意味論に追従）。
7. 機能の status を registry に集約し、README の対応表を自動更新。

設計の追加・変更は RFC/ADR と仕様差分・正負テストを一緒に提出する。未実装の std API を placeholder が成功したように返すことは禁止。将来の self-hosting は v1 後の独立目標とし、Rust bootstrapping compiler と互換性試験を維持する。

### 開発版で追加した実装範囲

v1.19 以降の機能は、関連する項目をまとめて開発版に収録する。テストする具体的な型・実行環境・制限は次の設計記録と[対応表](README.ja.md#対応状況)で定める。

| 項目 | 設計記録 |
| --- | --- |
| v1.19・1.20 | [JavaScript と TypeScript](specification/0039-javascript.md) |
| v1.21・1.29 | [Wasm コンポーネントと Python・Rust 連携](specification/0040-interop.md) |
| v1.22 | [型別名、関連型、定数ジェネリクス](specification/0041-type-system.md) |
| v1.23・1.24 | [同期と通信](specification/0042-concurrency.md) |
| v1.25・1.26 | [標準ライブラリと高精度演算](specification/0043-standard.md) |
| v1.27・1.28・1.30 | [動的配列、データフレームと推論](specification/0044-data-science.md) |
| v1.31 | [厳格な検証と証明書](specification/0045-proof.md) |
| v1.32 | [開発環境](specification/0046-developer.md) |
| v1.33 | [スレッド間の移動と共有](specification/0047-transfer.md) |
| v1.34 | [ジェネレーターと後始末](specification/0048-generators.md) |
| v1.35 | [コンパイル時評価と型付きマクロ](specification/0049-comptime.md) |
| v1.36 | [多相エフェクトとハンドラー](specification/0050-effects.md) |
| v1.37 | [循環参照の回収と FFI の固定](specification/0051-gc.md) |
| v1.38 | [再帰データ型、線形証明項、Lean 4](specification/0052-proof-terms.md) |
| v1.39 | [多倍長浮動小数点と丸め](specification/0053-bigfloat.md) |
| v1.40 | [信号と時系列、HDF5](specification/0054-timeseries.md) |
| v1.41 | [永続 SQLite とトランザクション](specification/0055-database.md) |
| v1.42 | [埋め込み、再順位付け、ストリームとツール要求](specification/0056-ai.md) |
| v1.43 | [量子化と GPU 推論](specification/0057-inference.md) |
| v1.44 | [C# バインディング](specification/0058-csharp.md) |

### Phase 8（0.7.0）の設計記録

| ADR | 項目 |
| --- | --- |
| [ADR 0318](specification/0318-string-interpolation.md) | 文字列補間 |
| [ADR 0319](specification/0319-named-and-default-function-arguments.md) | 名前付き引数とデフォルト引数 |
| [ADR 0320](specification/0320-explicit-type-arguments-on-builtin-polymorphic-calls.md) | 組み込み多相関数の明示的型引数 |
| [ADR 0321](specification/0321-reassignment-method-sugar-and-effect-transparent-dbg.md) | メソッドによる再代入と `dbg!` |
| [ADR 0322](specification/0322-trait-object-supertrait-upcasting.md) | トレイトオブジェクトの上位トレイトへの変換 |
| [ADR 0323](specification/0323-composable-task-timeout.md) | タスク式としての `Task.timeout` |
| [ADR 0324](specification/0324-js-builtin-effect-handlers-and-virtual-clock-timeouts.md) | JavaScript のホスト効果ハンドラーと仮想時刻 |
| [ADR 0325](specification/0325-effectful-async-generators-and-explicit-iter-cursor.md) | 効果を伴うジェネレーター、非同期ジェネレーターと `Iterator.next` |
| [ADR 0326](specification/0326-nonblocking-channels-fair-select-watch-and-broadcast.md) | 非ブロッキングチャネル、公平な選択、`Watch` と `Broadcast` |
| [ADR 0327](specification/0327-deterministic-data-parallel-array-operations.md) | 入力順と畳み込み順が決まった配列の並列演算 |
| [ADR 0328](specification/0328-portable-explicit-simd-types.md) | 移植可能な明示的 SIMD 型 `Simd[T, N]` |
| [ADR 0329](specification/0329-packed-nullable-arrays-and-columnar-std-data.md) | 欠損値を持つ配列の格納形式と `std.data` の列指向処理 |
| [ADR 0330](specification/0330-cross-target-ffi-boundary-type-unification.md) | ターゲット間の FFI 境界型の統一 |
| [ADR 0331](specification/0331-jwt-rs256-es256-jwks-and-claim-policies.md) | JWT の RS256・ES256 署名、JWKS とクレーム検証 |

### Phase 9（0.8.0）の設計記録

| ADR | 項目 |
| --- | --- |
| [ADR 0332](specification/0332-stage2-core-optimization-and-runtime-cache.md) | Stage 2 の Core 最適化とランタイムオブジェクトのキャッシュ |
| [ADR 0333](specification/0333-native-slots-hybrid-ssa.md) | ネイティブ Slots モードのハイブリッド SSA |
| [ADR 0334](specification/0334-binary-core-and-incremental-cache.md) | バイナリ Core とモジュール単位の増分キャッシュ |
| [ADR 0335](specification/0335-wasip2-direct-component-target.md) | WASI 0.2 コマンドコンポーネントの直接生成 |
| [ADR 0336](specification/0336-pure-shiki-canonical-abi-components.md) | Shiki による WIT ライブラリの Canonical ABI 直接生成 |
| [ADR 0337](specification/0337-wasi-http-and-sockets-components.md) | WASI 0.2 の HTTP ハンドラーと送信先を制限したソケット |

### Phase 10（0.8.0）の設計記録

| ADR | 項目 |
| --- | --- |
| [ADR 0338](specification/0338-core-ir-tensor-autodiff-and-stage2-gpu.md) | Tensor・自動微分・推論の Core IR と Stage 2 の GPU 実行 |
| [ADR 0339](specification/0339-prebuilt-wgpu-provider-archive.md) | 固定 WGSL カーネルの事前ビルドと GPU 単体実行ファイル |
| [ADR 0340](specification/0340-webgpu-js-and-wasmgc-shared-wgsl.md) | JS・WasmGC の WebGPU 実行とネイティブ GPU との WGSL 共有 |
| [ADR 0341](specification/0341-gpu-residency-fusion-and-bench.md) | GPU テンソル常駐・固定カーネル融合とベンチマーク |

### Phase 11（0.9.0）の設計記録

| ADR | 項目 |
| --- | --- |
| [ADR 0342](specification/0342-dense-bytes-unified-image-and-rgba.md) | 密なバイト列・共通画像型と RGBA |
| [ADR 0343](specification/0343-packed-numeric-storage-and-complex-methods.md) | 数値配列の連続格納・共有ビューと複素数演算 |
| [ADR 0344](specification/0344-science-core-std-unification.md) | 科学計算の標準ライブラリへの統合 |
| [ADR 0345](specification/0345-std-special-fft-integrate-autodiff.md) | 特殊関数・FFT・数値積分・前進モード自動微分 |
| [ADR 0346](specification/0346-std-plot-scene-ir-and-export.md) | 論文図の Scene 中間表現と出力形式 |
| [ADR 0347](specification/0347-materials-deprecation-and-shiki-ext-boundary.md) | 材料モジュールの段階廃止と shiki-ext への移行 |
| [ADR 0348](specification/0348-liveness-and-ownership.md) | 通常呼び出し・末尾ループ・継続・中断の生存値と所有権 |

### 実用検証（#654）の設計記録

| ADR | 項目 |
| --- | --- |
| [ADR 0359](specification/0359-practical-syntax-and-stdlib-additions.md) | 実用で不足する小さな構文と標準 API |

### Phase 15 の設計記録

| ADR | 項目 |
| --- | --- |
| [ADR 0367](specification/0367-wasm-core-lowering-and-ownership.md) | 共通の Core lowering と Native 専用機能の境界・Wasm の所有権 |
| [ADR 0370](specification/0370-wasm-automatic-differentiation.md) | Wasm の自動微分を生成する Core の変換・テープの所有権 |
| [ADR 0371](specification/0371-wasm-static-codecs.md) | Wasm の静的コーデックと、生成したコードの位置 |
| [ADR 0373](specification/0373-phase15-no-wasip1-fallback.md) | Wasm 3 出力先の最終ゲートと `wasip1` 自動フォールバックの廃止 |

### 原子シミュレーションの基盤（#682）の設計記録

| ADR | 項目 |
| --- | --- |
| [ADR 0374](specification/0374-optimize-stateful-step.md) | `std.optimize` の段階実行と効果のある目的関数 |
| [ADR 0379](specification/0379-hdf5-pure-rust-reader.md) | Python なしの HDF5 読み込み |

### 科学作図基盤（#709）の設計記録

| ADR | 項目 |
| --- | --- |
| [ADR 0387](specification/0387-plot-export-fonts-and-primitives.md) | `std.plot.export` の文字列の実測・複数書体・代替書体 |
| [ADR 0388](specification/0388-plot-accessors-limits-mathtext-preview.md) | 作図の読み出し・上限・欠損とクリップ・数式ラベル・対話プレビューの設計 |

### v0.11.0 の標準ライブラリ（#760・#763）の設計記録

| ADR | 項目 |
| --- | --- |
| [ADR 0391](specification/0391-interval-elementary-and-set-ops.md) | `std.exact.Interval` の初等関数と区間集合演算 |
| [ADR 0392](specification/0392-http-server-extensions.md) | HTTP サーバーの拡張（同じポートでの WebSocket 昇格、接続元アドレス、上限の設定、応答の時間切れ） |

### Phase 17 基盤（#717）の設計記録

| ADR | 項目 |
| --- | --- |
| [ADR 0389](specification/0389-requires-stage2-routing-and-diagnostics.md) | パッケージ全体の `requires_stage2` 二段階判定と Stage 2 診断抜け補完（小さい M0） |
| [ADR 0390](specification/0390-stage2-versioned-query-api-and-bundle-effects.md) | Stage 2 の版管理された問い合わせ API（`module-info` / `analysis`）と `Bundle::effects` 移行 |
| [ADR 0393](specification/0393-trait-orthogonalization.md) | トレイト直交化（トレイト・メソッド型引数の制約、構造化 impl ID、型引数ごとの実装と整合性規則） |
| [ADR 0394](specification/0394-const-nat-value-reference.md) | `const N: Nat` の関数本体内での読み取り専用 `Int` 値参照（Phase 17.2a / A1） |
| [ADR 0395](specification/0395-structural-dyn-generic.md) | 構造的な閉じた `dyn Generic[Int]`（モジュール横断・既存 ABI 維持） |
| [ADR 0396](specification/0396-persistent-lsp-analysis-worker.md) | LSP の常駐解析ワーカー |
| [ADR 0397](specification/0397-lsp-stage2-semantic-switch.md) | LSP の意味解析の Stage 2 への切り替え |
| [ADR 0398](specification/0398-generic-effects-and-effect-groups.md) | ジェネリックエフェクトとエフェクトグループ（静的別名・単相化 ID・同期グループハンドラー） |
| [ADR 0399](specification/0399-unified-test-plan-and-runner.md) | Stage 2 のテスト計画と結果形式、単一実行ファイルによるケースごとの隔離実行 |
| [ADR 0400](specification/0400-typed-derive-templates.md) | 宣言時に 1 回展開する型付き derive テンプレートと基本型リフレクション |
| [ADR 0401](specification/0401-affine-invariant-local-borrow-result-lint.md) | `affine + invariant` 併用、直接同期 `local` 非移動借用、および Stage 2 発出 `Result` 破棄 lint（`SHK-W011`） |
| [ADR 0402](specification/0402-const-nat-linear-arithmetic.md) | `const N: Nat` の限定線形算術（`N + M`、`where` 付き `N - 1`）と正規化（Phase 17.2b / A2） |
| [ADR 0403](specification/0403-units-si-aliases-and-scalar-replacement.md) | SI 単位の別名と倍率、未知次元の診断、局所的なスカラー置換の評価 |
| [ADR 0404](specification/0404-deterministic-refinement-elision.md) | 決定的な予算付き線形判定による篩型・不変条件の実行時検査の省略と `--explain` の `SHK-B008`（Phase 17.4b / D1） |
| [ADR 0405](specification/0405-linear-types-and-non-escaping-use-borrow.md) | 線形型と `defer`・`errdefer`、非脱出コールバック内の借用 |
| [ADR 0406](specification/0406-sparse-dimensions-and-quantity-f32.md) | 疎な次元表によるユーザー定義基本次元と `Quantity[F32, U]` |
| [ADR 0407](specification/0407-lint-and-doc-stage2.md) | `shiki lint`・`shiki doc` の Stage 2 移行と非厳密スパンに対する `--fix` 安全ガード |
| [ADR 0408](specification/0408-phase17-remaining-subcommands-stage2.md) | `mcp` / `inspect` / `patch` の Stage 2 移行と `prove` / `repl` / `notebook` / `playground` / `debug` / `profile` / `fuzz` の段階移行設計 |
| [ADR 0409](specification/0409-affine-linear-newtype-and-oneshot.md) | `affine`・`linear` な `newtype` と標準の `Oneshot[T]`・`MustConsume[T]` |
| [ADR 0410](specification/0410-codec-generic-methods-and-typed-async-handlers.md) | Codec 制約付きメソッド・impl の総称制約・型付き非同期ハンドラー |
| [ADR 0411](specification/0411-dyn-trait-async-methods-core.md) | Core におけるトレイトオブジェクトの非同期メソッド |
| [ADR 0413](specification/0413-sqlite-connection-pool-and-caches.md) | SQLite 接続と文、行スキーマの再利用 |
| [ADR 0414](specification/0414-domain-split-provider-wasm.md) | WASI プロバイダーリアクターのサイズ最適化とドメイン分割 |
| [ADR 0415](specification/0415-native-loop-optimizations.md) | Native ループの参照カウント、割り込み、配列の SSA 化と境界検査 |
| [ADR 0416](specification/0416-single-owner-flat-map-set.md) | 単一所有時の型別フラット Map / Set |
| [ADR 0418](specification/0418-map-set-direct-lowering-and-csv.md) | Map / Set の直接更新と CSV の行構築 |
| [ADR 0419](specification/0419-incremental-typecheck-cache-expansion.md) | 増分型検査のモジュール別依存関係と書き換え後の表 |
| [ADR 0420](specification/0420-f64-deferred-nan-immortal-headers-preworker-rc.md) | F64 の観測、静的 Header とワーカー起動前の参照カウント |
| [ADR 0421](specification/0421-shiki-show-symbol-and-impl-lookup.md) | `shiki show` による宣言と実装元の検索 |
| [ADR 0422](specification/0422-core-inliner-and-batched-depth-checks.md) | Core の複数ブロック展開と SHK-R005 の深さ検査 |
| [ADR 0423](specification/0423-http-serving-overhead-reduction.md) | HTTP サーバーの処理負荷の削減 |
| [ADR 0424](specification/0424-typed-derive-bidirectional-codec.md) | 外部ライブラリの双方向コーデックに使える型付き derive |
| [ADR 0425](specification/0425-internal-direct-calling-convention-and-borrow-escape.md) | ヒープ値の内部直接呼び出しと関数間の借用・エスケープ解析 |
| [ADR 0427](specification/0427-wasm-linear-array-growth-and-char-offset.md) | 線形 Wasm の配列拡張、結合と ASCII 文字位置の計算 |
| [ADR 0428](specification/0428-or-pattern-and-reachable-plot-lowering.md) | or パターンとプロット出力で到達可能な関数の Core 変換 |
| [ADR 0429](specification/0429-native-bench-budget.md) | Native `@bench` の割り当て回数とコピー量の上限 |
| [ADR 0430](specification/0430-ad-tracking-scope-and-first-order-tape.md) | 自動微分コールバックの到達範囲と 1 階微分用テープ |
| [ADR 0431](specification/0431-bigint-direct-abi-and-wasi-transfer.md) | BigInt の Native 直接演算と WASI の一括転送 |
| [ADR 0432](specification/0432-wasmgc-clock-and-async.md) | WasmGC の時計と非同期実行 |
| [ADR 0433](specification/0433-runtime-abi-v4.md) | Runtime ABI v4 と Slot ABI v4 |
| [ADR 0434](specification/0434-lsp-multi-doc-latency-and-codelens.md) | LSP の複数文書の応答時間と実装元、コピー理由の表示 |
| [ADR 0435](specification/0435-wasm-cross-target-benchmark-harness.md) | Wasm・Native・Go・JS の横並び計測と Wasmtime の GC 比較 |
| [ADR 0436](specification/0436-wasm-std-data-hash-indexing.md) | Wasm の std.data で文字列のグループ化と結合に使うハッシュ索引 |
| [ADR 0437](specification/0437-wasm-build-cache-and-docs-sync.md) | Wasm ビルド時の計算ライブラリの選択とキャッシュ、ガイドの更新 |
| [ADR 0438](specification/0438-vscode-guide-budget-and-wasmgc-deploy-e2e.md) | VS Code のガイドと予算検査、WasmGC の配布とブラウザ実機テスト |
| [ADR 0439](specification/0439-wasmgc-inmodule-depth-and-site-stack.md) | WasmGC モジュール内での呼び出し深さと呼び出し位置の管理 |
| [ADR 0440](specification/0440-wasmgc-exact-bigint.md) | WasmGC の BigInt を JavaScript の externref で保持 |
| [ADR 0441](specification/0441-native-abiv4-baseline-and-perf-attribution.md) | Native ABI v4 の性能基準と実行時間の帰属 |
| [ADR 0442](specification/0442-string-concat-fusion-and-once-determinism.md) | Native の文字列連結と数値表示の融合、Once 待機時のデッドロック判定 |
| [ADR 0443](specification/0443-scimark-take-and-cow-elimination.md) | SciMark の行の移動と入れ子の配列の CoW 削減 |
| [ADR 0444](specification/0444-static-borrow-rc-elimination-and-map-views.md) | 配列・ビュー・Map 読取の静的借用とキーの直接参照 |
| [ADR 0445](specification/0445-array-struct-direct-and-clif-loop-specialization.md) | 構造体配列の直接アクセスと CLIF の数値ループ特殊化 |
| [ADR 0446](specification/0446-v013-final-gate-and-measurements.md) | v0.13.0 の最終検査、Stage 2 の Core インスタンス数と性能測定 |
| [ADR 0447](specification/0447-wasm-matrix-policy-and-target-support.md) | Wasm マトリクスの権限とスタック、合格必須リスト、対応表の整合検証 |
| [ADR 0448](specification/0448-js-host-runtime-error-elimination.md) | JavaScript のホスト操作、ポリシー検証と未対応操作のビルド時診断 |
| [ADR 0449](specification/0449-windows-native-basic-hosts-and-net-ci.md) | Windows の Native Core の基本ホスト操作とネットワーク CI |
| [ADR 0450](specification/0450-windows-native-safe-fs.md) | Windows Native Core の親ディレクトリハンドルを基準とするファイル操作と権限検査 |
| [ADR 0451](specification/0451-js-nodejs-cross-os-fs.md) | Node.js のファイル操作で親ディレクトリを固定できる OS の判定と Linux の `Fs.exists` |
| [ADR 0452](specification/0452-deque-amortized-o1-native-wasm.md) | Native と Wasm の Deque を永続 Braun 木に統一 |
| [ADR 0453](specification/0453-wasmgc-entropy-and-unicode-normalization.md) | Wasm-GC の OS 乱数権限と Unicode 正規化 |
| [ADR 0454](specification/0454-wasm-enumset-command-route.md) | Wasm 3 ターゲットのコマンドと Native AOT での EnumSet |
| [ADR 0455](specification/0455-wasm-never-bitfield-and-plot-coordinates.md) | Wasm の Never、バイナリ配置、Plot の座標 |
| [ADR 0456](specification/0456-wasm-numeric-providers-linear-safetensors.md) | Wasm 3 ターゲットの密行列・PDE・Safetensors と数値許容誤差 |
| [ADR 0457](specification/0457-cli-parse-static-schema.md) | std.cli.parse の静的スキーマと Native・WASI・JavaScript の引数解析 |
| [ADR 0458](specification/0458-wasip2-tcp-connect-handles.md) | WASI 0.2 の TCP 接続ハンドル、期限・取消とリソース解放 |
| [ADR 0459](specification/0459-wasip2-hostname-https-and-web-client.md) | WASI 0.2 のホスト名限定 HTTPS 権限と std.web クライアント |
| [ADR 0460](specification/0460-soa-shared-core-lowering.md) | `Soa[T]` の列指向表現と Native・Wasm 3 種の共有 Core lowering |
| [ADR 0461](specification/0461-ci-scheduling.md) | 実測時間に基づく CI の分割と Stage 2 完成時点での後続ジョブ開始 |
| [ADR 0462](specification/0462-select-order.md) | `Task.select` は待たずに完了した先頭の枝を選ぶ |
| [ADR 0463](specification/0463-wasip2-http-body-streaming.md) | WASI 0.2 の HTTP 本文ストリーミング、SSE とプロキシの中断処理 |
| [ADR 0464](specification/0464-v015-js-core-unification-and-core-budget.md) | v0.14.0 の最終検証と v0.15.0 の JS バックエンドの Core IR 統合・インスタンス削減案 |
| [ADR 0465](specification/0465-constructor-values-package-views-and-run-policy.md) | 関数値としての列挙子、パッケージ単位の lint・doc、Core 実行での `run --policy`、同名の列挙子の codec |
| [ADR 0469](specification/0469-postfix-await-expressions.md) | 式のどこでも使える後置の `.await` と、入れ子の前置 `await` を案内する lint（`SHK-W013`） |
| [ADR 0470](specification/0470-trait-effect-parameters.md) | トレイトのエフェクトパラメータ（`trait Handler[effect e]`・`dyn Handler[Database]`） |
| [ADR 0471](specification/0471-closure-lifetime-library-inlining-and-pivot-scales.md) | クロージャの個数制限の廃止、標準ライブラリのインライン展開、ピボット判定の尺度 |
| [ADR 0472](specification/0472-hostname-https-on-interpreter-and-native.md) | インタプリタと Native のホスト名限定 HTTPS 権限と社内アドレスの拒否 |
| [ADR 0473](specification/0473-blocked-dense-kernels-and-accuracy.md) | 行列積・分解・多次元 FFT のブロック化、極端な値の統計の精度、非同期メソッドのレシーバー |
| [ADR 0474](specification/0474-library-sql-policy.md) | ライブラリの SQL の配布（`[statements]`）、ポリシーの `statements_from`、`shiki policy bundle`、`main` から届く範囲の照合 |
| [ADR 0475](specification/0475-non-finite-arrays-and-float-order.md) | `std.numpy` の NaN・無限大の伝播、浮動小数点の `cmp`、`to_exponential` と `repeat` の上限 |
| [ADR 0476](specification/0476-native-distinct-heaps-and-iterator-positions.md) | Native の `unique`・`BinaryHeap`・融合しない `Iterator` の高速化（ハッシュ表、二分ヒープ、位置で進む段） |
| [ADR 0477](specification/0477-wasm-map-tree-and-hash-table.md) | Wasm の `Map` を、16 件からハッシュ表で表す |
| [ADR 0478](specification/0478-wasm-call-depth-and-heap-growth.md) | Wasm の呼び出しの深さ、小さな関数の展開、ヒープの伸長 |
| [ADR 0479](specification/0479-wasi-bigint-guest-words.md) | WASI の `BigInt` の語をゲストに置き、和差と 1 語の積商を provider なしで計算する |
| [ADR 0480](specification/0480-native-packed-map-rows-and-small-prelude-calls.md) | Native の `Map` の行と短いキーの詰め込み、prelude の小さな関数の展開 |
| [ADR 0481](specification/0481-parallel-moves-jump-tables-and-fused-text.md) | Core JS の並列代入、`match` のジャンプテーブル、文字列の一括連結 |
| [ADR 0482](specification/0482-prelude-inlining-carried-records-and-scalar-facts.md) | prelude の小さな関数の展開、ループが運ぶレコードの分解、定数・値域・静的オフセット |
| [ADR 0483](specification/0483-javascript-reachable-runtime-and-opaque-handles.md) | JavaScript 出力に含めるランタイムの範囲、`--minify`、不透明ハンドル `Opaque[T]` |
| [ADR 0484](specification/0484-package-patches-and-token-fallback.md) | 最上位の `[patch]` による依存の統一、`shiki.lock` の `patched`、拒否された GitHub のトークンを外した再試行 |
| [ADR 0485](specification/0485-array-operators-and-numpy-functions.md) | `NDArray` と `linalg.Matrix` の演算子と `a[(i, j)]`、`std.numpy` の関数の追加 |
| [ADR 0486](specification/0486-native-fma-row-updates-and-scale-free-rank.md) | `Tensor` の列の単位に依存しないランク判定、Native の FMA と行の更新、更新時のコピーの削減と注記 |

## 15. 保留事項

以下は設計の方向性は決まっているが実装前に RFC/ADR が必要。選択肢の列挙は採用確定を意味しない。

| 項目 | 既定案 / 残る論点 |
| --- | --- |
| Wave | Array に統合、時系列メタデータが必要なら Signal/TimeSeries。元の Wave 定義の確認 |
| 完全文法 | newline/semicolon、generic call vs index、struct literal vs block、各出力先での generator と proof の対応、Unicode 規則 |
| 型理論 | dependent calculus の表現力、型推論の決定性、const generic の制限 |
| Effect | 高階の行多相、利用者定義の演算と継続、権限の粒度 |
| GC | tracing/RC 混合、世代/並行方式、FFI pinning、WasmGC と linear memory |
| Resource | キャンセルとトラップでの linear 値の強制消費、MutableView の排他規則 |
| 検証 | proof kernel の calculus、solver 証明書形式、信頼 policy、floating-point verification、temporal logic |
| 整数 | Int/I64 の alias か名目的区別か、Nat の実装 representation |
| ABI | runtime layout、GC roots、async ABI、WIT/WASI 版、target support matrix |
| 数値 | Tensor shape 表現、単位 kind、GPU subset、autodiff の制約 |
| ライブラリ | 公式拡張の実体・依存、SQL schema introspection、GPU/ML backend |
| パッケージ | registry URL、namespace/edition、依存 solver、署名 |
| Notebook | ブラウザ solver（cell ファイル形式と front-end は [ADR 0101](specification/0101-interactive-notebook.md) で決定） |
| ブランド | 既存 Shiki 名との区別、商標・レジストリ名 |
| 言語仕様の形式化 | Lean 側定義と Rust 実装の対応証明の範囲 |

## 16. 統合例

### 16.1 固体電解質の組成と電荷中性

~~~shiki
module chemistry.lgps

struct Composition {
  li: Int,
  ge: Int,
  p: Int,
  s: Int,

  invariant li + 4 * ge + 5 * p == 2 * s
}

fn lgps() -> Result[Composition, String] {
  Composition.try_from(10, 1, 2, 12)
}

fn charge_neutral(c: Composition) -> Bool
  ensures result
{
  c.li + 4 * c.ge + 5 * c.p == 2 * c.s
}
~~~

ここでの電荷中性は Li(+1), Ge(+4), P(+5), S(-2) と仮定した形式酸化数モデルに限る。実材料の安定性、相形成、導電率、欠陥、電子状態は保証しない。不変条件を持つ構造体は `Composition.try_from(...)` が条件を検査して `Result` を返す（構造体リテラルは値を作るときに検査し、偽なら停止する）。`shiki prove` は、不変条件を仮定して `charge_neutral` の `ensures` を proven と報告する。

### 16.2 計測・EIS の型付きデータと物理量

~~~shiki
struct EISPoint {
  frequency: Quantity[F64, Hz],
  real: Quantity[F64, Ohm],
  imag: Quantity[F64, Ohm],
}

fn impedance(p: EISPoint) -> Complex[Quantity[F64, Ohm]] {
  Complex(p.real, p.imag)
}

fn resistance(
  thickness: Quantity[F64, Meter],
  area: Quantity[F64, SquareMeter],
  conductivity: Quantity[F64, SiemensPerMeter]
) -> Quantity[F64, Ohm]
  requires thickness.is_finite() && thickness.value() > 0.0
  requires area.is_finite() && area.value() > 0.0
  requires conductivity.is_finite() && conductivity.value() > 0.0
{
  thickness / (conductivity * area)
}
~~~

R = l/(σA) は均一なバルク伝導モデル。粒界、界面、void、誘電成分を含まない。入力が有限でも浮動小数点演算の結果が有限とは限らないので、strict では別途 underflow/overflow/分母非ゼロ等の証明が必要になる。

### 16.3 型による操作順序の保証

v1.7 開発版では [模擬デバイスの実行例](examples/typestate/main.shiki) で状態ごとの操作と旧ハンドルの再使用を静的に検査する。`affine struct` の構築と移動の規則は [ADR 0020](specification/0020-affine.md) に従う。`let mut` の変数はアフィンな値を持て、移動の後に代入し直せば再び使える。ループの中で移動した外側の `let mut` の変数は、各反復の終わりまでに代入し直す必要がある。複製できる型のフィールドの読み取りは値を移動しない（[ADR 0195](specification/0195-affine-mutable-bindings-and-field-reads.md)）。以下は将来の実機ドライバを想定した設計例。

~~~shiki
newtype Connected = Unit
newtype Measuring = Unit

// 状態を変えるハンドルはアフィン型にし、旧ハンドルの再利用を防ぐ
affine struct Device[State] {
  handle: Int,
}

fn start_eis(device: Device[Connected]) -> Result[Device[Measuring], String]
  effects { Network }
{
  // 実機との通信は省略する。受け取ったハンドルを消費し、測定中のハンドルを返す
  Ok(Device { handle: device.handle })
}
~~~

型検査で未接続状態の Device を渡す誤りを防ぐ。旧ハンドルを再利用できないことはアフィン型規則で別途保証する。実験装置との通信・物理状態・失敗時回復はドライバ契約と実機検証が必要。ドライバの本体を型付き Hole（`?implementation`）にすると、`shiki check` は SHK-H001 で期待される型を示し、プログラムは実行できない。

---

Shiki の設計の中心は、人間が意図・仕様・制約を表現し、AI が実装や証明候補を生成し、言語処理系が決定論的に検査することである。科学、工学、数学、ソフトウェア開発を統一的に記述しながら、証明の範囲と実行時の信頼境界を曖昧にしない。
