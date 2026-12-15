# ADR 0148 — 共有される可変状態 `Cell[T]` と `State` エフェクト

採用。対象は構文解析器（エフェクト名と `Cell` の名前空間）、型検査器、すべてのバックエンドの実行時（インタープリター、ネイティブ AOT、WASM AOT、JavaScript）。新しい予約語と演算子は追加しない。エフェクト `State` と、利用者の宣言が優先する組み込みの型名 `Cell` を加える。Issue #217 に対応し、[ADR 0139](0139-closure-capture-by-value.md) の「`Cell[T]` は加えない」を改める。

```shiki
type Counter = fn() -> Int effects { State }

fn counter() -> Counter effects { State } {
  let n = Cell.new(0)
  fn() effects { State } {
    n.update(fn(x: Int) { x + 1 })
    n.get()
  }
}

fn main() effects { Console, State } {
  let total = Cell.new(0)
  [1, 2, 3].iter().for_each(fn(x: Int) effects { State } { total.set(total.get() + x) })
  let next = counter()
  println((total.get(), next(), next(), total))
}
```

```text title="実行結果"
(6, 1, 2, <Cell>)
```

## 背景

[ADR 0139](0139-closure-capture-by-value.md) で、クロージャーは `let mut` の変数を作成時の値として捕捉するようにした。それでも、クロージャーから外側の状態を更新する方法はなかった。`for_each` で集計する、呼ぶたびに数を増やす関数を作る、イベントの記録を貯めるといった処理は、`fold` か `for` に書き直すしかない。仕様の §5.2 は「Ref[T]/Cell[T] — 明示的な共有状態、同一性あり。State effect」と定めていたが、実装がなかった。

ADR 0139 が `Cell` を見送った理由は、共有される可変状態が値の意味論、エフェクトの検査、ネイティブの一意性の推論（[ADR 0105](0105-uniqueness-inference.md)）の前提を崩すことだった。この ADR は、共有を `Cell` の値だけに閉じ込め、すべての操作を `State` エフェクトとして型に表すことで、その前提を保つ。

## 決定

### 型と操作

`Cell[T]` は `T` の値を 1 つ持つ、同一性のある可変の箱である。

| 操作 | 型 | 意味 |
| --- | --- | --- |
| `Cell.new(v)`、`Cell.new[T](v)` | `fn(T) -> Cell[T] effects { State }` | 新しい箱を作る |
| `c.get()` | `fn() -> T effects { State }` | 今の値の複製を返す |
| `c.set(v)` | `fn(T) -> Unit effects { State }` | 値を書き換える |
| `c.replace(v)` | `fn(T) -> T effects { State }` | 値を書き換え、前の値を返す |
| `c.update(f)` | `fn(fn(T) -> T) -> Unit effects { State }` | 今の値に純粋な `f` を適用して書き戻す |

- `Cell[T]` の値の複製（代入、引数、フィールド、配列の要素、クロージャーの捕捉）は同じ箱を指す。それ以外の値は従来どおり値の意味論で、`c.get()` が返す配列を書き換えても箱の中は変わらない。
- `update` が `Unit` を返すのは、`for` の本体やブロックの末尾にそのまま書けるようにするためである。新しい値が要るときは続けて `get()` を呼ぶ。
- 期待される型が `Cell[U8]` なら、`Cell.new(200)` のリテラルを `U8` として読む（`Some(200)` と同じ規則）。
- 利用者が `Cell` という型や関連関数 `Cell.new` を宣言していれば、そちらが優先する（`Atomic` などのホストの名前と同じ）。

### エフェクト

- すべての操作は新しい組み込みエフェクト `State` を行う。`State` は §6.2 の表にすでにあった名前で、ホストの権限は要らない（ポリシーの設定なしで実行できる）。
- 作成も `State` にする。作成だけを純粋にすると、純粋な関数や `const` の中で箱を作って読み書きでき、純粋な呼び出しの結果が状態に依存してしまう。`Cell` を使う関数とクロージャーは `effects { State }` を宣言する。契約（`requires` など）と `const` の中では使えない。
- `update` の `f` は純粋な関数に限る。`f` は箱を読み書きできないので、書き戻すまで箱の中身を `f` に移してよい（下記）。
- 遅延イテレーターの `map` などのコールバックは従来どおり純粋でなければならない。`for_each`、`for` ループ、利用者の高階関数（`effects { | e }`）からは使える。

