# 0095 — 検証：線形整数を超える証明項の独立検査と Lean 4 出力

採用。[ADR 0052](0052-proof-terms.md) の `--proof-terms` を拡張する（Issue #144）。関連：[0035](0035-verification.md)、[0045](0045-proof.md)、[0073](0073-quantifiers-and-loops.md)、[0083](0083-prove-arrays.md)、[0089](0089-structural-induction-and-lemmas.md)。新しい予約語、標準 API、診断コードは追加しない。既存の CLI フラグ、JSON の形と診断コードは変えず、後方互換に拡張するだけである。`--trust` を指定しない `--proof-terms` の動作（カーネルのみ、スキーマ 2）は一切変わらない。

## 背景

ADR 0052 の証明項は、変数 16 個までの線形整数・真偽値の断片で Farkas の反駁をカーネルが検査する。非線形算術、除算、量化子、配列、列挙型、再帰関数を含む検証条件（VC）は `SHK-K002` で失敗し、利用者は `--proof-terms` を外して Z3 の答えをそのまま信じるしかなかった。本 ADR は、カーネルが扱えない VC にも**独立に検査できる証拠**を与え、得られた信頼の強さを報告と証明書に正確に記録する。

## 信頼の段階

関数ごとに、次の段階を強い順に試し、最初に成功した段階を記録する。段階はこのプロセス内で検査に成功したときにだけ報告する。

| 段階（`trust`） | `status` | 根拠 | 信頼の基盤 |
| --- | --- | --- | --- |
| `kernel` | `kernel_checked` | ADR 0052 の線形算術証明項 | Shiki の算術カーネル |
| `lean-checked` | `lean_checked` | 出力した Lean 4 の定理を、この実行中に Lean がタクティクで閉じた | Lean 4 カーネルと SMT→Lean 翻訳 |
| `proof-tree-checked` | `proof_tree_checked` | Z3 の `(get-proof)` の証明木を、各推論ごとに Shiki が独立に再検査した | Shiki の証明木検査器（`tree.rs`、`entail.rs`） |
| `solver-trusted` | `verified` | 選んだソルバー全員が unsat と答えた | 外部ソルバー |

- `--trust kernel`（既定）は従来どおり。`--trust checked` は上の 3 段まで、`--trust solver` は 4 段すべてを受け入れる。要求より弱い証拠しか得られなかった関数は `SHK-K002` で失敗し、理由に各段の失敗理由（`Lean: unavailable`、`proof tree: Z3 unavailable`、`solver cvc5: unavailable` など）を並べる。
- **カーネルでないものをカーネル検査済みとは決して表示しない。** 報告全体の `status`/`trust` は関数のうち最も弱い段階、`trustLevels` は段階ごとの関数数、`proofSystem` は全関数がカーネルなら `linear-integer`、そうでなければ `mixed` である。`solver` はソルバーを信頼した関数があるときだけ名前（`z3`、`cvc5`、`z3+cvc5`）になり、それ以外は `null`。`solvers` は選んだソルバーとそのバージョン（なければ `null`）、`lean` は使った Lean のバージョン行（なければ `null`）、`requestedTrust` は要求した段階を表す。
- strict プロファイルの前提条件の充足可能性は、線形ならカーネルの証人で示す。そうでなければ選んだソルバーのうちインストール済みの**すべて**が sat と答えることだけが根拠となり（1 つも無ければ確立しない）、その関数の段階は `solver-trusted` 以下に下がる（行に `preconditions: "solver-trusted"`）。このとき目標も、再検査と同じくソルバーの答えで記録する（証明木や Lean の要約は書かない）ので、出力した証明書はそのまま再検査できる。したがって `--trust checked` では拒否する。

### フラグ

- `--trust kernel|checked|solver`、`--solver z3|cvc5|z3,cvc5`（既定 `z3`、重複不可）。どちらも `--proof-terms` が必要で、`--solver` はカーネル以外の `--trust` でのみ使える。`--timeout-ms` はカーネル以外の `--trust` でだけ `--proof-terms` と併用でき、各ソルバー呼び出しの時間制限になる（Lean の一括検査は 600 秒まで）。
- `solver-trusted` には、選んだソルバーのうち**導入済みのもの全員**の unsat が必要である。1 つでも unsat 以外を返せば信頼しない。導入されていないソルバーは結果を変えず、理由と `solvers` に記録する（cvc5 が無い環境でもきれいに縮退する）。少なくとも 1 つは答えなければならない。z3 は既存の戦略列（`prove` と同じ）、cvc5 は `cvc5 --lang smt2 --tlimit=MS` で実行する。

## 証明書（スキーマ 3）

