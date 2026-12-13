# 0074 — 検証専用の関数（ghost fn）と量化子の中の呼び出し

採用。対象は `shiki prove` の Z3 による検証（[0007](0007-verification.md)、[0035](0035-verification.md)、[0045](0045-proof.md)、[0073](0073-quantifiers-and-loops.md)）。既存のプログラムの実行時の意味は変えない。

## 背景

「結果は配列の要素の合計に等しい」「`sum_to` は単調に増える」のような仕様は、仕様の中で再帰的に定義した関数を呼べないと書けない。これまでは契約の中の再帰呼び出しが `recursive calls in contracts are unsupported`、量化子の中の呼び出しが `calls inside quantifiers are unsupported`（[0073](0073-quantifiers-and-loops.md)）で検証の対象外だった。

## 構文

- トップレベルの関数宣言の前に `ghost` を付けると検証専用の関数になる：`ghost fn sum_to(n: Int) -> Int requires n >= 0 decreases n { if n == 0 { 0 } else { sum_to(n - 1) + n } }`。`pub ghost fn` で公開できる。
- `ghost` は Edition 2026 の予約語で、`SPECIFICATION.md` でも「証明専用、実行結果に影響できない」と定めている。新しい予約語、演算子、属性を追加しないので、既存のソースはすべてそのまま解釈できる（`ghost` で始まる宣言は以前は構文エラーだった）。`spec fn` は `spec` を予約語にする必要があり、`@spec` は属性を実行時の意味を変えない注記（`@test` など）に限る方針と合わない。
- `ghost` の後には `fn` だけが続く。`@test`、`async`、`generator`、`extern "C"`、`impl` のメソッドとは組み合わせられない（`SHK-P001`）。整形（`shiki fmt`）は他のキーワードと同じ規則で空白を入れる。

## 意味と制限

- ghost fn は純粋である。`effects` を宣言できない（`SHK-E001`）。本体は契約の式として検査し、代入、`return`、`break`、`?`、`defer`、`await` を書けない。ループ（`while`、`for`、`loop`）も書けず、繰り返しは `decreases` 付きの再帰で表す（`SHK-T005`）。
- ghost fn の本体と契約から呼べる利用者定義の関数は ghost fn だけである（`SHK-T005`）。組み込みのメソッド（`len`、`abs` など）、構築子、量化子は使える。ghost の世界を閉じることで、検証器の定義が実行時の関数の契約に依存せず、循環を ghost fn の中だけで判定できる。
- 停止性：ghost fn どうしの呼び出しの循環（相互再帰を含む）に属する ghost fn は `decreases` を宣言しなければならない（型検査で `SHK-T005`）。検証器は、各再帰呼び出しで尺度が 0 以上かつ真に減ることと、呼び出し先の `requires` が成り立つことを示す。
- ghost fn を呼べる場所：任意の関数の `requires` と `ensures`、ループの `invariant`、`assert`、量化子の本体、他の ghost fn の本体・契約・`decreases`。実行時の本体（`assert` の外）、実行時の関数とループの `decreases`（実行時に評価して停止を保証するため）、レコードの不変条件と `newtype ... where`（実行時の検査が唯一の保証）、関数値としての参照では使えない（`SHK-T005`、`ghost function '…' can only be used in specifications`）。
- ghost fn は実行しない。ghost fn を呼ぶ `requires`・`ensures`・`invariant`・`assert` の節は、節全体が ghost になり、インタープリター、ネイティブ、WASM、JavaScript のすべての実行経路で評価を省く（量化子を真として扱う [0073](0073-quantifiers-and-loops.md) と同じ考え方を節の単位に広げる）。ghost fn の宣言はどのバックエンドでも生成しない。したがって `checked` プロファイルはこれらの節を実行時に検査せず、保証は `shiki prove` による。
- 省いても状態が変わらないように、ghost fn を呼ぶ `assert` は契約と同じく仕様として検査する。代入、`return`、`break`、`continue`、`?`、`await`、`defer`、`yield` は `SHK-T005`（`an assert that calls a ghost function is skipped at run time, so it cannot …`）、作用を持つ呼び出しは `SHK-E001` になる。`let` による束縛は使える。同じ名前の局所変数があれば、その呼び出しは ghost fn ではない。
- 実行時の純粋な関数は、これまでどおり契約の中で使える（本体の展開または契約による）。仕様と実行の両方で使う関数は実行時の関数として書き、仕様だけで再帰的に定義したい関数を ghost fn にする。
- ghost fn の整数演算は量化子の本体と同じく数学的な整数で、オーバーフローを検査しない。配列の範囲、ゼロ除算、呼び出し先の事前条件は ghost fn 自身の検証条件（定義が意味を持つための条件）として示す。

## Z3 への変換

