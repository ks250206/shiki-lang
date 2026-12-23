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

本 ADR の変更は整理だけで、生成結果を変えない。**Wasm ではまだどの機能も有効にしない。**
Runtime ABI 3、Slot ABI 3、Computational Provider ABI 1、Host Provider ABI 2、Core の wire 形式、
Stage 0 の凍結ファイルは変更しない。

## 機能の選択

`features.Features` は 3 つのレコードからなり、`shapes.Table` がそのまま運ぶ。

| レコード | 内容 | 選べる出力先 |
| --- | --- | --- |
| `Language` | 結果が普通の Core になる言語機能。15 個 | すべて |
| `Native` | `c_calls`、`slot_assertions`、`executor_entry` | Native だけ |
| `Host` | `services`、`streams` | Native だけ |

| 構成 | 使う経路 | 内容 |
| --- | --- | --- |
| `features.native()` | `--target native --pipeline core` | 全部 |
| `features.wasm()` | `wasm-gc`、`wasm`（wasip1）、`wasip2` | 今は `none()` と同じ |
| `features.none()` | JS、`component`、ブラウザ、コンパイラ自身（`compiler-bootstrap`） | なし |
| `features.portable(language)` | 上の `wasm()` と検証用の段 | `Language` だけ。`Native` と `Host` は常に偽 |

後続の Issue は `features.wasm()` で自分のフィールドを真にする。`portable` は `Language` しか
受け取らないため、この入口から `Native` と `Host` を有効にはできない。

Core には参照カウント、`Header`、`Slot`、`Descriptor` がない。Native の後段が lowering の後に
加える（ADR 0348）。したがって、それらを表すフラグも存在しない。

## 分類表

基準のコミットは `4b5e30dd` で、行番号もその版である。対象は `native_user` と、`compiler/hir.shiki` で
同じ値を運んでいた引数 `native` の 94 行で、宣言と受渡しを含む。

### 1. 出力先に依存しない言語機能

