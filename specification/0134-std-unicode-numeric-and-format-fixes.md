# ADR 0134 — 標準ライブラリの Unicode・数値・データ形式の扱いを正す

採用。対象は `std.text`・`std.xml`・`std.serde`・`std.regex`・`std.plot`・`std.math`・`std.stats`・`std.bytes`・`std.random`・`std.markdown` と CSV の読み取りで、インタープリター、ネイティブ AOT、WASM AOT、JavaScript（各モジュールが使える範囲）が対象。新しい構文、予約語、演算子は追加しない。`std.xml.try_unescape`、`std.regex` の `replace_expand`・`replace_all_expand`・`replace_all_with`・`Match.byte_start`・`Match.byte_end`・`Match.len` を追加する。

```shiki
import std.text as text
import std.xml as xml
import std.serde as serde
import std.math as math

fn main() effects { Console } {
  println(text.to_snake_case("ÜberÄrger"))
  println(text.slugify("Crème Brûlée à Paris"))
  println(text.display_width("日本語abc👍🏽"))
  println(xml.unescape("&#x41;&#66;&amp;&nbsp;"))
  println(xml.try_unescape("&nbsp;"))
  println(serde.Value.Float(2.0).to_json())
  println(math.gamma(5.0))
  println(math.binomial(3, 5))
}
```

```text title="実行結果"
über_ärger
creme-brulee-a-paris
11
AB&&nbsp;
Err("unknown XML entity: &nbsp;")
2.0
Ok(24)
Ok(0)
```

## 背景

issue #199〜#203 と #205 で、標準ライブラリの次の誤りが報告された。

- `std.text` の大文字・小文字の変換と単語の分割が ASCII だけを見ていた。`slugify` はアクセント付きの文字を落とし、`display_width` は東アジアの全角文字や絵文字の幅を数えなかった（#199）。
- `std.serde` の `Value.to_json` は `NaN` と無限大をそのまま `NaN` と書いて不正な JSON を作り、`2.0` を `2` と書いて整数として読み戻させた（#200）。
- `std.xml` は数値文字参照（`&#65;`、`&#x41;`）を展開せず、未知の実体参照を黙って残した（#201）。
- `std.regex` の `Match.start`・`end` は UTF-8 のバイト位置で、`String` の `substring` や `chars` の位置（Unicode スカラー単位）と食い違った。一致は 1,024 件、入力は 64 KiB までに制限されていた（#202、#220）。
- `std.plot` は 1 系列 1,024 点を超えると理由を示さずに失敗し、エラーはどの系列・どの値が原因かを示さなかった（#203）。
- `std.math.gamma` は負の数と整数で精度が低く、`binomial(n, k)` は `k > n` で `Err` を返した。`std.random` の Poisson 分布は `λ = 0` を拒否し、`std.bytes.f32_from_le` などは `NaN` と無限大を `Err` にした。CSV は末尾の空行を 1 件の空のレコードとして読み、`std.markdown.to_plain_text` は `**強調**` や `` `コード` `` の記号を残した（#205）。

## 決定

