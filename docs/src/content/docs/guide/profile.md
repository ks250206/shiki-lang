---
title: 実行時間・メモリ割り当てと ABI
description: profile の JSON を読み、実行時間やメモリ割り当ての多い関数を絞り込みます。ビルドした実行ファイルの互換性も調べます。
---

## ビルドと実行の時間を分ける

`shiki run --target native` はプログラムをコンパイルしてから実行します。実行時間だけを知りたいときは `shiki build` で実行ファイルを保存し、そのファイルの起動から終了までを測ります。

リポジトリのルートで次のコマンドを実行すると、短い出力、手書きの Rust、浮動小数点演算 100 万回のループ、1,024 要素の配列を 2 万回更新する例を比較できます。

```sh
cargo build --release --locked -p shiki-cli
python3 scripts/bench_native.py target/release/shiki
```

各例は空の出力先と新しい[ビルド記録](../build/)で開始します。`first_ms` は初回 1 回、`rebuild_ms` は変更せずに再ビルドした 5 回の中央値、`run_ms` は生成物を起動した 5 回の中央値です。各回の値も JSON に残ります。OS のファイルキャッシュは消去しません。短い例ではプロセスの起動時間の影響が大きくなります。

ネイティブ版は、プログラム全体が対応する型と式で書かれていれば、整数や浮動小数点数を直接 Rust の数値として扱います。一次元の配列は共有し、書き込み時に必要に応じてコピーします。この方式でループを含む場合は rustc の最適化レベル 2 を使います。整数範囲の `.map(fn(i: Int) { ... }).collect()` はコールバックの本体も対応範囲なら、直接ループに変換します。契約付きの関数、テンソル、一般のクロージャなどを含むプログラムは共通ランタイムを使います。どちらの方式でも整数オーバーフローや添字の範囲を検査します。

## 配列の数値計算を比較する

`bench --suite arrays` はインストールした CLI だけで次の 5 例を実行できます。

```sh
shiki bench --suite arrays --iterations 3 --format json
```

| 名前 | 計算 | 確認する結果 |
| --- | --- | --- |
| `poisson` | 101×101 格子のポアソン方程式をヤコビ法で解く | 7,502 回で収束し、中心値は 0.07164069578168059 |
| `diffusion` | 201 点の拡散方程式を陽解法で 5,000 ステップ進める | 中心値は 0.008919700054532733 |
| `matmul` | 128×128 の密行列を掛ける | 全要素の和は 100624769 |
| `dijkstra` | 3,000 頂点のグラフで最短距離を求める | 始点からの距離の和は 20846 |
| `md` | 216 粒子の Lennard-Jones 流体を速度 Verlet 法で 20 ステップ進める | `U/N -3.875693 K/N 0.107106` |

各例をインタプリタで 1 回予備実行してから、指定した回数だけ測ります。この組み込みセットの既定は 1 回です。JSON の `cases` には名前、予備実行の出力 `stdout`、計測回数、最小・中央・最大時間が入ります。時間の単位はナノ秒です。個別のファイルを指定する `bench` と同様に、読み込みと型検査の時間を除きます。

リポジトリのルートでは、同じ `benchmarks/arrays/*.shiki` をネイティブ版でも実行できます。リリースビルドで比較してください。

```sh
cargo build --release --locked -p shiki-cli
python3 scripts/bench_arrays.py --check --iterations 3
```

このスクリプトは両方式の出力を検査し、ネイティブ版のビルドを終えた後にプロセス起動から終了までを測ります。`--check` は Linux の CI 用の時間とメモリ割り当ての上限を検査します。NumPy が入った Python で `--reference` も指定すると、同じポアソン方程式を NumPy と Python の二重ループでも計測できます。

### 更新前の値を残す

`let mut v = u` で配列を共有し、共有中の配列へ書き込むときにコピーを作ります。別の参照がなければ、その場で要素を更新します。ヤコビ法では反復の間、前の状態 `u` を読み、新しい状態 `v` に書き込めます。

