# 0106 — ヒープに割り当てない関数 `@no_alloc`

採用。対象は構文解析（`@no_alloc` 属性）、型検査器（推移的な割り当ての検査と `SHK-T014`）、`shiki fmt`・LSP・`shiki doc`、`std.linalg` と `std.signal` の計算核。`no_alloc` は予約語ではなく属性名なので、Edition 2026 の予約語・型・値・メソッドのシグネチャは変わらず、既存のプログラムの意味も変えない（`shiki compat --against specification/edition-2026.json` は `"compatible": true`）。

## 背景

数値計算の内側のループ（フィルターの 1 点、行列の 1 要素、多項式の評価）は、呼ばれるたびにヒープへ割り当てると、割り当て器が実行時間の大半を占め、GC の停止やキャッシュの汚れを招く。`shiki profile` はヒープ割り当ての回数とバイト数を関数ごとに数えるが（[ADR 0034](0034-tools.md)）、それは実行した入力についての観測で、別の入力や別の経路での割り当てを排除しない。割り当てないことを関数の契約として書き、すべての実行経路について静的に保証したい。

## 構文

```shiki
@no_alloc
pub fn dot(a: Array[F64], b: Array[F64]) -> F64
  requires a.len() == b.len()
{
  let mut s = 0.0
  for i in 0..<a.len() { s += a[i] * b[i] }
  s
}

trait Shape {
  @no_alloc
  fn area(self: Self) -> F64
}

impl Shape for Circle {
  @no_alloc
  fn area(self: Self) -> F64 { 3.14159 * self.r * self.r }
}
```

- `@no_alloc` は最上位の `fn` と `pub fn`、`impl` の中のメソッド、`trait` の中のメソッド宣言の前に書く。改行を挟んでも同じ行に続けてもよい。`pub` より前に置く。
- 引数は取らない（`@no_alloc(...)` は `SHK-P001`「@no_alloc takes no arguments」）。
- 直後が `fn` または `pub fn` でなければ `SHK-P001`「@no_alloc expects a fn declaration」。`async fn`、`generator fn`、`ghost fn`、`lemma fn`、`extern "C" fn`、`@test` などのテスト項目、構造体・型宣言・関連型には付けられない。非同期関数とジェネレーターは中断した状態を必ず割り当て、ghost fn と補題は実行されず、外部関数は検査できないためである。
- `no_alloc` は予約語ではない。`fn no_alloc()` や `let no_alloc = 1` はこれまでどおり書ける。
- 整形はトークンを保つ。`@` と `no_alloc` の間に空白を入れず、属性の行はそのまま残す。構文エラーからの復帰では、属性を誤って付けた宣言だけを Error ノードにし、後続の宣言は解析を続ける。LSP の補完は関数の範囲を求めるとき、`@test` と同じく `@no_alloc` も宣言に含める。`shiki doc` と標準ライブラリの参照は署名の先頭に `@no_alloc` を表示する。

## 保証の範囲

