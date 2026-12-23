# Shiki Edition 2026 の規範文法と意味論

本書では 1.0 開発版で互換性を検査する移植可能なコアを定義する。[機械可読の表](edition-2026.json) の予約語、演算子、組み込みの型と値の名前、標準メソッドの型も本規定に含む。非同期・ホスト API、数値テンソル、証明言語、対話的な Hole は個別の ADR に従う拡張である。[全体の設計案](../SPECIFICATION.md) にのみ登場する構文を有効とはみなさない。

## 字句

入力は UTF-8。先頭の BOM は受理し、整形結果から除く。LF、CRLF、CR はそれぞれ一つの改行である。診断は元のバイト列の先頭を 0 とする半開区間を使う。行コメント `//` は改行直前まで、入れ子にできる `/* */` は閉じ記号まで空白として扱う。ブロックコメント内部の改行は文の区切りを生成しない。

識別子は `_` または Unicode XID_Start に、ゼロ個以上の XID_Continue を続ける。識別子を NFC で比較し、大文字と小文字を区別する。`reserved` にある単語は識別子にできない。文字列の内容は正規化しない。

整数は 10 進数、または `0b`、`0o`、`0x` に続く 2、8、16 進数。接尾辞は `i` または `u` に `8`、`16`、`32`、`64`、`128` のいずれかを続ける。省略時は `Int`。浮動小数点数は 10 進の整数部の後に小数部または指数部を必要とし、`f16`、`bf16`、`f32`、`f64` 接尾辞を許す。省略時は `F64`。小数点直後には数字、指数記号 `e` または `E` の直後には任意の符号と数字が必要。数字の間に 1 個の `_` を置ける。範囲外の整数と有限値にならない浮動小数点リテラルはエラー。負号を伴う整数リテラルは符号を含めて範囲を検査する。接尾辞のない整数リテラルは、期待される型が固定幅整数（またはその要素の配列）なら、範囲内のときその型になる。範囲外は `SHK-T001`。

文字列は二重引用符、文字は単一引用符で囲む。生の改行は禁止。`\n`、`\r`、`\t`、`\0`、`\\`、`\"`、`\'`、`\u{...}` を使える。Unicode エスケープは 1 から 6 桁の 16 進数でスカラー値を表す。文字リテラルは展開後にちょうど 1 個のスカラー値を含む。

`"""` で始まる文字列は次のエスケープされていない `"""` までで、生の改行を含められる。`r` の直後に 0 個以上の `#` と `"` が続くと生文字列で、`"` と同じ数の `#` で終わり、エスケープを処理せず改行を含められない。`r"""`（`#` を前置してもよい）は複数行の生文字列。複数行の形は、改行を LF にし、開始直後の空白だけの行と終わりの記号の前の空白だけの行を除き、残りの空白でない行と除いた最後の行に共通する先頭の空白を各行から除き、空白だけの行を空にしてから、生でなければエスケープを展開する（[ADR 0099](0099-syntax-completion.md)）。`'` に識別子が続き、その後に `'` がなければループのラベル `label` である。

## 構文

`[ X ]` は省略可能、`{ X }` は 0 回以上の繰り返し。`list(X)` は末尾コンマを許すコンマ区切りの 0 個以上の X、`nonempty(X)` は同じ形式で 1 個以上。`members(X)` は区切りを先頭と末尾にも許す `sep` 区切りの 0 個以上の X を表す。`sep` は 1 個以上の改行、セミコロン、コンマ。識別子を `id` と書く。

~~~ebnf
file       = [sep] [ "module" path [sep] ] { import [sep] } { decl [sep] } EOF
path       = id { "." id }
import     = "import" path [ "as" id ]
ref        = id [ "." id ]
decl       = [ "@" "test" ] [ "pub" ] function
           | { derive } [ "pub" ] [ "affine" ] "struct" id [ "[" nonempty(generic) "]" ] "{" members(field) [ "invariant" expr { sep } ] "}"
           | { derive } [ "pub" ] [ "affine" ] "enum" id [ typeParams ] "{" members(variant) "}"
           | [ "pub" ] "type" id [ typeParams ] "=" type
           | [ "pub" ] "trait" id [ ":" ref { "+" ref } ] "{" members(proto | function | "type" id) "}"
           | "impl" [ "[" nonempty(generic) "]" ] ref [ typeArgs ] [ "for" ref ] [ "[" nonempty(id) "]" ] "{" { [ "pub" ] function [sep] | "type" id "=" type [sep] } "}"
           | [ "pub" ] "newtype" id "=" scalar [ "where" expr ]
           | [ "pub" ] "const" id ":" type "=" expr
