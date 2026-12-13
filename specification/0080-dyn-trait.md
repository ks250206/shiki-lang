# 0080 — トレイトオブジェクト `dyn Trait`

採用。異なる型の値を 1 つの配列や 1 つのフィールドで扱えるように、トレイトオブジェクト `dyn Trait` を導入する（#120）。[ADR 0003](0003-modules-traits-playground.md) で後期機能とした「存在型・型消去を明示する trait object」を、この ADR の範囲で実装する。新しい依存クレートは追加しない。

```shiki
let mixed: Array[dyn Shape] = [Circle { r: 1.0 }, Rect { w: 2.0, h: 3.0 }]
for s in mixed {
  println(s.area())
}
```

総称関数 `fn f[S: Shape](xs: Array[S])` は 1 回の呼び出しで 1 つの型しか受け取らない。異なる型を混ぜるには、これまで利用者が列挙型を書いて `match` で振り分けるしかなかった。列挙型は種類が閉じている場合には今後も第一の選択肢になる。`dyn Trait` は、種類が開いていて、各型が自分の実装を持つ場合に使う。

## 構文

- 型の位置に `dyn Trait` と書く。`Trait` は宣言済みのトレイトで、モジュールを通した `dyn geo.Shape` も書ける。続けて `+ Send` と `+ Sync` を任意の順で 1 回ずつ付けられる（`dyn Shape + Send + Sync`）。
- 1 つのトレイトオブジェクトが名前に持てるトレイトは 1 つだけ。`dyn A + B` のような複数トレイトの組み合わせ、`dyn Send` のようなマーカーだけのオブジェクト、構造体や列挙型の名前を続けた `dyn Circle` は SHK-T007 で拒否する。存在しないトレイトは SHK-N001、非公開のトレイトを別のモジュールから使うと SHK-N004。
- `dyn` は予約語にしない。型の位置で、同じ行に予約語以外の識別子が続く場合に限ってトレイトオブジェクトとして読む。それ以外の `dyn` は従来どおりの識別子である。Edition 2026 で書けた `struct dyn {}`、`let dyn = …`、型引数 `fn f[dyn](x: dyn)`、行末のフィールド型 `a: dyn` はすべてそのまま動く。同じ行で型の後に宣言が続く場合（`type A = dyn affine struct T {}`）も、文脈依存の宣言の始まり（`affine struct`／`affine enum`、`generator fn`、`effect X`、`macro m`、`extern "C"`）が続く `dyn` は識別子のまま読む。`specification/edition-2026.json` の予約語の一覧は変えず、`shiki compat --against specification/edition-2026.json` は `"compatible": true` を返す。
- `shiki fmt` は `dyn` と最初のトレイトの間に空白を 1 つ置き、`+` の前後にも空白を 1 つずつ置く（`Array[dyn Shape + Send]`）。LSP のホバーと型の表示、エラー文は同じ綴りで型を示す。

## オブジェクト安全性

トレイトオブジェクトにできるのは、値の具体的な型を知らなくても全てのメソッドを呼べるトレイトに限る。判定はトレイトの宣言だけを見て行い、誤りは `dyn` を書いた場所で SHK-T007 「trait 'X' cannot be used as dyn X: 理由」として報告する。オブジェクト安全でないトレイトも、これまでどおり総称の制約 `[T: X]` には使える。

| 規則 | 理由の文言 |
| --- | --- |
| 関連型を宣言しない | `it declares the associated type 'Item'` |
| 受け取り側以外の引数に `Self` を含まない（`Array[Self]` や `fn(Self) -> Int` も含む） | `method 'merge' takes Self in a parameter other than self` |
| 戻り値の型に `Self` を含まない | `method 'grow' returns Self` |

- 関連型 `Self.Item` は実装ごとに異なる型になり得るため、型を消すと呼び出し側が戻り値の型を決められない。`dyn Source[Item = Int]` のような関連型の指定は導入しない。
- 受け取り側以外の `Self` は、同じ具体型の別の値を要求する。配列の 2 つの要素が同じ型である保証はないため、型を消した値では満たせない。`Self` を返すメソッドも同様に、呼び出し側から戻り値の型が分からない。
- トレイトのメソッドは最初の引数が `self: Self` でなければならない（従来どおり）。受け取り側を持たない関連関数は存在しないため、その規則は不要。
- メソッド単位の型引数は Shiki の文法に存在しない。将来導入する場合は、型引数を持つメソッドをオブジェクト安全でないとする規則をこの表に足す。
- トレイトには親トレイトがないため、`dyn Sub` から `dyn Super` への変換（アップキャスト）は存在しない。

