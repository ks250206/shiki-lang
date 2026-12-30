# ADR 0193 — 改行したメソッドチェーン、`await f()?`、`match` の腕の `yield`、`if let` の連鎖、モジュールの別名の隠蔽

採用。対象は構文解析器、リンカー、型検査器の診断、`shiki fmt`。実行時の値やバックエンドの生成規則は変えず、インタープリター、ネイティブ AOT、WASM AOT、JavaScript は同じ構文木を受け取る。新しい予約語・演算子・prelude の名前は追加しない。Issue #252 に対応する。

```shiki
import std.path

struct Request { headers: Array[String], body: String }

impl Request {
  fn with_header(self: Self, h: String) -> Request {
    Request { headers: self.headers.concat([h]), ..self }
  }

  fn with_body(self: Self, body: String) -> Request { Request { body: body, ..self } }
}

async fn half(n: Int) -> Result[Int, String] effects { Async } {
  if n % 2 == 0 { Ok(n / 2) } else { Err(format("{} is odd", n)) }
}

async fn quarter(n: Int) -> Result[Int, String] effects { Async } {
  let h = await half(n)?
  Ok(await half(h)?)
}

generator fn digits(xs: Array[Option[Int]]) -> Iterator[Int] {
  for x in xs {
    match x {
      Some(n) => yield n,
      None => {},
    }
  }
}

fn pair(a: Option[Int], b: Option[String]) -> String {
  if let Some(x) = a && x > 0 && let Some(y) = b { y + x.to_string() } else { "none" }
}

fn describe(path: String) -> Int { path.len() }

async fn main() effects { Async, Console } {
  let req = Request { headers: [], body: "" }
    .with_header("accept: */*")
    .with_body("{}")
  println(req.headers.len())
  println(await quarter(12))
  println(digits([Some(1), None, Some(2)]).collect())
  println(pair(Some(2), Some("x")))
  println(describe("a/b"))
  println(path.join("dir", "file"))
}
```

```text title="実行結果"
1
Ok(3)
[1, 2]
x2
3
dir/file
```

## 背景

ビルダーやイテレーターのメソッドを改行して並べると、行頭の `.` が SHK-P001 になり、式全体を丸括弧で囲む必要があった。ホストの入出力はすべて `async` で `Result` を返すため、`?` が前置の `await` より強く結合することで `(await f())?` の括弧がいたるところに現れた。`import std.path` のような暗黙の別名と同じ名前の引数や変数は SHK-N002 で拒否され（[ADR 0003](0003-modules-traits-playground.md) の「別名を同一ファイルの宣言やローカル束縛で隠すことはできない」）、`path`・`time`・`text`・`url` などのよく使う名前が使えなかった。`match` の腕に `return` や `break` は書けるのに `yield` は書けず、`if let` は [ADR 0140](0140-positional-structs-slices-and-selective-imports.md) で条件を続けられるようになったが、2 つ目の `let` を続けられなかった。

## 決定

### 行頭の `.` は前の行の式を続ける

- 行が `.` と名前（`.with_body`）または数字（`.0`）で始まるとき、前の行の式に対するメソッド呼び出しかフィールドの参照として続ける。`let` の初期化式、引数、`return`、式の文、条件など、式を書けるすべての場所で同じ。間にコメントだけの行や空行があってもよい。
- これまで文や式は `.` で始められなかった（`.b()` だけの行は SHK-P001）ので、従来通っていたプログラムの意味は変わらない。`..` は対象外で、行頭の `..2` は従来どおり SHK-P001。
- 二項演算子で終わる行の継続（[ADR 0133](0133-api-docs-and-formatter-layout.md)）と異なり、続けるかどうかは次の行の先頭で決まる。`?` を行頭に置く継続は採らない（`?` は前の式の直後に書く）。

### 前置の `await` は最初の `?` の手前までを取る

- `await` の対象は後置の呼び出し・添字・フィールドの連なりのうち最初の `?` の手前までで、`await f()?` は `(await f())?`、`await f().g()?.h` は `(await f().g())?.h` と読む。従来 `await f()?` は「`await` には非同期関数の直接の呼び出しが必要」という SHK-E002 だったため、通っていたプログラムの意味は変わらない。
- `(await f())?` も従来どおり書ける。`shiki fmt` は、丸括弧の中が `await` と名前・数字・`.`・括弧の組だけで、閉じ括弧の直後が `?` のときに限り、その括弧を取り除く（`(await g(1) + 1)?` や `(await g())[0]` は残す）。取り除いても構文木が変わらない場合だけである。
- 後置の `.await` は導入しない。予約語の位置づけと、ほかの言語から来た人が `await` を前置で読む慣れを優先した。（[ADR 0469](0469-postfix-await-expressions.md) で改め、前置を残したまま後置の `.await` を導入した。）