カーネル以外の `--trust` での `--emit-certificate` はスキーマ 3 を書く。ヘッダーはスキーマ 2 と同じ欄で、`trust` が `checked` または `solver` になる。各クエリーは次を持つ。

- `trust`：上の段階名（必須）。
- `kernel` のクエリーはスキーマ 2 と同じ欄（`refutations`、`witness`、`ieee`）。
- `proofTree`：`proof-tree-checked` のとき、Z3 が出力した証明木（S 式、8 MiB まで）。
- `lean`：`lean-checked` のとき、閉じた定理の文の SHA-256。
- `solvers`：`solver-trusted` のとき、unsat と答えたソルバーのバージョン。
- `preconditionTrust`：前提条件をソルバーだけで示したとき `solver-trusted`。

スキーマ 2 のクエリーにこれらの欄があれば、スキーマ 3 のクエリーに `trust` がなければ、それぞれ拒否する。`--certificate FILE` での再検査は、証明書の段階を同じ方法で**改めて検査**する：`kernel` はカーネル、`proof-tree-checked` は同梱の証明木を Z3 を起動せずに検査、`lean-checked` は Lean を再実行、`solver-trusted` はソルバーを再実行する。確立した段階が証明書の主張と異なれば、また再検査で得た証拠（段階、`lean` の要約、`solvers`、`preconditionTrust`、`witness`）が証明書の欄と完全に一致しなければ拒否する。その段階に属さない証拠の欄（例：`kernel` のクエリーの `proofTree` や `lean`）も拒否する。Lean は、Lean の段階を主張するクエリーがあるときだけ起動し、他の段階を主張するクエリーの段階を上書きしない（Lean がインストールされていても `proof-tree-checked` の証明書は Z3 なしで再検査できる）。スキーマ 3 の再検査には同じ `--trust` が必要である。

## Z3 証明木の独立検査

`(set-option :produce-proofs true)` を付けて同じ SMT-LIB を Z3 に渡し、`unsat` の後の `(get-proof)` を受け取る。検査器（`crates/shiki-cli/src/prove/terms/tree.rs`）は Z3 を信頼せず、次を確かめる。

- 入力は Shiki が再生成したクエリーだけを構文解析する（`script.rs`：生成されるコマンドのみ、記号名は `[A-Za-z0-9_.]` で 64 文字まで、最後に `check-sat`）。証明木の注釈 `(! t ...)` を先に取り除いてから（`((! forall :a 1) ...)` のような注釈付きの頭も束縛子として扱うため）`let` を展開し（遮蔽を正しく扱う。形の崩れた `let` は誤り）、`((_ f 0) x)` の形の名前を正規化する。
- 根は `false` を結論とし、開いた仮定が残っていてはならない。
- 束縛の衛生：証明木とクエリーのすべての量化子・`lambda`・`proof-bind` の束縛名は、クエリーの記号、ソルバーが宣言した名前、予約語・数値と異なり、証明全体で 1 つのソートだけを持たなければならない。空の適用 `()` や不正な束縛リストは拒否する。これにより束縛名の自由な出現は常にパラメーターであり、キャッシュ（証明、正規形、ソート）は束縛の範囲によらない。展開後の証明に `let` や注釈が残っていれば拒否する。代入はすべて捕獲回避（束縛名を新しい名前に付け替える）で、`let` は正規化の際に捕獲回避の代入で展開する。ソートの推論は演算子ごとに引数のソートを確かめ、クエリーの記号やソルバーの関数を遮蔽する、または別のソートで再利用される `let`・`lambda` の変数にはソートを与えない。
- `asserted` の結論は、クエリーの主張（マクロ展開・正規化後）のどれかと一致し、束縛名を自由に含んではならない。`hypothesis`/`lemma` は仮定の導入と消去を追跡する。
- 構造規則（`mp`、`mp~`、`refl`、`symm`、`trans`、`trans*`、`monotonicity`、`and-elim`、`not-or-elim`、`unit-resolution`）は構文的に（`symm` は対称な関係 `=`、`iff`、`~` だけ）、それで足りなければ前提からの含意として検査する。
- 理論規則（`th-lemma`、`rewrite`、`def-axiom`、`commutativity`、`iff-true`、`iff-false`、`true-axiom`、`elim-unused`、`nnf-*`）は、**前提が結論を含意すること**を Shiki 自身の判定器（`entail.rs`）で示す。判定器はタブロー法の命題分解に、線形整数算術（Fourier–Motzkin と単位係数の等式代入、gcd 検査、整数への丸め）、16 行までの積と平方による次数 2 の Farkas 結合（非線形）、合同閉包（データ型の構成子の単射性・相異性、テスターの網羅性、セレクター）、配列の読み書き・定数配列・`lambda`・点ごとの `map` の書き換え、定数除数の `div`/`mod`、再帰関数の 1 段の展開を組み合わせる。判定できなければ「含意しない」と答える（予算：20 万／40 万ステップ、行 4,096）。
- 量化子：`quant-inst` は束縛変数のソートを保つ代入であることを、`quant-intro`/`nnf-*` は `proof-bind` の本体ごとの合同性を、`sk` は各証人の頭が新しい未解釈の名前（`!` を含み、予約語・数値・クエリーの記号・束縛名でなく、その量化式にも現れない）で、引数がちょうど量化式の自由なパラメーター（ソート順）であり、ソートが束縛変数のソートと一致し、どこでも同じ符号で使われることを確かめる。さらに、各 Skolem 関数を定義する量化式に現れる（`!` を含む）名前への依存を記録し、依存が循環する `sk` を拒否する（例：`sk!1` を `sk!2` についての式で、`sk!2` を `sk!1` についての式で定義する）。依存が非巡回なら、Skolem 関数は順に選択関数として定義できる。
- 未知の規則、予算超過（判定器の全ステップ数にも 4,000 万の上限）、深すぎる入力は「検査できない」として次の段階へ進む。誤った証明木を受理しないことが優先で、完全性は保証しない。例題（`examples/` の 46 クエリー）では 31 個を完全に再検査できた。

