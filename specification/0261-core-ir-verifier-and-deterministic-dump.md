# ADR 0261 — Core IR の verifier と決定的な dump

採用。#455 の Phase 1b、#462。ADR 0258 で定めた Core の構築規約を検査する
`ir::verify` と、正準テキストを返す `ir::dump_core` を
`crates/shiki-interpreter/src/ir/{verify,dump}.rs` に置く。公開 API だけを使う検査例は
`crates/shiki-interpreter/tests/ir_verify_dump.rs`。実行経路、CLI、診断は変わらない。
#493 はこの文書と golden を基準に Shiki へ移植する。

Environment・Capture・Closure の暫定検証規約と環境の dump 形式は ADR 0267 で更新した。

## verify

`verify(&Program<core::Function>) -> Result<Verified<'_>, Vec<Violation>>`。
違反が一件もないときだけ不変借用を `Verified` で包む。`Verified` の
フィールドは `verify.rs` の外から見えず、`ir::verify` が唯一の構築手段になる。
まず最上位の宣言を検査し（下記「宣言」）、次に関数ごとに二回走査する。

1. 全ブロックの引数と命令の結果を宣言順に登録する。定義の総数を n とし、
   ValueId は 0..n に収まり（`ValueOutOfRange`）、重複しない（`DuplicateDefinition`、
   最初の定義を採用）。ビルダーは常に密な番号を振るため、範囲の上限に
   `Function` の非公開カウンタは使わない。
2. ブロック順、各ブロックでは引数、命令、終端の順に使用・型・辺を検査する。

宣言レベル（block = None）では signature の module 番号（`UnknownModule`）、
item と各仮引数の Span、型、効果行を検査し、
ブロックがなければ `MissingEntry` だけを報告して本体の検査を省く。

### 支配と到達不能ブロック

入口から到達できるブロックについて Cooper–Harvey–Kennedy の反復法で直接支配木を求める。
後続は終端の辺の順（Branch は then, else、Switch は case 順、default）で、
存在しない宛先は無視する。深さ優先の後順は明示的なスタックで求め、再帰しない。
位置は引数を 0、命令 k の結果を k + 1、終端を命令数 + 1 とし、
ブロック B の位置 p での値 v の使用は次の場合だけ有効とする。

- v が B で定義され、その位置が p より前（同じ命令の結果も不可）。
- v が別のブロック D で定義され、D が B を厳密に支配する。

それ以外は `DominanceViolation`。兄弟の枝の値を合流で直接読むこと、
ループ本体の値を出口で読むことはこれに当たる。値は宛先のブロック引数で渡す。

到達不能ブロックも ADR 0258 どおり構造検査する。未定義値、終端の欠落、
型・個数の不一致、存在しない宛先、入口への辺、同一ブロック内の前方使用は
すべてのブロックで拒否する。到達不能ブロックでは他のブロックの定義への支配は
空虚に成り立つものとし、定義が存在すれば受け入れる。到達不能なブロックを
削除するか残すかは変換側が決め、verifier は到達可能性で意味を変えない。

### 型と宣言

Core の型は閉じている。`IrTy::Param` は `OpenType`、効果行の末尾は `OpenEffectRow`。
ADT、トレイト、効果操作、関数の番号は Program の各 Vec の範囲内で、
ADT の型引数の個数は宣言の params と一致する。ADT のフィールド型は
`Param(i)` を型引数 i に置き換えてから比較する。比較は構造的な完全一致とし、
Never を他の型の部分型として扱わない（発散後は `Unreachable` で閉じる）。