### `match` の腕の `yield`

- `Pattern => yield value,` を `Pattern => { yield value },` と同じ意味で受け付ける。`return`・`break`・`continue` の腕と同じく、腕の値は `()` になる。

### `if let` と `while let` の連鎖

- `if` と `while` の条件は、`&&` でつないだ条件と `let P = v` の並びにできる。`if let Some(x) = a && x > 0 && let Some(y) = b { ... } else { ... }`、先頭が真偽値の `while i < n && let Some(v) = xs[i] && v >= 0 { ... }` のように書ける。`&&` の直後が `let` のときに新しい `let` を始め、それ以外の `&&` は従来どおり直前の `let` のガード（ADR 0140）として読む。
- 各 `let` が束縛した名前は、後続の条件と本体で使える。どれか 1 つでも一致しないか条件が偽なら、`else` 側（`while` ではループの終了）に進む。左から順に評価し、偽になった時点で残りは評価しない。
- 内部では入れ子の `match` に書き換える。`else` があるときは、入れ子の `match` で束縛した値を `Some((x, y))` にまとめ、最後の 1 つの `match` で本体か `else` 側を実行するので、`else` の本体は一度だけ現れる。束縛は元の宣言の位置を保ち、書き換えのために生じる見えない参照は LSP の参照や名前の変更の対象にしない。アフィンな値（[ADR 0020](0020-affine.md)）も、各 `let` が一度だけ消費する。
- 従来 `if let P = a && let ...` と `if c && let P = a` は SHK-P001 だったため、通っていたプログラムの意味は変わらない。`let x = a && let ...` のように `if`・`while` の条件以外に書いた `let` は従来どおり SHK-P001。

### 引数と変数はモジュールの別名を隠せる

- 関数の引数、`let` などのローカル変数、パターンの束縛、クロージャーの引数は、同じ名前のモジュールの別名（`import std.path` の `path`、`import geo as g` の `g`）を、その変数が見える範囲で隠せる。範囲の中の `path.len()` や `path.x` は変数のメソッドやフィールドとして読む。範囲の外では別名のまま使える。
- 隠された別名のメンバーとして読もうとして型検査に失敗し、そのモジュールが同じ名前の値（関数・定数）を公開しているときは、診断に「the variable 'path' shadows the module alias 'path' of std.path here; rename the variable to use path.join of the module」を添える。モジュールが公開していない名前や、成功した参照には何も足さない。
- 同じファイルの最上位の宣言（関数・型・定数）と別名の衝突は、従来どおり SHK-N002 とする。最上位の名前はファイル全体で見えるため、どちらを指すかが読み手に分かりにくい。
- LSP の名前の変更・参照・ホバーは、隠している範囲では変数を、外では別名を対象にする。

### 整形

- 開き括弧の中身は、その括弧を開いた行より一段だけ深く字下げする。一つの行で複数の括弧を開いても（`g(P {`、`h(fn(v) {`、`plot.grid([`）、中身は一段だけ深くなり、閉じ括弧の行は開いた行と同じ深さに戻る。従来はそれぞれの括弧が一段ずつ足していたため、`(...)` や引数の中の構造体リテラルが二段・三段深くなっていた。
- 行頭の `.` で続くメソッドチェーンの行は、文より一段深く字下げする（従来どおり）。

## 互換性

以前は構文エラー（SHK-P001、SHK-E002）や名前の誤り（SHK-N002「binding conflicts with import alias」）だったプログラムが通る。従来通っていたプログラムの意味は変わらない。`shiki fmt` の出力は、一つの行で複数の括弧を開く式の字下げと、`(await f())?` の括弧で変わる。そのため `shiki fmt --check` を CI で使っているプロジェクトは一度 `shiki fmt` を実行する必要がある。リポジトリの `examples` と `tests/conformance` は新しい整形に更新した。`shiki compat --against specification/edition-2026.json` の結果は変わらない（字句と名前の集合を変えていない）。

## 試験

`tests/conformance/syntax-ergonomics.shiki` で、コメントを挟んだメソッドチェーン、括弧の中の改行したフィールドの参照、同期・非同期の `await f()?`、`match` の腕の `yield`、条件を挟んだ `if let` の連鎖と `else if`、真偽値で始まる `while let` の連鎖、別名を隠す引数と範囲の外の別名を、インタープリター、ネイティブ、WASM（`backends.rs`）と JavaScript（`javascript.rs`）で照合する。`crates/shiki-syntax/tests/parser.rs` が構文木の形（`await g()?.h` の結合）、行頭の `.` と `..` の扱い、整形の字下げと括弧の除去と冪等性を、`tests/compile-fail/alias_shadowed.shiki` が別名を隠した変数での診断を確かめる。
