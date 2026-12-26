---
title: 構造体の不変条件と配列の境界
description: try_from で複数のフィールドを検査します。配列の添字と関数の事前条件を Z3 で検証し、空配列の反例を確認します。
---

## 複数の値をまとめて検査する

始点と終点のある区間では、始点が終点を超えてはいけません。この条件を構造体の最後に `invariant` で書きます。

```shiki
struct Interval {
  lo: Int,
  hi: Int,
  invariant lo <= hi
}

fn main() effects { Console } {
  match Interval.try_from(2, 5) {
    Ok(x) => println(x.hi - x.lo),
    Err(e) => println(e),
  }
  println(Interval.try_from(7, 5))
}
```

```text title="実行結果"
3
Err("Interval invariant failed")
```

`Interval.try_from(lo, hi)` は宣言順に値を受け取り、`Result[Interval, String]` を返します。条件を満たさない値を `Err` として扱いたいときは `try_from` を使います。

フィールドが見える場所では、構造体リテラル `Interval { lo: 2, hi: 5 }` と更新構文 `Interval { hi: 9, ..x }` でも値を作れます。どちらも値を作るときに条件を確かめ、満たさなければ `SHK-R004`（`Interval invariant failed`）で停止します。フィールドがすべて定数のリテラルは、コンパイル時に確かめます。`Interval { lo: 7, hi: 5 }` は `SHK-T012` です。フィールドの代入 `x.lo = 7` は条件を確かめずに値を変えるので、`SHK-T012` になります。CSV や JSON はまず通常の構造体に読み込み、次に `try_from` を呼んでください。

```shiki
struct Interval {
  lo: Int,
  hi: Int,
  invariant lo <= hi
}

fn widen(x: Interval, by: Int) -> Interval {
  Interval { hi: x.hi + by, ..x }
}

fn main() effects { Console } {
  let x = widen(Interval { lo: 2, hi: 5 }, 3)
  println((x.lo, x.hi))
}
```

```text title="実行結果"
(2, 8)
```

`widen(x, -7)` は終点が始点より小さくなるので、`SHK-R004` で停止します。

`shiki prove` は、リテラルと更新構文で作る値が条件を満たすことを `invariant` という義務として確かめます。

大文字から始まる通常の構造体に、フィールドを 1 つ以上と、最後に 1 つの純粋な `Bool` 式を書けます。条件は `&&` で組み合わせます。式の評価中に起きた整数オーバーフローはトラップになるので、先に範囲を確かめます。

## 実行時の検査が省かれる場所を確かめる

直前の分岐などから条件が必ず成り立つと分かる検査は、コンパイラが実行ファイルから省きます。書き方も結果も変わりません。

```shiki
newtype Percent = Int where self >= 0 && self <= 100

fn next(x: Int) -> Result[Percent, String] {
  if 0 <= x && x < 100 {
    Percent.try_from(x + 1)
  } else {
    Percent.try_from(x)
  }
}

fn main() effects { Console } {
  println(next(41).is_ok())
  println(next(-1).is_ok())
}
```

```text title="実行結果"
true
false
```

`shiki build percent.shiki --target native --explain -o percent` は、検査ごとに `SHK-B008` の注記を出します。

```text
percent.shiki:5:5: note[SHK-B008]: check of 'Percent' elided: proven by contextual linear facts (trap-free)
percent.shiki:7:5: note[SHK-B008]: check of 'Percent' retained: unproven
```

5 行目では `0 <= x && x < 100` から `x + 1` が 1 以上 100 以下と分かるので、検査は残りません。7 行目の `x` は範囲外の値なので、検査が残って `Err` を返します。

判定には、分岐の条件とその否定、`requires`、`assert`、ほかの篩型の値や `invariant` のあるフィールド、整数リテラル、`const N: Nat` の値、`x + 1` のような計算を使います。足し算、引き算、定数倍と、除数の符号が分かる割り算を扱います。

条件が成り立つだけでは省きません。条件の計算がトラップしないことも必要です。`newtype Next = Int where self + 1 > 0` は、`x > 0` を確かめた後でも `x` が `Int` の最大値なら `self + 1` がオーバーフローします。検査は残り、`SHK-R001` で停止します。`x < 9223372036854775807` も確かめれば省けます。

検査が残るときの理由は次のとおりです。

| `retained:` の後の表示 | 対処 |
| --- | --- |
| `unproven` | 呼び出しの前に条件を確かめる。確かめる必要がなければそのままでよい |
| `potential Int overflow in predicate` | 値の範囲を先に絞る |
| `potential division by zero or overflow in predicate` | 除数が正であることを先に確かめる |
| `non-linear / unsupported expression` | 変数どうしの積や文字列の条件は対象外 |
| `function call in predicate` | 条件を式で直接書く |
| `solver budget exceeded` | 条件が長すぎる。検査は通常どおり働く |
| `in recursion, …` | 再帰の中では呼び出しの深さを保つために残す |
| `a field can hold a value of any depth, …` | 再帰する型や関数をフィールドに持つ型では、値の深さを保つために残す |
| `the failure branch uses …` | 失敗側の分岐を拒否するターゲットがあるために残す |

