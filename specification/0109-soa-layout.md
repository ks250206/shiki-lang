# 0109 — 構造体の配列を列ごとに持つ Soa[T]

採用。対象は型検査、インタプリタ、ネイティブ（完全な実行時の経路と direct 経路）、WebAssembly、JavaScript。`Soa` は `Deque` や `SortedMap` と同じく組み込みの総称型で、Edition 2026 の prelude には入れない。Edition 2026 のスナップショット（`specification/edition-2026.json`）は変えない（Issue #158）。

## 背景

粒子、計測値、表の行のような同じ形のレコードを多数扱うとき、`Array[Particle]` は行ごとに構造体を持つ（array of structs、AOS）。1 つのフィールドだけを更新するループでも行全体を読み書きし、`Array[F64]` の一括演算（[0090](0090-fast-closures-and-stencils.md)）も使えない。逆に `xs: Array[F64]`、`ys: Array[F64]` と列を別々の変数に持つと、長さの一致や行の取り出しを利用者が管理する必要がある。

`Soa[T]` は行の並びとしての意味を保ったまま、フィールドごとに 1 本の配列（列）を持つ（struct of arrays、SOA）。

## 意味

`Soa[T]` は `T` の行の並びである。値の意味は `Array[T]` と同じで、代入や引数渡しは値の複製として振る舞う。

- 行の型 `T` は具体的な構造体でなければならない。整数、タプル、列挙型、`Option`、`Array`、`Soa`、型引数を書くと `SHK-T001`「Soa[T] stores one column per struct field, so T must be a struct, found …」とする。注釈、関数の引数と戻り値、構築の結果のどこでも検査する。
- affine な構造体は `Soa[T]` に入れられない（`SHK-T013`、`Array` と同じ）。列を読むと値が複製されるためである。
- 列は 1 段だけ持つ。フィールドが構造体なら、その列は `Array[Point]` のような構造体の配列になる（入れ子の構造体を再帰的に列へ分解はしない）。再帰的な分解は列の名前の規則、部分的な代入、`std.data` との対応を複雑にするわりに、行の型を平らに書けば同じ効果が得られるからである。
- 総称の構造体も行にできる（`Soa[Pair[Int, String]]`）。
- 利用者が `Soa` という名前の型を宣言した場合は、その型が優先する。`Soa.new` などの構築の呼び出しも利用者の型への呼び出しとして扱う。

### 構築

| 式 | 結果 |
| --- | --- |
| `Soa.new()` | 空の `Soa[T]` |
| `Soa.with_capacity(n)` | 空の `Soa[T]`。最初の `push` で `n` 行分の領域を確保する（上限 65,536 行）。`n` が負なら `SHK-R007` |
| `Soa.from_array(rows)` | `Array[T]` の行を列に分ける |
| `Soa.from_columns(T { f: column, … })` | 列から作る。各フィールドの値は `Array[F]`。長さが異なると `SHK-R007` |

`Soa.from_columns` の引数は構造体リテラルでなければならない（`SHK-T001`）。リテラルにすると、行の型、各列の型、欠けた列（`SHK-T002`「missing column 'f'」）、非公開フィールド（`SHK-N004`）を通常の構造体リテラルと同じ規則で検査できる。

### 行の操作

| 式 | 型・意味 |
| --- | --- |
| `xs.len()`、`xs.is_empty()` | `Int`、`Bool` |
| `xs[i]` | `T`。範囲外は `SHK-R007` |
| `xs.get(i)` | `Option[T]` |
| `xs.push(row)` | `Soa[T]`（新しい値。`xs = xs.push(row)` は各列にその場で追加する） |
| `xs.pop()` | `Option[(T, Soa[T])]`（受け手は変えない） |
| `xs.iter()`、`for row in xs` | 行の反復 |
| `xs.to_array()` | `Array[T]` |
| `xs == ys`、`xs != ys` | 行ごとの比較。`F64` の比較は `Array` と同じで、`NaN` は自身と等しくなく、`-0.0 == 0.0` |
| `xs[i] = row`、`xs[i].f = v`、`xs[i].f.g += v` | 行または行のフィールドの代入。各列の `i` 番目、または 1 本の列の `i` 番目だけを書き換える |