検査器と判定器は Z3 とは独立の実装だが、信頼の基盤に入る。SMT-LIB の意味をそのまま扱うので、Shiki のソースから VC への対応（記号実行）はカーネルと同様に基盤に残る。

## Lean 4 への出力

カーネルで閉じない各クエリーを Lean 4 の定理として出力し（`export.rs`）、`--emit-lean` の出力にカーネルの定理とクエリー順に並べる。

### 翻訳規則

| SMT-LIB | Lean 4 |
| --- | --- |
| `Int`、`Bool` | `Int`、`Prop` |
| `(Array I E)` | 関数 `I → E`。`select` は適用、`store` は `Shiki.Core.store`、`((as const _) v)` は `fun _ => v`、`lambda` は `fun`、`(_ map f)` は点ごとの関数 |
| `declare-datatype` | `inductive T{d}`、構成子 `k{c}`、テスター `T{d}.is{c}`、セレクター `T{d}.s{c}_{i}`。他の構成子への適用は全称量化した既定値関数 `d{n}` の値（SMT-LIB の未規定値と同じく任意） |
| `declare-const`/`declare-fun` | 定理の先頭の `∀` |
| 引数のない `define-fun` | `let`（`omega` と `simp` が見通せる） |
| 引数のある `define-fun` | `fun` に展開 |
| `define-funs-rec` | 関数の `∀` と、定義式を仮定とする `∀ 引数, f 引数 = 本体` |
| `assert` | 仮定 `→` |
| `forall`/`exists`/`let` | `∀`/`∃`/`let`（パターン注釈は捨てる） |
| `div`/`mod`（0 でない定数） | Lean の `/`/`%`（`Int` はユークリッド除算で SMT-LIB と一致） |
| `div`/`mod`（変数） | `if d = 0 then z x else x / d`。`z` は全称量化した 0 除算関数 |
| `abs`、`ite`、`distinct`、`=>` | `if … then … else`、`≠` の連言、`→` |
| 浮動小数点 | 翻訳しない（「翻訳範囲外」と報告し、他の段階へ） |

識別子はすべて `x{n}`、`y{n}`、`T{d}` などに付け替える（入力の名前は Lean に入らない）。クエリーごとに `namespace Shiki.Q{N}` と `open Classical` で囲む。最後の主張が違反の論理和 `(or bad0 bad1 …)` のときは、違反ごとに `noViolation{N}_{K}` に分ける。それ以外は `query{N}` 1 つ。定理は `… → False` の形で、Shiki のクエリーが充足不能であることを表す。

### タクティクと `sorry`

各定理は `intro` の後、`Shiki.Core.shiki_auto`（`omega`、`simp_all`、`simp_all; omega`、`grind` の順）を試す。積を含む定理には、平方の非負性（`Shiki.Core.sq_nonneg`）と、定数の上下限からの McCormick 積（`Shiki.Core.mul_nonneg_of` と分配）を与えた 2 本目を加える（Mathlib に依存しない。Mathlib があれば `nlinarith` で同じことができる）。

