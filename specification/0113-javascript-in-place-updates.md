# 0113 — JavaScript 出力での上書き更新と算術的な範囲

採用。対象は `shiki build --target js` と `shiki run --target js` の生成コードとランタイム（`runtime.mjs`）。構文、型、標準ライブラリの API、診断、出力は変えない。[ADR 0105](0105-uniqueness-inference.md) の「JavaScript の出力は従来どおり経路上のオブジェクトをコピーする」を置き換える。

## 背景

JavaScript のランタイムには参照の数がないため、`xs = xs.push(v)`、`xs[i] = v`、`m = m.insert(k, v)` は毎回入れ物全体をコピーしていた。10 万回の `push` に 55 秒、2 万回の添字代入に 2 秒かかり、インタープリターより 3 桁以上遅かった（いずれも要素数の 2 乗）。また範囲の `skip`、`step_by` は飛ばす要素をすべて生成し、`(0..=Int.MAX).step_by(Int.MAX)` は終わらず、`(Int.MIN..=Int.MAX).count()` はインタープリターの `SHK-R001` を返さずに止まらなかった。

## 決定

### 所有している入れ物の上書き

`let mut` の局所変数だけを対象に、実行時の印（`Symbol("owned")`）で「この変数だけが参照している」ことを表す。

- 印を付けるのは更新用の関数（`ownedMethod`、`replaceOwned`、`assignPlaceOwned`）だけで、付けるのは自分でコピーして変数に代入する入れ物に限る。印のない入れ物は 1 回だけコピーしてから印を付ける。
- `let mut` の変数を読むほかの箇所はすべて `share(x)` を通り、印を外す。次の更新はまたコピーする。別名、スナップショット、`for` の走査、イテレーター、関数への引数、戻り値、パターン照合はどれもこの経路で読む。
- 入れ物の参照を結果に含まない組み込みの問い合わせ（`Array`・`Map`・`Set` の `len`、`is_empty`、`get`、`contains`、`contains_key`、`first`、`last`、および添字 `xs[i]`）は印を外さない。
- `let mut` の変数はクロージャーに捕捉できない（`SHK-T006`）ので、変数の読み取りはすべて生成コードの中で見える。

対象の更新は次のとおり。

| 構文 | 関数 |
| --- | --- |
| `x = x.push(v)`、`x = x.concat(ys)`、`x = x.extend(ys)`（`Array`） | `ownedMethod` |
| `m = m.insert(k, v)`、`m = m.remove(k)`（`Map`）、`s = s.insert(v)`、`s = s.remove(v)`（`Set`） | `ownedMethod` |
| `x[i] = v`、`x[i] += v` | `replaceOwned` |
| `x[i].f = v`、`x[i][j] = v` | `assignPlaceOwned`（最上位の配列だけを上書きし、内側はコピーする） |

構造体のフィールドを経由する更新（`a.items = a.items.push(v)`）は従来どおりコピーする。値の深さ（`SHK-R005`）は上書きでも要素ごとに検査する。

### 算術的な範囲

`a..<b` と `a..=b` は開始、終了、刻みを持つ値にし、`skip`、`take`、`step_by` はこれを計算し直すだけで要素を生成しない。`count()` は要素数をそのまま返し、`Int.MAX` を超える場合は `SHK-R001` を返す。各段は従来どおり値の深さに 1 を加える。

### 浮動小数点数の表示

最短の 10 進表記が 2 つあり、元の値から等距離にある場合、ECMAScript は末尾が偶数の方を、Rust の `Display`（インタープリター、ネイティブ、WASM）は大きい方を選ぶ。JavaScript の出力も大きい方を選ぶようにした（`1e15 + 0.3` は `1000000000000000.3`）。20 万個の乱数と同順位が起きやすい値で Rust の出力と一致することを確かめた。

## 検証

`tests/conformance/in-place-updates.shiki` で、別名、スナップショット、走査中の更新、入れ子の配列と構造体の要素、`Map`・`Set` の更新と走査、`concat` 自身との連結、利用者定義の `Add` による自己代入（ネイティブで内部エラーになっていた）、刻み付きの範囲、表示の同順位を、インタープリター、ネイティブ、WASM、JavaScript で比べる。`javascript.rs` は生成コードが上書き用の関数と `share` を使うことを確かめる。
