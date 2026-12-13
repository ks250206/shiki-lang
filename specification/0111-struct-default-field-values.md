# 0111 — 構造体フィールドの既定値と `Opts { .. }` 省略構築構文

採用。Issue #170。対象は構文、整形（`shiki fmt`）、リンカー、型検査、インタープリター（同期・非同期）、ネイティブ AOT、WASM AOT、JavaScript、検証器（`shiki prove`）、LSP、標準ライブラリ。新しい依存クレート・npm パッケージ、予約語、演算子、優先順位、prelude の名前は追加せず、Edition 2026 と 100% 後方互換を保つ（`shiki compat --against specification/edition-2026.json` は `"compatible": true`）。

```shiki
struct Opts {
  pub tol: F64 = 1e-8,
  pub max_iter: Int = 100,
  pub verbose: Bool,
}

fn main() effects { Console } {
  let a = Opts { verbose: true, .. }
  let b = Opts { tol: 1e-6, verbose: false, .. }
  let c = Opts { max_iter: 50, ..b }
  println((a.tol, b.max_iter, c.tol))
}
```

## 背景

Shiki の標準ライブラリと利用者のコードでは、多数の設定項目を受け取る API をオプション構造体で表している（[ADR 0067](0067-stdlib-api.md)）。これまでは既定値を構造体の宣言に書けず、モジュールごとに `default_*_options()` 関数を用意し、呼び出し側では `let base = default_ode_options(); OdeOptions { atol: 1e-10, ..base }` のように二段階で書く必要があった。

本 ADR は、構造体フィールドの宣言に既定値式を書ける構文と、省略したフィールドを既定値で埋める `Opts { tol: 1e-6, .. }` / `Opts { .. }` 構文を導入し、[ADR 0104](0104-standard-traits-and-derive.md) の標準トレイト `Default` と統合する。

## なぜ関数の既定引数・キーワード引数にしないか

関数の引数に既定値やキーワード呼び出しを追加する案ではなく、構造体フィールドの既定値と `Opts { .. }` を選んだ理由は以下の通りである。

1. **関数型と値の意味論の単純さを保つ**: Shiki の関数は位置引数のみを持ち、第一級関数型 `fn(A, B) -> C` と高階関数・パイプ演算子 `|>`・トレイトのメソッド署名がそのまま一致する。既定引数やキーワード引数を関数型に入れると、部分適用・コールバック型・ラッパー関数との整合性が複雑化する。
2. **設定値を第一級の値として扱える**: オプション構造体は変数に束縛でき、比較・表示・テスト・`..base` による派生・直列化が可能である。ラッパー関数（`rk45_with` や `set_cookie_with` など）が下位関数へ設定を転送する際も、引数一覧と既定値を重複して宣言する必要がない。
3. **既定値の適用が呼び出し箇所に明示される**: `Opts { tol: 1e-6, .. }` は末尾の `..` によって「省略したフィールドに既定値を使う」ことが見た目から明瞭であり、すべてのフィールドを明示する通常の構造体リテラル `Opts { tol: 1e-6, max_iter: 100, verbose: false }` や更新構文 `Opts { tol: 1e-6, ..base }`（[ADR 0088](0088-struct-field-updates.md)）と一貫した構文になる。

## 構文

### フィールド既定値

`struct` 宣言の各フィールドに省略可能な `= expr` を許す。`pub`、総称型パラメータ、`@arg`・`@json`・`@csv` 注釈、`@derive(...)`、`invariant` と任意に組み合わせられる。

```ebnf
field = [ "pub" ] id ":" type [ "=" expr ]
```

```shiki
@derive(Eq, Display)
pub struct Cache[T] {
  @json(rename = "maxLen")
  pub max_len: Int = 64,
  pub items: Array[T] = [],
  pub name: String,
}
```

### 省略構築構文 `S { .. }` / `S { f: v, .. }`

構造体リテラルの末尾に式を伴わない `..` を置ける。

```ebnf
structLit = ref "{" members(initializer) [ ".." [ expr ] { sep } ] "}"
```