derive     = "@" "derive" "(" nonempty(id) ")" [sep]
typeParams = "[" nonempty(id | constParam) "]"
constParam = "const" id ":" "Nat"
field      = [ "pub" ] parameter [ "=" expr ]
variant    = id [ "(" list(type) ")" | "{" members(id ":" type) "}" ]
function   = "fn" id [ "[" nonempty(generic) "]" ] signature { contract sep } block
generic    = constParam | id [ ":" ref { "+" ref } ]
typeArgs   = "[" nonempty(type | decimal) "]"
proto      = "fn" id signature
signature  = "(" list(parameter) ")" [ "->" type ] [ "effects" "{" members(id) "}" ]
parameter  = ( id | pattern ) ":" type
tuple(X)   = "(" X "," nonempty(X) ")"
unit       = factor { ("*" | "/") factor }
factor     = (id | "(" unit ")") [ "^" [ "-" ] decimal ]
quantity   = "Quantity" "[" "F64" "," unit "]"
type       = quantity | tuple(type) | ref [ typeArgs ] | "fn" "(" list(type) ")" "->" type
scalar     = "Unit" | "Int" | "I64" | "Bool" | "F64" | "Char" | "String"
           | "I8" | "I16" | "I32" | "I128" | "U8" | "U16" | "U32" | "U64" | "U128"
           | "F16" | "BF16" | "F32"
contract   = ( "requires" | "ensures" | "decreases" ) expr
block      = "{" members(statement) "}"
statement  = "let" pattern [ ":" type ] "=" expr
           | "let" [ "mut" ] id [ ":" type ] "=" expr
           | "let" pattern "=" expr "else" block
           | "assert" expr | function | id [ "[" expr "]" ] assign expr | expr
assign     = "=" | "+=" | "-=" | "*=" | "/=" | "%="
expr       = prefix { postfix | binary prefix | "|>" ref [ [typeArgs] arguments ] }
prefix     = { "-" | "!" | "~" } primary
postfix    = "." decimalIndex | arguments | "[" expr "]" | "." id | "?"
arguments  = "(" list(expr) ")"
primary    = tuple(expr) | "break" [label] [expr] | "continue" [label] | literal | ref | ref typeArgs arguments | ref "." id | "(" [expr] ")" | "[" list(expr) "]"
           | ref "{" members(initializer) [ ".." [ expr ] { sep } ] "}" | block
           | "fn" "(" list(( id | pattern ) [ ":" type ]) ")" [ "->" type ] block
           | conditional
           | [ label ":" ] "while" condition { loopSpec sep } block
           | [ label ":" ] "loop" { loopSpec sep } block
           | [ label ":" ] "for" pattern "in" expr { loopSpec sep } block
           | "match" expr "{" members(arm) "}" | "return" [expr]
condition   = [ "let" pattern "=" ] expr
conditional = "if" condition block [ "else" ( block | conditional ) ]
initializer = id ":" expr
loopSpec    = ( "invariant" | "decreases" ) expr
arm         = pattern [ "if" expr ] "=>" expr
pattern     = alternative { "|" alternative }
alternative = tuple(pattern) | "_" | [ "mut" ] id | id "@" alternative | "()" | "(" pattern ")"
            | patternLiteral | bound ( "..=" | "..<" ) bound
            | ref [ "." id ] [ "(" list(pattern) ")" ]
            | ref "{" members(fieldPattern) [ ".." { sep } ] "}"
            | "[" list(pattern | ".." [ id ]) "]"
fieldPattern = [ "mut" ] id | id ":" pattern
bound       = patternLiteral | ref
~~~

- `module` と `import` は次の項目の前に `sep` が必要。`ref` の先頭が import 別名のときは次の名前をそのモジュールで解決する。型のコンストラクタや `Map.new`、`Set.new`、`T.try_from` は修飾名として解決し、それ以外のドットはフィールドまたはメソッドを選ぶ。
- `conditional` は `if` から始まる同じ規則。条件、ループの対象、契約、`match` の対象の最上位で構造体を構築するときは丸括弧で囲む。`literal` は文字、文字列、数値、`true`、`false`。`patternLiteral` は浮動小数点以外のリテラルで、整数には負号を許す。大文字で始まるパターン名はコンストラクタとして扱う。構造体・範囲・配列のパターン、`id @ alternative`、`mut id` は [ADR 0118](0118-patterns.md) に従う（後述）。
- `binary` は [演算子表](edition-2026.json) の優先度 3 から 14。大きい値ほど強く、後置は 15、べき乗は 14、パイプは 2。単項は後置の次、べき乗より先に結合する。負号の直後の整数は一つの符号付き値として扱う。べき乗 `**` は右結合、他の二項演算は左結合。比較同士と範囲同士の連鎖は括弧を必要とする。`a |> f(b)` は `f(a, b)` に展開する。
- 丸括弧、角括弧の直下の改行は空白。二項演算子の直後など式を必要とする場所では改行を許す。`return` または `break` の直後が区切りなら値は Unit。ブロック末尾の式は直後が改行だけでもブロックの値となる。末尾のセミコロンやコンマは値を破棄する。末尾に値がなければ Unit。

