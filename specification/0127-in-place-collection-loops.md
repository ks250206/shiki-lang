# ADR 0127 — ループの中の Map・配列・文字列の更新をその場で行う

採用。対象はインタープリター、ネイティブ AOT（完全なランタイム）、JavaScript。[ADR 0105](0105-uniqueness-inference.md) と同じく値の意味は変えず、所有している値だけをその場で更新する。新しい構文や名前は追加しない。

## 背景

`let mut` の変数を自分自身の更新で置き換える書き方の一部が、毎回全体を複製していた。

| 書き方 | 以前 | 実行先 |
| --- | --- | --- |
| `m = m.upsert(k, v, f)`・`m = m.update(k, f)` | 毎回 `Map` を複製（4 万回で 70 秒） | JavaScript |
| `let v = m.get_or(k, d)` の後の `m = m.insert(k, …)` | `get_or` が `Map` を共有扱いにし、続く `insert` が複製 | JavaScript |
| `m.min_key()`・`max_key()`・`for k in m` | 呼ぶたびに全キーを並べ替え | JavaScript |
| `let (x, rest) = xs.pop().unwrap(); xs = rest` | 毎回配列を複製（4 万要素で 4.6 秒） | JavaScript |
| `xs = xs.insert(xs.len(), v)` | 毎回配列を複製（10 万件で 3.5 秒） | インタープリター・ネイティブ |
| `s += "ab"` | 毎回文字列を複製（20 万回で 2.2 秒） | インタープリター・ネイティブ |

## 決定

- **`insert` と `+=`**: `xs = xs.insert(i, v)` は、`push` と同じく変数が所有する配列をその場で更新する（末尾への挿入は償却 O(1)）。添字が範囲外なら従来どおり `SHK-R007` で、配列は変わらない。`s += t`（`s` が `String`、`t` が局所変数を代入しない式）は、変数が所有する文字列に追記する。`s = s + t` は以前からその場で追記していた。
- **JavaScript の `Map`**: `m = m.update(k, f)` と `m = m.upsert(k, v, f)` も `insert` と同じくその場で更新する。コールバックは更新前の値を受け取り、`Map` は呼び出しの後で変わる。`get_or`・`min_key`・`max_key` は `get` と同じく受け手を共有扱いにしない。
- **JavaScript の順序付きキー**: `Map` と `Set` は、並べ替えたキーの列を初めて必要になったときに作って持つ。その場の `insert`・`remove`（`update`・`upsert` を含む）は列を保ったまま更新し（最小キーの削除は O(1)、それ以外は二分探索と挿入）、`min_key`・`max_key` は O(1)、`for k in m` は並べ替えなしの写しになる。複製した `Map` は列を持たない。
- **JavaScript の `pop`**: `let (x, rest) = xs.pop().unwrap()`（`.expect(…)` も同じ）の後、同じブロックに `xs = rest` があり、次の条件をすべて満たすとき、所有している配列から末尾をその場で取り除く。条件は、`xs` が `let mut` の配列であること、二つの文のあいだで `xs` に一度も触れず `break`・`continue`・`return`・`?` もないこと、`rest` がその代入でしか読まれないこと、関数に `defer` がないこと（例外の後で `xs` を読む経路がない）。満たさない書き方は従来どおり複製する。インタープリターとネイティブは ADR 0105 の最後の使用の解析で同じ書き方をすでにその場で更新している。

## 影響

上の書き方が線形時間になる（JavaScript: `upsert` 4 万回 78.7 秒→0.11 秒、`min_key` と `remove` 1 万回 16.1 秒→0.15 秒、`pop` 4 万回 5.4 秒→0.12 秒。インタープリター: 末尾への `insert` 5 万回 0.69 秒→0.02 秒、`+=` 20 万回 2.1 秒→0.03 秒。ネイティブの実行ファイル: `insert` 10 万回 3.3 秒→0.05 秒、`+=` 20 万回 1.8 秒→0.04 秒）。更新前の値を別の変数や反復子が持っていれば従来どおり一度だけ複製するので、出力は変わらない。

## 試験

`tests/conformance/collection-loops.shiki` で、`upsert`・`update`・`get_or` と `insert`・`min_key` と `remove`（途中の `insert` を含む）・`Set` の反復と `remove`・`pop` と再代入（`break` で抜ける場合を含む）・先頭と途中と末尾への `insert`・`+=`、それぞれの前に取った写しが変わらないことを、インタープリター、ネイティブ、WASM（`backends.rs`）と JavaScript（`javascript.rs`）で照合する。