| フラグ | 有効にする処理 | 旧参照箇所 | 切り替える Issue |
| --- | --- | --- | --- |
| `coroutines` | async 関数、generator、async クロージャーのフレーム化と `await` | `lower.suspends_in` 1273、`await_task` 4239、`await_direct` 4270、`raw_expr` 5267・5289、`instances` 6055、`mono.row` 169 | [#638](https://github.com/ks250206/shiki-lang/issues/638) |
| `tasks` | `Task`、`Channel`、`std.sync` を `shapes.TASK_OPERATIONS` の抽象操作へ変換 | `lower.task_name` 4207、操作の登録（下記） | [#647](https://github.com/ks250206/shiki-lang/issues/647)。`Task` の結合・期限・選択は #638 が先に使う |
| `effect_rows` | trait オブジェクトのメソッドの効果、プレリュードのコールバックの効果 | `lower.declaration` 2136、`hir.configured_with` 141 | [#639](https://github.com/ks250206/shiki-lang/issues/639) |
| `cells` | `Cell` と `$cell.get`・`$cell.set`・`$cell.take` | `lower.invoke` 2801、`raw_expr` 5729、操作の登録（下記） | [#640](https://github.com/ks250206/shiki-lang/issues/640) |
| `numbers` | 64 ビット未満の整数を `Int` で、`U64` をプレリュードのレコードで、`F16`・`BF16` を `F64` で運ぶ | `lower.carried_width` 904、`is_u64` 911、`default_value` 2589、`invoke` 2795・2798、`u64_word` 3114、`range_case` 3144、`decision` 3385、`raw_expr` 5285・5286・5287・5348・5362・5368・5392・5787・5788・5789・5791・5792・5795、`shapes.lower` 176・178・179・180、`shapes.collect` 377（`U64` の予約）、`hir.configured_with` 223 | [#643](https://github.com/ks250206/shiki-lang/issues/643) |
| `operators` | 宣言した型の演算子、配列の要素ごとの演算、`**`、`Ord` による順序 | `lower.array_binary` 271、`mixed_binary` 503、`binary_expr` 523、`scalar_binary` 618・623、`typed_binary` 858、`updated` 880、`raw_expr` 5585 | #643 |
| `members` | 関連関数、trait 名で修飾した呼び出し、型引数を持つ関数値、`a?.b` | `lower.trait_receiver` 1988、`optional_access` 5118、`generic_function` 5205、`explicit_method` 5240、`raw_expr` 5440・5754・5799 | #643 |
| `conversions` | `parse`、`from`、`try_from`、`into` | `lower.invoke` 2856・2932、`raw_expr` 5548 | #643 |
| `formatting` | `Display` とすべての書式指定 | `lower.displayed` 2644、`formatted` 2695・2701・2714 | #643 |
| `collections` | 要素の型で選ぶプレリュードのメソッド、範囲の値、`in` | `lower.stepped` 1540、`basic_method` 2296、`invoke` 2965、`raw_expr` 5457・5576 | #643 |
| `records` | 契約付きレコード、newtype、フィールドの既定値、affine なレコード | `lower.inferred` 104、`default_value` 2601、`raw_expr` 5312・5430・5626・5659、`shapes.declaration`（affine） | #643 |
| `matching` | ワイルドカードのない整数の網羅 `match` | `lower.decision` 3266 | #643 |
| `diverging` | `Never`、`panic`、`todo`、`unreachable` | `lower.raw_expr` 5429、`shapes.lower` 185 | #643 |
| `test_functions` | `@test` の関数を普通の関数としても変換 | `lower.function` 5878 | #643 |
| `codecs` | Json・Toml・Yaml・Csv の静的コーデック | `lower.invoke` 2727、`cli.command` の `native &&`（同種のフラグ） | [#644](https://github.com/ks250206/shiki-lang/issues/644) |

### 2. Native だけの表現と ABI

| フラグ | 有効にする処理 | 旧参照箇所 | Wasm |
| --- | --- | --- | --- |
| `native.c_calls` | `extern "C"` を `$c.` の操作として登録し、`Unsafe` で許す | `lower.await_direct` 4307、`instances` 6030、`shapes.row` 127 | 使わない |
| `native.slot_assertions` | 失敗した `assert` が被演算子を Slot から描画する Core の形 | `lower.lower_assert` 656、`assertion` 701、`statement` 1260 | 使わない。診断は #641 が検証する |
| `native.executor_entry` | `main` のフレームをホストプロバイダーの実行器で始める | `lower.function` 5941 | 使わない。入口の駆動は #638 が決める |

### 3. ホスト操作

| フラグ | 有効にする処理 | 旧参照箇所 | Wasm |
| --- | --- | --- | --- |
| `host.services` | ファイル、プロセス、環境、端末、時計、乱数 | `lower.instances` 6027、`shapes.imports` 112、`shapes.row` 125 | 使わない。WASI の一覧 `shapes.Table.wasi` を [#648](https://github.com/ks250206/shiki-lang/issues/648) が広げる |
| `host.streams` | `Io.*` の stream。async 関数だけが待つ | 同上と `shapes.row` 121 | 使わない。#648 と [#649](https://github.com/ks250206/shiki-lang/issues/649) が WASI の操作として加える |

`shapes.imports` は操作の表をまとめて作っていた。今は `shapes.provided` が、操作の効果ラベルごとに
`State` を `cells`、`Async` を `tasks`、`Stream` を `host.streams`、その他を `host.services` に対応させる。
Native は 4 つとも真なので、順序と番号は変わらない。

### 4. 受渡しだけの箇所

`shapes.Table` の宣言（`shapes` 10）、`hir.configured_with` の引数と `shapes.collect` への受渡し
（`hir` 96・239）、`lower.native_user` の宣言と `native_checked` の表の作成（`lower` 6126・6150）、
`cli.command` の呼び出し（`cli` 1118）。関数名 `lower.native_user` は「Native の利用者プログラム」を
表す入口として残し、`lower.selected` に `features.native()` を渡す。

### 残した同種のフラグ

次のフラグは出力先に結び付くが、`native_user` とは独立しており、機能を束ねていない。

| フラグ | 意味 | 扱い |
| --- | --- | --- |
| `Table.bootstrap` | コンパイラ自身に必要なホスト操作と、その async | 分類 3。WASI も操作の表を得るために使う |
| `Table.wasi` | WASI の操作の一覧 | 分類 3。#648・#649 が広げる |
| `Table.library` | component の境界の値の表現 | 分類 2 に相当する component 専用の表現。Native では偽 |
| `close_fields` | フィールドの関数型を閉じた効果で検査する | 引数のまま。出力先の表現には影響しない |
| `cli` の `native`、`wasi`、`library` | 出力先の選択 | CLI の層に残す。共通の lowering には `Features` だけを渡す |

### フラグを持たない後続の Issue

| Issue | 理由 |
| --- | --- |
| [#641](https://github.com/ks250206/shiki-lang/issues/641) | トラップとスタックの検証。lowering を選ばない |
| [#642](https://github.com/ks250206/shiki-lang/issues/642) | プロバイダーの接続方針。リンクと emitter の選択 |
| [#645](https://github.com/ks250206/shiki-lang/issues/645) | `tensor.*` は無条件に Core になる。emitter の対応だけが不足 |
| [#646](https://github.com/ks250206/shiki-lang/issues/646) | `ad.*` も無条件に Core になる。変換を共通化する場合に、その Issue で `Language` に加える |
| #648、#649 | ホスト操作は `Language` ではなく WASI の表で選ぶ |

有効にする側の注意が 2 つある。

- `tasks` は `coroutines` を前提とする。中断する操作はフレームの中でしか待てない。
- `Task.sleep` は効果 `Clock` を伴うが、`Clock` の操作は `host.services` か WASI の表が登録する。どちらもない `wasm-gc` で許す方法は #638 と #647 が決める。

## Wasm の値と資源の所有権

### 普通の値

文字列、配列、レコード、ADT、クロージャー、`Cell`、フレーム、タスクの結果は Wasm GC の
`struct` と `array` で表し、寿命はエンジンの GC に任せる。

- `retain`、`release`、`Header`、`Slot`、`Descriptor` を Wasm に移植しない。相当する関数、フィールド、線形メモリの領域も作らない。
- ADR 0348 の生存解析のうち、Wasm が使うのは「中断をまたいで保存する値」の集合だけである。所有・借用・非所有の区別と、辺での複製・解放は Native だけの規約である。
- `Cell` は可変フィールドを 1 つ持つ `struct` で、複数の参照が同じ実体を指す。`$cell.take` は値を取り出してセルを空にする。Native では唯一の参照を更新関数に渡す役割もあるが、Wasm が引き継ぐのは、空のセルを読んだときの検査（[ADR 0148](0148-shared-mutable-cells.md)）だけである。
- GC は後始末の時刻を保証しない。観測できる解放を GC やファイナライザーに任せない。

Native は参照カウントが 1 の配列をその場で更新できる（[ADR 0272](0272-native-abi-and-ownership-conventions.md)）。
Wasm では値の共有を実行時に判定できないため、Wasm の emitter は、エスケープしないことを自分で示せる場合を除いて
複製する。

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

1. **`defer` と `errdefer` は言語の意味で動く。** 正常終了、早期 return、トラップ、取消の各経路で、登録と逆の順に 1 度ずつ実行する（[ADR 0269](0269-unified-early-exits-cleanup-and-postconditions.md)）。GC があっても省かない。
2. **閉じる操作は冪等か、2 度目を診断にする。** 番号を再利用しても古いハンドルが別の資源を閉じないように、ハンドルの状態は GC の値の側に置く。
3. **最初の失敗を保つ。** 後始末の失敗は、元のトラップと位置を置き換えない。
4. **閉じ忘れを隠さない。** ファイナライザーで回収しない。プログラムの終了時にホストが回収する資源は、言語の後始末として数えない。
5. **中断中の資源はフレームが持つ。** フレームを破棄するときは、再開ではなく取消の poll を行い、登録済みの後始末を実行してからフレームを捨てる（ADR 0351、ADR 0352 と同じ規則）。

## 検証

`main.shiki` の開発用の段 `lower --features NAME,…` と `emit-wasmgc --features NAME,…` は、選んだ
`Language` だけで 1 つのプログラムを変換する。公開の CLI には加えない。

`crates/shiki-cli/tests/selfhost_features.rs` は `Language` の全フィールドについて、次を確認する。
フィールドを増やすと、対応する例がない限り失敗する。

- その機能がないと拒否され、その機能だけで Core に変換できる。
- 登録される操作は `Console`、その機能自身の抽象操作（`$cell.*`、`TASK_OPERATIONS`）だけである。
- Core に `$c.`、`@host::`、`retain`、`release`、`Header`、`Slot`、`Descriptor` がない（`tasks` の不透明なハンドルの型だけは `@host::` を名前に含む）。
- `wasm-gc` の emitter が扱える Core は、`Console` だけを提供するホストで動き、期待した出力になる。扱えない Core は `SHK-B001` になる。

今の `wasm-gc` の emitter では、15 個の例のうち 13 個がそのまま動く。`cells` は `$cell.*` の生成（#640）、
`tasks` は async の `main` の入口と実行器（#638、#647）が残っている。例は各機能の代表であり、機能の全体が
動くことを示すものではない。たとえば `U64.to_string` の `int.unsigned_text` には対応する生成がない。

変更の前後の比較は `scripts/core_parity.py` で行う。2 つの Stage 2 で同じプログラムを変換し、
終了コード、診断、全出力ファイルをバイト単位で比べる。

`4b5e30dd` と本 ADR の Stage 2 の比較では、1,385 件のビルドと 5,247 個の出力ファイルに差がなかった。

| 出力先 | 対象 | 成功 | 拒否 | 比べたファイル | 差 |
| --- | --- | --- | --- | --- | --- |
| `native --pipeline core`（Core の要求とダンプ、オブジェクト、C、実行ファイル） | 755（ガイドの例、適合性テスト、`examples`、`benchmarks` の全件） | 538 | 217 | 4,990 | 0 |
| `js` | 151（5 件ごとに 1 件） | 48 | 103 | 96 | 0 |
| `wasm-gc` | 151（同上） | 47 | 104 | 47 | 0 |
| `wasm`（wasip1） | 151（同上） | 53 | 98 | 53 | 0 |
| `wasip2` | 151（同上） | 53 | 98 | 53 | 0 |
| `component` | 26（`main` のないライブラリ） | 8 | 18 | 8 | 0 |

拒否は、終了コードと診断の文が一致したことを表す。拒否には道具や書庫の不足を含めない。スクリプトは
それを失敗として扱う。

コンパイラ自身（`compiler-bootstrap`）では、変更前の Stage 1 と変更後の Stage 1 が、変更後のソースから
同じ SHA-256 の Stage 2 を生成した。Stage 3 も一致する。Stage 2 の Core 関数は 4,572 個から 4,591 個になった。
増えたのは `features.shiki` と開発用の段で、上限の 8,192 を下回る。

## 既知の差

整理の途中で、以前からある Native の誤りを 1 つ見つけた。フィールドの関数型が利用者定義の効果を
持つレコードは、Native で `TypeMismatch` になる。`shapes.collect` が、Native の操作の表ではなく
コンパイラ自身の操作の表から利用者の操作の番号を数えるためである。本 ADR は生成結果と診断を
変えないため、この番号の付け方を残し、`shapes.collect` に理由を記した。`host.services` を使わない
出力先は、登録した操作から正しく数える。修正は別の変更で行う。
