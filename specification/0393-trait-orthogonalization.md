# ADR 0393 — トレイト直交化（トレイト・メソッド型引数の制約、構造化 impl ID、型引数ごとの実装）

- **状態** 採択
- **日付** 2026-12-25
- **対象** [#723](https://github.com/ks250206/shiki-lang/issues/723)（Phase 17.2c、F1〜F3、親 Epic #717）。前提は [ADR 0389](0389-requires-stage2-routing-and-diagnostics.md)（#718）と Phase 17.1b の構造化した内部表現（#719）。Stage 2（`compiler/` の `ast`、`types`、`parser`、`resolve`、`infer`、`hir`、`mono`、`lower`、`local`、`incremental`、`stage2_req`、`cli`）と CLI 入口（`crates/shiki-cli/src/stage2_detect.rs`）。
- **更新する決定** [ADR 0161](0161-generic-traits.md) の「トレイトの型引数に制約を書けない」、[ADR 0162](0162-trait-method-type-parameters-and-remaining-limits.md) の「トレイトのメソッドの型引数に制約を書けない」と「1 つの具体化に対する実装を拒否する」、[ADR 0174](0174-traits-for-built-in-types.md) の孤児規則（型引数の扱いを追加）。

## 背景

総称型とトレイトの組み合わせに 3 つの穴があった。

1. トレイトの型引数（`trait Holder[T: Eq]`）とトレイトのメソッドの型引数（`fn map[U: Clone]`）に制約を書けず、トレイトの外の総称関数へ書き分ける必要があった。
2. `impl Display for Box[Int]` のように、総称型の 1 つの具体化へトレイトを実装できなかった。
3. 処理系の内部では実装を「型の名前とトレイトの名前」で引いていた。`Box[Int]` と `Box[String]` はどちらも `Box` になり、2 の実装を許しても検査器・単相化・低下が別々に選び直して食い違う。

Stage 0 は凍結しているので（[ADR 0310](0310-stage2-primary-pipeline-and-frozen-stage0-seed.md)）、新しい形は Stage 2 だけが受け付け、Stage 0 へ黙って渡してはならない。

## 決定

### 1. F1: トレイトとメソッドの型引数の制約

- トレイトの型引数とトレイトのメソッドの型引数に、`+` で並べた制約と、型引数を持つトレイトの制約（`U: Conv[T]`）を書ける。
- **既定の実装**は、宣言した制約のもとで 1 回検査する。制約が与えない操作は、どの実装も使わなくても `SHK-T001`／`SHK-N001` とする。
- **宣言と実装の照合**: 実装のメソッドは、トレイトが宣言した制約から導けない制約を要求できない（`SHK-T007`）。弱い制約での実装は認める。その場合も、呼び出し側が満たすべきものはトレイトの制約である。
- **トレイトの型引数の制約**は、トレイトに型引数を渡す `impl Holder[X] for P`、制約 `H: Holder[X]`、型 `dyn Holder[X]` で検査する。`dyn` は値を作らない宣言（引数・結果・フィールドの型）でも検査し、親トレイトの制約も含める。`X` 自身が型パラメータなら、その宣言に同じ制約が要る。
- **呼び出しの義務**: 型推論が終わってから、メソッドの型引数が制約を満たすかを検査する。義務は選んだ実装の書き方ではなく、トレイトの宣言から作る。直接の呼び出し `x.m(y)`、制約を通した呼び出し、`Trait.m(x, y)`、`Trait[Args].m(x, y)`、関連関数のどれでも同じである。実装が制約を弱めていても、呼び出し側の義務は減らない。
- `impl` の型引数に付ける、型引数を持つトレイトの制約（`impl[T: Conv[Int]]`）は従来どおり関数だけに限る（[ADR 0149](0149-trait-associated-functions-and-bound-equalities.md)）。

### 2. F2: 構造化した実装の表と `ImplId`

- 実装を `(トレイト, トレイトの型引数, 受け手の型パターン)` で表す。識別子は `ImplId { home, index }`（宣言したモジュールと、その中での順番）で、同じ入力なら常に同じ値になる。型の名前は候補を絞る索引にだけ使う。
- 検査器は、型パターンと値の型を一方向に照合して実装を 1 つ選び、`ImplId` と、その `impl` の型引数の値を**選択**として式の位置に記録する。型が制約だけから分かる位置では `ImplId` を空にし、単相化で受け手が閉じてから同じ照合で決める。整合性規則により、候補は 1 つしかない。
- **明示した具体化**: `Pick[Int].code(x)` は、まずトレイトの型引数を照合して実装を絞り、残った 1 つの本体か、その実装が継承する既定の実装を呼ぶ。`Pick[String]` だけが `code` を上書きしていても、`Pick[Int].code(x)` は既定の実装を呼ぶ。合う実装がなければ `SHK-T007` とする。型引数を書かない `x.code()` と `Pick.code(x)` は、候補が複数なら、どれも既定の実装であっても `SHK-T007` とする。
- **選んだ実装の制約**: 実装を選ぶ使い方は、すべてその `impl` の制約も満たさなければならない。固有の本体、継承した既定の実装、修飾した呼び出し、演算子（`<` と単項の `-` を含む）、`From`／`TryFrom` による変換（`?` を含む）、並べ替えのキーが同じ検査を通る。`impl[A: Mark] Tag[Int] for Pair[Int, A]` は、`A` が `Mark` を持たない値には使えない。
- 値の文字列化（`println(x)`、`format`、`x.to_string()`）はどの型にも使えるため、`Display` の制約を満たさない型には組み込みの表示を使う。総称関数の中で表示しても結果は同じである。補間 `f"{x}"` は `Display` を要求するので拒否する。
- HIR は選択と実装の表を持つ。単相化と低下は選択をそのまま使い、名前から選び直さない。`infer.trait_owner` と `mono` の名前での再検索は廃止した。
- 増分キャッシュは選択も保存する。形式が変わるため版を `v3` に上げ、古い表と、存在しない `ImplId` を持つ表は読まずに検査し直す。
- 既定の実装の関数は、受け手に加えてトレイトの型引数も型引数として受け取る。1 つの本体を、別のモジュールの実装を含むどの実装からも使える。

### 3. F3: 型引数ごとの実装と整合性

- 受け手に任意の型パターンを書ける。`Box[Int]`、`Pair[Int, A]`、`Pair[A, A]`、`Box[Array[T]]`、`Array[Int]`、`(Int, String)` など。宣言した型引数は、すべて受け手に現れなければならない。
- **重なりは単一化で判定し、すべて拒否する。** 2 つの実装の型引数を別々の名前にして、トレイトの型引数と受け手がともに単一化できれば `SHK-T007` とする。パッケージ全体を対象にし、宣言の順、モジュール、制約には左右されない。
  - `impl[T] Tag for Box[T]` と `impl Tag for Box[Int]`、`Pair[A, Int]` と `Pair[String, B]` は拒否する。
  - `Pair[A, Int]` と `Pair[B, String]`、`Conv[Int]` と `Conv[String]` は共存できる。
  - 演算子のトレイトで右辺の型を省いた `impl Add for Box[Int]` は `Add[Box[Int]]` と同じ実装である。両方を書けば、どちらの順でも拒否する。
  - `@derive` が作る実装も数える。`@derive(Eq)` と手書きの `impl Eq` は、受け手が重なれば拒否する。
- **より具体的な実装を優先する規則は設けない。** 優先を認めると、依存先に実装を追加しただけで既存の呼び出しの意味が変わる。また、総称関数の中と外で違う実装を選びうる。`[T: Eq]` のような制約で重なりを否定することもしない。別のモジュールが後から `Eq` を実装できるからである。
- **孤児規則**: トレイトか受け手の型を宣言したモジュールにだけ実装を書ける。具体化した受け手では、型引数に現れる型の宣言も数える。他のモジュールの `Tag` と `Box` に対し、`impl Tag for Box[Local]` は認め、`impl Tag for Box[Int]` は拒否する。トレイトの型引数だけに自分の型があっても認めない。
- 受け手は型そのものの名前で書く。別名（`type IB = Box[Int]`）への実装は、Stage 0 と同じ理由で `SHK-T007` とする。
- **親トレイト**: `impl Child for T` は、`T` に合う `Parent` の実装があるだけでなく、その実装の制約が `Child` の実装の制約から証明できなければならない。`impl[T: Mark] Parent for Box[T]` に対し、`impl Child for Box[No]` と `impl[T] Child for Box[T]` は拒否し、`impl[T: Mark] Child for Box[T]` は認める。
- 既定の実装の `self` は具体化した受け手の型を持つ。親トレイトの検査、関連型、`dyn`、関連関数（`Box[Int].make()`）、演算子、`From`、`Display` も同じ照合を使う。
- 既定の実装と包括実装は、型をトレイトだけで知る（[ADR 0160](0160-same-named-trait-methods.md)）。型が同名の固有のメソッドを持っていても、`self.item()` はトレイトのメソッドを呼ぶ。

### 4. `requires_stage2` と fail-closed

次の 3 つを `requires_stage2` の理由に加える。

| 理由 | 形 |
| --- | --- |
| `specialized trait impl` | 受け手の型引数が、宣言した型引数を順に並べたものでない `impl Trait for T[...]` |
| `bounded trait type parameter` | `trait Holder[T: Eq]` |
| `bounded trait method type parameter` | `trait` か `impl Trait for T` の `fn map[U: Clone]` |

- Stage 0 はどの形も構文解析で拒否するので、Stage A（`stage2_detect.rs`）と Stage B（`stage2_req.shiki`）の両方が字句で検出する。Stage B は、マクロ展開後の構文木も検査する。Stage 0 が受け付けるソースがこの判定に当たらないことを、リポジトリの全 `.shiki` ファイルで検査する。
- 通常の Edition 2026 のトレイトと `impl` は、経路も実行結果も変わらない。
- 関連関数、`Trait.method(x)`、型引数を持つメソッドの呼び出しは、WasmGC と JS Core では既定で低下せず、Stage 0 のバックエンドに任せている。`requires_stage2` のプログラムには渡す先がないので、これらの出力先でも低下する。

### 5. あわせて直した不具合

どれも #723 の前からあり、新しい形を全出力先で動かすのに必要だった。

- `local` の検査（[ADR 0389](0389-requires-stage2-routing-and-diagnostics.md)）が処理系の prelude も対象にし、`xs.view(0, 2).contains(2)` のような通常のプログラムを `SHK-T016` で拒否していた。prelude は対象から外す。
- JS Core が利用者の `Display` を使わず、構造体をフィールドのまま表示していた。
- 既定の実装の写しが、もとの `impl` をバイト位置で指していた。`dyn Trait[...]` の書き換えで位置がずれると、写しが別の `impl` に付いた。`impl` の順番で指すように変える。

## 影響

- Runtime ABI v3（80 バイト）、Slot ABI v3、Provider ABI v1、Host Provider ABI v2、`Cargo.lock`、Stage 0 の凍結ファイルは変更しない。
- `dyn Holder[Int]` を使うモジュールでは、`dyn` に現れたトレイトを具体化ごとのトレイトへ書き換える従来の方式が残る。同じモジュールで、そのトレイトを型引数のまま使う制約（`H: Holder[T]`）と併用すると `SHK-T007` になる。（[ADR 0395](0395-structural-dyn-generic.md) でこの方式と制限をなくした。）
- 型引数に依存する型（`T.Item`）は借用を持ちうるものとして `local` の検査で扱う。`local x: T.Item` をそのまま返す関数は `SHK-T016` になる。
- `sort_by_key`、`min_by_key`、`binary_search`、`top_k` などのキーに `Ord` を要求する。Stage 0 は以前から要求しており、Stage 2 だけが検査を欠いていた。
- `shiki fmt` は Stage 0 の構文解析を使うため、ほかの Phase 17 の構文と同じく F1 の構文をまだ整形できない。

## 検証

- `crates/shiki-cli/tests/selfhost_phase17_traits.rs`: F1〜F3 の受理と拒否、整合性、孤児規則、モジュールをまたぐ実装とキャッシュ、`requires_stage2` の経路、ガイドの例。受理する例は Core VM・Native Core・WasmGC・JS Core で同じ出力になる。
- `compiler/` の単体テスト: 型パターンの照合と重なり（`types`）、整合性・孤児規則・制約の照合（`resolve`）、キャッシュ v3（`incremental`）、検出（`stage2_req` と `stage2_detect.rs` で同じ例）。
- `python3 scripts/check_stage0_freeze.py`、`python3 scripts/check_spec_links.py`