### 列の操作

| 式 | 型・意味 |
| --- | --- |
| `xs.f` | `Array[F]`。列の記憶域を共有し、複製しない |
| `xs.f = column` | 列を置き換える。長さが行数と異なると `SHK-R007`「column 'f' has length n, but the struct of arrays has m rows」 |
| `xs.f[i] = v`、`xs.f[i] += v` | 列の 1 要素の代入 |

`xs.f` は `Array[F]` なので、一括演算（`scale`、`add_scaled`、`add` など）、`sum`、添字、`to_array` を含む配列のすべての操作がそのまま使える。

Issue では列を `View[F]` として返す案も挙げていた。しかしこの言語には `View` 型がなく、`Array` 自体が共有された記憶域と書き込み時の複製で実装されている。`Array[F]` を返せば、複製せずに既存の配列の操作をすべて使える。新しい型を加えると、配列を受け取るすべての関数に変換が必要になる。

### 不変条件を持つ構造体

`invariant` を持つ構造体の行は、`try_from` で検査した行として `push`、`from_array`、行の代入で入れられる。列の代入（`xs.f = …`、`xs.f[i] = …`、`xs[i].f = …`）と `Soa.from_columns` は不変条件を検査せずに値を変えるので、`SHK-T012` とする。

## 書き込み時の複製

`Soa` の値は、行数と、フィールド名から列（`Array` の値）への対応を持つ。各列は配列と同じ共有された記憶域（Rust の `Arc`、JavaScript では書き込み時に複製する配列）である。

- `xs.f = column` は 1 本の列だけを置き換える。他の列は以前の値と記憶域を共有したままになる。粒子の例では `mass` の列をどのステップでも書き換えないので、全ステップで同じ記憶域を使う。
- `xs.f[i] = v` は、その列が他の値と共有されていれば列だけを複製してから書き込む。共有されていなければその場で書き換える。
- 別名やスナップショット（`let snapshot = xs`）は、後の書き込みの影響を受けない。

## ターゲットごとの表現

- インタプリタ、ネイティブの完全な実行時の経路、WebAssembly は同じ Rust のファイル（`soa.rs`）をコンパイルする。値は `Value::Soa`。
- JavaScript は `soa.mjs` で同じ規則を実装する。値は `{ soa: true, row, len, fields }`。
- ネイティブの direct 経路（[0072](0072-small-array-loops.md)）は、スカラーのフィールドだけを持つ 1〜12 フィールドの構造体（affine でも不変条件付きでもないもの）を Rust のタプルとして扱う。`Array[T]` は `Rc<Vec<(…)>>`、`Soa[T]` は列ごとの `Rc<Vec<F>>` のタプルになる。構築、`len`、`is_empty`、`to_array`、`push`、添字、行と列と要素の代入、`for` が direct 経路に入る。それ以外は完全な実行時の経路になり、`shiki build --explain` が理由を示す。
- トラップのコードとメッセージはどのターゲットでも同じである（`crates/shiki-cli/tests/backends.rs` の `soa_traps_agree_on_every_target`）。

## std.data と std.columnar との相互運用

`DataFrame` は列の並びなので、行ごとに変換せずに列をそのまま受け渡せる。

```shiki
import std.data as data
import std.columnar as columnar

struct Reading { sensor: String, t: F64, value: F64, ok: Bool }

fn to_frame(rs: Soa[Reading]) -> Result[data.DataFrame, String] {
  data.frame([
    data.Strings(data.series("sensor", rs.sensor)),
    data.Floats(data.series("t", rs.t)),
    data.Floats(data.series("value", rs.value)),
    data.Bools(data.series("ok", rs.ok)),
  ])
}

fn from_frame(df: data.DataFrame) -> Result[Soa[Reading], String] {
  Ok(Soa.from_columns(Reading {
    sensor: df.string_values("sensor")?,
    t: df.float_values("t")?,
    value: df.float_values("value")?,
    ok: df.bool_values("ok")?,
  }))
}
```