Lean（`SHIKI_LEAN` か `PATH` の `lean`）があれば、全定理を 1 ファイルで一度だけ検査し、エラーの行から閉じなかった定理を特定する。ファイル末尾に終端の印（`#eval IO.println "SHIKI_LEAN_EOF"`）を置き、終了コードが 0 か 1、印が出力され、どの定理にも帰属しないエラー（行番号の無いエラー、パニック、未捕捉の例外）が無いときだけ結果を使う。途中で止まった実行は何も閉じない。さらに閉じたと判定した定理だけのファイルをもう一度検査し、エラーも `sorry` も無いことを確かめる。Lean は呼び出したディレクトリで動くので、elan の `lean-toolchain`（例：`formal/` では v4.19.0）が使う版を決める。出力では、閉じた定理はタクティクだけ、閉じなかった定理は `sorry` だけにする。Lean が無いときは各定理の最後の選択肢に `sorry` を置き、「未検査」と報告する。ファイル末尾のコメントに定理ごとの状態（`closed by tactics`、`sorry`、`unchecked`）と合計、ヘッダーに使った Lean の版を記録する。報告の行の `lean` は `{theorems, closed, sorry, unchecked}` である。クエリーの全定理を閉じたときだけ、その関数は `lean-checked` になる。

## 形式モデルの境界

`formal/` に次を加え、`formal/Shiki.lean` から読み込む（`lake build` で検査、`sorry` も公理も使わない）。

- [`Shiki/Core.lean`](../formal/Shiki/Core.lean)：`store` とその簡約、`sq_nonneg`、`mul_nonneg_of`、`shiki_auto`。出力ファイルはこの内容（`import` 行を除く）を先頭に含み、単独で検査できる。
- [`Shiki/Arrays.lean`](../formal/Shiki/Arrays.lean)：定数配列、点ごとの写像、`store` の法則、先頭 `n` 要素の出現回数 `count`（`ms.Int` の読み）と置換 `Perm` の反射・対称・推移・拡張。
- [`Shiki/Semantics.lean`](../formal/Shiki/Semantics.lean)：整数・真偽値・条件分岐・局所束縛からなる純粋な核の大ステップ操作的意味論 `Eval`、ソルバーの読み `denote`（全域・古典的）、その一致 `eval_denote` と決定性、そして**健全性定理** `soundness`：`result` が前提条件と本体に自由に現れなければ、Shiki がソルバーに渡す形のクエリー（前提 ∧ `result` = 本体 ∧ ¬事後条件）が充足不能であることから、前提を真と評価する任意の入力で本体の任意の結果が事後条件を満たすことが従う。例として絶対値の契約をこの定理で示す。

モデルが扱わないもの：ループと不変条件、関数呼び出しと再帰、配列とデータ型の操作的意味、整数の範囲（オーバーフロー検査）、浮動小数点、エフェクト。Rust の記号実行がこのモデルの VC 生成と一致することは証明していない。Lean の版の違いで閉じるタクティクが変わりうる（`grind` は 4.19 では実験的）。

## 検査

- [`tests/proof_terms.rs`](../crates/shiki-cli/tests/proof_terms.rs)：フラグの検証、`--trust checked` でもカーネルの証拠と報告が保たれること、スキーマ 3 の再検査と改変（段階の欠落・詐称・未知）の拒否、Z3・Lean・cvc5 が無いときに非線形の目標を決して検査済みと表示しないこと。余分な証拠の欄を持つ `kernel` のクエリーを拒否し、偽の `lean`（何もせず終了、エラー後に異常終了、帰属しないパニック）では決して `lean-checked` にしない。Z3 があれば（`--ignored`）証明木付き証明書を Z3 なしで（偽の Lean があっても）再検査し、改変した証明木や他の段階の証拠を加えた証明書を拒否する。`tree.rs` の単体テストは、`symm` の誤用、新しくない Skolem 関数、束縛変数を含む `asserted`、代入による捕獲、束縛名による記号の遮蔽で `false` を導く 5 つの偽の証明木（いずれも最初の実装では受理された）を拒否することを確かめる。加えて、循環する Skolem 定義、注釈で隠した束縛子や `let`、遮蔽する局所変数のソート、形の崩れた `let` を拒否することを確かめ、Z3 があれば前提条件だけがソルバー頼みの関数の証明書が出力どおりに再検査できることを確かめる。Lean と Z3 があれば、線形・非線形・量化子・配列・列挙型の出力を `formal/` の Lean で型検査し、`sorry` の数が要約と一致することを確かめる。
- 単体テスト：S 式、SMT-LIB 解析、含意判定（命題・線形・非線形・合同閉包・データ型・配列）、証明木（小さな非線形の反駁と偽造の拒否）、Lean への翻訳。
