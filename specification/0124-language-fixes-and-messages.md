# ADR 0124 — 構文と表示の細かな不具合を直し、診断を書いたものに合わせる

採用。対象は構文解析器、型検査器、すべてのバックエンドの値の表示（インタープリター、ネイティブ AOT、WASM AOT、JavaScript）。新しい予約語、演算子、prelude の名前は追加しない。Issue #184（一部）、#185、#186、#187、#188、#189、#190（一部）、#191、#192（言語と検査器の項目）に対応する。

```shiki
newtype Id = Int
struct Empty {}
trait Area { fn scale(self: Self) -> Int { 1 } fn area(self: Self) -> Int }
fn positive(n: Int) -> Int requires n > 0 ensures result > 0 { n }

fn main() effects { Console } {
  println(-5.abs())
  println(Id(3))
  println(Empty {})
  println(positive(4))
}
```

```text title="実行結果"
-5
Id(3)
Empty {}
4
```

## 決定

### 構文

- **単項マイナスとリテラルのメソッド**（#185）: `-5` は 1 つの整数リテラルとして読む（`-9223372036854775808` が `Int.MIN` になるため）。ただし直後に `.`・`[`・`?`・`(` が続くときは、優先順位の表のとおり後置の演算子を先に適用する。`-5.abs()` は `-(5.abs())` で `-5`（従来は `5`）。浮動小数点数のリテラルは従来から同じ規則だった。
- **`assert` のメッセージ**（#189）: `assert cond, "msg"` は従来、メッセージを別の文として黙って捨てていた。条件の後ろの `,` を SHK-P001「assert takes only a condition, not a message; ...」とし、コメントか `if !(cond) { panic("...") }` を案内する。`assert` にメッセージの引数は追加しない。失敗時の表示は比較の両辺の値で十分であり（ADR 0121）、引数を増やすと契約や証明での扱いを別に決める必要があるためである。
- **1 行のトレイトと契約**（#191）: トレイトの本体では、既定の本体の `}` で終わるメンバーの後ろに区切りがなくても次のメンバーを書ける（impl と同じ）。`requires`・`ensures`・`decreases` の節は、同じ行の次の節や本体の `{` で終わってよい。
- **関数の中の `const`**（#191）: 受け付けず、SHK-P001「const is declared at module level; inside a function body, use let」とする。定数はモジュールの名前で、局所の `let` と役割が重なるためである。
- **式が必要な位置**（#192）: `1 +* 2` や、ブロックの終わりの `let y =` のように識別子以外の字句が式の位置に来たら、`expected identifier` ではなく `expected expression` とする。

- **`Self.列挙子`**（#188）: enum の impl（固有の impl とトレイトの impl）の中では、式とパターンの `Self.Num(n)`、`Self.Zero`、`Self.Pair { a, b }` を impl 対象の enum の列挙子として解決する。型の位置の `Self.Item`（関連型）は従来どおり。
- **`mut self`**（#187）: `fn inc(mut self: Self) -> Self` を固有の impl とトレイトの impl のメソッドとして宣言し、`c.inc()` と呼べる。関数の `mut` 引数と同じく、本体の先頭で受け手を可変に束縛し直すだけで、呼び出し側の値は変わらない。トレイトの宣言は `self: Self` のままでよい。
- **メソッドを型の名前で呼ぶ**: `C.get(c)` は従来どおり受け付けず、SHK-N001 に「get is a method of C: call it on a value, as value.get(...)」と添える（従来は無関係な組み込みの名前を候補に挙げた）。

### 型検査

- **利用者の Iterator を引数に**（#186）: `Iterator[T]` の引数（`zip`、`chain` と、`Iterator[T]` を受け取る利用者の関数）に、`Iterator` または `IntoIterator` を実装した利用者の型を渡せる。`for` と同じく `@iterate` または `into_iter` に書き換える。`flat_map` の閉包が利用者の型を返す場合は従来どおり `Iterator[T]` を返すよう書く。
- **スカラーを物理量で割る**（#190）: `F64 / Quantity[F64, U]` を逆数の次元の物理量とする（`1.0 / r` は Siemens）。インタープリター・ネイティブ・WASM は無次元の 1 として割り、JavaScript は被演算子の順序を保つよう直した（従来は `r / 1.0` と同じ値を返していた）。温度どうしの和と、温度差から温度を引く式の SHK-T010 は、型が記録する `Kelvin` ではなく温度一般の文で案内する。
- **固定幅整数とリテラルの二項演算**（#184）: 二項演算と比較の片方が固定幅整数で、もう片方が接尾辞のない整数リテラル（負号を含む）なら、リテラルをその型として読み、範囲を検査する（`x == 3`、`x < 10`、`2 < x`、`x + 1`、`w >> 1`）。`0b11`・`0x00`・`1_0` などの表記も同じで、`i64` の接尾辞を書いたリテラルは `Int` のまま読む。接尾辞の有無は構文解析器がトークンから記録する（`Program.suffixed`）。

### 値の表示

- **newtype**（#191）: `newtype Id = Int` の値は構築と同じ形 `Id(3)` で表示する（従来は内部のフィールド名を含む `Id { @inner: 3 }`）。`Ok(Positive(7))` のように入れ子でも同じ。中身は従来どおり `.value()` で読み、`.0` は SHK-N001「newtype Id has no field '0'; read the wrapped value with .value()」とする。タプルの添字の構文を newtype に広げることはしない。
- **空の構造体**（#191）: `Empty {}` と表示する（従来は空白が 2 つ）。

