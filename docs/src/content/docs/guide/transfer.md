---
title: 並行処理に渡せる値
description: Send と Sync を型引数に付けて、ワーカー間での値の移動と共有を型検査します。
---

2 つの測定値を別々のワーカーに渡してみます。`Task.join` は、先に処理を終えた側にかかわらず、渡した順序で結果を返します。

```shiki title="transfer.shiki"
struct Reading { millivolts: Int }

async fn echo[T](x: T) -> T effects { Async } { x }

async fn pair[T: Send + Sync](a: T, b: T) -> Array[T] effects { Async } {
  await Task.join(echo(a), echo(b))
}

async fn main() effects { Async, Console } {
  let readings = await pair(Reading { millivolts: 5000 }, Reading { millivolts: 3300 })
  println(readings[0].millivolts)
  println(readings[1].millivolts)
}
```

```text title="実行結果"
5000
3300
```

`Send` は別のワーカーへ値を移せること、`Sync` は同じ値を複数のワーカーから参照できることを表します。この例の `Reading` は `Int` だけを持つので、両方の条件を満たします。処理系が各フィールドを調べるため、自分で `impl` を書く必要はありません。

`pair` から `+ Sync` を削って型検査してみましょう。`pair` の中では任意の `T` を扱います。引数を複製してほかのワーカーでも参照できるという保証がなくなり、`SHK-T007` が出ます。

## 境界をどこに置くか

通常の `await` は同じワーカーで実行できます。`Task.join` と `Task.select` では、[同期に使える資源](../concurrency/)や不変の値を渡します。[アフィンな値](../typestate/)は所有権を一度だけ移せますが、共有や配列への格納はできません。

関数値とイテレーターでは、内部に保持する値の型が外から分かりません。今の開発版では、これらをワーカー間で渡すと型検査で止まります。例えば読み取った配列をワーカーに渡してから、各ワーカーの中で `iter()` を呼べます。
