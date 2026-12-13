# 0089 — 検証：列挙型の構造帰納法と、補題の宣言・利用

採用。対象は `shiki prove` の Z3 による検証（[0007](0007-verification.md)、[0035](0035-verification.md)、[0045](0045-proof.md)、[0073](0073-quantifiers-and-loops.md)、[0074](0074-ghost-functions.md)、[0083](0083-prove-arrays.md)）。新しい予約語、演算子、標準 API、診断コードは追加しない。既存のプログラムの実行時の意味は変えない。

## 背景

- リストや二分木のような再帰的な列挙型は、これまでも Z3 のデータ型（`declare-datatype`）として検証の対象だった。しかし `decreases` は `Int` に限られていた。そのため列挙型の値を分解しながら再帰する関数は停止性を示せず、`recursive call requires decreases` で `unknown` になっていた。
- 帰納法で示す性質（補題）は、ADR 0074 では `Bool` を返す ghost fn と `assert` の組み合わせで書くしかなかった。例：`ensures result` と `assert sum_to_monotone(n)`。補題の前提を示す義務と事後条件を使う範囲が構文に現れず、実行時の本体から使うこともできなかった。

## 構文

- `lemma fn` を宣言として追加する。`pub lemma fn` で公開できる。
  ```shiki
  lemma fn append_length(xs: List, ys: List)
    decreases xs
    ensures length(append(xs, ys)) == length(xs) + length(ys)
  {
    match xs {
      Nil => {},
      Cons(_, t) => append_length(t, ys),
    }
  }
  ```
- 互換性：`lemma` は Edition 2026 の予約語なので、`lemma` で始まる宣言は既存のソースにない。新しい予約語、属性、演算子はない。
  - `@lemma` は採らない。属性は `@test` のような実行時の意味を変えない注記に限る方針だからである（ADR 0074 の `@spec` と同じ理由）。
  - `SPECIFICATION.md` の文法にある `lemma 名前(…): 命題 by …`（`theorem` と同じ証明カーネルの形）は、`lemma` の直後が `fn` でない形として将来のために残す。`fn` は予約語なので、2 つの形は 1 語目の後で区別できる。
- `lemma` の後には `fn` だけが続く。`@test`、`async`、`generator`、`ghost`、`extern "C"`、`impl` のメソッドとは組み合わせられない（`SHK-P001`）。
- 補題は値を返さない。結果の型を書くと `SHK-P001`（`a lemma fn has no result type; state its facts with ensures`）。示す性質は `ensures` に書く。
- 整形（`shiki fmt`）は `ghost fn` と同じ規則に従う。

## 補題の意味

- 補題は ghost fn の一種である。ADR 0074 の規則はすべて補題にも当てはまる。
  - 純粋である（作用は `SHK-E001`）。
  - 本体は仕様の式として検査する。代入、ループ、`return`、`?` は `SHK-T005`。
  - 本体と契約から呼べる利用者定義の関数は、ghost fn と補題だけである。
  - 呼び出しの循環（相互再帰を含む）に属する補題は `decreases` を宣言しなければならない（`recursive lemma '…' requires decreases`）。
  - `main` は補題にできない。
- 補題の本体は証明である。次のものを書ける。
  - 場合分け（`if`、`match`）
  - `let`
  - `assert`（その場で示し、以降で仮定する）
  - 他の補題の呼び出し
  - 自分自身（同じ再帰の成分）の呼び出し
- 補題を呼べる場所は、実行時の関数（メソッドを含む）の本体と補題の本体である。
  - 文として書くのが基本だが、`if` や `match` の分岐、ブロックの末尾、ループやクロージャの本体にも書ける。
  - 補題の呼び出しは Unit の値を持つ。
  - 次の場所では呼べない（`SHK-T005`、`lemma '…' can only be called in the body of a function or of another lemma, not in specifications or ghost functions`）。
    - `requires`・`ensures`・`decreases`・ループの `invariant`・`assert`
    - レコードの不変条件
    - ghost fn の本体（定義は項であって証明ではないため）
  - 関数値として参照できない（`not used as a value`）。
