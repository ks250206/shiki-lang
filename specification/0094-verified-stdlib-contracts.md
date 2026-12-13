# 0094 — 検証済みの補題の標準モジュールと、標準ライブラリの契約

採用。対象は `shiki prove` の Z3 による検証（[0073](0073-quantifiers-and-loops.md)、[0074](0074-ghost-functions.md)、[0083](0083-prove-arrays.md)、[0089](0089-structural-induction-and-lemmas.md)）と標準ライブラリ（[0067](0067-stdlib-api.md)）。新しい予約語、演算子、診断コードは追加しない。既存のプログラムの実行時の結果は変えない。

## 背景

- ADR 0089 で `lemma fn` を書けるようになったが、`a % b` の範囲、`abs` の三角不等式、配列の和の上下限のような基本的な事実を、利用者が毎回自分で書いて証明する必要があった。
- 標準ライブラリの関数には `requires`・`ensures` が 1 つもなかった。そのため、`math.gcd` の結果で割る、`bytes.starts_with` が真なら先頭が一致する、といった性質を呼び出し側の証明で使えなかった。
- 再帰する関数や早期 `return` を持つ関数の呼び出しは、本体を展開せず契約だけで扱う（ADR 0073、0074）。呼び出し先に `ensures` がなければ結果は何もわからない値になる。しかし `shiki prove` はその理由を示さず、反例だけを報告していた。

## 補題の標準モジュール

`std.proof.int` と `std.proof.array` を追加する。モジュール名は既存の入れ子の名前（`std/proof/int.shiki` が `std.proof.int`）に従う。`std.proof` という束ねるだけのモジュールは置かない。再輸出の仕組みがなく、使う側が 2 つのうち必要なものを選べば足りるためである。

```shiki
import std.proof.int as ints
import std.proof.array as arrays
```

- どちらも ghost fn と `lemma fn` だけを持つ。宣言と呼び出しはどのバックエンドでも消去され（ADR 0074、0089）、実行時の費用はない。
- 各補題は `shiki prove` が実際に証明する。仮定（`assume`）や証明されない宣言は置かない。モジュールを import したプログラムを証明するたびに、補題もあわせて証明する（ADR 0074 の依存と同じく、証明されていない補題が黙って使われることはない）。
- 前提（`requires`）を満たす入力が存在すること、事実が自明でないことは、試験で 1 行ずつ壊した補題が証明されないことで確かめる（後述）。

### `std.proof.int`

ghost fn（数学的な整数の上の定義）：

| 名前 | 定義 |
| --- | --- |
| `abs(x)` | `x < 0` なら `-x`、それ以外は `x` |
| `min(a, b)`・`max(a, b)` | 小さい方・大きい方 |
| `clamp(x, lo, hi)` | `lo` 未満は `lo`、`hi` 超は `hi`、それ以外は `x` |
| `sign(x)` | `1`・`-1`・`0` |
| `floor_mod(a, b)` | `0..<abs(b)` に入る剰余（`b != 0`） |
| `pow(base, exp)` | `exp >= 0` の冪（`decreases exp`） |

補題（`/` と `%` は実行時と同じく 0 方向への切り捨て）：

| 分類 | 補題 |
| --- | --- |
| 除算と剰余 | `div_rem`（`(a / b) * b + a % b == a`、`abs(a % b) < abs(b)`、剰余の符号は `a` と同じ）、`rem_bounds`、`div_bounds`、`div_monotone`、`floor_mod_bounds`（`floor_mod` と `%` の差は 0 か `abs(b)`） |
| 絶対値と符号 | `abs_nonneg`、`abs_triangle`（三角不等式と逆三角不等式）、`abs_mul`、`sign_mul` |
| 最小・最大・clamp | `min_max`、`clamp_bounds`（`clamp(x, lo, hi) == max(lo, min(x, hi))` を含む）、`clamp_monotone` |
| 単調性 | `add_monotone`、`mul_nonneg`、`mul_monotone`、`mul_strict_monotone`、`square_nonneg` |
| 冪（指数についての帰納法） | `pow_positive`、`pow_nonneg`、`pow_add`、`pow_monotone` |

### `std.proof.array`

ghost fn（`Array[Int]` の先頭 `n` 要素について。全体には `a.len()` を渡す）：`sum(a, n)`、`count(a, n, x)`（`0 <= result <= n` を `ensures` に持つ）、`max_of(a, n)`・`min_of(a, n)`（`n >= 1`）、`is_sorted(a)`（量化子による昇順の定義）。