## 変換（強制）

具体的な型 `T` から `dyn Trait` への変換は、期待される型が `dyn Trait` を含む場所でだけ暗黙に行う。`T` は `Trait` を実装していなければならず、実装していなければ SHK-T007 「T does not implement Trait」。制約付きの実装 `impl[T: Count] Count for Group[T]` では、その制約も変換の時点で確かめる。

変換が起きる場所：

- 型注釈のある `let`、代入、`return` と関数本体の末尾の式。
- 関数・メソッド・クロージャ・構築子（`Some`、`Ok`、`Err`、列挙型の構築子）の引数。総称関数の結果の型が期待される型と一致する場合（`let found: Option[dyn Shape] = id(Some(Dot))`、`choose(c, Circle { … }, Rect { … })`）も含む。このとき検査器はまず期待される型を結果に当てはめて各引数を変換する。引数がすでに型引数を別の型に決めていて失敗する場合（`fn first[T](xs: Array[T]) -> T` に `Array[Circle]` を渡す）は、その試みを取り消し、引数から決まる型で呼び出しを検査した後で結果全体を変換する。両方とも失敗したときは、期待される型に対する誤りを報告する。
- 新しく作る入れ物を組み立てる連鎖（`Map.new().insert(1, Circle { … }).insert(2, Rect { … })`、`[].push(Dot).push(Circle { … })`、`concat`、`extend`、`Set.insert`、`Deque.push_back`／`push_front`）。期待される入れ物の型は、呼び出しや配列の字面から始まる連鎖の先頭まで伝わる。既存の変数・フィールド・添字の入れ物には伝わらない（共変性はない）。
- 構造体のフィールド、タプルと配列の要素。総称の構造体 `Holder[dyn Shape]` も含む。
- `if` と `match` の各分岐。期待される型がない場合でも、ある分岐がすでに `dyn Trait` 型なら、分岐の順序によらず、ほかの全ての分岐の値をそのトレイトオブジェクトに変換する（`match scene.focus { Some(f) => f, None => Dot }`、`match n { 0 => Circle { … }, 1 => Rect { … }, _ => s }`）。同じトレイトで約束の異なる分岐が合流するときは、全ての分岐が持つ約束だけを残す（`dyn Shape + Send` と `dyn Shape` は `dyn Shape`）。異なるトレイトのオブジェクトは合流しない（SHK-T001）。

変換しない場所：

- 期待される型がない場所。`let xs = [Dot, Circle { r: 1.0 }]` は従来どおり要素の型の不一致（SHK-T001）。注釈を書くと受け入れる。
- 入れ物と関数型の共変性はない。`Array[Circle]` の値を `Array[dyn Shape]` に、`fn(Circle) -> F64` を `fn(dyn Shape) -> F64` に渡すことはできない（SHK-T001）。`xs.iter().map(fn(c: Circle) -> dyn Shape { c }).collect()` のように要素ごとに変換する。共変性を入れると、可変な配列で別の型の値を書き込める穴を、効果や所有の規則とは別に塞ぐ必要が生じるため。
- 逆方向の変換（ダウンキャスト）はない。`dyn Shape` から `Circle` を取り出す方法、具体的な型に対する `match`、具体的な型の固有メソッド（`impl Circle` の `diameter`）とフィールドの参照は、いずれも SHK-T001 になる。必要な操作はトレイトのメソッドとして宣言する。具体的な型で振り分けたい場合は列挙型を使う。

## メソッドの呼び出し