`unreachable: no path runs this code` は、省いた検査の失敗側だけから届く検査を示します。表示はネイティブコードについてのものです。Core JS と `--target interpreter` も同じ規則に従います。Wasm のターゲットでは、各関数が残りのスタックも調べるため、すべての検査が残ります。

判定は Z3 も `shiki prove` の結果も使わず、同じソースからは同じ結果になります。比較のために `SHIKI_OPT_DISABLE=refinement-elision` ですべての検査を残せます。規則の詳細は [ADR 0404](https://github.com/ks250206/shiki-lang/blob/main/specification/0404-deterministic-refinement-elision.md) にあります。

## 要素の型によらず条件を満たす

`Batch[T]` の要素が整数でも文字列でも、少なくとも 1 件のデータを要求します。自動生成される `Batch.try_from[T]` の戻り型は `Result[Batch[T], String]` です。

```shiki
struct Batch[T] {
  values: Array[T],
  invariant !values.is_empty()
}

fn main() effects { Console } {
  match Batch.try_from([5, 7]) {
    Ok(b) => println(b.values[0]),
    Err(e) => println(e),
  }
  println(Batch.try_from[String]([]))
}
```

```text title="実行結果"
5
Err("Batch invariant failed")
```

総称型でも条件の型と純粋性は宣言時に検査され、実行時は渡した値ごとに条件を確かめます。空配列からは要素の型を推論できないので、2 回目は `[String]` を明示しました。アフィン構造体には不変条件を指定できません。

## 組成の電荷中性を確かめる

[Playground で組成を変える](../../playground/?example=neutrality)

同梱の `examples/neutrality.shiki` は、Li が +1、Ge が +4、P が +5、S が −2 という形式酸化数モデルを使います。各個数は 1〜1,000,000 の整数に制限します。Li₁₀GeP₂S₁₂ の正電荷は 10 + 4 + 10 = 24、負電荷の大きさは 2 × 12 = 24 です。Li の個数を 9 にすると `Err` になります。

```sh
./shiki run examples/neutrality.shiki
./shiki prove examples/neutrality.shiki --format json
```

`run` は個別の入力を検査します。`prove` は、`scaled_lgps` の倍率が 1 から 1,000 のどの整数でも `neutral` が真になることを調べます。検証範囲はこの整数式です。材料の安定性や導電率はここからは分かりません。

## 空配列の反例を見つける

次の例を `first.shiki` に保存します。

```shiki
fn first(xs: Array[Int]) -> Int
  ensures result == xs[0]
{
  xs[0]
}
```

`shiki prove first.shiki` を実行すると、`disproven` と反例が表示されます。

```text
first: disproven
  array bounds may fail at first.shiki:4:6
  counterexample: xs = []
unverified (1 functions, annotated functions, solver-trusted)
```

違反する位置は行と列で、反例は引数ごとの値で示します。構造体はフィールド名付き、`Option` は `Some(...)`、配列は先頭の 16 要素までを表示します。`--format json` では、`violations` の各要素に `line` と `column`、`counterexample.values` に引数ごとの `name` と `value` が入ります。SMT ソルバーの生のモデルは `counterexample.model` に残ります。`ensures` の前に `requires !xs.is_empty()` を加えると検証が通ります。

## 呼び出し先の事前条件を満たす

[Playground で実行する](../../playground/?example=bounds)

```shiki
fn read_at(xs: Array[Int], i: Int) -> Int
  requires i >= 0 && i < xs.len()
  ensures result == xs[i]
{
  xs[i]
}

fn last_sample(values: Array[Int]) -> Int
  requires !values.is_empty()
  ensures result == values[values.len() - 1]
{
  read_at(values, values.len() - 1)
}

fn main() effects { Console } {
  println(last_sample([7, 11, 13]))
}
```

```text title="実行結果"
13
```

`shiki prove examples/bounds.shiki` は、呼び出す側が `read_at` の事前条件を満たすこと、関数本体の添字が有効なこと、事後条件が成立することを確認します。`last_sample` の事前条件を外すと `callee precondition` の反例が得られます。

静的検証にはローカル CLI と PATH 上の Z3 が必要です。対象は不変の `Array[Int]` と `Array[Bool]` の引数、`len()`、`is_empty()`、添字、純粋な単相関数の直接呼び出しです。配列の更新、浮動小数点の配列、間接呼び出しなどは対象外で、未対応の検証は `unknown` です。`typed` は型検査のみを表します。[検証の範囲と停止性](../proof/) も確認してください。
