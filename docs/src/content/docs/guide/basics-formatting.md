---
title: 数値計算と文字列の書式
description: 測定値を丸め、Unicode 文字列から必要な範囲を取り出し、列幅と小数の桁数をそろえます。
---

## 測定値と単位を一行にまとめる

`format` の最初の引数に書式を、続く引数に数値、文字列、文字、真偽値を渡します。`{}` の位置に左から順に値が入ります。

```shiki
fn main() effects { Console } {
  let current = 0.0125
  let name = "電流"
  println(format("{} = {:8.2e} A", name, current))
  println(format("{} = {:.1f} mA", name, current * 1000.0))
  println(format("{{測定番号}} {:3}", 7))
}
```

```text title="実行結果"
電流 =  1.25e-2 A
電流 = 12.5 mA
{測定番号}   7
```

`{:8.2e}` は最小幅 8、小数点以下 2 桁、指数表記です。幅は Unicode スカラー値の数で、左側に空白を補います。値が幅を超えても切り捨てません。`f` は固定小数点、`e` と `E` は指数の記号を指定します。`{:.2}` は `{:.2f}` と同じです。桁数は 0〜18 で、`f`、`e`、`E` の前で省略すると 6 桁です。ちょうど中間の値は末尾の桁が偶数になる方へ丸めます。整数では最小幅を指定できます。

波括弧そのものは `{{` と `}}` と書きます。通常の文字列の中で式を評価することはありません。指定が不正、引数の数が不一致、または非有限値に小数の書式を指定すると `SHK-R007` になります。利用者から書式を受け取るときは、`current.format("8.2e")` のように数値のメソッドを使うと、書式の誤りや非有限値を `None` で受け取れます。

## 丸めと整数への変換

```shiki
fn main() effects { Console } {
  let x = -2.7
  println([x.floor(), x.ceil(), x.trunc(), x.round()])
  println([(-0.5).round(), 0.5.round()])
  println(x.to_int())
  println((1.0 / 0.0).to_int())
}
```

```text title="実行結果"
[-3, -2, -2, -3]
[-1, 1]
Some(-2)
None
```

`floor` は負の方向、`ceil` は正の方向、`trunc` は 0 の方向に丸めます。`round` は最も近い整数を選び、ちょうど中間なら 0 から遠い方を選びます。いずれも結果は `F64` です。`to_int()` は小数部分を切り捨てた `Option[Int]` で、NaN、無限大、範囲外の値は `None` です。丸めてから整数にするには `x.round().to_int()` と書きます。

## 基本の数学関数

| 式 | 結果 |
| --- | --- |
| `x.min(y)`、`x.max(y)` | 小さい方、大きい方。`Int` 同士と `F64` 同士で使える |
| `x.clamp(lo, hi)` | `F64` の値を両端を含む範囲に収める |
| `x.pow(y)`、`x.powi(n)` | `F64` の x を、`F64` の y 乗、または `Int` の n 乗する |
| `F64.PI`、`F64.E` | 円周率、自然対数の底 |
| `x.tan()`、`x.asin()`、`x.acos()`、`x.atan()` | 三角関数と逆三角関数。角度はラジアン |
| `y.atan2(x)`、`x.hypot(y)` | 点 (x, y) の偏角、原点からの距離 |
| `x.sinh()`、`x.cosh()` | 双曲線正弦、双曲線余弦 |
| `x.log10()`、`x.log2()` | 底が 10、底が 2 の対数 |
| `x.signum()` | 符号に応じて 1 または −1。負のゼロなら −1、NaN なら NaN |

浮動小数点数の演算では、定義域外やオーバーフローで NaN や無限大になることがあります。`is_finite()` で確認できます。`min` と `max` は片方だけが NaN ならもう片方を、同値なら呼び出し元を返します。`clamp` の下限と上限が逆の場合や、どちらかの境界が NaN の場合は `SHK-R007` です。

整数の `abs()` と `pow(n)` は範囲を検査します。`Int.MIN.abs()` や `2.pow(63)` は `SHK-R001` です。負の整数指数は `SHK-R007` になります。`0.pow(0)` は 1 です。負の指数が必要なら `2.0.powi(-3)` と書くと 0.125 が得られます。

[自動微分](../autodiff/) は、ここで紹介した丸め・変換や数学関数を微分対象に使うと `Err` を返します。定数として扱う場合は `stop_gradient()` で依存を切ってください。

## 文字単位で列を取り出す

```shiki
fn main() effects { Console } {
  let line = "🍎式  12"
  println(line.find("式"))
  println(line.substring(0, 2))
  println(line.chars().take(2).collect())
  println(line.split_whitespace())
  println("ab".to_upper().pad_start(4, '0'))
  println("値".pad_end(4, "・"))
}
```

```text title="実行結果"
Some(1)
Some("🍎式")
['🍎', '式']
["🍎式", "12"]
00AB
値・・・
```

- `find(s)` は最初の一致位置を 0 始まりで返します。一致しなければ `None`、空文字列を検索すると `Some(0)` です。
- `substring(i, j)` は i 以上 j 未満を取り出します。負数、長さを超える位置、i が j より大きい場合は `None` です。位置は [文字列の長さ](../text/) と同じ Unicode スカラー値で数えます。
- `chars()` は `Iterator[Char]` です。`split_whitespace()` は Unicode の空白を区切りにして、空欄を除いた配列を返します。
- `replace(from, to)` は重ならない一致をすべて置換します。`to_lower()` と `to_upper()` は小文字と大文字への変換です。
- `repeat(n)` は文字列を n 回繰り返します。`pad_start(n, fill)` と `pad_end(n, fill)` は、長さが n に届くまで文字または文字列を繰り返して補います。空の補い文字列なら元の文字列を返します。

繰り返し回数と幅は 0〜1,048,576、置換・大小文字変換・繰り返し・幅の調整・書式化で生成する文字列は UTF-8 で 1 MiB までです。範囲外の指定は `SHK-R007` です。

## 配列や構造体の中の文字列の表示

`println` は文字列や文字をそのまま出力しますが、配列・タプル・構造体・`Option` などの中にある文字列は `"…"`、文字は `'…'` で囲んで表示します。区切りの `, ` を含む文字列や空の文字列も、要素の数と境界がわかります。

```shiki
struct Sample { name: String, grade: Char }

fn main() effects { Console } {
  let parts = "a,b, c".split(", ")
  println(parts)
  println(parts[0])
  println(Some(""))
  println(Sample { name: "line\n2", grade: 'A' })
}
```

```text title="実行結果"
["a,b", "c"]
a,b
Some("")
Sample { grade: 'A', name: "line\n2" }
```

引用符の中では `\`、引用符、改行などの制御文字を `\\`、`\"`、`\n` のように Shiki のリテラルと同じ書き方で表示します。`to_string()` と `@derive(Display)` も同じ文字列を返し、失敗した `assert` の値も同じ形式です。詳しくは [ADR 0121](https://github.com/ks250206/shiki-lang/blob/main/specification/0121-nested-string-display.md) を参照してください。

## 計算結果と診断を分ける

`effects { Console }` を持つ関数内で `eprintln("入力を確認してください")` と書くと、標準エラーに改行付きで出力します。`await` は不要です。`Console.capture` や `Console.handle` の内側では `println` と同じハンドラーに届きます。`format` や `eprintln` と同名の関数が定義されている場合は、その関数を呼びます。