### 中身の制限

- `Cell[T]` の `T` はデータに限る。関数、イテレーター、別の `Cell`、トレイトオブジェクト、ホストのハンドル（`Send` でない資源）を含む型は SHK-T007「a Cell holds data only; ...」とする。判定は `Send` と同じ構造的な規則で、`Deque` と `BinaryHeap` は配列と同じくデータとして扱う。型引数 `T` には `T: Send` の制約が要る。
- この制限により、箱が自分を参照する循環は作れない。インタープリターとネイティブの実行時は参照カウントで値を解放する（`Value` の注釈にある「ヒープは非循環」）ので、循環を許すとメモリーが解放されない。関数を共有したい場合は、関数の結果を箱に入れる。
- `Cell` 自身は `Send` でも `Sync` でもない。`Task.join` などでタスクやワーカーに渡すと SHK-T007（`does not implement Send`）になる。タスク間の共有には `Atomic` と `Mutex`（[ADR 0042](0042-concurrency.md)）を使う。

### 比較・表示・直列化

- `==`、`Hash`、`Ord` はない（関数と同じ SHK-T001）。`@derive(Eq)` も `Cell` のフィールドがあれば拒否される。
- 表示（`println`、`format` の `{}` と `{:?}`、`to_string()`）は中身を読まずに `<Cell>` とする。表示は純粋な操作なので、中身を表示すると純粋な `format` の結果が状態に依存する。ホストのハンドルの `<Atomic>` と同じ形である。
- JSON などの直列化はできない（SHK-T011）。

### 実行時の表現

型検査器は `Cell.new(v)` と箱のメソッドを、内部の呼び出し `@cell("new", v)`、`@cell("get", c)` などに書き換える（[ADR 0104](0104-standard-traits-and-derive.md) の `@static` と同じ方式）。各ターゲットはこの 1 つの組み込みを実装する。

- インタープリター、ネイティブ AOT、WASM AOT は共通の `hooks::cell` を使い、値 `Value::Cell(Arc<Mutex<Option<Value>>>)` を持つ。`update` は中身を取り出して `f` に渡すので、ほかに参照のない配列や Map は `f` の中でその場で更新される（`log.update(fn(xs) { xs.push(x) })` は線形時間）。
- JavaScript は `ShikiCell` オブジェクトを使う。格納する値は `share` を通し、`let mut` の局所変数のその場の更新（[ADR 0113](0113-javascript-in-place-updates.md)）が箱の中身に及ばないようにする。
- `update` の `f` が実行時エラーで止まると、中身は取り出されたままになる。その後の操作は「the Cell lost its value when an earlier update callback failed」（SHK-R003）で止まり、型の異なる値を読むことはない。現在のターゲットでは実行時エラーを捕捉して続ける手段がないので、通常は観測されない。

## 見送った項目

- `Ref[T]` という別名と、箱どうしの同一性の比較（`Cell.same(a, b)`）。
- JavaScript での `update` のその場の更新。JavaScript の出力は、`let mut` の局所変数以外の配列の `push` を常に複製する（`fold` のコールバックと同じ）ため、大きな配列を `update` で伸ばし続けると要素数の 2 乗の時間がかかる。
- 関数やトレイトオブジェクトを持つ箱。循環を回収する仕組みを持たない実行時では、データだけに限る。

## 互換性

追加だけである。`State` を宣言していた既存のプログラムはない（未知のエフェクトとして拒否されていた）。`Cell` という名前の型・関連関数を宣言したプログラムは、従来どおり利用者の宣言を使う。クロージャーから捕捉した変数へ代入したときの SHK-T004 の案内に、`Cell` を使う方法を加えた。

## 試験

`tests/conformance/shared-cells.shiki` をインタープリター、ネイティブ、WASM（`backends.rs`）と JavaScript（`javascript.rs`）で照合する。`crates/shiki-interpreter/tests/diagnostics.rs` の `cells_require_state_and_hold_data` が `State` の要求、中身の制限、タスクへの受け渡し、比較、直列化の拒否を確かめる。
