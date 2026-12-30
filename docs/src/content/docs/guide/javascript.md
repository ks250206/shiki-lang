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

最初と最後のコマンドでそれぞれ `25` が表示されます。ビルド後は JavaScript ファイルだけで実行できます。`node` でプログラムとして実行したときの実行時エラーは、`shiki run` と同じ `readings.shiki:31:3: error[SHK-R001]: integer overflow` の形で標準エラーに出し、終了コードを `1` にします。`import` したモジュールの関数が失敗したときは、`code` と `span` を持つ `Error` を投げます。`readings.mjs.map` があれば、そのスタックに元の Shiki の位置が表示されます。マップには読み込んだモジュールを含むソース全文が入るので、配布前に内容を確認します。

`-o readings.js` としても生成できます。CommonJS に設定したディレクトリでは `.mjs` を選びます。`import` で読み込むと `main` は自動実行されません。

## 型宣言付きのパッケージを作る

```sh
shiki build readings.shiki --target js --bindings typescript -o readings
```

`readings` に `index.js`、`index.js.map`、`index.d.ts`、`package.json` が入ります。`index.d.ts` の引数名は Shiki の引数名（TypeScript の予約語などに当たる名前は `arg0` のような位置の名前）で、関数の直前の `///` コメントは JSDoc になります。`shiki.toml` のあるパッケージでは、`package.json` の `name` はパッケージ名です（単体ファイルでは `shiki-` とファイル名）。出力先は新しいディレクトリ、空のディレクトリ、または以前に同じ方法で生成したパッケージにします。ライブラリだけを作る場合、`main` は省略できます。`index.js` にはライブラリから使われるランタイムの関数だけが入ります。整数や文字列を扱う小さなライブラリなら 20〜50 KB ほどで、`Map` やイテレータのメソッドを使うと増えます。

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
| `F64`・`F32`・`F16`・`BF16` / `Bool` | `number` / `boolean` | 同じ型 |
| `Iterator[T]` | 要素の型が一致する配列 | `Iterable<T>` |
| `Quantity` | `{ unit, value }` | 同じ形式 |
| `Tensor` | `{ dtype, shape, data }` | 同じ形式のコピー |
| `String` / `Char` | 有効な文字列 / Unicode スカラー値 1 個 | `string` |
| `Unit` | `undefined` | `undefined` |
| 公開構造体 | 公開フィールドを持つオブジェクト | 読み取り専用のインターフェース |
| 公開列挙型 | `{tag: "Empty"}`、`{tag: "Pair", value: [a, b]}` など | 同じ形式。名前付きフィールドは `value` 内のオブジェクト |
| `Map[K, V]` / `Set[T]` | `Map` / `Set` | コピーした `ReadonlyMap` / `ReadonlySet` |
| 配列、タプル | 各要素の型が一致する配列 | 新しい配列 |
| `Option[T]` | 右の形式、`null`、`undefined` | `{tag: "Some", value}` / `{tag: "None"}` |
| `Result[T, E]` | 右の形式 | `{tag: "Ok", value}` / `{tag: "Err", error}` |

例えば `adjust(9007199254740993n, 1n)` は `9007199254740994n` を返します。末尾の `n` を外すと、最初の引数は JavaScript が正確に表現できる整数の範囲を超えるため `RangeError` になります。すでに丸められた `number` から `BigInt` を作っても元の精度は戻りません。大きな整数は最初から `bigint` で渡します。

