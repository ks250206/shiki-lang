---
title: 文字列と安全な整数演算
description: Unicode 文字列を分割して整数に変換し、入力ミスやオーバーフローを Option で扱います。
---

カンマで区切った金額の合計を求めてみましょう。空欄や数値以外の入力を見落とさないように、合計を計算できた場合だけ `Some` で返します。

[Playground で合計の例を開く](../../playground/?example=text)

```shiki title="text.shiki"
fn total(line: String) -> Option[Int] {
  let mut sum = 0
  for part in line.split(",") {
    let amount = part.trim().to_int()?
    sum = sum.checked_add(amount)?
  }
  Some(sum)
}

fn main() effects { Console } {
  println(total("12, 20, 10"))
  println(total("12, ?, 10"))
  println(total("9223372036854775807, 1"))
}
```

```text title="実行結果"
Some(42)
None
None
```

1. `split(",")` で `Array[String]` に分けます。連続する区切りの間や末尾の空欄も残ります。
2. `trim()` で両端の空白を除き、`to_int()` で 10 進整数を読みます。先頭の `+` と `-` は使えます。空欄、桁区切り、範囲外の値は `None` になります。
3. `checked_add` が加算結果を `Option[Int]` で返します。どちらの [`?`](../errors/) も `None` を受け取ると、その場で `total` から `None` を返します。

## 文字列補間

`f"..."` の中で `{...}` に式を書くと、左から順に一度ずつ評価して結果を埋め込みます。波括弧そのものは `{{` と `}}` で表します。通常の文字列と生文字列では波括弧をそのまま扱います。

```text title="interpolation.shiki"
fn main() effects { Console } {
  let name = "Ada"
  let items = [2, 5]
  let price = 3.5
  println(f"{{{name}}} count={items.len()} sum={items[0] + items[1]}")
  println(f"id={7:04} hex={255:x} price={price:.2f}")
}
```

```text
{Ada} count=2 sum=7
id=0007 hex=ff price=3.50
```

式の型には `Display` が必要です。構造体は `@derive(Display)` で表示できるようにします。`F64` の小数点以下を 2 桁にするには `:.2f`、整数の基数を変えるには `:x`、`:X`、`:o`、`:b` を使います。`:>8` と `:<8` は幅 8 で右寄せと左寄せを指定します。寄せ方を省くと右寄せです。幅と精度は `:8.2` のように並べて書けます。`:08.2` は符号の後ろをゼロで埋めます。`:,` は整数部を 3 桁ごとに区切り、`:>12,.2` のように幅や精度と組み合わせられます。`f"outer={f"inner={name}"}"` のように補間も入れ子にできます。

## 複数行の文字列と生文字列

<!-- shiki-guide text: 複数行の文字列と生文字列 -->

`"""` で囲むと改行を含む文字列を書けます。開始直後の改行と、終わりの `"""` だけの行は値に含まれず、各行に共通する先頭の空白を除きます。`r"..."` はバックスラッシュをそのまま残す生文字列で、`"` を含めるときは `r#"..."#` のように `#` を加えます。

```shiki
fn main() effects { Console } {
  let usage = """
    使い方: tool [オプション]
      -h  ヘルプを表示
    """
  println(usage)
  println(r"C:\shiki\bin")
  println(r#"{"name": "shiki"}"#)
}
```

```text title="実行結果"
使い方: tool [オプション]
  -h  ヘルプを表示
C:\shiki\bin
{"name": "shiki"}
```

終わりの `"""` を内容より浅く置くと、その差の空白が各行に残ります。`r"""..."""` は字下げを同じ規則で除く複数行の生文字列です。値を埋め込むときは `format` を使います。

## 文字数とバイト数を区別する

```shiki
fn main() effects { Console } {
  let name = "式🍎"
  println(name.len())
  println(name.byte_len())
  println(name.get(1))
  println(name.get(2))
}
```

```text title="実行結果"
2
7
Some('🍎')
None
```

| メソッド | 意味 |
| --- | --- |
| `len()` / `byte_len()` | Unicode スカラー値の個数 / UTF-8 のバイト数 |
| `get(i)` | 0 始まりの `Option[Char]`。負数と範囲外は `None` |
| `is_empty()` | 空なら `true` |
| `starts_with(s)` / `ends_with(s)` / `contains(s)` | 先頭・末尾・部分文字列の一致を判定 |