## パターンを使った条件とループの値

`if let p = e { a } else { b }` は `match e { p => { a }, _ => { b } }` の意味を持つ。対象 `e` の評価は 1 回で、成功した分岐にだけ名前を束縛する。暗黙の失敗分岐は到達不能でも許す。通常の `match` では網羅性と到達可能性を引き続き検査する。`else` を省略した場合は空のブロックと同じである。分岐の合流点での型検査とアフィン値の移動検査は `match` と共通である。

`while let p = e { body }` は無条件の反復の中で毎回 `e` を評価し、照合に失敗したら直ちに抜ける。各回の束縛は独立し、反復の外側にあるアフィン値は消費できない。ループ契約は照合の前と通常の反復終了時に検査し、照合に失敗した場合は `break` と同様にその回の終了時検査を行わない。

`loop` の本体は `Unit` または `Never`。最内の `loop` を抜ける `break expr` は `expr` を一度評価してから `defer` を実行し、その値をループ式の結果とする。値なしの `break` は `Unit`。各 `break` で返す値の型を統一し、値を返す経路がない式は `Never` とする。`while`、`while let`、`for` に値付きの `break` を使うと `SHK-T005` になる。

`**` は両辺が `Int` または両辺が `F64` のときに使える。整数の指数は 0 以上で、`0 ** 0` は 1。負の指数は `SHK-R007`、オーバーフローは `SHK-R001`。浮動小数点は `powf` 相当のべき乗を計算する。`-2 ** 2` は 4 で、`2 ** 3 ** 2` は 512。整数の `^` はビット XOR のままとする。

## 構文の補完

[ADR 0099](0099-syntax-completion.md) に従う。`p | q` はいずれかの選択肢に一致すれば一致し、すべての選択肢が同じ名前を同じ型で束縛する（欠ければ `SHK-M004`、型が違えば `SHK-T001`）。`let p = e else { b }` は `b` が発散しなければならず（`SHK-T005`）、`match e { p => { ブロックの残り }, _ => b }` と同じ意味を持つ。常に一致する `p` は `SHK-M002`。ラベル付きの `break` と `continue` はその名前を持つ最も内側のループを対象にし、関数・クロージャー・`defer` の境界を越えない（存在しなければ `SHK-T005`）。値付きの `break` の対象は `loop` に限る。型を省略したクロージャーの引数は期待される関数型から決め、決まらなければ `SHK-T003`。最上位の `const` は大文字で始まり、`Int`、`F64`、`Bool`、`Char`、`String` の定数式（他の定数を含む）をコンパイル時に評価して、式とパターンの参照をその値のリテラルに置き換える。循環は `SHK-C004`。

## 構造体・範囲・配列のパターン

[ADR 0118](0118-patterns.md) に従う。`S { f: p, g, .. }` は構造体 `S` の値に一致し、名前を挙げたフィールドを照合する（`g` は `g: g`）。`..` がなければ全てのフィールドを挙げる（不足は `SHK-T002`、重複は `SHK-N002`、構造体でない名前は `SHK-T001`）。`lo..=hi` と `lo..<hi` は `Int`、固定幅整数、`Char` の範囲で、両端は同じ型のリテラルか定数、空の範囲は `SHK-T001`。`[p, q]` は長さがちょうど一致する `Array` に、`[p, ..r, q]` は長さが前後の要素数以上の `Array` に一致し、`..r` は間の要素を新しい `Array` として束縛する（`..` は束縛しない）。`n @ p` は `p` に一致した値全体を `n` に束縛し、`(p)` はパターンをまとめる。関数（本体を持つもの）とクロージャーの引数にも必ず一致するパターンを書け、本体の先頭の `let` と同じ意味を持つ。`mut n` はパターンの名前を書き換えられる複製として束縛し、`let mut n = n` を一致した先の先頭に置いたのと同じ意味を持つ。網羅性の検査では構造体を唯一のコンストラクタ、配列を長さによるコンストラクタとして扱い、範囲と整数・文字のリテラルはワイルドカードなしに網羅しない。

## ビットフィールドとパケット

