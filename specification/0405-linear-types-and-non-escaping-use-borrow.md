# ADR 0405 — `linear` 型（`defer`/`errdefer` を含む厳密 1 回消費）と、非脱出コールバック契約に基づく `use` 内借用

- **状態** 採択
- **日付** 2026-12-26
- **対象** [#728](https://github.com/ks250206/shiki-lang/issues/728)（親 Epic #717、依存 [ADR 0401](0401-affine-invariant-local-borrow-result-lint.md) / #727、[ADR 0389](0389-requires-stage2-routing-and-diagnostics.md) / #718、関連 [ADR 0269](0269-unified-early-exits-cleanup-and-postconditions.md)）。Stage 2 コンパイラ（`compiler/parser.shiki`、`compiler/ast.shiki`、`compiler/moves.shiki`、`compiler/infer.shiki`、`compiler/arguments.shiki`、`compiler/resolve.shiki`、`compiler/verify.shiki`、`compiler/stage2_req.shiki`、`compiler/cli.shiki`）と Rust 側（`crates/shiki-interpreter/src/ir/seq.rs`、`crates/shiki-cli/src/stage2_detect.rs`、`crates/shiki-cli/src/development.rs`）。

## 背景

[ADR 0401](0401-affine-invariant-local-borrow-result-lint.md) により、アフィン値を直接同期の `local` 引数へ移動せずに貸せるようになった。残る問題は 2 つある。

1. **`use <-` とコールバックの中から外側のハンドルを使えない**: `use x <- f(args)` の後続文はクロージャになる。クロージャによるアフィン値の捕捉は一律に `SHK-T013` だったため、`with_retry` のような利用者定義のスコープ API の内側では、外側のハンドルを観測することもできなかった。
2. **アフィン型は「高々 1 回」しか保証しない**: 使わずに捨てることができるので、コミットもロールバックもされないトランザクションや、閉じ忘れたハンドルを検出できない。`defer` で消費した値を本体でも消費する、`errdefer` だけで消費して `Ok` を返す、といった誤りは、脱出の種類ごとに調べないと判定できない。

## 決定

Runtime ABI v3（`sizeof(Header) == 80`）、Slot ABI v3、Provider ABI v1、Host Provider ABI v2、および Stage 0 凍結ファイル（`specification/stage0-seed.json` の 33 ファイル）は変更しない。すべて Stage 2 専用の静的検査であり、実行時の表現・検査は増えない。

### 1. コールバック契約

クロージャの捕捉を許すかどうかは、それを受け取る**引数の宣言**だけで決める。呼び出し先の本体の推論結果は使わない。

| 引数の宣言 | 契約 | 渡したクロージャが外側のハンドルにできること |
| --- | --- | --- |
| `f: fn(..) -> T` | なし（脱出しうる） | 何もできない（`SHK-T013`） |
| `local f: fn(..) -> T` | 脱出せず同期に、0 回以上何回でも呼ばれる | 読み取り専用の借用 |
| `local once f: fn(..) -> T` | 脱出せず同期に、ちょうど 1 回呼ばれる | 借用と、1 回の消費 |

- `local` の意味は [ADR 0252](0252-local-borrows-and-zero-copy-views.md) のまま変えない。`local` 引数は、返却、構造体・`Cell`・配列への格納、`local` でない引数への受け渡し、タスクや `dyn` への受け渡しができない（`SHK-T016`、Core では `LocalEscape`）。したがって「呼び出しが戻った後に呼ばれない」ことは既存の検査だけで成り立ち、ここではそれを契約として読み替える。
- `once` は `local` の直後、引数名の直前でだけ意味を持つ文脈キーワードであり、`once` という名前の変数や引数（`local once: T`）はこれまでどおり書ける。`once` は同期の関数型の引数にだけ付けられる（`SHK-T016`）。
- **`local once` の実装側の義務**: 引数は、関数を抜けるすべての経路でちょうど 1 回呼ぶか、別の `local once` 引数へ直接渡さなければならない。2 回目の呼び出し、呼ばない経路（`?` と `return` による早期脱出を含む）、ループ内での呼び出し、値としての利用（束縛など）、呼び出し回数の分からない別のクロージャからの呼び出しは `SHK-T016` とする。この検査は次節の `linear` の解析をそのまま使う。
- `local once _` のように名前のない引数は、呼ぶことも渡すこともできないので宣言を拒否する（`SHK-T016`）。
- **消費する時点**: コールバックによる消費と、`local once` 引数の転送は、呼び出しの**すべての引数を評価し終えた時点**で起きるものとする。後ろの引数の `?`・`return`・`break` は、消費する前の状態で検査する。後ろの引数がその値を借用・読み取りすることはできるが、消費や代入はできない。
- トレイトとその実装は `once` の有無が一致しなければならない（`SHK-T016`）。
- 契約が効くのは、名前解決済みの同期関数・メソッドを**直接呼び**、引数の位置に**クロージャリテラル（または `use`）**を書いたときだけである。変数に束縛したクロージャ、`async fn` への引数、`async` クロージャ、`Task` の生成、`dyn` トレイトのメソッド、`extern "C"`、`@generator`、関数値の呼び出し、および `Console.capture`・`Op.handle`・`map` などの組み込み操作は対象外とし、捕捉を従来どおり拒否する。

### 2. `use <-` 内の借用と消費

`use p <- f(args)` の後続文は、`f` に渡すクロージャの本体として上の規則で検査する。

- **借用**: 直接同期の `local` 引数への転送と、コピー可能フィールドの読み取り。呼び出し元は所有権を保ち、`use` を含むブロックの後で消費できる（`linear` なら消費しなければならない）。
- **消費**: `local once` のときだけ許す。呼び出しが終わった時点で、呼び出し元の変数は消費済みになる。アフィン値も `linear` 値も同じ規則に従う。
- 同じ呼び出しの別の引数が、クロージャの借りている値を消費・変更することは、[ADR 0401](0401-affine-invariant-local-borrow-result-lint.md) の同一呼び出し競合として拒否する。
- クロージャの中で作った `linear` 値は、クロージャの中で消費しなければならない。クロージャ内の `return` と `?` はクロージャだけを抜ける。

Core では、`local` の関数値を**呼ぶこと**は脱出ではない。`compiler/verify.shiki` と `ir/seq.rs` の `local_escapes` は `call closure v` の `v` を脱出から除き、引数は従来どおり脱出とみなす。クロージャは捕捉したビューを返せるので、結果の型が借用を保持できるときは、結果を `v` からの借用として追跡する。

`local` 引数の捕捉は、値としての参照（`f`）だけでなく呼び出し（`fn() { f() }`）も数える。入れ子のクロージャでも同じで、そのようなクロージャは `local` の値と同じく脱出できない（`SHK-T016`）。Stage 0 はこれを見落とすが、凍結されているため変更しない。

**WIT の `resource` を持つ値の捕捉は拒否する**。クロージャの環境へ写すと、呼び出し元とクロージャの両方が所有者になり、二重に drop される。捕捉の所有権を Core へ渡す仕組みができるまで、消費でも借用でも `SHK-B001`（`closure that captures a value with a WIT resource`）とし、引数で渡すよう案内する。

あわせて Stage 2 の脱糖を Stage 0 に揃えた。引数のない `use x <- f`、`use x <- f(..)?`、およびコールバックの型が呼び出し元より狭い効果を要求する場合を受理する。

### 3. `linear struct` と `linear enum`

`linear` は `affine` のすべての規則（コピー不可、構築は定義モジュール内、コレクションと総称関数の型引数に使えない、など）に加えて、**値を必ず消費すること**を要求する。`invariant` と型引数も使える。

- **消費とみなすもの**: 別の所有者への移動（`local` でない引数、返却、`linear` の値・タプル・`Option`・`Result` への格納）と、分解（`let Tok { id } = t`、`match t { .. }`）。
- **終端の消費は分解だけである**。フィールドの読み取り `t.id` は消費しないので、`fn close(t: Tok) -> Int { t.id }` は `t` の未消費として拒否する。`let Tok { id } = t` と書く。
- **推移性**: `linear` 値を含む `affine struct`・`affine enum`・タプル・`Option`・`Result`・型引数の具体化は、それ自体が `linear` として扱われる。通常の `struct`・`enum` のフィールドには置けない（`linear struct` を使うよう案内する）。
- **捨てる操作は `SHK-T013`**: 使わないままのスコープ終了、`let _ = t`、値を捨てる文 `make();`、値を持ちうる `_` の腕とパターン（`Some(_)` など）、中身を捨てる `..`、一致しないときに値を失う `if let` と `let else`、未消費の `let mut` への代入、分岐や腕の一部だけでの消費、後続の被演算子が脱出しうる位置に置いた一時値、`local` 引数へ直接渡した一時値、`is_some` や `ok` のように中身を捨てうる組み込み操作。
- `Channel` で運ぶこと（受信されない伝言は捨てられる）、待たずに捨てうるタスクに渡すこと、トレイトオブジェクトに入れることはできない。`linear` 値を受け渡す `async fn` の呼び出しは、その場で `await` する。
- `linear` 型がトレイトの既定本体のメソッドを `self: Self` で継承して呼ぶときは、`Self` を `linear` として既定本体を検査し直す。既定本体が `self` を消費しなければ、呼び出し側で `SHK-T013` とする。別の既定本体から呼ばれるメソッドは、実装側で上書きされていても既定本体のほうを検査する。
- **トレイトの実装**: `impl[T] Gone for W[T]` のメソッドは、どの書き方で呼んでも（`w.gone()`、`Gone.gone(w)`、`T: Gone` の境界を通した呼び出し）、固有メソッドと同じく `T` を `linear`・アフィンとして本体を検査し直す。境界を通した呼び出しは、本体が実際に呼ぶメソッドだけを具体型の実装で検査する。メソッド自身の型引数は、実装が分からない場合（抽象型）も含めてコピー可能でなければならない。
- **`?.`**: 受信側を 1 回だけ評価し、`None` のときは引数を評価しないものとして検査する。受信側が `linear` を含むときは、`None` の経路で消費されないので拒否する。
- **消去される式**: `lemma` の呼び出しと、量化子か `ghost fn` で宣言した関数を含む `assert` は Core へ落とさない（[ADR 0089](0089-structural-induction-and-lemmas.md)）。判定は `resolve.erased` と `resolve.is_ghost` を検査と `lower` で共有する。その中では値を読めるが、`linear` の消費と `local once` の呼び出しは拒否し、`return`・`?`・`panic` は起きないものとする。
- `@derive` は、コピーできない型なので `SHK-T007` とする。

### 4. 脱出の種類ごとの厳密 1 回の追跡

`compiler/moves.shiki` は、ブロックを抜ける経路ごとに [ADR 0269](0269-unified-early-exits-cleanup-and-postconditions.md) の後始末を実際の実行順にたどり、`linear` の変数が各経路でちょうど 1 回消費されることを検査する。

| 脱出 | `defer` | `errdefer` |
| --- | --- | --- |
| ブロックの末尾・`return` で `Ok` または `Result` 以外の値 | 実行する | 実行しない |
| ブロックの末尾・`return` で `Err(..)` | 実行する | 実行する |
| `Result` を返す `?` の `Err` | 実行する | 実行する |
| `Option` を返す `?` の `None` | 実行する | 実行しない |
| `break`・`continue`・ループ本体の末尾 | 抜けるブロックのものを実行する | 実行しない |

- **`Err` の判定**: [ADR 0269](0269-unified-early-exits-cleanup-and-postconditions.md) のとおり、`Result` に限らず `Err` という名前のヴァリアントを持つ enum すべてを対象とする。`moves` と `lower` は同じ `resolve.failure` で判定する。書かれたヴァリアントが分からない値は、`Err` とそれ以外の両方の経路として扱う。
- **後始末からの脱出**: `linear` 型か `local once` を使うプログラムでは、`defer`・`errdefer` の本体から `return`・`?` で抜けることを `SHK-T013` で拒否する。脱出の種類と戻り値を途中で置き換え、残りの後始末を別の経路で実行するからである。後始末の中のループやクロージャだけを抜けることはできる。ほかのプログラムは従来どおり ADR 0269 に従う。
- 後始末は、登録済みのものだけを内側のブロックから、ブロック内では登録の逆順（LIFO）にたどる。ループ本体の後始末は反復ごとに 1 回とする。
- ループの外の `linear` 変数をループの中で消費する規則はアフィン値と同じで、`let mut` の変数へ反復ごとに代入し直す必要がある。`let mut` でない変数は、`return` で抜ける経路での消費も保守的に拒否する。
- `defer` で消費する `linear` 値は、スコープが終わるまで借用と読み取りができる。本体での消費は `defer` との二重消費になる。
- 末尾と `return` の式は `if`・`match`・ブロックの枝へ分け、`Ok(..)` と `Err(..)` を別の経路として扱う。
- 型引数 `T` の値を返すときは、`T` が `Result` に具体化されうるので、`Err` の経路もあるものとして扱う。
- `defer`・`errdefer` の本体の一部の経路だけでの消費は拒否する。後始末の中で `linear` 変数へ代入することもできない。

次の 2 つはどちらも受理する。

```shiki
linear struct Tx { id: Int }
fn begin(id: Int) -> Tx { Tx { id } }
fn finish(tx: Tx) -> Unit {
  let Tx { .. } = tx
}
fn rollback(tx: Tx) -> Unit {
  let Tx { .. } = tx
}
fn commit(tx: Tx) -> Int {
  let Tx { id } = tx;
  id
}
fn step(n: Int) -> Result[Int, String] { if n > 0 { Ok(n) } else { Err("step") } }

fn always() -> Result[Int, String] {
  let tx = begin(1)
  defer { finish(tx) }
  let _ = step(1)?
  let _ = step(2)?
  Ok(1)
}

fn transaction() -> Result[Int, String] {
  let tx = begin(2)
  errdefer { rollback(tx) }
  let _ = step(1)?
  Ok(commit(tx))
}

fn main() effects { Console } {
  println(always())
  println(transaction())
}
```

**`Result` を返す `commit` の注意**: `errdefer { rollback(tx) }` が有効な間は、`commit(tx)` が `Result` を返す場合、それをブロックの末尾に置くと拒否する。`commit` が `Err` を返すと、すでに `commit` へ渡した `tx` を `errdefer` がもう一度消費するからである。これは実行時に起きる二重消費であり、経路の近似による誤検出ではない。`commit` が `Result` でない値を返すなら `Ok(commit(tx))` または `commit(tx); Ok(1)` と書く。`commit` 自体が失敗しうるなら、`errdefer` を使わずに失敗した段階で明示的に `rollback(tx)` を呼ぶか、`commit` の前までを内側のブロックに入れる。

### 5. 対象外: キャンセルとトラップでの強制消費

v0.11 の初版では、**`async` タスクのキャンセルと実行時トラップ（`panic`、`SHK-R001` など）による脱出での消費は保証しない**。静的検査がたどるのは前節の表の脱出だけである。

- 有効な `defer` と `errdefer` は、これらの脱出でも [ADR 0269](0269-unified-early-exits-cleanup-and-postconditions.md) のとおり実行される。しかし、後始末を登録する前、または消費の途中で打ち切られた `linear` 値は、消費されないまま解放されうる。
- `panic(..)` のように値を返さない式の先は到達しない経路とみなし、未消費でも拒否しない。
- 外部資源の解放を、キャンセルやトラップの後にも必ず行う必要がある場合は、プロバイダ側の `Resource` の解放に頼る。強制消費の設計は後続の Issue とする。

### 6. Stage 0 との分離と増分検査

- Stage 0 の構文解析器は `linear` を知らない。ソースの空白置換で受理させることはせず、`requires_stage2` として分類する。Stage A（`stage2_detect.rs`）と Stage B（`stage2_req.shiki`）は同じ字句規則で次の 3 つを検出し、Stage 0 のみの構成では `SHK-B002` で停止する。
  - `linear type declaration`: `linear struct`・`linear enum`。
  - `local once callback`: `local once f: ...`。
  - `non-escaping callback borrow`: `local` コールバックを取る関数の呼び出しで、クロージャまたは `use` の後続が外側のハンドルに触れるもの。ハンドルの型・コールバックを取る関数・呼び出しが別のモジュールにある場合と、`f"{h.id}"` の中だけで触れる場合を含む。
- コールバック借用の検出は字句に基づく。`type Callback = fn() -> Int` のような別名、`if`・`match`・ブロックで初期化したハンドルを認識し、`let`・`for`・引数・パターンによる隠蔽をスコープごとに追う。型は推論しないため、名前の付け方によっては検出できない場合がある。そのときも Stage 0 の型検査がクロージャの捕捉を `SHK-T013` で拒否するので、誤って受理されることはない。
- 公開インターフェイスのハッシュ（`compiler/incremental.shiki`）は宣言の本文を含むため、`affine` から `linear` への変更と `local once` の付け外しは、利用側の再検査を引き起こす。
- Core IR では `linear` 型を `affine` と印を付けた ADT に落とす。Core の形式と検証器に新しい種類は加えない。

## 検討した代替案

- **呼び出し先の本体から回数を推論する**: 本体の変更で利用側が壊れ、モジュール境界と増分検査にも本体の情報が必要になるため採らない。
- **アフィン値の消費には「高々 1 回」の契約を別に設ける**: アフィン値は 0 回でも安全だが、2 種類の契約は利用者に区別を強いる。初版は `local once` に統一し、必要になれば緩める。
- **`linear` の値を実行時に追跡する**: 解放時の検査はヘッダーの拡張を必要とし、Runtime ABI v3 を変えるため採らない。

## 検証

- 規則ごとの正負の例: `crates/shiki-cli/tests/fixtures/phase17-linear.txt` を `crates/shiki-cli/tests/selfhost_phase17_linear.rs` が Stage 2 と Stage 0 の両方で検査する。受理するすべての例は Stage 0 のみの構成で `SHK-B002` になる。
- モジュール跨ぎ、f-string、キャッシュの無効化、Core の `affine` の印、および Core VM・Native Core・WasmGC・JS Core の出力一致（`frontend == "stage2"`、`actualRoute == "core"`、フォールバック 0 件）も同じテストで検証する。
- 単体テスト: `compiler/check.shiki`、`compiler/verify.shiki`、`compiler/stage2_req.shiki`、`crates/shiki-interpreter/tests/ir_seq.rs`、`crates/shiki-cli/src/stage2_detect.rs`。
- Stage 0 凍結検査（33/33）と仕様リンク検査。
