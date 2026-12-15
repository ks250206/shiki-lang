# ADR 0163 — 演算子のトレイトの制約を満たす固定幅整数と、型記述子を受け取る関数の値

採用。対象は構文解析器（隠れた引数の追加）、型検査器、すべてのバックエンドの実行時（インタープリター、ネイティブ AOT、WASM AOT、JavaScript）。新しい構文・予約語・組み込みの名前は追加しない。[ADR 0104](0104-standard-traits-and-derive.md) と [ADR 0149](0149-trait-associated-functions-and-bound-equalities.md) が見送った「`U8` などの幅を指定した整数を、総称関数の中で演算子のトレイトの型として使うこと」に対応し、ADR 0104 の「固定幅整数は……総称関数の中の `+` には使えない」を同期の総称関数について置き換える。

```shiki
fn total[T: Add[T, Output = T]](xs: Array[T], start: T) -> T {
  let mut acc = start
  for x in xs {
    acc += x
  }
  acc
}

fn main() effects { Console } {
  println((total([200u8, 50u8], 5u8), total([1, 2], 3)))
  let f = total
  println(f([-100i8], -28i8))
  println(total([200u8, 100u8], 0u8))
}
```

```text title="実行結果"
(255, 6)
-128
example.shiki:4:12: error[SHK-R001]: integer overflow
```

## 背景

総称関数の本体の `a + b`（`T: Add`）は、型検査器が `a.@add(b)` というフックの呼び出しに書き換え、各バックエンドが値から実装を選ぶ（ADR 0104）。インタープリターとネイティブ・WASM の値は固定幅整数の幅を持つが、JavaScript の実行時は固定幅整数を幅のない `BigInt` で表す。総称関数の外の `200u8 + 100u8` は型から幅を知って桁あふれを検出するが、`@add` は値だけを見るので `U8` を `Int` として足し、`300` を返してしまう。そのため型検査器は、固定幅整数が演算子のトレイト（`Add`・`Sub`・`Mul`・`Div`・`Rem`・`Neg`）を実装しないことにして、「fixed-width integers use arithmetic operators only outside generic functions (ADR 0104)」（SHK-T007）と拒否していた。

型パラメータの型を実行時に知る手段は、すでにある。`Default` と `Parse` の制約（ADR 0104）と、関連関数を持つトレイトの制約（ADR 0149）は、関数に隠れた引数 `@T` を加え、呼び出し側が具体的な型の記述子（`"U8"`、`"Int"`、`"@::Pair[Int]"`）を渡す。

## 決定

### 演算子の制約にも型記述子を渡す

- 同期の関数（`async fn` でないもの）の型パラメータに `Add`・`Sub`・`Mul`・`Div`・`Rem`・`Neg` の制約があれば、構文解析器はその型パラメータの隠れた引数 `@T` を加える。`Default` と同じ規則で、同名の利用者のトレイトが標準のトレイトを隠すときは加えない。呼び出し側は従来の経路（`witnessed_call`）で記述子を渡す。
- 隠れた引数を持つ関数の本体では、型パラメータの演算 `a + b`・`acc += x`・`-x` を、記述子を先頭に置いた静的な呼び出し `@static(@T, "@add", a, b)` に書き換える。隠れた引数を持たない文脈（`async fn`、`impl` の型パラメータ、メソッド固有の型パラメータ）は従来の `a.@add(b)` のままにする。
- 実行時の `@static` は、演算子のフックを次のように扱う。4 つのバックエンドはこの規則を共有する（インタープリターとネイティブ・WASM は `hooks.rs`、JavaScript は `staticCall`）。
  - 記述子が固定幅整数（`U8`・`I16`・`U128` など）を指すときは、その幅の演算を行う。総称関数の外の同じ演算子と同じく、範囲を超えれば SHK-R001（integer overflow）、0 による除算は SHK-R002 で止まる。JavaScript は記述子から幅を得る。
  - それ以外の記述子では、従来どおり値に対してフックのメソッドを呼ぶ。`Int`・`F64`・`String`・利用者の型の振る舞いは変わらない。
- 型検査器は、呼び出す関数がその型パラメータの記述子を受け取るときに限り、固定幅整数を演算子のトレイトの制約を満たす型とみなす。`Neg` は符号付きの幅（`I8`・`I16`・`I32`・`I128`）だけが満たす。総称関数の外で符号なしの整数を否定できないのと同じである。`U8.Output` は `U8` である。
- 演算子の制約だけのために記述子を受け取る関数を、記述子を持たない型パラメータ（`async fn` や `impl` の型パラメータ）で呼ぶときは、型を名指さない記述子を渡す。この型パラメータは固定幅整数にならない（下記）ので、演算は値から実装を選ぶ。`Default` などのために記述子が必要な関数では、従来どおり「needs a bound on the function」とする。

