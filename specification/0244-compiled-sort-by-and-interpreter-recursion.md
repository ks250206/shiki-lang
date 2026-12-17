# ADR 0244 — `sort_by` 比較子の高速化とインタープリターの自己再帰・文字列ループ実行

採用。対象はインタープリターの高速経路（`crates/shiki-interpreter/src/eval/numeric.rs`、`eval.rs`、`operations.rs`、[ADR 0236](0236-numeric-path-values.md)）とネイティブバックエンドの `sort_by` lowering（`backend.rs`、`compiled.rs.in`）である。言語の意味、トラップコード・位置、バックトレースは変えない。

```shiki
fn build_sum(mut xs: Array[Int], n: Int) -> Array[Int] {
  if n <= 0 { return xs }
  xs = xs.push(n)
  build_sum(xs, n - 1)
}

fn main() effects { Console } {
  let xs = build_sum([], 5)
  println(xs.sort_by(fn(a: Int, b: Int) { a - b }))
  let mut count = 0
  for c in "abあ".chars() { count += c.to_int() }
  println(count)
}
```

```text title="実行結果"
[1, 2, 3, 4, 5]
12549
```

## 背景

- **Issue #270**：`Array.sort_by` は毎比較（$O(N \log N)$ 回）ごとにクロージャー呼び出しと `Env` 構築を行っており、20 万要素の `Array[Int]` で `sort_by_key` の約 13 倍（インタープリター）〜 8 倍（ネイティブ）の時間がかかっていた。
- **Issue #268**：インタープリターの高速経路（`eval/numeric.rs`）は (a) ドット付きモジュール名（`bench.foo::bar`）の関数展開を `.` 判定で拒否しており、(b) 自己再帰関数と文字列操作（`for c in s.chars()`, `s.get(i).unwrap()`, `c.to_string()`, `s + t`, `s.len()`）に対応していなかったため、`Brainfuck::Recursion` が 300 秒でタイムアウトし、他 5 件も 300 秒を超えていた。

## 決定

### 1. `sort_by` と純粋クロージャーの高速実行（#270）

- `operations.rs` に `Operations::sort_by_fast` と `pub fn sort_indices` を設け、既定では従来の汎用実装へ委譲する。
- **インタープリター**：`eval/numeric.rs` に単一関数・クロージャー用レジスタ命令列（`FnTemplate` / `FnCache` / `FnScratch`）を追加し、`sort_by_compiled` で `Array[Scalar]`・`Array[Value]` の比較子を直接実行する。さらに `apply_compiled` を `Vm::apply` に接続し、`sort_by_key` / `map` / `filter` 等の純粋クロージャーも高速化する。
- **ネイティブ AOT**：`Array[Scalar]` および `Array[T]` に対するインラインクロージャー・名前付き関数比較子を直接 Rust クロージャーへ降格する（`sort_by_packed` / `sort_by_values`）。

### 2. インタープリターの自己再帰・文字列演算・所有権移動（#268）

- `callee` の名前正規化で最後の `::` 以降を判定するように修正し、ドット付きモジュール内関数のインライン展開を有効化する。
- `Shape::Str` と命令 `StrAdd` / `StrGetUnwrap` / `CharToStr` / `StrLen` / `StrNextChar` を追加し、`for c in s.chars()` を UTF-8 バイト走査で直接実行する。`StrLen` と `StrGetUnwrap` は `Text::char_len()` / `Text::char_at()` を使い、非 ASCII 文字列でも線形走査（ADR 0227）を保つ。
- 自己再帰呼び出しを `Op::CallSelf` にコンパイルし、プール化された明示的レジスタフレームスタック（`execute_ops_recursive`）で実行する。呼出し深さ上限（`SHK-R005`）は関数名スパンで判定し、キャンセル確認（`poll`）も行う。
- 配列レジスタの一時値追跡（`temps` / `pending`）と `Op::TakeArr` を追加し、`mut` 引数・パターン再束縛（`let mut x = x`）や構造体パターン分解で `Arc` の参照カウントが 2 以上に残る問題を解消する。
- `FnTemplate` にインライン展開された呼び出し先の PC 範囲（`inline_frames`）を保持し、エラー発生時のみ参照してインライン先および自己再帰フレームの正確なスタックバックトレースを復元する（通常実行時のオーバーヘッドはない）。

## 計測

- **#270（20 万要素 `Array[Int]`）**：
  - インタープリター：`sort_by` 1.76s → **0.086s**（20.5x、`sort_by_key` 0.063s 比 1.36x）。
  - ネイティブ：`sort_by` 0.37s → **0.028s**（13.2x、`sort_by_key` 0.047s 比 0.60x）。
- **#268（LangArena `run.js` 入力規模、インタープリター）**：
  - `Brainfuck::Recursion`: >300s タイムアウト → **153.1s**（完走）
  - `Binarytrees::Obj`: 348s → **~70s**（5.0x）
  - `Binarytrees::Arena`: 338s → **~58s**（5.8x）
  - `Calculator::Ast`: 463s → **~159s**（2.9x）
  - `Compress::LZWDecode`: 602s → **~10s**（60x）
  - `Etc::TextRaytracer`: 369s → **~176s**（2.1x）
  - `TARGET=interpreter ./benchmarks/langarena/test` 全 50 件 OK（**0.85s**）。

## 試験

- `crates/shiki-interpreter/tests/numeric_arrays.rs`：`self_recursive_functions_and_string_loops_match_reference` および `sort_by_compiled_fast_path_matches_reference_and_traps` で通常実行とデバッグ参照評価器の完全一致（出力・トラップコード・スパン・再帰深さ上限）を検証する。
- `crates/shiki-cli/tests/backends.rs`：`native_copy_structs_parallel_tasks_and_sort_by_match_interpreter` でネイティブ `sort_by` の出力・トラップ一致を検証する。
- `crates/shiki-cli/tests/cli.rs`：`runtime_trap_reports_backtrace_when_enabled` でインライン展開時のバックトレース維持を検証する。
