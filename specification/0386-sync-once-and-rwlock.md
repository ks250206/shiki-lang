# ADR 0386 — `std.sync` の `Once` と `RwLock` の採否

- **状態** 採択
- **日付** 2026-12-24
- **対象** [#708](https://github.com/ks250206/shiki-lang/issues/708)（`std.sync` の1回だけの非同期初期化と `RwLock` の評価）

## 背景

`std.sync` には `Channel`、`Watch`、`Broadcast`、`Mutex`、`Semaphore`、`Atomic` の標準ラッパーがあるが、
接続やファイル読み込みのような**効果のある非同期処理を1回だけ実行して共有する**手段がなかった。
`Mutex.new(initial)` と `Mutex.with(m, update)` の `update` は純粋な同期関数なので、`Task.sleep` や
`Console`、ホスト I/O を含む初期化を `Mutex.with` の内側に書けない。利用者が `Atomic` と `Watch` を
自前で組み合わせると、失敗の再試行、初期化中タスクの中止、再入を正しく扱うのは難しい。

一方、読み取りが多い共有値は `Watch.get` で読めるため、`RwLock` の不足は小さい可能性がある。
#708 では `RwLock` をすぐ実装せず、`Watch` と `Mutex` で足りない例や性能差を評価して ADR で採否を決める
ことが求められた。

## 決定

### 1. `std.sync` に `Once[T]` を追加する

`crates/shiki-syntax/std/sync.shiki` に、既存の `Mutex` と `Semaphore` だけを使って `Once[T]` を実装する。
新しいホスト操作、Runtime ABI、Host Provider ABI、Native Core のコンパイラ命令は追加しない。
`Watch` は CLI の `sync_api` が用意する拡張なので標準モジュール本体では使わず、素の
`shiki_syntax::load` と `shiki_interpreter::load` でも `import std.sync` が解決できるようにする。
そのため、`Mutex` と `Semaphore` が動く実行先（標準インタープリター、Native AOT とその
`--pipeline core`、ネイティブ/WASI の協調スケジューラー、JavaScript、Playground）で同じ実装が動く。

公開する API は既存の `std.sync` の接頭辞方式に合わせる。

```shiki
pub struct Once[T] { /* value: Mutex[Option[T]], gate: Semaphore */ }
pub async fn once[T: Send + Sync]() -> Result[Once[T], String] effects { Async }
pub async fn once_get_or_try_init[T: Send + Sync](
  once: Once[T],
  init: async fn() -> Result[T, String] effects { Async | e },
) -> Result[T, String] effects { Async | e }
pub async fn once_get_or_init[T: Send + Sync](
  once: Once[T],
  init: async fn() -> T effects { Async | e },
) -> Result[T, String] effects { Async | e }
```

- **値の共有**: 値は型付き `Mutex[Option[T]]` に `None` で作り、初期化成功時に `Mutex.with` で
  `Some(v)` に置き換える。初期化済みの読み取りも `Mutex.with` で純粋な読み取り関数を呼ぶので、
  初期化の途中で止まることはない。`Ok` の値は `Mutex[T]` や `Channel` と同じ 64 KiB と所有権グラフの
  検査を受ける。`T` は `Send + Sync` を要求し、読み取りと書き込みの両方で複製できることを型で表す。
- **1回だけの実行**: 初期化は1許可の `Semaphore` の内側で行う。ゲートを取ったタスクは
  `Mutex[Option[T]]` がまだ `None` であることを確かめてから `init` を呼び、成功なら値を保存する。
  同時に来たほかのタスクはゲートを待ち、先頭が成功して解放したら `Mutex.with` で同じ値を読む。
  ゲートの取得後にもう一度確認するので、成功した初期化が複数回走ることはない。
- **失敗の再試行**: `init` が `Err` を返したときは値を保存していない。ゲートが解放されるので、
  待っていた次のタスクが同じ `init` を呼んで再試行する。エラーはキャッシュしない。
- **中止の引き継ぎ**: 初期化するタスクは `Semaphore.with` の内側で `init` を動かす。
  `Task.timeout` や `Task.select` の敗北、親のキャンセルで初期化タスクが中止されると、
  `Semaphore.with` が許可を返す（`defer` で await する必要はなく、Native Core の
  「`defer` の中では await できない」制約にもあわない）。待っていたタスクがゲートを取って初期化を引き継ぐ。
  値の保存が完了した後に中止されても保存済みの値は残り、完了前に中止された場合は次の呼び出しが再試行する。
- **再入**: 初期化の途中で同じ `Once` を求める呼び出しは、そのタスクがすでに持っている1許可のゲートを
  待つことになる。ほかに進めるタスクがなければランタイムのデッドロック検出が働き、
  `Semaphore.with` の取得が `Err("deadlock: every task is waiting on a channel or lock")` で返る。
  `std.sync` はゲート取得のこのエラーを `Err("once: re-entrant initialization")` に正規化する。
  黙って止まることはない。
  - この診断は純粋な Shiki の合成で得るため、タスク固有の識別子を公開しない。タスクIDや
    タスクローカルな再入フラグを入れれば「別タスクではなく同じタスク」を即座に判定できるが、
    そのためには新しいホスト操作を全ターゲットとコンパイラ、C ランタイム、ABI に追加する必要がある。
    `Once` の利用で必要なのは通常の成功・失敗・中止経路の正しさであり、再入は誤用なので、
    今回は実行先を増やさずに既存のデッドロック検出と正規化で明確なエラーを返す方を採る。
  - 再入したタスクが `Task.timeout` の中にいる場合は、ランタイムの規則どおり `Err("timeout or cancellation")`
    が先に返る可能性がある。失敗・中止・再入のいずれでも待ちが解放され、値は保存されない。

### 2. 同期機能の対応表をガイドに追加する

`docs/src/content/docs/guide/concurrency.md` と `docs/src/content/docs/en/guide/concurrency.md` に
`Once` の説明と、ほかの言語の機能との対応表を追加する。

| ほかの言語 | Shiki での書き方 |
| --- | --- |
| `sync.Once` / `OnceLock` | `sync.once` と `sync.once_get_or_try_init` / `sync.once_get_or_init` |
| `RwLock` | 読み取り専用の共有値は `Watch` と `Watch.get`、更新と読み取りは `Mutex[T]` と `Mutex.with` |
| `WaitGroup` | `Task.all(items, limit, worker)` または `Task.join(...)` |
| `Condvar` | `Channel.send` / `Channel.recv`、最新値の変化待ちは `Watch.changed(w, seen)` |

`WaitGroup` は親がすべての子の完了と後始末を待つ構造化タスクで足りる。`Condvar` は待つ条件を
`Channel` の送受信や `Watch` の世代で明示でき、同じ `Mutex` と組み合わせて条件付き待ちを書ける。
どちらも専用のプリミティブは追加しない。

### 3. `RwLock` は今は実装しない

`Watch` と `Mutex` で足りる場面、性能差が出うる場面を次に整理し、現時点では専用の `RwLock` を
追加しないと判断する。

#### `Watch` と `Mutex` で足りる場面

1. **読み取りが多い設定やレジストリのスナップショット**: 書き手が新しい不変値を `Watch.send` し、
   読み手は `Watch.get` で最新の値を読む。読み手は論理的な待ちをせず、世代も `Watch.version` で分かる。
   書き込み同士の競合が必要なら、書き手側を `Mutex` で直列化するか `Atomic.compare_exchange` で CAS する。
2. **まれな更新と多数の読み取り**: 不変のスナップショットを `Watch` に載せる copy-on-write 方式なら、
   読み手はロックを取らず、書き手だけが新しいスナップショットを作って公開する。`Mutex[T]` は
   読み書きを排他するが、読み手が `Mutex.with` で現在値を取り出してすぐ手放せば、更新がまれな間は
   待ちは短い。複数フィールドの一貫した読み取りも、スナップショットなら1つの値として読める。
3. **短い排他更新と読み取り**: `Mutex.with(m, fn(s) { ... })` は現在値を読み、次の値と結果を返す。
   更新の途中で中止された場合も前の値を保つ。読み手も `Mutex.with(m, fn(s) { (s, value) })` で
   同じ不変条件の下で読める。`Mutex.with` の中では await できないが、非同期の準備や通信は
   ロックの外に置ける。

#### 専用の `RwLock` が有利になりうる場面（未計測の候補）

1. **64 KiB を超える、またはコピー費用が大きい共有状態**: `Watch` の値は 1 件 64 KiB までで、
   更新のたびに値の保存と所有権グラフの検査が走る。大きな配列を小さな更新で頻繁に書き換え、
   多数の読み手が同時に読む場合は、スナップショットのコピーを避けつつ読み手を並行に通す
   `RwLock` が有利になりうる。ただし、その状態を `Mutex` で守ったときの読み手の待ち時間を
   測ったデータはまだない。
2. **読み取りロックを await をまたいで保持する API**: `Mutex.with` はスコープ付きなので、
   読み取りを複数の await にまたがって保持する用途は書きにくい。`Watch.get` は値を複製して返すので
   長い読み取りロックは不要であり、参照のまま保持したいという要求が実際に生じた場合に初めて
   専用の読み取りガードが必要になる。
3. **公平性や書き手待ちの制御**: 現在の `Mutex` と `Semaphore` は来た順に許可を渡す。
   読み書きの優先度を切り替える要件は確認されていない。

#### 判断と再検討の条件

`RwLock` を追加すると、新しい共有ハンドル型、`Mutex`/`Semaphore` と同様の待ち・デッドロック・
キャンセル規則をインタープリター、Native Core の C ランタイム、協調スケジューラー、JavaScript、
Wasm の各実装に揃える必要があり、コンパイラの型検査と lowering にも手を入れることになる。
`Watch` は読み取りに論理的なロックを取らず、`Mutex` は読み書きの相互排他と不変条件を守るので、
現時点の用途では十分であり、費用に見合う性能差の証拠がない。**採用しない。**

次のいずれかに当てはまる具体的なプログラムと計測が出たときに再検討する。

- `Mutex` で守った読み取りが多い共有値で、複数コアの読み手の待ちが実測でボトルネックになり、
  `Watch` のスナップショット方式では値の大きさ（64 KiB 超）や更新頻度によるコピー費用で解消できない。
- 読み取りガードを await をまたいで保持する API が標準ライブラリや実用例で必要になり、
  `Watch.get` の値の複製では意味論的に表現できない。
- 応用側の性能試験で `RwLock` を仮実装した場合の改善率と、各実行先に追加する実装・試験の費用が
  比べられるようになった。

## 影響

- `std.sync` を import したプログラムが `sync.once`、`sync.once_get_or_try_init`、`sync.once_get_or_init`、
  `sync.Once[T]` を使えるようになる。既存の `std.sync` の関数と型の意味は変わらない。
- `compiler/*.shiki`、`Cargo.lock`、`specification/stage0-seed.json`、その凍結ファイル、Runtime ABI と
  Host Provider ABI は変更しない。
- `RwLock` は実装しない。ガイドの対応表で代わりの書き方と再検討条件を示す。

## 試験

- `crates/shiki-interpreter/tests/concurrency.rs` の `once_initializes_once_and_handles_failure_cancellation_and_reentry`:
  インタープリターで、同時に呼ぶ複数タスクで初期化が1回だけ走ること、`Clock` と `Console` を含む
  非同期初期化、`Err` の後の再試行、`Task.timeout` で初期化タスクを中止したときの待ち手の引き継ぎ、
  再入の `Err("once: re-entrant initialization")` を確認する。
- `crates/shiki-cli/tests/fixtures/native_sync/once.shiki` と
  `crates/shiki-cli/tests/selfhost_sync.rs`: 同じプログラムをインタープリターと Native Core
  （`--pipeline core`、ワーカー数1と4、ASan/UBSan 付きを含む）で比べ、出力と終了コードが一致し、
  タスク・待ち手・ハンドル・メッセージ・タイマーの残りがないことを確認する。
- `crates/shiki-cli/tests/sync_channels_watch_broadcast.rs` の `once_initialization_edges_across_targets`:
  同じプログラムを `check`、インタープリター、ネイティブ、JavaScript、Wasm で比べる。