- `S { f: v, .. }` と `S { .. }` は省略したフィールドを宣言された既定値で埋める（`ExprKind::DefaultStruct`）。他モジュールの `mod.S { .. }`、`impl` 内の `Self { .. }`、末尾コンマ付き `S { f: v, .., }`、複数行の `S {\n  f: v,\n  ..\n}` も受理する。
- 既存の更新構文 `S { f: v, ..base }` と `S { ..base }`（[ADR 0088](0088-struct-field-updates.md)）はそのまま維持し、あいまいさなく共存する。`..` の直後が `}`・`,`・`;` または改行に続く `}` / フィールド指定であれば既定値展開とし、それ以外の式が続けば更新構文 `..base` と解釈する。
- `..` は最後にだけ置ける。後ろに別のフィールドや `..base` を書くと構文エラー（`expected '}' after '..'`）となる。
- `shiki fmt` は `..base` の直後には空白を入れず、`.. }` のように `}` が続く場合だけ 1 空白を入れる（`Opts { .. }`、`Opts { tol: 1e-6, .. }`、`Opts { tol: 1e-6, ..base }`）。整形は冪等である。

## 既定値式に許される式と評価規則

### 許される式

フィールド既定値 `field: Type = expr` には、次の条件を満たす**純粋な閉じた式**を書ける。

- **純粋性**: 効果行は空でなければならない。効果を持つ呼び出し（`Console`、`IO`、`Clock`、`Random` 等）、`async`/`await`、`yield`、`defer` を含むと `SHK-E001` となる。
- **閉じたスコープ**: 空の局所環境で型検査する。他のフィールド名や局所変数はスコープに入らないため、`struct S { a: Int = 1, b: Int = a + 1 }` のようなフィールド間依存は `SHK-N001` で拒否される。これによりフィールド宣言順への隠れた依存と未初期化参照を防ぐ。
- **型一致**: 構造体の型パラメータをスコープに入れた状態で、フィールドの宣言型 `Type` に対して検査する（不一致は `SHK-T001`）。リテラル、`const`（[ADR 0099](0099-syntax-completion.md)）、純粋な演算、列挙子（`None`、`Jacobi`、`sp.Jacobi`）、空またはリテラルのコレクション（`[]`、`Map.new()`）、入れ子の構造体リテラル（`Inner { .. }`）、`T.default()`、定義モジュール内・インポート済みの純粋関数呼び出しを使える。
- **循環の禁止**: 既定値式どうしの直接・間接の循環（`struct A { b: B = B { .. } }; struct B { a: A = A { .. } }` や `struct Node { next: Option[Node] = Some(Node { .. }) }`、補助関数や `Default.default()` を経由する循環）はコンパイル時に `SHK-C004`（`cyclic default field value: ...`）で拒否する。なお、`Node { child: None, .. }` のように循環フィールド自身を上書きし、他の非循環フィールドだけを `..` で埋める場合は循環とみなさない。

### `comptime` / `const` との関係と評価時点

- `const`（[ADR 0099](0099-syntax-completion.md)）はスカラー定数を構文解析時に畳み込む機構であり、フィールド既定値式の中でそのまま参照できる。
- フィールド既定値式自体は `comptime` のスカラー制約に限定せず、各構築サイト（および `Default.default()` 呼び出し）で純粋式として評価する。Shiki の値は不変・値セマンティクス（[§5.2](../SPECIFICATION.md)）かつ既定値式は純粋であるため、`[]` や `Map.new()`、`Array[T] = []`、列挙子、入れ子の構造体を毎回安全に構築でき、全ターゲットで同じ結果を得る。
- **評価順**: `S { a: e1, b: e2, .. }` では、明示したフィールド式 `e1`, `e2` をソース順に評価し、その後に省略されたフィールドの既定値式を構造体のフィールド宣言順に評価する。すべてのフィールドを明示した `S { a: e1, b: e2, .. }` では既定値式は評価されない。

## 必須フィールド・可視性・アフィン型

