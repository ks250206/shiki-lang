---
title: 正規表現・バイト列と高精度の数値計算
description: 試料名を検索してハッシュを求め、UUID を読み書きします。大きな整数、有理数、十進数の丸め、区間演算、環境変数の権限も扱います。
---

[標準ライブラリの公開型と関数を検索する](../../reference/std/)・[ハッシュと乱数の使い分け](../../reference/effects/)・[標本抽出と暗号](../crypto/)

## 試料名を検索して保存用の識別子を作る

[Playground で開く](../../playground/?example=standard)と、正規表現に一致した最初の試料名「試料42」の UTF-8 バイト列から SHA-256 を計算できます。左側の UUID は別に受け取った 16 バイトの識別子です。「42」を「43」に変更して、どの部分が変わるか比べてみましょう。

```shiki title="examples/standard.shiki"
import std.bytes
import std.hash
import std.regex
import std.uuid

fn report() -> Result[String, String] {
  let found = regex.find("試料[0-9]+", "試料42 / 試料57")?
  let label = found.ok_or("試料名がありません")?
  let digest = hash.sha256(bytes.utf8(label)?)?
  let raw = bytes.from_hex("01890f3ea1f8752f819542b1706c3478")?
  let id = uuid.from_bytes(raw)?
  Ok(uuid.format(id) + " " + digest)
}

fn main() effects { Console } {
  println(report())
}
```

```text title="実行結果"
Ok("01890f3e-a1f8-752f-8195-42b1706c3478 6b433a68964b470c4897f6f6c22139bf0c1ed3a8a7e9758b984972d616cb6b4a")
```

この例では `ok_or` で試料名が見つからないときのメッセージを指定しました。`regex.find` の戻り値も直接確認してみましょう。`Ok(None)` は一致がないこと、`Err` は正規表現の誤りや上限超過を表します。

```shiki
import std.regex

fn main() effects { Console } {
  println(regex.find("試料[0-9]+", "記録なし"))
  println(regex.find("試料[0-9]+", "試料57 を再測定"))
  println(regex.replace_all("[0-9]+", "試料57", "X"))
}
```

```text title="実行結果"
Ok(None)
Ok(Some("試料57"))
Ok("試料X")
```