[ADR 0108](0108-bitfields-and-endian-integers.md) に従う。`@bitfield(背後の型, lsb0 | msb0)` と `@packet` は `struct` の直前に置く属性で、フィールドの前の `@bits(幅)`・`@bits(幅, at = 位置)` は `@bitfield` の構造体でだけ書ける。背後の型は `U8`、`U16`、`U32`、`U64` とそのエンディアン付きの別名、フィールドは `Bool`（幅 1）と `U8`〜`U64`（幅は 1 から型の幅、既定は型の幅）。フィールドは宣言順に前のフィールドの直後（`at` があればその位置）から置き、型の幅の超過、はみ出し、重なりは `SHK-T001`。`lsb0` はビット 0 が最下位、`msb0` は最上位。ビットフィールドは各フィールドが幅に収まるという不変条件を持つ構造体で、`try_from`、`with_<フィールド>`、`from_bits`、`from_bytes` は範囲外の値や 0 でない未使用ビットを `Err` にする。`to_bits` は未使用ビットを 0 にして詰め、`to_bytes` は背後の型のバイト順で並べる。`from_bytes` は長さがちょうどでない入力と 0..255 の外の要素を `Err` にする。`@packet` のフィールドは `U8`、`I8`、`Bool`（0 または 1 のバイト）、エンディアン付き整数、同じモジュールで先に宣言したバイト順付きのビットフィールドとパケットで、宣言順にすき間なくバイトを並べる。バイト順のない多バイトの整数は `SHK-T001`。`T.from_bits`、`T.from_bytes`、`T.byte_len` は、`T` が同じファイルの配置付きの構造体でローカル変数でないとき、または修飾名の直後が呼び出しのときに生成した関数を呼ぶ。`U16Be` などの 12 個の型名は、同名の型の宣言がなければ対応する固定幅整数（`I64Be`・`I64Le` は `Int`）の別名になる。

## v1.1 の総称型と反復

構造体・列挙型の型引数は宣言時の順序を保ち、構築のたびに新しく推論する。フィールドと列挙子の引数に同じ型引数を代入する。引数の個数と型の一致を検査し、決定できない場合は型注釈を求める。名前付きフィールドの列挙子 `E.V { f: x }` は宣言のフィールドを全て過不足なく受け取り、パターン `E.V { f, .. }` は構造体のパターンと同じ規則で照合する。同じファイルの列挙型なら `V { .. }` と列挙型の名前を省ける（[ADR 0120](0120-record-variants-and-nested-functions.md)）。タプルは 2 要素以上で、位置、要素数、各要素の型を照合する。decimalIndex は 0 始まりの十進整数。let と for のパターンは必ず成功する必要がある。

break は最も内側のループを直ちに抜け、continue は次の反復へ進む。while の continue では不変条件と減少量を通常の反復終了と同様に検査する。関数・クロージャ境界を越える移動と契約内の移動は拒否する。配列の push、zip、sorted は新しい値を返す。zip は短い方で止まり、slice(start, end) は半開区間が無効なら None。sorted は基本スカラーの昇順で、浮動小数点の NaN は末尾にまとめる。Iterator.enumerate は 0 始まりで、走査ごとに番号を初期化する。

## 型引数を指定する呼び出しと実装

関数の型引数を明示するときはすべてを宣言順に指定する。`f[T](x)` の `f` が局所束縛なら、`f[T]` は添字アクセスである。制約を `+` で並べるとすべてを要求する。同じ制約の重複と、同名のメソッドが複数の制約から見える呼び出しは拒否する。

`impl[T] R[T]` と `impl[T] Trait for R[T]` は、実装の型パラメータを対象型の引数に過不足なく宣言順に用いる。メソッドの `Self` は型引数を含む受け手の型を表す。`impl` の型パラメータに付けた制約は、直接呼び出しとトレイトを介した呼び出しの両方で検査する。構造体の不変条件を検査する `R.try_from[T]` も構造体と同じ型パラメータを持つ。詳細は [ADR 0031](0031-generics.md) に従う。固有の `impl` に書いた最初の引数が `self` でない関数は関連関数で、`R.f(...)`、`impl` の中の `Self.f(...)`、取り込んだモジュールの `m.R.f(...)` で呼ぶ。メソッドとしては呼べない。固有の `impl` のメソッドと関連関数は `impl` の型引数に続けて自身の型引数を宣言できる。`trait B: A` を実装する型は `A` も実装し、制約 `T: B` は `T: A` も与える。`struct S[T: Ord]` の制約は構築のたびに検査し、`S` の `impl` はそれを仮定する（[ADR 0119](0119-associated-functions-and-traits.md)）。

