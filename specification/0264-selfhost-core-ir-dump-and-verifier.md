# ADR 0264 — Core IR の dump と verifier を Shiki へ移植する

- **状態:** 採用
- **日付:** 2026-12-19
- **対象:** [#493](https://github.com/ks250206/shiki-lang/issues/493)（Epic [#455](https://github.com/ks250206/shiki-lang/issues/455) Phase 5.1）。前提は ADR 0258、ADR 0259、ADR 0261（#462）。

## 背景

ADR 0261 は Rust の `ir::verify` と `ir::dump_core` を Core の基準にした。
自己ホストの各段階は Rust 版と同じ結果を返すときだけ役に立つ（ADR 0259）。
Core を扱う段階では、同じ IR に対して dump がバイト単位で一致し、
不正な IR を同じ理由・同じ順序で拒否することを確かめる必要がある。
そのためには Rust と Shiki が同じ IR の集合を読む交換形式が要る。

## 決定

1. **交換形式は `shiki-core v1` の正準テキストそのもの。** ADR 0261 の dump は
   検証前の IR も含め、検査に使う情報をすべて表す。宣言、型、効果行、
   Span、ブロック引数、ValueId、辺、switch の case と default、trap の文字列、
   `open`（終端なし）を含む。behavior の印は命令から決まる。`@synthetic` は
   ファイル番号を落とすが、合成 Span は常に範囲内なので結果は変わらない。
   新しい JSON 形式や Rust 側の直列化器は作らない。

2. **共有コーパス `compiler/ir_corpus.shiki`。**
   `crates/shiki-cli/tests/selfhost_ir/corpus.rs` が Rust の公開構築 API で
   40 個の Program を作る。対象は `tests/ir_verify_dump.rs` のすべての
   受理例・拒否例と、追加の例である。追加分は既約でないループ、
   集約・ビュー・クロージャの受理例、命令の形・フィールド・宣言の誤り、
   呼び出し先の効果行、`source_file_count == 0`、signature の型と効果行、
   空の配列・空のレコード・ペイロードのない variant、entry から到達できない
   循環、`i64::MAX` を超える添字（下記）、`ir::lower_checked_to_core` が
   ソースから変換した Phase 1b のプログラム（`if`・検査付き `+`・直接呼び出し）。
   各 Program について `ir::dump_core` の各行と `ir::verify` の報告を
   `Case { name, core, report }` として Shiki のモジュールに書き出す。
   `SHIKI_BLESS=1 cargo test -p shiki-cli --test selfhost_ir` で再生成し、
   `corpus_is_current` が古いコーパスを拒否する。`corpus_covers_every_rejection` は
   受理例が 8 個以上あること、`ViolationKind` の 28 種類すべてが
   どこかで報告されることを確かめる。

3. **報告の 1 行形式。** 違反ごとに
   `関数 宣言 ブロック 命令 値 Span 種類` を空白区切りで 1 行に書く。
   無い要素は `-`。関数は `f1`、宣言は `m0`・`tr0`・`e0`・`a1`、ブロックは `b3`、
   命令は `i0`、値は `v5`、Span は dump と同じ `@2:39..82` か `@synthetic`。
   種類は Rust の variant 名で、引数は dump の表記で括弧に入れる。例:
   `TypeMismatch(Int, Bool)`、`ArityMismatch(1, 2)`、
   `ShapeMismatch(enum, Bool)`、`UnknownBlock(b9)`、`UnknownField(.4)`、
   `NonExhaustiveSwitch(#1)`、`UndeclaredEffect(e0)`。違反がなければ `ok` の 1 行。
   型の表記に dump と同じ関数を使うため、Rust 側は `ir::dump_ty`
   （`dump.rs` の `ty`）を公開する。

4. **Shiki 側の構成**（`compiler/`、`shiki.toml` なし）。
   - `ir.shiki`（`module ir`）: `Program`、`Named`、`Adt`、`Shape`、`Field`、
     `Variant`、`Ty`（`IrTy`）、`Effects`、`Signature`、`Param`、`Block`、
     `Definition`、`Instruction`、`Op`、`Callee`、`Exit`、`Edge`、
     `SwitchCase`、`Terminator`、`Span`、`Behavior`。添字はすべて `Int`。
     Rust の添字と Span の位置は `usize` なので、64 ビットの `ir::dump_core` は
     0 から `U64.MAX` までのどれでも出力しうる。Shiki 側は同じ 64 ビットを
     持つ `Int` で保持し（`Int.MAX` を超える値は負の `Int` になる）、
     比較は `ir.below`・`ir.before`、表示は `ir.index_text`、効果行の走査は
     `ir.ascending`（符号なしの昇順）で行う。こうして範囲外の巨大な添字も
     読み込みで失敗せず、Rust と同じ `ValueOutOfRange`・`Unknown*`・
     `SpanOutOfRange` で拒否される。
     `module`・`effects`・`local` は Shiki の予約語・文脈語なので、
     フィールド名は `module_id`・`row`・`is_local` にする。
     `read(text)` は dump を行と字句に分けて読み、誤りは `line N: 理由` を返す
     （1 行目の字句の誤りも `line 1: ` を付ける）。宣言・関数・ブロック・
     型引数・variant・フィールド・引数の明示的な番号（`m0`、`f1`、`b2`、
     `#0`、`.1` など）が出現順の位置と一致すること、`end fN` が開いている
     `fn fN` と一致することを確かめる。`open` はそのブロックを閉じ、
     同じブロックに続く命令や終端は読み込みの誤りになる。
     behavior の印は命令から求めた値と照合する。
   - `dump.shiki`（`module dump`）: `dump.rs` を 1 関数ずつ移植した `core(p)`。
     制御文字（一般カテゴリ Cc、U+0000–U+001F と U+007F–U+009F）は
     `\u{X}` と書く。X は 0 埋めしない小文字の 16 進数。改行は LF だけを使う。
   - `verify.shiki`（`module verify`）: `verify.rs` の移植。宣言の検査、
     定義の登録と検査の 2 回の走査、Cooper–Harvey–Kennedy の支配木を含む。
     型・個数・switch・効果・Span の検査と到達不能ブロックの扱いも同じ。
     報告を Rust と同じ順に並べるため、各検査を Rust と同じ順に呼ぶ。
     たとえば ADT ではすべての variant 名の Span を検査してからフィールドを検査する。
     値の受け渡しは値渡しで、各検査は現在位置の `Report` の配列を返す。
     違反は `(function, declaration, block, instruction_index)` で並べる。
     None は Some より前で、宣言は Module < Trait < Operation < Adt の順。
     同じ鍵の違反は検査順を保つ（安定な挿入ソート）。
     `describe(text)` は再出力、`--`、報告を返す。
   - `main.shiki`: `shiki run compiler/main.shiki --stdin -- core < x.core` で
     `verify.describe` を表示する。引数なし（または `lex`）は従来どおり字句解析。

5. **差分テスト** `crates/shiki-cli/tests/selfhost_ir.rs`:
   - `shiki_matches_rust_dump_and_verify`: 一時ディレクトリでコーパスの全例を
     `verify.describe` に通す。再出力が `ir::dump_core` とバイト単位で一致し、
     報告の各行が `ir::verify` と一致することを確かめる。一致を見る項目は
     結果、順序、関数、宣言、ブロック、命令、値、Span、種類。
     期待値はコミット済みのコーパスではなく Rust の Program から直接作る。
   - `targets_agree_with_the_rust_ir`（`--ignored`）: 同じことを native、
     JavaScript、WASM で確かめる。
   - `repository_driver_and_unit_tests`: `shiki check` と `shiki test` を
     新しいモジュールに対して実行する。続けて `main.shiki -- core` を標準入力で
     動かし、壊れた dump が報告ではなく `! line N:` になることを確かめる。
   - Shiki の `@test`: `ir_corpus.every_case_matches_rust` がコーパスの全例を
     Shiki だけで検査する。各モジュールの単体テストは、型・効果行・Span・
     文字列の読み書き、Rust の `dominator_trees` と同じ支配木、違反の並び順、
     効果の宣言を扱う。

## 検証

- `cargo test -p shiki-cli --test selfhost_ir`: 4 件。全 40 例で dump と
  報告が一致する。`-- --include-ignored` を付けると native・JavaScript・
  WASM を含む 5 件。
- `shiki test compiler`: 17 件（lexer 4、ir 6、dump 3、verify 3、ir_corpus 1）。
- `shiki fmt --check compiler` と `shiki check compiler/{main,ir,dump,verify}.shiki`。
- 変異検査: 厳密支配の判定を壊すと、差分テストと `every_case_matches_rust` の
  両方が最初の例で失敗した。

## 影響

- `verify.rs` または `dump.rs` を変更して `compiler/` を合わせないと、
  `cargo test --workspace` が失敗する。コーパスの再生成を忘れた場合も失敗する。
- `selfhost_lexer` の `compiler_lexes_itself` が新しいファイルも読むので、
  字句解析器の差分コーパスも増える。
- Shiki で lower を書く後続の段階は、自分の Core を `dump.core` で
  表示して `ir::dump_core` と比べ、`verify.verify` で検査できる。
- 移植で見つかった言語の不足（後続の候補）: `module`・`effects`・`local` を
  フィールド名にできない。可変参照がないので検査器の状態は値で受け渡す。
