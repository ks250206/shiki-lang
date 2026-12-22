# 実用アプリの基準の測定（#663）

- 対象の SHA：`61854182143e9c2b20a54c6db82691bb294e9db5`（`origin/main`）。この変更はコンパイラとランタイムに触れていない。`baseline/` の `gitSha` は、同じコンパイラのまま検査だけを加えたコミットを指す。
- 環境：Apple Silicon（14 コア）、macOS、release ビルド、Node.js v26.13.0、wasmtime 51.0.1
- Stage 2 の SHA-256：`802116523f9ba4c3…`（Stage 3 と一致）
- コマンド：[README.md](README.md) の「実行」のとおり。生データは `baseline/` にある。

## まとめ

| 出力先 | 一致 | 拒否 | 不一致 |
|---|---:|---:|---:|
| `interpreter` | 33 | 1 | 1 |
| `native` | 22 | 13 | 0 |
| `js` | 8 | 27 | 0 |
| `wasm-gc` | 8 | 27 | 0 |
| `wasip2` | 11 | 24 | 0 |

- 35 件は、20 個のアプリ、`11_files` の引数違い 2 件、`examples/` の 13 件。
- 一致した Native の 22 件は、すべて Stage 2 の Core 経路で作った実行ファイルで、インタプリタを同梱していない。
- `wasm-gc` と `wasip2` は、生成したファイルそのものを検査して実行した。
- インタプリタの経路の記録は、34 件が `legacy_fallback`（理由は `core_unsupported`）だった。前段処理で失敗する `14_billing` には記録がない。
- 一致しない 93 件は、すべて `known.json` に記録した。**80 件は担当の Issue があり、`js` だけの 13 件は担当がない。**
- `14_billing` は、実行前の名前の解決で失敗する。インタプリタでも、不一致ではなく拒否に数える。
- **記録しているのは最初の拒否理由だけ。** 直すと、次の理由が出ることがある。

## 出力先ごとの結果

○ は一致、番号だけの欄はコンパイル時の拒否と担当の Issue、「未割り当て」は担当のない拒否を表す。

| アプリ | インタプリタ | Native Core | js | wasm-gc | wasip2 |
|---|---|---|---|---|---|
| `01_log` | ○ | #657 | #657 #637 | #657 #637 | #657 #637 |
| `02_calc` | ○ | ○ | ○ | ○ | ○ |
| `03_inventory` | ○ | ○ | 未割り当て | #644 | #644 |
| `04_graph` | ○ | #657 | #637 | #657 #637 | #657 #637 |
| `05_effects` | ○ | #657 | #637 | #640 | #640 |
| `06_async` | ○ | #589 | 未割り当て | #638 | #638 |
| `07_numeric` | ○ | ○ | #637 | #637 | #637 |
| `08_markdown` | ○ | ○ | ○ | ○ | #643 |
| `09_vm` | 不一致 #656 | ○ | ○ | ○ | ○ |
| `10_generic` | ○ | ○ | #637 | #638 | #638 |
| `11_files` | ○ | ○ | 未割り当て | #638 | #643 |
| `11_files_strict` | ○ | ○ | 未割り当て | #638 | #643 |
| `11_files_usage` | ○ | ○ | 未割り当て | #638 | #643 |
| `12_redact` | ○ | ○ | 未割り当て | #642 | ○ |
| `13_sales` | ○ | #657 | #637 | #643 | #643 |
| `14_billing` | #657 | #657 | #657 | #657 | #657 |
| `15_bigint` | ○ | ○ | 未割り当て | #642 | ○ |
| `16_optimize` | ○ | #657 | #657 #637 | #657 #637 | #657 #637 |
| `17_cleanup` | ○ | #656 | 未割り当て | #638 | #638 |
| `18_queue` | ○ | #589 | 未割り当て | #638 | #647 |
| `19_codec` | ○ | ○ | ○ | ○ | ○ |
| `20_search` | ○ | ○ | #637 | #637 | #637 |
| `examples/generator` | ○ | ○ | #637 | #638 | #638 |
| `examples/iterators` | ○ | #657 | #657 #637 | #657 #637 | #657 #637 |
| `examples/queues` | ○ | #657 | #657 #637 | #657 #637 | #657 #637 |
| `examples/dijkstra` | ○ | ○ | #637 | #637 | #637 |
| `examples/dyn_shapes` | ○ | ○ | 未割り当て | ○ | ○ |
| `examples/collections` | ○ | ○ | ○ | #643 | ○ |
| `examples/readings` | ○ | ○ | ○ | ○ | ○ |
| `examples/exact` | ○ | ○ | 未割り当て | #642 | ○ |
| `examples/text` | ○ | ○ | ○ | ○ | #643 |
| `examples/effects` | ○ | #657 | #657 #637 | #657 #637 | #657 #637 |
| `examples/typed-channels` | ○ | #589 | 未割り当て | #638 | #647 |
| `examples/dataframe` | ○ | ○ | ○ | #643 | ○ |
| `examples/battery` | ○ | ○ | 未割り当て | ○ | ○ |