- `dyn Trait` の値で呼べるのはトレイトのメソッドだけ。引数と戻り値の型はトレイトの宣言から決まる。存在しない名前には、トレイトのメソッドを候補にした「did you mean」を付ける。
- 非公開のトレイトのメソッドは、具体的な型の値と同じく、トレイトを宣言したモジュールの中でしか呼べない。公開関数の戻り値、型推論、公開の型別名を通して `dyn Hidden` の値が別のモジュールに渡っても、そこでの呼び出しは SHK-N004 「method 'secret' is private」。
- 効果の行はトレイトの宣言どおりに扱う。`fn report(self: Self) -> Int effects { Console }` を `dyn Report` で呼ぶと、呼び出し側に `Console` が必要になる（不足は SHK-E001）。実装は宣言より強い効果を持てない（従来どおり）。
- `dyn Trait` は自分自身のトレイトの制約を満たす。`fn largest[S: Shape](xs: Array[S])` に `Array[dyn Shape]` を渡せる。他のトレイトの制約は満たさない（`dyn Shape does not implement Named`）。

## 複製・アフィン型・型状態

- アフィン型の値はトレイトオブジェクトに入れられない。変換の時点で SHK-T013 「a trait object cannot hold an affine value」とする（fail-closed）。総称関数の中で型引数 `S` の値を `dyn Trait` に変換する場合も、呼び出しで `S` がアフィン型に決まれば同じく拒否する。
- その結果、`dyn Trait` はいつでも複製できる型になる。同じ値を配列に 2 回入れること、ループの中で使うこと、クロージャに取り込むことに制限はない。アフィン型の資源（ファイル、ソケット、型状態のハンドル）を型の消去で 1 回性の検査から逃がすことはできない。
- 型状態（[ADR 0020](0020-affine.md) とガイドの「型で操作の順序を守る」）のハンドルはアフィン型なので、トレイトオブジェクトにならない。アフィンでない状態付きの型 `Door[Open]` は変換できるが、オブジェクト安全なメソッドは `Self` を返せないため、状態の遷移はトレイトオブジェクトを通して書けない。状態は型から消え、トレイトのメソッドだけが残る。

## Send と Sync

[ADR 0047](0047-transfer.md) の `Send` と `Sync` は、具体的な型が見えないトレイトオブジェクトでは推論できない。そこで約束を型に書く。

- `dyn Trait` は `Send` でも `Sync` でもない。並行タスクへ渡すと SHK-T007 「dyn Shape does not implement Send」。
- `dyn Trait + Send`、`dyn Trait + Sync`、`dyn Trait + Send + Sync` は、それぞれの約束を持つ。変換の時点で具体的な型がその約束を満たすことを確かめる（`Lazy does not implement Send`）。約束はトレイトオブジェクトの型の一部で、`Task.join` などの転送の検査はこの約束だけを見る。
- 約束を外す変換（`dyn Shape + Send` から `dyn Shape`）は許し、足す変換（`dyn Shape` から `dyn Shape + Send`）は SHK-T001 で拒否する。`+ Send + Sync` と `+ Sync + Send` は同じ型。

## 等価・順序・表示・直列化

- 等価：`dyn Trait` には `==` と `!=` を定義しない。2 つの値の具体的な型が異なり得るうえ、トレイトは等価を約束しないため。`a == b`、`a == Dot`、`xs.contains(x)` は SHK-T001 「a trait object promises no equality」。`dyn Trait` をフィールドに持つ構造体、`Array[dyn Trait]` なども等価を持たない。比較したい値はトレイトのメソッド（`name()` など）で取り出して比べる。
- 順序とキー：`<` などの順序、`Map` のキーと `Set` の要素にも使えない（SHK-T001 と SHK-T008）。`sort_by_key` のようにメソッドの結果で並べ替える。
- 表示：`println` は具体的な値をそのまま表示する（`Circle { r: 1 }`）。`dyn` の印は付けない。全てのバックエンドで同じ文字列になり、`tests/conformance/dyn-trait.shiki` で確かめる。`format()` の `{}` は従来どおりスカラー値に限るので、トレイトオブジェクトは渡せない（SHK-T001）。
- 直列化：`Json`、`Csv` などのコーデックはトレイトオブジェクトを読み書きしない（SHK-T011 「trait objects cannot be serialized or decoded; use a concrete type or an enum」）。読み込み時に具体的な型を選ぶ規則がなく、書き出しだけを許すと往復しないため。
- 公開の境界：JavaScript の ESM 公開関数と TypeScript の型定義（SHK-B001 「public binding for dyn Shape」）、[ADR 0040](0040-interop.md) のライブラリ（`--target wit`、`component`、`browser`、`--bindings rust|python|csharp`。SHK-B001 「export 'total': unsupported boundary type dyn Shape」）では、トレイトオブジェクトを引数にも戻り値にも使えない。境界の外にはトレイトの実装を呼ぶ手段も、具体的な型を選ぶ規則もないため。内部の関数では制限しない。