- `regex.is_match` は一致の有無、`regex.find_all` は重なりのない一致を順番に返します。`replace_all` は置換文字列をそのまま使います。`$1` や `${name}` でグループを参照するには `replace_expand` と `replace_all_expand`（グループ名は続く英数字と `_` をすべて含むので、グループ 1 の直後に `x` を続けるには `$1x` ではなく `${1}x` と書きます。パターンにないグループを参照すると `Err` です）、一致ごとに関数で置換文字列を作るには `replace_all_with` を使います。パターンは UTF-8 で 1,024 バイト、対象と置換結果はそれぞれ 16 MiB、全件検索と置換は 1,048,576 件までです（WASM と Playground では 1 MiB と 65,536 件）。回数指定の繰り返し（`{n}`・`{n,}`・`{n,m}`）を始めない `{` は、RE2 と同じく文字そのものです。たとえば `{{(.*?)}}` は `{{name}}` に一致します。不正なパターンは `Err("invalid or oversized regex: unclosed group")` のように理由を付けて返します（[ADR 0222](https://github.com/ks250206/shiki-lang/blob/main/specification/0222-regex-literal-braces.md)）。
- `regex.find_all_spans` などが返す `Match` の `start` と `end` は、`String.chars()` や `substring` と同じ Unicode スカラー単位の位置です。`text.substring(m.start, m.end)` は `m.text` と同じ文字列になります。UTF-8 のバイト位置は `byte_start` と `byte_end`、バイト長は `byte_len()` で得られます。
- `std.bytes` では `utf8` と `from_utf8`、`hex` と `from_hex`、`base64` と `from_base64` が対になります。バイト列は [画像](../images/)や `Fs.read_bytes` と同じ `Array[Int]` です。0〜255 の範囲外の値、不正な UTF-8 や Base64 は `Err` になります。1 回の変換で扱うバイト列は 16 MiB（WASM と Playground では 1 MiB）までです。`i64_to_be` と `i64_to_le` は失敗しないため値を直接返します。互換性のため、`f64_to_be` と `f64_to_le` は失敗しませんが `Result` を返します。
- 整数のバイト列は `u16`・`i16`・`u32`・`i32`・`i64`・`u64` のそれぞれに `*_to_be`・`*_to_le`・`*_from_be`・`*_from_le` があります。範囲外の値、長さの違うバイト列、0〜255 の外の要素は `Err` です。`Int` は符号付き 64 ビットなので、`u64_to_*` は負の値を、`u64_from_*` は 9,223,372,036,854,775,807 を超える値を `Err` にします。8 バイトのビット列をそのまま扱うには `i64_to_*` と `i64_from_*` を使います。
- 標準ライブラリの関数は、入力によって失敗するときだけ `Result` を返し、どの入力でも成功するときは値を直接返します。値がないだけなら `Option` です。例外は、互換性のため `Result` のままにした `f64_to_be` と `f64_to_le` です（[ADR 0067](https://github.com/ks250206/shiki-lang/blob/main/specification/0067-stdlib-api.md)）。
- `std.exact` の `Interval` の下端と上端は `lower()` と `upper()` で読みます。`exact.interval(low, high)` の引数と同じ名前のフィールド `low`・`high` は非公開で、`low()`・`high()` というメソッドはありません。
- Latin-1、Windows-1252、Shift_JIS のバイト列は、それぞれ `bytes.from_latin1`、`bytes.from_windows1252`、`bytes.from_shift_jis` で変換します。例えば `bytes.from_latin1([181, 65])` は `Ok("µA")`、`bytes.from_windows1252([128])` は `Ok("€")`、`bytes.from_shift_jis([147, 250, 150, 123])` は `Ok("日本")` です。Latin-1 では 128 は制御文字です。不完全な Shift_JIS は `Err` になります。大きなファイルは [行単位で読み取れます](../files/)。
- `hash.sha256` と `hash.sha512` は小文字の 16 進文字列を返します。表示上同じ文字でも、元のバイト列が異なるとハッシュが変わります。
- `uuid.parse` と `uuid.format` はハイフン付きの文字列、`uuid.from_bytes` と `uuid.bytes` は 16 バイトの配列を扱います。値に対するメソッド `id.to_string()`、`id.to_bytes()?` でも同じ結果を得られます。`uuid.v7(millis, random)` には Unix 時刻のミリ秒と 10 バイトの乱数を渡します。同じ引数なら同じ UUID になります。

## 桁と丸め方を決める

大きな整数や金額は文字列から読み込みます。次の例では、2 の 64 乗をさらに 2 乗し、3 分の 1 を小数点以下 6 桁で表示し、19.95 を 3 人で等分します。[Playground で計算する](../../playground/?example=exact)か、`shiki run examples/exact.shiki` で試せます。

```shiki title="examples/exact.shiki"
import std.exact

fn calculate() -> Result[String, String] {
  let n = exact.bigint("18446744073709551616")?
  let square = n.mul(n)?
  let part = exact.rational("1/3")?
  let price = exact.decimal("19.95")?
  let third = price.div(exact.decimal("3")?, 2, exact.HalfEven)?
  let bounds = exact.interval(1.0, 1.0)?.div(exact.interval(3.0, 3.0)?)?
  assert bounds.lower() < bounds.upper()
  assert bounds.contains(1.0 / 3.0)
  Ok(square.format() + " " + part.to_decimal(6, exact.HalfEven)?.format() + " " + third.format())
}

fn main() effects { Console } {
  println(calculate())
}
```

```text title="実行結果"
Ok("340282366920938463463374607431768211456 0.333333 6.65")
```

`std.exact` の 5 種類の値は、それぞれ同じ型どうしで `add`、`sub`、`mul`、`div` が使えます。演算と読み込みは `Result` を返します。

| 型 | 用途と注意点 |
| --- | --- |
| `BigInt` | 多倍長整数です。除算は 0 方向に丸めます。`rem` が返す余りの符号は割られる数と同じです。 |
| `Rational` | 有理数を約分して保持します。`"4/-6"` は `"-2/3"` になります。分母 0 はエラーです。 |
| `Decimal` | 加減算は大きい方の小数桁数、乗算は桁数の和を保持します。除算と `round` では桁数と丸め方を指定します。 |
| [`BigFloat`](../bigfloat/) | 有効ビット数と丸め方を指定する 2 進浮動小数点数です。四則演算ごとに結果の精度を選べます。 |
| `Interval` | 有限な `F64` を両端とする閉区間です。四則演算・初等関数（`sqrt`・`exp`・`ln`・`sin`・`cos`・`atan`・`sinh`・`cosh`・`powi`・`sqr`）で下端を低い側、上端を高い側へ外向き丸めします。区間集合演算（`neg`・`abs`・`hull`・`intersect`・`overlaps`・`subset_of`）も備えます。 |

`BigInt`、`Rational`、`Decimal` の入力と表示結果は、それぞれ符号や区切りを含めて 1 MiB（1,048,576 バイト、十進 100 万桁余り）までです。演算の結果は 2 進のまま持ち、表示や文字列の操作で必要になったときに十進に直すので、続けて計算しても桁数に比例する時間で済みます。`compare` は数値の大小を −1、0、1 で返します。十進数の `1.0` と `1.00` は `compare` で等しく、`==` では桁数が異なるため別の値です。小数桁数は 0〜1,024 です。

### 演算子で計算する

`BigInt`、`Rational`、`Decimal` は、同じ型どうしなら `Int` と同じ演算子で計算できます。`println` は `12345`、`3/4`、`12.30` のように数として表示します。

```shiki
import std.exact as e

fn main() -> Result[Unit, String] effects { Console } {
  let big = e.bigint("18446744073709551616")?
  println(big * big + e.bigint_from_int(1))
  println((big / e.bigint_from_int(3)).to_int())
  println(e.bigint_from_int(2).pow(64)? == big)
  let mut total = e.decimal_from_int(0)
  for price in ["19.95", "0.05", "3.10"] {
    total += e.decimal(price)?
  }
  println(total)
  println(e.ratio(1, 3)? + e.ratio(1, 6)? < e.ratio(2, 3)?)
  Ok(())
}
```

```text title="実行結果"
340282366920938463463374607431768211457
Some(6148914691236517205)
true
23.10
true
```

- `+`、`-`、`*`、単項 `-`、`<`、`<=`、`>`、`>=` は 3 つの型すべてで使えます。`/` は `BigInt`（0 方向に切り捨て）と `Rational`（正確な商）、`%` は `BigInt` だけです。`Decimal` の除算は結果の桁数と丸め方を決める必要があるので、`div(other, scale, rounding)` を使います。
- 0 で割ると `SHK-R002`、結果が 1,048,576 バイトを超えると `SHK-R001` で止まります。`Int` のオーバーフローと同じ扱いです。失敗を `Result` で受け取りたい場合は `add` や `div` などのメソッドを使います。
- 型の異なる値や `Int` とは直接計算できません。`bigint_from_int`、`rational_from_int`、`decimal_from_int`、`ratio(分子, 分母)` で変換し、`to_int()` で `Option[Int]` に戻します。`Rational` の `numerator()` と `denominator()`、`Decimal` の `scale()` と `to_rational()` もあります。
- `BigInt` の `pow(指数)`、`gcd(other)`、`isqrt()` は `Result` を返します。`pow` は掛け算を始める前に結果の大きさを見積もり、`2` の `100000000` 乗のような上限を超える計算をすぐに `Err` にします。
- 比較演算子は数値の大小を比べます。`==` は従来どおり `Decimal` の桁数も比べるので、`0.30` と `0.3` は `<=` と `>=` の両方を満たしても `!=` です。`BigFloat` には演算子がありません（[精度と丸め](../bigfloat/)を参照）。

### ちょうど中間の値

`HalfEven` は最も近い値を選び、ちょうど中間なら最後の桁が偶数の方へ丸めます。`TowardZero` は 0 方向、`Floor` は負の無限大方向、`Ceil` は正の無限大方向です。

```shiki
import std.exact as e

fn amounts() -> Result[String, String] {
  let rate = e.rational("-1/8")?
  let near = rate.to_decimal(2, e.HalfEven)?
  let low = rate.to_decimal(2, e.Floor)?
  Ok(near.format() + " " + low.format())
}

fn main() effects { Console } {
  println(amounts())
}
```

```text title="実行結果"
Ok("-0.12 -0.13")
```

### 区間の端を読む

`bounds.lower()` と `bounds.upper()` は下端と上端を返します。3 分の 1 は `F64` で正確に表せないので、上の例では 2 つの異なる値に挟まれます。区間の計算が保証するのは、渡した `F64` の値から出発したときの範囲です。測定誤差を含める場合は、最初からその幅を含む区間を渡してください。

`Interval` は四則演算に加えて、OS の数学ライブラリに依存しない外向き丸め付きの初等関数（`sqrt`・`exp`・`ln`・`sin`・`cos`・`atan`・`sinh`・`cosh`・`powi`・`sqr`）と区間集合演算（`neg`・`abs`・`hull`・`intersect`・`overlaps`・`subset_of`）を提供します。`sin`・`cos` は高精度の $\pi$ 引数縮小と極値 $\pm 1$ の包含を行い、`sqr`・偶数乗の `powi`・`cosh` は `0` を跨ぐ区間でそれぞれ下端 `0.0`・`1.0` を保ちます。定義域外（負の `sqrt`、非正の `ln`、`0` を含む区間の負冪）や上端の溢れは `Err` を返し、全ターゲットで IEEE 754 ビット単位に一致します。

これらの純粋な計算は [単体ビルド](../build/)でも実行できます。配布版 CLI には必要な依存ライブラリが含まれます。

## 環境変数と乱数を許可する

次の例はローカルの CLI で実行します。`env.get` は指定した変数を読み、`Uuid.v4()` は OS の乱数から UUID 文字列を生成します。[非同期関数](../async/)に効果を宣言しても、既定の実行権限ではどちらも拒否されます。

```shiki title="examples/environment.shiki"
import std.env

async fn main() effects { Async, Environment, Random, Console } {
  println(await env.get("SHIKI_MODE"))
  println(await Uuid.v4())
}
```

```text title="実行結果"
Err("permission denied: Env.get")
Err("permission denied: Uuid.v4")
```

以下の内容を `policy.json` に保存します。プログラムに読ませる変数だけを `environment` に列挙します。

```json
{"environment":["SHIKI_MODE"],"random":true}
```

```sh
SHIKI_MODE=demo shiki run examples/environment.shiki --policy policy.json
```

最初の行は `Ok(Some("demo"))`、次の行は生成した UUID を含む `Ok` になります。許可した変数が未設定なら `Ok(None)` です。環境変数の値はプログラムから表示できるため、機密情報を含む変数を例に使わないでください。

## グループに付けた名前で取り出す

`regex.capture_named("(?P<id>[0-9]+)", "試料42", "id")?` は `Some("42")` です。`regex.capture(pattern, text, 0)?` は最初の一致全体、1 以降は左から数えたグループです。省略可能な部分がなければ `None`、番号や名前が存在しなければ `Err` です。`regex.split("[,;]", "x,,y;")?` は空欄を保ちます。区切りは 1,024 回までです。

## 許可した環境変数と UUID v4

`await env.list()` で取得できるのは、ポリシーに列挙した変数のうち設定済みの名前と値だけです。名前順で重複を除き、合計 64 KiB を上限とします。権限が空なら拒否されます。`await uuid.v4()` はホストの乱数を使い、成功時は `uuid.UUID` を返します。`Async` に加え、前者は `Environment`、後者は `Random` の効果を宣言してください。

## Web とデータ変換

- [HTTP サーバー](../http-server/) の `http.route_params` はパス変数を受け取り、`http.query` はクエリを順序付きの組に分けます。`web.serve_async` では権限付きの入出力が使えます。`http.route_async`・`http.wrap_async` は非同期のハンドラーを組み合わせます。
- [型付き変換](../formats/) の `serde.rename` と `serde.with_default` は名前と値の組に対する純粋な変換です。