`@no_alloc` は、言語の値のモデルにおいて、関数の本体と、本体から到達できるすべての関数が、どの実行経路でも新しいヒープの値を作らないことを保証する。ここで「新しいヒープの値」とは、[§5.2](../SPECIFICATION.md#52-gc-と値参照セマンティクス) の値セマンティクスの下で、既存の値と記憶を共有しない文字列・配列・Map・Set・構造体・タプル・列挙型の値・クロージャー・関数値・反復子・タスクをいう。

- 既存の値を読む・渡す・返す・パターンで分解することは割り当てではない。値は不変で共有されるため、新しい記憶は要らない。
- 処理系が値の共有を実装するための内部の複製や管理領域（インタプリタの環境とフレーム、評価器が保持する値の写し、呼び出しスタック）は対象外とする。保証は「プログラムの操作が値を作るかどうか」についてのもので、特定の処理系の割り当て器の呼び出し回数ではない。
- スカラー（`Int`、`F64`、`Bool`、`Char`、`Unit`、固定幅整数、`F16`・`BF16`・`F32` など）はレジスタやスタックに置ける値で、ヒープの値ではない。複素数・テンソルはスカラーとして扱わない。物理量 `Quantity[F64, U]` は [ADR 0206](0206-lossless-widening-and-quantity-no-alloc.md) からスカラーとして扱う（当初は物理量も扱わなかった）。
- 数値と配列の読み出しだけでできた本体は、ネイティブの direct 経路（[ADR 0072](0072-small-array-loops.md)、[ADR 0090](0090-fast-closures-and-stencils.md)）でも、配列を `Rc` で共有して参照カウントを増減するだけのコードになる。

## 割り当てとみなす操作

次の操作は、それが実行される経路にあれば、`@no_alloc` 関数とその呼び出し先で拒否する。

| 操作 | 理由（診断の文） |
| --- | --- |
| 文字列リテラル、`+` による文字列の連結、`format`、`to_string` などの文字列を返す組み込み | `a string literal allocates a new String`、`string concatenation allocates a new String`、`format builds a new String` |
| 配列リテラル、`push`・`concat`・`slice`・`map` など配列を返す組み込み | `an array literal allocates a new Array`、`'Array[Int].push' builds a new Array[Int]` |
| `Map`・`Set`・`Deque`・`BinaryHeap` を作る・更新する組み込み、`Map` の添字 | `'Map[...].insert' builds a new Map[...]` |
| 配列の要素・構造体のフィールドへの代入（`xs[i] = v`、`p.x = v`） | 共有されていれば先に写す（copy-on-write）ため、`writing an element of 'xs' copies the value first if it is shared (copy-on-write)` |
| `+=` などの複合代入で、値がスカラーでないもの | `'+=' on <型> builds a new <型>` |
| 構造体・タプル・`S { ..base }` の構築、検査付き構築 | `constructing the record 'P' allocates`、`constructing a tuple allocates` |
| 列挙型の値の構築（`Some`、`None`、`Ok`、`Err`、利用者の列挙型。再帰する列挙型を含む） | `constructing the enum variant 'Err' allocates its payload` |
| クロージャーの生成（捕捉の有無によらない） | `creating a closure allocates its environment, capturing 'k'` |
| 名前付き関数を値として使うこと | `using function 'g' as a value allocates a function value` |
| `for` の見出し以外の範囲（`0..<n`）、配列と範囲以外の反復（`iter()`、Map、Set など） | `a range outside a for loop header allocates an iterator`、`iterating Iterator[Int] allocates an iterator; loop over a range or an Array` |
| トレイトオブジェクトへの変換（引数・`let`・代入・戻り値） | `converting C to the trait object dyn Shape boxes the value`。Edition 2026 の処理系は型を消去するだけだが（[ADR 0080](0080-dyn-trait.md)）、他のバックエンドが箱に入れる自由を残す |
| `await`、`defer`、`yield`、非同期関数・ジェネレーターの呼び出し、タスクの生成 | 中断した状態や後始末のクロージャーを割り当てる |
| `print`・`println` などのホスト呼び出し、作用の操作（ハンドラーを呼ぶ）、`extern "C"` 関数 | `'println' performs host I/O`、`effect operation 'op' runs a handler that cannot be verified` |
| 関数値・関数型の引数・関数を持つフィールドの呼び出し | 呼び出し先が静的に決まらないため検査できない（`... is an indirect call whose target cannot be verified`） |
| 上の表にない組み込みの関数とメソッド | `the builtin 'name' is not known to be allocation-free` |

## 割り当てとみなさない操作

- スカラーの算術・比較・論理演算、単項の `-`・`!`・`~`。比較（`==`、`<` など）は両辺がスカラーか `String` のとき。
- 変数・仮引数・定数・フィールド・`Array` の要素・タプルの要素の読み出し。`if`・`match`・ブロックがそれらを返すこと。
- `let`・`let mut`・パターンでの束縛、スカラーの再代入と複合代入、`while`・`loop`・`for i in a..<b`・`for x in xs`（`xs` は `Array`）、`break`・`continue`・`return`、`?`（受け取った `Option`・`Result` をそのまま返す）。
- スカラーを受け取りスカラーを返すスカラーの組み込みメソッド（`x.abs()`、`a.max(b)`、`x.sqrt()`、`n.to_f64()` など）と、`Int`・`F64`・`I64`・`Bool`・`Char` の名前空間にあるスカラーの組み込み。
- 既存の値を読むだけの組み込みメソッドで、スカラーを返すもの：`len`、`is_empty`、`is_some`、`is_none`、`is_ok`、`is_err`、`unwrap_or`（引数もスカラーのとき）。
- 下の規則を満たす関数とメソッドの呼び出し。

## 呼び出しと推移性

- 利用者が定義した関数とメソッドの呼び出し先は、属性がなくても本体から推論する。関数が割り当てるのは、本体自身に上の操作がある場合か、割り当てる関数を呼ぶ場合である。属性は検査の起点と公開された約束で、推論の結果は外へ公開しない。
- 再帰と相互再帰は最大不動点で扱う。どの関数も自身では割り当てない呼び出しの輪は割り当てない。割り当ては必ず有限回の実行のどこかの本体の操作で起こるため、各本体の局所的な検査で健全になる（呼び出しの深さは `SHK-R005` が制限する）。
- 総称関数は 1 回だけ検査し、すべての型引数について成り立つことを示す。型引数の値を読む・渡す・返すことはできる。型引数に対する演算子（`+` など）は型引数が `String` になりうるので拒否する。
- 型の制約を通したメソッド呼び出し（`T: Shape` の `s.area()`）とトレイトオブジェクトを通した呼び出し（`dyn Shape`）は、実装を実行時に選ぶ。トレイトのメソッド宣言が `@no_alloc` のときだけ許す。そのメソッドのすべての実装には `@no_alloc` を書く必要があり（ない場合は実装の位置で `SHK-T014`「method 'C.area' implements @no_alloc trait method 'Shape.area', so it must be marked @no_alloc」）、各実装はふつうの `@no_alloc` 関数として検査する。属性のないトレイトのメソッドを呼ぶと「calling 'area' through the trait object dyn Shape dispatches to an implementation chosen at run time; mark 'Shape.area' @no_alloc in the trait」になる。
- クロージャーと関数値の呼び出しは、呼び出し先が静的に決まらないので拒否する。高階の計算核は、関数を引数に取らず名前で呼ぶ形に書く。
- 補題の呼び出しは実行時に消えるので（[ADR 0089](0089-structural-induction-and-lemmas.md)）、引数も含めて検査しない。

## 冷たい経路・エラー・トラップ

- トラップ（添字の範囲外 `SHK-R007`、ゼロ除算 `SHK-R002`、整数の桁あふれ `SHK-R001`、`assert`・`requires`・`ensures`・ループ不変条件の失敗 `SHK-R003`/`SHK-R004`、呼び出しの深さ `SHK-R005`）は関数から戻らずにプログラムを止める。処理系はトラップの診断を作るために割り当ててよく、その割り当ては保証の対象外とする。正常に戻るすべての経路は検査する。
- エラーの値はふつうの戻り値である。`Err("...")` や `None` を作る経路は、めったに通らなくても検査し、拒否する。`@no_alloc` の計算核は、失敗を番兵のスカラー（`F64` の NaN、`-1` の添字など）で返すか、事前条件として `requires` に書いてトラップにする。受け取った `Result` を `?` で伝えることはできる。
- 実行時に評価する契約（`requires`、`ensures`、ループ不変条件、`assert`、整数の `decreases`）は本体と同じく検査する。`ghost fn` を呼ぶ節、量化子、列挙型の停止尺度は実行時に評価しないので検査しない（[ADR 0073](0073-quantifiers-and-loops.md)、[ADR 0074](0074-ghost-functions.md)）。

## 診断

- 違反は `SHK-T014` で、位置は最初の違反（ソースの順）にする。本体での違反は「@no_alloc function 'f' may allocate: <理由>」、推論した呼び出し先での違反は呼び出しの位置で「@no_alloc function 'f' calls 'middle', which may allocate (through 'middle' -> 'helper'): 'Int.to_string' builds a new String」のように、割り当てに至る呼び出しの列と具体的な理由を示す。
- 検査は型推論の後、`shiki_interpreter::check` の中で行うので、`shiki check`、`shiki run`、`shiki build`（どのターゲットでも）をはじめ、型検査を通るすべてのコマンドは同じプログラムを同じ診断で拒否する。LSP など `diagnostics` を使う編集機能は、すべての `@no_alloc` 関数の違反を一度に受け取る。
- `@no_alloc` がプログラムのどこにもなければ、検査は何もしない。属性がある場合も、属性付きの関数から到達できる関数だけを調べる。

## 標準ライブラリ

`std.linalg` の `Matrix.row_count`、`Matrix.col_count`、`Matrix.is_square`、`Matrix.to_flat`、`Matrix.frobenius_norm` と内部の `max_abs`、`nearly_equal`、`off_diagonal_max`、`std.signal` の Savitzky–Golay フィルターが出力の 1 点ごとに呼ぶ多項式の評価 `polynomial` に `@no_alloc` を付けた。標準モジュールを読み込むプログラムは毎回これらを検査し直すので、計算核に割り当てが紛れ込むと標準ライブラリの試験が失敗する。

## 検討した代替案

- **実行時の計測だけにする**：`shiki profile` の割り当て回数を試験で 0 と比べる方法は、試験の入力でたどった経路しか確かめられない。静的な検査と組み合わせて使う。
- **`Alloc` 作用にする**：[§6.2](../SPECIFICATION.md#62-effect-system) の作用として表すと、割り当てるすべての関数に作用の宣言が要り、Edition 2026 の既存のプログラムと標準ライブラリのシグネチャが変わる。属性なら既存の宣言は変わらない。
- **捕捉のないクロージャーと `None`・`Ok` などを許す**：Edition 2026 の参照実装は、捕捉のないクロージャーにも環境を、列挙型の値にも名前と欄を割り当てる。処理系ごとに異なる規則にせず、どの処理系でも成り立つ規則にした。
- **トラップの経路も検査する**：添字や算術のトラップは診断の文字列を作るため、検査すると配列を読む計算核が書けない。トラップは戻らないので、正常な経路の保証には影響しない。

## 試験

- `crates/shiki-syntax/tests/parser.rs`：関数・メソッド・トレイトのメソッドの属性、CST の保存、整形の冪等性、`no_alloc` が予約語でないこと、置けない位置と引数の拒否、構文エラーからの復帰。
- `crates/shiki-interpreter/tests/no_alloc.rs`：割り当てない計算核（総称関数、`dyn`、相互再帰、文字列の受け渡し）の実行、各操作の拒否と理由・位置、推移的な呼び出し先、トレイトの規則、トレイトオブジェクトへの変換、冷たい経路の規則、`diagnostics` がすべての違反を返すこと、標準ライブラリの計算核。
- `tests/compile-fail/no_alloc_*.shiki` と `tests/conformance/no_alloc.shiki`：CLI の `shiki check --format json` と `shiki run`。