## 担当する Issue

| 理由 | 出力先 | 担当 |
|---|---|---|
| `cmp`、`Set.from`、`Map.from`、`Deque`、`try_fold`、`Console.capture`、不変条件のある構造体の `default()`、`std.data` の CSV の書き出し | Native | #657 |
| `await Task.sleep(d)?` の内部検証エラー | Native | #656 |
| `Channel`、効果を持つ `Task.all` | Native | #589 |
| Native が受け付ける `..<` の値、`BinaryHeap.new` など | Native 以外 | #637 |
| async とジェネレーター | wasm-gc、wasip2 | #638 |
| `State` | wasm-gc、wasip2 | #640 |
| `Regex`、`BigInt` のプロバイダー | wasm-gc | #642 |
| Unicode の文字属性、`value.cmp`、`Csv.columns` | wasm-gc、wasip2 | #643 |
| `Json.decode` | wasm-gc、wasip2 | #644 |
| `Channel` | wasip2 | #647 |

### 担当のない `js` の拒否

`js` の直接生成を扱う Issue は、今はない。Phase 15（#634）の対象は Wasm だけで、#654 は全体の Epic である。次の 4 つの単位で、新しい Issue にすることを提案する。

| `group` | 件数 | 拒否の理由 | アプリ |
|---|---:|---|---|
| `js-async` | 7 | `async function` | `06_async`、`11_files`（3 件）、`17_cleanup`、`18_queue`、`examples/typed-channels` |
| `js-providers` | 3 | `Regex.escape`、`BigInt@parse` が見つからない | `12_redact`、`15_bigint`、`examples/exact` |
| `js-numeric-intrinsics` | 2 | `bootstrap numeric intrinsic` | `examples/dyn_shapes`、`examples/battery` |
| `js-json` | 1 | `Core JS operation`（型付き JSON の読み込み） | `03_inventory` |

## 新しく見つかった問題

### 1. Stage 2 で、`std.time` などの公開関数 61 個が見つからない

`crates/shiki-cli/src/compiler_host.rs` は、Stage 2 に渡す 4 つのモジュールを `providers/*.shiki` の短い版に置き換える。短い版にない関数は、名前の解決で失敗する。

| モジュール | 見つからない公開関数 | 例 |
|---|---:|---|
| `std.time` | 33 個中 23 個 | `date`、`add_days`、`days_between`、`seconds` |
| `std.hash` | 30 個中 23 個 | `digest`、`blake3`、`hmac` |
| `std.image` | 23 個中 13 個 | `crop`、`resize`、`gray` |
| `std.compress` | 26 個中 2 個 | `gzip_text`、`gunzip_text` |

```shiki
import std.time as time

fn main() -> Result[Unit, String] effects { Console } {
  println(time.add_days(time.date("2024-01-31")?, 1)?.to_string())
  println(f"{1}")
  Ok(())
}
```

期待値は `2024-02-01` と `1`。実際は `SHK-N001 0:91:104 unknown value 'std.time.add_days'` になる。**`shiki run` と `shiki check` でも失敗する。** f 文字列を除くと Stage 0 に切り替わるため動く。#657 の一覧には Native の拒否として `std.time.millis` などがあるが、原因とインタプリタへの影響は書かれていない。`14_billing` がこれに当たる。Stage 0 では期待値と一致した。

### 2. インタプリタで、f 文字列より右の診断の列がずれる

```shiki
fn main() effects { Console } {
  let n = 0
  println((f"a{n}", 1 / n))
}
```

正しくは `3:21`。Native は `3:21`、インタプリタは `3:42` と表示する。`{n}` を 2 つにすると `3:24` が `3:65` になり、`f"a"` では 1 だけ左にずれる。Stage 0 と Stage 2 のどちらの前段処理でも同じ。式の生成器が見つけた。#656 の B1 は複合代入だけを挙げているので、追加が必要になる。

### 3. `await Task.sleep(d)?` が Native の内部検証エラーになる