見た目が同じでも、`"é"` は 1 個、`"e\u{301}"` は 2 個のスカラー値です。文字列の内容は自動で正規化されません。そろえて比べる方法は[表記の違いをそろえる](#表記の違いをそろえる)で説明します。`len()` は数えた個数を文字列に記録し、2 回目からは一定時間で返します。ASCII だけの文字列の `get(i)` も一定時間です。それ以外の文字列の `get(i)` は直前に読んだ位置（または先頭・末尾の近いほう）から数えるため、`for i in 0..<s.len() { s.get(i) }` のように順に読むループは文字列の長さに比例する時間で終わります。離れた位置を読むときは、その距離に比例する時間がかかります。`substring(i, j)` と `s[i..<j]` も同じ位置から数え始めるので、ASCII だけの文字列では取り出す長さに比例する時間で終わります（[ADR 0227](https://github.com/ks250206/shiki-lang/blob/main/specification/0227-shared-text-and-slices.md)）。文字列を別の変数に入れたり関数に渡したりしても、内容はコピーされません。

Native Core では、UTF-8 で 256 バイトを超える非 ASCII の文字列を位置で読むと、最初の 1 回だけ全体を数えて索引を作ります。`s[i..<j]` と `get(i)` は、それ以降どの位置から読んでも文字列の長さにほとんど影響されません。大きな文字列の一部だけを残した場合、元の文字列は解放されます（[ADR 0354](https://github.com/ks250206/shiki-lang/blob/main/specification/0354-linear-string-positions-and-accumulation.md)）。

### ループで文字列を組み立てる

末尾への追加は、どの書き方でも全体の長さに比例する時間で終わります。`s += x`、`s = s + a + b`、`s = f"{s}{x}"` は同じ処理になります。追加の前に別の変数へ入れた値は変わりません。

先頭への追加（`s = x + s`）は、毎回それまでの全体をコピーするため、長さの 2 乗に比例する時間がかかります。配列に集めて、最後に逆順にしてつなげてください。

```shiki title="binary.shiki"
fn binary(n: Int) -> String {
  let mut digits: Array[String] = []
  let mut rest = n
  while rest > 0 {
    digits = digits.push((rest % 2).to_string())
    rest = rest / 2
  }
  digits.reverse().join("")
}

fn main() effects { Console } { println(binary(10)) }
```

```text title="実行結果"
1010
```

`repeat`、`pad_start` など回数や幅を指定して長い文字列を作る操作には、結果の大きさに [1 MiB の上限](../basics-formatting/)があります。`replace`、`replacen`、`to_upper`、`to_lower` の上限は 16 MiB です（Wasm では 1 MiB）。`+`、`f"..."`、`join` にこの上限はありません。

## 表記の違いをそろえる

「が」は 1 文字でも、「か」と濁点の 2 文字でも書けます。画面では同じに見えても、`==` は等しくないと判定します。macOS のファイル名や PDF から取り出した文字列でよく起こる違いです。`std.text` の `nfc` で形をそろえてから比べます。

```shiki title="normalize.shiki"
import std.text

fn main() -> Result[Unit, String] effects { Console } {
  let typed = "が"
  let file_name = "か\u{3099}"
  println(typed == file_name)
  println((typed.len(), file_name.len()))
  println(text.nfc(file_name)? == typed)
  println(text.is_nfc(file_name))
  Ok(())
}
```

```text title="実行結果"
false
(1, 2)
true
false
```

全角と半角、`①` や `㈱` のような文字の違いも無視して検索したいときは、`nfkc` でキーを作ります。

```shiki title="search-key.shiki"
import std.text

fn key(s: String) -> Result[String, String] {
  Ok(text.nfkc(s)?.to_lower())
}

fn main() -> Result[Unit, String] effects { Console } {
  println(key("ＡＢＣ１２３")? == key("abc123")?)
  println(text.nfkc("ｶﾞｽ ㈱ ① ㎏ x²")?)
  println(text.nfc("ｶﾞｽ ㈱ ① ㎏ x²")?)
  Ok(())
}
```

```text title="実行結果"
true
ガス (株) 1 kg x2
ｶﾞｽ ㈱ ① ㎏ x²
```

`nfkc` と `nfkd` は照合用です。`x²` は `x2` になり、元には戻せません。**元の文字列をこの結果で上書きせず**、キーを別に持たせてください。保存する文字列の形をそろえるなら `nfc` を使います。

| 関数 | 用途 |
| --- | --- |
| `text.nfc(s)` / `text.nfd(s)` | 同じ文字を表す表記を、合成した形 / 分解した形にそろえる |
| `text.nfkc(s)` / `text.nfkd(s)` | 全角・半角や丸数字などの違いも除く。照合や検索のキーに使う |
| `text.is_nfc(s)` / `is_nfd` / `is_nfkc` / `is_nfkd` | すでにその形なら `true`。長さの上限はない |

- 変換の戻り値は `Result[String, String]` です。入力か結果が UTF-8 で 1 MiB を超えると `Err` になります。
- 正規化は明示して呼んだときだけ行います。`==`、`Map` のキー、`len()` の結果は変わりません。`Map` のキーをそろえるには、入れるときと引くときの両方で同じ変換を呼びます。
- 正規化しても大文字と小文字はそろいません。上の `key` のように `to_lower()` を組み合わせます。
- インタプリタ、Native、WASI は Unicode 18.0.0 の表を使います。`--target js` と `--target wasm-gc` は Node.js やブラウザーの `String.prototype.normalize` とその環境の Unicode 表を使います。新しい版で追加された文字を含むと結果が変わることがあります。Node.js では `process.versions.unicode` で版を確認できます。
- `--target browser` のライブラリでは、正規化を呼ぶプログラムのビルドは `SHK-B001` になります。詳しくは [ADR 0385](https://github.com/ks250206/shiki-lang/blob/main/specification/0385-unicode-normalization.md) を参照してください。

## 前後を除き、区切りで分ける

```shiki
fn main() effects { Console } {
  let line = "  key = 式🍎 = 値  "
  println(line.trim_start().strip_prefix("key"))
  println(line.trim().split_once(" = "))
  println(line.trim().rsplit_once(" = "))
  println(line.find("🍎"))
  println("a,b,c,d".splitn(2, ","))
  println("--==x==--".trim_matches("-="))
  println("aaaa".replacen("a", "b", 2))
  println("式🍎c".reverse())
  println("Shiki".eq_ignore_case("SHIKI"))
}
```

```text title="実行結果"
Some(" = 式🍎 = 値  ")
Some(("key", "式🍎 = 値"))
Some(("key = 式🍎", "値"))
Some(9)
["a", "b,c,d"]
x
bbaa
c🍎式
true
```

| メソッド | 意味 |
| --- | --- |
| `trim()` / `trim_start()` / `trim_end()` | Unicode の空白（`White_Space`）を両端・先頭・末尾から除く |
| `trim_matches(chars)` | `chars` に含まれる文字を両端から除く。`chars` は文字の集合で、部分文字列ではない |
| `strip_prefix(s)` / `strip_suffix(s)` | 先頭・末尾が `s` なら残りを `Some` で返し、そうでなければ `None` |
| `split_once(sep)` / `rsplit_once(sep)` | 最初・最後の `sep` で 2 つに分けた `Option[(String, String)]` |
| `find(s)` / `rfind(s)` | 最初・最後に一致した位置。`len()` や `get(i)` と同じスカラー値の番号 |
| `splitn(n, sep)` | 最大 `n` 個に分ける。最後の要素に残りが入る。`n` が 0 なら空の配列、負数は実行時エラー |
| `replacen(from, to, n)` | 先頭から最大 `n` 個を置き換える。負数は実行時エラー |
| `reverse()` | スカラー値の順に逆転する。結合文字は前の文字から離れる |
| `is_ascii()` | すべて ASCII なら `true` |
| `eq_ignore_case(s)` | `to_lower()` 同士が等しいか。`"ß"` と `"SS"` のように小文字化で一致しない組は `false` |
| `trim_start_matches(chars)` / `trim_end_matches(chars)` | `chars` に含まれる文字を先頭・末尾だけから除く。`trim_matches` と同じく文字の集合 |
| `rsplit(sep)` | `split(sep)` の結果を後ろから並べた配列 |
| `count(s)` | 重ならない `s` の出現回数。`"aaaa".count("aa")` は 2。空文字列は文字の間と両端に一致し、`len() + 1` |
| `char_byte_indices()` | `Iterator[(Int, Char)]`。各文字の UTF-8 先頭バイト位置と文字を返す。`"a式🍎"` の位置は 0、1、4。末尾は `byte_len()` で 8 |
| `char_indices()` | `(位置, 文字)` の組のイテレータ。位置は `len()` や `get(i)` と同じスカラー値の番号で、`chars().enumerate()` と同じ |

空の区切りは各スカラー値の境界に一致します。`"abc".split_once("")` は `Some((, abc))`、`"式🍎".replacen("", "-", 2)` は `-式-🍎` です。

## 文字の種類を調べる

```shiki
fn main() effects { Console } {
  for c in ['A', 'ß', '7', '½', '式'] {
    println(format("{} {} {} {} {}", c, c.to_int(), c.is_alphabetic(), c.is_numeric(), c.is_whitespace()))
  }
  println('\u{3000}'.is_whitespace())
  println('f'.to_digit(16))
  println('٣'.to_digit(10))
  println('ß'.to_upper())
  println(Char.from_int(127822))
  println(Char.from_int(55296))
}
```

```text title="実行結果"
A 65 true false false
ß 223 true false false
7 55 false true false
½ 189 false true false
式 24335 true false false
true
Some(15)
None
SS
Some('🍎')
None
```

| メソッド | 意味 |
| --- | --- |
| `is_xid_start()` / `is_xid_continue()` | Unicode UAX #31 の XID_Start / XID_Continue。識別子の先頭 / 後続に使えるかを判定する。`_` と数字は後続のみ。Shiki の識別子では先頭の `_` も別途許可する |
| `is_alphabetic()` / `is_numeric()` / `is_alphanumeric()` | Unicode の `Alphabetic`、一般カテゴリ `N`（`Nd`・`Nl`・`No`）、そのどちらか |
| `is_whitespace()` / `is_uppercase()` / `is_lowercase()` | Unicode の `White_Space`・`Uppercase`・`Lowercase` |
| `is_ascii()` と `is_ascii_alphabetic()`、`is_ascii_alphanumeric()`、`is_ascii_digit()`、`is_ascii_hexdigit()`、`is_ascii_uppercase()`、`is_ascii_lowercase()`、`is_ascii_whitespace()`、`is_ascii_control()`、`is_ascii_graphic()`、`is_ascii_punctuation()` | ASCII の範囲だけで判定する。`is_ascii_whitespace` は空白・`\t`・`\n`・`\u{0C}`・`\r`、`is_ascii_control` は `\u{0}`〜`\u{1F}` と `\u{7F}`、`is_ascii_graphic` は `!`〜`~`、`is_ascii_punctuation` はそのうち英数字以外 |
| `is_digit(radix)` / `to_digit(radix)` | `0`〜`9` と `a`〜`z`（大文字も可）を `radix` 進の数字として読む。`radix` が 2〜36 の外なら実行時エラー |
| `to_upper()` / `to_lower()` | `String` を返す。`'ß'.to_upper()` は `"SS"` |
| `to_int()` | Unicode スカラー値 |
| `Char.from_int(n)` | スカラー値から `Option[Char]`。負数、サロゲート（`0xD800`〜`0xDFFF`）、`0x10FFFF` を超える値は `None` |

`to_digit` は ASCII の数字だけを読みます。`'٣'` は `is_numeric()` ですが `to_digit(10)` は `None` です。

## 文字列を組み立てる

`+` は2つの文字列をつなげた新しい文字列を返します。`let mut` の変数には `line += 部分` と書けます。`line = line + 部分` と同じ意味です。文字や文字列のイテレータは `collect_string()` で1つの文字列にまとめます。

```shiki
fn main() effects { Console } {
  let mut line = "id"
  for n in 1..=3 {
    line += "," + n.to_string()
  }
  println(line)
  println("hello".chars().filter(fn(c: Char) { c != 'l' }).collect_string())
  println(["a", "b", "c"].iter().collect_string())
}
```

```text title="実行結果"
id,1,2,3
heo
abc
```

1文字ずつ追加するときは `s = s.push_char(c)` と書きます。`s + c.to_string()` と同じ値です。できあがりの大きさの見当がつくなら、`String.with_capacity(n)` から始めます。`n` は UTF-8 のバイト数で、0〜16,777,216 の外は実行時エラー（`SHK-R007`）です。容量は速度のためのヒントで、値は `""` と等しく、`n` バイトを超えて追加してもかまいません。

```shiki stage2
fn main() effects { Console } {
  let mut word = String.with_capacity(8)
  for c in "a式🍎".chars() { word = word.push_char(c) }
  println((word, word.byte_len()))
}
```

```text title="実行結果"
("a式🍎", 8)
```

区切り文字を挟むなら配列の `join(",")` も使えます。整数を `r` 進数の文字列にする `to_string_radix(r)` と逆向きの `Int.parse_radix(s, r)` は [整数の幅と範囲](../values/) にあります。

## 失敗したときの値を決める

```shiki
fn main() effects { Console } {
  let xs: Array[Int] = []
  let response: Result[Int, String] = Err("未入力")
  println(xs.first().unwrap_or(0))
  println(response.is_err())
  println(8.checked_div(0).is_none())
}
```

```text title="実行結果"
0
true
true
```

- `Array.first()` と `last()` は空の配列で `None` を返します。配列・マップ・集合で `is_empty()` を使えます。
- `Option` では `is_some()` と `is_none()`、`Result` では `is_ok()` と `is_err()` で状態を確認します。`unwrap_or(x)` の引数は成功時にも評価します。失敗時だけ処理したいときは `match` を使います。
- `Int` の `checked_add`、`checked_sub`、`checked_mul`、`checked_div`、`checked_rem` は 64 ビットの範囲を超えた場合に `None` を返します。除算・剰余ではゼロ除算と `Int.MIN` を `-1` で割る場合も `None` です。通常の演算子では実行時エラーになります。

部分文字列の抽出、数値の丸め、指数表記、標準エラーへの出力は [数値計算と文字列の書式](../basics-formatting/) で試せます。