- **必須フィールド**: 既定値を宣言していないフィールドを `..` で省略すると `SHK-T002`（`missing required field '<name>' of <Struct> (no default value declared)`）となる。既定値を 1 つも持たない構造体に対する `S { .. }` も同様に必須フィールド不足を報告する。
- **可視性（[ADR 0003](0003-modules-traits-playground.md)・[ADR 0088](0088-struct-field-updates.md)）**: 定義モジュールの外から `mod.S { .. }` や `mod.S { x: 1, .. }` を書く場合、省略されるフィールドに非公開フィールドが 1 つでも含まれていれば `SHK-N004`（`cannot construct S with '..' because field 'f' is private`）で拒否する。通常の構造体リテラルおよび更新構文 `..base` と同じ規則であり、非公開フィールドを持つ構造体の構築を外部から迂回できない。一方、全フィールドに既定値を持つ構造体の `mod.S.default()` は定義モジュールが提供した既定の組だけを返すため外部からも呼べる。
- **アフィン構造体（[ADR 0020](0020-affine.md)）**: 通常の構造体リテラルと同様に定義モジュール内だけで `S { .. }` を使える（外部からは `SHK-N004`）。外部モジュールからアフィン値を無制限に生成できないようにするため、アフィン構造体には後述の自動 `Default` を生成しない。

## 標準トレイト `Default`・`@derive(Default)` との統合（ADR 0104）

- **自動 `Default`**: 非アフィンでフィールドを 1 つ以上持ち、**すべてのフィールドに既定値が宣言されている構造体**は、標準トレイト `Default` を自動で実装する。これにより `Opts.default()` と総称制約 `[T: Default]` が追加の注釈なしで使える。
  - 同じモジュールで独自の `trait Default` が標準トレイトを隠している場合、自動生成は行わない。
  - 利用者が `@derive(Default)` または明示的な `impl Default for S` を書いている場合、自動生成は行わず二重実装にならない。明示的な `impl Default for S` が優先される。
  - 総称構造体 `struct Bag[T] { items: Array[T] = [], label: String = "" }` のように全フィールドが既定値を持つ場合、`Default` 実装は `T: Default` 制約を要求しない（`Bag[NoDefault].default()` も使える）。
- **`@derive(Default)` との併用**: [ADR 0104](0104-standard-traits-and-derive.md) の予定通り、`@derive(Default)` を付けた構造体では、既定値を宣言したフィールドにはその既定値式を、宣言していないフィールドにはそのフィールド型の `Default`（`T.default()`）を使う。全フィールドに既定値がある構造体に `@derive(Default)` を併記しても二重実装にはならず、宣言された既定値が使われる。

## `invariant` 構造体との相互作用

不変条件（[ADR 0019](0019-checked-records.md)）を持つ検査済みレコードは、既定値によっても不変条件を破れてはならない。

1. **リテラル構築の禁止（`SHK-T012`）**: `S { .. }` および `S { f: v, .. }` は通常の構造体リテラルや更新構文と同じく `SHK-T012`（`use S.try_from to validate the fields`）で拒否する。不変条件を `..` で迂回することはできない。
2. **既定値の組に対するコンパイル時不変条件検証**: 型パラメータを持たない `invariant` 付き構造体で、すべてのフィールドに既定値が宣言されている場合、または `@derive(Default)` が付いている場合、型検査の最終段階で既定値の組を純粋実行し、`S.try_from(...)` の不変条件を満たすことをコンパイル時に検証する。
   - 不変条件が偽になる場合や評価時にトラップする場合、コンパイル時に `SHK-T012`（`default field values for S violate its invariant` 等）で拒否する。
   - コンパイル時に不変条件の成立が確認された場合のみ、自動 `Default` / `@derive(Default)` が有効になり、`S.default()` は検証済みの値を返す。
3. **総称 `invariant` 構造体**: 型引数が未確定な状態では既定値の組をコンパイル時に評価できないため、自動 `Default` を生成せず、`@derive(Default)` も `SHK-T007` で拒否する。

## `@serde` / `@json` / `@csv` / `@arg` との互換性

- フィールドの既定値 `= expr` は `@json(...)`（[ADR 0078](0078-json-codec.md)）、`@csv(...)`（[ADR 0079](0079-csv-stream.md)）、`@arg(...)` と独立に併記できる。
- 既存の `@json(default = literal)` / `@json(default = [])` の意味と互換性は一切変えない。構造体フィールドの既定値は Shiki の値構築（`S { .. }` と `Default`）を規定し、`@json(default = ...)` は JSON ワイヤ表現の欠損キー補完を規定する。将来 `@serde(default)` を導入する際は、本 ADR のフィールド既定値または `Default.default()` を参照する形で自然に統合できる。

## 標準ライブラリへの適用

既存の `default_*_options()` 関数（[ADR 0067](0067-stdlib-api.md) ほか）の署名と振る舞いを 100% 保ったまま、対応する `*Options` 構造体へフィールド既定値を追加し、本体を簡潔化する。

