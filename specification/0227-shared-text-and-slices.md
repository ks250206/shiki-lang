# ADR 0227 — 文字列の内容の共有と、位置に比例しない部分文字列

採用。対象はインタープリターとネイティブ・WASM の共通ランタイム（`shiki-syntax` の `Text`、`operations.rs` の `String.substring`）。構文、型、API、診断、出力は変えない。

```shiki
fn main() effects { Console } {
  let mut s = ""
  for k in 0..<100 { s += "abcdefghij".repeat(2000) }
  let n = s.len()
  let mut total = 0
  for i in 0..<200000 {
    let a = n - 1 - i % 1000
    total += s.substring(a, a + 1).unwrap().len() + s[a - 3..<a].len()
  }
  println((n, total, s.substring(n - 2, n)))
}
```

```text title="実行結果"
(2000000, 800000, Some("ij"))
```

## 背景

LangArena の Template::Parse と Calculator は長い入力の後ろの方から `substring(a, b)` や `s[a..<b]` で短い部分を切り出す。どちらも呼び出しのたびに文字列全体を複製し、先頭から `a` 文字を数えていた。160 万文字の文字列の末尾近くでは 1 回に約 21 µs かかり、Template::Parse の 1 反復は 26.5 秒だった。

`String` の値は `Text`（内容、数えた文字数、最後に読んだ位置の組）で、値の複製は内容の複製だった。メソッドの受け手や引数に渡すだけで内容をコピーしていた。

## 決定

- `Text` は内容と 2 つのキャッシュ（文字数、最後に読んだ文字の番号とバイト位置）を参照カウントで共有する。値の複製は参照を 1 つ増やすだけになる。書き込み（`s += t` など）は従来の値型の規則どおり、共有されていればコピーしてから書く（`Arc::make_mut`）。空文字列は割り当てない。
- `substring(a, b)` と `s[a..<b]` は内容を複製せず、`get(i)` と同じキャッシュから開始位置のバイト位置を求め（ASCII だけの文字列では一定時間、それ以外は直前に読んだ位置・先頭・末尾のうち近い位置から数える）、終了位置までだけ数えて、その範囲だけを新しい文字列にする。
- 範囲の外、負の位置、`a > b` で `None`（`s[a..<b]` は `SHK-R003`）になる規則と、位置を Unicode スカラー値で数える規則は変えない。

## 影響

切り出しは取り出す長さに比例する時間で終わる（上の例は 32.5 秒から 0.55 秒）。Template::Parse の 1 反復は 26.5 秒から 3.7 秒になった。

## 互換性

値の意味と出力は変わらない。`Text` の公開メソッドは増えるだけで、既存の呼び出しはそのまま動く。

## 試験

`crates/shiki-interpreter/tests/uniqueness.rs` の `string_slices_take_time_proportional_to_their_length`、`crates/shiki-syntax/tests/text.rs`。
