---
title: 等式の証明と有限状態機械
description: 自然数の等式を証明し、公理への依存を調べて証明書を再検査します。有限状態機械で禁止状態への経路も見つけます。
---

[Playground で証明を試す](../../playground/?example=kernel) を開き、「型検査」を押します。最初の定理の `n + 0` を `n + 1` に変えると、等式が成立せず `SHK-K001` になります。

## 値に依存する証明の型

`theorem` は定理を宣言します。次の `flip` は自然数 `x` と `y`、そして `x == y` の証明 `h` を受け取ります。3番目の引数の型は先に渡した2つの値で決まります。

```shiki
theorem flip(x: Nat, y: Nat, h: x == y): y == x by {
  symm
  exact h
}

theorem reverse(a: Nat, b: Nat, evidence: a == b): b == a by {
  apply flip(a, b, evidence)
}
```

`flip` のゴールは `y == x` です。`symm` で左右を交換し、`exact h` で手元の証明と一致させます。`reverse` では `x` に `a`、`y` に `b` を代入します。`evidence` が `a == b` の証明であることをカーネルが検査します。

論理式では自然数の変数・非負の整数リテラル・ベクトルの長さと要素・加算と等式が使えます。実行時の `Int` のオーバーフローについては [契約の静的検証](../proof/) を参照してください。

## ベクトルの長さで添字の型を決める

`Vector[Nat, n]` は長さ `n` の自然数列、`Fin[n]` は 0 以上 `n` 未満の添字を表します。どちらも証明の中で使う型です。次の例で、`v[i]` の添字の上限は `1 + n`、ベクトルの長さは `n + 1` です。和を正規化すると両者は一致します。

```shiki
theorem length(n: Nat, v: Vector[Nat, n + 1], i: Fin[1 + n]):
  v[i] + v.len() == 1 + n + v[i] by { simp }

theorem read(m: Nat, a: Vector[Nat, m + 1], j: Fin[a.len()]):
  a[j] + a.len() == 1 + m + a[j] by {
  apply length(m, a, j)
}
```

`read` を検査するとき、カーネルは `n` に `m` を代入してから `a` の型と `j` の型を順に確かめます。`i` の型を `Fin[n]` に変えると、上限が長さと一致せず `SHK-K001` になります。これらの型と定理は実行時には消去されます。

## 証明手順を組み立てる

| 手順 | ゴールの変化 |
| --- | --- |
| `rfl`、`simp` | 左右の自然数の和を正規化し、同じなら完了 |
| `symm` | 左右を交換 |
| `trans h` | `h` が `a == b` の証明なら、`a == c` を `b == c` に変更 |
| `exact h`、`apply f(a, b, h)` | 手元の証明や先に宣言した定理でゴールを閉じる |

```shiki
theorem commute(a: Nat, b: Nat): a + b == b + a by { simp }

theorem chain(a: Nat, b: Nat, c: Nat, first: a == b, second: b == c): a == c by {
  trans first
  exact second
}

fn main() effects { Console } {
  println(42)
}
```

```text title="実行結果"
42
```

定理は型検査の際に検査されます。実行時に残るのは `main` です。証明をプログラムの値として取り出すことはできません。

## 証明書を保存して再検査する

リポジトリのルートで実行します。Z3 は不要です。

```sh
shiki kernel examples/equality.shiki
shiki kernel examples/equality.shiki --emit-certificate > equality.json
shiki kernel examples/equality.shiki --certificate equality.json
```

証明書には元ファイルの SHA-256 と、各定理に対応する証明項が入ります。再検査では、ソースの版と定理の一覧を照合し、各規則を検査します。証明書の対象は1ファイルです。

`axiom` で公理を宣言すると、この公理を直接・間接に使う定理は `assumed` になり、依存した公理の名前が表示されます。公理を含むファイルは証明書の出力と `check --profile verified` に失敗します。

`kernel_checked` は自然数の等式を証明カーネルが検査したことを示します。`shiki prove --format json` では、定理と実行時の関数を別々に報告します。未注釈の関数は `typed` です。

## 有限状態機械を検査する

次のモデルでは、下書きからレビューを経て公開できます。レビューで下書きに差し戻すこともできます。

```json title="examples/workflow.json"
{
  "schemaVersion": 1,
  "states": ["draft", "review", "published", "withdrawn"],
  "initial": "draft",
  "transitions": [["draft", "review"], ["review", "draft"], ["review", "published"]],
  "terminal": ["published"],
  "forbidden": ["withdrawn"]
}
```

```sh
shiki model examples/workflow.json
```

`shiki model --help` で入力の形式を確認できます。`transitions` の要素は `{"from": "draft", "event": "submit", "to": "review"}` とも書けます。[`std.fsm`](../../reference/std/fsm/) の `Transition` を `Json.encode` した形と同じで、`event` は検査に影響しません。

この例では `safe` と到達できる3状態が返ります。`transitions` に `["review", "withdrawn"]` を加えると、禁止状態への最短経路 `draft → review → withdrawn` を返します。終了状態以外で遷移先がない場合は `deadlock` です。レビューと差し戻しを繰り返す可能性があるため、必ず公開されるという保証はありません。

## すべての経路でいつか公開されるか

同じ JSON の末尾で `"forbidden": ["withdrawn"]` の後ろにコンマを付け、次のオブジェクトの `temporal` プロパティを追加します。

```json
{
  "temporal": [
    {"op": "AG", "states": ["draft", "review", "published"]},
    {"op": "AF", "states": ["published"]}
  ]
}
```

| 演算子 | 状態集合について調べる条件 |
| --- | --- |
| `AG` | 到達できるどの状態も集合に含まれる |
| `AF` | 初期状態からどの経路を進んでも、現在または将来に集合内の状態に到達する |
| `AGAF` | 到達できる各状態から先で `AF` が成立する |

`shiki model examples/workflow.json` を再実行すると、最初の条件は成立します。2番目の条件では `trace` に `draft → review → draft`、`loopStart` に `0` が返ります。末尾から 0 番目に戻ってこの経路を繰り返せるためです。いつか必ず別の遷移を選ぶという公平性は仮定しません。

差し戻しの遷移を削除すると、どの経路でも公開に至ります。終了状態で条件が成立しない場合は `witness` が `terminal` になります。`from` は条件が破れる経路の開始位置を 0 始まりで示します。モデルが表す範囲での判定です。
