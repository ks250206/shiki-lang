# ADR 0452 — Native と Wasm の Deque を永続 Braun 木に統一

2026-12-27、[#825](https://github.com/ks250206/shiki-lang/issues/825)。
[ADR 0288](0288-wasmgc-pure-standard-library.md) の共有プレリュードを変更する。
Provider ABI v1、Host ABI v2、[Runtime / Slot ABI v4](0433-runtime-abi-v4.md) は維持する。

## 表現と計算量

従来の `push_front` は配列の先頭に挿入し、両端の pop は残りの範囲を複製した。
長さ n の列を作って空にするまでに最大 Θ(n²) 個の要素をコピーしていた。
[共有プレリュード](../crates/shiki-interpreter/src/ir/prelude.shiki) で
`WgDeque[T] { root: WgBraun[T] }` を使う。空木は `WgTip`、
節は `WgBranch(item, size, left, right)` とする。
[インタプリタ](../crates/shiki-interpreter/src/queue.rs) と
[JS](../crates/shiki-cli/src/backend/javascript/queue.mjs) も同じ添字規則を使う。

長さ n の非空木の根は添字 0 を持つ。左は奇数添字、右は正の偶数添字を
それぞれ元の順に持つ。子での添字は ⌊(i − 1) / 2⌋、左右の要素数は
⌊n / 2⌋ と ⌊(n − 1) / 2⌋。左は右と同じ大きさか 1 個だけ大きい。

- 先頭への追加では旧右の先頭に旧根を追加して新左とし、旧左を新右にする。
  先頭の削除は逆操作で、旧左の先頭を根に上げる。要素が 1 個なら空木に戻る。
- 末尾への追加は添字 n、削除は n − 1 の属する子だけに進む。
  経路上の各節で `size` を 1 増減する。
- いずれも根から 1 本の経路だけを複製し、他の部分木を共有する。
  交互操作や同じスナップショットからの分岐でも 1 操作は最悪 O(log n)。
  片側が空になった時の一括移動はない。`get` と末尾取得も最悪 O(log n)、
  長さと先頭取得は O(1)。
  `Deque.from` と `iter().to_deque()` は配列上の開始位置と間隔を使って
  木を O(n) で組み立てる。既存の配列の内容は変更しない。

### Native の単独所有時の最適化（#924）

Native では空列から作るときにリングバッファを使い、外側の値とバッファの両方を
単独所有している間は両端を償却 O(1) で更新する。要素の深さごとの個数を記録し、
最大の深さの要素を削除しても残りの要素を走査しない。
共有されたリングから初めて分岐するときだけ O(n) で上記の木を作り、
リングに保持する。以後は同じ木から O(log n) で分岐する。
`Deque.from` などが作った非空の木をリングに変換することはない。

## Native と Wasm の反復

`for x in q` は長さ n の配列を 1 本作り、`braun_fill` で木を 1 回走査する。
添字 i、間隔 s の節から、左には (i + s, 2s)、右には (i + 2s, 2s) で進む。
各要素を論理添字に 1 回だけ書くので全体は O(n)。Native は出力配列の所有権を
左右の再帰呼び出しに順に渡す。Wasm の両エミッタはこの未公開の配列だけを
`std_filled` で確保し、`std_write` で直接更新する。

`q.iter()` は木を共有し、次の要素が要求された時だけ 1、2、4、… 個の
ブロックを作る。未読区間とその中の位置で残りの長さを正確に保つ。
`rev()` は未読区間の右端から同じ規則で読み、ブロック内を逆順に返す。
元の反復子や配列は書き換えない。[コンパイラ](../compiler/lower.shiki) は
Deque の反復子を配列ループに融合しない。融合すると `take`、`find`、
`any` の終了条件を調べる前に列全体を配列化してしまう。

部分木の最初と最後の添字を使い、要求区間の手前や後ろにある部分木を飛ばす。
k 個を読むまでに確保する要素数は O(k)、時間は上限 O(k log n)。
ブロック幅を w（最後の端数は切り詰める前の幅）とすると、既読は w − 1 個。
順方向で探索を続ける部分木は先頭 2w 個のいずれかを含み、逆方向なら
末尾 2w 個のいずれかを含む。深さ h ごとに最大 min(2ʰ, 2w) 本なので、
1 ブロックの走査は O(w (1 + log(n / w)))。幅が倍々に増える項の和は
O(n) に収まる。従って Native と Stage 2 Wasm では
`q.iter().collect()` の全体も O(n)。表示と比較の添字参照は別経路である。

## 論理列を観測する経路

長さごとの形が一意なので、生成経路や共有する節が違っても、同じ列には
同じ位置に同じ値が入る。独立した根でも `==` と `!=` は各要素の比較に従う。
入れ子、構造体、列挙型にも同じ規則を適用する。表示は `Deque[...]` のまま。
配列への変換は公開 API の `iter().collect()` を使う。Deque 自体は
`Hash` を実装しないため、Map のキーと Set の要素には使えない。

- Native の [slots.rs](../crates/shiki-interpreter/src/native_codegen/emit/slots.rs) は
  根を持つレコードに `@WgDeque`、空木と節に `@braun` を付ける。
  空木の深さは 0。[collections.c](../crates/shiki-rt/c/collections.c) は
  節に要素と子の深さの最大値を記録し、Deque で 1 だけ加える。
  [io.c](../crates/shiki-rt/c/io.c) の `logical_len` と `logical_field` を
  表示、比較、構造ハッシュ、メッセージ計測で共有する。内部の節や所有者の
  アドレスはハッシュに含めない。解放は通常のレコードと列挙型の RC に従う。
- [Stage 2 Wasm](../compiler/wasmgc.shiki) と Rust 版の
  [深さ](../crates/shiki-interpreter/src/wasmgc/emit.rs)、
  [比較](../crates/shiki-interpreter/src/wasmgc/emit/intrinsic.rs)、
  [表示](../crates/shiki-interpreter/src/wasmgc/emit/show.rs) も節の深さを除き、
  論理添字で要素を読む。現在は `Send` 制約が `Channel[Deque[Int]]` を
  拒否する。Stage 2 の `message_size` にある Deque 分岐は、将来送信可能に
  なった時にも木の内部表現を課金せず論理列の要素を数えるための予防措置である。
  [固定幅数の表示](../compiler/compute_prelude.shiki) は同じ列を使う。
  [Stage 2 の反復子](../compiler/compute_collections.shiki) は同じブロック内で
  位置だけを進め、境界を越えるときに次のブロックに切り替える。
- [JS Core](../crates/shiki-cli/src/backend/javascript/runtime.mjs) は節の深さを除き、
  添字順に格納してから表示する。等価性には一意な木の構造比較を使う。
  [Rust の Core 値表示](../crates/shiki-interpreter/src/value.rs) も同じ添字順を使う。

## 検証

[共通のテスト](../crates/shiki-cli/tests/fixtures/wasm_compute/deque.shiki) は
両端から構築した列、交互操作、反復、入れ子、書式付き出力と共有を検査する。
ゼロ除算が起きないことから、`next()` の残りとの `zip` や `map` 後の
`rev().take(1)` が余分にコールバックを実行しないことも検査する。
[Native の割り当てテスト](../crates/shiki-cli/tests/selfhost_basic.rs) では
短い読み出しを繰り返し、全長の配列を毎回確保する退行を検出する。
[C ハーネス](../crates/shiki-rt/tests/hotpaths.c) は独立した木と別名を使って
深さ、比較、ハッシュ、表示と RC 収支を検査する。

[ベンチマーク](../benchmarks/collections/deque.shiki) は 2 本の列に各 n 件を追加し、
全長のスナップショットを保持したまま逆方向に各 n 回回転させ、最後に空にする。
合計 8n 回の両端操作を行い、各取り出し値と合計 2n(2n − 1) を検査する。

Linux x86-64、AMD Ryzen AI Max+ 395、GCC 15.2.0 で Stage 2 から
`SHIKI_NATIVE_INSTRUMENT=1 shiki build benchmarks/collections/deque.shiki --target native --pipeline core --no-cache -o deque`
でビルドした。両端操作の計測では後述の `traversal` の呼び出しを除き、
ソース中の n だけを変え、各実行ファイルを
`SHIKI_NATIVE_COUNTS=full` で 1 回実行して収支を取得した後、同じバイナリの
起動から終了までを 3 回測定した中央値を示す。ビルド時間は含めない。

| n | 両端操作数 | 秒 | 前行比 | 確保数 = 解放数 |
| ---: | ---: | ---: | ---: | ---: |
| 25,000 | 200,000 | 0.861 | — | 3,268,994 |
| 50,000 | 400,000 | 1.857 | 2.16 倍 | 6,937,926 |
| 100,000 | 800,000 | 4.139 | 2.23 倍 | 14,675,786 |

3 点とも `copy_bytes` と `cow_bytes` は 0。経路上の新しい節の確保は
表の確保数に含む。操作列全体の最悪計算量は O(n log n) で、倍増時の
確保数の比は 2.12、2.12 だった。n = 100,000 で retain は 40,834,211、
release は 55,509,997（確保数 + retain）。ASan と UBSan を有効にした
実行でも収支は一致し、リークも検出しなかった。
インタプリタ、Native、JS、Stage 2 が直接生成した `wasm`、`wasip2`、
`wasm-gc` の全てで合計は 39,999,800,000 だった。

### Native の反復時間

同じ環境で `traversal(20000)` と `traversal(80000)` だけを呼ぶプログラムを
変更前（`6d26e5d8`）と変更後の各 Stage 2 で `--target native --pipeline core
--no-cache` を指定してビルドした。両方とも RC 計測は無効。リンク時に
`-Wl,--wrap=fflush` で標準出力のフラッシュ直後に `CLOCK_MONOTONIC` を記録し、
連続する出力間の経過時間を取った。表は各操作を 30 回行う区間の合計時間で、
3 回実行した中央値。列の構築は含めず、結果の出力は含む。

| 操作 | n | 変更前 (ms) | 変更後 (ms) |
| --- | ---: | ---: | ---: |
| `q.iter().take(1).collect()` | 20,000 | 751.717 | 0.097 |
| `q.iter().take(1).collect()` | 80,000 | 3,835.962 | 0.090 |
| `q.iter().find(...)`（2 番目で一致） | 20,000 | 758.466 | 0.123 |
| `q.iter().find(...)`（2 番目で一致） | 80,000 | 3,793.516 | 0.128 |
| `for x in q`（総和） | 20,000 | 755.916 | 174.353 |

## コンパイラへの影響

[ADR 0446](0446-v013-final-gate-and-measurements.md) の
[v0.13.0 実測値](../benchmarks/v013/final.json) は 6,584 インスタンス。
今回の Stage 2 生成 1 回で採取した `core.json` の `core.functions` も
**6,584（差分 0）**。木の操作は利用側の型に応じて具体化される。
Wasm コード生成は既存の木の参照・比較・表示の分岐を拡張した。
共有プレリュードの長さの変更に合わせて、Wasm のアサーション診断用に
保持する UTF-8 バイト位置も更新した。Stage 3 は実行していない。
