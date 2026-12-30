# ADR 0470 — トレイトのエフェクトパラメータ（`trait Handler[effect e]` と `dyn Handler[Database]`）

- **状態** 採択
- **日付** 2026-12-30
- **対象** [#1105](https://github.com/ks250206/shiki-lang/issues/1105)（v0.14.2 Wave 4）。Stage 2（`compiler/` の `ast`、`types`、`parser`、`resolve`、`infer`、`mono`、`shapes`、`lower`、`upcast`、`query`、`arguments`、`stage2_req`）と CLI 入口（`crates/shiki-cli/src/stage2_detect.rs`）。
- **前提** [ADR 0050](0050-effects.md)（効果行）、[ADR 0080](0080-dyn-trait.md)（`dyn`）、[ADR 0393](0393-trait-orthogonalization.md)（トレイトの直交化）、[ADR 0395](0395-structural-dyn-generic.md)（閉じた `dyn Generic[Int]`）、[ADR 0398](0398-generic-effects-and-effect-groups.md)（ジェネリックエフェクト）、[ADR 0411](0411-dyn-trait-async-methods-core.md)（`async` の `dyn` メソッド）。

## 背景

トレイトのメソッドは効果行を宣言に固定していた。ルーターのように利用者のハンドラーを受け取るライブラリは、次のどちらかを選ぶしかなかった。

- `async fn handle(...) effects { Async }` と書き、データベースを使うハンドラーを拒否する。
- `effects { Async, Database, Network, FileSystem, ... }` と書き、何も使わないハンドラーの呼び出し元にもすべての効果と権限を求める。

関数の引数なら `effects { | e }` で呼び出しごとに効果を決められる。トレイトと `dyn` にはその手段がなかった。

## 決定

### 1. 構文

```text
type_param   = ... | "effect" lower_ident
trait_arg    = type | nat | effect_row_arg | effect_label | lower_ident
effect_row_arg = "{" [ effect_label { "," effect_label } [ "|" lower_ident ] ] "}"
```

| 書き方 | 意味 |
| --- | --- |
| `trait Handler[effect e] { ... effects { Async \| e } }` | エフェクトパラメータの宣言。`effects { e }` は `effects { \| e }` と同じ |
| `trait Service[Req, Res, effect e]` | 型引数との併用。トレイトでは `effect e` を最後に置く |
| `impl Handler[Database] for App` | 1 つのエフェクト。`Handler[{ Database }]` と同じ |
| `impl Handler[Database, Clock] for App` | 複数のエフェクト。`Handler[{ Database, Clock }]` と同じ。順序と重複は意味を持たない |
| `impl Handler for App` | エフェクトなし。`Handler[{}]` と同じ |
| `dyn Handler[Database]`、`H: Handler[Database]`、`trait Admin[effect e]: Handler[e]` | どの位置でも同じ規則で書く |
| `fn dispatch[effect e, H: Handler[e]](h: H) effects { Async \| e }` | 関数のエフェクトパラメータ。位置は自由 |

- `effect` は `[` か `,` の直後で名前が続くときだけの文脈依存の語で、予約語ではない。
- エフェクトの名前も小文字で始められる。宣言か import した名前は `effects { tick }` で従来どおりエフェクトを
  表す。トレイトの引数に単独で書いた小文字の名前はエフェクトパラメータなので、波括弧を付けて
  `Handler[{ tick }]` と書く。
- エフェクトパラメータの名前は小文字で始める。エフェクトの名前と区別でき、`Handler[e]` と `Handler[Database]` を読み分けられる。
- 1 つの宣言に 1 つだけ書ける。1 つで任意個のエフェクトを表せるので、2 つ以上あると `Handler[A, B]` の分け方が決まらない。
- 上限（`effect e: ...`）は書けない。
- 宣言できるのはトレイトと関数（固有メソッドを含む）である。構造体・列挙型・型別名・`newtype` と、トレイトのメソッド自身の型引数には書けない。違反は `SHK-E001` とする。
- 波括弧の引数を書けるのは、トレイトのエフェクトパラメータの位置だけである。`Array[{ Database }]` や `Page[{ Database }, Clock]` の 1 つ目は `SHK-E001` とする。宣言していない小文字の名前（`Handler[bogus, e]`）と知らないエフェクトは、使われない制約の中でも `SHK-E001` とする。
- 型引数の一覧と同じく、`trait Handler[effect e,]` の末尾のコンマを認める。
- エフェクト引数に書けるのは、組み込みのエフェクト、利用者の操作、`Store[Int]` のようなジェネリックエフェクト、エフェクトグループ、別モジュールのエフェクト（`web.Db`）である。
- **`Async` は引数に書けない**（`SHK-E001`）。`async fn` は宣言で `Async` を持ち、同期メソッドは待機できないからである。

**省略と `impl[effect e]`。** 引数を省くと、`impl`・`dyn`・制約・親トレイトのどこでもエフェクトなし（`{}`）になる。推論はしない。`impl[effect e] Handler[e] for App` は `SHK-E001` とする。`e` は受け取り側の型に現れず、呼び出しから決まらない。エフェクトのない `impl Handler for App` が、次の節の規則でその用途を満たす。

### 2. 検査

- **実装**は、宣言した行にエフェクト引数を代入した行と比べる。少ないエフェクトは受け入れる。`impl Handler[Database]` のメソッドが `FileSystem` を使えば `SHK-E001` とする。エフェクトパラメータのないトレイトの同じ違反は、これまでどおり `SHK-T007` である。
- **動的呼び出し**は、宣言した行に `dyn` の引数を代入した行を呼び出し元に求める。`h: dyn Handler[Database]` の `await h.handle(ctx)` には `Async` と `Database` が要る。`{ Async, Console }` しか宣言しない呼び出し元は `SHK-E001` になる。実体が純粋な実装でも変わらない。
- **静的な制約**は、`H: Handler[Database]` なら書いた行を、`[effect e, H: Handler[e]]` なら `H` の実装が宣言した行を求める。
- **`e` は合併である。** 関数の `e` は、制約とコールバック引数のすべてが必要とするエフェクトの和集合になる。`| e` の規則と同じである。`d(DbApp {}, Health {})` の `e` は `{ Database }` になる。引数から決まらない呼び出しは、関数が `e` を実行しなくても `SHK-T003` とする。関数の型引数を角括弧で書くときは、エフェクトパラメータを数えない（`dispatch[dyn Handler[Database]](...)`）。
- **`e` は呼び出しごとに 1 つで、最後に決まった値がすべての引数に効く。** 後の引数や制約が `e` を増やしたら、それより前の引数、制約、関連型の等式をその値でもう一度検査する。`fn ho[effect e](run: fn(fn() -> String effects { e }) -> String, f: fn() -> String effects { e })` に、純粋なコールバックしか受け取れない `run` と `Database` を使う `f` を渡すと `SHK-E001` になる。型を書かないクロージャの引数も、検査した時点より `e` が増えれば拒否する。別の呼び出しが `e` を増やすことはない。
- 既定値のある引数（ADR 0319）も使える。`g: fn() -> String effects { e } = fn() effects { e } { "g" }` の既定値は、呼び出しの `e` を受け取る。省いた引数は `e` を決めないので、`g` しかない関数を `cb()` と呼ぶと `SHK-T003` になる。
- 制約 `X: Service[Int, String, e]` は、エフェクト以外の型引数が合う実装だけを見て `e` を決める。`Service[String, Int, Tell]` も実装する型を渡してよい。
- **1 つの型は、1 つのトレイトをエフェクト引数の違いだけで 2 回実装できない**（`SHK-T007`）。同じ呼び出しに 2 つの本体が対応するからである。`Page[Int, Clock]` と `Page[String, Clock]` は型引数が違うので両方書ける。
- `dyn Handler[e]` は、ADR 0395 の閉じた引数の規則のとおり、トレイトの宣言の外では `SHK-T007` とする。関数では制約 `H: Handler[e]` を使い、`H = dyn Handler[Database]` を渡す。

### 3. 少ないエフェクトの実装を使える条件

`Handler[have]` の実装やオブジェクトは、`have ⊆ need` なら `Handler[need]` として使える。純粋なハンドラーは `dyn Handler[Database]` に変換でき、`H: Handler[Database]` を満たし、`dyn Handler[Database]` は `dyn Handler[Database, Clock]` になる。逆向きの変換は拒否する。

この規則は、トレイトが `e` を**メソッドが実行するエフェクト**としてだけ使う場合に限る（共変）。具体的には、`e` が現れる場所が次だけのときである。

1. メソッド自身の効果行の末尾。
2. 同じ条件を満たす親トレイトの、エフェクト引数そのもの。

`e` がメソッドの引数・戻り値・制約（`U: Boxed[Item = fn() -> String effects { e }]` のような関連型の等式を含む）、ジェネリックエフェクトの型引数に現れるトレイトは不変とし、エフェクトが等しいときだけ使える。

```text
trait Middleware[effect e] {
  async fn around(self: Self, next: dyn Handler[e]) -> Response effects { Async | e }
}
```

`Middleware` の純粋な実装は、純粋な `next` しか受け取れない。これを `dyn Middleware[Database]` として使えると、`Database` を使う `next` を渡せてしまう。

### 4. 表現

- エフェクト引数は型引数の 1 つとして持つ。値は、結果の型が内部の名前 `@effects` である関数型の行で表す。行の中の `e` は、内部のラベル `@row` に型引数を付けたものである。代入すると具体的なラベルに展開される。このため、トレイトの等しさ、`impl` の選択、`dyn` の ID、上位トレイトへの変換、単相化、増分キャッシュは、型引数の仕組みをそのまま使う。これらの名前は利用者の構文では書けない。
- 省略と略記は、モジュールを読み込むときに 1 か所（`resolve.with_effect_arguments`）で `{ ... }` の形へそろえる。以後の処理は 1 つの形だけを見る。
- **既定の本体**は、型引数に制約を持つトレイトと同じく、写しを作らず 1 回だけ検査する。`e` は本体の中で開いたままである。
- **vtable の形、Core IR、Runtime ABI は変えない。** `dyn Handler[Database]` は `Handler[Database]` という名前の、型引数のないトレイトとして Core に届く。スロットには、宣言より少ないエフェクトの関数も入る。`verify.shiki` はこれを以前から認めている。
- 関数の具体化は、エフェクト引数が違えば別になる。Core の関数は自分の行を持つためである。
- コールバック引数の型は、どれも同じ `e` を持つ。本体が `[f, g]` のように混ぜても、一方を返してもよい。エフェクトの少ない関数を渡す箇所は、検査器が `dyn` への変換と同じ表（`coercions`）に記録し、lower がその関数を呼ぶクロージャで包む（`mono.Target.Widen`）。包むと割り当てが 1 回増えるので、`@no_alloc` はこれを報告する。`dyn Mw[Ask]` のメソッドや行を固定した引数へ純粋なコールバックを渡す呼び出しも、これで動く。以前は `SHK-B006` になっていた。

### 5. Stage 0 の境界

この構文は Stage 2 専用である。理由の名前は `effect parameter` とし、Stage A（`stage2_detect.rs`）と Stage B（`stage2_req.shiki`）が、`[` か `,` の直後の `effect 名前` で検出する。Stage 0 だけの開発ビルドは、どのコマンドでも `SHK-B002` で配布版の CLI を案内し、何も実行しない。凍結した Stage 0 のファイルは変更していない。`host_source.rs` の書き換えでは対応できない。意味が検査器の効果行にあり、Stage 0 の構文へ移す先がないからである。

`check`、`run`、`build`、`test`、`lint`、`doc`、`fmt`、LSP は Stage 2 で動く。`fmt` は `effect e` と `{ Database, Clock }` の空白をそろえ、もう一度実行しても変わらない。利用者が書いた形（`Handler[Database]` か `Handler[{ Database }]` か）は保つ。

`compiler/*.shiki` は Stage 0 で読むので、この構文を使わない。

## 対象外

- 構造体と列挙型のエフェクトパラメータ。`struct Route[H] { handler: H }` に `H = dyn Handler[Database]` を渡せる。
- トレイトのメソッド自身のエフェクトパラメータ。コールバックを受け取るメソッドには `effects { | e }` がある。
- 関数の中の `dyn Handler[e]`。
- エフェクトパラメータを持つ関数を、コールバックとして値のまま渡すこと。値に型引数を付けることもできない（`SHK-T002`）。`fn() effects { Database } { dispatch(app) }` のようにクロージャで包む。
- `Array[fn() -> T effects { e }]` のように `e` を型の内側に持つ引数の型から、先に決まった `e` を増やすこと。そのような引数は、エフェクトの少ないコールバックより前に置く。後に置くと `SHK-E001` になる。
- 式の中のエフェクト引数。`Run[Database].run(x)` とは書けない。型引数のない `Run.run(x)` か `x.run()` を使う。
- 次の制限は以前からあり、この ADR では変えない。JS Core と WasmGC Core は `Database` エフェクトを扱わない。Stage 2 専用のプログラムでは、タスクを囲む利用者定義のハンドラー（`await Op.handle(task, f)`）が `SHK-B001` になる。

## 検証

- `crates/shiki-cli/tests/selfhost_phase17_trait_effects.rs`: ルーターの例をインタープリターと Native では `Database`、4 つの実行先すべてでは `Clock` で実行する。同期メソッド、ミドルウェア、複数の引数、既定の本体、親トレイト、ジェネリックエフェクトとグループ、別モジュールの宣言、後から増えた `e` で成り立たなくなる引数・制約・関連型の拒否、`fmt`・`lint`・`doc`・`test`・`build`、拒否する形の診断、Stage 0 だけの案内も含む。
- `crates/shiki-cli/tests/selfhost_lsp_stage2.rs`: 診断、ホバー、定義への移動。
- `compiler/stage2_req.shiki` と `stage2_detect.rs`: Stage A と Stage B の検出が一致する。
- Stage 2 の Core インスタンス数と、Stage 0 → 3 の一致は、Wave 4 の統合 PR で確認する。この変更は Stage 2 までのビルドで 6,902（上限 7,000）を確認した。