## 実行時の表現

値は自分の具体的な型（構造体の名前、または列挙型の構築子の名前）を実行時に持っている。そのため、トレイトオブジェクトには追加の表現が要らない。変換は実行時には何もせず、値はそのまま渡る。vtable や箱は作らない。

| 実行環境 | 表現と呼び出し |
| --- | --- |
| インタプリタ | 値をそのまま保持する。メソッドは値の構造体名または構築子名から実装を探す（総称関数の中の呼び出しと同じ経路） |
| ブラウザ（Playground・ガイド） | WASI 上で動く同じインタプリタ（`shiki.wasm`）なので、インタプリタと同じ |
| ネイティブ AOT（`--target native`） | 生成した Rust の `Value` をそのまま保持し、ランタイムの `method` 関数が値のタグで実装を選ぶ。`impl` を含むプログラムは従来どおり完全なランタイムを使う（`--explain` が理由を表示する） |
| WASM AOT（`--target wasm`） | ネイティブ AOT と同じ Rust を `wasm32-wasip1` に翻訳したもの |
| JavaScript（`--target js`） | 値は `name` または `tag` を持つオブジェクトのまま。呼び出しは、そのトレイトを実装する型だけを `record:名前` と `variant:構築子`（モジュールで修飾した名前）で引く表を使う。同じ名前の無関係なメソッド（`std.hash` の `len` など）は表に入らない |

4 つのターゲットは `tests/conformance/dyn-trait.shiki` の出力が 1 バイトも違わないことを、`backends` と `javascript` の差分テストで確かめる。

## 証明

`shiki prove` はトレイトオブジェクトを検証の対象にしない。値の具体的な型が分からず、呼び出される実装も決まらないため、SMT の値の型も呼び出しの意味も与えられない。式の型は変換の前の具体的な型として記録されるため、検証器は式の型ではなく、検査器が関数ごとに記録する事実を使う。引数・戻り値（早期の `return` だけで終わる関数を含む）、束縛の注釈（`let _: dyn S = …` のような捨てる束縛、入れ子の型 `Array[Option[dyn S]]`、`dyn` を指す型別名を含む）、変換、推論した型のどこかにトレイトオブジェクトが現れる関数と、そうした関数を展開して呼ぶ関数は `unknown` とし、理由として「trait objects (dyn) are outside the verification subset」または「dynamic dispatch through a trait object (dyn) is outside the verification subset」を示す。`--proof-terms` は `unverified` とする。成立していると仮定することはない。

## 検証

- `crates/shiki-interpreter/tests/dyn_trait.rs`：異なる型の配列とメソッドの振り分け、全ての変換の場所、制約の充足、固有メソッドとフィールドの拒否、実装の欠如と共変性の拒否、オブジェクト安全性、等価・順序・コーデックの拒否、アフィン型の拒否、`Send`・`Sync` の約束、効果と制約付きの実装、文脈依存の `dyn` と書式化、モジュールを通したトレイトと非公開のメソッド、分岐の順序と約束の合流、総称関数の結果、入れ物を組み立てる連鎖。
- `tests/conformance/dyn-trait.shiki`：インタプリタ・ネイティブ AOT・WASM AOT・JavaScript の出力の一致。
- `crates/shiki-cli/tests/proof.rs`：`shiki prove` と `--proof-terms` の `unknown`／`unverified` と理由。注釈だけの束縛、早期の `return`、型別名、入れ子の型、展開する呼び出し先も、既定と strict の両方の検証プロファイルで確かめる（ソルバーなしで動く）。
- `crates/shiki-cli/tests/javascript.rs`：`std.hash` を読み込んだプログラムでも、`dyn` の呼び出しの表に実装する型だけが入ること。
- `crates/shiki-syntax/tests/parser.rs`：構文木と CST の往復、`dyn` を識別子として使う既存の書き方、同じ行に続く文脈依存の宣言。