```shiki
fn main() effects { Console } {
  let u = [0.0, 1.0, 0.0]
  let mut v = u
  for i in 1..<(u.len() - 1) {
    v[i] = 0.5 * (u[i - 1] + u[i + 1])
  }
  println(u)
  println(v)
}
```

```text title="実行結果"
[0, 1, 0]
[0, 0, 0]
```

インタプリタは通常の `Array[F64]` と `Array[Int]` を 1 要素 8 バイトの連続した領域に保持します。自動微分の追跡中の要素には、計算の履歴も保持できる表現を使います。汎用の処理で値の一覧が必要になると、読み取り用の一覧を追加で作る場合があります。数値だけのループでは、変数の位置と演算を先に決めて反復中に再利用します。ループの中のクロージャーや名前付き関数、構造体と列挙子のメソッドの呼び出しは呼び出し側に展開し、`return`、`?`、`assert`、整数・文字のリテラルの `match`、`<<`・`>>` も同じ経路で実行します。`iter()`、`enumerate()`、`zip()`、`step_by()`、`rev()` のループ、`c[i][j] += x` のような行列の要素への代入、`F32`・`I32` などの数値型、`Complex`、`Quantity[F64, …]` も対象です。型引数のない構造体と列挙型の値、`Option`、タプル、これらの配列も、フィールドの読み書き、構築、`==`、`match` と分解を含めて同じ経路で扱います。タスクや `Task.timeout` の中でも同じで、キャンセルは反復 256 回ごとに確かめます。ブレークポイントやカバレッジを記録する場合は、各式を順に評価します（[ADR 0224](https://github.com/ks250206/shiki-lang/blob/main/specification/0224-numeric-path-functions-return-match.md)、[ADR 0226](https://github.com/ks250206/shiki-lang/blob/main/specification/0226-numeric-path-in-tasks.md)、[ADR 0236](https://github.com/ks250206/shiki-lang/blob/main/specification/0236-numeric-path-values.md)）。

## クロージャーと一括演算のステンシルを比較する

`benchmarks/stencil` には 2 つの問題を複数の書き方で置いています。名前に `_bulk` が付かない例は境界条件をクロージャーにまとめて格子を読み、`_bulk` の例は [配列の一括演算](../../next/arrays/) のメソッドを、`cavity_elementwise` は要素ごとの演算子（`+ - * /`）を使います。どれも同じ演算を同じ順に行うので、出力は同じビット列です。

| 名前 | 計算 | 確認する結果 |
| --- | --- | --- |
| `cavity`、`cavity_bulk`、`cavity_elementwise` | 31 × 31 節点の lid-driven cavity（渦度と流れ関数、Re = 100）を 1,500 ステップ進める | `psi -5.950955997272e-2 w -9.485547127511e-1` |
| `diffusion2d`、`diffusion2d_bulk` | 64 × 64 格子の熱方程式を陽解法で 1,000 ステップ進める | `center 3.865297755944e-4 edge 1.945631296764e-4` |

```sh
cargo build --release --locked -p shiki-cli
python3 scripts/bench_stencil.py --check --iterations 3
```

`--baseline` に以前の CLI を渡すと、クロージャー版を以前の CLI でも測り、速度の比を表示します。`--reference` は同じ演算順の NumPy 版と、`diffusion2d` の Python の二重ループを測り、出力が一致することも確かめます。NumPy が入っていない場合は `uv run --with numpy python3 scripts/bench_stencil.py --reference` のように実行できます。Apple M シリーズでの結果は [ADR 0090](https://github.com/ks250206/shiki-lang/blob/main/specification/0090-fast-closures-and-stencils.md) と [ADR 0107](https://github.com/ks250206/shiki-lang/blob/main/specification/0107-elementwise-vectors-matrices.md) にあります。

## Map と Set の更新を比較する

`m = m.insert(k, v)`、`m = m.remove(k)`、`s = s.insert(x)`、`s = s.remove(x)` のように同じ変数へ代入し直す更新は、インタプリタとネイティブ版のどちらでも変数自身の Map や Set をその場で変更します。ほかの変数が同じ値を共有しているときだけ一度コピーするため、`let before = m` で残した値は変わりません。キーが無い `remove` や既にある要素の `insert` は共有中の値をコピーしません。更新の回数に比例した時間で終わります。

```shiki
fn main() effects { Console } {
  let mut m: Map[Int, Int] = Map.new()
  for i in 0..<100000 { m = m.insert(i % 997, m.get(i % 997).unwrap_or(0) + i) }
  println(m.len())
}
```

リポジトリのルートでは `benchmarks/collections/*.shiki` を両方式で測れます。各例を指定の大きさと 4 分の 1 の大きさで実行し、時間の比も表示します。比が 4 前後なら更新回数に比例し、16 前後なら 2 乗に比例しています。`--check` は比が 8 を超えると失敗します。

```sh
cargo build --release --locked -p shiki-cli
python3 scripts/bench_collections.py --check --iterations 3
```

| 名前 | 計算 | 確認する結果 |
| --- | --- | --- |
| `map_accumulate` | 997 個のキーへ 400,000 回足し込む | キー順の値から作る検査値は 575828121 |
| `map_remove` | 400,000 個のキーを入れ、前の値を残して半分を消す | 1799997 |
| `set_update` | 400,000 個の要素を入れ、3 分の 1 を消してから入れ直す | 3070000 |
| `map_nested` | 配列を値とする Map で 200,000 回入れ、4 分の 3 を消す | 50751 |

## ブラウザで最初の結果が出るまでを測る

[Playground](../../playground/) は最初の計算に使う WebAssembly を、エディターの準備と並行して読み込みます。ブラウザがデータ節約モードを通知した場合は、操作があるまで取得を待ちます。普通のプログラムを続けて実行するときはワーカーを再利用します。実行ごとにメモリとファイルを作り直します。[Notebook](../notebook/) は別のワーカーでセルの計算結果を保持します。

Rust の `wasm32-wasip1` ターゲット、Node.js 24、Chrome または Chromium を用意します。次の例では、手元のガイドを使い、Wasm 本体の gzip 転送だけを 10 Mbps に制限します。最後の引数を `0` にすると速度制限を外せます。

```sh
cd docs
npm ci
SHIKI_BASE=/shiki-lang/ npm run build
node scripts/bench-playground.mjs dist 10
```

5 回それぞれ新しいブラウザコンテキストで Hello の例を開きます。`navigationMs` はページを開いてから最初の結果が出るまで、`firstClickMs` はエディターの準備直後に実行を指示してから結果が出るまでの中央値です。`repeatMs` は各ページで続けて 5 回ずつ実行した計 25 回の中央値です。`gzipBytes` はこの試験サーバーが送る Wasm の圧縮後のサイズです。実際の配信サーバーや回線によって値は変わります。

## どこに時間がかかるか調べる

`count.shiki` を作ります。`step` は小さな関数ですが、ループの中で何度も呼ばれます。

```shiki title="count.shiki"
fn step(x: Int) -> Int { x + 1 }

fn main() effects { Console } {
  let mut x = 0
  while x < 1000 { x = step(x) }
  println(x)
}
```

```text title="実行結果"
1000
```

```sh
shiki run count.shiki
shiki profile count.shiki --format json > profile.json
```

`run` の出力は改行を含めて 5 バイトです。`profile` はプログラムを実行し、標準出力の内容を捨てて `stdoutBytes` に `5` を記録します。`profile.json` の `functions` には `main` が 1 回、`step` が 1,000 回と記録されます。

| フィールド | 読み方 |
| --- | --- |
| `loadNs` | エントリと import の読み込み、構文解析、名前の解決にかかった時間。パッケージの解決は含みません。 |
| `checkNs` | 静的検査の時間 |
| `runNs` | インタプリタでの実行時間 |
| `functions[].inclusiveNs` | その関数を呼び出してから戻るまでの時間の合計。呼び出し先と待機時間を含みます。 |
| `functions[].calls` | 正常に完了した呼び出しの数。`file` と `startByte` で宣言位置を識別します。 |
| `functions[].inlinedCalls` | `calls` のうち、`packed` のループが展開した呼び出しの数。0 のときは省きます。その時間と割り当てはループとその周りの関数に入り、この行の `inclusiveNs` には入りません。 |

時間の単位はナノ秒です。`main` の時間には `step` の時間が含まれます。再帰や並行タスクでも時間が重なるため、行を合計すると `runNs` を超えることがあります。`inclusiveNs` を `calls` で割ると、1 回あたりの平均が分かります。

## 同じ関数のループを区別する

```sh
shiki profile count.shiki --loops
shiki profile count.shiki --loops --format=json > loops.json
```

`--loops` を付けると、関数とループの表を表示します。`--format json` または `--format=json` を併用すると、従来の JSON に `loops` と測定条件の `loopProfile` が加わります。`--loops` を省くと従来どおり関数別の JSON を出力し、ループの計測は行いません。

`count.shiki` の `main` にある `while` は `entries` が 1、`iterations` が 1,000 です。同じ行に複数のループがあっても、`file` と範囲で区別できます。

| フィールド | 読み方 |
| --- | --- |
| `function`、`kind` | ループを囲む関数と `for` または `while`。無条件の `loop` は `while` として扱います。 |
| `startByte`、`endByte` | 先頭を 0 とするバイト位置。終端は範囲に含みません。`line`、`column`、`endLine`、`endColumn` は 1 始まりで、列は Unicode スカラー値単位です。 |
| `id`、`parentId`、`depth` | 実行時に同じ評価器で直上にあったループを親とします。最上位は親が `null`、深さが 0 です。再帰で実行中のループに戻る場合を除き、同じ場所でも親や実行経路が異なれば別の行になります。 |
| `entries`、`iterations` | ループに入った回数と本体を開始した回数の合計。空の範囲は 1 回入って 0 回反復します。`break` や `return` の回も数えます。 |
| `inclusiveNs`、`selfNs` | ループの経過時間の合計と、各実行で直接の子ループの時間を引いた残りの合計です。数値ループのコンパイルとレジスタ準備はそのループの時間に含めません。 |
| `intervalAllocations` | 関数と同じプロセス全体のヒープ割り当ての差分です。子ループ、並行タスク、測定処理の影響を含みますが、当該評価器のループ記録用の表とスタックの拡張は除きます。 |
| `route`、`routeChangedByProfiling` | `packed` は数値用のレジスタ命令、`tree_walk` は式ごとの評価です。ループは、補助関数を呼ぶ場合も、計測しないときの評価器と同じ経路で実行します。後者のフィールドが `true`（表では `tree_walk*`）になるのは、通常の実行なら周りの関数全体をコンパイルするループだけです。計測時は時間を測るために関数の本体を評価するので、たとえば再帰呼び出しのあるループは通常の実行でだけ `packed` になります。関数ごとに最初の呼び出しで判定します。 |

`while let` は条件がすべて成立した回だけを反復に数えます。ジェネレーターは `yield` で計測を中断し、次の要素を要求したときや反復を打ち切って後始末をするときに計測を再開します。再開時に `entries` は増えず、呼び出し側での処理はジェネレーターの時間や割り当てに含みません。

再帰で実行中のループに同じ経路で入ると、同じ行に回数と `selfNs` を加算します。`inclusiveNs` と割り当ては最も外側の実行だけを数えます。再帰の呼び出し関係は木に表示されないため、再帰がある場合は表示された子の時間だけから `selfNs` を計算できません。

`profile` は名前付き関数の呼び出しを数えるため、通常の `run` で可能な関数の展開を抑えます。また、`run --target interpreter` ではプログラム全体が Core VM で動く場合もあります。別のタスクで始まったループは独立した木になります。子の時間を二重に数えずに処理の重い場所を探すには `selfNs` を比較します。短いループに何度も入る場合は、計測時間の影響が大きくなります。

## ヒープへの割り当てを調べる

`allocations.load`、`allocations.check`、`allocations.run` はそれぞれ読み込み・検査・実行中の集計です。`count` が割り当てに成功した回数、`bytes` が要求したバイト数の合計です。たとえば実行中の負荷を調べたいときは、ループの回数を変えて `allocations.run` の値を比較します。

`functions[].intervalAllocations` は各関数の呼び出し中の `count` と `bytes` の合計です。CLI プロセス全体で Rust が確保したヒープを数えるため、同時に動いていた別のタスクや測定自体による割り当ても含みます。再割り当てでは新しい要求サイズを加算し、解放時には差し引きません。ピーク時の使用量や GPU メモリは測定しません。

測定自体にも処理時間がかかります。修正前後の比較には同じ入力、同じ環境で通常の `run` も複数回実行してください。`profile` は手元の CLI のインタプリタ専用です。`--policy` で許可した外部操作は実際に行われます。

## Core IR の最適化パスを比較する

Core IR の最適化パイプライン（`inline`、`tail-rec`、`iterator-fusion`、`bounds-check-elim`、`const-fold`、`unreachable-blocks`、`escape-analysis`、`dead-value-elim`、[ADR 0276](https://github.com/ks250206/shiki-lang/blob/main/specification/0276-core-ir-pass-manager-const-fold-and-dce.md)、[ADR 0281](https://github.com/ks250206/shiki-lang/blob/main/specification/0281-core-ir-inlining-and-tail-recursion.md)、[ADR 0282](https://github.com/ks250206/shiki-lang/blob/main/specification/0282-core-ir-iterator-fusion-and-bounds-check-elimination.md)、[ADR 0284](https://github.com/ks250206/shiki-lang/blob/main/specification/0284-escape-analysis-and-closure-environment-elision.md)）は、各パスの実行前後に `ir::verify` を通し、変換前後の基本ブロック数、命令数、呼び出し命令数（`call_ops`）、`MayTrap(Resource)` の割り当て命令数、`dump_core` のバイト数、Phase 0 VM でのコンパイル・実行時間（`compile_and_exec_ns`）を集計します。

先頭の `inline` と `tail-rec`（別名 `tco`）は、それぞれルート関数から呼び出す小さな直線状の葉関数を展開し、条件を満たすカウントダウンの末尾再帰で論理的な深さと呼び出し位置を保ったまま VM フレームを再利用します。定数畳み込みはオーバーフローや 0 除算を起こさない演算だけを畳み込み、選ばれない分岐の例外を先取りしません。エスケープ解析は関数外へ漏れないスカラー捕捉クロージャの環境割り当てを省き、捕捉値を直接引数として渡します。不要値削除は未使用の `Total` 命令と構造体・列挙型・配列・文字列連結・ビュー複製・クロージャ・トレイトオブジェクト構築（`MayTrap(Resource)`）だけを除き、後始末ハンドラ（`defer` / `errdefer`）、結果を使わない検査付き演算や添字・更新・関数呼び出し（`MayTrap(Semantic)`）、および効果操作（`Effectful`）の位置と順序を保ちます。`shiki run` や `shiki build --target core-ir`（および Native 開発ビルド）の実行時に環境変数 `SHIKI_OPT_DISABLE` に `inline`、`tail-rec`（または `tco`）、`iterator-fusion`（別名 `fusion`）、`bounds-check-elim`（別名 `bce`）、`const-fold`、`unreachable-blocks`、`escape-analysis`（別名 `escape`）、`dead-value-elim`（または `dce`、`all`）をカンマ区切りで指定すると、個別のパスを無効化して前後の時間・呼び出し命令数・割り当て命令数・生成サイズを比較できます。

Stage 2 の Native、JIT、Core JS、WasmGC、直接 WASI でも、上記 8 パスを順に適用し、各パスの後に Core IR を再検証します。Native、Core JS、WasmGC、直接 WASI では、有限の自己末尾再帰を通常のループに変換すると、反復は呼び出し深さに数えません。比較するには `SHIKI_OPT_DISABLE=tail-rec` を指定します。コード生成時の未使用値の削除は `Total` 命令に限ります。`std.bench.black_box` をまたぐ定数伝播は行いません。コンパイラの自己ビルドと `--save-temps` では `SHIKI_OPT_DISABLE` を参照しません（[ADR 0332](https://github.com/ks250206/shiki-lang/blob/main/specification/0332-stage2-core-optimization-and-runtime-cache.md)）。

ネイティブ経路ではさらに、参照カウントの増減を省く `rc-elision`（[ADR 0287](https://github.com/ks250206/shiki-lang/blob/main/specification/0287-reference-count-operation-elision.md)、`SHIKI_OPT_DISABLE=rc-elision` で無効化）、解放する列挙型・構造体の領域に次の値を作る `reuse`（[ADR 0348](https://github.com/ks250206/shiki-lang/blob/main/specification/0348-liveness-and-ownership.md)、`SHIKI_OPT_DISABLE=reuse` で無効化）、同時に使わない値で実行フレームの領域を共有する `slot-compression`（[ADR 0333](https://github.com/ks250206/shiki-lang/blob/main/specification/0333-native-slots-hybrid-ssa.md)、`SHIKI_OPT_DISABLE=slot-compression` で無効化）、スカラーの `Option` などをフレームなしで渡す `composite-calls`（同 ADR、`SHIKI_OPT_DISABLE=composite-calls` で無効化）、配列・文字列・構造体などを直接渡す `heap-calls`（[ADR 0425](https://github.com/ks250206/shiki-lang/blob/main/specification/0425-internal-direct-calling-convention-and-borrow-escape.md)、ヒープ値の経路だけを無効にするには `SHIKI_OPT_DISABLE=heap-calls`）、既定で有効な `Option` / `Result` の表現最適化 `option-repr`、既定で無効な `I64X2` のループ SIMD 化 `simd`（[ADR 0285](https://github.com/ks250206/shiki-lang/blob/main/specification/0285-native-option-result-representation-and-simd-evaluation.md)）が働きます。後の 2 つは `SHIKI_NATIVE_OPT_DISABLE`（例: `SHIKI_NATIVE_OPT_DISABLE=option-repr`）と `SHIKI_NATIVE_OPT_ENABLE`（例: `SHIKI_NATIVE_OPT_ENABLE=simd`）で切り替えます。AOT ではビルド時に指定し、実行時に `SHIKI_NATIVE_COUNTS=1` を指定すると割り当て・解放数と参照カウントの増減数を標準エラーに出力できます。

## ビルドしたファイルを照合する

ABI は実行時にプログラムと呼び出し側が共有する取り決めです。[ビルド環境](../build/)を用意し、次のコマンドで成果物と記録を別々のファイルに保存します。

```sh
shiki abi
shiki build count.shiki --target wasm -o count.wasm --format json > count.json
shiki abi count.wasm --metadata count.json
```

最後のコマンドはファイルを実行せず、信頼できるビルド記録と照合します。合致すると記録を表示します。SHA-256、対象環境、ABI 版、コンパイラの版、機能一覧に差があれば終了コード `1` を返します。ネイティブ実行ファイルも同じ方法で確認できます。

[v0.9・v1.0 開発版の成果物を照合](../../reference/compatibility/)するときは `--compatible` を付けます。開発版では ABI 3 を使います。Wasm の起動時には `shiki_abi_version()` の戻り値も確かめます。実行ファイルと記録の両方を置き換えられると改変を検出できません。記録は信頼できる場所に保管してください。
