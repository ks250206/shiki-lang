---
title: ヒープに割り当てない関数
description: "@no_alloc を付けた関数が、どの実行経路でも文字列や配列などの新しい値を作らないことを型検査で確かめます。"
---

数値計算の内側のループで呼ぶ関数は、呼び出しのたびにヒープへ割り当てると遅くなります。[実行時間・メモリ割り当て](../profile/) の計測は実行した入力についての結果ですが、`@no_alloc` を付けると、すべての実行経路で割り当てないことを型検査器が確かめます。

## 計算核に付ける

<!-- shiki-guide performance: ループ内のヒープ割り当てを防ぐ -->

`@no_alloc` を付けると、ヒープに割り当てる可能性がある関数を型検査で検出できます。次の `dot` は受け取った配列を読み、内積を計算します。呼び出し元で配列を作る処理は検査の対象外です。

```shiki
@no_alloc
pub fn dot(a: Array[F64], b: Array[F64]) -> F64
  requires a.len() == b.len()
{
  let mut s = 0.0
  for i in 0..<a.len() {
    s += a[i] * b[i]
  }
  s
}

// 属性のない呼び出し先も、本体から割り当てないことを推論します。
fn square(x: F64) -> F64 { x * x }

@no_alloc
fn norm(xs: Array[F64]) -> F64 {
  let mut m = 0.0
  for x in xs { m = m.max(x.abs()) }
  square(m).sqrt()
}

fn main() effects { Console } {
  println(dot([1.0, 2.0], [3.0, 4.0]))
  println(norm([-3.0, 2.0]))
}
```

```text title="実行結果"
11
3
```

使えるのは次の操作です。