`impl` のトレイト名に続く `typeArgs` は型引数を持つトレイト（`impl From[Int] for Meters`、`impl Mul[F64] for Vec2`）を実装する。トレイトのメソッドに本体を書くと既定実装になり、実装が同名のメソッドを書かなければそれを使う。`@derive(...)` は構造体と列挙型に標準トレイト `Eq`・`Hash`・`Ord`・`Default`・`Display` の実装を生成する。標準トレイトの一覧と解決規則は [ADR 0104](0104-standard-traits-and-derive.md) に従う。構造体フィールドの既定値（`field: Type = expr`）、省略構築構文 `S { f: v, .. }` / `S { .. }`、全フィールドに既定値を持つ構造体の自動 `Default`、および `invariant` 構造体の既定値検証は [ADR 0111](0111-struct-default-field-values.md) に従う。構造体・列挙型・フィールド・バリアントに付ける形式非依存の `@serde(...)` 属性（JSON・TOML・YAML・CSV 統一、`Quantity` 変換、既存 `@json` / `@csv` との優先順位）は [ADR 0112](0112-unified-serde-attributes.md) に従う。

`type Alias = T` は透過的な型別名を宣言する。トレイトで `type Item` を宣言したら実装で対応する型を一度だけ指定する。`Self.Item` は実装の関連型、`S.Item` は `S` の制約が一意に指定する関連型を参照する。`const N: Nat` は型の中で使う非負整数で、テンソルの次元にも使用できる。推論と展開の上限は [ADR 0041](0041-type-system.md) に従う。

## 型と実行

1. モジュール内の宣言を本体より先に解決する。公開には `pub` が必要で、構造体フィールドの可視性は個別に決まる。循環 import はエラー。関数引数は型を明示し、名前付き関数の省略された戻り型は Unit。型引数は呼び出しごとに推論する。曖昧な式は注釈で確定する。束縛は既定で不変。再代入には `let mut` が必要で、コピーした配列やコレクションの観測結果は変わらない。
2. エントリは引数なしの `main`。受け手、引数、演算のオペランドを左から評価する。`&&` と `||` は短絡し、`if` は選択した枝だけを評価する。`match` は上から最初にパターンとガードが成立した枝を選び、ガードのある枝を網羅性の根拠にしない。`for` は失敗しないパターンを必要とする。
3. `Int` と `I64` は同じ符号付き 64 ビット整数。加減乗除、単項負号、剰余で表現できない結果は `SHK-R001`。除算は 0 方向に切り捨て、剰余の符号は被除数に従う。`Int.MIN` と `-1` の除算・剰余はともにオーバーフロー。ゼロ除算は `SHK-R002`。シフト数は 0 以上ビット幅未満、左シフトは上位ビットを捨て、右シフトは符号付きなら符号拡張、符号なしなら 0 拡張する。単項 `~` は `Int` と固定幅整数のビットを反転し、同じ型の 2 の補数として解釈する。`rotate_left` と `rotate_right` は回転数をビット幅で割った非負の剰余で回し、`bit` と `with_bit` のビット位置が 0 以上ビット幅未満でなければ `SHK-R001`。幅ごとの境界と丸めは [ADR 0032](0032-precision.md) に従う。`F64` への暗黙変換はない。浮動小数点比較は IEEE 754 に従う。
4. `?` は `Some`、`Ok` の中身を返す。`None`、`Err` は同じ種類の戻り型を持つ関数から早期に戻る。エラー型は一致が必要。`requires` は本体の前、`ensures` は早期返却を含む正常終了時に引数と `result` を使って検査する。偽の `assert` は `SHK-R003`、契約違反は `SHK-R004`。`print` と `println` は Console 効果を要する。後者は末尾に LF を一つ加える。
5. `Array` は 0 始まり。範囲外の添字は `SHK-R007`、`get` は `None`。`Map` と `Set` のキーは固定幅整数（Int を含む）、Bool、Char、String と、これらを要素とする空でないタプル（[ADR 0115](0115-collection-and-numeric-api-additions.md)）。辞書と集合はキーの昇順に反復する。`..<` は終端を含まず、`..=` は含む。降順の範囲は空。Iterator の `map`、`filter`、`take` は遅延評価し、走査ごとにカウンタを初期化する。
6. [標準メソッド一覧](edition-2026.json) の `T`、`U`、`E`、`K`、`V` は型変数。`unwrap_or` は通常の呼び出しと同じく引数を必ず評価する。`checked_` 系は整数のオーバーフローとゼロ除算を `None` に変換する。`String.to_int` は省略可能な先頭の符号と 1 個以上の ASCII 十進数字だけを受理し、失敗時は `None`。`trim` は両端の Unicode 空白を除去する。`len` と `get` はスカラー値単位、`byte_len` は UTF-8 のバイト数。`split` は区切りの一致を左から重ならないように消費し、空要素を残す。空の区切りは先頭、スカラー間、末尾で一致する。
7. `Option[T]` と `Result[T, E]` の `map` と `and_then` は `Some` と `Ok` の場合にのみ純粋な関数を 1 回呼ぶ。`map` は結果を同じ種類の成功値で包み、`and_then` は関数の返した `Option[U]` または `Result[U, E]` を返す。`None` と `Err` はそのまま伝える。`Option.filter` は成功値が述語を満たすときだけ残す。述語に渡した値を再利用するのでアフィン型には使えない。`Option.or_else` は `None` の場合のみ引数なしの関数を呼ぶ。`Result.ok()` と `err()` は対応する側を `Some` として取り出し、もう片方では `None` を返す。
8. `unwrap_or_else` は欠損時には引数なし、失敗時にはエラーを引数として代替値を計算する。`unwrap` と `expect(message)` は成功値を返し、欠損時や失敗時は呼び出し範囲に `SHK-R003` のトラップを起こす。`expect` の診断には指定したメッセージを用いる。