### 固定幅整数を拒否する文脈

隠れた引数を受け取れない文脈では、固定幅整数は従来どおり演算子のトレイトの制約を満たさない。診断は理由と代わりの書き方を示す。

- `async fn` の制約：「U8 does not implement Add in a bound of an async function: a fixed-width integer needs the type's descriptor for its operators, which an async function cannot receive (ADR 0163); call a synchronous generic function instead」（SHK-T007）。`async fn` は隠れた引数を受け渡さない（ADR 0149）。`async fn` の演算子の制約は記述子を加えないので、`Int` などで使うプログラムは従来どおり動く。宣言の位置では拒否しない。
- `struct S[T: Add]` と `impl[T: Add]` の制約、`impl` のメソッド固有の型パラメータの制約：「U8 does not implement Add here: fixed-width integers satisfy operator-trait bounds only of synchronous top-level generic functions, which receive the type's descriptor (ADR 0163)」（SHK-T007）。`self` を受け取るメソッドは記述子を受け取らない。
- 符号なしの整数の `Neg`：「U8 does not implement Neg, so Neg.Output is undefined; unsigned integers have no negation」（SHK-T007）。

### 型記述子を受け取る関数を値として使う

隠れた引数を加える関数が増えるので、これまで値として使えた `let f = total` や `apply2(add2, a, b)` が「a function with Default or Parse bounds must be called directly」になる後退を避ける。

- 隠れた引数を持つ同期の関数を値として使うと、型検査器はそれを、宣言した引数を受け取って関数を呼び、型引数の記述子を加えて渡すクロージャに書き換える。型引数は値の使われ方から推論し、関数の終わりに決まるものは `T.default()` と同じく後で記述子にする。総称関数の中では、クロージャが囲む関数の記述子を捕捉する。
- `Default`・`Parse`・関連関数の制約を持つ関数も同じ規則で値になり、「a function with Default or Parse bounds must be called directly (ADR 0104)」の診断はなくなる。`async fn` と効果の行が多相な関数は、従来どおり直接呼ぶ（SHK-E001）。

## 理由

- 記述子の受け渡しは、`Default`・`Parse`・関連関数のために 4 つのバックエンドがすでに実装している経路で、新しい組み込みを要らない。値に幅を持たせる案（JavaScript の固定幅整数を `{ bits, value }` のオブジェクトにする）は、すべての固定幅整数の演算・比較・`Map` のキー・表示の速さと表現を変える。
- 演算子の制約を持つ関数を値から選ぶ方式（値の型を実行時に調べる）は、JavaScript では `U8` と `Int` を区別できないので成り立たない。
- 記述子を加えるのは同期の関数に限る。`async fn` の呼び出しは隠れた引数を受け渡さないので、加えると `Int` で使う既存の `async fn` まで呼べなくなる。

## 費用

- 演算子の制約を持つ同期の総称関数は、呼び出しごとに記述子（文字列）を 1 つ多く受け取る。本体の演算は `@static` を経由し、記述子が固定幅整数かを 1 回比べてから従来のフックに進む。

## 見送った項目

- `async fn`、`struct` と `impl` の制約、`impl` のメソッド固有の型パラメータで、固定幅整数を演算子のトレイトの型として使うこと。隠れた引数を受け渡す経路がない。
- `Quantity`・`Complex`・`std.exact` の数と、`F32` などの狭い浮動小数点数を、演算子のトレイトの制約に使うこと（ADR 0104 のまま）。
- 固定幅整数の `Ord` 以外の比較の制約や、ビット演算のトレイト。

## 検証

- `tests/conformance/fixed-width-operator-bounds.shiki` を、インタープリター、ネイティブ、WASM、JavaScript で実行し、同じ出力になることを確かめる（`crates/shiki-cli/tests/javascript.rs` の比較対象と、`crates/shiki-cli/tests/backends.rs` の差分実行の対象）。各幅の境界値、`Sub`・`Mul`・`Div`・`Rem`・`Neg`、総称関数から総称関数への受け渡し、クロージャ、関数の値、`async fn` から同期の総称関数への受け渡しを含む。
- `crates/shiki-cli/tests/javascript.rs` のトラップの比較で、総称関数の中の `U8`・`U64`・`I8`・`I16` の桁あふれが、インタープリターと JavaScript で同じ位置の SHK-R001 になることを確かめる。
- `crates/shiki-interpreter/tests/diagnostics.rs` で、同期の総称関数が `U8` を受け付けること、`async fn`・`impl` の制約と符号なしの `Neg` の診断を確かめる。
