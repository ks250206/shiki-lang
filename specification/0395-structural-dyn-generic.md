# ADR 0395 — 構造的な閉じた `dyn Generic[Int]`（モジュール横断・既存 ABI 維持）

- **状態** 採択
- **日付** 2026-12-25
- **対象** [#724](https://github.com/ks250206/shiki-lang/issues/724)（Phase 17.2d、F4、親 Epic #717）。前提は [ADR 0391](0391-trait-orthogonalization.md)（#723）。Stage 2（`compiler/` の `ast`、`types`、`parser`、`resolve`、`infer`、`shapes`、`hir`、`lower`、`upcast`、`incremental`、`stage2_req`）と CLI 入口（`crates/shiki-cli/src/stage2_detect.rs`）。
- **更新する決定** [ADR 0322](0322-trait-object-supertrait-upcasting.md) の「Closed trait instances」（同じファイルのトレイトを字句で具体化する方式）、[ADR 0391](0391-trait-orthogonalization.md) の「影響」にある `dyn Holder[Int]` と `H: Holder[T]` の併用の制限、[ADR 0371](0371-wasm-static-codecs.md) の書き換えの一覧（1 番目がなくなる）。

## 背景

型引数を持つトレイトのオブジェクト `dyn Conv[Int]` は、名前解決の前に構文の書き換えで実現していた。`parser.shiki` が `dyn` に現れた引数の組ごとに `ShikiObjectInstance*` という名前のトレイトを生成し、元の宣言と `impl` を置き換えた。この方式には 3 つの限界があった。

1. 書き換えは 1 つのファイルしか見ない。別のモジュールのトレイトは `dyn m.Conv[Int]` と書けなかった。
2. 元のトレイトがなくなる。同じモジュールの制約 `H: Holder[T]` は、`dyn Holder[Int]` を足しただけで `SHK-T007` になった。
3. 生成した宣言は型引数の制約を失う。制約の検査を別に行い、診断の位置も書き換え前の本文へ戻す必要があった。

## 決定

### 1. 型の表現

- `types.TraitRef` は `{ name, args, send, sync }` とし、型引数を型として持つ。`dyn Conv[Int]` と `dyn Conv[String]` は別の型で、等しさは名前・引数・マーカーの組で決まる。トレイトの名前は、別名や選択した import を解決した後の名前である。
- 構文木では、`dyn` のトレイトと親トレイトを `TypeExpr` で持つ。`dyn m.X[A, B] + Send + Sync` と `trait Sub[T]: Base[T] + m.Other` を書ける。
- `parser.shiki` の字句による書き換え（`specialize_objects` と `ShikiObjectInstance*`）は廃止した。検査器が見る本文は、利用者が書いた本文である。

### 2. 検査

- **型引数の数** が宣言と違えば `SHK-T002` とする。
- **閉じた引数だけを認める。** 型パラメータ、パラメータの関連型（`dyn Get[Option[S.Item]]`）、開いた効果行を含む引数は、入れ子の中にあっても `SHK-T007` とし、制約 `X: Conv[T]` を案内する。判定は `types.closed` の 1 か所で行い、`shapes` も同じ判定を使う。例外はトレイトの宣言の中だけで、`Self` とそのトレイトの型引数は具体化が閉じるので書ける。メソッド自身の型引数と `Self.Item` は、既定の本体の中でも書けない。型パラメータを持つ型別名の右辺（`type H[T] = dyn Conv[T]`）も同じである。引数のない別名 `type IntConv = dyn Conv[Int]` は使える。
- **型引数の制約** は、`dyn` を書いたすべての位置で、書いた引数に対して検査する。親トレイトの制約も、引数を代入してから検査する。型引数のないトレイトも同じで、`trait Broken: Holder[No]` があれば `dyn Broken` を拒否する。親トレイトの引数に現れるオブジェクト（`trait Mid[T]: Get[dyn Holder[T]]`）は、代入した後の型で同じ検査をする。この連鎖が終わらなければ `SHK-B001` とする。別のモジュールで宣言したトレイトでも同じで、`trait Holder[T: Eq]` に対する `dyn m.Holder[No]` は `SHK-T007` になる。診断はトレイト名の位置を指す。
- **オブジェクト安全** の規則は ADR 0080・0322 のままとする。関連型、`self` 以外の `Self`、`self` のない関数、オブジェクト安全でない親トレイトを拒否する。型引数を持つトレイトでは、さらに次を `SHK-T007` とする。
  - メソッド自身の型引数（`fn id[U](self: Self, x: U) -> U`）。
  - 親トレイトの引数に現れる `Self`。
- **`Send` と `Sync`** は引数と独立している。型引数のないトレイトと同じく、値からの変換では値の型を調べ、オブジェクトどうしの変換では保証を減らすことだけができる。
- **上位トレイトへの変換** は、引数を代入した親トレイトの一覧から決める。`trait Sub[T]: Super[T] + Base` なら、`dyn Sub[Int]` は `dyn Super[Int]` と `dyn Base` に変換でき、`dyn Super[String]` には変換できない（`SHK-T001`）。
- **同じ親トレイトの 2 つの具体化**（`trait Both: Get[Int] + Get[String]`）を持つオブジェクトでは、`d.get()` を `SHK-T007` とし、`Get[Int].get(d)` を案内する。`Both` を制約に持つ型パラメータでも同じである。期待する型による選択（ADR 0161）は、本文に書いた制約どうしにだけ使う。構文解析は同じファイルの親トレイトを制約に展開するので、`ast.WhereBound.inherited` で本文の制約と区別し、`Both` が同じファイルにあっても別のモジュールにあっても結果を変えない。
- 自分自身を別の引数で親に持つトレイト（`trait A[T]: A[Array[T]]`、`trait P[T]: Q[(T, T)]` と `trait Q[T]: P[(T, T)]`）は `SHK-T007` とする。1 つのトレイトの親は 256 個まで、それぞれの大きさは型の名前 256 個までとし、超えたトレイトも `SHK-T007` とする。一覧を途中で切ることはない。
  - この検査は、親トレイトの一覧を使うどの処理よりも前に、全モジュールの宣言に対して行う。検査を通った宣言の一覧は必ず終わる。
  - 構文解析は、同じ上限を超えるトレイトの親を制約に展開しない。大きさは、型を文字列にする前に数える。
- 型別名の循環（`type Loop = dyn Get[(Int, Loop)]`）は、組・関数型・`dyn` の引数を通るものも `SHK-T002` とする。宣言の検査とは別に、`resolve.lower` も展開中の別名を覚え、同じ別名に戻るか深さ 64 を超えたら止まる。
- 型の先頭の `M.` は、`M` が import の別名ならモジュールを指す。別名が大文字で始まっても関連型とはみなさない。

### 3. 具体化ごとのトレイト ID

- `shapes.collect` が、プログラムに現れる閉じた `dyn` と、その親トレイトを集める。HIR では、宣言したトレイトの後に、具体化ごとのトレイトを `Conv[Int]` という名前で加える。
- Core IR の形は変えない。`Ty.Dyn(id, [])`、`Op.MakeDyn`、`Callee.Dyn` は、具体化したトレイトの ID を引数なしで持つ。`verify.shiki`、Native Core、WasmGC、JS Core からは、型引数のない普通のトレイトに見える。
- スロットの順番は、型引数のないトレイトと同じく宣言の順である。宣言したトレイトの ID は変わらない。
- スロットに入れる関数は、ADR 0391 の選択（`ImplId` と `impl` の型引数）から決める。`impl[T] Get[T] for Box[T]` のような実装も、別のモジュールの既定の実装も入れられる。
- 具体化が具体化を生み続ける場合（`trait A[T] { fn n(self: Self) -> dyn A[Array[T]] }`）は、1,024 個か、1 つの型の大きさ 256 を超えたところで `SHK-B001` とする。関数の具体化と同じく低下での検査なので、`shiki check` は報告しない。

### 4. 変換の中継

- オブジェクトどうしの変換は、ADR 0322 と同じく、元のオブジェクトを持つ構造体と転送する `impl` で行う。`impl m.Super[Int] for ...` のように、引数付きの名前を変換するモジュールから書ける形で生成する。
- 中継のコードは、既定の実装の写しより前に置く。後に置くと、構文解析が中継の `impl` を写しの 1 つとみなす。
- 効果は、宣言したモジュールで解決した名前を、変換するモジュールから書ける形にする（`m` の `Ask` は `lib.Ask`）。`async fn` は `async fn` のまま中継する。Core はその呼び出しを `SHK-B001` で拒否する。
- **具体化した後に現れる変換。** `fn erase[H: Get[Int]](x: H) -> dyn Get[Int] { x }` に `dyn Sub[Int]` を渡すと、オブジェクトどうしの変換が具体化の後に現れる。`lower` は、元のオブジェクトを 1 要素の配列に入れ、その配列を値として `MakeDyn` を作る。スロットに入れる関数（`mono.Target.Forward`）は、配列から取り出したオブジェクトのスロットを呼ぶ。同じスロットの関数は 1 つだけ作る。`verify.shiki` が `MakeDyn` に求める「具体的な値」の条件は変えない。

### 5. `requires_stage2` とキャッシュ

- 理由 `generic trait object (dyn Generic[...])` は変えない。`supertrait with type arguments`（`trait Sub[T]: Base[T]`）を加える。Stage 0 はどちらも構文解析で拒否するので、Stage A と Stage B の両方が字句で検出する。
- 型の表の符号に `dyn` の引数を加え、増分キャッシュの版を `v4` に上げる。古い表は読まずに検査し直す。

## 対象外

- 型引数を持つメソッドの動的呼び出し。型引数を持つトレイトのオブジェクトでは、上の規則で拒否する。型引数のないトレイトのメソッドは [ADR 0162](0162-trait-method-type-parameters-and-remaining-limits.md) のまま変えない。
- 型パラメータや、パラメータの関連型を含む `dyn Conv[T]`。
- `dyn` の `async fn` の Core での呼び出しと、`Display` を親に持つオブジェクトの文字列化。どちらも Core が型引数のないトレイトでも対応していない。`requires_stage2` のプログラムには渡す先がないので `SHK-B001` になる。

## 影響

- Runtime ABI v3（80 バイト）、Slot ABI v3、Provider ABI v1、Host Provider ABI v2、WasmGC の型付き vtable、JS Core のスロット番号、`verify.shiki`、`Cargo.lock`、Stage 0 の凍結ファイルは変更しない。
- `dyn Holder[Int]` と `H: Holder[T]` を同じモジュールで使える。`dyn Holder[Int]` の値を `H: Holder[T]` に渡すこともできる。
- 診断の型名は書いたとおりになる（`expected dyn m.Super[String], found dyn m.Conv[Int]`）。

## 検証

- `crates/shiki-cli/tests/selfhost_phase17_dyn_generic.rs`: モジュールをまたぐ `dyn`、同じモジュールでの制約との併用、上位トレイトへの変換、制約・マーカー・オブジェクト安全の拒否、Core のトレイトの一覧、`requires_stage2` の経路、ガイドの例、終わらない別名と親トレイト、型引数のない子トレイトの制約、別名の大文字と小文字、具体化の後の変換、効果と `async fn` の中継、親から来た具体化の曖昧さ、別のモジュールの変更によるキャッシュの無効化。受理する例は Core VM・Native Core・WasmGC・JS Core で同じ出力になり、経路の記録から Stage 0 への引き渡しがないことも確かめる。効果を持つメソッドのオブジェクトは JS Core が対応していないので、その例だけは 3 つの実行先で確かめる。
- `selfhost_phase17_traits.rs`、`selfhost_dyn_upcast.rs`、`selfhost_check.rs`、`selfhost_parser.rs`（Stage 0 との意図した差を 2 件追加）。
- `compiler/` の単体テスト: 型の符号と表示、閉じた型の判定（`types`）、引数の数・閉じた引数・親トレイト（`resolve`）、構文、展開しない親トレイト、別名の付いた型（`parser`）、中継の位置（`check`）、キャッシュ v4（`incremental`）、検出（`stage2_req` と `stage2_detect.rs`）。
- `python3 scripts/check_stage0_freeze.py`、`python3 scripts/check_spec_links.py`