```shiki
async fn pay(delay: Int) -> Result[Int, String] effects { Async, Clock, Console } {
  await Task.sleep(delay)?
  Ok(1)
}
```

`Core verification … ShapeMismatch(enum, Unit)` で拒否する。結果を捨てる `await Task.sleep(delay)` は通る。#656 の A の一覧にない。`17_cleanup` がこれに当たる。

### 4. #663 の `09_vm` の期待値に、#656 の誤りが入っている

#663 は標準エラーの列を 47 と書いているが、`a + b` は 42 列目から始まる。差の 5 は、代入先の `stack` の長さで、#656 の B1 と同じずれである。この一式では 42 を期待値にした。Native は 42 で一致し、インタプリタは不一致になる。

### 5. WASI で、ファイルのエラーの内容と標準エラーの改行が失われる

`wasip2` と `wasm`（Preview 1）で起きる。インタプリタと Native は正しい。

| 式 | インタプリタ、Native | WASI |
|---|---|---|
| `await Fs.read_text("missing")` | `Err("file not found: missing")` | `Err("file operation failed: Fs.read_text")` |
| `await Fs.write_text("t", "2")`（`t` がある） | `Err("file already exists: t")` | `Err("file operation failed: Fs.write_text")` |
| `await Cli.stderr("a")` | `a` と改行 | `a` だけ |

ADR 0209 は、`Cli.stderr` が 1 行を書くと定めている。`11_files` は今は拒否されるため、表には現れない。#643 が直ると不一致として検出される。担当は #648 が合う。

### 6. 参考：`std.optimize.nelder_mead` が 1 変数で早く止まる

`x²` を 1.0 から最小化すると、0 ではなく 0.100 で止まる。最小値の両側で関数の値が等しくなり、値の差だけを見る終了条件を満たすためとみられる。インタプリタと Native で同じ結果なので、出力先の不一致ではない。

## 計算量

4 段階の大きさ N、2N、4N、8N で測る。数値は両対数の傾きで、1 なら線形、2 なら O(N²)。コピー量と確保量は決定的な値で、時間は 3 回の最小値。最大の N で 10 ミリ秒に届かない処理は、N を増やして時間を測る。時間だけが O(N²) の処理は、さらに 2 回測って確かめた。

