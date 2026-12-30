# ADR 0476 — Native の一意化・二分ヒープ・位置で進むイテレータ

- **状態** 採択
- **日付** 2026-12-31
- **対象** #1117、#1118、#1119。[ADR 0282](0282-core-ir-iterator-fusion-and-bounds-check-elimination.md) と [ADR 0288](0288-wasmgc-pure-standard-library.md) の追補。`crates/shiki-interpreter/src/ir/{prelude,basic}.shiki`、`native_codegen/sequence.rs`、`crates/shiki-rt/c/`。

## 背景

Native では次の 3 つが WasmGC より 1 桁以上遅かった。

1. `Array.unique`、`unique_by_key`、`is_permutation_of` は、要素ごとに残した値をすべて比べる。O(N²) になる。
2. `BinaryHeap` は永続の AVL 木で、比較のたびにクロージャを呼ぶ。`BinaryHeap[Int]` だけは配列だが、比較は同じ。
3. 融合できない `Iterator` は、要素と段ごとに「続き」のクロージャを確保する。

## 決定

Core の命令、Runtime ABI v4、Host ABI v2、Provider ABI v1 は変更しない。値、順序、エラーコードと位置、コールバックの回数と順序も変更しない。

### 1. 一意化は `==` のハッシュ表を使う

C の核が、残した要素を開番地のハッシュ表に置く。等しさは `==` と同じで、`Map` のキーの順序とは違う。`-0.0` と `0.0` は同じ値、NaN を含む値はどの値とも等しくない。このため `slot_hash` は、一意化のときだけ 2 つの零に同じハッシュを与える。ハッシュが一致しても、必ず構造比較で確かめる。

`unique_by_key` は先にすべてのキーを求める。キー関数の呼び出しの回数と順序は変わらない。

### 2. ヒープは順序が構造的なときだけ配列に置く

`WgKeyHeap.direction` が 0 でないヒープは、要素を配列の二分ヒープに置く。0 なら従来の木を使う。

- `BinaryHeap.min()` と `max()` は `heap_direction` に比較関数を渡す。コード生成器は、その本体が `ValueCmp` だけのときに限って核を使う。利用者の `Ord` は、入れ子の中でも木を使う。`pop` が利用者のコードを新しく呼ばないためである。
- NaN を含む要素と、深さが 8 を超える要素が入ると、ヒープは木に移る。順序が同じ NaN どうしは、入れた順に出る。
- 値の深さは、残っている要素から決まる。最も深い要素が出たら、配列の深さを求め直す。この探索が毎回 O(N) にならないように、要素が 64 個を超えるヒープに先頭より深い要素が入ったときも木に移る。
- `min_by_key` と `max_by_key` は木のままとする。

共有中の配列は書き換えない。スナップショットを残した `push` と `pop` は、最初の 1 回だけ配列を複製する。`println` は添字の列だけを並べ替える。

### 3. イテレータは段の関数と位置の組にする

`WgIter { run, state, bound, back }` の `run(0, state)` は、要素と次の位置を返す。段のクロージャは連鎖を作るときに 1 つだけ確保する。位置は小さな値で、配列、範囲、`map`、`filter`、`take`、`skip`、`chain`、`zip`、`enumerate` などを進める。これは WasmGC の実装と同じ形である。末端の操作は `run` と位置を直接持って回るので、要素ごとのイテレータも作らない。

`flat_map` は外側の要素ごとに、`scan`、`intersperse`、独自のイテレータは要素ごとに、クロージャを 1 つ作る。

## 共有する本文の制約

- `compiler/wasmgc.shiki` は `prelude.shiki` の一部をバイト位置で写す。`assertion_message` より前の編集は、長さを変えてはならない。
- Stage 0 の lowering は `..base` による構造体の更新を扱わない。共有の本文では使わない。
- 補助関数の名前は、コンパイラが持つ Wasm の本文の関数と、同じ名前で違う引数にしてはならない。Stage 2 がプログラムを拒み、ホストの生成器に渡るため、結果は正しいまま遅くなる。
- `compiler/lower.shiki` の `closing_rev` と `compiler/compute_prelude.shiki` の 128 ビットの範囲は `WgIter` を直接組み立てるので、文字列定数の中だけを新しい形に合わせた。