- 検証条件で使う ghost fn には、データ型と同様に番号から作った記号 `g<番号>` を割り当てる。配列の引数は要素のマップと長さの 2 つの引数になる。
- 定義は `define-funs-rec` で与え、本体を事前条件で守る：`(ite 事前条件 本体 (g<番号>.u 引数…))`。`g<番号>.u` は解釈を持たない関数で、事前条件の外では値を定めない。Z3 は再帰的な定義を必要な項についてだけ、深さの上限を少しずつ上げながら展開する（有限の燃料による展開）ため、定義の量化子を無制限に具体化して発散することがない。
- ghost fn の `ensures` は `(forall (引数…) (! (=> 事前条件 事後条件) :pattern ((g<番号> 引数…))))` という公理になる。パターンを関数適用そのものに限るので、公理はその関数の項が現れたときだけ具体化される。`ensures` が同じ関数を別の引数で呼ぶと具体化が連鎖しうる（その場合は時間切れになり、証明済みにはならない）。
- 健全性：定義が無矛盾なのは、事前条件を満たす入力で関数が停止する場合だけである。そこで、ghost fn を使う検証条件は、使った ghost fn（推移的に）がそれぞれ個別に証明されてはじめて `proven` になる（再帰的な依存と同じ仕組み）。証明できなければ `unknown` と依存先を報告する。
- ghost fn 自身を検証するときは、自分と同じ再帰の成分に属する ghost fn（自分を含む）を定義も事後条件の公理も持たない関数として宣言する。本体の再帰呼び出しでは尺度の減少と事前条件を示し、その呼び出しの結果について呼び出し先の `ensures` を仮定する（帰納法の仮定）。契約の中の同じ成分への呼び出しは解釈のない適用として扱い、何も仮定しない。ただし ghost fn の `requires` と `decreases` は自分の再帰の成分を呼べない（再帰呼び出しの事前条件と尺度を示すときに、まだ正しさを示していない関数を使うことになるため。`unknown`）。こうして停止しない定義から矛盾を導くことを防ぐ。
- 量化子の中の呼び出し：ghost fn の適用は束縛変数を含む項になる。呼び出し先の事前条件は、配列の範囲と同じく「その位置に到達する束縛変数のすべての値で成り立つ」という量化した検証条件にする。引数が束縛変数を含む ghost fn の適用は、`a[i]` と並んで、含む束縛変数のうち最も内側の量化子のパターン（トリガー）になる。入れ子の量化子の中で外側の変数だけを含む適用は、外側の量化子のトリガーになる（内側の変数を含まないので、外側でも閉じた項である）。ghost fn の本体の量化子の中で自分の再帰の成分を呼ぶことは対象外とする（`recursive ghost calls inside quantifiers are unsupported`、`unknown`）。帰納法の仮定は 1 つの適用についての事実で、束縛変数に依存する適用には量化子の検証条件の前提としてしか使えず、規則を単純に保つためである。量化子の中の実行時の関数の呼び出しは、再帰せず早期 `return` とループを含まない場合に本体を展開する（演算は数学的な整数）。量化子の本体と ghost fn の定義の中の項は束縛変数や仮引数を含むので定数にせず、浮動小数点の除算を区間で緩和する検査（`ieee754-interval`）も、量化子と定義の外の除算だけを対象にする。それ以外は対象外で、ghost fn を使うよう診断で示す。
- 反例：違反した検証条件と入力の値はこれまでどおり報告する。量化子の外で評価した ghost fn の呼び出しは、関数名、位置、モデルでの値を `counterexample.calls` に加える。定義が量化子を含みうるので、ghost fn を使う関数では各検証条件を [0073](0073-quantifiers-and-loops.md) と同じ「成立するなら違反」という含意の定数にする。
- タイムアウトは既存の `--timeout-ms` に従う。証明項の出力（[0052](0052-proof-terms.md)）と Lean 4 の出力は ghost fn を当面は対象外とし、理由を診断で示す。

## ADR 0067 との関係

標準 API は追加しない。診断の文言とコードは既存の検証と型検査の診断（`SHK-T005`、`SHK-E001`、`SHK-P001`）に合わせる。

## 検証

`sum_to` の単調性（`forall k: Int :: 0 <= k && k <= n ==> sum_to(k) <= sum_to(n)`）、配列の合計・個数・最大値を ghost fn で定義したループの正しさ、相互再帰の ghost fn、量化子の中の ghost fn と実行時の関数の呼び出しを証明できること（`examples/ghost-functions.shiki`）。誤った仕様で反例と ghost fn の値が出ること、尺度の減らない ghost fn が `recursive decreases`、事前条件を外れた呼び出しが `callee precondition` になること、依存する ghost fn が証明できないと `unknown` になることを試験する（`crates/shiki-cli/tests/proof.rs`）。ghost fn の本体の量化子の中の再帰呼び出しが `unknown` になること、入れ子の量化子で外側の変数だけを含む適用がトリガーになること、ghost fn と量化子の中の浮動小数点の除算が区間の緩和に入らないことを試験する（`crates/shiki-cli/src/prove/vc/ghost.rs` の単体試験）。作用を持つ ghost fn、`decreases` のない再帰、実行時の本体からの呼び出し、ghost fn から実行時の関数の呼び出し、ループ、ghost 節の実行時の省略、代入・作用・`break`・`?` を含む ghost の `assert` を試験する（`crates/shiki-interpreter/tests/ghost.rs`）。整形と構文の試験を追加し、既存の検証の試験と互換性の検査（`shiki compat --against specification/edition-2026.json`）がすべて通ることを確認する。
