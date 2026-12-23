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

生成コード内部の `Wit.call` と `Wit.call_unit` は、呼び出すたびに許可、WIT の定義、Shiki の型、実装のシグネチャを確認します。WIT のうち照合するのは、world の名前と、呼び出す関数の引数と戻り値の型です。許可がない場合、これらが生成時と変わった場合、ゲストの実行が失敗した場合は `Err` を返します。ほかの関数の型が変わっても、WIT 全体が対応範囲にある限り呼び出せます。整数1個の既存の `Wit.apply` とその許可設定も、インタプリタでは引き続き利用できます。

## ネイティブのプログラムから呼び出す

ネイティブのプログラムからも同じように呼び出せます。ビルドしたプログラムに、実行時にポリシーを渡します。

```sh
shiki build main.shiki --target native -o main
./main --policy policy.json
```

ポリシー、`.wit`、WebAssembly ファイルは実行時に読み込まれ、実行ファイルには埋め込まれません。許可の判定、上限、結果、`Err` のメッセージは `shiki run` と同じです。WIT の関数を呼ばないプログラムには、そのためのコードは含まれません。

ポリシーで [Wasmtime](#wasm-gc-のコンポーネントを実行する) を選ぶ場合は、`shiki-component-helper` もプログラムと一緒に配布してください。`helper` を省略すると、`shiki` ではなく、そのプログラムと同じディレクトリから探します。

## 対応範囲

WIT を扱う機能は2つあり、対応する型が異なります。

- **取り込み側**: `shiki wit-bindings` と、生成コードが呼ぶ `Wit.call`・`Wit.call_unit`。WIT の関数を標準インタプリタとネイティブのプログラムから呼びます。
- **生成側**: `shiki build --target wit` と `--target component`。Shiki の公開関数から WIT とコンポーネントを作ります。

### 取り込み側で使える型

| WIT | Shiki |
| --- | --- |
| `s64`, `f64`, `f32`, `bool`, `char`, `string` | `Int`, `F64`, `F32`, `Bool`, `Char`, `String` |
| `list<T>` | `Array[T]` |
| `option<T>`（`option<option<T>>` も可） | `Option[T]`（`Option[Option[T]]`） |
| 2〜12要素の `tuple<A, B, …>` | `(A, B, …)` |
| `result<T, E>` | `Result[T, E]`。省略した側は `Unit` |
| 空でない `record` | `pub struct` |
| 空でない `variant` | `pub enum`。値を持つケースは引数1個 |
| 空でない `enum` | 引数のない `pub enum` |
| `type 別名 = T` | 別名を展開した型 |

`variant` のケースに複数の値があるときは、WIT と同じく1個のタプルとして渡します。たとえば `pair(tuple<s64, f32>)` は `Pair((Int, F32))` です。関数が `result<s64, string>` を返す場合、生成した関数の型は `Result[Result[Int, String], String]` になります。外側の `Err` は許可の不足や実行の失敗、内側の `Err` はゲストが返したエラーです。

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
| `pub enum`（引数のないものも含む） | `variant` |
| `pub newtype` | `value` フィールドを持つ `record` |

公開する関数や型の条件は[ライブラリとして公開する手順](../interop/)を参照してください。生成側が出力した WIT でも、取り込み側が対応しない型を含むと `wit-bindings` は失敗します。たとえば `U8` を引数に取る関数は公開できますが、`Wit.call` からは呼べません。

### 対応していないもの

| 項目 | 取り込み側 | 生成側 |
| --- | --- | --- |
| 固定幅整数 `u8`〜`u64`, `s8`〜`s32` | 非対応 | 対応 |
| `flags` | 非対応 | 出力しない（`EnumSet` は公開できない） |
| `resource`, `own<T>`, `borrow<T>` | 非対応 | 出力しない |
| 実行時の `import` | 非対応 | 出力しない |
| `interface` 単位の export | コアモジュールと、[Wasmtime](#wasm-gc-のコンポーネントを実行する) で動かすコンポーネントに対応 | 出力しない。関数は world に直接並ぶ |
| `async` の関数、`stream`, `future`, `error-context` | 非対応 | 出力しない |
| 用意した WIT に合わせた実装の生成 | ― | 非対応。WIT は常に Shiki のコードから作る |

`wit-bindings` は対応していない定義を見つけると、`unsupported WIT type U8` や `WIT imports are not supported` などのメッセージをファイル名・行・列とともに表示し、ファイルを書かずに終了コード1で終わります。生成側は `SHK-B001` で止まります。

### 呼び出せる実装

ここでは既定のエンジン Wasmi について説明します。`module` には、`.wit` と同じ ABI で書いたコアモジュール（WAT または Wasm）か、コンポーネントを指定します。コンポーネントは、1個のコアモジュールの関数を同名で直接公開し、UTF-8 の Canonical ABI を使うものが対象です。コンポーネントでは WIT の型も照合します。コアモジュールでは `.wit` だけが型情報になるため、実装と定義を一緒に管理し、信頼する組み合わせだけを許可してください。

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