- 非 `invariant` オプション構造体（`std.ai.SampleOptions`、`std.data.CsvOptions`、`std.http.CookieOptions`・`CorsOptions`、`std.math.CloseOptions`、`std.ml.TrainOptions`、`std.nn.AdamOptions`・`TrainOptions`、`std.numeric.OdeOptions`、`std.pde.TimeStepOptions`、`std.plot.StrokeOptions`、`std.signal.PeakOptions`・`SavitzkyGolayOptions`、`std.sparse.SolveOptions`）: 既定値をフィールド宣言へ移し、`default_*_options()` 本体を `FooOptions { .. }`（必須引数がある場合は `FooOptions { seed: seed, .. }`）とする。
- 全フィールドに既定値を持つ `invariant` オプション構造体（`std.archive.ExtractOptions`、`std.optimize.RootOptions`・`MinimizeOptions`、`std.otp.TotpOptions`）: 既定値をフィールド宣言へ移し、コンパイル時不変条件検証を通した上で `default_*_options()` から `FooOptions.default()` を返す。

## 実装

- **構文・リンカー（`shiki-syntax`）**: `Struct.defaults` に既定値式を保持し、各既定値フィールドに対して非公開の純粋補助関数 `S@default$f` を生成する。`resolve_constants` は関数・実装・トレイトに加えて `Struct.defaults` の定数参照も置換する。`link.rs` はモジュール境界を越えて既定値式中の名前・定数・列挙子・非公開補助関数を解決する。`module_info` は合成名 `@default$` を補完候補から除外する。
- **型検査・脱糖（`shiki-interpreter`）**:
  - `S@default$f` は空の局所環境・空の効果行でフィールド型に対して一度だけ型検査される。
  - `ExprKind::DefaultStruct` は型検査時に明示フィールド（ソース順）と省略フィールドの `S@default$f()` 呼び出し（宣言順）からなる通常の `ExprKind::Struct` に書き換え、`Globals.rewrites` に記録する。
  - インタープリター（同期 `eval.rs`・非同期 `eval/browser.rs`）、ネイティブ AOT・WASM AOT（`backend.rs`）、JavaScript（`backend/javascript/lower.rs`）の 4 経路すべてが同じ書き換えを消費するため、実行結果とトラップ位置が一致する。ネイティブ直接変換（`backend/direct.rs`）は構造体リテラルと同様に完全ランタイムへフォールバックする。
  - `check_default_cycles` が書き換え後の依存グラフで循環を検出し（`SHK-C004`）、`verify_default_invariants` が `invariant` 構造体の既定値の組をコンパイル時に検証する（`SHK-T012`）。
- **検証器（`shiki prove`）**: `prove/vc/adt.rs` が `DefaultStruct` の省略フィールドを対応する `S@default$f` 本体の翻訳結果で補完し、データ型構築子として Z3 に渡す。既定値式が標準トレイト等を含む場合は従来通り安全に `unknown` を返す。合成関数 `@default$` は証明対象一覧から除外する。
- **LSP**: `S@default$f` の関数名スパンはフィールド名末尾のゼロ幅スパンとするため、フィールド名のホバー・定義移動を上書きせず、既定値式内部の識別子のホバー・定義移動・参照検索・診断がそのまま動作する。

## 検証

- 構文・整形の冪等性・エラー回復（`crates/shiki-syntax/tests/parser.rs`）
- 型検査・必須フィールド不足・型不一致・効果禁止・循環検出・`..` と `..base` の共存・自動 `Default`・`@derive(Default)`・明示 `impl Default` 優先・総称構造体・`invariant` コンパイル時検証・標準ライブラリ `default_*_options()` との一致（`crates/shiki-interpreter/tests/semantics.rs`・`standard_traits.rs`・`packages.rs`）
- Z3 検証と `unknown` フォールバック（`crates/shiki-cli/tests/proof.rs`）、LSP ホバー・定義・診断（`crates/shiki-cli/tests/lsp.rs`）
- 4 ターゲット差分適合性試験（`tests/conformance/struct-defaults.shiki` をインタープリター・ネイティブ AOT・WASM AOT・JavaScript で実行し出力一致を検証、`crates/shiki-cli/tests/backends.rs`）
- `shiki compat --against specification/edition-2026.json` が `"compatible": true` を返すこと。