診断の規定は [JSON スキーマ](diagnostic.schema.json)、互換性の適用条件は [ADR 0013](0013-compatibility.md) に従う。

## 名前付きの基本型とアフィン構造体

`where` を持たない大文字始まりの `newtype X = T` は `X(value)` で構築し、`.value()` で基底値を取り出す。`where` があれば従来どおり `X.try_from(value)` を使う。

`affine` は `struct` と `enum` の前でのみ修飾子になる。定義元のモジュール内でのみ構築でき、不変条件は併用できない。束縛の読み出しは値全体を消費する。タプル、Option、Result は要素のアフィン性を引き継ぐ。分岐と繰り返しは [ADR 0020](0020-affine.md) に従う。アフィンな総称コンテナの型引数は、複製可能な格納先に到達しない場合に限りアフィンな値を受け入れる。格納先の規則と独立診断の範囲は [ADR 0036](0036-diagnostics.md) に従う。

## イテレータの検索と集約

各走査は独立した状態を持つ。メソッドは左から順に適用し、`position` はそこまでの出力の通し番号を 0 から数える。`try_fold` は最初の `Err` で走査を終える。停止条件、空入力、個数の規則は [ADR 0021](0021-iterator-search.md) に従う。

### 安定ソートと比較

`Array[T].sort_by_key(fn(T) -> K)` は入力順に各要素のキーを1回計算し、その昇順で新しい配列を返す。`K` と `sorted()` の要素型には整数、浮動小数点数、Bool、Char、String と、次に定める順序を持つキーを使える。浮動小数点数は `-0.0` を `+0.0` の前に置き、全ての NaN を符号・ペイロードにかかわらず同順位として正の無限大の後に置く。通常の比較演算子は IEEE 754 に従う。

`sort_by(fn(T, T) -> Int)` は比較結果の符号が負なら左、正なら右を優先し、0 なら同順位とする。比較関数には一貫した順序を指定する。長さ1の列から始めて隣り合う列を左から順に併合し、各段階で列の長さを倍にする。比較中のトラップは直ちに伝播する。いずれの整列も同順位の入力順を保つ。

順序を持つキー（[ADR 0091](0091-sorting-helpers.md)）は上の型に加え、順序を持つキーを要素とするタプル・配列・`Option`（[ADR 0115](0115-collection-and-numeric-api-additions.md)）と `std.order.Reverse` で包んだ順序を持つキーとする。タプルと配列は左の要素から順に比べ、最初に異なる要素の順序に従い、一方が尽きたら短い方を前に置く。`None` は `Some` の前に置く。`Reverse(x)` は `x` の順序を逆にし、同順位は変えない。`sorted()`、`sort_by_key`、`min()`、`max()`、`min_by_key`、`max_by_key`、`to_min_heap(_by_key)`、`to_max_heap(_by_key)` と下の補助はこの順序を使う。比較演算子 `<`、`<=`、`>`、`>=` は数値、Char、String、同じ次元・種類の物理量と、これらを要素とするタプルに使える。タプルは IEEE 754 の部分順序で左から比べ、決定に関わる要素が NaN なら結果は偽とする。配列の比較演算子は要素ごとの演算のままとする。