- 実行時の本体での呼び出しは実行しない（次節）。そのため、引数は ghost の `assert` と同じく仕様として検査する。
  - 代入、`return`、`break`、`continue`、`?`、`await`、`defer`、`yield` は `SHK-T005`（`a lemma call is skipped at run time, so its arguments cannot …`）。
  - 作用は `SHK-E001`。
  - 引数では ghost fn と量化子を使える。
  - 同じ名前の局所変数があれば、その呼び出しは補題ではない。

## 実行時の消去

- 補題の宣言は、どのバックエンド（インタープリター、ネイティブ、WASM、JavaScript）でも生成しない。ghost fn と同じである。
- 実行時の本体にある補題の呼び出しは、型検査で位置を記録する。すべての実行経路はその呼び出しを Unit とし、引数を評価しない。
  - インタープリター（ネイティブ CLI、WASM、ブラウザ）、ネイティブのコード生成、直接のコード生成、JavaScript で共通である。
  - 実行時の費用はなく、補題を参照するコードも生成されない。
- 補題の前提（`requires`）は実行時に検査しない。保証は `shiki prove` による（ADR 0074 の ghost 節と同じ）。

## 構造的な停止性（`decreases` に列挙型の値）

- `decreases` の式は `Int` に加えて、利用者定義の列挙型の値でもよい。ghost fn、補題、実行時の関数のどれでも使える。それ以外の型は `SHK-T001`。
- 意味：列挙型の値の大きさを、その値の構成子の数で測る。数えるのは、同じ型を持つ欄を通じて到達する構成子である。

  | 値 | 大きさ |
  | --- | --- |
  | `Nil` | 1 |
  | `Cons(h, t)` | 1 + `t` の大きさ |
  | `Node(l, x, r)` | 1 + `l` の大きさ + `r` の大きさ |

  - 再帰呼び出し（相互再帰を含む）のたびに、渡す値の大きさが呼び出し元の値より真に小さいことを示す。
  - 大きさは 1 以上の自然数なので、整列順序であり、停止性が保証される。
- 真の部分項は常に小さい。`match l { Cons(_, rest) => f(rest) }` の `rest` も、入れ子の `Cons(_, Cons(_, rest))` の `rest` も示せる。構成子の数を減らした新しい値（`Cons(a + b, rest)`）も示せる。
- 次の呼び出しは `recursive decreases` の反例になる。
  - `l` 自身を渡す。
  - 同じ大きさで作り直した値（`l = Cons(x, rest)` のときの `Cons(x + 1, rest)`）を渡す。
- 相互再帰で `Int` の尺度と列挙型の尺度が混ざってもよい。どちらも 0 以上の整数として比べる。
- 実行時の関数の列挙型の尺度は実行時に比べない。比べるには値の大きさを毎回数える必要があり（呼び出しごとに O(n)）、実行時の尺度の検査（`i64` の比較）と同じ費用で済まないためである。
  - その尺度はインタープリター、ネイティブ、WASM、JavaScript のすべてで省く。
  - `checked` プロファイルもこの尺度を検査しない。停止性の保証は `shiki prove` による。
  - `Int` の尺度はこれまでどおり実行時にも検査する。
- ループの `decreases` は従来どおり `Int` に限る（`SHK-T001`）。

## Z3 への変換

### 大きさ

- 列挙型の尺度を持つ関数がプログラムにあるときだけ、次の事実を加える。ないときは問い合わせが変わらない。
  - 列挙型 `D<i>` ごとに解釈を持たない関数 `rank<i>` を宣言する。
  - 尺度に使う値と、次の項の大きさを `rank<i>` で表す。
    - `match` や `let` の分解で調べた値
    - 構成子で作った値
- 加える事実は量化子を含まない基礎的な命題で、項ごとに 1 回だけ加える。
  - `(>= (rank<i> t) 1)`
  - 構成子 `k` の検査のもとで `(= (rank<i> t) (+ 1 (rank<i> 子)…))`。子は同じ型の欄の値（selector の項）である。
  - 構成子の適用では、検査なしで同じ等式を加える。
- 健全性：これらの事実は、実際の大きさの関数で解釈すればすべて真である。したがって、これらの事実のもとで UNSAT になる減少の検証条件は、実際の大きさが減ることの証明である。
- 量化子の本体と ghost fn の定義の中の項は束縛変数や仮引数を含むので、事実を加えない。事実が減るだけなので健全である。
- 尺度の検証条件は `Int` と同じ形にする。
  - `nonnegative measure`：`(>= (rank t) 0)`
  - `recursive decreases`：`(and (>= 次 0) (< 次 前))`
