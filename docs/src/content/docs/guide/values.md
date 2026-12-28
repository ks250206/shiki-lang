---
title: 値・変数・基本型
description: let と let mut、型注釈、数値・文字列リテラル、コメントの書き方。
---

## 名前に値を束縛する

<!-- shiki-guide values: let 束縛・型注釈・再代入の基本 -->

`let 名前 = 式` と書くと、右辺から型を推論します。型を指定する場合は名前の後ろに `: 型` を加えます。`let mut` を付けた変数だけが再代入できます。

```shiki title="temperature.shiki"
fn main() effects { Console } {
  let 基準: Int = 20
  let mut 温度 = 基準
  温度 += 3
  println(温度)
  println(基準)
}
```

```text title="実行結果"
23
20
```

ブロック内の変数はそのブロックでだけ使えます。外側の変数と同じ名前で新たに `let` を書くと、内側では新しい束縛が見えます。関数の引数は変更できません。

## 定数を宣言する

モジュールの最上位に `const 名前: 型 = 式` と書くと、コンパイル時に計算した定数を宣言できます。型は `Int`、`F64`、`Bool`、`Char`、`String`、固定幅整数のいずれかで、名前は大文字で始めます。式にはリテラル、演算子、`if ... else ...`、他の定数を使えます。定数はパターンにも使え、`pub const` は他のモジュールから参照できます。配列の定数は次の節で説明します。

```shiki
const PAGE: Int = 256
const MAX_ITEMS: Int = 4 * PAGE
const GREETING: String = "hello, " + "shiki"

fn label(n: Int) -> String {
  match n {
    MAX_ITEMS => "満杯",
    0 => "空",
    _ => "途中",
  }
}

fn main() effects { Console } {
  println(MAX_ITEMS)
  println(GREETING)
  println(label(1024))
}
```

```text title="実行結果"
1024
hello, shiki
満杯
```

`U8` や `U32` などの固定幅整数の型も定数に使えます。値が型の範囲を外れると `SHK-T001` です。関数の本体の中に書いた `const` は、そのブロックの終わりまで使える定数になります。

```shiki
const MASK: U8 = 0x0F

fn area(w: Int) -> Int {
  const HEIGHT: Int = 2 * 3
  w * HEIGHT
}

fn main() effects { Console } {
  println((0xABu8 & MASK, area(7)))
}
```

```text title="実行結果"
(11, 42)
```

## 配列の定数

型を `Array[...]` にすると、配列の定数を宣言できます。要素の型は上の定数と同じで、`Array[Array[U8]]` のように配列を入れ子にもできます。要素にはリテラル、演算子、他の定数を使えます。関数の呼び出しなど、コンパイル時に計算できない式は `SHK-C001` です。

```shiki
const PRIMES: Array[Int] = [2, 3, 5, 7]
const GRID: Array[Array[U8]] = [[1, 2], [3, 4]]
const LIMIT: Int = 10
const STEPS: Array[Int] = [0, LIMIT, LIMIT * 2]

fn main() effects { Console } {
  let mut copy = PRIMES
  copy[0] = 100
  println((PRIMES, copy))
  println(GRID[1][0])
  println(STEPS.len())
}
```

```text title="実行結果"
([2, 3, 5, 7], [100, 3, 5, 7])
3
3
```

定数はどこで使っても同じ値です。定数そのものには代入できず（`SHK-T004`）、`let mut copy = PRIMES` で写した変数を変えても定数は変わりません。プログラムは配列を一度だけ作り、ループの中で使っても使うたびに作り直しません。

要素のない配列（`[]` や `[[]]`）は定数にできません。使う場所で要素の型が決まらないためで、`SHK-C001` になります。空の配列は使う場所で `[]` と書きます。配列の定数はパターンに書けないので、`xs if xs == PRIMES` のようにガードで比べます。

関数の呼び出しなど実行時に計算する式は `SHK-C001`、互いに参照する定数は `SHK-C004` になります。

## 基本型の早見表