- `Array[T].binary_search(x)` と `binary_search_by_key(k, f)` は区間 `[lo, hi)` を `[0, len)` から始め、`mid = lo + (hi - lo) / 2` のキーが目標より小さければ `lo = mid + 1`、そうでなければ `hi = mid` とする。`lo == hi` で止まり、最後に `hi` を動かした比較が同順位なら `Ok(lo)`、それ以外は `Err(lo)` を返す。整列済みの入力では最も左の一致または挿入位置になる。`f` は調べた位置でだけ呼ぶ。
- `top_k(k)` と `top_k_by_key(k, f)` はキーの降順、`bottom_k(k)` と `bottom_k_by_key(k, f)` は昇順に最大 `k` 個を返し、同順位は入力順とする。`xs.bottom_k(k) == xs.sorted().take(k)`、`xs.top_k(k) == xs.sort_by_key(fn(x: T) { order.Reverse(x) }).take(k)` が成り立つ。キーは入力順に各要素で1回計算し、保持する要素は `k` 個以下とする。`k = 0` では入力を読まずキーも計算しない。負の `k` は呼び出し時に `SHK-R007`。`Array[T]` と `Iterator[T]` の両方に定義し、結果は配列とする。
- `partition(p)` は `p` が真の要素と偽の要素を入力順に `(Array[T], Array[T])` で返す。`group_by_key(f)` は隣り合い `f` の値が `==` で等しい要素を `(キー, Array[T])` にまとめ、キーには各組の先頭要素の値を使う。キーの型には `==` を使える型が必要で、NaN のキーは毎回新しい組を始める。いずれも `Array[T]` と `Iterator[T]` の両方に定義し、イテレータは1回だけ走査する。
- `Array[T]` と `Iterator[T]` の `group_by(f)` は、`f` の値が等しい要素を位置にかかわらず入力順の配列にまとめ、`Map[K, Array[T]]` で返す。`Array[T].sorted_desc()` は `sorted()` の逆の順序による安定な整列で、要素の条件も同じとする。`Iterator[(K, V)].to_map()` は `Map.from` と同じく最後の値を残す。`Int.then(other)` は自身が 0 なら `other`、それ以外は自身を返す（[ADR 0359](0359-practical-syntax-and-stdlib-additions.md)）

### 配列と辞書

- `contains(x)` は要素の有無、`index_of(x)` は先頭から最初に一致した位置を `Option[Int]` で返す。`dedup()` は連続する各同値列の先頭を残し、`unique()` は全体で最初に現れた値だけを入力順に残す。4つの操作には `==` を使える型が必要で、NaN 同士は一致しない。
- `windows(n)` は開始位置を1ずつずらして長さ `n` の部分配列を並べる。出力に含まれる部分配列の長さの合計が 1,048,576 を超えると `SHK-R005`。`chunks(n)` は先頭から重ならない長さ `n` の部分配列に区切り、短い末尾も残す。空入力の結果はともに空配列。
- `concat(ys)` と `extend(ys)` は同じ型の配列を連結し、`reverse()` は逆順にした配列を返す。いずれも入力を変更しない。`Map[K,V].entries()` はキー昇順の `Iterator[(K,V)]` を返す。辞書自体の反復は引き続きキーだけを返す。
- `Array[T].take(n)` は先頭の `min(n, len)` 個、`Array[T].skip(n)` は先頭の `min(n, len)` 個を除いた残りを新しい配列で返し、入力を変更しない。結果の長さは入力を超えない。負の `n` は `Iterator[T].take`、`skip` と同じく呼び出し時に `SHK-R007`。`xs.take(n) == xs.iter().take(n).collect()` と `skip` の同様の等式が全ての `n >= 0` で成り立つ。
- `Array[T]` は長さを持つ即時の値、`Iterator[T]` は遅延で終わらない場合もある列として、長さ・添字・並べ替え・二分探索・重複除去・区切りは配列、変換・絞り込み・集約はイテレータにだけ定義する。1回の走査で配列を返す `top_k`、`bottom_k`、`partition`、`group_by_key` とその `_by_key` 版は両方に定義する。一方にだけあるメソッドや `Iterator[T]` への添字は `SHK-T001` とし、メッセージで `.iter()`、`.collect()` または対応するメソッド（`count`、`nth`、`rev`、`reverse`、`len`、`get`、`chain`、`any`、`position`）を示す。

### 配列の一括演算とステンシル

- `Array[F64]` の `add(b)`、`sub(b)`、`mul(b)`、`div(b)` は同じ位置の要素どうしの四則演算、`scale(k)` は各要素と `k` の積、`add_scaled(k, b)` は `a[i] + k * b[i]`（積を丸めてから加える。融合積和は使わない）を新しい配列で返す。`Array[Bool].select(a, b)` は真の位置で `a[i]`、偽の位置で `b[i]` を選ぶ。長さが異なると `SHK-R007`。
- `shift(k, fill)` は位置 `i` に `a[i + k]` を置き、範囲外は `fill` とする。2 次元の格子は行優先で `nx` 列の配列として表す。`shift2d(nx, dx, dy, fill)` は列 `x + dx`、行 `y + dy` の値、格子外は `fill`、`roll2d(nx, dx, dy)` は両方向に周期的にずらした値を置く。
- `stencil2d(nx, weights, fill)` は 9 個の重みを行優先（`dy` = -1, 0, 1 の外側に `dx` = -1, 0, 1）で受け取り、内部の点では 0 でない重みと近傍の積を左から順に加えた値（項がなければ 0.0）、外周の行と列では `fill` を置く。
- `nx` が正でないか要素数を割り切らない場合と、重みが 9 個でない場合は `SHK-R007`。どの演算も入力を変更せず、結果の長さは入力と等しい。各要素は決まった順の IEEE 754 演算で計算し、全てのバックエンドで同じビット列になる。設計は [ADR 0090](0090-fast-closures-and-stencils.md) に従う。

