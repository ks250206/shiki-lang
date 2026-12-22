# ADR 0355 — Map の要素を更新する代入

採択（#659、Epic #654）。[ADR 0088](0088-field-assignment-and-struct-update.md) の
場所への代入を `Map` のキーに広げ、`Map.update_or` を加える。[ADR 0191](0191-diagnostics-at-the-written-code.md)
が案内していた「`Map` は添字の代入に対応しない」という診断は `Set` にだけ残す。
参照型と可変借用は導入しない。`Map` は値のままで、Runtime ABI 3、Slot ABI 3、
Provider ABI、凍結した seed は変えない。

## 背景

`m = m.insert(k, m.get(k).unwrap().push(x))` は、更新する場所を 3 回書く。値を
取り出してから書き戻すまでの間、値の持ち主が 2 つになる書き方でもあった（この
コピーは [ADR 0348](0348-liveness-and-ownership.md) の「子の取り出し」でなくした）。
また `upsert(k, init, f)` はキーがないとき `f` を呼ばずに `init` を入れる。
`upsert(w, 0, fn(n) { n + 1 })` で数えると、最初の 1 回が数えられない。

## 構文と意味

新しい字句も予約語もない。ADR 0088 の場所の添字が、`Map[K, V]` の上では `K` の値になる。

| 書き方 | キーがあるとき | キーがないとき |
| --- | --- | --- |
| `m[k] = v` | 値を置き換える | 項目を加える |
| `m[k] += v`（`-=` `*=` `/=` `%=` も同じ） | 古い値との演算結果を書く | `SHK-R007` |
| `m[k] .= push(x)` | `古い値.push(x)` を書く | `SHK-R007` |
| `m[k].x = v`、`m[k][i] = v`、`m[k][j] = v` | 値の一部を書き換える | `SHK-R007` |
| `m.update_or(k, init, f)` | `f(古い値)` を入れる | `f(init)` を入れる |

- キーがないときの文は `key <k> not found in Map`。配列の範囲外と同じく、場所の
  その段で止まり、変数の値は変わらない。
- 項目を加えるのは、最後の段が `Map` のキーである `=` だけ。途中の段のキーは
  存在しなければならない。`m[a][b] = v` は `m[a]` を作らない。
- 場所は混ぜて書ける：`s.by[k].m[j][i] *= v`、`rows[0]["pi"] = 3.5`、`t.0[k] += 1`。
- 変数は `let mut` でなければならない（`SHK-T004`）。`invariant`、非公開
  フィールド、クロージャからの代入の規則は ADR 0088 と同じ。
- 型は、キーが `K`、代入する値が `V`。どちらも期待する型として推論に使うので、
  `m[k] = []` や `m[k] = Map.new()` に注釈は要らない。

### 評価順

ADR 0088 と同じ。

1. 添字とキーを左から評価する。1 つ評価するたびに、変数の**現在の値**で範囲または
   キーの有無を確かめる。最後の段に `=` で加えるときだけ、有無を確かめない。
2. `op=` と `.=` は古い値を読む。`.=` の添字とキーも 1 回だけ評価する。
3. 右辺を評価する。
4. 変数の**現在の値**に書き込み、範囲とキーの有無を再び確かめる。

右辺やキーの式が同じ変数を代入し直しても、その更新を失わない。

```text
let mut r = Map.new()   // r[1] = 1、r[2] = 2 とする
r[1] = { r[2] = 20; 99 }
// r は {1: 99, 2: 20}
```

この確認の中で、配列とフィールドの代入にも ADR 0088 との食い違いが見つかった。
Stage 2 は、添字や右辺がその変数を代入し直すと、先に読んだ値へ書いていた
（`a[{ a[1] = 50; 1 }] += 5` で 50 が失われる）。Native・JS・WasmGC で直した。

[ADR 0321](0321-reassignment-method-sugar-and-effect-transparent-dbg.md) は `.=` を
`place = place.method(args)` の略記とし、計算する添字は両方の場所に現れるとしていた。
`a[next()] .= push(x)` は `next()` を 2 回呼び、読む要素と書く要素が違ってもよかった。
この決定はその部分を改める。`Map` か配列かによらず、`.=` は場所を 1 度だけ評価し、
読んだ要素を書き換える。凍結した seed だけを使う `--frontend stage0` は以前のまま
2 回評価する。

右辺がトラップしたとき、`?` で抜けたとき、`defer` や効果ハンドラーが元の変数を
読むときは、更新前の完全な値が見える。

### 読み出しは `get` のまま

`m[k]` を値として読むことは引き続きできない（`SHK-T001`）。キーがないことは配列の
範囲外より普通に起きるので、読み出しは `Option` を返す `get(k)` に限る。診断は
代入との違いを説明する。

```text
Map[String, Int] does not support indexing; use .get(key), which returns an Option (an index can only be assigned: `m[key] = value`, `m[key] += value` or `m[key] .= method()`)
```

`Set` に添字の代入はない。診断は `s = s.insert(item)` を案内する。

### `update_or` と `upsert`