| 型 | リテラルや式 | 意味 |
| --- | --- | --- |
| `Int` / `I64` | `42`、`-5`、`1_000i64` | 符号付き64ビット整数 |
| `I8` ～ `I128`、`U8` ～ `U128` | `-7i8`、`0xffu8` | 幅を指定した整数 |
| `F16`、`BF16`、`F32` | `1.0f16`、`2.0bf16`、`3.0f32` | 16・32 ビットの浮動小数点数 |
| `F64` | `3.0`、`1.2e-3`、`0.5f64` | 倍精度浮動小数点数 |
| `Bool` | `true`、`false` | 真偽値 |
| `Char` | `'式'`、`'\n'` | Unicode スカラー値1個 |
| `String` | `"日本語"` | UTF-8 の文字列 |
| `Unit` | `()` | 値が1種類だけの型 |
| `Never` | `return 1` など | 後続の計算に値を渡さない式の型 |

`Int` と `F64` の暗黙変換はありません。整数の表記には2進数の `0b`、8進数の `0o`、16進数の `0x` も使えます。

## 整数の幅と範囲を選ぶ

画像の色を表す 8 ビットの値は 0 から 255 までです。250 に 10 を足すと上限を超えます。上限で止める、失敗を受け取る、桁あふれを許す、という三つの扱いを比べます。

```shiki
fn main() effects { Console } {
  let channel: U8 = 250
  println(channel.saturating_add(10u8))
  println(channel.checked_add(10u8))
  println(channel.wrapping_add(10u8))
  println("256".to_u8())
}
```

```text title="実行結果"
255
None
4
None
```

- 符号付きは `I8`、`I16`、`I32`、`I64`、`I128`、符号なしは `U8`、`U16`、`U32`、`U64`、`U128` です。リテラルに小文字の接尾辞を付けます。例えば `-128i8`、`0xffu8`、`1_000u16` です。上下限は `I8.MIN`、`U8.MAX` のように参照します。
- 型が決まっている位置では、接尾辞のない整数リテラルをそのまま書けます。`let b: U8 = 200`、`let x: I16 = -32768`、引数、構造体のフィールド、`Array[U8]` の要素、戻り値、`if` や `match` の分岐の値が対象です。範囲外の `let b: U8 = 256` や `let x: I8 = 128` は実行前に `SHK-T001` になります。リテラルは `Int` の範囲で書くため、`Int.MAX` を超える `U64` や `U128` の値には `18446744073709551615u64` のように接尾辞を付けます。二項演算と比較の片方が固定幅整数なら、もう片方のリテラルもその型になります（`x: U8` に対する `x == 3`、`x + 1`、`10 - x`、`w >> 1`）。期待される型が決まっている `Some(3)`、`Ok(7)`、タプル `(1, -2)` の中身（`let o: Option[U8] = Some(3)`、`let t: (U8, I16) = (1, -2)`）と、固定幅整数の値に対する `match` のパターンのリテラルと範囲の両端（`match v { 0..=99 => ..., 200 => ... }`）も、その型になります。`1 + 2` のようにリテラルどうしの式は `Int` のままです。
- 範囲 `0u8..<10u8` や `lo..=hi` の両端が固定幅整数なら、その型の値を順に返します（`for b in 250u8..=U8.MAX` は上限で止まります）。`'a'..='e'` のように両端が `Char` の範囲は、間の Unicode スカラー値を順に返します。
- 同じ型どうしで演算します。`channel + 10` は `U8` と `Int` が混ざるので型エラー、`channel + 10u8` は実行時にオーバーフローします。加減乗除と剰余の失敗を受け取るには [checked 系メソッド](../text/) を使います。
- `Int` と十進文字列は `to_u8()` や `to_i128()` で指定した型へ、追加の整数型は `to_int()` で `Int` へ変換できます。固定幅整数どうしも `to_u32()` などで直接変換できます（`(-5i32).to_u32()` は `None`、`300i32.to_u16()` は `Some(300)`）。結果は `Option` で、範囲外なら `None` です。

`Int` とすべての固定幅整数には、次の補助メソッドがあります。

