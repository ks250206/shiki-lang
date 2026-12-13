---
title: SMT 証明項の独立検査と Lean 4
description: 整数の契約を Z3 なしで検査し、証明書から Lean 4 の定理を生成します。再帰するリストを Z3 で検証する例も紹介します。
---

整数の契約に違反する入力がないことを、小さな不等式の計算で確かめられる場合があります。ネイティブ CLI の `--proof-terms` は、この計算の手順を証明書に保存します。生成にも再検査にも Z3 は不要です。

## 2 倍すると元の数より大きくなるか

1 以上 100 以下の整数を 2 倍します。リポジトリの `examples/proof-terms.shiki` で試せます。

```shiki title="examples/proof-terms.shiki"
fn twice(n: Int) -> Int
  requires n >= 1
  requires n <= 100
  ensures result > n
{
  n + n
}

fn main() {
  assert twice(21) == 42
}
```

`result > n` に違反すると仮定すると、`n + n <= n` なので `n <= 0` です。事前条件から得られる `1 - n <= 0` と足すと `1 <= 0` となり、矛盾します。このとき 2 本の不等式に掛けた係数はどちらも 1 です。加算の結果が `Int` の下限を下回る場合と上限を超える場合も別々に調べます。

## 証明項を保存して再検査する

リポジトリのルートで実行します。

```sh
shiki run examples/proof-terms.shiki
shiki prove examples/proof-terms.shiki --profile strict --proof-terms --emit-certificate > terms.json
shiki prove examples/proof-terms.shiki --profile strict --proof-terms --certificate terms.json --format json
```

`status` は `kernel_checked`、`trust` は `kernel`、`solver` は `null` になります。証明書の `queries` で各関数の検証条件と次の値を確認できます。

- `witness` は事前条件を満たす入力の例です。`strict` で `twice` を検証したときは `[1]` です。事前条件が矛盾していると、この検査には通りません。
- `refutations` の各行は、違反が起こり得る経路ごとに、不等式に掛ける非負整数の列を記録します。検査器は元のファイルから検証条件を再生成し、各行の重み付き和で変数がすべて消え、正の定数が 0 以下になることを確かめます。

`twice` の `witness` を `[99]` に変えても成立します。`[0]` に変えたり、`refutations` の行を 1 つ削ったりすると、再検査に失敗します。ソースを変更した場合も、読み込んだ各ファイルの SHA-256 が一致しなくなります。

対象は整数の線形式、比較、真偽値、条件分岐などで表せる検証条件です。変数同士の積、除算、配列、浮動小数点の変数、列挙型の SMT 式は対象外です。変数は補助変数も含めて 16 個まで、分岐は展開後 128 通りまでです。証明が見つからない場合も検査は失敗します。その場合は [通常の検証](../proof/) で反例を探せます。

## Lean 4 で同じ検証条件を確かめる

先ほど変更した証明書を使う場合は、元に戻してから実行してください。Lean のバージョンは `formal/lean-toolchain` に合わせます。

```sh
shiki prove examples/proof-terms.shiki --profile strict --proof-terms --certificate terms.json --emit-lean > Proof.lean
(cd formal && lean ../Proof.lean)
```

最初のコマンドは証明書を再検査し、Lean のソースを出力します。2 番目のコマンドが Lean で証明を検査します。

- `admissible0` は `twice` の事前条件を満たす入力が存在することを示します。
- `refute0_0` などの定理は、証明書の係数を使って各経路で矛盾を導きます。
- `noViolation0` は、分岐ごとの不等式に展開する前の検証条件を Lean の `omega` で直接証明します。

Lean で確認できるのは生成した定理です。Shiki のソースを検証条件へ変換する処理や、Rust 実装と Lean モデルの同値性には別途検証が必要です。`--emit-lean` は実行時の関数の検証条件を出力します。[自然数の定理](../kernel/)は Shiki の等式カーネルで検査します。

## カーネルで閉じない検証条件の証拠

変数同士の積、量化子、配列、列挙型を含む検証条件は、`--trust` で証拠の強さを選んで検査できます。次の `square` は積 `x * x` を含むため、既定の `--proof-terms` では失敗します。

```shiki
fn square(x: Int) -> Int
  requires x >= 0
  requires x <= 1000
  ensures result >= 0
{
  x * x
}
```