| 分類 | 補題 |
| --- | --- |
| 和 | `sum_agree`（要素が一致する先頭部分は和も等しい）、`sum_push`、`sum_nonneg`、`sum_bounds`（`n * lo <= sum <= n * hi`）、`sum_monotone` |
| 個数 | `count_agree`、`count_push`、`count_zero`（個数 0 と「出現しない」の同値） |
| 最大・最小 | `max_upper_bound`・`min_lower_bound`（すべての要素の上界・下界であり、かつ配列に現れる）、`min_le_max` |
| ソート済み | `sorted_bounds`、`sorted_slice`、`sorted_push`、`sorted_concat` |
| 置換 | `permutation_len`、`permutation_refl`、`permutation_symm`、`permutation_trans`、`permutation_concat` |
| 長さと要素 | `push_elements`、`concat_elements`、`slice_elements`、`split_concat` |

- 和・個数・最大・最小の補題は先頭の長さについての帰納法で示す。再帰の各段は 1 段の展開（ADR 0074）と帰納法の仮定で閉じる。
- `max_of` は `ints.max(max_of(a, n - 1), a[n - 1])` と定義する。条件の中に再帰呼び出しを置く形（`if a[n - 1] > max_of(a, n - 1) …`）は、Z3 4.8.12 で再帰的な定義の展開が止まらず時間切れになるため採らない。
- `is_permutation_of` を使うプログラムでは配列が多重集合を持つ（ADR 0083）。`std.proof.array` を import するとその符号化が有効になる。

## 標準ライブラリの契約

`shiki prove` が証明できる関数にだけ契約を付ける。契約は実行時にも検査されるので、既存の呼び出しが満たさない `requires` は付けない。公開関数には `requires` を付けず（不正な入力は従来どおり `Err` で返す）、`ensures` だけを付ける。

| 関数 | 契約 |
| --- | --- |
| `math.gcd(a, b)` | `ensures result.unwrap_or(0) >= 0`、`ensures (result.unwrap_or(-1) == 0) == (a == 0 && b == 0)`、`ensures result.is_err() ==> a == Int.MIN \|\| b == Int.MIN` |
| `numeric.inf()` | `ensures result > 0.0 && !result.is_finite()` |
| `bytes.starts_with(data, prefix)` | 真なら長さが足りて先頭の各要素が一致する。偽なら長さが足りないか、一致しない位置がある |
| `bytes.ends_with(data, suffix)` | `starts_with` と同じ形で末尾について |
| `std.math` の非公開の `small_primes`・`reduce`・`gcd_nonnegative` | 長さ 12 で各要素は 2 以上／`requires m > 0`、`0 <= result < m`／`requires a >= 0 && b >= 0`、結果は 0 以上で、0 になるのは両方 0 のときだけ |

- 証明のため、`math.gcd` と `gcd_nonnegative` の `while` にループの不変条件を加えた。`math.gcd` の最後の `0.checked_sub(x).ok_or("gcd overflow")` は、検証できる同じ意味の `if x == Int.MIN { Err("gcd overflow") } else { Ok(-x) }` に書き換えた。結果と誤りの文言は変わらない。
- 非公開の関数の `requires` は、すべての呼び出し元が満たす。`reduce` は法が 2 以上のときだけ呼ばれ、`gcd_nonnegative` は Pollard–Brent の ρ 法から 0 以上の差と正の `n` で呼ばれる。
- 量化子は実行時に評価せず真として扱う（ADR 0073）。そのため、量化子は含意の結論の側（真に置き換えると条件が弱くなる位置）にだけ書く。`bytes.starts_with` の契約は `result ==> … && forall …` と `!result ==> … || exists …` の 2 つに分け、実行時の検査が常に成り立つようにした。
- 対象外とした関数と理由：
  - `std.linalg` と `std.collections` のメソッド：配列の欄を持つレコード（`Matrix`、`BitSet`、`UnionFind` など）を検証器が扱えない（`expected a plain algebraic type`）。
  - `F64` を `Result` に入れる関数（`math.clamp`、`numeric.interpolate` など）：検証器は代数的データ型の欄に `F64` を持てない。
  - `lcm`、`factorial`、`binomial`、`mod_pow`、`is_prime` など：`?`、`checked_mul`、`I128` への変換、ビット演算が検証の対象外である。
  - これらは検証器の対象が広がったときに契約を付ける。

### 利用者の証明との関係