### 束縛

- **構築子と同名の `let`**（#191）: `let None = 5`、`let Red = 5` は従来、構築子を黙って隠し、後の `None` が型エラーになった。`Some`・`None`・`Ok`・`Err` と、スコープにある列挙子の名前を `let` で束縛することを SHK-N002 で拒否し、`if let None = value` か `match` を案内する。

### 診断の文（#192）

| 書いたもの | 新しい診断 |
| --- | --- |
| 構造体形式の列挙子の更新 `Shape.Rect { w: 5, ..r }` | SHK-T001。構造体形式の列挙子は `..base` の更新を持たないことと、`match` で取り出して作り直す方法を示す（内部の型名 `Shape@Rect` を出さない） |
| `Shape.Rect(1, 2)` | 「Shape.Rect has named fields; write Shape.Rect { h: ..., w: ... }」 |
| `t.5`（2 要素のタプル） | 「tuple (Int, Int) has no element 5; its elements are .0 to .1」 |
| 閉包の中の `break`・`continue` | 閉包を抜けられないことと、閉包から値を返すか、コールバックの代わりに `for` ループを使う方法を示す。契約、`defer`、ループの外もそれぞれの文にする |
| 入れ子の関数が外側の局所変数を使う | 「...; a nested fn does not capture the local variables of main: pass base as a parameter, or use a closure」 |
| `let f = id[String]` | SHK-T002。型引数は呼び出しにだけ書けること（`id[String](...)`）と、束縛に型を注釈する方法を示す |
| 総称の `+` を `U8` に使う | 「U8 does not implement Add, so Add.Output is undefined; fixed-width integers use arithmetic operators only outside generic functions (ADR 0104)」 |
| 不正なリテラル | `'ab'`、未知のエスケープ、サロゲート、範囲外の整数（`256u8`、`Int` の範囲外）をそれぞれの文にする。番号は SHK-L002 のまま |
| `await` のない `Clock.monotonic_nanos()`、`Channel.new[Int](1)` | 非同期のホスト操作であることと、`await` と `Async` エフェクトの書き方を示す。`Clock`・`Task`・`Channel`・`Atomic`・`Mutex`・`Semaphore` の操作が対象 |
| `format("{}", [1])` | 受け付ける（[ADR 0123](0123-format-every-value.md)） |

診断の番号は変えない。YAML・JSON・時刻・ファイルシステム・標準ライブラリのパス・`unwrap` の `Err` の値・import のパスの文は、標準ライブラリとツールの変更で扱う。

## 見送った項目

- **パターンのリテラルと構築子の引数**（#184）: `match v { 0..=99 => ... }`（`v: U8`）、`Some(3)`、タプル `(1, -2)` に期待される固定幅整数の型を伝えることは見送った。パターンのリテラルは各バックエンドが `Int` の値として比較するため、型を変えるには 4 つのバックエンドの照合と網羅性の検査を同時に変える必要がある。従来どおり `0u8..=99u8`、`Some(3u8)` と書く。
- **原点のずれた温度の乗除**（#190）: 型は次元だけを記録し、`Celsius` と `Kelvin` の温度は同じ型である。`physics.k_B() * temperature` のように絶対温度として積を取る既存のプログラムがあるため、`Celsius` だけを拒否することはできない。利用者の書いた単位名を型に残す変更は別に扱う。
- **同名の列挙子**（#183）: 列挙子の名前は現在モジュールの名前空間を共有しており、型ごとの名前空間に移すには検査器と全バックエンドの列挙子の表を変える必要がある。本 ADR では扱わない。

## 互換性

`-5.abs()` のようにリテラルの負数に後置の演算子を続ける式は値が変わる（`5` から `-5`）。JavaScript で `F64` を物理量で割る式は正しい値になる。これまで型エラーだった `x == 3`（`x: U8`）、`1.0 / r`、`Self.Num(n)`、`mut self`、利用者の Iterator を渡す `zip` が通る。`(-5).abs()` は変わらない。`assert cond, "msg"`、関数の中の `const`、構築子と同名の `let` は構文エラーまたは名前のエラーになる（従来は黙って誤った動作をした）。newtype と空の構造体の表示が変わる。そのほかは診断の文だけの変更である。`shiki compat --against specification/edition-2026.json` の結果は変わらない。

## 試験

`tests/conformance/language-fixes.shiki` で、単項マイナスとリテラルのメソッド、`Int.MIN` のリテラル、newtype と空の構造体の表示、1 行のトレイトと契約、`Self.列挙子`、`mut self`、`zip` と `chain` に渡す利用者の Iterator、スカラーを物理量で割る式、固定幅整数とリテラルの演算をインタープリター、ネイティブ、WASM（`backends.rs`）と JavaScript（`javascript.rs`）で照合する。`crates/shiki-interpreter/tests/diagnostics.rs` の `messages_name_the_written_construct` と `literal_and_syntax_messages_name_the_problem` が上の表の各診断の番号と文を、`methods_and_temperatures_name_the_fix` がメソッドを型の名前で呼んだときと温度の和の文、リテラルの範囲の検査を確かめる。