```sh
shiki prove square.shiki --proof-terms --trust checked --format json
```

関数ごとに、次の段階のうち最も強いものを報告します。

| `trust` | `status` | 根拠 |
| --- | --- | --- |
| `kernel` | `kernel_checked` | 上で説明した不等式の係数 |
| `lean-checked` | `lean_checked` | 出力した Lean 4 の定理を、この実行中に Lean がタクティクで閉じた |
| `proof-tree-checked` | `proof_tree_checked` | Z3 の証明木を、Shiki が推論ごとに Z3 なしで再検査した |
| `solver-trusted` | `verified` | `--solver z3,cvc5` などで選んだ全ソルバーが unsat と答えた |

`--trust checked` は上の 3 段まで、`--trust solver` は 4 段すべてを受け入れます。要求より弱い証拠しかない関数は失敗し、`reason` に各段の理由（`Lean: unavailable` など）が並びます。カーネル以外の証拠を `kernel_checked` と表示することはありません。`--emit-certificate` はスキーマ 3 の証明書を書き、証明木を含めます。`--trust checked --certificate` で再検査すると、証明木は Z3 を起動せずに検査されます。

`--emit-lean` を付けると、一般の検証条件も Lean 4 の定理として出力します。Lean が見つかれば一度だけ検査し、タクティクで閉じなかった定理だけを `sorry` にします。ファイル末尾のコメントに、閉じた数と `sorry` の数をまとめます。Lean は実行したディレクトリの `lean-toolchain` に従うので、`formal/` で実行すると、そこで検査するのと同じ版でタクティクを試します。

## 再帰するリストの2番目の要素を調べる

再帰する列挙型の検証には、Z3 を使う通常の `prove` を使います。次の関数は 2 番目の値が正ならその値を返し、それ以外の場合は 0 を返します。

```shiki title="examples/recursive-adt.shiki"
enum List[T] {
  Nil,
  Cons(T, List[T]),
}

fn second(xs: List[Int]) -> Int
  ensures result >= 0
{
  match xs {
    Cons(_, Cons(n, _)) if n > 0 => n,
    _ => 0,
  }
}

fn main() {
  assert second(Cons(3, Cons(7, Nil))) == 7
  assert second(Cons(3, Nil)) == 0
}
```

```sh
shiki run examples/recursive-adt.shiki
shiki prove examples/recursive-adt.shiki --profile strict --format json
```

`List[Int]` の長さに上限を設けず、パターンで取り出す各段の値に `Int` の範囲を課します。`if n > 0` を外すと、2 番目が負のリストが反例になります。ここでの信頼範囲は `solver-trusted` です。

型引数が同じ直接再帰と、再帰しない列挙子が必要です。相互再帰、`Option` などを介した再帰、展開するたびに型引数が膨らむ場合は対象外です。型の再帰と関数の再帰は別々に扱います。関数自身を呼ぶ場合は [減少尺度](../strict/) が必要です。

## 分岐・相互再帰と定数の丸めを再検査する

[分岐ごとの代入と相互再帰](../proof/)の例でも、検証条件が整数の線形式と真偽値に収まる場合は `--proof-terms` を使えます。さらに、有限の `F64` 定数を使う `abs`、`sqrt`、剰余、符号反転、比較、`is_finite`、[丸め方向を指定した型変換](../strict/) に対応しています。

```sh
shiki prove examples/mutual-contracts.shiki --profile strict --proof-terms --emit-lean > Contracts.lean
shiki prove examples/ieee-rounding.shiki --profile strict --proof-terms --emit-certificate > rounding.json
shiki prove examples/ieee-rounding.shiki --profile strict --proof-terms --certificate rounding.json --emit-lean > Rounding.lean
(cd formal && lean ../Contracts.lean && lean ../Rounding.lean)
```

浮動小数点の定数演算は値を求めてから線形式を検査します。証明書の `ieee` にその計算の検査条件が入ります。再検査では入力ソースから条件を再生成し、証明書の内容と照合します。Lean では `ieee` で始まる定理が、最小の正の非正規数 2⁻¹⁰⁷⁴ を単位にした整数で結果を検査します。平方根では、候補と隣の値の中点を二乗して、どちらに丸めるかを調べます。`F64` の引数を持つ関数や変数で指定する丸め方向の検証には Z3 を使ってください。
