---
title: 循環参照を持つデータの回収
description: ヒープ内のノードを接続し、ルートを手放した後の回収を弱参照で確認します。
---

## 相互参照を作る

互いを参照する 2 つのノードを、関数をまたいで保持する例です。`Gc.heap()` でヒープを用意し、`Gc.alloc` で文字列を保存します。戻り値の `GcRoot` は、ノードを回収から守る**ルート**です。`Gc.link(a, b)` は `a` から `b` への一方向の参照を作ります。

次の例はネイティブのインタプリタで動きます。操作には `Async` を宣言し、`await` と `?` で結果を取り出します。

```shiki
async fn pair(heap: GcHeap) -> Result[GcRoot, String] effects { Async } {
  let a = (await Gc.alloc(heap, "A"))?
  let b = (await Gc.alloc(heap, "B"))?
  (await Gc.link(a, b))?
  (await Gc.link(b, a))?
  Ok(a)
}

async fn main() -> Result[Unit, String] effects { Async, Console } {
  let heap = (await Gc.heap())?
  let weak = {
    let a = (await pair(heap))?
    println((await Gc.collect(heap))?)
    let b = (await Gc.child(a, 0))?.ok_or("missing child")?
    println((await Gc.get(b))?)
    (await Gc.weak(a))?
  }
  println((await Gc.collect(heap))?)
  println((await Gc.upgrade(weak))?.is_none())
  Ok(())
}
```

```text title="実行結果"
0
B
2
true
```

1 回目の `Gc.collect` は回収したノードの数として 0 を返します。`pair` の実行は終わっていますが、戻り値の `a` から `b` に到達できるため、どちらも残ります。

ブロックから持ち出した `GcWeak` は弱参照です。ノードを生かし続ける効果はありません。ブロックが終わると `a` と `b` のルートがなくなり、次の回収では互いを参照する 2 個がまとめて消えます。`Gc.upgrade` でルートに戻そうとしても `None` になります。

## 回収されるタイミング

ルートを含む配列やクロージャが残っている間も、参照先は生きています。リンクだけを外すには `Gc.unlink(a, b)` を使います。リンクを外した後も、手元に `b` のルートがあれば `b` は残ります。

ヒープはノード数・リンク数・文字列の合計サイズが増えると自動で回収します。回収前であれば、弱参照からルートを取得できることがあります。明示的に回収して状態を調べるには `Gc.collect` と `Gc.stats` を使います。

```shiki
async fn main() -> Result[Unit, String] effects { Async, Console } {
  let heap = (await Gc.heap())?
  let item = (await Gc.alloc(heap, "式"))?
  (await Gc.link(item, item))?
  println((await Gc.stats(heap))?)
  Ok(())
}
```

```text title="実行結果"
(1, 1, 3, 0)
```

順にノード数、リンク数、保存した UTF-8 のバイト数、回収の実行回数です。「式」は 3 バイトです。1 ノードに 64 KiB、1 ヒープに合計 16 MiB、65,536 ノード、262,144 リンクまで保存できます。上限を超える操作や異なるヒープ同士の接続は `Err` を返します。

構造体を保存するときは `Json.encode` と `Json.decode` を使えます。ハンドルは文字列に変換して復元できないので、ノード間の関係にはリンクを使ってください。[構造体を保存し、リンクを外して回収する例](https://github.com/ks250206/shiki-lang/blob/main/examples/gc.shiki)は `shiki run examples/gc.shiki` で実行できます。