```shiki
fn main() effects { Console } {
  println((-7).rem_euclid(3))
  println((-7).div_euclid(3))
  println((200u8.wrapping_sub(250u8), 200u8.saturating_mul(2u8)))
  println(((-128i8).checked_abs(), (-3i8).abs(), 3i32.pow(4)))
  println((2.checked_pow(62), 2.checked_pow(63)))
  println((Int.MIN.checked_neg(), (-9).signum()))
  println((255.to_string_radix(16), (-5).to_string_radix(2)))
  println((Int.parse_radix("ff", 16), Int.parse_radix("12", 2)))
  println((65.to_char(), 0xd800.to_char()))
}
```

```text title="実行結果"
2
-3
(206, 255)
(None, 3, 81)
(Some(4611686018427387904), None)
(None, -1)
("ff", "-101")
(Some(255), None)
(Some('A'), None)
```

- `wrapping_add`・`wrapping_sub`・`wrapping_mul`・`wrapping_neg` は桁あふれを型の幅で折り返し、`saturating_add`・`saturating_sub`・`saturating_mul` は上下限で止めます。
- `rem_euclid(m)` は常に 0 以上の余り、`div_euclid(m)` はそれに対応する商です。`m` が 0 なら `SHK-R002`、`Int.MIN.div_euclid(-1)` のような桁あふれは `SHK-R001` です。
- `checked_neg()`・`checked_abs()`・`checked_pow(n)` は範囲外を `None` で返します。`checked_pow` は負の指数でも `None` です。固定幅整数の `abs()` と `pow(n)` は範囲外で `SHK-R001`、`pow` の負の指数は `SHK-R007` です（`Int` の `abs` と `pow` は従来どおりです）。`signum()` は -1、0、1 を返します。
- `to_string_radix(r)` は `r` 進数の文字列（小文字、負なら先頭に `-`）、`Int.parse_radix(s, r)` はその逆で `Option[Int]` を返します。基数は 2 から 36 までで、範囲外は `SHK-R007` です。
- `Int` の `to_char()` は Unicode のスカラー値なら `Some(文字)`、サロゲートや範囲外なら `None` で、`Char.from_int(n)` と同じです。
- `Int` の `isqrt()`（切り捨ての平方根）、`ilog2()`・`ilog10()`（切り捨ての対数）は `Option[Int]` を返し、負の数や 0 の対数は `None` です。`abs_diff(n)`、`gcd(n)`、`lcm(n)` も `Option[Int]` で、結果が `Int` に収まらなければ `None` です。`gcd` と `lcm` は符号を無視し、`0.lcm(5)` は `Some(0)` です。`is_power_of_two()` は 1、2、4、… なら `true`、0 と負の数は `false` です。

## ビットを操作する

`~x` はすべてのビットを反転します。`Int` と幅を指定した整数に使え、結果は元の型の幅で解釈します。`U8` の `~0x0f` は 240、`Int` の `~0` は -1 です。

```shiki
fn main() effects { Console } {
  let flags: U8 = 0b1100_1000
  println(~flags)
  println(flags.count_ones())
  println(flags.leading_zeros())
  println(flags.trailing_zeros())
  println(0x81u8.rotate_left(1))
  println(0x1234u16.swap_bytes())
  println(flags.bit(3))
  println(flags.with_bit(0, true))
}
```

```text title="実行結果"
55
3
0
3
3
13330
true
201
```

- `count_ones` と `count_zeros` は 1 と 0 のビット数、`leading_zeros` と `trailing_zeros` は上位と下位から続く 0 の数を `Int` で返します。0 ならどれも型の幅（`U8` なら 8、`Int` なら 64）です。符号付きの型は 2 の補数のビット列を数えます。
- `rotate_left(n)` と `rotate_right(n)` は押し出したビットを反対側に戻します。回転数は幅で割った余りを使います。負の数は逆向きに回し、`0x81u8.rotate_left(9)` と `rotate_left(1)`、`rotate_left(-1)` と `rotate_right(1)` は同じ結果です。
- `swap_bytes()` はバイト順を逆にします。`U8` と `I8` では値が変わりません。
- `bit(i)` は i 番目のビット（最下位が 0）を `Bool` で返し、`with_bit(i, on)` はそのビットを設定した値を返します。`i` が 0 以上幅未満でなければ `SHK-R001` になります。