### 遅延処理と終端操作

- `sum()` と `product()` は数値に定義し、要素型の 0 または 1 から左順に加算または乗算する。丸め、整数のオーバーフローも各演算に従う。空入力では初期値を返す。
- `min()`、`max()` は `sorted()` と同じ順序を使う。`min_by_key(f)`、`max_by_key(f)` は各要素のキーを1回計算して比較する。最小・最大の要素を `Some` で返し、同順位なら最初の要素を採用し、空入力は `None`。
- `nth(i)` は 0 始まりの位置 `i` で走査を止め、その要素を `Some` で返す。先に入力が尽きた場合は `None`。`step_by(n)` は位置 0、`n`、`2*n` の順に取り出す。`nth` の負の位置と `step_by`、`windows`、`chunks` の 0 以下の幅は呼び出し時に `SHK-R007`。
- `zip(other)` は左右のイテレータから対を作る。右の個数の既知の上限に達した場合は次の左要素も要求しない。それ以外は左から順に1要素ずつ要求し、どちらかが尽きた時点で終了する。`chain(other)` は左が尽きてから右を走査する。`flat_map(f)` は各要素に対し `f` が返す配列またはイテレータを順番に展開する。短絡時も開いた順の逆に走査を終了し、ジェネレータの後始末を行う。
- `rev()` は配列・整数範囲・文字列の `chars()` を末尾から読む。これらの入力に `map`、`filter`、`filter_map` のみを適用した場合も逆方向に走査する。他の入力は有限であることを要し、最初に要素が要求されたときに全入力を保持して逆順に返す。`rev().take(0)` では入力を読まない。コールバックはいずれも純粋とする。

## コレクションと数値の追加 API

配列の `insert`、`remove_at`、`swap`、`fill`、`split_at`、`rotate_left`、`rotate_right`、`pop`、`is_sorted`、`flatten`、`Array.filled`、`Array.from_fn`、イテレータの `scan`、`cycle`、`flatten`、`unzip`、`collect_string`、`for_each`、`min_by`、`max_by`、集合演算、辞書の `get_or`、`update`、`upsert`、`merge`、`filter`、`map_values`、整数と浮動小数点数の補助メソッドと定数、`panic`、`todo`、`unreachable`（`SHK-R012`）、`String` と物理量の複合代入、即時に呼び出すコールバックのエフェクトは [ADR 0115](0115-collection-and-numeric-api-additions.md) に従う。ただし `Array.filled` と `Array.from_fn` の長さは 0〜16,777,216 とする（[ADR 0221](0221-larger-standard-library-limits.md)）。

`Map` の要素を更新する代入 `m[k] = v`、`m[k] += v`、`m[k] .= f(x)` と、キーがなければ初期値に関数を適用する `Map.update_or` は [ADR 0355](0355-map-element-update-syntax.md) に従う。`m[k]` は代入の左辺にだけ書ける。

## フーリエ変換

`F64` と `Array[F64]` の `grad` と `value_and_grad` は同型の入力から `F64` を返す純粋な関数を 1 回評価し、勾配または値と勾配の組を `Result` で返す。`F64.stop_gradient()` は値を変えずに依存を切る。自然指数関数 `exp`、自然対数 `ln`、双曲線正接 `tanh` を含む規則は [ADR 0024](0024-autodiff.md) に従う。

`Array[F64]` または同次元の実数物理量の配列の `coordinates()` は単位名と数値配列の組を返す。裸の数値と空配列の単位名は空文字列である。描画時の制約は [ADR 0029](0029-plot.md) に従う。

テンソルも同じ勾配 API を持ち、勾配は入力と同じ型・形状を保つ。`relu` と `tanh` は要素ごとに作用し、行列の `add_bias` は列数と同じ長さの同精度ベクトルを各行に足す。[ADR 0025](0025-tensor-grad.md) を参照。

行列 `Tensor[D, M, N]` の `solve` は M = N、`least_squares` は M ≥ N を要求する。右辺は同じ精度 D の長さ M のベクトルか M 行の行列とし、成功値は先頭次元を N に置き換えたテンソルになる。数値ランク不足や非有限値は `Err(String)` とする。詳細は [ADR 0023](0023-linear-systems.md) に従う。

`F64` の `sin()` と `cos()` はラジアンを受け取る。配列の `fft()` は負の指数の離散フーリエ変換、`ifft()` は正の指数で要素数による正規化を含む逆変換を行う。単位、長さ、丸めとエラーの規則は [ADR 0022](0022-fourier.md) に従う。
