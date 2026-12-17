# ADR 0222 — 正規表現の繰り返しにならない `{` を文字として読み、誤りに理由を付ける

採用。対象は `std.regex` のパターンの読み方と、不正なパターンの `Err` の文言（[ADR 0134](0134-std-unicode-numeric-and-format-fixes.md)、[ADR 0179](0179-javascript-regex-and-hash.md)）。構文、予約語、演算子、prelude の名前、ほかの標準ライブラリは変えない。

```shiki
import std.regex

fn main() effects { Console } {
  println(regex.find_all("{{(.*?)}}", "Hi {{name}} and {x}"))
  println(regex.is_match("a{2", "a"))
  println(regex.is_match("(ab", "ab"))
}
```

```text title="実行結果"
Ok(["{{name}}"])
Ok(false)
Err("invalid or oversized regex: unclosed group")
```

## 背景

LangArena の Template::Regex は Go の `{{(.*?)}}` でテンプレートの置き換え箇所を探す。RE2（Go）と PCRE は、回数指定の繰り返しを始められない `{` を文字として読む。Shiki の `std.regex` は Rust の `regex` を使い、このパターンを `Err("invalid or oversized regex")` で拒否していた。`compile_cached` が構文解析器の理由を捨てていたので、なぜ拒否されたのかも分からなかった。

## 決定

### 繰り返しにならない `{`

パターンはまず書かれたとおりに読む。読めないときに限り、回数指定の繰り返しを始めない `{` をすべて `\{` に置き換えて読み直し、読めればその正規表現を使う。読み直しても読めなければ、元のパターンの誤りを返す。

- 回数指定の繰り返しは `{n}`、`{n,}`、`{n,m}` で、数の前後の空白を許す（Rust の `regex` と同じ）。`{` の後がこの形で `}` まで閉じていなければ、その `{` は文字である。たとえば `{{(.*?)}}`、`a{`、`a{x}`、`a{,2}`、`x{{2}}` の最初の `{`、`\b{` がそうである。
- `\x{..}`、`\u{..}`、`\U{..}`、`\p{..}`、`\P{..}` と `\b{start}` などの括弧はエスケープの一部で、置き換えない。ほかの `\` の後の 1 文字も置き換えない。
- `}` は従来どおり繰り返しの外では文字である。
- 書かれたとおりに読めるパターンの意味は変わらない。`a{2}{3}`、`a{ 2 }`、`[{]` などは従来と同じである。`a{3,2}` や `{2}` のように繰り返しの形をした誤りは、置き換えても読めないので従来どおり `Err` になる。

置き換えはパターンごとに一度だけで、結果はパターンの文字列を鍵に従来のキャッシュに入る。JavaScript への変換（`regex.mjs`）も同じ規則で置き換える。

### 誤りの理由

不正なパターンの `Err` は `invalid or oversized regex: ` の後に理由を付ける。理由は `regex-syntax` の誤りの種類の文言（`unclosed group`、`repetition operator missing expression`、`unclosed counted repetition`、`invalid repetition count range, the start must be <= the end`、`backreferences are not supported`、`look-around, including look-ahead and look-behind, is not supported`、`Unicode property not found`、`pattern can match invalid UTF-8` など）で、大きさの上限は `compiled regex exceeds size limit of 1048576 bytes` である。Rust の誤りの表示のうちパターンの図と位置は含めない。JavaScript の移植も同じ文言を返す。

## 検討した代案

- 常に置き換えてから読む。`a{2, }` のように Rust では誤りで RE2 では文字になるパターンは同じ結果になるが、書かれたとおりに読める範囲で意味を変えないという保証を説明しにくくなる。失敗したときだけ読み直す方が、既存のパターンへの影響がないことが明らかである。
- RE2 の文法（数の前後に空白を許さない）で繰り返しを判定する。`a{ 2 }` を Rust は繰り返し、RE2 は文字として読む。書かれたとおりに読めるパターンは Rust の意味のままにするので、読み直しでも Rust の形を繰り返しとみなし、同じパターンの一部の意味が別の箇所の誤りの有無で変わらないようにした。
- 誤りに位置も付ける。JavaScript の移植で `regex-syntax` と同じ位置を計算する必要があり、パターンの図は複数行になる。理由だけで原因は特定できる。

## 互換性

これまで `Err` だったパターンの一部が成功する。成功していたパターンの意味は変わらない。不正なパターンの文言は `invalid or oversized regex` から `invalid or oversized regex: <理由>` に変わる。文言の先頭は同じなので、`contains("invalid or oversized regex")` で調べるコードはそのまま動く。ADR 0179 の「どの不正なパターンも `invalid or oversized regex` になる」は、この決定で置き換える。

## 試験

- `tests/conformance/std-regex-braces.shiki`：`{{(.*?)}}` の検索と置換、文字になる `{` と繰り返しのままの `{` の組み合わせ、置き換えても読めないパターンと 30 種の誤りの理由。JavaScript とも比べる。
- `tests/conformance/std-regex-engine.stdout` と `crates/shiki-cli/tests/javascript.rs` の `regex_size_limit_matches_the_interpreter` の期待値に理由を加えた。