`rs.sensor` などの列は記憶域を共有したまま `Series` になる。逆向きの `df.float_values` なども列の配列をそのまま返す。`columnar.to_parquet(to_frame(rs)?)` と `from_frame(columnar.from_parquet(bytes)?)` で Parquet を往復できる。この往復は `crates/shiki-interpreter/tests/soa.rs` で検査する。

`std.data` に `Soa` を受け取る関数を加える案は採らなかった。行の型のフィールドと `Series` の型の対応（`Int`、`F64`、`Bool`、`String`、欠損値）を標準モジュールで総称的に書く手段がなく、上の数行で明示的に書けるからである。

## Edition 2026 との互換性

- `Soa` は prelude の型ではない。`shiki compat --against specification/edition-2026.json` の結果は `"compatible": true` のままで、スナップショットに型もメソッドも加えない。
- 利用者の `struct Soa` が優先するので、既存のプログラムの意味は変わらない。

## ベンチマーク

`benchmarks/soa` に、4,096 個の粒子（`x`、`y`、`vx`、`vy`、`mass`）を 250 ステップ動かす同じ計算を 3 通りに書いた。

- `particles_aos`：`Array[Particle]` の各行を読み、新しい行を書き戻す。
- `particles_soa`：`Soa[Particle]` の列を一括演算で置き換える。`mass` の列は書き換えない。
- `particles_soa_loop`：`particles_aos` と同じスカラーのループを、列の要素の読み書きで書く。

3 つとも同じ IEEE 754 演算を同じ順に行い、どのターゲットでも同じビット列を出力する。どれもネイティブの direct 経路に入る。

Apple M シリーズ（macOS、arm64、Node.js 26）で `scripts/bench_soa.py` を実行した中央値（秒）を示す。インタプリタとネイティブは `--iterations 21 --no-js`、JavaScript は `--iterations 5` の結果である。ネイティブ版と JavaScript 版はコンパイル時間を含まない。

| プログラム | インタプリタ | ネイティブ | JavaScript |
| --- | --- | --- | --- |
| particles_aos | 0.915 | 0.0075 | 22.8 |
| particles_soa | 0.0117（78 倍） | 0.0057（1.3 倍） | 0.434（53 倍） |
| particles_soa_loop | 0.0468（20 倍） | 0.0116（0.65 倍） | 91.6（0.25 倍） |

括弧内は particles_aos に対する速度の比である。

- ネイティブの時間の大部分はプロセスの起動である。何もしないプログラムでも 3〜6 ミリ秒かかる。
- インタプリタの数値ループの高速経路（[0090](0090-fast-closures-and-stencils.md)）は、環境に束縛した `Soa` の詰めて格納した列（`Int`、`F64`、`Bool`）の要素 `xs.f[i]` の読み書きを扱う。書き込む列はループの間だけ `Soa` から取り出してレジスタに置き、終わったら戻す。`Soa` が共有されていれば先に複製するので、スナップショットは変わらない。この対応の前は particles_soa_loop に 4.13 秒かかっていた。
- ネイティブの direct 経路では、列の要素の書き込みは `Array[F64]` の要素の書き込みと同じ費用である（別々の配列で書いた同じループも 0.0117 秒）。1 行を 1 回で書く particles_aos のほうが書き込みの回数が少ない。
- JavaScript は `Array` と同じく要素を書くたびに配列を複製するので、スカラーのループでは列ごとに書く particles_soa_loop が最も遅い。列全体を一括演算で置き換える particles_soa の形を勧める。

## 検討した代替案

- 入れ子の構造体を再帰的に列に分ける案：上記の理由で採らなかった。行の型を平らに書けば同じ配置になる。
- 列を `View[F]` として返す案：上記の理由で `Array[F]` にした。
- `Soa` を prelude に加える案：Edition 2026 のスナップショットを変えることになり、同じ名前の利用者の型と衝突する。`Deque` と同じく prelude の外の組み込み型にした。
- 行の型を構造体以外（タプル、列挙型）にも広げる案：タプルはフィールド名がなく `xs.f` が書けない。列挙型は行ごとに形が異なり、列に分けられない。