- **`std.text`**: 単語の分割と大文字・小文字の判定は Unicode の英字・数字の分類に従う。結合文字（インド系文字の母音記号・ヴィラーマ・ヌクタを含む）とゼロ幅非接合子・接合子（U+200C、U+200D）は単語の一部で、単語を始めも区切りもしない。`to_title_case` は小文字 1 文字に続く大文字の並び（`wORLD`、`iPHONE`）だけを 1 語のままにし、`getHTTPResponseCode` は従来どおり `Get Http Response Code` とする。`slugify` はアクセントを外して ASCII に寄せる（`ß` は `ss`、`Æ` は `Ae` など）。`display_width` は East Asian Width の全角を 2、非スペーシング結合文字・ゼロ幅文字・ソフトハイフン・異体字セレクター・肌の色の修飾子・ハングルの中声と終声字母を 0、幅 2 の文字に ZWJ で続く文字を 0 として数え、記号の後の異体字セレクター 16（`❤\u{FE0F}`）は絵文字表示の 2 列にする。
- **`std.serde`**: `Value.Float` の JSON は、有限でない値を `null`、整数値の浮動小数点数を `2.0` のように小数点付きで書く。
- **`std.xml`**: `unescape` は 10 進・16 進の数値文字参照（先頭の 0 を含んでよい）を XML の Char の範囲で展開し、未知の実体参照は名前の長さによらずそのまま残す。新しい `try_unescape` と `parse` は未知の参照・範囲外の参照・裸の `&` を `Err` にする。
- **`std.regex`**: `Match.start`・`end` は Unicode スカラー単位、新しい `byte_start`・`byte_end` は UTF-8 のバイト位置とする。入力と出力は 16 MiB、一致は 1,048,576 件まで（WASM では 1 MiB と 65,536 件）。`replace_expand`・`replace_all_expand` は `$1`・`${name}` を展開する。`$` の後のグループ名は続く英数字と `_` をすべて含むので、グループ 1 の直後に文字を続けるには `${1}x` と書く。パターンにないグループ（`$1x` のつもりで書いたグループ `1x` を含む）を参照すると、黙って空文字列にせず `Err` を返す。`replace_all_with` は一致ごとにグループの配列から置換文字列を作る関数を受け取る。
- **`std.plot`**: 1 系列 65,536 点（[ADR 0388](0388-plot-accessors-limits-mathtext-preview.md) で 262,144 点に変更）、1 図 12 パネル、出力 32 MiB まで。エラーは系列名、点の番号と座標、範囲、許される値を示す（自動の軸範囲で有限でない値や対数軸の 0 以下の値が見つかったときも、系列名・軸・番号・値を示す）。
- **数値**: `gamma` は 171 以下の正の整数で正確な階乗、負の非整数で反射公式、極で `Err("gamma pole at a non-positive integer")` を返す。反射公式の `sin(πx)` は引数を [-1, 1] に正確に折り返してから計算するので、0 に近い負の数でも桁を失わない（`gamma(-1e-300)` は約 `-1e300`）。F64 に収まらない結果（0 に極めて近い引数を含む）は `Err("gamma overflow")`。相対誤差は 10 未満で約 5e-15、大きな引数や負の引数では |ln Γ(x)| に比例して増え、最大で約 2e-13。`binomial(n, k)` は `k > n` で `Ok(0)`。Poisson 分布は `λ = 0` を受け付けて常に 0 を返す。`f32_from_le` などは `NaN`（正準なビット列）と無限大を返し、F32 で表せない有限の値だけを `Err` にする。
- **CSV**: 末尾の空行はレコードとして数えない（途中の空行は従来どおり 1 列の空のレコード）。
- **`std.markdown`**: `to_plain_text` は強調、コード、リンク、画像（代替テキスト）の記号を取り除く。`to_html` と `to_plain_text` は CommonMark にならって `_斜体_` と `__太字__` も強調とする（単語の内部の `_` は強調にしない）。閉じる `_`・`__` は、CommonMark の区切り記号のスタックと同じく直前の最も近い開く記号と組になるので、`_a _b_` は `b` だけを強調する。組は 1 回の走査で求め、入力の長さに比例する時間で終わる。`*` と `**` は直後が空白なら強調を開かず、直前が空白なら閉じないので、`a * b * c` はそのまま残る。強調は 3 段まで入れ子にでき（`**_x_**`）、`\*` のようなバックスラッシュエスケープは記号をそのまま出す。

## 互換性

上記の関数の結果が変わる。特に `Match.start`・`end` は ASCII 以外を含む文字列で値が小さくなり、バイト位置を使っていたプログラムは `byte_start`・`byte_end` に置き換える必要がある。CSV の `"\n"` は空の配列になる。`Value.Float(2.0).to_json()` は `2.0` を返す。`std.markdown.to_html` は `__init__` を `<strong>init</strong>` に、`_tmp_` を `<em>tmp</em>` に変換するようになる（記号のまま表示するには `\_` と書く）。`replace_expand` でパターンにないグループを参照していたプログラムは `Err` を受け取る。

## 試験

`tests/conformance/std-text-unicode.shiki`・`text-review.shiki`・`numeric-review.shiki`（JavaScript でも照合）、`std-regex-json.shiki`、`std-numeric-formats.shiki` をインタープリター・ネイティブ・WASM で照合し、`crates/shiki-interpreter/tests` の `standard.rs`・`stdlib.rs`・`data_science.rs`・`random.rs` と `crates/shiki-cli/tests/plot.rs` で上限とエラーの文面を確かめる。
