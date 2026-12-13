---
title: 不変条件と静的検証
description: ループを検証し、整数のオーバーフローを起こす入力を探します。条件付きの値の作り方も紹介します。
---

## ループが満たす条件を書く

`count` は `0` から始めて `n` に達するまで進みます。次の例を `count.shiki` に保存します。

```shiki title="count.shiki"
fn count(n: Int) -> Int
  requires n >= 0
  ensures result == n
{
  let mut i = 0
  while i < n
    invariant i >= 0 && i <= n
    decreases n - i
  {
    i += 1
  }
  i
}

fn main() effects { Console } {
  println(count(42))
}
```

```text title="実行結果"
42
```

`invariant` はループの開始時と各反復の終了時に成立する条件です。`decreases` は非負で、繰り返すごとに小さくなる整数です。ここでは `n - i` が毎回 1 ずつ減ります。再帰関数では、同じ関数を再び呼ぶたびに小さくなる式も指定できます。

## Z3 で確かめる

[Z3](https://github.com/Z3Prover/z3/releases) をインストールし、ターミナルで `z3 -version` が通るようにします。

```sh
shiki prove count.shiki
shiki check --profile verified count.shiki --format json
```

`count` は `proven`、注釈のない `main` は `typed` です。`verified` は対象となった関数の検証条件がすべて成立したという意味です。Z3 と検証条件への変換を信頼します。Lean で独立に証明したループの規則は [形式モデル](https://github.com/ks250206/shiki-lang/blob/main/formal/Shiki.lean) にあります。

## 反例から事前条件を見つける

```shiki title="next.shiki"
fn next(x: Int) -> Int
  ensures result > x
{
  x + 1
}
```

`shiki prove next.shiki --format json` を実行すると、`overflow` の反例として `x = 9223372036854775807` が見つかります。`ensures` の前に `requires x < Int.MAX` を追加して試してください。

| 結果 | 意味 |
| --- | --- |
| `proven` | 検証条件に違反する入力が存在しないと Z3 が判定 |
| `disproven` | 反例候補あり。ループ途中の抽象状態も含む |
| `unknown` | 未対応の式、Z3 の未導入、または判定不能 |
| `timeout` | 制限時間を超過。`--timeout-ms 5000` で関数ごとに設定可能 |
| `typed` | 型検査のみ。証明対象外 |

対象には純粋な `Int` と `Bool` の式、条件分岐、`assert`、不変条件を指定した `while` と `for`、量化子、停止性の尺度を指定した再帰などが含まれます。[配列の添字と純粋関数の直接呼び出し](../checked-records/)と、配列を作る・書き換えるコード（「配列を作り、書き換える」の節）も検査できます。[F64 の演算と型変換](../strict/)にも対応しています。間接呼び出しは対象外です。静的検証に成功した後も実行時検査を行います。

## 配列全体の性質を書く

`forall i: Int :: 条件` は「すべての整数 i で条件が成り立つ」、`exists i: Int :: 条件` は「条件を満たす i がある」という意味です。`a ==> b` は「a なら b」（`!a || b` と同じ）で、右結合です。

量化子は `requires`・`ensures`・ループの `invariant`・`assert` の中でだけ書けます。束縛できる型は `Int` と `Bool` です。量化子は検証専用（ghost）で、実行時には評価せず真として扱います。`==>` は実行時にも評価します。

`for` にも `invariant` と `decreases` を書けます。不変条件は各反復の開始時と最後の反復の後に成り立つ条件で、その時点のループ変数は「済んだ反復の数」です（範囲の `for` では次に処理する値、最後の後は上限）。配列の添字が必要なときは `for (i, x) in a.iter().enumerate()` と書きます。ループ内の `return` と `break` も検証します。

```shiki
fn find(a: Array[Int], x: Int) -> Int
  ensures result == -1 || (0 <= result && result < a.len() && a[result] == x)
  ensures result == -1 ==> forall i: Int :: 0 <= i && i < a.len() ==> a[i] != x
{
  for i in 0..<a.len()
    invariant forall j: Int :: 0 <= j && j < i ==> a[j] != x
  {
    if a[i] == x { return i }
  }
  -1
}
```

`return i` の時点で事後条件を確かめ、ループの後の `-1` では不変条件から「どの要素も x でない」ことを導きます。二分探索や最大値の例は `examples/quantifiers.shiki` にあります。

- 量化子の本体の添字にも範囲検査がかかります。`forall i: Int :: a[i] >= 0` は `array bounds` の反例になるため、`0 <= i && i < a.len() ==>` のように範囲を前提にします。
- 本体の整数演算は数学的な整数で扱い、オーバーフローは検査しません。本体では `ghost fn` と、再帰も早期 `return` もループも含まない関数を呼び出せます（次の節）。
- `a[i]` の形の添字は Z3 のトリガー（量化子を具体化する手がかり）として使います。
- 証明項（`--proof-terms`）と Lean 4 の出力は、量化子を含む関数にまだ対応していません。
- `return` を含む関数を呼び出す側では、呼び出し先の `ensures` を前提として使います。呼び出し先は個別に検証します。`continue` は未対応です。

## 配列を作り、書き換える

要素が `Int` と `Bool` の配列は、作る・書き換えるコードも検証できます。配列リテラル、`push`、`concat`、`slice`、`let mut` の配列、`a[j] = v` が使えます（[ADR 0083](https://github.com/ks250206/shiki-lang/blob/main/specification/0083-prove-arrays.md)）。`a.is_permutation_of(b)` は「`a` は `b` の並べ替え」（同じ要素が同じ個数ずつある）という意味の述語で、実行時にも評価します。

```shiki
fn insertion_sort(xs: Array[Int]) -> Array[Int]
  ensures result.is_permutation_of(xs)
  ensures forall i: Int :: forall j: Int :: 0 <= i && i < j && j < result.len() ==> result[i] <= result[j]
{
  let mut a = xs
  let n = a.len()
  for i in 0..<n
    invariant a.len() == n
    invariant a.is_permutation_of(xs)
    invariant forall p: Int :: forall q: Int :: 0 <= p && p < q && q < i ==> a[p] <= a[q]
  {
    let mut j = i
    while j > 0 && a[j - 1] > a[j]
      invariant 0 <= j && j <= i
      invariant a.len() == n
      invariant a.is_permutation_of(xs)
      invariant forall p: Int :: forall q: Int :: 0 <= p && p < q && q <= i && q != j ==> a[p] <= a[q]
      decreases j
    {
      let t = a[j]
      a[j] = a[j - 1]
      a[j - 1] = t
      j -= 1
    }
  }
  a
}
```

```sh
shiki prove examples/prove-arrays.shiki --format json
```

- 配列は値です。`let mut a = xs` の後で `a` を書き換えても `xs` は変わりません。仮引数には再代入できないので、`ensures` の中の `xs` は常に入力の値です。
- `a[j] = v` は、右辺の前後で `0 <= j && j < a.len()` を示します（`array bounds`）。`a.slice(lo, hi).unwrap()` は `0 <= lo && lo <= hi && hi <= a.len()` を示します（`slice bounds`）。`unwrap_or`、`is_some`、`is_none` も使えます。
- ループの中で書き換える配列は、ループの先頭では不変条件に書いたことしか分かりません。長さ（`a.len() == n`）も不変条件に書きます。
- `is_permutation_of` は `==` で要素を比べます。`-0.0` と `0.0` は同じ要素です。NaN はどの値とも等しくないので、NaN を含む配列はどの配列の並べ替えでもありません。
- 検証できるのは要素が `Int` と `Bool` の配列です。それ以外の要素、配列どうしの `==`、`slice` の結果を `match` で調べることは、理由を付けて `unknown` になります。証明項（`--proof-terms`）は配列の構築と `is_permutation_of` にまだ対応していません。

反転、挿入ソート、二分探索による挿入の例は `examples/prove-arrays.shiki` にあります。

## 仕様だけで使う関数を定義する

「結果は配列の合計に等しい」のような仕様は、合計を再帰で定義した関数を仕様の中で呼べると書けます。`ghost fn` は検証だけに使う関数で、実行されません（[ADR 0074](https://github.com/ks250206/shiki-lang/blob/main/specification/0074-ghost-functions.md)）。

```shiki
ghost fn sum_to(n: Int) -> Int
  requires n >= 0
  decreases n
  ensures 2 * result == n * (n + 1)
{
  if n == 0 { 0 } else { sum_to(n - 1) + n }
}

// 事後条件を帰納法で示す補題。assert で呼ぶとその場で事後条件を使える。
ghost fn sum_to_monotone(n: Int) -> Bool
  requires n >= 0
  decreases n
  ensures result
  ensures forall k: Int :: 0 <= k && k <= n ==> sum_to(k) <= sum_to(n)
{
  n == 0 || sum_to_monotone(n - 1)
}

fn triangle(n: Int) -> Int
  requires 0 <= n && n <= 1000000
  ensures result == sum_to(n)
{
  let mut s = 0
  for i in 0..<n
    invariant s == sum_to(i)
    invariant 0 <= s && s <= 1000000 * i
  {
    s += i + 1
  }
  s
}
```

```sh
shiki prove examples/ghost-functions.shiki --format json
```

- `ghost fn` は純粋で、`effects`、代入、ループを書けません。繰り返しは `decreases` 付きの再帰で書き、再帰（相互再帰を含む）する `ghost fn` には `decreases` が必須です（`SHK-T005`）。`ghost fn` から呼べる利用者定義の関数は `ghost fn` だけです。
- `ghost fn` を呼べるのは `requires`・`ensures`・ループの `invariant`・`assert`・量化子の本体・他の `ghost fn` です。実行時の本体から呼ぶと `SHK-T005` になります。
- `ghost fn` を呼ぶ節は、インタープリター、ネイティブ、WASM、JavaScript のどれでも実行時に評価しません。`checked` プロファイルでも検査されないので、保証は `shiki prove` で得ます。
- `ghost fn` を呼ぶ `assert` は省いても状態が変わらないよう、契約と同じく代入、`break`、`return`、`?`、作用を書けません（`SHK-T005`、作用は `SHK-E001`）。
- 定義は Z3 の `define-funs-rec` に、`ensures` は呼び出しをトリガーとする公理になります。`ghost fn` 自身は帰納法で検証し、各再帰呼び出しで尺度の減少と事前条件を示します。使っている `ghost fn` が証明できないと、呼び出し側は `unknown`（`dependency` に関数名）になります。
- `ghost fn` の本体では、量化子の中で自分（相互再帰の相手を含む）を呼べません（`unknown`）。
- 量化子の中の呼び出しでは、すべての束縛変数の値で呼び出し先の事前条件を示します。`forall k: Int :: k <= n ==> sum_to(k) <= sum_to(n)` は `k` が負のとき `callee precondition` の反例になるため、`0 <= k &&` を前提にします。
- 反例の `counterexample.calls` には、量化子の外で評価した `ghost fn` の呼び出しごとに関数名、位置（`startByte`）、モデルでの値が入ります。
- 証明項（`--proof-terms`）と Lean 4 の出力は `ghost fn` にまだ対応していません。

配列の合計・個数・最大値、相互再帰する `even`/`odd` の例は `examples/ghost-functions.shiki` にあります。

## 列挙型の各分岐を検証する

欠測と異常値を 0 に置き換え、正常な値だけを返す関数です。次の例を `reading.shiki` に保存します。

```shiki title="reading.shiki"
enum Reading[T] {
  Measured(T),
  Missing,
}

fn nonnegative(r: Reading[Int]) -> Int
  ensures result >= 0
{
  match r {
    Measured(n) if n > 0 => n,
    _ => 0,
  }
}

fn main() effects { Console } {
  println(nonnegative(Measured(-3)))
}
```

```text title="実行結果"
0
```

`shiki prove reading.shiki --format json` で契約を検証できます。`if n > 0` を削ると負の測定値が反例になります。`counterexample.constructors` でモデル内の記号と列挙子の対応を確認できます。

検証器は上から順にパターンを調べ、一致した場合だけガードの式を検査します。`Option`、`Result`、タプル、通常の構造体、型引数が確定した列挙型を組み合わせられます。文字列は等値比較とパターンに使えます。型引数が確定した[直接再帰の列挙型](../proof-terms/)も扱えます。相互再帰型、アフィンな型、不変条件付きの構造体の直接の検証は対象外で、判定は `unknown` になります。

## 条件を満たす値だけを作る

`newtype` の `where` に条件を書きます。`try_from` は成功した値を `Ok` で返します。失敗時には `Err` で理由を返します。

```shiki
newtype Positive = Int where self > 0

fn main() effects { Console } {
  match Positive.try_from(42) {
    Ok(n) => println(n.value()),
    Err(message) => println(message),
  }
  println(Positive.try_from(0))
}
```

```text title="実行結果"
42
Err(Positive refinement failed)
```


## 分岐内の代入を追う

`if` や `match` の中で変数を書き換えると、検証器は分岐ごとの値を条件付きで合流させます。例えば次の `n` は `flag` が真なら 1、偽なら代入前の 0 です。`ensures` を `result == 1` に変えると `flag == false` が反例になります。

```shiki
fn choose(flag: Bool) -> Int
  ensures (result == 1) == flag
{
  let mut n = 0
  if flag { n = 1 }
  n
}
```

`&&` と `||` では右辺が実行された場合だけ代入を反映します。`match` のガードが偽になった場合、そのガード内で行った代入は次の候補に引き継がれます。パターンで導入した変数はその腕の中だけで有効です。

## 互いに呼び出す関数を検証する

`examples/mutual-contracts.shiki` の 2 関数は、交互に 1 ずつ減らし、戻るときに同じ数だけ 1 を足します。

```shiki
fn count_a(n: Int) -> Int
  requires n >= 0
  decreases n
  ensures result == n
{
  if n == 0 { 0 } else { count_b(n - 1) + 1 }
}

fn count_b(n: Int) -> Int
  requires n >= 0
  decreases n
  ensures result == n
{
  if n == 0 { 0 } else { count_a(n - 1) + 1 }
}
```

```sh
shiki prove examples/mutual-contracts.shiki --profile strict --format json
```

`count_a` から `count_b` を呼ぶときは、`n - 1` が相手の `requires` を満たし、相手の `decreases` が非負で呼び出し元の尺度より小さいことを先に調べます。この条件のもとで相手の `ensures` を利用します。`count_b` の本体も独立した入力で検証するので、各関数の契約がすべて成立する必要があります。相互再帰では各関数に `decreases` と `ensures` を書いてください。事前条件の省略はすべての入力を許す意味です。

`count_b(n - 1)` を `count_b(n)` にすると、尺度が減らないため `recursive decreases` の反例が出ます。`count_a(n - 1) + 1` から `+ 1` を除くと、`count_b` の事後条件を証明できず、それに依存する `count_a` も成功になりません。