## 浮動小数点数の精度を選ぶ

`1.0f16`、`1.0bf16`、`1.0f32` のように書きます。`F64` の値から変換するには `to_f16()`、`to_bf16()`、`to_f32()` を使います。`to_f64()` で戻しても丸めた桁は復元されません。`println` や `to_string` は、その幅で同じ値に戻る最短の 10 進数で表示します。`0.1f32` は `0.1`、`1.0f32 / 3.0f32` は `0.33333334`、`65504.0f16` は `65500` と表示されます。`format` の `{:.10}` などの桁数指定は丸めた値そのものを書くので、`0.1f32` は `0.1000000015` です。[テンソルの精度](../science/) で丸めの違いを実行して確かめられます。

`F64` と `F32` には上下限と特別な値の定数があります。

```shiki
fn main() effects { Console } {
  println((F64.MAX > 1.0e308, F32.MAX.to_f64() < F64.MAX))
  println((F64.EPSILON, F64.MIN_POSITIVE > 0.0))
  let inf = F64.INFINITY
  println((inf, F64.NEG_INFINITY, F64.NAN.is_nan(), inf.is_infinite()))
  println((27.0.cbrt(), 3.0.hypot(4.0), (-2.0).signum()))
  println((1.0.to_bits(), F64.from_bits(4611686018427387904u64)))
}
```

```text title="実行結果"
(true, true)
(0.0000000000000002220446049250313, true)
(inf, -inf, true, true)
(3, 5, -1)
(4607182418800017408, 2)
```

- 定数は `MAX`、`MIN`（最も小さい有限値、`-MAX`）、`MIN_POSITIVE`（最小の正の正規化数）、`EPSILON`（1 と次の値の差）、`INFINITY`、`NEG_INFINITY`、`NAN` です。`F32.MAX` などは `F32` の値です。
- `is_nan()` と `is_infinite()` は `F64` と `F16`・`BF16`・`F32` に使えます。NaN はどの値とも等しくないため、`x == F64.NAN` ではなく `x.is_nan()` で調べます。
- `cbrt()` は立方根です。`to_bits()` は IEEE 754 のビット列を `U64` で返し、`F64.from_bits(bits)` で戻します。`hypot`、`atan2`、`signum`、`clamp` も使えます。`sin`・`exp`・`ln`・`pow`・`hypot` などの超越関数は、インタープリター・ネイティブ・WASM・JavaScript のどれでも同じ実装で計算するので、表示される桁はターゲットによらず同じです。
- `F64` には `fract()`（小数部 `x - x.trunc()`。`-2.75` では `-0.75`、整数値では負の数でも `0`）、`recip()`（逆数）、`to_degrees()`・`to_radians()`、`exp2()`、`ln_1p()`（`ln(1 + x)`）、`exp_m1()`（`exp(x) - 1`）、`asinh()`・`acosh()`・`atanh()`、`log(base)`、`copysign(sign)`、`is_sign_negative()`・`is_sign_positive()`（`-0.0` は負）もあります。`ln_1p` と `exp_m1` は 0 に近い `x` でも桁を失いません。`a.mul_add(b, c)` は `a * b + c` を 1 回だけ丸めて計算し、どのターゲットでも同じビット列になります。

## 文字とコメント

`//` は行末まで、`/* ... */` は範囲を指定するコメントです。範囲コメントは入れ子にできます。識別子には日本語を使え、比較には Unicode NFC 正規化が適用されます。

```shiki
fn main() effects { Console } {
  // すべて同じ整数を表す
  assert 42 == 0b101010 && 0o52 == 0x2a
  /* 外側 /* 内側 */ ここまで */
  let mark: Char = '\u{5f0f}'
  println(mark)
  println("a\tb")
}
```

文字列と文字には `\n`、`\r`、`\t`、`\0`、`\\`、`\"`、`\'`、`\u{...}` を使えます。文字列中の `//` はそのまま文字として扱われます。