| 処理 | 担当 | 時間の測定の N | コピー | 確保 | 時間 | N / 2N / 4N / 8N（ミリ秒） |
|---|---|---:|---:|---:|---:|---|
| `field_push` | #659 | 2,500 | 2.00 | 2.00 | 2.50 | 0.7 / 2.9 / 20.3 / 121.6 |
| `spread_push` | #659 | 2,500 | 2.00 | 2.00 | 2.50 | 0.7 / 2.9 / 20.4 / 124.5 |
| `method_push` | #659 | 2,500 | 2.00 | 2.00 | 2.46 | 0.8 / 2.9 / 18.8 / 121.5 |
| `destructure_push` | #659 | 2,500 | 2.00 | 2.00 | 2.50 | 0.7 / 2.9 / 20.3 / 125.8 |
| `take_field_push` | #659 | 2,500 | 2.00 | 2.00 | 2.42 | 0.9 / 3.0 / 20.4 / 121.6 |
| `field_index_set` | #659 | 2,500 | 2.00 | 2.00 | 2.61 | 1.1 / 6.8 / 66.7 / 219.8 |
| `field_string_append` | #659 | 5,000 | 2.00 | 1.98 | 1.59 | 0.8 / 2.1 / 6.1 / 22.9 |
| `tuple_push` | #659 | 2,500 | 2.00 | 2.00 | 2.50 | 0.7 / 2.8 / 18.8 / 123.9 |
| `option_push` | #659 | 2,500 | 2.00 | 2.00 | 2.35 | 1.0 / 3.3 / 21.7 / 117.4 |
| `nested_array_push` | #659 | 5,000 | 2.00 | 2.00 | 2.42 | 0.9 / 2.8 / 23.8 / 123.0 |
| `map_get_insert` | #659 | 5,000 | 2.00 | 1.99 | 2.03 | 2.4 / 5.8 / 28.7 / 152.5 |
| `map_upsert` | #659 | 5,000 | 2.00 | 1.99 | 1.98 | 2.7 / 6.5 / 30.7 / 157.5 |
| `map_update` | #659 | 5,000 | 2.00 | 1.99 | 2.00 | 2.5 / 6.0 / 29.6 / 147.8 |
| `cell_get_set` | #659 | 2,500 | 2.00 | 2.00 | 2.54 | 0.7 / 2.6 / 18.9 / 118.1 |
| `array_swap` | #659 | 2,500 | 2.00 | 2.00 | 2.57 | 1.2 / 6.7 / 58.5 / 215.9 |
| `array_pop` | #659 | 500 | 0.00 | 1.99 | 1.90 | 1.9 / 6.8 / 25.4 / 98.2 |
| `array_take_last` | #659 | 500 | 0.00 | 2.00 | 1.89 | 1.9 / 6.6 / 25.7 / 97.2 |
| `ascii_slice` | #660 | 2,500 | 0.98 | 0.99 | 1.95 | 5.4 / 20.3 / 78.4 / 309.3 |
| `utf8_slice` | #660 | 2,500 | 0.99 | 1.00 | 1.90 | 6.1 / 21.0 / 81.2 / 309.7 |
| `string_len_loop` | #660 | 5,000 | 0.96 | 0.96 | 2.00 | 6.2 / 25.0 / 100.0 / 398.6 |
| `interpolate_append` | #660 | 5,000 | 2.00 | 2.00 | 1.66 | 2.7 / 6.6 / 20.3 / 85.8 |
| `prepend` | #660 | 5,000 | 2.00 | 2.00 | 1.51 | 0.5 / 1.1 / 3.1 / 10.9 |
| `json_escaped_text` | #660 | 2,500 | 1.00 | 1.00 | 1.88 | 19.1 / 66.8 / 247.9 / 955.0 |
| `control_local_push` | #659 | 160,000 | 0.00 | 0.99 | 1.00 | 1.8 / 3.8 / 7.4 / 14.5 |
| `control_single_field_push` | #659 | 40,000 | 0.00 | 1.00 | 0.99 | 1.7 / 3.3 / 6.8 / 13.6 |
| `control_cell_update` | #659 | 40,000 | 0.00 | 0.99 | 1.00 | 1.3 / 2.6 / 5.2 / 10.4 |
| `control_map_remove_insert` | #659 | 20,000 | 1.00 | 1.00 | 1.00 | 9.1 / 18.0 / 35.9 / 72.3 |
| `control_string_append` | #660 | 40,000 | 1.00 | 1.00 | 1.00 | 1.7 / 3.3 / 6.9 / 13.5 |
| `control_chars` | #660 | 160,000 | 0.99 | 0.99 | 1.00 | 1.3 / 2.6 / 5.1 / 10.6 |
| `control_split_join` | #660 | 20,000 | 1.00 | 0.99 | 1.01 | 2.8 / 5.7 / 11.6 / 23.0 |

- #659 の 17 件と #660 の 6 件は、すべて O(N²)。線形のはずの比較対象 `control_*` の 7 件は、計数と時間の両方で線形だった。
- `ascii_slice`、`utf8_slice`、`string_len_loop`、`json_escaped_text` は、コピー量が線形で、時間だけが O(N²) になる。先頭からの走査が原因と考えられる。
- `--strict` は 23 件を報告して終了コード 1 になる。

## 式の生成による比較

`--seed 663 --count 100` の 100 個は、すべて両方で正常に終わり、標準出力、診断コード、終了コードが一致した。時間切れ、異常終了、内部検証エラー、Native の拒否は 0 件だった。このうち 67 個は、意図したとおり実行時エラーで終わる。

位置だけが違うものが 5 個ある。217〜391 個の節を持つ式を 6〜11 個まで縮小すると、すべて上の 2 になった。例は次のとおり。

```shiki
println((f"<{0}|{0}>" + ""[2..<3]))
```

生成器は、Native が対応している範囲の式を選んで作る。

## `ok_or_else`（#662 向け）

`Option.ok_or_else(fn() -> E)` はすでにあり、遅延評価である。`Some(1).ok_or_else(fn() { (1 / 0).to_string() })` は、インタプリタ、Native、`js` のすべてで `Ok(1)` になる。#662 で追加する必要はない。`Result` にはなく、`or_else` と `unwrap_or_else` がある。

## 残っていること

- **CI では動かしていない。** #663 の CI の条件を満たすには、Stage 2 とプロバイダーを作るジョブに README のコマンドを加える。CI の `shiki fmt --check` は Stage 2 なしで動くため、`tests/apps` をそのまま対象に加えると失敗する。
- 測定は macOS だけで行った。Linux と Windows は未確認。
- #655〜#662 が終わるまで、第 1 回の終了は判定できない。