- 列挙型が自分を欄に持たなければ（再帰的でなければ）、大きさはつねに 1 である。そのような値を尺度にした再帰は減少を示せない。

### 補題の検証と呼び出し

- 補題自身は ghost fn と同じく検証する。
  - 入力は数学的な値として扱う。
  - `requires` を仮定し、本体を検証条件に変換して、`ensures` を示す。
  - 本体の `assert` は示してから仮定する。
  - 検証条件がなければ、自明な `lemma` を 1 つ置く。
- 補題は SMT の関数にならない。呼び出しは証明の 1 歩である。
  1. 引数を順に評価する。
  2. 呼び出し先の `requires` を呼び出し位置の検証条件にする（`lemma precondition`）。
  3. 呼び出し先の `ensures` を、引数を代入した基礎的な事実として以降の経路で仮定する。
  - 量化した公理にしないので、具体化が連鎖することはない。
  - 事後条件の中の範囲やオーバーフローの検査は、補題自身の証明が示す。そのため、ここでは仮定として扱う（ADR 0083 の契約で扱う呼び出しと同じ）。
- 帰納法：検証している補題（または ghost fn）と同じ再帰の成分に属する補題の呼び出しは、帰納法の仮定である。
  - 尺度が 0 以上で真に減ることを示す（`recursive decreases`）。
  - 呼び出し先の `requires` を示す（`recursive precondition`）。
  - そのうえで `ensures` を仮定する。
- 依存：それ以外の補題の呼び出しは、呼び出し先の補題の証明に依存する（`dependencies`、ADR 0074 と同じ仕組み）。
  - 呼び出し側は、使った補題（推移的に）がそれぞれ個別に証明されてはじめて `proven` になる。
  - 証明できなければ `unknown` と依存先（`dependency`）を報告する。
  - 証明されていない補題が黙って仮定されることはない。
- 補題を呼ぶ実行時の関数は、契約がなくても検証の対象になる。呼び出しの前提を示す必要があるからである。
  - 作用を持つ関数などの対象外の関数で補題を呼ぶと、その関数は理由付きの `unknown` になる。
- 対象外（理由付きの `unknown`）：
  - 量化子の本体の中の補題の呼び出し（`lemma calls inside quantifiers are unsupported`）
  - 証明項（`--proof-terms`）と Lean 4 の出力（`ghost functions are unsupported in proof terms`）

### 帰納法の問い合わせ

- ghost fn の定義と `ensures` の公理、1 段の基礎的な展開は ADR 0074 のままである。
  - 補題の `ensures` に現れる `length(append(xs, ys))` のような呼び出しは、それぞれ 1 段の展開を持つ。
  - そのため、`Cons` の場合は「展開した定義＋帰納法の仮定」で閉じる。
- 反例のための段階を 1 つ加える。ghost fn の `ensures` の公理のうち、量化子がデータ型を束縛するものだけを除いた問い合わせである。
  - 理由：Z3 4.8.12 は、再帰的な定義の隣にデータ型を束縛する公理があると、自明に充足可能な問い合わせでもモデルを作れず時間切れになる。例は、前提を示していない補題の呼び出しや、偽の補題である。
  - 順序：1 段の展開の問い合わせの後、通常の問い合わせの前に、残り時間の 4 分の 1（最大 1 秒）で解く。
  - UNSAT：仮定を除いた問い合わせが UNSAT なら、元の問い合わせも UNSAT である。`proven` とする。
  - SAT：モデルはどの ghost fn も定義（`define-funs-rec`）どおりに解釈する。違反した検証条件は具体的な値で評価されるので、`disproven` として反例を報告する。
  - 決まらなければ、従来の問い合わせに進む。
  - データ型を束縛する公理がない問い合わせ（`Int` の ghost fn だけを使う既存の問い合わせ）では、この段階はない。
- タイムアウトは既存の `--timeout-ms` に従う。

## 診断

診断コードは追加しない。

