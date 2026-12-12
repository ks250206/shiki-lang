---
title: JavaScript と TypeScript
description: Shiki の計算を ES モジュールに変換し、JavaScript の関数や Promise を渡して Node.js で利用します。
---

測定値を補正する関数と、2 つの測定値の二乗和を求める関数を作ります。`pub fn` を付けると JavaScript から呼び出せます。補正方法は呼び出し側で指定します。

## 測定値の計算を実行する

次のコードを `readings.shiki` に保存します。リポジトリでは `examples/javascript` に同じファイルがあります。

```shiki title="readings.shiki"
pub fn adjust(value: Int, offset: Int) -> Int {
  value + offset
}

pub fn calibrate(value: Option[Int], correction: fn(Int) -> Int) -> Result[Int, String] {
  let sample = value.ok_or("missing reading")?
  Ok(correction(sample))
}

async fn square(value: Int) -> Int effects { Async } {
  value * value
}

pub async fn energy(x: Int, y: Int) -> Int effects { Async }
  requires x >= 0 && y >= 0
  ensures result >= 0
{
  let terms = await Task.join(square(x), square(y))
  terms[0] + terms[1]
}

async fn main() effects { Async, Console } {
  println(await energy(3, 4))
}
```

```text title="実行結果"
25
```

[ネイティブ版 CLI](../start/) でビルドします。実行には Node.js 24.2 以降を使います。

```sh
shiki run readings.shiki --target js
shiki build readings.shiki --target js -o readings.mjs
node --enable-source-maps readings.mjs
```

最初と最後のコマンドでそれぞれ `25` が表示されます。ビルド後は JavaScript ファイルだけで実行できます。`readings.mjs.map` があれば、実行時エラーのスタックに元の Shiki の位置が表示されます。マップには読み込んだモジュールを含むソース全文が入るので、配布前に内容を確認します。

`-o readings.js` としても生成できます。CommonJS に設定したディレクトリでは `.mjs` を選びます。`import` で読み込むと `main` は自動実行されません。

## 型宣言付きのパッケージを作る

```sh
shiki build readings.shiki --target js --bindings typescript -o readings
```

`readings` に `index.js`、`index.js.map`、`index.d.ts`、`package.json` が入ります。出力先は新しいディレクトリ、空のディレクトリ、または以前に同じ方法で生成したパッケージにします。ライブラリだけを作る場合、`main` は省略できます。

```js title="use.mjs"
import { adjust, calibrate, energy } from "./readings/index.js";

const offset = n => adjust(n, 2n);
console.log(calibrate({ tag: "Some", value: 40n }, offset));
console.log(calibrate(null, offset));
console.log(await energy(Promise.resolve(3n), 4n));
```

`node use.mjs` で実行します。

```text
{ tag: 'Ok', value: 42n }
{ tag: 'Err', error: 'missing reading' }
25n
```

1 回目は Shiki の `calibrate` が JavaScript の `offset` を呼び、`offset` が Shiki の `adjust` を呼びます。2 回目は `null` が `None` に変わり、`?` が `Err` を返すので `offset` は呼ばれません。

外部の関数は引数で明示的に渡します。関数の引数と戻り値は実行時に型を検査します。JavaScript 側で何を実行するかは呼び出し側の責任です。純粋な計算として扱える同期関数を渡してください。回復可能な失敗を渡すには、関数の戻り値に [`Result`](../errors/) を使います。

## JavaScript と値を受け渡す

| Shiki | JavaScript から渡せる値 | 受け取る値 |
| --- | --- | --- |
| `Int` と固定幅整数 | 型の範囲内の `bigint` または安全な整数の `number` | `bigint` |
| `F64` / `Bool` | `number` / `boolean` | 同じ型 |
| `String` / `Char` | 有効な文字列 / Unicode スカラー値 1 個 | `string` |
| `Unit` | `undefined` | `undefined` |
| 配列、タプル | 各要素の型が一致する配列 | 新しい配列 |
| `Option[T]` | 右の形式、`null`、`undefined` | `{tag: "Some", value}` / `{tag: "None"}` |
| `Result[T, E]` | 右の形式 | `{tag: "Ok", value}` / `{tag: "Err", error}` |

例えば `adjust(9007199254740993n, 1n)` は `9007199254740994n` を返します。末尾の `n` を外すと、最初の引数は JavaScript が正確に表現できる整数の範囲を超えるため `RangeError` になります。すでに丸められた `number` から `BigInt` を作っても元の精度は戻りません。大きな整数は最初から `bigint` で渡します。

`async fn` の引数には値のほか `Promise` も渡せます。すべての引数が解決されると型と[事前条件](../contracts/)を検査して計算を始めます。戻り値は `Promise` です。引数の拒否や契約違反も拒否として伝わるので `try` と `await` で処理します。`Task.join` の結果は呼び出した順に並びます。

## TypeScript から使う

TypeScript 5.6 以降で宣言を読み込めます。`tag` で場合分けすると、成功時の `value` と失敗時の `error` の型が確定します。

```ts title="client.mts"
import { calibrate, type Result } from "./readings/index.js";

const sample = { tag: "Some", value: 40n } as const;
const result: Result<bigint, string> = calibrate(sample, n => n + 2n);
if (result.tag === "Ok") {
  console.log(result.value);
} else {
  console.error(result.error);
}
```

```sh
tsc --strict --module nodenext --target es2022 client.mts
node client.mjs
npm pack ./readings --ignore-scripts
```

`node client.mjs` は `42n` を表示します。`npm pack` はローカルで配布できる `shiki-readings-0.0.0.tgz` を作ります。生成時の設定は `private: true` です。

## 対応範囲

整数・`F64`・文字列の計算、配列、パターン照合、クロージャ、ループ、契約、`Console`、Shiki の非同期関数への `await` と `Task.join` が使えます。`Task.join` は JavaScript のイベントループ上で動きます。タイムアウトや失敗時の他のタスクの中断には対応していません。

公開関数の引数と戻り値には表の型と同期関数を組み合わせます。ジェネリック関数を公開するには、具体的な型を指定した `pub fn` から呼び出します。テンソル演算、ファイルやネットワークを使うホスト機能、未対応のメソッドなどが含まれていると、ビルド時に `SHK-B001` が表示されます。[実行先の選び方](../build/)も参照してください。