`update_or(k, init, f)` は、キーがなければ `init` があったものとして `f` を適用する。
`get_or(k, init)` に `f` を適用して `insert` した結果に等しい。レシーバーと引数を左から
1 回ずつ評価し、`f` は必ず 1 回呼ぶ。引数が `m` を代入し直しても、結果は最初に読んだ
`m` から作る。値の深さの上限（`SHK-R005`）は `f` の結果だけに適用し、`init` は
上限の深さでもよい。`upsert` の意味は互換のため変えない。

```text
counts = counts.update_or(w, 0, fn(n) { n + 1 })    // 1, 2, 3, ...
counts = counts.upsert(w, 1, fn(n) { n + 1 })       // 同じ結果。初期値は 1
counts = counts.upsert(w, 0, fn(n) { n + 1 })       // 誤り。最初の 1 回を数えない
groups = groups.update_or(k, [], fn(xs) { xs.push(x) })
```

最後の例を `upsert` で書くと最初の `x` が黙って捨てられる。コンパイラは意図を
判定できないので警告は出さず、ガイドと補完の説明に書く。

## 実装

- **Stage 2**: `infer.shiki` が場所の段ごとにキーと値の型を決め、`lower.shiki` が
  `Map` の `get` と `insert` に直す。Native と WasmGC は同じ Core を使う。
  構文木は変わらないので、`shiki fmt` と
  Stage 2 の LSP は配列の添字と同じに扱う。
- **ホストの経路**（既定の `shiki run`、`--pipeline legacy`）: 凍結した seed は
  この代入を知らない。Stage 2 が型検査した後、`compiler/places.shiki` が `Map` の
  メソッドを使う式に書き換えて渡す。書き換え用のメソッド `__key`、`__value`、
  `__entry`、`__seed` は利用者のプログラムの検査には現れない。添字に計算を含む
  `.=` も、添字を先に変数に入れる形に書き換える。`iter().counts()` のように
  `Map` という語がなくても `Map` は作れるので、場所が `Map` かどうかは型で決める。
  ホストは、添字のある場所への代入か `update_or` を含むソースを全て Stage 2 に
  問い合わせる。`--frontend stage0` と、Stage 2 を持たない構成では、従来の診断になる。
- **位置**: トラップの行は全経路で一致する。書き換えた文の桁だけは、
  インタープリターで元の位置からずれる。
- **ホストの `shiki lsp`**: 診断は正しいが、書き換えたファイルのホバーと定義への移動は、
  書き換えた後の位置で答えるのでずれる。名前付き引数と同じ、以前からの制限。

## 計算量

n 回の更新の時間。Native は、変数だけが `Map` を持つとき要素を複製しない
（`cow_count` は 0）。JS と WasmGC は参照の数を持たないので、値の配列を `push` の
たびに複製する。これは局所変数の配列でも同じで、この構文に固有ではない。
Windows 11 x86-64、共有の開発機での最小値。

| 更新 | Native 20k / 40k / 80k / 160k（ms） | WasmGC 5k / 10k / 20k / 40k（ms） | JS 5k / 10k / 20k / 40k（ms） |
| --- | --- | --- | --- |
| `m[k] .= push(i)`（キー 4 個） | 8.7 / 17.1 / 34.1 / 68.2 | 6 / 7 / 49 / 123 | 161 / 542 / 1940 / 7376 |
| `m[k] += 1` | 6.6 / 13.0 / 25.9 / 52.3 | 22 / 13 / 7 / 32 | 61 / 71 / 91 / 150 |
| `m[k].xs .= push(i)` | 8.5 / 16.3 / 32.6 / 65.9 | — | — |
| `update_or(k, [], push)` | 8.7 / 17.0 / 34.0 / 68.2 | — / 17 / 21 / 187 | 57 / 95 / 261 / 833 |

「—」は測っていない、または時計の分解能を下回った。

## 互換性

受理するプログラムが増えるだけで、これまで動いたプログラムの意味は変わらない。
例外は 2 つある。添字や右辺がその変数を代入し直す場合の書き込み先は、ADR 0088 の
規定どおりになる。`.=` の添字は 2 回ではなく 1 回評価する。凍結した seed を通すコンパイラ自身のソースでは使えない。

## 試験

- `crates/shiki-cli/tests/selfhost/map_updates.shiki`：全ての書き方、別名とクロージャの
  捕捉、評価順。`selfhost_native updates_in_place` が Native・JS・WasmGC・
  インタープリターの出力を照合する。JS の Core 経路は以前から `Map` を内部の木の形で表示するので、JS だけは表示をそろえてから比べる。
- `crates/shiki-cli/tests/selfhost/moves.rs`：トラップ、`?`、`defer`、ハンドラー、
  中断での元の値、診断、21 種類の更新で複製した要素数、
  `Map` という語のないソース、添字と引数が代入し直す場合、深さの上限。
- `crates/shiki-interpreter/src/native_abi/moves.rs`：取り出しの計画の検証器が、壊れた計画を
  到達しないブロックも含めて拒否する。
- `crates/shiki-cli/src/frontend.rs` の `map_element_updates_need_stage2`：経路の選択。
- `tests/conformance/container-updates.shiki`：seed でも動く書き方の別名の保存。