| 状況 | コード | 文言 |
| --- | --- | --- |
| 結果の型を持つ補題 | `SHK-P001` | `a lemma fn has no result type; state its facts with ensures` |
| `lemma` の後が `fn` でない | `SHK-P001` | `lemma must be followed by fn and cannot be a test` |
| 作用を持つ補題 | `SHK-E001` | `lemmas must be pure` |
| `decreases` のない再帰的な補題 | `SHK-T005` | `recursive lemma '…' requires decreases` |
| 仕様や ghost fn の中の補題の呼び出し | `SHK-T005` | `lemma '…' can only be called in the body of a function or of another lemma, not in specifications or ghost functions` |
| 純粋でない引数 | `SHK-T005` | `a lemma call is skipped at run time, so its arguments cannot …` |
| 作用を持つ引数 | `SHK-E001` | `a lemma call is skipped at run time, so its arguments cannot perform effects: …` |
| `Int` でも列挙型でもない尺度 | `SHK-T001` | — |

検証条件の種類として `lemma precondition` と `lemma`、`lemma call`（補題を呼ぶだけの本体の自明な条件）を加える。

## ADR 0067 との関係と互換性

- 標準 API は追加しない。
- `lemma` は Edition 2026 の予約語なので、`shiki compat --against specification/edition-2026.json` は互換のままである。
- 既存のソースの意味は変わらない。`decreases` に列挙型の値を書いたソースは、以前は型エラーだった。
- Cargo と npm の依存関係は追加しない。

## 検証

- `examples/induction.shiki`：手元の Z3 4.8.12 で全体が約 3 秒で証明できる。
  - リスト：`length(l) >= 0`、`length(append(xs, ys)) == length(xs) + length(ys)`、`append(xs, Nil) == xs`、`append` の結合律。
  - `reverse(reverse(l)) == l`：補助の補題 `reverse_snoc` を使う。
  - 二分木：`size(t) >= 0`、`mirror(mirror(t)) == t`、`size(mirror(t)) == size(t)`。
  - 構造的な尺度を持つ実行時の関数（`len`、`concat`、`count`、`flip`）と、本体で補題を呼ぶ実行時の関数（`total_length`、`flip_twice`）。
- 試験（`crates/shiki-cli/tests/proof.rs`、Z3 を使う試験は既存と同じく `#[ignore]` で CI の Z3 の段で実行）：
  - 例を 1 行ずつ壊した 7 通りがそれぞれの種類の反例（`recursive decreases`、`postcondition`）で `disproven` になること。
  - 証明の 1 歩（補題の呼び出し）を取り除いた 5 通りが、証明されないこと。
  - 2 段下の部分項、構成子の数を減らした値、相互再帰を示せること。
  - 次の場合が `disproven` になること。
    - `l` 自身や作り直した値を渡す再帰（`recursive decreases`）
    - 偽の補題（`postcondition`）
    - 前提を示さない補題の呼び出し（`lemma precondition`）
  - 次の場合が `unknown` と依存先になること。
    - 偽の補題に依存する呼び出し側
    - 量化子の中で補題を呼ぶ補題に依存する呼び出し側
  - Z3 なしで、構文・型・作用の診断と対象外の理由を確かめる。
- 単体試験（`crates/shiki-cli/src/prove/vc/induction.rs`）：Z3 を使わずに検証条件を確かめる。
  - 大きさの事実が基礎的であり、定義と量化子に入らないこと。
  - 列挙型の尺度のないプログラムの問い合わせが変わらないこと。
  - 補題の呼び出しが依存と `lemma precondition` を作り、自分の呼び出しが帰納法の歩になること。
  - 反例のための問い合わせが、データ型を束縛する公理だけを除くこと。
- 型検査と実行（`crates/shiki-interpreter/tests/lemmas.rs`）：
  - 補題を呼べる場所と呼べない場所、引数の制限、尺度の型を試験する。
  - 実行時に補題の呼び出しと列挙型の尺度を評価しないことを試験する。例：偽の前提、範囲外の添字の引数、減らない尺度。
- 消去の一致（`tests/conformance/lemmas.shiki`）：補題の呼び出しを文、分岐、ブロックの末尾、ループ、クロージャに書いたプログラムの出力を確かめる。
  - インタープリター、ネイティブ、WASM、JavaScript で同じになることを、既存の差分試験（`tests/backends.rs`、`tests/javascript.rs`）で確かめる。`examples/induction.shiki` も同じ試験に加える。
- 構文と整形の試験（`crates/shiki-syntax/tests/parser.rs`）を加える。
- 既存の検証の試験と互換性の検査がすべて通ることを確認する。
