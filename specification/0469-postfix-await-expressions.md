# ADR 0469 — 後置の `.await` を式全体に広げる

- **状態** 採択
- **日付** 2026-12-30
- **対象** [#1109](https://github.com/ks250206/shiki-lang/issues/1109)。[ADR 0193](0193-chains-await-let-chains-and-alias-shadowing.md) の「後置の `.await` は導入しない」を改め、[ADR 0321](0321-reassignment-method-sugar-and-effect-transparent-dbg.md) が `.=` の右辺に限って認めた `.await` を、式を書けるすべての場所に広げる。

## 背景

前置の `await` は最初の後置 `?` の手前までを待つ（ADR 0193）。`?` の後に非同期の呼び出しが続くと、`await (make(1)?).go()?` のように括弧が要り、段が増えるほど入れ子が深くなる。前置の範囲を広げると、今動いている `await fetch(1)?.get()` の意味が変わる。

ADR 0321 の `.=` では、同じ問題を後置の `.await` で解決した。`.=` の外では構文エラー（`SHK-P001`）なので、認めても既存のプログラムの意味は変わらない。

## 決定

### 1. 構文と優先順位

`e.await` は、`.await` の直前までの後置の連なり `e` を待つ。結合の強さは、呼び出し、メンバー、添字、`?` と同じである。

```shiki
let n = make(1)?.go().await?
let m = fetch(1).await?.go().await?
let k = fetch(1)
  .await?
  .go()
  .await?
```

- 後に `?`、フィールド、メソッド、添字を続けられる（`e.await?`、`e.await.n`、`e.await.go()`、`e.await[0]`）。
- 単項演算子より強い。`-f().await` は `-(f().await)`、`!f().await` は `!(f().await)`。
- `x |> f.await` は `(x |> f).await` と読む。`x |> f?` と同じ規則である。
- 行頭の `.await` は、ほかの行頭の `.` と同じく前の行の式を続ける。
- `.await` は引数を取らない。`e.await()` は `SHK-P001`。
- 前置の `await` の範囲と意味は変えない。`await f()?.g().await` は `((await f())?.g()).await` と読む。

### 2. 検査と実行

`e.await` は前置と同じ構文木（`Unary await`）になる。`Async` 効果、非同期関数の中であること、対象が非同期の直接の呼び出しであることの検査（`SHK-E002`）と、すべてのバックエンドの処理は前置と共通である。引数を並べ替える名前付き引数の呼び出しも、両方の形で同じ順に評価する。

### 3. 前置と後置を重ねたとき

`await e.await` と `(await e).await` は、同じ値を 2 度待つので `SHK-E002` とし、専用の文を出す。

```text
error[SHK-E002]: cannot combine prefix 'await' with postfix '.await'; use either 'await e' or 'e.await'
```

`await f().await.g()` は、`f` の結果のメソッド `g` を待つので正しい。

### 4. 凍結した Stage 0

Stage 0 のパーサーと検査器は変更しない（[ADR 0310](0310-stage2-primary-pipeline-and-frozen-stage0-seed.md)）。`crates/shiki-cli/src/host_source.rs` が、字句の列から後置の連なりの先頭を求め、前置の形に書き換える。`f().await` は `(await f())` に、連なりに `?` があれば `(await (…))` にする。`else if` の後の連なりは、後置の `?` やメソッドと同じく内側の `if` だけに掛かるので、`else { … }` の中に入れる。書いた範囲は `Origin` に記録し、診断と呼び出し履歴は元の位置を指す。文字列とコメントの中は書き換えない。3 の診断は、書き換える前に同じ字句の列から出す。

実行できる範囲は、書き換えた後の前置の形と同じになる。Stage 0 の `wasm-gc` バックエンドが受け付ける非同期の本体は、`let a = f().await` や `println(f().await)` のような形に限られ、ほかは前置でも `SHK-B001` になる。既定の Stage 2 にはこの制限がない。

### 5. `shiki fmt`

前置と後置を互いに変換しない。書かれた形を保ち、`.await` の後の `[` はメンバーと同じく詰める。

### 6. 入れ子の前置を案内する lint

`SHK-W013`（`nested_await`）は、前置の `await` の対象が、`?` か別の前置の `await` のためだけに要る括弧で始まるときに警告し、後置の書き方を示す。

```text
warning[SHK-W013]: nested prefix await needs parentheses; write f().await?.g().await instead
```

対象は `await (await f()?).g()?` や `await (make(1)?).go()` のような形で、`await f()?` や `await (a ?? b).g()` には出さない。`shiki lint --fix` は `await` と括弧を取り除いて `.await` を加える。検出は [ADR 0401](0401-affine-invariant-local-borrow-result-lint.md) と [ADR 0407](0407-lint-and-doc-stage2.md) に従って Stage 2 だけが行い、`// shiki-allow` と `[lint]` はほかの規則と同じに働く。

## 採らなかった案

- **前置の `await` を式全体に掛ける** 既存のプログラムの意味が変わる。
- **後置だけに統一する** 既存のプログラムがすべて警告か書き換えの対象になる。1 回だけ待つ式では前置も読みやすい。
- **`e.await` を専用の構文木にする** 検査、解析、バックエンドのすべてに同じ処理が要る。前置と後置の区別が要るのは構文解析器と整形器だけである。
