# ADR 0367 — 共通の Core lowering と Native 専用機能の境界、Wasm の所有権

- **状態** 採択
- **日付** 2026-12-23
- **対象** [#637](https://github.com/ks250206/shiki-lang/issues/637)（Epic [#634](https://github.com/ks250206/shiki-lang/issues/634)、Phase 15.0c）。Native の所有権は [ADR 0348](0348-liveness-and-ownership.md)、状態機械は [ADR 0351](0351-native-core-coroutines.md)、タスクは [ADR 0352](0352-native-task-executor.md)、基本操作は [ADR 0362](0362-native-basic-operations.md) に従う。

## 目的と境界

`compiler/` の共通部分は、真偽値 `native_user` 1 つで 3 種類の処理を切り替えていた。

1. 出力先に依存しない言語機能（コルーチン、`Cell`、固定幅整数など）
2. C ABI と Native の実行時表現にしか意味のない処理
3. Native のホストプロバイダーの操作の登録

Wasm が 1 を使うために `native_user` を立てると、2 と 3 も有効になる。本 ADR はこのフラグを
`compiler/features.shiki` の機能別の選択に置き換え、Wasm の値と資源の所有権を定める。

本 ADR の変更は整理だけで、下の「WASI の操作の表」の 2 点を除き、生成結果を変えない。
その後の Issue が Wasm の機能を順に有効にする。#638 は `coroutines`、`closing`、`tasks` を有効にした（下の「Wasm の実行器と generator」）。
#640 は `cells` を有効にした（下の「`Cell` の表現」）。有効にした機能は「機能の選択」の表に記す。
Runtime ABI 3、Slot ABI 3、Computational Provider ABI 1、Host Provider ABI 2、Core の wire 形式、
Stage 0 の凍結ファイルは変更しない。

## 機能の選択

`features.Features` は 3 つのレコードからなり、`shapes.Table` がそのまま運ぶ。

| レコード | 内容 | 選べる出力先 |
| --- | --- | --- |
| `Language` | 結果が普通の Core になる言語機能。17 個（#637 の 15 個、`closing`、#639 の `console_handlers`） | すべて |
| `Native` | `c_calls`、`slot_assertions`、`numbers` | Native だけ |
| `Host` | `services`、`streams` | Native だけ |

| 構成 | 使う経路 | 内容 |
| --- | --- | --- |
| `features.native()` | `--target native --pipeline core` | `closing` と `console_handlers` を除く全部 |
| `features.wasm()` | `wasm-gc`、`wasm`（wasip1）、`wasip2` | `coroutines`、`closing`、`tasks`（#638）、`cells`（#640）、`effect_rows` と `console_handlers`（#639）、`members`（#786）、`codecs`（[ADR 0371](0371-wasm-static-codecs.md)） |
| `features.js()` | `--target js --pipeline core` | `effect_rows`（#734）、`members`（#786） |
| `features.none()` | `component`、ブラウザ、コンパイラ自身（`compiler-bootstrap`） | なし |
| `features.portable(language)` | 上の `wasm()` と検証用の段 | `Language` だけ。`Native` と `Host` は常に偽 |

後続の Issue は `features.wasm()` で自分のフィールドを真にする。`portable` は `Language` しか
受け取らないため、この入口から `Native` と `Host` を有効にはできない。

Core には参照カウント、`Header`、`Slot`、`Descriptor` がない。Native の後段が lowering の後に
加える（ADR 0348）。したがって、それらを表すフラグも存在しない。

## 分類表

基準のコミットは `4b5e30dd` で、行番号もその版である。対象は `native_user` と、`compiler/hir.shiki` で
同じ値を運んでいた引数 `native`、およびそれを選ぶ入口 `lower.native_user` の 95 行で、宣言と受渡しを含む
（`lower` 77、`shapes` 11、`hir` 4、`mono`・`cli`・`main` が各 1）。

### 1. 出力先に依存しない言語機能

| フラグ | 有効にする処理 | 旧参照箇所 | 切り替える Issue |
| --- | --- | --- | --- |
| `coroutines` | async 関数、generator、async クロージャーのフレーム化と `await` | `lower.suspends_in` 1273、`await_task` 4239、`await_direct` 4270、`raw_expr` 5267・5289、`instances` 6055、`mono.row` 169 | [#638](https://github.com/ks250206/shiki-lang/issues/638) |
| `closing` | `yield` をまたぐ `defer` と `errdefer`。途中で捨てた反復子のフレームを `iter.` の組み込み操作で閉じる | なし（#638 で追加） | #638。Native は参照カウントでフレームを解放するため、引き続き拒否する |
| `tasks` | `Task`、`Channel`、`std.sync` を `shapes.TASK_OPERATIONS` の抽象操作へ変換 | `lower.task_name` 4207、操作の登録（下記） | [#647](https://github.com/ks250206/shiki-lang/issues/647)。`Task` の結合・期限・選択は #638 が先に使う |
| `effect_rows` | trait オブジェクトのメソッドの効果、プレリュードのコールバックの効果 | `lower.declaration` 2136、`hir.configured_with` 141 | [#639](https://github.com/ks250206/shiki-lang/issues/639) |
| `console_handlers` | `Console.capture` と `Console.handle` を抽象操作 `$console.capture`・`$console.handle` へ変換（[ADR 0280](0280-effect-handler-suspension-cleanup-and-stack-switching.md)）。Native の後段は `$console.*` に未対応で、選ばない。Native・JIT・標準の `shiki run`・JS は `host.routes` の 3 操作を使う（#1113） | #639 で追加（旧参照なし） | #639 |
| `cells` | `Cell` と `$cell.get`・`$cell.set`・`$cell.take` | `lower.invoke` 2801、`raw_expr` 5729、操作の登録（下記） | [#640](https://github.com/ks250206/shiki-lang/issues/640) |
| `operators` | 宣言した型の演算子、配列の要素ごとの演算、`**`、`Ord` による順序 | `lower.array_binary` 271、`mixed_binary` 503、`binary_expr` 523、`scalar_binary` 618・623、`typed_binary` 858、`updated` 880、`raw_expr` 5585 | #643 |
| `members` | 関連関数、trait 名で修飾した呼び出し、型引数を持つ関数値、`a?.b` | `lower.trait_receiver` 1988、`optional_access` 5118、`generic_function` 5205、`explicit_method` 5240、`raw_expr` 5440・5754・5799 | #643（#786 で `wasm()`・`js()` を有効化） |
| `conversions` | `parse`、`from`、`try_from`、`into` | `lower.invoke` 2856・2932、`raw_expr` 5548 | #643 |
| `formatting` | `Display` とすべての書式指定 | `lower.displayed` 2644、`formatted` 2695・2701・2714 | #643 |
| `collections` | 要素の型で選ぶプレリュードのメソッド、範囲の値、`in` | `lower.stepped` 1540、`basic_method` 2296、`invoke` 2965、`raw_expr` 5457・5576 | #643 |
| `records` | 契約付きレコード、newtype、フィールドの既定値、affine なレコード | `lower.inferred` 104、`default_value` 2601、`raw_expr` 5312・5430・5626・5659、`shapes.declaration`（affine） | #643 |
| `matching` | ワイルドカードのない整数の網羅 `match` | `lower.decision` 3266 | #643 |
| `diverging` | 値の型としての `Never`（WasmGC の生成器はまだ拒否する）。`panic`・`todo`・`unreachable` の後始末と停止（Wasm は #641 の停止処理を使い、このフラグなしでも変換する） | `lower.raw_expr` 5429、`shapes.lower` 185 | #643 |
| `test_functions` | `@test` の関数を普通の関数としても変換 | `lower.function` 5878 | #643 |
| `codecs` | Json・Toml・Yaml・Csv の静的コーデック | `lower.invoke` 2727、`cli.command` の `native &&`（同種のフラグ） | [#644](https://github.com/ks250206/shiki-lang/issues/644) |

### 2. Native だけの表現と ABI

| フラグ | 有効にする処理 | 旧参照箇所 | Wasm |
| --- | --- | --- | --- |
| `native.c_calls` | `extern "C"` を `$c.` の操作として登録し、`Unsafe` で許す | `lower.await_direct` 4307、`instances` 6030、`shapes.row` 127 | 使わない |
| `native.slot_assertions` | 失敗した `assert` が被演算子を Slot から描画する Core の形 | `lower.lower_assert` 656、`assertion` 701、`statement` 1260 | 使わない。診断は #641 が検証する |
| `native.numbers` | 64 ビット未満の整数を `Int` で、`U64` をプレリュードのレコードで、`F16`・`BF16` を `F64` で運ぶ | `lower.carried_width` 904、`is_u64` 911、`default_value` 2589、`invoke` 2795・2798、`u64_word` 3114、`range_case` 3144、`decision` 3385、`raw_expr` 5285・5286・5287・5348・5362・5368・5392・5787・5788・5789・5791・5792・5795、`shapes.lower` 176・178・179・180、`shapes.collect` 382（`U64` の予約）、`hir.configured_with` 223 | 使わない。すべての固定幅と `F16`・`BF16` を Wasm の運び方で表す（#643） |

以前の `native.executor_entry`（`main` のフレームを実行器で始める）は、#638 で `Language.tasks` に統合した。
`Task.run` を持つ出力先はどれも同じ入口を使うため、Native だけの機能ではない。

### 3. ホスト操作

| フラグ | 有効にする処理 | 旧参照箇所 | Wasm |
| --- | --- | --- | --- |
| `host.services` | ファイル、プロセス、環境、端末、時計、乱数 | `lower.instances` 6027、`shapes.imports` 112、`shapes.row` 125 | 使わない。WASI の一覧 `shapes.Table.wasi` を [#648](https://github.com/ks250206/shiki-lang/issues/648) が広げる |
| `host.streams` | `Io.*` の stream。async 関数だけが待つ | 同上と `shapes.row` 121 | 使わない。#648 が WASI の操作として加える。[#649](https://github.com/ks250206/shiki-lang/issues/649) は HTTP と socket の既存の 8 操作を、下の「ホスト操作の待機」に接続した |

`shapes.imports` は操作の表をまとめて作っていた。今は `shapes.provided` が、操作の効果ラベルごとに
`State` を `cells`、`Async` を `tasks`、`Stream` を `host.streams`、その他を `host.services` に対応させる。
Native は 4 つとも真なので、順序と番号は変わらない。

### 4. 受渡しだけの箇所

`shapes.Table` の宣言（`shapes` 10）と `shapes.collect` での作成（`shapes` 377）、`hir.configured_with` の
引数と `shapes.collect` への受渡し（`hir` 96・239）、`lower.native_user` の宣言と `native_checked` の表の作成
（`lower` 6126・6150）、`cli.command` の呼び出し（`cli` 1118）、`main.shiki` の `emit-wasi --package --core` の
呼び出し（`main` 169、現在は 178）。関数名 `lower.native_user` は「Native の利用者プログラム」を
表す入口として残し、`lower.selected` に `features.native()` を渡す。

この入口を使うのは `--target native` だけではない。次の 2 つは出力先の選択とは別の理由で Native の
lowering を使う。どちらも `features.wasm()` の影響を受けない。

| 経路 | 使う箇所 | 理由 |
| --- | --- | --- |
| JIT と GPU | `cli.command`（`cli` 1112〜1118、現在は 1114〜1120） | Cranelift と GPU の後段が Native と同じ Core を受け取る。実行器がないので、タスクを使う Core は後で拒否する |
| Rust の数値の特殊化 | `main.rs` の `numeric_core`（2760〜2775）から `main.shiki` 178 | 凍結した Stage 0 が扱えない const generic の形を Core で単相化する。`native`・`js`・`jit`・`interpreter` のどれでも、出力先を選ぶ前に同じ Native の Core を作る |

### 残した同種のフラグ

次のフラグは出力先に結び付くが、`native_user` とは独立しており、機能を束ねていない。

| フラグ | 意味 | 扱い |
| --- | --- | --- |
| `Table.bootstrap` | コンパイラ自身に必要なホスト操作と、逐次の `await` | 分類 3。WASI も逐次の `await` と数値の lowering のために立てる |
| `Table.wasi` | コンパイラの操作の代わりに `shapes.wasi_operations` を登録する | 分類 3。#648 が広げる |
| `Table.library` | component の境界の値の表現 | 分類 2 に相当する component 専用の表現。Native では偽 |
| `close_fields` | フィールドの型にも ADT の番号を割り当てる | #640 で廃止し、常に割り当てる。同期の Wasm だけが偽だったため、作らないバリアントの中にしか現れない型を拒否していた |
| `cli` の `native`、`wasi`、`library` | 出力先の選択 | CLI の層に残す。共通の lowering には `Features` だけを渡す |

### フラグを持たない後続の Issue

| Issue | 理由 |
| --- | --- |
| [#641](https://github.com/ks250206/shiki-lang/issues/641) | トラップとスタックの検証。lowering を選ばない |
| [#642](https://github.com/ks250206/shiki-lang/issues/642) | プロバイダーの接続方針。リンクと emitter の選択 |
| [#645](https://github.com/ks250206/shiki-lang/issues/645) | `tensor.*` は無条件に Core になる。emitter の対応だけが不足 |
| [#646](https://github.com/ks250206/shiki-lang/issues/646) | `ad.*` も無条件に Core になる。変換を共通化する場合に、その Issue で `Language` に加える |
| #648、#649 | ホスト操作は `Language` ではなく WASI の表で選ぶ |

### WASI の操作の表

WASI の async プログラムは `bootstrap` と `wasi` の両方を立てる。次の 2 点を守る。

- **コンパイラの C の橋を登録しない。** `shiki_emit_v1` はコンパイラ自身の表（`shapes.host_operations`）だけにあり、`shapes.wasi_operations` はそれを除く。`extern "C"` の宣言を例外として認めるのも `shapes.compiler`（`bootstrap` かつ `wasi` でない）だけである。WASI では、`shiki_emit_v1` という名前と型の宣言も他の C 関数と同じく `extern C` として拒否する。効果 `Unsafe` は宣言できるが、何の操作も許さない。
- **番号を後から振り直さない。** レコードと ADT のフィールドの関数型は効果の行を持ち、行は操作の番号で表す。`shapes.collect` は、フィールドを変換する前に最終の表を作る。順序は `Console` の 3 つ、WASI の操作、選んだ `Language` の抽象操作、利用者の操作である。以前は `wasi_package` が変換の後に操作を挿入したため、WASI だけの操作、`Language` の操作、利用者の操作を持つフィールドの番号がずれた。機能を選ばなくても、効果 `Clock` の関数をフィールドに持つ async プログラムは `core_unsupported` になっていた。今はビルドできる。

有効にする側の注意が 3 つある。

- `tasks` は `coroutines` を前提とする。中断する操作はフレームの中でしか待てない。
- `Task.sleep` は効果 `Clock` を伴うが、`Clock` の操作は `host.services` か WASI の表が登録する。どちらもない `wasm-gc` では、`shapes.row` が `tasks` の間だけラベル `Clock` を操作のない効果として受け入れる（#638）。
- `wasmgc.generate_checked` と `testing.wasi_bench` は `async_legacy.specialize` を呼ばない（#638）。Wasm の async はすべて共通の lowering を通る。`async_legacy.shiki` を使うのは `cli.shiki` の JIT の経路だけである。

## Wasm の値と資源の所有権

### 普通の値

文字列、配列、レコード、ADT、クロージャー、`Cell`、フレーム、タスクの結果は Wasm GC の
`struct` と `array` で表し、寿命はエンジンの GC に任せる。

- `retain`、`release`、`Header`、`Slot`、`Descriptor` を Wasm に移植しない。相当する関数、フィールド、線形メモリの領域も作らない。
- ADR 0348 の生存解析のうち、Wasm が使うのは「中断をまたいで保存する値」の集合だけである。所有・借用・非所有の区別と、辺での複製・解放は Native だけの規約である。
- `Cell` は、値の有無と値の 2 つの可変フィールドを持つ `struct` で、複数の参照が同じ実体を指す。`$cell.take` は値を取り出してセルを空にする。Native では唯一の参照を更新関数に渡す役割もあるが、Wasm が引き継ぐのは、空のセルを読んだときの検査（[ADR 0148](0148-shared-mutable-cells.md)）だけである。
  表現は次の「`Cell` の表現」で定める。
- GC は後始末の時刻を保証しない。観測できる解放を GC やファイナライザーに任せない。

Native は参照カウントが 1 の配列をその場で更新できる（[ADR 0272](0272-native-abi-and-ownership-conventions.md)）。
Wasm では値の共有を実行時に判定できないため、Wasm の emitter は、エスケープしないことを自分で示せる場合を除いて
複製する。

### `Cell` の表現

[#640](https://github.com/ks250206/shiki-lang/issues/640) が 3 つの出力先（`wasm-gc`、`wasm`、`wasip2`）で実装した。
値を持つフィールドのほかに、値の有無を表すフィールドを 1 つ置く。`Int` のように `null` を持たない値でも、空のセルを区別するためである。

| フィールド | 型 | 内容 |
| --- | --- | --- |
| 0 | `(mut i32)` | 値を持つ間は 1、空なら 0 |
| 1 | `(mut T)`。参照は `null` を許す | 値 |

| Core | 生成する処理 |
| --- | --- |
| `Cell.new`（`Record`） | 新しい `struct` を作る。Core の最適化は `Record` を共有も移動もしないので、評価のたびに別の実体になる |
| `$cell.get` | 空なら `SHK-R003`。値の参照を返す |
| `$cell.set` | 値を書き、フィールド 0 を 1 にする。空のセルにも書ける |
| `$cell.take` | 空なら `SHK-R003`。値を取り出し、フィールド 0 を 0 に、参照を `null` にする |

- 複製、引数、フィールド、配列の要素、捕捉は同じ参照を運ぶ。ほかの値は構築後に変更しないので、`get` は複製しない。
- `update(f)` は `$cell.take`、`f` の呼び出し、`$cell.set` の順に実行する。`f` の中の `return` と `?` は `f` の値を決めるだけで、その値を 1 度だけ書き込む。
- `f` がトラップすると、前の値には戻さず、セルは空のままになる。インタープリター、Native、JavaScript と同じ規則である（[ADR 0148](0148-shared-mutable-cells.md)）。後始末の中の `get` は `SHK-R003` でその後始末だけを終え、元のトラップは変わらない。`set` をすれば再び読める。
- `f` は純粋なので、`update` の中から同じセルを読み書きするプログラムは `SHK-E001` になる。入れ子の `Cell` は `SHK-T007` である。
- 値の深さは中身によらず 1 と数える。表示は中身を読まずに `<Cell>` とする。
- `for_each` のように、プレリュードのコールバックへ `State` を渡す呼び出しは `effect_rows`（#639）が要る。

### 外部の資源

ファイル、socket、stream、WASI の resource、ホストのハンドル、プロバイダーのバッファは GC の対象外で、
プログラムか生成コードが必ず明示的に閉じる。

| 資源 | GC の値が持つもの | 解放する者 |
| --- | --- | --- |
| ファイル、stream、socket | 不透明なハンドルの番号と「閉じた」状態 | 利用者の `close`。通常は `defer`。操作の途中で失敗した資源は、その操作が閉じる |
| WASI 0.2 の resource | 子から親への順で閉じるための番号 | 取得した補助関数。子（stream、pollable）を先に落とす |
| プロバイダーの結果 | 何も持たない。値を GC の配列に複製する | 呼び出した補助関数。複製の後、成功と失敗のどちらでも同じ関数の中で解放する |
| 線形メモリの一時領域 | 何も持たない | 呼び出しの間だけ使う。GC の参照を線形メモリに置かない |
| タスクの待機登録 | 登録の番号 | 取消、期限、選択に負けた時点で実行器が外す |

解放の規約は次のとおり。

1. **`defer` と `errdefer` は言語の意味で動く。** どちらも同じスタックに積み、ブロックを出るときに登録と逆の順で、下の表に従って 1 度ずつ実行する（[ADR 0269](0269-unified-early-exits-cleanup-and-postconditions.md)）。GC があっても省かない。
   | ブロックの出方 | `defer` | `errdefer` |
   | --- | --- | --- |
   | 成功。`Err` でない値での終了と `return`、`None` に対する `?`、`break`、`continue` | 実行する | 実行しない |
   | `Err` の値での終了と `return`、`Err` に対する `?` | 実行する | 実行する |
   | トラップ。後始末の中のトラップの後は、残りの後始末 | 実行する | 実行する |
   | 取消。中断したフレームを取消の poll で破棄する（ADR 0351、ADR 0352） | 実行する | 実行する |

   lowering は後始末を出口ごとに複製する。後始末の中の `defer` は複製ごとに別の束縛を読むので、トラップの処理ブロックは、
   登録した時点で見える束縛の値がすべて同じときだけ共有する（`cfg.visible`）。

2. **閉じる操作は冪等か、2 度目を診断にする。** 番号を再利用しても古いハンドルが別の資源を閉じないように、ハンドルの状態は GC の値の側に置く。
3. **最初の失敗を保つ。** 後始末の失敗は、元のトラップと位置を置き換えない。WASI では、位置と添字に加えて、実行時に作る文言（`assert` の被演算子など）も最初のものを残す。
4. **閉じ忘れを隠さない。** ファイナライザーで回収しない。プログラムの終了時にホストが回収する資源は、言語の後始末として数えない。
5. **中断中の資源はフレームが持つ。** フレームを破棄するときは、再開ではなく取消の poll を行い、登録済みの後始末を実行してからフレームを捨てる（ADR 0351、ADR 0352 と同じ規則）。

## Wasm の実行器と generator（#638）

フレームは ADR 0351 の列挙型のまま、emitter が Wasm GC の `struct` にする。参照カウントも Wasm 専用の
変換もない。`compiler/wasm_tasks.shiki` が実行器、`compiler/wasm_iters.shiki` が反復の後始末を、
モジュールの中の関数として生成する。どちらも使わないプログラムには何も加えない。

### 実行器

`shapes.TASK_OPERATIONS` のうち `Task.*` を `compiler/wasm_tasks.shiki` が、残りを `compiler/wasm_sync.shiki`
（次の節）が、`crates/shiki-host-providers/src/exec.rs` と同じ意味で実装する。違いは次のとおり。

- **スレッドは 1 本。** 実行可能なタスクを 1 つずつ poll する。
- **時刻は論理時刻。** ホスト操作の途中を除き、実行できるタスクがなくなると、`idle` が最も早い期限まで時計を進める（[ADR 0289](0289-async-await-and-channel-state-machines.md)）。3 つの出力先で同じ結果になる。同じ時刻の期限は、親を子より先に、兄弟を引数の順に起こす。そのため `select` で同時に終わった枝は、先の引数が勝つ。加算が 64 ビットを超える時刻は最後の時刻 `2^63 - 1` に丸め、負の値へ折り返さない。
- **トラップはタスクが持つ。** poll はトラップの記録が空の状態で始まり、終わると元の記録に戻る。失敗したタスクは位置と文を自分で持ち、`outcome` で親が再送出するときに初めて報告の対象になる。選択に負けた枝や期限切れの枝の中で起きた失敗は、枝と一緒に捨てられ、後の無関係なトラップの報告に影響しない。取り消したタスクの後始末のトラップは取消を置き換えない（ADR 0352）。
- **子の標準出力は引数の順に中継する**（ADR 0352）。

次の 3 か所を接続点にする。

| 関数 | 役割 | 接続する Issue |
| --- | --- | --- |
| `idle` | 待つ唯一の場所。待っているホスト操作があると、時計を飛ばす代わりに、その合図か期限の早い方を待つ | #649。「ホスト操作の待機」の節 |
| `Host.io` | 立てると、`wasm_io.shiki` の関数と、実行器の中の接続点（`io_park`、`io_unpark`、`io_drop`、`io_tick`、`io_turn`）を加える | 同上 |
| `Host.sync` | 立てると、`wasm_sync.shiki` の関数と、実行器の中の接続点（`leave`、`detach`、許可の受け渡し）を加える | #647。次の節 |

同期関数の中の `Task.run` は、同じスタックの上で他のタスクも進める。下のスタックで待つタスクは、上の呼び出しが
終わるまで再開できない。上の呼び出しがそのタスクを待つと、Native ならスレッドを足して進むところで
deadlock と診断する。

### 途中で捨てた generator

反復子は値で、捨てても何も実行されない。後始末のある generator が 1 つでもあるプログラムでは、反復子を
消費する箇所（`for` と、反復子を受け取って反復子でない値を返すメソッド）が*走査*を開き、終わるときに閉じる。

1. 走査の中で始まった generator は、そこに*カーソル*を登録する。
2. `yield` は、続きを取り出すクロージャをカーソルに預ける。
3. 走査を閉じると、中断中のカーソルを登録と逆の順に 1 度ずつ再開する。再開した本体は、続きの代わりに登録済みの `defer` を逆順に実行する。途中で捨てることは失敗ではないので、`errdefer` は実行しない。

走査を閉じる処理は `defer` と同じスタックに積む。したがって、`break`、`return`、外側のループへの `continue`、
トラップ、取消のどれでも、他の後始末との順序は変わらない。`chain`、`flat_map`、`flatten`、`cycle`、`rev` は、
使い終えた部分を次の部分より先に閉じる。ある後始末がトラップしても残りを実行し、最初の失敗を保つ。
巻き戻しのブロックは、後始末が読む値がすべて同じ経路だけで共有する。`if` の両方の腕にある走査は、ハンドルが
違うので別のブロックを使う。

`crates/shiki-interpreter/src/cursor.rs` と同じ順序である。generator は純粋なので、順序を観測できるのは
後始末がトラップするときだけである。

### 完了したフレームの再開

`Done` と `Gone` の再 poll は SHK-R012 で、本体も後始末も実行しない。実行器は poll のたびに前のフレームを
新しいフレームに置き換え、完了後は結果だけを持つ。カーソルも、再開した時点で預かったクロージャを手放す。
このため、利用者のプログラムから古いフレームを再開する方法はない。

`crates/shiki-cli/tests/selfhost_wasm_async.rs` が、3 つの出力先とインタプリタの標準出力、終了状態、
トラップの位置と文の全体を比べ、後始末の順序を記録する。Stage 2 だけでビルドした `.wasm` を Wasmtime と
Node で直接実行し、Rust のバックエンドへの引き渡しを失敗とする。

## Wasm の Channel と std.sync（#647）

`compiler/wasm_sync.shiki` が `Channel` と `std.sync` を実装する。実行中のタスクは常に 1 つなので、操作は
ロックなしで原子的である。結果とエラーの文は `crates/shiki-host-providers` と同じである。
どの操作も使わないプログラムには、関数も接続点も加えない。

### 待機の列

資源は受信側と送信側の 2 本の列を持つ。待つタスクは列の末尾に場所を取り（`enlist`）、中断する。
1 つのタスクが取った場所は互いにつながっていて、`select` が 32 本の列で待っていても、終わった時、
取り消された時に、すべての場所を同時に外す（`leave`）。外す手間は場所の数だけで、列の長さによらない。

- **メッセージは受信されるまでチャネルの列にある。** [ADR 0326](0326-nonblocking-channels-fair-select-watch-and-broadcast.md) のとおり、待っているタスクのために取り分けない。`len`、容量、合計 64 KiB、所有の閉路の判定は、まだ受信されていないメッセージをすべて数える。
- **受信の権利は列の場所で決まる。** メッセージが n 件あれば、列の先頭から n 個の受信タスクを起こす（`claim`）。後から来た `recv` と `select` は、先に待つタスクの分を除いて残りがあるときだけ受信する。起きたタスクが、期限切れ、選択の負け、別のチャネルの選択で列を離れると、権利は次の受信タスクへ移る（`nudge`）。メッセージは動かないので、受信の順序は常に送信の順序である。
- **`select_from` は起きるたびに調べ直す。** どのチャネルが起こしたかによらず、`start` から順に調べ、最初に受信できるものを選ぶ。容量 0 のチャネルで待つ送信も、受信できるものとして数える。
- **送信側は列に残ったまま、自分で送る。** 空きができると `nudge` が先頭の送信タスクだけを起こし、そのタスクが自分の poll の中で送る。このため、待っている間に取り消された送信のメッセージは届かない。
- **容量 0 では受信側が取る。** 待つ送信のメッセージは送信タスクの場所にあり、受信タスクがそこから直接取る（`take`）。取った時点で送信は済んでいる。
- **許可は次の待ち手へ渡す。** `Mutex` と `Semaphore` の許可は、保持した側の後始末が終わった時に、最も長く待つ組へ直接移る（`unlock`）。後始末の中でトラップしても同じである。
- **`Watch` と `Broadcast` は全員を起こす。** 起きたタスクは自分の版または位置をもう一度調べる。
- **`close` は受信者の順番を取り消さない。** 待っている受信者は起きるが、値を受け取るか、残りがないと知るか、キャンセルされるまで列に残る。閉じた後に来た受信者は、先にいた受信者の値を取れない。最後の値が取り出されたとき、その後ろで待つ受信者を起こす。待っている送信者は、すぐに列から外れて失敗する。

**`try_` の付く操作は待たないので、列に並ばない。** `try_send` は空きがあれば、待っている送信より先に送る。
`try_recv` はメッセージがあれば、起きた受信タスクより先に受信する。どちらもその時点の状態だけで決まり、
追い越されたタスクは列の場所を保って待ち続ける。中断する `send`、`recv`、`select` は追い越さない。

実行できるタスクも期限もないときは deadlock である。資源を待つ操作はどれも、インタプリタと同じ
`deadlock: every task is waiting on a channel or lock` の `Err` を返す。資源はその後も使える。検出器の印は、
起こした操作の 1 回だけに効く。その操作が成功するか、閉じた資源を見つけたら、次に待つ操作は印のない状態から始まる。

### メッセージ

送る値の大きさは型ごとの補助関数（`message_size`）が [ADR 0175](0175-javascript-dropped-channels.md) と ADR 0352 の規則で数え、64 KiB を超えるものと、
閉路または 512 を超える深さの所有を拒む。インタプリタと境界の 1 バイトまで一致する。
`Quantity` と `Complex` は数であり、フィールドの分を数えない（8 バイトと 16 バイト）。`Array[Complex[F64]]` は
要素ごとに 17 バイト、`Bytes.to_array()` の返す詰めた配列は要素ごとに 1 バイトである。

### 対応表

| 操作 | `wasm-gc` | `wasm` | `wasip2` |
| --- | --- | --- | --- |
| `Channel` の `new`、`send`、`recv`、`try_send`、`try_recv`、`close`、`len`、`is_closed`、`select`、`select_from` | 対応 | 対応 | 対応 |
| 容量 0 の `Channel`（待ち合わせ） | 対応 | 対応 | 対応 |
| `Mutex`、`Mutex[T]`、`Semaphore` | 対応 | 対応 | 対応 |
| `Atomic[Int]`、`Atomic[Bool]`、`Atomic[F64]` | 対応 | 対応 | 対応 |
| `Watch`、`Broadcast` | 対応 | 対応 | 対応 |
| `import std.sync` の 38 個の関数 | 対応 | 対応 | 対応 |
| `String` をキーに持つ `Map` と `Set` のメッセージ | SHK-B001 | 対応 | 対応 |
| トレイトオブジェクトのメッセージ | SHK-B001 | SHK-B001 | SHK-B001 |
| affine なレコードのメッセージ | SHK-B001（#643） | 対応 | 対応 |

OS のスレッドや共有メモリーを必要とする公開の操作は `std.sync` にない。`Atomic` も値を参照で共有する
資源で、メモリーの順序を公開しないため、1 本のスレッドで同じ意味になる。したがって、スレッドを理由に
拒否する操作はない。上の SHK-B001 は送る値の型による。`wasm-gc` は文字列の大小比較と affine なレコード
（`records`）をまだ持たず、トレイトオブジェクトは実行時に元の型が分からないので大きさを数えられない。

上の表の SHK-B001 は最終の答えである。`wasmgc.check_messages` が module を作る前に、送る型を単相化した
Core で調べ、送信の位置を付けて返す。`cli.handoff` はこの診断を Rust のバックエンドへ渡さない（`wasmgc.limit`）。
メッセージに使わない affine なレコードなど、他の理由の SHK-B001 はこれまでどおり渡す。

公開の CLI は、`Watch`、`Broadcast`、`std.sync`、affine なメッセージを使うプログラムを、Native 以外の出力先では
変換の前に Rust のバックエンドへ渡していた。`cli.host_requirement` は Wasm の 3 つの出力先を Native と同じに扱い、
`Simd` と非同期 generator の stream だけを渡す。

### 他の実行方法との違い

- **容量 0。** #647 の待ち合わせ（ランデブー）チャネルは、[ADR 0181](0181-aot-channels.md) と ADR 0289 の改定により、Wasm の 3 つの出力先に加えてインタプリタ、Native、JavaScript でも統一して受け付ける。すべての出力先で、負の値と 1025 以上は `Err("expected a capacity of 0..1024")` を返す（`Semaphore.new` と `Broadcast.new` は `1..1024` のまま `Err("expected a capacity of 1..1024")`）。容量 0 の `try_send` は、まだ受信できるもののない受信側が待っているときだけ成功する。その受信側が受信せずに列を離れると、メッセージは 1 件だけチャネルに残り、`len` は 1 になる。それが受信されるまで次の送信は通らない。`try_recv` は送信側が待っていればその値を取る。
- **横取りをしない。** 中断しない計算は他のタスクに順番を譲らず、その間は論理時計も進まない。`while true {}` を `Task.timeout` で止めることはできない。待機を含む繰り返しは止められる。
- **所有の深さ。** 参照カウントがないため、誰も持たない資源をその場では見分けられない。閉路の判定と、送る値から下の深さの判定は正確である。上から下へ順に作った鎖の、送り先より上の部分は数えない。このため、インタプリタが深すぎると拒む鎖を受け付けることがある。
- **`Broadcast.send` の数。** Wasm では、それまでに `Broadcast.subscribe` が成功した回数の累計を返す。減ることはない。ADR 0326 は、回収されていない購読を数に含めてよいとする。Native とインタプリタは参照カウントで、JavaScript は `WeakRef` で、購読が失われたことを知る。Wasm GC には終了処理も弱い参照もなく、購読は複写や保存ができるので、有効範囲の終わりに減らすと、まだ使える購読を数え落とす。購読を閉じる操作も `std.sync` にはない。累計は、届く先の数の上限として正しい。0 は、購読が一度もなかったことを表す。

## ホスト操作の待機（#649）

`wasip2` の `Http.get`、`Http.post`、`Http.request`、`Tcp.exchange`、`Dns.resolve`、`Udp.bind`、`Udp.send_to`、
`Udp.recv_from`（`async_sm.NETWORK`）は、待つ間に自分のタスクだけを中断する。以前は 1 つの操作が終わるまで
スレッドを止めたので、兄弟のタスクもタイマーも進まなかった。`Udp.close` は待たないので、同期のまま残す。

どれも使わないプログラムの出力は、この変更の前後でバイト単位で同じである。

### 変換

`await Http.get(…)` は、同じ操作の `Perform` を 2 回使う。結果の型が `Int` のものは状態を返す。`-2` なら
フレームを中断し、再開した後に同じ引数で繰り返す。それ以外なら結果が決まっており、本来の型の `Perform` が
結果を受け取る。操作の番号は増えない。後始末（`defer`、`errdefer`）の中では中断できないので、後の `Perform` だけを使い、
その操作が終わるまでスレッドが待つ。この間は期限も他のタスクも進まない。

`main` のない proxy では `handle` が入口になる。中断する `handle` も、`main` と同じく実行器の最初の子として動かす
（`lower.driver`）。以前は、`handle` が `Task.sleep` や `Task.timeout` を待つだけでビルドできなかった。

### 境界

実行器と転送方式の間を、7 つの関数と不透明な合図（token）だけでつなぐ。

| 層 | ファイル | 知っていること |
| --- | --- | --- |
| 実行器 | `wasm_tasks.shiki`、`wasm_io.shiki` | 操作は「始める、進める、受け取る、やめる」だけ。合図は 0 か、`wait` に渡す数 |
| 値の変換 | `wasmgc.network_task` | 引数と結果の型、エラーの文 |
| 転送方式 | `backend/wasip2/network.wat`、`http.wat`、`sockets.wat` | WASI 0.2 の pollable、stream、resource、親子関係、解放の順序 |

| 関数（`wasm_tasks.Io`） | 意味 |
| --- | --- |
| `shiki_OP(args, op)` | 始める。待たない |
| `step(op)` | 待たずに 1 段進める。`0` 失敗、`1` 権限なし、`2` 合図を待つ、`3` もう一度呼ぶ、`4` 結果を受け取れる |
| `finish(op)` | 結果の番地を返し、残りの資源を放す |
| `cancel(op)` | 途中の操作をやめ、持っている資源をすべて放す |
| `release(op)` | 合図だけを手放す。操作は続く |
| `wait(tokens, n, limit)` | どれかの合図か、`limit` ナノ秒の経過を待つ。負なら期限なし。準備のできた合図に 1 を書く |
| `now()` | 単調な時計 |

- **操作の状態は GC の値が持つ。** 14 語の状態と、送る文字列、受け取った文字列は、タスクの `OPERATION` から参照する。呼び出しの間だけ線形メモリの固定の場所に写す。中断をまたいで共有の作業領域を使わないので、同時に進む操作が互いの内容を壊さない。実行器は語の意味を知らない。
- **WASI 0.3 への移行。** 0.3 の `future` と `stream` は、待つ対象の集合（waitable set）に入る番号を合図にし、`wait` をその集合の待機に、`cancel` を subtask の取消にすればよい。変えるのは転送方式の層だけで、`wasm_tasks.shiki`、`wasm_io.shiki`、lowering は変えない。pollable が stream の子であるという 0.2 の規則も、この層の外に出ない。`release` があるのは、合図の親を閉じる前に合図を手放すためで、親子のない方式では何もしなくてよい。

### 規則

- **待つ場所は 1 つ。** 合図を待つタスクは、木の順（親が先、兄弟は引数の順）の列に入る。`idle` が、全員の合図と最も早い期限を `wasi:io/poll.poll` の 1 回の呼び出しで待ち、準備のできたものを列の順に `ready` にする。常に仕事のあるタスクがいて `idle` に来ないときも、64 回の poll ごとに待たずに調べる。
- **時計。** 操作が 1 つでも途中にある間は、時計はホストの単調な時計に従って進む。待たずに時計を飛ばすと、間に合うはずの通信が期限切れになるためである。途中の操作がなくなると、論理時刻に戻る。WASI では通信の途中で兄弟の `Task.sleep` も実際に待つ。WasmGC では通信の有無によらず、時計の読み取りとスリープにホストの時計を使う（[ADR 0432](0432-wasmgc-clock-and-async.md)）。
- **期限切れと deadlock。** 合図を待つタスクがある間は、deadlock と判定しない。
- **取消。** 期限、`Task.select` の負け、兄弟の失敗で取り消すと、`cancel` の時点で操作をやめる。資源は、タスクの `defer` が動く前、親が再開する前になくなる。準備のできた操作と、結果を受け取る前の操作も同じである。相手がすでに受け取ったデータは取り消せないので、取り消した送信を「送っていない」とはみなさない。
- **非同期クロージャー。** クロージャーはフレームを持たないので、中の `await` は操作を子タスクとして始め、`Task.run` でその終わりを待つ。子タスクは関数の場合と同じく列に入り、期限、`select`、兄弟の失敗で取り消され、待つ間は他のタスクも進む。後始末の中の操作だけは、そのスタックの上で終わりまで待つ。取り消されたタスクの `defer` がクロージャーを通して呼ぶ操作も、途中で捨てずに終わりまで実行する。
- **送信の背圧。** `check-write` が許す分だけ `write` し、0 なら `subscribe` の合図を待つ。1 バイトでも送ったら最後に `flush` し、`check-write` が再び許すまで待つ。1 回の交換は最大 64 KiB で、受け付けられなかった分は送った数から続ける。
- **解放の順序。** pollable、stream、body、future・response・socket の順に、子から放す。途中でやめた outgoing-body は `finish` せずに落とし、相手に中断を伝える。合図を持つのは、列に入って待つタスクだけである。準備のできたタスクは `ready` にする前に合図を手放す。同時に起きたタスクのうち先に動いたものが、共有の socket を閉じることがあるためである。UDP の socket を閉じる前には、待っているタスク全員の合図を手放し、もう一度調べさせる。合図の親を共有するのは UDP だけで、HTTP、TCP、DNS の操作は、それぞれ自分の親を持つ。閉じた socket を待っていた受信は `Err` になる。
- **ホストが先に閉じる要求の本文。** ホストは、要らなくなった本文の stream を閉じる。`GET` の head を送った時点や、相手が読み終える前に応答した時点である。送るものがなければ stream を調べず、`flush` もしない。送る途中で `closed` になれば、残りを捨てて応答を待ち、成否は応答で決める。`last-operation-failed` は失敗である。
- **HTTP の応答は 1 度だけ。** `response-outparam.set` は `$sent` で守る。応答を公開した後に本文の書き込みが失敗すると（client の切断など）、stream と body を落として終わり、2 つ目の応答は作らない。公開の前に `Err` を返すと、本文のない 500 を 1 度だけ返す。

### 範囲の外

- `handle` を呼ぶ前の要求の本文の読み取りと、`handle` が返った後の応答の本文の書き込みは、同期のままである。どちらの間も動かせるタスクがない。背圧は `wasi:io/poll` で待つので空回りはしないが、期限を付けられるのはホストだけである。
- トラップは instance を終わらせ、残った資源はホストが回収する。トラップした枝の兄弟の操作は、その前に実行器が取り消す。
- 1 つのスタックに重なったクロージャーは、上のものが終わるまで下のものが終われない（「`Task.run`」の規則と同じ）。下のクロージャーの操作は期限で直ちに取り消されるが、上のクロージャーが応答のない相手を期限なしで待つと、その期限の結果もそれまで届かない。`async fn` を名前で直接呼ぶ場合には、この制限がない。値として渡した `async fn` はクロージャーと同じである。
- 要求の本文を送り終える前に届いた応答は、送り終えるか、ホストが本文の stream を閉じるまで読まない。
- 本文を送り終える前に相手が応答して接続を閉じると、Wasmtime 52 の HTTP client が応答を失うことがある（`connection closed before message completed`）。そのときは `Err` になる。
- `Task.cancel` という操作はこの言語にない。取消は、期限、`Task.select`、兄弟の失敗から起こる。
- 生の socket の待受、SQLite、WASI 0.3 への切り替え。`wasip1` は、これまでどおり `SHK-B001` でネットワークを拒否する。

## 検証

`main.shiki` の開発用の段 `lower --features NAME,…` と `emit-wasmgc --features NAME,…` は、選んだ
`Language` だけで 1 つのプログラムを変換する。`lower-wasi` と `emit-wasi` に同じ引数を渡すと、
`--target wasm` と同じ WASI のパッケージを使う。`lower --features native` は `features.native()` を選び、
否定の試料が Native では変換できることを確かめるために使う。公開の CLI には加えない。

`crates/shiki-cli/tests/selfhost_features.rs` は `Language` の全フィールドについて、次を確認する。
フィールドを増やすと、対応する例がない限り失敗する。

- その機能がないと拒否され、その機能だけで Core に変換できる。
- 登録される操作は `Console`、その機能自身の抽象操作（`$cell.*`、`$console.*`、`TASK_OPERATIONS`）だけである。
- Core に `$c.`、`@host::`、`retain`、`release`、`Header`、`Slot`、`Descriptor` がない。例外は `tasks` の不透明なハンドルで、`Channel`、`Watch`、`Broadcast`、`BroadcastReceiver`、`Mutex`、`Semaphore`、`Atomic` の 7 つだけを名前で認める。
- WASI のパッケージでも同じことが成り立つ。加わる操作は、試験が列挙する WASI の 31 個だけである。
- `wasm-gc` の emitter が扱える Core は、JSON・正規表現・暗号の import を渡さず `Console` だけを提供するホストで動き、期待した出力になる。扱えない Core は `SHK-B001` になる。

同じファイルが、Native にしかないものを使う試料（`fixtures/core_features/probes`）を確認する。

- `extern "C"` の関数と、コンパイラと同じ宣言の `shiki_emit_v1` は、`Language` を全部選んでも `wasm-gc` と WASI の両方で拒否する。
- `Io.*` の stream も同じく拒否する。
- `assert` は、`Language` を全部選んでも `native.slot_assertions` の形にならない。
- WASI のレコードのフィールドの行が、操作の最終の番号と一致する。`cells` を選んだ `State` と、機能を選ばない `Clock` で確かめる。

今の `wasm-gc` の emitter では、16 個の例がすべてそのまま動く。例は各機能の代表であり、機能の全体が
動くことを示すものではない。たとえば `U64.to_string` の `int.unsigned_text` には対応する生成がない。

`crates/shiki-cli/tests/selfhost_wasm_sync.rs` は、待ち合わせ、列の順序、選択に負けた枝と取り消した待機の
離脱、受信されなかったメッセージの容量、順序、所有、`select_from` の調べ直し、許可の受け渡し、deadlock の後の待機、
型ごとの大きさの境界を、Stage 2 だけで作った 3 つの出力で確かめる。3,000 回の捨てた待機を、V8 でも Wasmtime でも
64 MB の上限の中で実行し、列に参照が残らないことを見る。拒否の試料は Rust のバックエンドへ渡せる環境で動かし、
引き渡しの印も出力ファイルもできないことを確かめる。
`std.sync` の公開関数がすべて試料に現れることも検査する。

この変更を含むコンパイラの Stage 2 の Core 関数は 4,790 個で、上限の 8,192 を下回る。

`crates/shiki-cli/tests/wasip2_interruptible_net.rs` は、ホスト操作の待機を command と proxy の両方で確かめる。相手は同じ
プロセスの中のサーバーで、答える条件を時間ではなく出来事にした。たとえば `/gate` は、兄弟が `/open` を呼ぶまで
答えない。スレッドを止める実装では終わらない。期限と `select` による取消（header 待ち、本文の途中、送信の背圧、TCP、UDP）、
相手の切断、兄弟の失敗、応答が 1 つであること、公開後の切断を含む。資源と handle の上限を 40 にして
45 回以上繰り返すので、1 回に 1 つ漏れるだけで失敗する。socket と future の解放、公開に失敗した応答の解放、
忙しい間の確認をそれぞれ外すと、試験は失敗した。

ホストが閉じた `GET` の本文が要求を失敗させないことも、同じ試験で確かめる。1 つの datagram で同時に起きた 2 つと 20 の
受信のうち最初のものが socket を閉じる場合と、非同期クロージャーの中の HTTP と TCP の期限、`select`、兄弟の進行、後始末も含む。
この変更を含むコンパイラの Stage 2 の Core 関数は 4,818 個である。

`crates/shiki-cli/tests/selfhost_wasm_cells.rs` は、`Cell` の同一性、書き込みの途中の失敗、`defer` と `errdefer` の順序、
トラップを、インタープリター、Native、`wasm-gc`、`wasm`、`wasip2` で同じ期待値と照合する。合計 80 MB の配列を
1 万個のセルに入れるループが、3 つの Wasm 出力先で 32 MiB の上限の中で終わることも確かめる。上限は
GC のヒープに掛かる（V8 の old space、Wasmtime では GC のヒープを置く線形メモリ）。対照として、配列を保持する同じループが
1 GiB では完了し、32 MiB ではエンジンの「heap out of memory」で止まることを確かめる。

変更の前後の比較は `scripts/core_parity.py` で行う。2 つの Stage 2 で同じプログラムを変換し、
終了コード、診断、全出力ファイルをバイト単位で比べる。両方が同じでも、出力先ごとに決めた成果物が
なければ成功とせず、Shiki の診断（`SHK-…`）を伴う終了コード 1 か 2 でなければ拒否としない。シグナル、
パニック、コンパイラ自身のトラップ、道具や書庫の不足（`SHK-B002`）は `broken` として失敗にする。
`scripts/test_core_parity.py` がこの判定を確認する。

`4b5e30dd` と `5d92ee4c`（機能別の選択への置き換え）の Stage 2 の比較では、1,385 件のビルドと 5,247 個の
出力ファイルに差がなかった。この全件の比較は、上の厳しい判定を加える前に行った。

| 出力先 | 対象 | 成功 | 拒否 | 比べたファイル | 差 |
| --- | --- | --- | --- | --- | --- |
| `native --pipeline core`（Core の要求とダンプ、オブジェクト、C、実行ファイル） | 755（ガイドの例、適合性テスト、`examples`、`benchmarks` の全件） | 538 | 217 | 4,990 | 0 |
| `js` | 151（5 件ごとに 1 件） | 48 | 103 | 96 | 0 |
| `wasm-gc` | 151（同上） | 47 | 104 | 47 | 0 |
| `wasm`（wasip1） | 151（同上） | 53 | 98 | 53 | 0 |
| `wasip2` | 151（同上） | 53 | 98 | 53 | 0 |
| `component` | 26（`main` のないライブラリ） | 8 | 18 | 8 | 0 |

拒否は、終了コードと診断の文が一致したことを表す。

`5d92ee4c` と、WASI の操作の表を直した版との比較は標本だけで行い、142 件（native 13、js 18、wasm-gc 18、
wasip1 と wasip2 が各 42、component 9）に差がなかった。全件の比較は統合ブランチの検証に任せる。

同じ `5d92ee4c` のコンパイラ自身（`compiler-bootstrap`）では、変更前の Stage 1 と変更後の Stage 1 が、変更後のソースから
同じ SHA-256 の Stage 2 を生成した。Stage 3 も一致する。Stage 2 の Core 関数は 4,572 個から 4,591 個になった。
増えたのは `features.shiki` と開発用の段で、上限の 8,192 を下回る。

## 既知の差

整理の途中で、以前からある Native の誤りを 1 つ見つけた。フィールドの関数型が利用者定義の効果を
持つレコードは、Native で `TypeMismatch` になる。`shapes.collect` が、Native の操作の表ではなく
コンパイラ自身の操作の表から利用者の操作の番号を数えるためである。本 ADR は生成結果と診断を
変えないため、この番号の付け方を残し、`shapes.collect` に理由を記した。`host.services` を使わない
出力先は、WASI も含めて、最終の操作の表から正しく数える。Native の修正は別の変更で行う。