- 標準のモジュールの関数は、import したプログラムに読み込まれる（ADR 0067）。契約を持つ標準の関数は利用者の関数と同じく「注記のある関数」として選ばれ、`shiki prove` のたびに証明される（行の名前は `std::math::gcd` など）。証明は全体で数十ミリ秒であり、標準の関数を無条件に信頼する仕組みは入れない。
- `math.gcd` と `bytes.starts_with` は早期 `return` を持つので、呼び出し側では本体を展開せずに契約だけで扱う。たとえば `match math.gcd(n, d) { Ok(g) => d / g, … }` は、`d > 0` から `g > 0` を契約で示し、0 除算の検証条件を閉じる。
- `--profile strict` はもともと読み込んだすべての関数を対象にするので、変わらない。証明項（`--proof-terms`）は、契約を持つ標準の関数が対象外の構文（量化子、`Result`）を含むと、その関数を理由付きの `unknown` として報告する。

## 契約のない呼び出し先の診断

- 検証条件の生成で、再帰または早期 `return` のために契約だけで扱う呼び出しのうち、呼び出し先が `ensures` を 1 つも持たず、結果が Unit でないものを記録する（関数名と最初の呼び出し位置、関数ごとに 1 回）。
- その関数の結果が `proven` でないとき（`disproven`、`unknown`、`timeout`）だけ、行に `hints` を加える。状態、反例、`dependency` などの既存の欄と終了コードは変えない。

  ```json
  {"function":"has_negative","status":"disproven", …,
   "hints":[{"kind":"callee without contract","function":"first_negative",
             "file":0,"startByte":189,
             "message":"'first_negative' has no ensures clause, so nothing is known about its result here: a recursive or early-return callee is used only through its contract. Add `ensures` to 'first_negative', or prove the fact you need with a lemma fn and call it"}]}
  ```

- テキストの出力では、行の下に `  hint: <message>` を表示する。
- Z3 がなく `unknown` になった場合にも付ける。証明に成功した行、契約を持つ呼び出し先、本体を展開する呼び出し先には付けない。
- 既存の JSON の欄を変えない追加の欄なので、`schemaVersion` は 1 のままである。診断コードも追加しない。エディターの証明の問い合わせ（LSP）も同じ欄を受け取る。

## 文書と参照

- `crates/shiki-syntax/examples/std_reference.rs` は `std/` の下の入れ子のディレクトリも読み、`std/proof/int.shiki` を `std.proof.int` として出力する。ghost fn と補題の署名は `ghost fn`・`lemma fn` で始め、契約も表示する。
- `docs/src/standard-library.mjs` に 2 つのモジュールの説明と分類を加え、実装へのリンクを `proof/int.shiki` の形にする。ガイド（`docs/src/content/docs/guide/proof.md`）に「標準の補題と契約を使う」を加える。

## 互換性

- 新しいモジュールと ghost fn・補題の追加だけで、既存の公開 API の名前と型は変わらない。`shiki compat --against specification/edition-2026.json` は互換のままである。
- 既存の関数の実行時の結果は変わらない。加えた契約と不変条件は、すべての入力で成り立つことを証明している。
- Cargo と npm の依存関係は追加しない。

## 検証

- `examples/verified-stdlib.shiki`：補題（`ints.min_max`、`ints.rem_bounds`、`arrays.max_upper_bound`）と標準の契約（`math.gcd`、`bytes.starts_with`）を使う関数を証明し、実行する。手元の Z3 4.8.12 で、2 つの補題のモジュールと標準の契約を含む全体が約 6 秒で証明できる。
- `crates/shiki-cli/tests/proof.rs`（Z3 を使う試験は既存と同じく `#[ignore]` で CI の Z3 の段で実行）：
  - 例と `std.numeric` を合わせて証明し、2 つのモジュールで宣言したすべての ghost fn と補題、契約を持つ 7 つの標準の関数が `proven` の行になること。`std.numeric` で選ばれるのは `inf` だけであること。
  - 補題と契約を 1 行ずつ壊した 11 通り（強すぎる事実、弱い前提、帰納法の歩の欠落）が証明されないこと。
  - 契約のない早期 `return` の関数を呼ぶ関数が、反例とともに `hints` を持ち、求められた `ensures` を加えると証明できて `hints` が消えること。
  - Z3 なしで、`hints` の欄と位置、テキストの `hint:` 行、契約を持つ呼び出し先と展開する呼び出し先に付かないことを確かめる。
  - Z3 なしで、補題の呼び出しが偽の前提でも実行されず、契約を付けた標準の関数が従来どおりの値を返すことを確かめる。
- `crates/shiki-syntax/examples/std_reference.rs` の試験：登録した標準のモジュールとファイルの数が一致し、補題の署名が `lemma fn` で始まること。
- ガイドのコード例の試験（`crates/shiki-interpreter/tests/guide.rs`）と、標準ライブラリの既存の試験（`math.gcd` の `Int.MIN` を含む境界値、バックエンド間の一致）がすべて通ること。
