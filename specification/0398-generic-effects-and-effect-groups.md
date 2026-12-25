# ADR 0398 — ジェネリックエフェクトとエフェクトグループ

- **状態** 採択
- **日付** 2026-12-25
- **対象** [#730](https://github.com/ks250206/shiki-lang/issues/730)（親 Epic #717、依存 #719、[ADR 0389](0389-requires-stage2-routing-and-diagnostics.md) / #718、[ADR 0390](0390-stage2-versioned-query-api-and-bundle-effects.md) / #732、#734）。Stage 2 コンパイラ（`compiler/`）、Core IR と検証器・VM・ネイティブコード生成（`crates/shiki-interpreter/src/ir/`、`eval/numeric/core_ir.rs`、`native_codegen/`）、C ランタイム（`crates/shiki-rt/c/`）、JS Core、WasmGC、`Bundle::effects`。

## 背景

利用者定義のエフェクトは 1 つの操作しか持てず、型引数も取れなかった（[ADR 0280](0280-effect-handler-suspension-cleanup-and-stack-switching.md)）。値の読み書きのように組で意味を持つ操作は別々のエフェクトになり、ハンドラーも操作ごとに分かれるため、片方だけを差し替える誤りを型検査で防げない。また、よく一緒に使うエフェクトの列を何度も書く必要があった。

`Bundle::effects` は組み込みエフェクト以外の名前を捨てる。エフェクトの別名を展開せずに導入すると、`Network` を含む別名だけを宣言した依存パッケージが `shiki.lock`・SBOM・`shiki add` で純粋に見えてしまう。

## 決定

Runtime ABI v3（`sizeof(Header) == 80`）、Slot ABI v3、Provider ABI v1、Host Provider ABI v2、Stage 0 凍結ファイルは変更しない。構文は Stage 2 専用とする。

### 1. 構文

```text
effect Store[T] {                       // 操作の組。型引数は省略できる
  fn get() -> T
  fn put(v: T)
}
effect Ask[T](prompt: String) -> T      // 1 つの操作を持つジェネリックエフェクト
effect group Web = { Network, Store[Int] }   // 静的別名。型引数も取れる

Store[Int].get()                        // 操作を実行する
Store[Int].handle(body, { get: f, put: g })  // 組全体を 1 つのハンドラーで扱う
```

- エフェクトの型引数は常に書く。推論はしない。`_` は使えない。型引数に制約や `const` は付けられない。
- 組の操作は 1 つ以上である。組の操作もジェネリックな単一操作も、操作自身の型引数・エフェクト・契約・既定値・本体を持たず、同じ規則で拒否する。引数と戻り値には関数型も書け、関数型のエフェクトは戻り値の型の一部として読む。
- 別名は他の別名を含められるが、自分自身に戻る列は拒否する。`Async` は含められない。循環は、関数型のエフェクト行・型エイリアス・エフェクトの型引数を通る場合も含めて 1 回の走査で調べる（エフェクトだけの循環は `SHK-E001`、型エイリアスを通る循環は `SHK-T002`）。
- 別名の入れ子は、エフェクトグループも型エイリアスも宣言の順序によらず 64 段まで、1 つの別名の展開結果は 1,024 個・合計 65,536 文字までとし、超えた宣言を拒否する。展開結果は宣言ごとに 1 度だけ計算し、重複を除く。
- `{ get, put }` は `{ get: get, put: put }` の略記である。

### 2. 型検査と行

- 行変数は従来どおり 1 つに限る。別名は行を作る時点で構成要素へ展開し、型検査・Core・診断に別名は残らない。
- `Store[Int]` と `Store[String]` は別のエフェクトである。組の操作を 1 つでも実行すれば、組全体が行に入る。
- `Store[Int].handle(body, clauses)` の行は `(行(body) − Store[Int]) ∪ 行(clauses)` である。節は組の外で動くので、節が同じ組の操作を使うなら `Store[Int]` は呼び出し側の行に残る。外側にハンドラーがなければ、入口の検査が `SHK-E001` を報告する。
- 型引数の同一性は、モジュールの別名ではなく定義で決まる。`import m as M` のとき `M.Store[M.Wrap[Int]]` と `m.Store[m.Wrap[Int]]` は同じエフェクトである。存在しない型の名前は `SHK-N001` で拒否し、操作 ID を割り当てない。
- `Store[S.Item]` の関連型は、呼び出しの型引数が決まった時点で具体的な型に置き換えてから、行の包含・差・コールバックの検査に使う。関連型が決まらない行は拒否する。impl の本体で操作を実行するときは、`Self.Item` ではなくその型を書く。
- エフェクトだけに現れる型引数（`fn fire[T]() effects { Ping[T] }`）は、`fire[Int]` の明示、または期待される関数型の行から決める。関数値・メソッド・コールバックでも単相化まで保持し、決まらなければ `SHK-T003` とする。
- 節の欠落・重複・未知の名前は `SHK-E001` で拒否し、一部だけのハンドラーは認めない。
- 組とジェネリックエフェクトのハンドラーは同期に限る。`await` を付けたハンドラーと `async` の節は拒否する。

### 3. Core IR

- 単相化で現れた閉じたインスタンスごとに操作を連続して並べ、`Program.groups` に `Group { item, first, count }` を加える。グループ ID はその添字、操作 ID は `first..first + count` である。グループは昇順で重ならない。
- `HandleGroup(group, body, [(op, clause)])` を `Op` の末尾に加える。節は操作 ID の昇順で、過不足がない。
- 1 操作のジェネリックエフェクトはグループにせず、従来の `Handle` を使う。
- グループを持たないプログラムの Core のテキスト・JSON・バイナリは変わらない。バイナリではグループの節を入力の末尾に置き、空の節は拒否する。
- ハンドラーで扱える操作は、利用者が宣言した操作だけである。C の import（`$c.`）は、署名があっても組に入れられず、`Handle` でも扱えない。この条件は `ir.handleable`（Shiki）と `Operation::handleable`（Rust）の 1 か所ずつで定め、検証器とコード生成が共有する。
- 検証器は、宣言の範囲と順序（`InvalidGroup`）、未知のグループ（`UnknownGroup`）、組の一部だけの `Handle`（`PartialHandler`）、組の外または順序の違う節（`InvalidClause`）、重複（`DuplicateClause`）、欠落（`MissingClause`）、本体と全節の型、残りの行を検査する。Rust と Shiki の検証器は共通のコーパス `compiler/ir_corpus.shiki` で一致を確かめる。

### 4. 実行

どのターゲットもハンドラー 1 つにつき 1 フレームを積み、`op - first` を範囲検査して節を選ぶ。節の実行中はフレーム全体を隠すため、同じ組の別の操作も外側へ届く。節が戻るかトラップすると、`defer`・`errdefer` を実行する前に元へ戻す。

| ターゲット | フレーム |
| --- | --- |
| Core VM | `Binding { first, clause, rest }`。既存の `mask_distance` で隠す。`Cell` などのホスト操作を含む Core は VM が拒否し、同じ Core を JIT で実行する |
| Native Core | `GroupEvidence`（56 バイト）。`shiki_rt_effect` の動作 3 が積み、動作 1・2 は従来と共通 |
| JS Core | `$handleGroup` / `$performGroup`。文脈ごとの `state.$handlers` に積む |
| WasmGC | 節の構造体を 1 つ持つハンドラー項目。最初の操作 ID を鍵にする |

`GroupEvidence` は先頭に既存の `Evidence`（32 バイト）を置き、`handler == NULL` で区別する。スタック上だけの記録なので、`Context`・`Frame`・`Slot`・`Header` の配置と `SHIKI_RT_ABI_VERSION` は変わらない。グループのない関数のスタック記録も 32 バイトのままである。

### 5. `module-info` と `Bundle::effects`

- `declaredEffects` は別名を構成要素へ展開した結果を返す。別名は、同じ要求に含まれる他モジュールからの選択 import・修飾名・再公開もたどる。
- 要求には、マニフェストの依存の別名を `dependencies` として渡す。import の先頭が依存の別名なら、同名のモジュールがパッケージ内にあっても必ず依存先を指す。コンパイル時の解決（標準モジュール、依存、パッケージ内の順）と同じである。
- 次の項目は該当するときだけ現れるので、`schemaVersion` は 1 のままである。
  - `foreignEffects`：要求にないモジュールの名前（`module::Name`）。
  - `unresolvedEffects`：要求の中にあるはずだが説明できない名前。存在しない名前、公開されない別名の循環、展開の上限（64 段、作業量 100,000）を超えた名前を含む。
  - `ordinaryEffects`：公開している通常のエフェクト。利用側がハンドラーで扱うので、権限を必要としない。
  - `effectGroups`：公開している別名と再公開の展開結果。
- エフェクトの型引数の中にあるエフェクト行も、同じ要求に含まれる型エイリアスも含めて展開する。`effect group Hidden = { Store[fn() -> Int effects { Network }] }` は `Network` を含み、`effect group Loop = { Store[fn() -> Int effects { Loop }] }` は `unresolvedEffects` に残る。
- トレイトの既定メソッドは宣言したパッケージで本体が動くので、そのエフェクトを含める。本体のないメソッドは含めない。実装したパッケージと、それを呼ぶ関数の行に現れる。
- `shiki lock`・SBOM・`shiki add` の依存グラフは、全パッケージを読んだ後で `foreignEffects` を依存先の `effectGroups` から展開する。省くのは、依存先の `ordinaryEffects` にある名前と標準ライブラリの既知のエフェクトだけである。
- それ以外の名前は `unexpanded module::Name` として残す。依存先が手元にない場合、名前が存在しない場合、`ordinaryEffects` を返さない古い応答、Stage 0 だけのビルドも同じ扱いとし、純粋とは表示しない。
- `analysis` は、エフェクトを `m.Store[m.Wrap[Int]]` のようにソースの表記で返し、組の各操作に署名を付ける。

### 6. Stage 2 専用構文の検出

`stage2_detect.rs` と `compiler/stage2_req.shiki` は、`effect group`、`effect Name[`、`effect Name {`、`effects { ... [`、`Name[...].handle(`、名前付きの節を渡す `Name.handle(body, { get: ...` を検出する。Stage 0 だけのビルドは `SHK-B002` で終了する。`effect group(...)` は小文字の操作名として、従来どおり `SHK-E001` になる。

## 対象外

- 非同期のグループハンドラー、操作ごとの型引数、継続の保存と再開。
- 組み込みエフェクトの組への再編。

## 検証

- `crates/shiki-cli/tests/selfhost_phase17_effects.rs`：型検査の拒否例、単相化 ID、`module-info` と `Bundle::effects` の展開、4 ターゲットの一致、別モジュールの組、依存の別名と同名のモジュール、説明できない名前、組の変更によるキャッシュの無効化、Stage 0 のみの `SHK-B002`。
- `crates/shiki-cli/tests/selfhost_phase17_query_api.rs`：ビルドした Stage 2 が返す `analysis` の表記と操作の署名。
- `crates/shiki-cli/tests/selfhost_ir.rs`：2 つの検証器の一致。C の import を組に入れた Core の拒否を含む。
- `crates/shiki-rt/tests/hotpaths.c`：グループ記録の選択・隠蔽・復元と範囲外の操作。
