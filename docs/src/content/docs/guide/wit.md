---
title: WIT から型付きの呼び出しを生成する
description: WebAssembly のインターフェース定義から Shiki のモジュールを生成し、許可した関数に文字列やレコードを渡します。
---

Shiki から WebAssembly の関数を呼ぶには、関数の定義を記した `.wit`、実装を含む WebAssembly ファイル、実行を許可するポリシーの3つを用意します。生成した Shiki のモジュールは通常の `import` で使えます。

## 文字列とレコードを渡す

リポジトリの `examples/wit/labels.wit` は、文字列と個数を受け取ってラベルを作る関数と、ラベルから表示用の文字列を取り出す関数を公開しています。

```text title="examples/wit/labels.wit"
package samples:labels;

world service {
  record label {
    text: string,
    count: s64,
  }

  export make-label: func(text: string, count: s64) -> label;
  export caption: func(item: label) -> string;
}
```

リポジトリのルートで次のコマンドを実行します。1行目は生成結果を標準出力に表示します。2行目は同じ内容の `labels.shiki` を読み込んで「測定」と「42」を順に表示します。

```sh
shiki wit-bindings examples/wit/labels.wit
shiki run examples/wit/main.shiki --policy examples/wit/policy.json
```

自分のプロジェクトでは `shiki wit-bindings labels.wit -o labels.shiki` で新しいファイルを作れます。既存の出力先を指定すると失敗します。ディレクトリや複数の world を含むファイルの指定は[後述](#interfaceパッケージ複数の-world)します。WIT の `make-label` は Shiki の `make_label`、`record label` は公開フィールドを持つ `Label` になります。

```text title="examples/wit/main.shiki"
import labels

async fn main() -> Result[Unit, String] effects { Async, Unsafe, Console } {
  let item = await labels.make_label("測定", 42)?
  println(await labels.caption(item)?)
  println(item.count)
  Ok(())
}
```

生成した関数は `Async` と `Unsafe` を要求し、`Result[T, String]` を返します。引数の型や個数を間違えると Shiki の型検査で失敗します。結果のない関数は `Result[Unit, String]` です。

## 呼び出せる関数を絞る

```json title="examples/wit/policy.json"
{
  "wit_modules": {
    "samples:labels/service": {
      "interface": "labels.wit",
      "module": "labels.wat",
      "exports": ["make-label", "caption"]
    }
  }
}
```

`wit_modules` のキーにはパッケージと world をつなげた名前を指定します。バージョンがある場合は末尾に `@1.0.0` などが付きます。生成コードの先頭で確認できます。パスはポリシーファイルの位置を基準に解決します。`exports` には WIT 側の関数名を列挙します。interface の関数は `acme:store/kv@1.2.0#get` のように完全な名前で指定します。`get` だけを書いた場合に許可されるのは、world が直接公開する関数だけです。

生成コード内部の `Wit.call` と `Wit.call_unit` は、呼び出すたびに許可、WIT の定義、Shiki の型、実装のシグネチャを確認します。WIT のうち照合するのは、world の名前と、呼び出す関数の引数と戻り値の型です。許可がない場合、これらが生成時と変わった場合、ゲストの実行が失敗した場合は `Err` を返します。ほかの関数の型が変わっても、WIT 全体が対応範囲にあり、[型の Shiki での名前](#取り込み側で使える型)が変わらない限り呼び出せます。整数1個の既存の `Wit.apply` とその許可設定も、インタプリタでは引き続き利用できます。

## ネイティブのプログラムから呼び出す

ネイティブのプログラムからも同じように呼び出せます。ビルドしたプログラムに、実行時にポリシーを渡します。

```sh
shiki build main.shiki --target native -o main
./main --policy policy.json
```

ポリシー、`.wit`、WebAssembly ファイルは実行時に読み込まれ、実行ファイルには埋め込まれません。許可の判定、上限、結果、`Err` のメッセージは `shiki run` と同じです。WIT の関数を呼ばないプログラムには、そのためのコードは含まれません。

ネイティブのプログラムで使える型は、インタプリタより少なくなります。`EnumSet` と、`U8` や `U64` のような固定幅の整数は受け渡しできません。受け渡すと、レコードや配列の中にある場合も含めて、ビルドは `SHK-B001` で止まります。生成したモジュールにあっても、プログラムが使わない関数は影響しません。

ポリシーで [Wasmtime](#wasm-gc-のコンポーネントを実行する) を選ぶ場合は、`shiki-component-helper` もプログラムと一緒に配布してください。`helper` を省略すると、`shiki` ではなく、そのプログラムと同じディレクトリから探します。

## 用意した WIT に合わせてコンポーネントを作る

先に決めた WIT に合わせて実装するときは、`--target component` に `--wit` を付けます。Shiki のコードから WIT を作る通常のビルドとは逆に、WIT が公開する関数と型を決めます。

```text title="shop.wit"
package acme:shop@1.0.0;

interface cart {
  record line { name: string, count: u32 }

  total: func(lines: list<line>) -> result<u32, string>;
}

world service {
  export cart;
  export next-age: func(age: u8) -> u8;
}
```

world が直接公開する関数は、入口のファイルに `pub fn` で書きます。interface の関数は、interface と同じ名前のモジュールに書いて入口から `import` します。world が公開するものが interface 1つだけなら、モジュールを分けず、入口のファイルにその関数を書くこともできます。

```shiki title="cart.shiki"
module cart

pub struct Line { pub name: String, pub count: U32 }

pub fn total(lines: Array[Line]) -> Result[U32, String] {
  if lines.is_empty() {
    return Err("カートが空です")
  }
  let mut n = 0u32
  for line in lines { n += line.count }
  Ok(n)
}
```

```text title="app.shiki"
import cart

// WIT の u8 に Shiki 側の制約を加えます。
pub newtype Age = U8 where self < 150u8

pub fn next_age(age: Age) -> U8 { age.value() + 1u8 }
```

```sh
shiki build app.shiki --target component --wit shop.wit -o app.component.wasm
```

完成したコンポーネントは `next-age` と `acme:shop/cart@1.0.0` を公開します。型だけを持つ interface は、関数のない import として残ることがあります。実行には Wasm GC と例外処理に対応したホストが必要です。

`--wit` には `.wit` ファイルかディレクトリを指定できます。依存するパッケージの置き方と `--world` の指定は、[`wit-bindings` と同じ](#interfaceパッケージ複数の-world)です。

```sh
shiki build app.shiki --target component --wit wit --world acme:app/service@1.0.0
```

### 照合の規則

- **名前**: 関数、引数、フィールドは `snake_case`、型とケースは `PascalCase` に変換して照合します。Shiki の予約語と重なる名前には `wit_` が付きます。引数名を `_` にすると、どの名前とも一致します。
- **順序**: 関数とレコードのフィールドは、どの順に書いても構いません。引数、`enum`・`variant` のケース、`flags` のラベルは WIT と同じ順に書きます。
- **モジュール**: 名前は下の表の接頭辞です。1.2.0 と 2.0.0 の `kv` を両方公開するなら、`kv_v1_2_0` と `kv_v2_0_0` を作ります。`import impls.kv` のように、最後の部分が一致すればディレクトリに置けます。このとき `kv` という名前のモジュールも `import` すると、どちらの版か決まらないためエラーになります。
- **型**: 整数の幅と符号、フィールド、ケースまで一致させます。公開する構造体のフィールドにも `pub` が必要です。`newtype` は元の型として照合します。
- **フラグ**: WIT の `flags` は `EnumSet[E]` です。`E` は `flags` と同じ名前で、ラベルと同じケースを持つ列挙型にします。
- **制約**: `newtype` の `where` や構造体の `invariant` を満たさない引数を受け取ると、関数の本体を実行せずにトラップします。WIT の `Err` にはなりません。
- **効果**: [`import` した関数の呼び出し](#import-した関数を呼び出す)に必要な `Unsafe` を宣言できます。`Async`、`Clock`、`FileSystem` などは、[world が WASI を `import` する場合](#wasi-で時計ファイルhttp-を使う)だけ使えます。`Console` は使えません。
- **過不足**: WIT にない `pub fn` もエラーです。補助の関数からは `pub` を外します。ただし、公開する関数をすべてモジュールで実装し、入口のファイルでは何も実装しない場合、入口に別の `pub fn` があっても構いません。

照合に失敗すると、問題をすべて位置付きで表示し、ファイルを書かずに終了コード1で終わります。読み込んだ WIT ファイルを出力先にした場合も、上書きせずに失敗します。たとえば `Age` を `U16` から作ると、次のように表示します。

```text
app.shiki:6:8: error[SHK-B001]: Shiki function 'next_age', WIT export next-age, parameter 'age', value of Age: Shiki type U16 does not match WIT type u8
```

ビルド結果のキャッシュは `deps/` を含むすべての WIT ファイルに依存します。どれかを編集すると、次のビルドで照合し直します。

world は関数を1つ以上公開する必要があります。`resource`（[#679](https://github.com/ks250206/shiki-lang/issues/679)）を使う world はエラーになります。world が直接公開する関数に `memory` という名前は使えません。コンポーネント自身が使う名前だからです。interface の関数なら使えます。

### import した関数を呼び出す

`--wit` を付けると、WIT が `import` する interface は Shiki のモジュールになります。`import` して普通の関数と同じように呼び出すと、実行時にホストの関数につながります。

```wit title="report.wit"
package acme:report@1.0.0;

interface rates {
  type percent = u32;
  discount: func(price: u32) -> percent;
}

world report {
  import rates;
  import now: func() -> s64;
  export price: func(base: u32) -> u32;
}
```

```text title="app.shiki"
import wit.acme.report.rates
import wit.world as host

pub fn price(base: U32) -> U32 effects { Unsafe } {
  if host.now() < 0 { return base }
  base - base * rates.discount(base) / 100u32
}
```

| WIT の import | Shiki のモジュール |
| --- | --- |
| パッケージ `acme:report` の `import rates;` | `wit.acme.report.rates` |
| world に直接書いた `import now: func() -> s64;` | `wit.world` |
| `import tools: interface { … }` | `wit.world.tools` |
| 1.0.0 と 2.0.0 の `acme:clock/now` | `wit.acme.clock.now_v1_0_0` と `wit.acme.clock.now_v2_0_0` |

- **効果**: ホストの動作は Shiki では検査できないため、呼び出しには必ず `Unsafe` が必要です。
- **型**: 引数と戻り値には、[取り込み側の表](#取り込み側で使える型)にある型をすべて使えます。入れ子にしても構いません。引数の数に独自の上限はありません。それ以外の型を使う関数が `import` にあると、呼び出していなくてもエラーになります（`resource` は [#679](https://github.com/ks250206/shiki-lang/issues/679)）。
- **制約**: `percent` のような名前付きの型に制約を加えるには、入口のファイルと同じディレクトリの `wit_types.shiki` に `pub newtype Percent = U32 where self <= 100u32` のように書きます。`rates.discount` の戻り値は `Percent` になり、ホストが 101 を返すとトラップします。同じように、`record` を `invariant` 付きの構造体にもできます。制約は、リストなどの中にある値にも適用されます。その構造体に `percent` 型のフィールドがあるときは、`Percent` と書きます。ただの `U32` にすると制約が失われるため、ビルドはエラーで止まります。`wit_types.shiki` を使う場合、依存パッケージの別名や、プログラムが使う依存パッケージのモジュール名に `wit_types` は使えず、ビルドはエラーで止まります。
- **失敗**: 呼び出しの結果は、失敗に備えた `Result` では包まれません。WIT の `result` は普通の `Result` になります。ホストの関数が失敗したとき、壊れた UTF-8 や存在しないケースのような不正な値を返したとき、同じインスタンスを呼び返したときはトラップし、そのインスタンスは以後使えなくなります。
- **使わない import**: 完成したコンポーネントが `import` するのは、プログラムから呼ばれる関数だけです。
- **WASI**: `wasi:*` の interface は、この方法では呼び出せません。[Shiki の標準の操作](#wasi-で時計ファイルhttp-を使う)を通して使います。ほかの interface の関数の引数や結果にも、`import` か `export` かを問わず、`wasi:*` の型は使えません。

interface のモジュールには、その型も入ります。

```wit title="shelf.wit"
package acme:shelf@1.0.0;

interface catalog {
  enum category { book, food }
  record item { name: string, price: u32, category: category }
  find: func(names: list<string>) -> result<list<item>, string>;
}

world shelf {
  import catalog;
  export book-price: func(name: string) -> u32;
}
```

```text title="app.shiki"
import wit.acme.shelf.catalog

pub fn book_price(name: String) -> U32 effects { Unsafe } {
  let mut total = 0u32
  if let Ok(items) = catalog.find([name]) {
    for item in items {
      if item.category == catalog.Category.Book { total += item.price }
    }
  }
  total
}
```

`enum`・`variant` のケースを書くときや構造体を作るときは、型を定義した interface のモジュールを通します。`catalog` が `use types.{category};` で `types` の `category` を使う場合は、`wit.acme.shelf.types` を `import` して `types.Category.Book` と書きます。引数や変数の型としてなら `catalog.Category` も使えます。`wit_types.shiki` で定義した型は `wit_types` を通します。公開する関数が `import` と同じ型を使う場合は、自分で定義した型ではなく、この生成された型を使います。

これらのモジュールはビルド中にだけ存在します。`shiki check` やエディタからはまだ見えません。`wit/` の下に自分で置いたファイルで置き換えることもできません。

### WASI で時計・ファイル・HTTP を使う

world が WASI 0.2 の `wasi:*` を `import` していれば、公開する関数から、その interface に対応する標準の操作を使えます。WASI の WIT パッケージは `wit/deps/` に置きます。

```text title="stamp.wit"
package acme:stamp@1.0.0;

world stamp {
  import wasi:clocks/wall-clock@0.2.6;
  import wasi:filesystem/preopens@0.2.6;
  export stamp: func(path: string) -> result<tuple<s64, string>, string>;
}
```

```shiki title="app.shiki"
pub async fn stamp(path: String) -> Result[(Int, String), String] effects { Async, Clock, FileSystem } {
  let now = (await Clock.now_millis())?
  let text = (await Fs.read_text(path))?
  Ok((now, text))
}
```

```json title="policy.json"
{ "clock": true, "read_root": "notes" }
```

```sh
shiki build app.shiki --target component --wit wit --policy policy.json -o stamp.wasm
wasmtime run -W gc=y,function-references=y,exceptions=y --dir notes::shiki-read --invoke 'stamp("today.txt")' stamp.wasm
```

| world にある WASI の interface | 使える操作 | ポリシー |
| --- | --- | --- |
| `wasi:clocks/wall-clock` | `Clock.now_millis` | `clock` |
| `wasi:clocks/monotonic-clock` | `Clock.monotonic_nanos` | `clock` |
| `wasi:random/random` | `Random.bytes`、`Uuid.v4` | `random` |
| `wasi:filesystem/preopens` | 一時ファイルを除く `Fs.*` と、ファイルに対する `Io.*` | `read_root`・`create_root`・`modify_root` または `files` と、`file_limit` |
| `wasi:http/outgoing-handler` | `Http.get`、`Http.post`、`Http.request` | `http`。数値のアドレスは `network` |

- **許可**: `--policy` を付けなければ、時計と乱数を含むすべての操作が `Err("permission denied: …")` を返します。許可はビルド時に埋め込まれるため、ポリシーを変えたらビルドし直してください。ポリシーに書いたパスは埋め込まれず、ビルド時にディレクトリがなくても構いません。`environment` のようにライブラリで使えない項目はエラーです。`wasi:*` を `import` しない world に `--policy` を付けた場合もエラーになります。
- **ディレクトリ**: ホストは `shiki-read`、`shiki-create`、`shiki-modify` という名前でディレクトリを渡します。渡されなかったディレクトリへの操作は拒否されます。`files` を使う場合は、許可した操作すべてに同じディレクトリを渡してください。`Fs.replace_text` と `Fs.replace_bytes` が存在しないファイルを作るのは、`files` が `create` を許可し、ホストが `shiki-create` も渡した場合だけです。
- **`async`**: WIT では普通の同期的な `func` のままです。`await` は次の式に進む前に必ず完了するので、付けられるのは表の操作か、それを使う `async fn` の呼び出しだけです。`Task.*`、`Channel`、`Mutex`、`Semaphore`、非同期のクロージャやジェネレータはエラーになります。表の操作を一度も使わない関数に `async` を付けた場合も同じです。`Io.buffer` で作るメモリ上のバッファの操作は、表の操作に数えません。
- **開いたままのファイル**: 公開した関数が終わるときに、書き込みを終えて閉じます。
- **import**: 完成したコンポーネントが `import` するのは、プログラムが使う interface だけです。バージョンは world に合わせます。操作に必要な interface が world にないときは、その名前を示すエラーになります。

### Rust のコンポーネントと合成する

`import` する関数は、ホストの代わりに別のコンポーネントからも渡せます。受け渡すのは Canonical ABI の値だけなので、相手の言語は問わず、相手側に Wasm GC は要りません。CI では Rust との合成を双方向とも `wac` 0.12.1 で行い、Wasmtime 51 で実行しています。次の例の `sensors.wasm` は、`report.wasm` が `import` する interface を公開する Rust のコンポーネントです。

```sh
shiki build app.shiki --target component --wit wit --world reporter -o report.wasm
wac plug --plug sensors.wasm report.wasm -o composed.wasm
wasmtime run -W gc=y,function-references=y,exceptions=y --invoke 'summarize(all)' composed.wasm
```

逆向きに合成するときは、Shiki のコンポーネントを `--plug` に渡します。外側が Rust でも、合成したコンポーネントを実行するホストには Wasm GC、function references、例外処理が必要です。

2つの interface で同じ `record` を使うときは、型だけを置く3つ目の interface で定義してください。公開する interface が `import` する側から `use` で取り込むと、`wac` が `instance not valid to be used as export` で止まることがあります。`record` の中に別の名前付きの型があると起こり、どの言語のコンポーネントでも同じです。

全体の例は [`tests/wac`](https://github.com/ks250206/shiki-lang/tree/main/tests/wac) にあります。参考として、`jco transpile --bindgen-enable-wasm-exnref` で変換し、Node.js 24 でも実行しています。このオプションがないと、`jco` 1.44 は変換を拒否します。

## 対応範囲

WIT を扱う機能は2つあり、対応する型が異なります。

- **取り込み側**: `shiki wit-bindings` と、生成コードが呼ぶ `Wit.call`・`Wit.call_unit`。WIT の関数を標準インタプリタと[ネイティブのプログラム](#ネイティブのプログラムから呼び出す)から呼びます。
- **生成側**: `shiki build --target wit` と `--target component`。Shiki の公開関数から WIT とコンポーネントを作ります。`--wit` を付けると、用意した WIT に合わせます。

### 取り込み側で使える型

| WIT | Shiki |
| --- | --- |
| `s64`, `f64`, `f32`, `bool`, `char`, `string` | `Int`, `F64`, `F32`, `Bool`, `Char`, `String` |
| `u8`, `u16`, `u32`, `u64` | `U8`, `U16`, `U32`, `U64` |
| `s8`, `s16`, `s32` | `I8`, `I16`, `I32` |
| `list<T>` | `Array[T]` |
| `option<T>`（`option<option<T>>` も可） | `Option[T]`（`Option[Option[T]]`） |
| 2〜12要素の `tuple<A, B, …>` | `(A, B, …)` |
| `result<T, E>` | `Result[T, E]`。省略した側は `Unit` |
| 空でない `record` | `pub struct` |
| 空でない `variant` | `pub enum`。値を持つケースは引数1個 |
| 空でない `enum` | 引数のない `pub enum` |
| ラベルが1〜32個の `flags` | `EnumSet[E]`。`E` はラベルごとにケースを持つ `pub enum` として生成 |
| `type 別名 = T` | 別名を展開した型 |

`variant` のケースに複数の値があるときは、WIT と同じく1個のタプルとして渡します。たとえば `pair(tuple<s64, f32>)` は `Pair((Int, F32))` です。関数が `result<s64, string>` を返す場合、生成した関数の型は `Result[Result[Int, String], String]` になります。外側の `Err` は許可の不足や実行の失敗、内側の `Err` はゲストが返したエラーです。

整数型どうしの暗黙の変換はありません。`Wit.call` を直接書いて `u8` の引数に `Int` を渡すと、値が範囲内でも `WIT type mismatch` という外側の `Err` になります。`5u8` のように型の付いたリテラルを渡してください。`Int` の値は `n.to_u8()` で変換できます。結果は `Option[U8]` で、範囲外なら `None` なので、`if let Some(b) = n.to_u8() { … }` などで値を取り出してから渡します。ゲストが宣言より上位のビットを含む値を直接返した場合は、Canonical ABI の規則どおり上位のビットを捨てます。`u8` なら `0x100` は `0` です。

ゲストが返した `flags` にラベルのないビットが含まれていても、そのビットは無視します。`enum` や `variant` にないケース番号を返した場合は、`invalid WIT variant` という外側の `Err` になります。

WIT の型は Shiki の数値型と同じ名前になることがあります。たとえば `record i32` は `I32` になります。公開関数が `s32` も使う場合は、`I32` をその整数に使い、レコードは `WitI32` とします。その名前の型がすでにあれば、`Wit` をさらに重ねます。同じように、公開関数が `flags` を使う場合、`record enum-set` は `WitEnumSet` になります。ほかの名前は変わりません。`record %f32` は常に `F32` になり、生成したモジュールでは `f32` を別の名前で表せません。両方を使う場合は、WIT 側でレコードの名前を変えてください。

`f32` と `f64` は有限の値だけを受け渡せます。NaN や無限大は外側の `Err` になります。

### interface、パッケージ、複数の world

`wit-bindings` とポリシーの `interface` には、`.wit` ファイルかディレクトリを指定できます。ディレクトリ直下の `.wit` は1つのパッケージになります。依存するパッケージは `deps/<名前>.wit` か `deps/<名前>/*.wit` に置きます。ダウンロードはせず、バージョンは完全に一致する必要があります。

```sh
shiki wit-bindings wit --world acme:app/service@1.0.0 -o service.shiki
```

`--world` には、パッケージ内の world 名か、バージョンまで含む完全な名前を指定します。world が1つだけなら省略できます。複数あるときに省略すると、候補を表示して失敗します。`Wit.call` は `wit_modules` のキーから world を選びます。キーには、バージョンまで含む完全な名前が必要です。

公開された interface から生成する名前は、公開するものの組み合わせだけで決まり、書いた順序には影響されません。

| WIT の export | 関数 `get` の名前 |
| --- | --- |
| world 直下の関数 | `get` |
| `acme:store/kv@1.2.0`、またはインラインの `kv: interface { … }` | `kv_get` |
| `acme:store/kv` の 1.2.0 と 2.0.0 | `kv_v1_2_0_get` と `kv_v2_0_0_get` |
| `acme:store/kv` と `other:cache/kv` | `store_kv_get` と `cache_kv_get` |

`use` や `type` で別名を付けても、型は定義元の名前のままです。1つの world の中で Shiki の型名が重なる場合、interface の型には `KvV1_2_0Entry` のように同じ接頭辞が付きます。フィールドが同じでも別の型として扱います。

interface の import は、型だけを提供するものに対応しています。関数を含む import には対応していません。interface を import または export する場合、実装に指定できるのは、コアモジュールか、[Wasmtime](#wasm-gc-のコンポーネントを実行する) で動かすコンポーネントです。

### 生成側で使える型

| Shiki | WIT |
| --- | --- |
| `Int`, `I64` | `s64` |
| `U8`, `U16`, `U32`, `U64` | `u8`, `u16`, `u32`, `u64` |
| `I8`, `I16`, `I32` | `s8`, `s16`, `s32` |
| `I128`, `U128` | `tuple<u64, u64>`（下位、上位の順） |
| `F64` | `f64` |
| `F32`, `F16`, `BF16` | `f32` |
| `Bool`, `Char`, `String` | `bool`, `char`, `string` |
| `Array[T]`, `Set[T]` | `list<T>` |
| `Map[K, V]` | `list<tuple<K, V>>` |
| タプル、`Option[T]`、`Result[T, E]` | `tuple`、`option<T>`、`result<T, E>`（`Unit` の側は省略） |
| `pub struct` | `record` |
| `pub enum`（引数のないものも含む） | `variant`。`--wit` を付けると `enum` とも一致 |
| ケースが1〜32個の `EnumSet[E]` | `E` と同じ名前の `flags` |
| `pub newtype` | `value` フィールドを持つ `record` |

`flags` のラベルは `E` の宣言順に並び、最初のケースがビット0です。`--wit` を付けない場合、`E` は `EnumSet[E]` としてだけ公開できます。`E` そのものも引数や戻り値に使うと、2つの型が WIT で同じ名前になるため、ビルドは失敗します。

`--target browser` で作ったライブラリでは、`EnumSet[E]` は `{ Read: true, Write: false }` のようなオブジェクトです。キーは Shiki のケース名です。引数では、偽のラベルを省略することも、`3` のようなビットマスクを渡すこともできます。戻り値にはすべてのラベルが入ります。

公開する関数や型の条件は[ライブラリとして公開する手順](../interop/)を参照してください。この表の型はすべて `wit-bindings` で取り込めます。ただし、`--target component` の出力の実行には、多くの場合[別のホスト](#呼び出せる実装)が必要です。

### 対応していないもの

| 項目 | 取り込み側 | 生成側 |
| --- | --- | --- |
| ラベルが33個以上の `flags` | 非対応 | 非対応 |
| `resource`, `own<T>`, `borrow<T>` | 非対応 | 出力しない |
| 実行時の `import` | 非対応 | `--wit` を付けたときだけ対応 |
| `interface` 単位の export | コアモジュールと、[Wasmtime](#wasm-gc-のコンポーネントを実行する) で動かすコンポーネントに対応 | `--wit` を付けたときだけ対応 |
| `async` の関数、`stream`, `future`, `error-context` | 非対応 | 出力しない |
| 用意した WIT に合わせた実装 | ― | [`--wit`](#用意した-wit-に合わせてコンポーネントを作る) で対応。公開する関数のみ |

`wit-bindings` は対応していない定義を見つけると、`unsupported WIT resource in Wit.call` や `WIT imports are not supported` などのメッセージをファイル名・行・列とともに表示し、ファイルを書かずに終了コード1で終わります。生成側は `SHK-B001` で止まります。

### 呼び出せる実装

ここでは既定のエンジン Wasmi について説明します。`module` には、`.wit` と同じ ABI で書いたコアモジュール（WAT または Wasm）か、コンポーネントを指定します。コンポーネントは、1個のコアモジュールの関数を同名で直接公開し、UTF-8 の Canonical ABI を使うものが対象です。コンポーネントでは WIT の型も照合します。データのない `variant` と `enum` は別の型として扱います。コアモジュールでは `.wit` だけが型情報になるため、実装と定義を一緒に管理し、信頼する組み合わせだけを許可してください。

:::caution[`--target component` の出力は、ほとんどが Wasmi で動きません]
`Wit.call` は、既定では Wasmi でゲストを実行します。Wasmi は Wasm GC と例外処理（Exception Handling）のどちらの拡張にも対応していません。一方、`--target component` は通常、この両方を使うコンポーネントを作ります。`pub fn add(a: Int, b: Int) -> Int` だけのライブラリでも、呼び出すと `exceptions proposal not enabled` や ``rec group usage requires `gc` proposal to be enabled`` を含む `Err` になります。呼び出すには、ポリシーで [Wasmtime を選びます](#wasm-gc-のコンポーネントを実行する)。
:::

例外は、文字列の連結だけのライブラリです。次の条件をすべての公開関数が満たすと、Wasm GC も例外処理も使わないコンポーネントになり、`Wit.call` から呼べます。

- 引数と戻り値がすべて `String` で、引数は各関数8個以下である。
- 本体が、引数、256バイトまでの文字列リテラル、それらの連結だけでできている。分岐やほかの処理がない。

条件に合わない関数が1つでもあると、ライブラリ全体が Wasm GC を使います。次の例は条件を満たします。

```shiki title="greeting.shiki"
pub fn greet(name: String) -> String { "こんにちは、" + name }
```

```text title="main.shiki"
import greeting_api

async fn main() -> Result[Unit, String] effects { Async, Unsafe, Console } {
  println(await greeting_api.greet("Shiki")?)
  Ok(())
}
```

```json title="greeting.json"
{
  "wit_modules": {
    "shiki:library/library": {
      "interface": "greeting.wit",
      "module": "greeting.component.wasm",
      "exports": ["greet"]
    }
  }
}
```

3つのファイルを同じディレクトリに置いて実行すると、「こんにちは、Shiki」と表示します。

```sh
shiki build greeting.shiki --target wit -o greeting.wit
shiki build greeting.shiki --target component -o greeting.component.wasm
shiki wit-bindings greeting.wit -o greeting_api.shiki
shiki run main.shiki --policy greeting.json
```

### Wasm GC のコンポーネントを実行する

別のプログラム `shiki-component-helper` を使うと、コンポーネントを Wasmtime で実行できます。Wasmi では動かない Wasm GC、例外処理、`interface` 単位の export、複数のコアモジュールを合成したコンポーネントに対応します。既定は Wasmi のままで、`shiki` 本体に Wasmtime は含まれません。

プログラムはリポジトリからビルドします。Rust が必要です。

```sh
cargo build --release --locked --manifest-path crates/shiki-component-helper/Cargo.toml
```

`crates/shiki-component-helper/target/release` にできた `shiki-component-helper`（Windows では `shiki-component-helper.exe`）を、`shiki` か[ネイティブのプログラム](#ネイティブのプログラムから呼び出す)の実行ファイルと同じディレクトリにコピーします。次に、必要な項目へ `"engine": "wasmtime"` を加えます。

```json title="policy.json"
{
  "wit_modules": {
    "shiki:library/library": {
      "interface": "library.wit",
      "module": "library.component.wasm",
      "exports": ["add"],
      "engine": "wasmtime"
    }
  }
}
```

| キー | 意味 |
| --- | --- |
| `engine` | `"wasmi"`（既定）または `"wasmtime"`。失敗しても、もう一方には切り替わらない |
| `helper` | プログラムが `shiki` やネイティブのプログラムと同じ場所にないときの絶対パス。`PATH` は検索しない。`..` は使えない。シンボリックリンクはたどる |
| `fuel` | 1回の呼び出しに使える fuel。既定は1,000万、最大は1,000億。100万回のループでも既定値では足りない |

`helper` と `fuel` は `"wasmtime"` のときだけ指定できます。生成したモジュール、エフェクト、結果の型は、どちらのエンジンでも同じです。プログラムが見つからないときは、そのパスを含む `Err` を返します。

Shiki は呼び出しの前に、関数とそのすべての型を、コンポーネントと `.wit` の間で照合します。インターフェース名はバージョンまで完全に一致する必要があります。`acme:store/kv@1.0.0#get` を許可しても、`@1.2.0` は呼び出しません。関数やリソースを import するコンポーネントは拒否します。型だけの import は使えます。

ヘルパープロセスは、実行中のプログラムの中で `helper` のパスごとに1つです。同じパスを使う項目はプロセスを共有し、呼び出しは順に処理されます。プロセスは最初の呼び出しで起動し、コンパイル済みのコンポーネントを保持しますが、インスタンスは呼び出しごとに作り直します。ポリシーの `timeout_ms`（既定は10秒）は、ファイルの読み込みから結果が届くまでの全体に適用され、前の呼び出しを待つ時間やコンパイルも含みます。時間切れやキャンセルから 250 ms 以内にヘルパーが止まらなければ、Shiki がプロセスを終了し、次の呼び出しで新しく起動します。

### 上限

ここに挙げるのは Wasmi の上限です。Wasmtime で異なるものは下の表にまとめています。

ゲストのインスタンスは呼び出しごとに作り直します。開始関数やホストへの import は実行できません。定義は、ディレクトリ内の全ファイルを合わせて 64 KiB まで、公開関数は256個まで、引数は各64個までです。型の入れ子は末端の型を含めて、引数では20段まで、戻り値では21段までです。公開関数の引数と戻り値から展開する型は、1ファイルの合計で2,048個までです。同じ型でも、使うたびに中の型まで数えます。公開関数が使わない型は数えません。モジュールは 4 MiB、ゲストのメモリは 32 MiB、可変長データの受け渡しは入力と出力それぞれ 64 KiB が上限です。実行には1回あたり 1,000 万 fuel の制限があります。

| 項目 | Wasmtime の場合 |
| --- | --- |
| コンポーネント | 1 MiB |
| 線形メモリと Wasm GC のヒープ | 各メモリとヒープがそれぞれ 32 MiB、合計 64 MiB |
| コンポーネント内のインスタンス、メモリ、テーブル | 32個、8個、8個 |
| データ | すべての引数の合計と結果が、それぞれ 64 KiB。数値などの固定長の値も数える |
| ヘルパープロセスのメモリ | 512 MiB。macOS では検査とコンパイルに使うメモリが対象で、上の行のゲストのメモリと Wasm GC のヒープ、コンパイル済みのコードは含まない |
| 時間 | ポリシーの `timeout_ms` |
