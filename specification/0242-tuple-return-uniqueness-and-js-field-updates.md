# ADR 0242 — タプル返却の一意性要約と JavaScript のフィールド配列その場更新

採用。対象は一意性推論（`crates/shiki-interpreter/src/uniqueness.rs`、[ADR 0105](0105-uniqueness-inference.md)）と JavaScript バックエンド（`crates/shiki-cli/src/backend/javascript/`、[ADR 0113](0113-javascript-in-place-updates.md)・[ADR 0171](0171-javascript-handed-values.md)）である。言語の意味、構文、プログラムの出力は変えない。

```shiki
struct Boxed { items: Array[Int] }

fn swap_pair(mut a: Array[Int], mut b: Array[Int]) -> (Array[Int], Array[Int]) {
  a[0] = 9
  b[0] = 8
  (a, b)
}

fn push_field(mut x: Boxed, v: Int) -> Boxed {
  x.items = x.items.push(v)
  x
}

fn main() effects { Console } {
  let (x, y) = swap_pair([1, 2], [3, 4])
  println(x)
  println(y)
  let b0 = Boxed { items: [10] }
  let b1 = push_field(b0, 20)
  println(b0.items)
  println(b1.items)
}
```

```text title="実行結果"
[9, 2]
[8, 4]
[10]
[10, 20]
```

## 背景

- **Issue #271**：`let (a1, t1) = merge_sort_helper(arr, temp, ...)` のようにタプルで複数の配列を返す再帰関数で、一意性推論の `return_summary` がタプル返却をまとめて 1 つの集合として扱っていたため、`a1` と `t1` が互いに記憶域を共有する誤検知を起こし、`--explain` が `bench/sort.shiki:65` に誤った `SHK-B005` 注記を出していた。
- **Issue #272**：JavaScript 出力で `x.f = x.f.push(v)` / `x.f[i] = v` を実行するとき、`x` が一意な束縛（`OWNED`）であっても `x.f` への更新がフィールド配列全体を毎回コピーしており、20 万要素の配列をフィールドに持つ構造体への 1 万回更新が約 70 秒かかっていた。

## 決定

### タプル返却の要素別要約（#271）

- `uniqueness.rs` の関数返却要約に、タプルの各要素スロットがどの引数に由来しうるかを追跡する固定点解析（`TupleSummaries` / `compute_tuple_summaries`）を加える。クロージャーが捕捉した引数や、`while` / `for` ループ内の連鎖代入も固定点まで追跡する。
- `let (a, b) = f(x, y)` の分解束縛では、要素ごとの要約に従って個別の由来集合を割り当てる。タプル全体が別経路（`if` 分岐など）で非タプルと合流した場合は従来どおり保守的に全引数の和へ落とす。

### JavaScript のフィールド配列その場更新（#272）

- `runtime.mjs` に所有権付き場所更新ヘルパー（`ownedPlaceMethod` 等）と、所有権印（`OWNED`）の伝搬規則を加える。
- `x` が所有（`OWNED`）かつ共有コピーが存在しない場合に限り、`x.f = x.f.push(v)` や `x.f[i] = v` が `x.f` を直接更新する。共有コピー（スナップショット）が存在する場合は、更新前にコピーして値意味論を守る。

## 計測

- **#271**：`shiki build benchmarks/langarena/main.shiki --target native --explain` で `bench/sort.shiki:65` の誤検知 `SHK-B005` が解消した。
- **#272**：20 万要素の配列フィールドを持つ構造体への 1 万回更新テスト（`field_updates_mutate_in_place_and_preserve_shared_copies`）が約 70 秒から **0.23 秒** になった。

## 試験

- `crates/shiki-interpreter/tests/uniqueness.rs`：タプル返却で要素ごとに別個の引数を返す再帰関数の非共有判定と、同じ引数を両要素に返す場合の保守的な共有検知を確認する。
- `crates/shiki-cli/tests/javascript.rs`：`field_updates_mutate_in_place_and_preserve_shared_copies` で 20 万要素のその場更新速度と共有コピーの不変性を確認する。