| 対象 | 規則 |
| --- | --- |
| Literal | Unit・Int・Bool と結果型が一致 |
| CheckedAdd / CheckedDiv | 両オペランドと結果が Int |
| Call Direct | 引数の個数・型と結果型が対象の signature に一致 |
| Call Closure | 呼び出し対象が `Function(params, result, row)`、同様に照合 |
| Call Dyn | レシーバは `Dyn`。メソッドの先頭の仮引数はレシーバとし、残りと照合 |
| 呼び出しの効果 | 対象の行の各操作が呼び出し側の行に含まれ、その各操作が呼び出し元関数の行に含まれる（`UndeclaredEffect`） |
| Perform | 操作が範囲内で呼び出し元の行に含まれる。操作の型は Program にないため引数は使用のみ検査 |
| Record | 結果は record ADT。各フィールドちょうど一度（順序は自由、`DuplicateField`・`MissingField`） |
| Field | オペランドは record ADT、結果は代入後のフィールド型 |
| Variant / IsVariant | enum ADT と範囲内の VariantId。Variant の引数は代入後のペイロード、IsVariant の結果は Bool |
| Array | 結果は `Array(T)`、各要素は T |
| Length | Array・Slice・String・StrView、結果は Int |
| Index | Array(T) または Slice(T) と Int、結果は T |
| View | 添字は Int。Array・Slice は `Slice(T)`、String・StrView は `StrView` |
| Environment | 関数が範囲内、結果は `Environment(f)`。捕捉値の型はまだ Program にないため使用のみ検査 |
| Capture | オペランドが `Environment(_)`。結果型は同じ理由で未検査 |
| Closure | 環境は `Environment(f)`。持ち上げた関数の先頭の仮引数を環境とし、残りの仮引数・結果・行から作った `Function` 型と結果型が一致 |

#### 宣言

関数より先に、module、trait、効果操作、ADT の順に宣言順で検査する。
module・trait・効果操作は名前の Span。ADT は item の Span、module 番号
（`UnknownModule`）、型引数・variant・フィールドの Span、各フィールド型を検査する。
フィールド型は宣言の型引数 `Param(i)`（i < params.len()）だけを開いた型として許し、
範囲外は `UnknownTypeParam(i)`。それ以外は Core の型と同じ規則（既知の ADT・トレイト・
効果操作・関数、ADT の型引数の個数、閉じた効果行）に従う。

Dyn、Environment、Capture、Closure の規約は #461 以降で表現が固まった時点で見直す。

### 終端と辺

終端がなければ `MissingTerminator`（位置は命令数）。Return の値は signature.result、
Branch の条件は Bool。辺は入口を指してはならず（`EdgeToEntry`）、存在するブロックを指し
（`UnknownBlock`）、宛先の引数と個数・型が順に一致する。
Switch の対象は enum ADT。case の VariantId は範囲内で重複せず（`DuplicateCase`）、
範囲外の case も宛先（`EdgeToEntry`・`UnknownBlock`）と使用は検査し、
個数・型の照合だけを省く。宛先には代入後のペイロード型を宣言順に並べ、明示引数をその後に続けて照合する。
default は明示引数だけを渡す。default がない場合は全 variant を網羅し、
欠けた各 variant を `NonExhaustiveSwitch` で報告する。default と網羅の併用は許す。
Trap と Unreachable には検査対象のオペランドがない。

### 報告

各違反は関数（`Option<FnId>`）、宣言（`Option<Declaration>`）、ブロック、命令の添字、
関係する ValueId、Span、種類を持つ。最上位の宣言の違反は関数が None、宣言が
`Module(m)`・`Trait(t)`・`Operation(e)`・`Adt(a)` のいずれか。関数内の違反は関数が
Some、宣言が None。`sort_key` は (関数, 宣言, ブロック, 命令の添字) で、None は Some より
前に並ぶため、宣言の違反が先に、その中は module・trait・効果操作・ADT の順、
各種別内は番号順になる。関数内では
signature は (None, None)、ブロック引数と入口の照合は (Some(b), None)、命令は Some(i)、
終端は Some(命令数)。Span は検査対象の定義・命令の結果・終端・宣言の位置。
`source_file_count > 0` のとき、生成位置（ADR 0108）以外の Span.file はそれ未満とする
（`SpanOutOfRange`）。全違反を集めてから `Violation::sort_key` で安定整列するため、
同順位は検査順（定義の登録、次に使用・型）になる。未定義のオペランドは一度だけ報告し、
その型に依存する検査は連鎖させない。

