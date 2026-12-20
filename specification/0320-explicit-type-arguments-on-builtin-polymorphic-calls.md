# 0320 組み込み多相関数の明示的型引数

## 背景

戻り値に型注釈を付けられない位置でも、デコードする型を呼び出し側で指定できるようにする。例えば次の関数では、途中の `Result` に型注釈を付ける必要がない。

```shiki
struct Config { port: Int }

fn port(text: String) -> Result[Int, String] {
  let config = Json.decode[Config](text)?
  Ok(config.port)
}
```

## 決定

型引数は省略すれば従来どおり推論する。指定した場合は全てを記述し、呼び出し元のモジュールと型パラメーターのスコープで解決する。明示した型は引数と戻り値の双方を制約する。通常の値引数の個数、効果、型の検査も行う。

| 名前 | メソッド | 型引数 |
| --- | --- | --- |
| Json | decode, decode_lenient, encode, encode_pretty, encode_declared | T |
| Toml, Yaml | decode, encode | T |
| Csv | decode, decode_with, encode, encode_with, encode_sorted | Row |
| Map, SortedMap | new, from | K, V |
| Set, SortedSet | new, from | T |
| EnumMap | filled, from_fn | E, V |
| EnumSet | empty, all, single, from_array | E |
| Array | filled, from_fn | T |
| Deque, Cell | new | T |
| Deque | from（型引数の指定が必要） | T |
| BinaryHeap | new, min, max, min_by_key, max_by_key | T |
| Soa | new, with_capacity, from_array, from_columns | Row |

デコードの結果は `Result[T, String]`、エンコードの結果は `Result[String, String]`。CSV の場合、データ型は `Array[Row]` である。`_with` は従来どおりデータ、区切り文字、小数点の3引数を取る。Codec の制約、スキーマ、CSV の行構造は推論時と同じ検査を通す（SHK-T007、SHK-T011）。

コンストラクターでは `EnumMap[Color, Int].filled(0)` と `EnumMap.filled[Color, Int](0)` を同じ呼び出しとして扱う。両方への指定、個数の過不足、プレースホルダーは SHK-T002。EnumMap と EnumSet のキーは全バリアントが値を持たない列挙型に限る。Map、Set、BinaryHeap のキー制約も引き続き検査する。非同期の Channel.new、Mutex.new、Atomic.new は既存の await の検査を使う。利用者が impl で定義した Box.of などは宣言の型引数と Send、Sync などの制約に従う。

## 実装と互換性

自己ホストコンパイラーは型引数を注釈ノードとして保持し、推論変数を生成する位置で明示した型を使う。Core の値引数には注釈を含めない。

ADR 0310 の凍結対象は変更しない。ホスト実行への移行時は CLI の共通パッケージローダーで、エントリーと各モジュールのソースをメモリ上で変換してから Stage 0 に渡す。字句解析したトークンと対応する括弧を使い、コメントや文字列中の例を置換しない。デコードは式の結果に、エンコードは最初の引数に、局所ブロック内の let で型を付ける。コンストラクターでは結果に加えて、型引数で決まる入力にも型を付ける。BinaryHeap のキー選択関数では引数の型だけを指定し、キーの型は推論する。Deque.from[T](xs) は xs を Array[T] として一度だけ評価し、空の Deque に先頭から push_back する。例えば次の2式は同じ意味を持つ。

```shiki
Json.decode[Config](s)?
({ let tmp: Result[Config, String] = Json.decode(s); tmp })?
```

一時変数の有効範囲は初期化の後からブロック末尾まで。引数を移動・複製せず、クロージャーも導入しないため、入れ子、match、短絡評価、早期リターンの意味を保つ。ファイルやフォーマッターの入力は書き換えない。ホスト側で変換後に発生した診断の列番号は変換後のソースに基づく。

## バックエンドの範囲

明示した型と推論した型が一致する場合、利用できるバックエンドも同じである。例えば Map.new と Array.filled は JIT、Wasm-GC の Core 経路で実行できる。現時点で両経路は Json.decode のランタイム処理を実装しておらず、どちらの表記でも SHK-B001 となる。デコードを実行する場合はインタープリター、native または js を使う。
