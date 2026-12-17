# ADR 0243 — ネイティブ AOT の高速ループ・非ボックス Copy 構造体・並列 Task 実行

採用。対象はネイティブ AOT バックエンド（`crates/shiki-interpreter/src/backend.rs`、`compiled.rs.in`、`portable.rs`、`array.rs`、`crates/shiki-cli/src/backend.rs`）である。言語の意味、診断コード・位置、出力順序は変えない。

```shiki
struct Vec3 { x: F64, y: F64, z: F64 }

fn add_vec(a: Vec3, b: Vec3) -> Vec3 {
  Vec3 { x: a.x + b.x, y: a.y + b.y, z: a.z + b.z }
}

async fn sum_chunk(start: Int) -> Int effects { Async } {
  let mut s = 0
  for i in 0..<100 { s += start + i }
  s
}

async fn main() effects { Async, Console } {
  let v = add_vec(Vec3 { x: 1.0, y: 2.0, z: 3.0 }, Vec3 { x: 4.0, y: 5.0, z: 6.0 })
  println(v.x.to_string() + "," + v.y.to_string() + "," + v.z.to_string())
  let parts = await Task.all([0, 100, 200, 300], 4, sum_chunk)
  println(parts)
}
```

```text title="実行結果"
5,7,9
[4950, 14950, 24950, 34950]
```

## 背景

Issue #269 の通り、LangArena 50 本におけるネイティブ AOT バイナリは Go 比の幾何平均で約 9.9 倍遅く、主な要因は次の 4 点にあった。

1. 最適化レベルが `-Copt-level=1` であり、ループ内の配列アクセスごとに `Value` のアンパック・境界チェック・スライス取得が繰り返されていた。また `Array[Scalar]` の `push`/`index` や同期関数の呼び出しが `Value` 経由でボックス化されていた。
2. スカラーのみからなる小構造体（`Vec3`, `Body`, `Sphere`, `Ray`, `Hit` 等）と `Option[CopyStruct]` が生成 Rust コード上で毎回ヒープ上の `Value::Record` / `Value::Variant` に割り当てられていた。また `match` の対象式を常に所有値としてクローンしていた。
3. ネイティブの `Task.all` / `Task.join` / `Task.zip` が単一スレッドのポーリングループで直列実行されており、`Matmul::T4/T8/T16` が並列化されていなかった。

## 決定

### 1. ループ最適化・直接呼び出し・`-Copt-level=2`

- ネイティブ AOT ビルドの既定最適化レベルを `-Copt-level=2` に引き上げる。
- `for` / `while` ループ内で不変な `Array[Scalar]` 参照・可変スライスをループ外へ巻き上げ（`find_loop_slices`、`SliceRef` / `SliceMut`）、毎反復の `Value` アンパックと `Arc::make_mut` を省く。
- 副作用を持たない葉関数やスカラー中心関数を `Value` を経由しない直接呼び出し関数（`{id}_n`）として生成する。

### 2. 非ボックス `Copy` 構造体（`NS{i}`）・`Option<Copy>`・借用 `match`

- 全フィールドがスカラーまたは他の非ボックス `Copy` 構造体であり、不変条件を持たない構造体に対して、`#[derive(Clone, Copy)]` の Rust 構造体 `NS{i}` を生成する（`from_v` / `into_v` と、既存 `Value::Record` へのヒープ割り当てなし書き戻し `write_to_v` を備える；等価比較等は必要に応じて `V` へ戻して行う）。
- `NativeTy`（`Scalar` / `Struct(id)` / `Option(Box<NativeTy>)`）をローカル変数・引数・返り値・`Array[NS{i}]` 要素更新・`Option` の `unwrap`/`is_some`/`is_none`/`match` 全体に適用する。
- `match` の対象式がローカル変数 `Var` または `Index(Var, i)` の場合、値全体ではなく参照（`&Value`）を借用して分岐し、不要な `Arc` クローンを避ける。

### 3. マルチスレッド `Task.all` / `Task.join` / `Task.zip`

- `Value` が完全に `Send + Sync` であることを活かし、純粋同期で実行可能な `async fn` に対して `async fn {id}`（`Task.select` 等の協調スケジューリング向け `Mode::Task`）に加えて同期版 `{id}_sync` を生成し、`Task.all` / `Task.join` / `Task.zip` で `portable::run_parallel_batch` を `std::thread::scope` で並列実行する。
- 各ワーカースレッドは `big_stack` が登録する `STACK_SIZE` とスタック下限初期化（`register_worker_stack`）を共有し、深い再帰でもメインスレッドと同様に `SHK-R005` を検出する。
- ユーザー定義の TLS 効果ハンドラが有効な場合（`has_tls_handlers()`）は安全に従来の単一スレッド経路へフォールバックする。
- 結果配列と標準出力はタスクの引数順で合流する。失敗時はインタープリター（`eval/tasks.rs`）と同様に共有キャンセルフラグ連鎖（`PARALLEL_CANCEL` / `CANCEL_CHAIN`）で兄弟および入れ子のワーカーを速やかに中断し、引数順で最初の非 `SHK-R009` エラーを報告する。ワーカー数上限（`SHK-R005`）も同一に検査する。

## 計測

LangArena `run.js`（ネイティブ、ベンチマーク本体無改変、50/50 OK、合計 **451.3 秒**）の主な改善：

- `Hash::SHA256`: 100.1s → **3.24s**（30.9x）
- `Matmul::T8`: 48.0s → **1.45s**（33.1x）、`Matmul::T16`: 48.2s → **1.53s**（31.5x）、`Matmul::T4`: 47.8s → **2.42s**（19.8x）、`Matmul::Single`: 47.5s → **9.23s**（5.1x）
- `Etc::TextRaytracer`: ~135s → **5.62s**（24.0x）
- `Compress::LZWDecode`: 148.2s → **10.98s**（13.5x）
- `Etc::Sieve`: 76.1s → **7.64s**（10.0x）
- `CLBG::Nbody`: 91.2s → **14.26s**（6.4x）
- `Brainfuck::Recursion`: ~125s → **34.00s**（3.7x）
- `Calculator::Ast`: ~50s → **14.27s**（3.5x）
- `Etc::NeuralNet`: ~75s → **26.06s**（2.9x）
- `Binarytrees::Arena`: 37.4s → **13.42s**（2.8x）

## 試験

- `crates/shiki-cli/tests/backends.rs` の `native_copy_structs_parallel_tasks_and_sort_by_match_interpreter` で、非ボックス `Copy` 構造体・`Option<Copy>`・`Array[CopyStruct]` 更新・借用 `match`・`Task.all`/`Task.join`/`Task.zip` の結果と出力順序・失敗時のトラップ一致をインタープリターと比較検証する。
- `benchmarks/langarena/test` で全 50 件 OK を確認する。