## dump_core

`dump_core(&Program<core::Function>) -> String` は Program の Vec を添字順にたどるだけで、
アドレス、ハッシュ、並列処理の順序に依存しない。同じ構築手順なら別のプロセスでも
バイト単位で一致する。検証前のプログラムも整形でき、開いたブロックは `open` と出す。
行単位で、字下げは 2 空白ずつ。

```text
shiki-core v1 sources 3
module m0 "main" @2:0..0
effect e0 "Console.print" @2:0..0
enum a1 m0 [T0 "T" @2:0..1] "Opt" @2:0..1
  variant #0 "Has" @2:0..1
    field .0 "0" @2:0..1: T0
fn f1 m0 "choose" @2:0..6 -> Int !{}
  param 0 "cond" @2:7..8: Bool
  b0 @2:0..90
    v0: Bool = param @2:7..11
    branch v0 b1() b2() @2:42..81
  b1 @2:50..70
    v4: Int = checked_add v1, v2 [trap] @2:59..64
    jump b3(v4) @2:66..67
end f1
```

- 先頭行は形式の版 `CORE_DUMP_HEADER` とソース数。文法を変えたら版を上げる。
- 宣言は module、trait（`tr`）、effect（`e`）、ADT（`record`・`enum`、`a`）、関数（`f`）の順。
  ADT の型引数は `T`、行変数は `R`、variant は `#`、フィールドは `.` に添字を付ける。
- 名前は二重引用符で囲み、`\\`・`\"`・`\n`・`\r`・`\t` と、その他の制御文字を `\u{16進}` にする。
  制御文字は Unicode の一般カテゴリ Cc（U+0000–U+001F と U+007F–U+009F、Rust の
  `char::is_control`）。16 進は小文字で 0 埋めしない（U+0001 は `\u{1}`、U+007F は
  `\u{7f}`）。それ以外（非 ASCII を含む）は UTF-8 のまま出す。
- 改行は LF（`\n`）のみで CR は出さない。ヘッダーを含む各行、最後の行も LF で終わる。
- Span は `@file:start..end`、生成位置は `@synthetic`。
- 型は `Int`、`a1[Int]`、`dyn tr0`、`Array[Int]`、`Slice[Int]`、`StrView`、
  `fn(Int) -> Int !{e0 | R1}`、`env f0`。効果行は常に `!{...}` を付け、空なら `!{}`。
- 命令は `vN: 型 = 演算 [分類] @span`。分類は `Op::behavior` の
  `total`・`trap`（Semantic）・`resource`・`effect`。演算の綴りは
  `const`、`checked_add`、`checked_div`、`call f0(..) !{}`、`call closure v1(..)`、
  `call dyn v1.f0(..)`、`perform`、`record {.0 v1}`、`field v1.0`、`variant #0(..)`、
  `is_variant v1 #0`、`array [..]`、`length`、`index`、`view`、`environment f0(..)`、
  `capture v1.0`、`closure f0, v1`。
- 終端は `return`、`jump b3(v4)`、`branch v0 b1() b2()`、`trap "code" "message"`、
  `unreachable`。`switch v0` の後に `case #i bN(..)` と `default bN(..)` を一行ずつ並べる。
- ブロック引数はブロック見出しの直後に `vN: 型 = param @span` として並べる。

HIR の dump は木の整形規約が #461 の変換と一緒に決まるため、ここでは定めない。

## 結果

#463 の VM と #469・#470 の出力器は `Verified` だけを受け取る。変換を加えたら再検証する。
golden は `tests/ir_verify_dump.rs` に固定し、形式の変更は版と golden を同時に更新する。
検査規則を追加すると `ViolationKind` に variant が増える（`#[non_exhaustive]`）。