生成コードの中の `Int` の計算は、値が安全な整数の範囲にあるあいだは `number` で行い、範囲を超えると `BigInt` に切り替えます。結果とオーバーフローの検査は他の実行先と同じで、JavaScript との受け渡しでは常に `bigint` です（[ADR 0126](https://github.com/ks250206/shiki-lang/blob/main/specification/0126-javascript-integer-fast-path.md)）。

呼び出しの深さの上限（10,000）と値の入れ子の深さの上限（100,000）はインタプリタと同じです。`shiki run --target js` と、ビルドしたモジュールを `node app.mjs` でプログラムとして動かす場合は、256 MiB のスタックを持つワーカースレッドで `main` を動かすので、どちらの上限まで積んでもインタプリタと同じ結果になります。モジュールを `import` して公開関数を呼ぶ場合は呼び出し側のスタックで動くため、`node` の既定のスタックでは単純な再帰でもおよそ 4,000 段で尽きます。そのときは実行中の最も内側の関数（値の表示や `==` の途中なら、その式）の位置で `SHK-R005` になるか、公開関数の呼び出しが `RangeError` で失敗します。深い再帰が必要なら呼び出し側をワーカーで動かすか、`node --stack-size=4000 app.mjs` のようにスタックを大きくします（[ADR 0129](https://github.com/ks250206/shiki-lang/blob/main/specification/0129-javascript-depth-limits.md)、[ADR 0177](https://github.com/ks250206/shiki-lang/blob/main/specification/0177-javascript-program-stack.md)）。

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

## 出力を小さくする

出力には、プログラムが使うランタイムの関数だけが入ります。整数を返すだけの関数なら 20 KB 未満、`Json` の型付きの変換を使うと 60 KB ほどです。`--minify` を付けると、コメントと不要な空白も除きます。

```sh
shiki build readings.shiki --target js --minify -o readings.mjs
```

名前や文字列は変わりません。エラーが指す Shiki の位置とソースマップもそのままです。`--bindings typescript` とも併用できます。`--webgpu` とは併用できません。

## 中身を変換せずに状態を渡す

公開構造体を受け渡すと、呼び出しのたびに全フィールドを検査して複製します。JavaScript が中身を読まない値は、`std.js` の `Opaque[T]` で包みます。大きさによらず一定時間で受け渡せます。

```shiki title="counter.shiki"
import std.js.{Opaque}

pub struct Row { pub id: Int, pub title: String }
struct Model { rows: Array[Row], query: String }

pub fn start(count: Int) -> Opaque[Model] {
  let rows = (0..<count).map(fn(i) { Row { id: i, title: "row " + i.to_string() } }).collect()
  Opaque.new(Model { rows: rows, query: "" })
}

pub fn update(model: Opaque[Model], query: String) -> Opaque[Model] {
  Opaque.new(Model { rows: model.value().rows, query: query })
}

pub fn visible(model: Opaque[Model]) -> Array[Row] {
  let state = model.value()
  state.rows.iter().filter(fn(row) { row.title.contains(state.query) }).collect()
}

pub fn size(model: Opaque[Model]) -> Int {
  model.value().rows.len()
}
```

```sh
shiki build counter.shiki --target js --bindings typescript -o app
```

```js title="use.mjs"
import { size, start, update, visible } from "./app/index.js";

const first = start(10_000);
const next = update(first, "99");
console.log(size(next), visible(first).length, visible(next).length);
console.log(Object.keys(first), first === next);
try { size({ rows: [] }); } catch (e) { console.log(e.message); }
```

`node use.mjs` で実行します。

```text
10000n 10000 280
[] false
expected an opaque Shiki Model, got an object that this module did not make
```

JavaScript が受け取るのは空のオブジェクトです。中身を読むには、`visible` のように必要な部分だけを返す関数を公開します。`Model` は公開しなくてもかまいません。`update` が新しい値を返しても、`first` の中身は変わりません。

同じ `Opaque` を返す関数からは同じオブジェクトが返るので、`===` で変化を調べられます。`Opaque.new` を呼ぶと、中身が等しくても別のオブジェクトになります。`null`、普通のオブジェクト、別の型の `Opaque`、別のモジュールが作った `Opaque` を渡すと `TypeError` になります。TypeScript では `Opaque<"Model">` 型になり、違いをコンパイル時にも検出します。

`Opaque` を使う公開関数があるプログラムは `--pipeline core` では `SHK-B001` になるので、既定の `auto` でビルドします。JavaScript 以外の実行先では、1 フィールドの構造体として動きます（[ADR 0479](https://github.com/ks250206/shiki-lang/blob/main/specification/0479-javascript-reachable-runtime-and-opaque-handles.md)）。

## 必要なぶんだけ値を取り出す

`generator fn` は、値が必要になったときに `yield` まで計算します。次の例では同じ列から最初の 3 個を取り出し、もう一度先頭を読みます。最後の `defer` はブロックを抜けるときに実行されます。

```shiki title="series.shiki"
pub generator fn squares() -> Iterator[Int] {
  let mut n = 1
  while true {
    yield n * n
    n += 1
  }
}

fn main() effects { Console } {
  defer { println("done") }
  let values = squares()
  println(values.take(3).collect())
  println(values.first())
}
```

`shiki run series.shiki --target js` で `[1, 4, 9]`、`Some(1)`、`done` と表示されます。JavaScript でも `for (const n of squares())` で先頭から繰り返し読み取れます。この例は無限列なので、必要な値を読んだら `break` します。

## 単位付きの値と行列を受け渡す

```shiki title="science.shiki"
pub fn distance(v: Quantity[F64, MeterPerSecond], t: Quantity[F64, Second]) -> Quantity[F64, Meter] {
  v * t
}

pub fn product(a: Tensor[F32, 2, 3]) -> Tensor[F32, 2, 2] {
  a.matmul(a.transpose())
}
```

`shiki build science.shiki --target js -o science.mjs` で変換します。入力の単位、要素型、形状、要素数が宣言と異なると、関数に入る前に `TypeError` になります。

```js
import { distance, product } from "./science.mjs";
console.log(distance({ unit: "MeterPerSecond", value: 4 }, { unit: "Second", value: 3 }));
// { unit: 'Meter', value: 12 }
console.log(product({ dtype: "F32", shape: [2, 3], data: [1, 2, 3, 4, 5, 6] }).data);
// [14, 32, 32, 77]
```

`Tensor` は行優先で最大 1,048,576 要素です。四則演算、転置、行列積、合計や平均、CSV 入出力、連立一次方程式と最小二乗法を CPU で実行します。結果を格納するときに宣言した要素型に丸めます。

## ホストへのアクセスを許可する

`FileSystem`、`Network`、`Random`、`Environment` は、エフェクトの宣言に加え、実行時の許可が必要です。次の例は Linux 上の Node.js で、許可されたディレクトリからテキストを読みます。

```shiki title="read.shiki"
pub async fn read(path: String) -> Result[String, String] effects { Async, FileSystem } {
  await Fs.read_text(path)
}

async fn main() effects { Async, FileSystem, Console } {
  println(await read("sample.txt"))
}
```

```sh
mkdir -p input
printf 'hello' > input/sample.txt
printf '{"files":{"root":"input","allow":["read"]}}' > host.json
shiki run read.shiki --target js
shiki run read.shiki --target js --policy host.json
shiki build read.shiki --target js -o read.mjs
node read.mjs --policy host.json
```

許可なしでは `Err("permission denied: Fs.read_text")`、許可すると `Ok("hello")` が表示されます。`--` の後に渡した引数は `await Cli.args()` で読めます。

| ポリシーのキー | 対象 |
| --- | --- |
| `files` | `{"root": "input", "allow": ["read", "create", "modify"]}` のように、ファイルを扱うディレクトリと許可。`read` は `Fs.read_text`・`Fs.read_bytes`・`Fs.list`・`Fs.exists`、`create` は `Fs.write_text`・`Fs.write_bytes`・`Fs.create_dir` による新規作成、`modify` は `Fs.replace_text`・`Fs.replace_bytes` による既存ファイルの置き換え。存在しないファイルを置き換えで作るには、同じ `files` で `create` と `modify` の両方が必要 |
| `read_root`、`create_root`、`modify_root` | 従来の設定。`files` と同時には指定できない |
| `file_limit` | ファイルの上限バイト数（1〜67,108,864、既定 4,194,304） |
| `network` | `["127.0.0.1:8080"]` のように、`Http.get` と `Http.request` に許可する数値 IP とポートの組の配列 |
| `random` | `true` で暗号学的乱数 `Random.bytes` と `Uuid.v4` を許可。既定は拒否 |
| `environment` | `Env.get` と `Env.list` で読める環境変数名の配列。未指定または空なら両方とも拒否 |
| `clock` | `false` で `Clock.now_millis` と `Clock.monotonic_nanos` を拒否。既定は許可 |
| `body_limit` | `Http.request` の送信本文の上限バイト数（1〜1,048,576、既定 65,536） |
| `receive_limit` | HTTP 応答本文の上限バイト数（1〜524,288、既定 65,536） |
| `timeout_ms` | HTTP の待ち時間（1〜600,000 ミリ秒、既定 10,000）。10 秒を超える値で `Task.sleep` などの待ち時間の上限も延長 |

CLI のルートはポリシーファイルの位置が基準です。未知のキーや未対応の制限はエラーになります。他のターゲット専用の許可は警告して無視します。

ファイル権限を使えるのは、`/proc/self/fd` を利用できる Linux 上の Node.js です。開いたディレクトリを基準に一要素ずつ探索し、途中のシンボリックリンクを拒否します。絶対パスや `..` は使えません。macOS・Windows などの非対応環境でファイル権限を渡すと、実行前に `SHK-B002`（`FileSystem requires Node.js on Linux with /proc/self/fd`）になります。インポートした関数の Promise も同じコードとメッセージで拒否されます。

`Fs.exists("item")` は末尾のリンク自体を調べるため、リンク先がなくても `Ok(true)` です。末尾が `/` や `/.` の場合はディレクトリを要求し、リンクを拒否します。有効な親の下で項目が見つからない場合は `Ok(false)`、権限不足や不正なパスでは `Err` を返します。親の実名が ` (deleted)` で終わる場合は Linux の削除表示と区別できないため、不在の判定は `Err` になります。

`Fs.write_*` は既存ファイルの上書きを拒否します。`Fs.replace_*` は同じディレクトリの一時ファイルに書いてから名前を変えるので、失敗しても元のファイルは残り、元のファイルの許可属性を引き継ぎます。テキストは `file_limit`、バイト列は `file_limit` と 16 MiB の小さい方が上限です。

`Http.get` はホストの `fetch` を使うため、ブラウザ側の接続制限も適用されます。`Http.request` は Node.js の `node:http` を使い、ステータス、重複を保持したヘッダーの組、圧縮を展開していない本文のバイト列を返します。どちらもリダイレクトをたどりません。接続先には数値 IP とポートを指定し、パスは別に渡します。`Https.request` は JS では未対応です。

インポートして使うときは、公開非同期関数の最後にその呼び出しに限った許可を渡します。ルートの基準は Node.js の作業ディレクトリです。インポート時にポリシーを読み込むことはありません。

```js
import { read } from "./read.mjs";
console.log(await read("sample.txt", { files: { root: "./input", allow: ["read"] } }));
console.log(await read("sample.txt")); // こちらは Err
```

## 対応範囲

整数・浮動小数点数・文字列の計算、配列、パターン照合、クロージャ、ループ、契約、`std.bytes`、`std.random`（シードによる再現可能な乱数と `Rng`）、`std.http` のデータ操作、`Console`、`await`、`Task.sleep`、`Task.join`、`Task.zip`、`Task.all`、`Task.select`、`Task.timeout`、`Channel`、`Mutex`・`Semaphore`・`Atomic` が使えます。これらは JavaScript のイベントループ上で動きます。失敗したタスクや `Task.select` で負けたタスク、期限を過ぎたタスクは、インタプリタと同じく関数の入口・ループの繰り返し・`await` の後で止まり、`defer` の後始末を 250 ms 延長して実行します。チャネルの容量と 64 KiB の上限（`Mutex[T]` の値も同じ）、待ちの上限、すべてのタスクが待って進めないときの `Err("deadlock: …")` もインタプリタと同じです。ロックとセマフォは待ったタスクに来た順に渡します。

独自の操作と `Op.handle`（[独自の操作とタスクのハンドラー](../host-effects/)）もインタプリタと同じ結果になります。`Json` と `Csv` の型付きの変換（`std.csv` のオプション、`Csv.columns` と `std.data` の読み込みを含む）、`std.serde`、`std.exact` の多倍長整数・有理数・10 進数・`BigFloat`・区間も、出力・エラーの文言・上限がインタプリタと同じです。`Toml`・`Yaml` の型付きの変換（ADR 0144 の拡張と入れ子・入力・出力の上限を含む）、`std.time`（`strftime` 形式の書式と解析、時間帯の変換、`Clock`）、`std.regex`、`std.hash`、`Fs.replace_text`・`Fs.replace_bytes`、テンソルの `inverse`・`determinant`・`lu`・`cholesky`・`eigh`・`svd`、`std.linalg`・`std.numpy` が使う密行列の `Linear.solve`・`Linear.least_squares`・`Linear.svd`・`Linear.eig` も、出力・エラーの文言・上限がインタプリタと同じです。浮動小数点数の計算はインタプリタと同じ手順で行うので、結果のビットも一致します。

`std.parquet` の `decode`・`encode` と `std.data` との変換は、メモリ上のバイト列に対してどの JavaScript 実行環境でも使えます。`read`・`write`・`read_frame`・`write_frame` は `Fs.read_bytes` と `Fs.write_bytes` を呼ぶので、`/proc/self/fd` を使える Linux の Node.js と、`--policy` の `files` の許可が必要です。macOS、Windows、ブラウザでは使えません。`std.parquet` を使うプログラムは `--pipeline core` では `SHK-B001` になるので、既定の `auto` で実行します。`std.image` では、`from_bytes` で作った画像の切り出し・反転・回転、タイル分割、`decode_exact`・`png_exact`、PNG・JPEG・WebP・GIF の読み書き、画素の演算を使えます。CNN へ渡す `nchw` は `SHK-B001` になります。`std.tiff` の `read_index`・`read_page`・`read_roi` も `SHK-B001` になるので、`read` で読むか、メモリ上のバイト列を `decode_page`・`decode_roi` に渡します。

- 時間帯を使う `std.time` の関数を呼ぶプログラムには、インタプリタと同じ版の IANA 時間帯データ（圧縮して約 30 KB）が出力に含まれます。日付だけを扱うプログラムには含まれません。
- `std.regex` はインタプリタの正規表現エンジンと同じ意味で動きます。空一致の進め方、繰り返しの中の捕獲、大文字と小文字の同一視、`(?x)`・`(?R)`・`(?-u)` などのフラグ、Unicode のプロパティ、入れ子の深さ 64 と大きさの上限、置換の `$1`・`${name}` の扱いを再現します。JavaScript の正規表現で同じ結果になるパターンはそのまま実行し、意味が異なるパターン（空文字列に一致しうる部分の繰り返しなど）は同梱の NFA で実行します。JavaScript の正規表現の `v` フラグを使うので、Node.js 20 以降か同等のブラウザが必要です。`Age`・`Grapheme_Cluster_Break`・`Sentence_Break`・`Word_Break` と、JavaScript が扱えない一部の真偽値プロパティ（`Other_Alphabetic` など）を使うパターンは、実行時に内部エラーになります。Unicode の版がインタプリタと異なる文字では、プロパティの判定が異なることがあります。
- `std.crypto`（ハッシュ、HMAC、HKDF、PBKDF2、AES-GCM、Ed25519、RS256、ES256）は Node.js の `node:crypto` で実行します。ES256 は署名ごとに新しい乱数を使うため、署名のバイト列は毎回変わります（[ADR 0187](https://github.com/ks250206/shiki-lang/blob/main/specification/0187-javascript-crypto.md)）。ブラウザでは実行時に `SHK-B001` になります。
- `std.hash` の各アルゴリズム（MD5・SHA-1・SHA-2・SHA-3・BLAKE3・XXH64・XXH3-128・SipHash・HMAC・CRC32）と、途中の状態を保存する `Hasher` は、インタプリタと同じ値と状態の形式になります。64 ビットの計算に `BigInt` を使うので、大きな入力ではインタプリタより遅くなります。
- `std.uuid`・`std.ulid`・`std.nanoid` で `Uuid.v4` や `Random.bytes` を使って ID を生成するには、ポリシーで `random: true` を指定します。

複素数（`Complex` を返す `std.linalg.eig` を含む）は未対応で、ビルド時に呼び出し位置の `SHK-B001` になります。

`std.compress` の zstd、`std.pde`、疎行列の Cholesky・LU 分解、`std.zarr`・`std.netcdf`・`std.tiff`・`std.hdf5`・`std.safetensors`・`std.image` は、インタプリタと同じ値とエラーになります。実装は、使うプログラムの出力にだけ含まれます。ファイルの読み書きには Node.js のファイル権限が必要です。`std.nn` の学習と `std.eis` のフィッティングは未対応です（[ADR 0468](https://github.com/ks250206/shiki-lang/blob/main/specification/0468-shared-javascript-host-kernels.md)）。

[自動微分](../autodiff/)（`grad`・`value_and_grad`・`hvp`・`second_derivative`）も使えます。`F64`、`Array[F64]`、テンソル、それらを入れた構造体とタプルを微分でき、F32・F16・BF16 のテンソルの丸め、勾配・ヘッセ行列とベクトルの積の値、`Err` の文言とテープの上限までインタプリタと同じです（[ADR 0184](https://github.com/ks250206/shiki-lang/blob/main/specification/0184-javascript-autodiff.md)）。微分する関数を含むプログラムでは `F64` の演算が実行時ライブラリを通るため、微分しないプログラムより少し遅くなります。複素数と FFT は微分の有無によらず未対応です。

公開関数の引数と戻り値には表の型と同期関数を組み合わせます。ジェネリック関数を公開するには、具体的な型を指定した `pub fn` から呼び出します。JavaScript から型引数は選べないので、ジェネリックな `pub fn` は出力の公開関数に含めず、警告 `SHK-B009` で名前を示します。モジュール内の呼び出しには影響しません。公開できる関数が 1 つもなければ `SHK-B001` になります。別のモジュールにある同名の型を公開関数が使う場合、TypeScript の型名は `x.Model` なら `x_Model`、`a.b.Model` なら `a_b_Model` のように、モジュールのパスを付けて区別します。衝突しない型の名前は変わりません。複素数や TCP ソケットなど未対応の機能には、ビルド時に位置付きの `SHK-B001` が表示されます。[実行先の選び方](../build/)も参照してください。