- 整数・浮動小数点数・真偽値・文字のスカラーの演算と、`x.abs()`、`a.max(b)`、`n.to_f64()` のようなスカラーの組み込みメソッド
- 物理量 `Quantity[F64, U]` の演算・比較・複合代入と、`value()`・`powi(2)` のようなスカラーを返すメソッド（[ADR 0206](https://github.com/ks250206/shiki-lang/blob/main/specification/0206-lossless-widening-and-quantity-no-alloc.md)）。複素数とテンソルは割り当てとみなします
- 変数、フィールド、配列の要素の読み出し。受け取った文字列や配列をそのまま返したり渡したりすること
- `if`、`match`、`while`、`loop`、`for i in 0..<n`、`for x in xs`（`xs` は配列かビュー）
- `len`、`is_empty`、`is_some` のような、既存の値を読んでスカラーを返す組み込みメソッド
- 割り当てない関数とメソッドの呼び出し（再帰も含む）
- ビュー `Slice[T]`・`StrView` を作る・狭める・切り詰める操作（`as_slice`、`as_view`、`view`、`trim`）と、ビューの添字・`len`・`contains`・`starts_with`・`ends_with`（[ゼロコピーのビューと local](../local-views/)）

## 拒否される操作

次の関数は文字列を連結するので、`shiki check`、`shiki run`、`shiki build` のどれでも同じ位置で拒否されます。

```text
@no_alloc
fn label(name: String, n: Int) -> String { name + n.to_string() }
```

```text
error[SHK-T014]: @no_alloc function 'label' may allocate: string concatenation allocates a new String
```

文字列や配列を作る操作（リテラル、連結、`format`、`push`、`concat`）、構造体・タプル・`Some`・`Ok`・`Err` の構築、クロージャーの生成、配列の要素への代入（共有されていればコピーが要るため）、`print` などのホスト呼び出し、関数値の呼び出しは、すべて割り当てとみなします。呼び出し先が割り当てる場合は、呼び出しの位置に割り当てに至る経路と理由が表示されます。

```text
error[SHK-T014]: @no_alloc function 'f' calls 'middle', which may allocate (through 'middle' -> 'helper'): 'Int.to_string' builds a new String
```

## 失敗の伝え方

添字の範囲外、ゼロ除算、`requires` や `assert` の失敗のようなトラップはプログラムを止めるので、そのための割り当ては対象外です。一方、`Err("...")` や `None` はふつうの戻り値なので、めったに通らない経路でも拒否されます。計算核では失敗を `requires` に書くか、NaN や `-1` のような番兵の値で返し、`Result` を作るのは呼び出し側の関数に任せます。

## トレイトを通した呼び出し

型の制約やトレイトオブジェクトを通した呼び出しは、実装を実行時に選びます。トレイトのメソッド宣言に `@no_alloc` を付けると呼び出せるようになり、その代わりにすべての実装に `@no_alloc` が必要になります。

```shiki
trait Shape {
  @no_alloc
  fn area(self: Self) -> F64
}

struct Circle { r: F64 }

impl Shape for Circle {
  @no_alloc
  fn area(self: Self) -> F64 { 3.0 * self.r * self.r }
}

@no_alloc
fn total[T: Shape](a: T, b: T) -> F64 { a.area() + b.area() }

@no_alloc
fn one(s: dyn Shape) -> F64 { s.area() }

fn main() effects { Console } {
  println(total(Circle { r: 1.0 }, Circle { r: 2.0 }))
  println(one(Circle { r: 1.0 }))
}
```

```text title="実行結果"
15
3
```

値をトレイトオブジェクトに変換すること（`dyn Shape` を返す関数で具体的な型の値を返すなど）は、箱に入れる操作とみなして拒否します。標準ライブラリでは `std.linalg` の `Matrix.row_count`、`Matrix.frobenius_norm` などと `std.signal` の多項式の評価が `@no_alloc` です。規則の詳細は [ADR 0106](https://github.com/ks250206/shiki-lang/blob/main/specification/0106-no-alloc.md) を参照してください。

## Core IR の不要割り当て削除とパス制御

`@no_alloc` の検査は Core IR への変換や最適化より前の静的型検査で行われるため、有効な最適化パスにかかわらず、`@no_alloc` 関数内の未使用の割り当ては `SHK-T014` で拒否されます。

`@no_alloc` を付けない通常の関数では、Core IR の最適化器（[ADR 0276](https://github.com/ks250206/shiki-lang/blob/main/specification/0276-core-ir-pass-manager-const-fold-and-dce.md)、[ADR 0282](https://github.com/ks250206/shiki-lang/blob/main/specification/0282-core-ir-iterator-fusion-and-bounds-check-elimination.md)、[ADR 0284](https://github.com/ks250206/shiki-lang/blob/main/specification/0284-escape-analysis-and-closure-environment-elision.md)）が各パス（`inline`、`tail-rec`、`iterator-fusion`、`bounds-check-elim`、`const-fold`、`unreachable-blocks`、`escape-analysis`、`dead-value-elim`）の実行前後に `ir::verify` を通します。`dead-value-elim` は未使用の `Total` 命令と未使用の `MayTrap(Resource)` 割り当て（`Record`、`Variant`、`Array`、`Push`、`Concat`、`Own`、`Environment`、`Closure`、`MakeDyn`）を除去し、後始末ハンドラ（`defer` / `errdefer`）、すべての `MayTrap(Semantic)` 検査（`SHK-R001`、`SHK-R002`、`SHK-R007`、および呼び出しの発散・`SHK-R005`）、すべての `Effectful` 操作を保ち、選ばれない分岐の例外を先取りすることなく `resource_alloc_ops` と生成 Core IR のバイト数を減らします。割り当て命令数・IR サイズ・実行時間を比較するときは、`shiki run` や `shiki build --target core-ir` で環境変数 `SHIKI_OPT_DISABLE`（たとえば `SHIKI_OPT_DISABLE=iterator-fusion,bounds-check-elim`、`SHIKI_OPT_DISABLE=const-fold,dce`、`SHIKI_OPT_DISABLE=all`）を指定して個別のパスを無効化できます（[実行時間・メモリ割り当て](../profile/)）。

先頭の [`inline` と `tail-rec`](https://github.com/ks250206/shiki-lang/blob/main/specification/0281-core-ir-inlining-and-tail-recursion.md) は、それぞれルート関数から呼び出す小さな直線状の葉関数を展開し、条件を満たすカウントダウンの末尾再帰で VM フレームを再利用します。再帰の深さと呼び出し位置は保持するため、深さ超過の診断とバックトレースは変わりません。後始末ハンドラや契約違反のトラップを含む関数は変換対象から外します。`SHIKI_OPT_DISABLE=inline,tail-rec` で両方を無効化できます（`tail-rec` の別名は `tco`）。`call_ops` は IR に残る呼び出し命令の数で、実行回数とは異なります。

## 中間配列と境界検査

たとえば `a.iter().map(fn(x:Int){x}).collect().iter().filter(fn(x:Int){x>0}).collect()` では、最初の配列を次の走査だけに使い、両方の関数が副作用も失敗もないと証明できれば、Core は一度の走査で結果を作ります。最終配列の割り当ては残り、`@no_alloc` の判定も変わりません。途中の配列を別の場所で読む場合や、ゼロ除算が起こり得る場合は、各 `collect()` の評価順を保ちます。

`for i in 0..<a.len()` の本体で同じ配列やスライスを `a[i]` と読む場合、範囲を証明できれば VM は重複する境界検査を省きます。比較には `SHIKI_OPT_DISABLE=iterator-fusion`（別名 `fusion`）と `SHIKI_OPT_DISABLE=bounds-check-elim`（別名 `bce`）を個別に使えます。両方を止めるには `SHIKI_OPT_DISABLE=fusion,bce` を指定します。[ADR 0282](https://github.com/ks250206/shiki-lang/blob/main/specification/0282-core-ir-iterator-fusion-and-bounds-check-elimination.md) に適用条件と計測手順があります。

Native JIT と AOT（`shiki build --target native`）も、最終的に検証した Core で同じ証明を関数ごとに計算し直します。証明できた `a[i]` では範囲外の比較と診断用の分岐だけを省き、スライスの基点や要素の幅の扱いは変えません。ループの増分 `i + 1` は、同じ列の長さとの厳密な比較 `i < a.len()` を通った後にだけ実行される場合に限り、オーバーフロー検査を省きます。`0..=a.len()`、負の開始値、別の配列の長さ、文字列のバイト、`view` と要素の更新は従来どおり検査し、`SHK-R007` や `SHK-R001` と位置も変わりません。AOT ではビルド時に `SHIKI_OPT_DISABLE=bce` を指定すると、これらの検査を残したコードを生成します。

## 局所クロージャの環境を省く

たとえば、関数内で `let scale = fn(x: Int) { x * factor + bias }` を定義し、ループ内で `scale(i)` としてだけ使うとします。Core VM と Native JIT/AOT は、呼び出し先を一意に決められ、捕捉値がすべて `Int`、`Bool`、`Unit` の場合、捕捉時の値を直接引数に渡せます。これにより環境の割り当てを省きます。

クロージャを返す、配列に格納する、他の関数へ渡す、分岐で合流させる場合は環境を残します。`@no_alloc` の判定は変わりません。比較するには実行時（AOT はビルド時）に `SHIKI_OPT_DISABLE=escape-analysis` または `SHIKI_OPT_DISABLE=escape` を指定します。Native では実行時に `SHIKI_NATIVE_COUNTS=1` を指定すると割り当て数と解放数を確認できます。[ADR 0284](https://github.com/ks250206/shiki-lang/blob/main/specification/0284-escape-analysis-and-closure-environment-elision.md) に再現手順があります。

## Native の参照カウント操作を減らす

Native JIT と開発用 AOT は、分岐やループで配列を次のブロックに渡すとき、元の変数がその経路で最後の使用を迎えれば、参照を受け渡してカウントの増減を省けます。変数の最終使用だけでは、配列をその場で変更できるとは限りません。たとえば `let v = a.view(0, 2)` の後で `a.push(9)` を実行し、その後も `v` を読む場合、ビューも元の配列を保持しています。`push` や要素の更新は実行時に所有者数を確認し、共有中はコピーします。`@no_alloc` の判定は変わりません。

比較には JIT の実行時または AOT のビルド時に `SHIKI_OPT_DISABLE=rc-elision` を指定します。実行時の `SHIKI_NATIVE_COUNTS=1` で、割り当て・解放数と参照カウントの増減数を標準エラーに出力できます。配列のバッファを再利用しているループでは、割り当て数が同じでも参照カウント操作が減ります。[ADR 0287](https://github.com/ks250206/shiki-lang/blob/main/specification/0287-reference-count-operation-elision.md) に測定例があります。

`match` で分解した列挙型や構造体の値が最後の参照で、同じ数のフィールドを持つ値をその分岐で構築する場合、Native は古い値の領域に新しい値を作ります。`Node(l, k, r) => Node(update(l), k, r)` のような木の更新では、共有していない節の割り当てがなくなります。別の変数からも参照している値は書き換えず、新しく割り当てます。比較には同じ方法で `SHIKI_OPT_DISABLE=reuse` を指定します。`SHIKI_NATIVE_COUNTS=full` の `reuse_hit_count` は再利用した数、`reuse_shared_count` は共有のため割り当てた数です。対象と制限は [ADR 0348](https://github.com/ks250206/shiki-lang/blob/main/specification/0348-liveness-and-ownership.md) にあります。

## ネイティブの `Option` / `Result` 表現と SIMD

Cranelift を使うネイティブ実行経路（`shiki run --target jit`、`shiki test --target jit`、`shiki build --target native --pipeline core`）では、`Option` と `Result` の表現最適化 `option-repr`（[ADR 0285](https://github.com/ks250206/shiki-lang/blob/main/specification/0285-native-option-result-representation-and-simd-evaluation.md)）が既定で有効になります。スカラーを包む `Option[Int]`・`Option[Bool]`・`Result[Int, Int]` や、非 null のヒープ参照を 1 段だけ包む `Option[String]`・`Option[Array[T]]`・構造体の `Option`（null ポインタのニッチ: `None` は null ポインタ、`Some(x)` は `x` 自身のポインタで、タグを保持せず `match` はポインタが null かどうかで判定）、および `Result[Int, String]` は外側の `Option` / `Result` ラッパーをヒープに確保せずスロット内で直接表現され、入れ子の `Option[Option[T]]` は `None` と `Some(None)` を区別するため箱入りの表現を保ちます（`@no_alloc` の静的検査規則自体はターゲットに依存せず変わりません）。一方、40 バイトのスロット配列に対する Cranelift `I64X2` ベクトル化候補（`simd`）は、符号付きオーバーフロー（`SHK-R001`）の逐次検査とストライド読み出しのコストによりスカラー CLIF 版を上回らないため既定では無効としています。ネイティブバックエンドのパスは `SHIKI_NATIVE_OPT_DISABLE`（例: `SHIKI_NATIVE_OPT_DISABLE=option-repr`、`SHIKI_NATIVE_OPT_DISABLE=all`）および `SHIKI_NATIVE_OPT_ENABLE`（例: `SHIKI_NATIVE_OPT_ENABLE=simd`）で個別に切り替え、`SHIKI_NATIVE_COUNTS=1` と組み合わせて確保・解放数や実行時間を比較できます。
