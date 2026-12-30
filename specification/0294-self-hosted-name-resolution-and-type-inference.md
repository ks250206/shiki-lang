# ADR 0294 — Shiki で名前解決と型推論を行う

- **状態** 承認
- **日付** 2026-12-19
- **対象** [#495](https://github.com/ks250206/shiki-lang/issues/495)、Epic #455 Phase 5.2。入力は ADR 0278 の `parser.parse_syntax` と ADR 0293 の `comptime.evaluate` を通したモジュールとする。

## 境界

Rust 側では `shiki_syntax::load` がモジュールを読み込んでリンクし、`shiki_interpreter::check` が名前解決と型推論を行う。
`compiler/check.shiki` の `check.check_package` は、パッケージ（入口のソースと、ドット区切りのパスで引けるモジュール）を受け取り、同じ結果を返す。
処理は次の 3 段階である。

1. `compiler/resolve.shiki` の `resolve.load` で読み込みとリンクを行う。
2. `resolve.globals` で宣言表を作る。
3. `compiler/infer.shiki` の `infer.check` で関数ごとに推論する。

出力はリンク済みプログラムの型付き表現である。名前の使用箇所ごとに宣言位置（`Checked::resolved_bindings`）を持つ。
式と束縛ごとに解決済みの型（`Checked::typed_spans`）を持つ。型検査を通らないプログラムでは、最初の診断を返す。

この段階の範囲は Rust の次の処理とする。

- 字句スコープとシャドーイング
- 複数ファイルの import と可視性（`pub`、`pub(pkg)`、private）
- 型変数の単一化と出現検査
- 期待型を伝える双方向の HM 推論
- ジェネリック関数・構造体・列挙型・型別名の実体化
- 分解パターンの型付け
- レコード、フィールド、固有メソッド、組み込み演算子と列メソッドの型付け
- `.Variant` の省略記法（#447）

エフェクト行の検査、トレイトと境界、契約（`requires`、`ensures`、不変条件、精緻型）は #496 が扱う。
HIR と Core IR への降格は #497 が扱う。
いずれもこの段階では行わない。エフェクト注釈は関数型の表示に残すが、行の包含関係は検査しない。

## 読み込みとリンク

`resolve.load` は `shiki_syntax::link::Loader::visit` と同じ順序でファイル番号を振る。入口が 0 で、import が初めて届いたモジュールに次の番号を付ける。依存先を先に読み込む。
各ファイルは `parser.parse_syntax` と `comptime.evaluate` を通してから次の順で検査する。

1. import の重複を検査する（SHK-N002 `duplicate import alias`）。`import m.{A}` と `import m.{B}` は同じ隠し別名を共有するので重複ではない。
2. モジュール名を検査する（SHK-I002）。循環 import は SHK-I003 とする。
3. 選択 import を検査する（SHK-N002、N001、N004）。
4. 宣言と別名の衝突を、`Program::type_names`、`value_names` の順で検査する（SHK-N002 `declaration conflicts with import alias`）。
5. 本体を走査する（`link`）。

`link` は `alias::名前` と書かれた型・値・パターン・レコード名を、import 先の公開表で引く。Rust の `Scope::resolve` と同じく次の診断を出す。

- 非公開: SHK-N004 `'path.name' is private`
- 未定義: SHK-N001 `unknown {kind} 'path.name'`。見える名前の中で最も近いものを `; did you mean 'path.c'?` として付ける。

`alias::Enum.Tag` は列挙型を型として引く。1 つのファイルで複数の列挙型が同じ列挙子を宣言すると、構文解析器はその列挙子を `Enum@Tag` と改名する。
モジュール外からの `alias::Enum.Tag` は裸の `Tag` のまま届く。`resolve.value_name` は `Tag` が値でなければ `Enum@Tag` を試す（`link.rs` の `scoped` と同じ扱い）。

宣言表の項目は次のとおりである。名前は `resolve.origin` と `value_name` / `type_name` で正規の名前に直す。入口は接頭辞なし、他のモジュールは `path.` を付ける。
選択 import は隠し別名 `%path` を介して引く。

- 関数と固有メソッドの型
- フィールド
- 列挙子の引数
- 型別名
- `const` の宣言型
- 組み込みメソッド表

ほかのモジュールの `const` は、comptime が使用箇所を値に畳み込む。したがってリテラルと同じく、宣言型だけを記録し、定義位置は記録しない。

`resolve.globals` は `Globals::collect` と同じ順に宣言を検査する。どの段階も全モジュールを見てから次へ進む。

1. 構造体と列挙型の名前、続いて型別名の名前が重複しないこと（SHK-N002 `duplicate name 'S'`）
2. 構造体・列挙型・型別名の型引数が重複せず、型名を隠さないこと（SHK-N002、SHK-T002 `invalid or shadowed type parameter`）
3. 型別名の右辺。別名を通る依存をたどり、自分に戻るか 64 段を超えると SHK-T002 `cyclic or deeply nested type alias` とする。位置は再訪した別名の名前である。そのうえで右辺を型に直す。使われない `type A = Unknown` もここで SHK-N001 になる。
4. 構造体のフィールド名の重複と型
5. 列挙子の重複と引数の型。列挙子の名前は関数と同じ値の名前空間に入る。
6. 固有メソッド。同じ型のメソッドの重複は SHK-T007 `duplicate member 'm' of S` とする。フィールドと同名なら `'m' is already a field of S` とする。Stage 2 と CLI は続けて別名の付け方（`with_m`）を示す。
   - フィールドとメソッドは型ごとに 1 つの名前の表を共有する。関数型のフィールドは `x.f(1)` で直接呼べるので、同名のメソッドを許すと `x.f(1)` の対象が決まらない。どちらかを優先する規則にすると、フィールドやメソッドを追加しただけで既存の呼び出しの意味が変わる。設定を連ねる API でもこの制限を残し、`with_` を付けた名前を勧める（#1177）。凍結した Stage 0 の `types.rs` も同じ規則を持つ。
7. 関数の名前、型引数、引数の重複（SHK-N002）と型

型を直す `resolve.lower` は `Globals::lower_type` の規則に従う。

- 宣言した型と型別名は、宣言した数の型引数を取る。数が違えば、引数を直す前に SHK-T002 `wrong number of type arguments for S` とする。
- プレリュードの型（`Option`、`Result`、`Array`、`Map`、`Set`、`Iterator`、スカラー）と標準の型（`Deque`、`BinaryHeap`、`SortedMap`、`SortedSet`、`EnumSet`、`EnumMap`）も同じ文面で数を検査する。型引数のない `Option` や `Int[String]` も SHK-T002 になる。`Cell`、`Slice`、`StrView` は Rust と同じ専用の文面とする。
- どこにも宣言のない名前は、型引数の有無によらず SHK-N001 `unknown type 'Missing'` とする。
- 後の段階の型（テンソル、量、`Complex`、`Soa`、`Channel`、`Mutex`、`Atomic`）は、型引数があれば表記のまま残す。

クロージャの引数の重複と、1 つのパターン内の束縛の重複も SHK-N002 `duplicate name 'x'` とする。構造体リテラルのフィールドの重複も同じ文面にする。`let` による再束縛は従来どおり許す。

## 推論

`compiler/types.shiki` の `Ty` は `shiki_interpreter::types::Ty` のうち、この段階で現れる形を持つ。表示は Rust の `Display` と同じである。

- 型変数は `_` と表示する。
- タプルは `(A, B)` と表示する。
- 関数型は `fn(A) -> R effects { L | t }` と表示する。
- 名前の `::` は `.` に置き換えて表示する。

`Inf` は関数ごとの単一化表である。`unify` は次の順に処理する。

1. 同一の型か確かめる。
2. 変数をたどる。
3. 出現検査付きで変数を束縛する。

失敗時は、最も内側で食い違った組を SHK-T001 `expected X, found Y` として報告する。

`infer.check` は Rust と同じく、型付き表現を次の順で作る。

1. フィールド宣言を自己参照として記録する。
2. 各モジュールの関数を推論する。
3. impl のメソッドを推論する。

式の型は各推論の最後に記録する。関数の最後にまとめて解決し、型変数が残っていれば SHK-T003 `cannot infer ...; add a type annotation` とする。
Rust の次の挙動を移植した。

- 期待型の伝え方（コールバック、列挙型、リテラル、`dyn` だけに伝える）
- コンストラクタ結果の仮単一化（`adopted`）
- 引数の個数と型の診断
- `x[i] = v` と `p.f = v` の場所の連鎖。Map と Set への添字代入は SHK-T001 で `insert` を案内する。
- 二項演算の評価順。整数リテラルと `.Variant` は反対側の型を先に求める。
- `if` と `match` の分岐間で `.Variant` が型を受け取る順序
- ラベル付き `break` が外側のループに値を渡すこと
- `generator fn` の `yield`
- 位置引数の構造体 `P(a, b)`。フィールド名の位置は引数の位置とする。
- 明示的な型引数（ADR 0169）。構文解析器は `id[Int](1)` の型引数を呼び出しの先頭の子として残す。`instantiate_call` と同じく数を検査し（`id takes 1 type argument, found 2; ...`、`f has no type parameters; ...`）、書いた型でシグネチャを実体化してから値の引数と単一化する。宣言したジェネリック関数でない呼び出し先（列挙子や局所変数）は `type arguments require a declared generic function` とする。
- `b.map[String](f)` は `Apply(Index(Field))` として届く。添字が型として読めれば `explicit_method` と同じく扱う。利用者のメソッドでは、受信側の型に現れない型引数だけが書いた型を受け取る。組み込みメソッドでは、シグネチャに現れる順の型引数が受け取る。数の誤りは Rust と同じ文面にする。
- `id[String]` を呼び出さずに値として使う `generic_value`。型を記録するのは `id` の位置だけで、添字式全体には記録しない。
- `Cell.new(1)` などの組み込みの静的関数にも `adopted` を適用する。`let c: Cell[U8] = Cell.new(1)` のリテラルは `U8` になる。
- 局所変数が import の別名を隠す #252。構文解析器は局所変数を追わないため、`let geo = [1]; geo.len()` を `geo::len` の呼び出しとして出す。`link` は Rust の `link::Scope` と同じく字句スコープを追い、参照の位置で見えている局所変数（引数、それより前の `let`、囲むブロック・match の腕・`for`・クロージャ・量化子の束縛、`ensures` の `result`）だけを別名を隠す名前として扱う。`let geo = geo.hidden()` の右辺、`let geo` より前、ブロック `{ let geo = [1] }` を抜けた後の `geo.hidden()` は別名の参照として可視性と存在を検査する（SHK-N004、SHK-N001）。`infer` はその名前を局所変数のフィールドまたはメソッドとして検査する。検査に失敗し、別名のモジュールが同名の値を持つ場合は、Rust の `module_hint` と同じ注記（`the variable 'geo' shadows the module alias ...`）を付ける。

未知の名前、フィールド、メソッドの診断には `compiler/suggest.shiki` の候補を付ける。
`suggest.closest` は `shiki_syntax::suggest` と同じ順位で選ぶ。

1. 大文字小文字だけが違う名前
2. 長さの差が上限以内で、編集距離が上限以内かつ候補の長さ未満の名前
3. 3 文字以上の語頭が一致する名前

同順位なら距離、次に文字列の小さい方を選ぶ。Array と Iterator の取り違えは `missing_method` と同じ文面で `.iter()` や `.collect()` を案内する。

組み込みメソッドの型は `compiler/signatures.shiki` の表から引く。この表は `shiki_interpreter::prelude::signatures()`（`specification/edition-2026.json` の `methods`）と同じ内容である。
受信型の型引数に条件がある項目は表に出ない。たとえば順序付け可能な要素の `sorted`、`min`、`max`、`is_sorted`、入れ子の `flatten`、スカラー配列の `join` である。これらは `infer.guarded_method` が `prelude::signature` の条件どおりに補う。

## 交換形式

`check.describe` は 1 行目から次の行を出す。

- 解決した参照ごとに `def 使用位置 宣言位置`
- 型の付いた位置ごとに `type 位置 型`

それぞれ位置でソートする。位置は `ファイル:開始:終了` で、UTF-8 のバイト単位とする。
生成コードの合成位置（2³¹ 以上）は出さない。失敗時は最初の診断だけを `! コード 位置 メッセージ` の 1 行で出す。
`compiler/main.shiki` の `check` 段階は、標準入力を単一ファイルのパッケージとして同じ行を出す。

## 検証範囲と既知の差

`selfhost_check` は Rust の `shiki_syntax::load` と `shiki_interpreter::check` の結果をこの形式に直す。
Shiki 側の出力と、行の集合として完全に一致することを検査する。対象は次のとおりである。

- `compiler/main.shiki` と `compiler/ir_corpus.shiki` から届く `compiler/` の全モジュール。この ADR の新しいモジュールを含み、約 11 万行が一致する。
- 宣言、型の表記と型別名、明示的な型引数と期待型の回帰例 49 件（独立レビューの 7 項目）。
- 推論の例 8 件。シャドーイングでは `def` 行で宣言位置を固定する。ほかにジェネリクス、クロージャ、`.Variant`、タプル、配列、再帰 ADT、固有メソッド、ラベル付きループ、位置引数の構造体を含む。
- 診断の例 19 件。出現検査、型の不一致、引数、未知の名前・フィールド・メソッドと候補、添字代入、不変束縛を含む。
- 複数モジュールの例 13 件。修飾名、選択 import、private、未知の値と型、重複、別名との衝突、存在しないモジュール、局所変数による別名の隠蔽を含む。
- `examples/` と `tests/conformance/` のうち import のない 193 ファイル。
- `compiler/signatures.shiki` と `prelude::signatures()` の一致。

193 ファイルのうち 73 ファイルが一致する。残る 120 ファイルは `KNOWN_GAPS` に、必要な段階ごとに並べた。

- async とタスクのエフェクト（#496）
- 契約、精緻型、証明（#496）
- トレイト、演算子トレイト、変換、`dyn`（#496）
- 単位付きの量
- テンソル、自動微分、数値型の階層
- バイナリレイアウト
- メソッド表にないホスト API とコレクション API
- ハンドラとテンソル構文
- `?.` の省略記法、`derive` が作る関数と型引数付きの型で呼ぶ関連関数（`Box[U8].of`、`Pair[U8].default()`）、組み込みメソッドの特別な形

このうちエフェクト、トレイト、契約は #496 の範囲である。単位、テンソル、レイアウトも後の段階に残す。一覧の各ファイルは不一致のままでなければならない。後の段階で一致したら、テストが失敗するので一覧から外す。

構文解析器には、局所変数が別名を隠す #252 の規則がない。検査器が上の方法で補うが、構文解析器の出力は Rust と異なるので、`compiler/` では import した別名と同じ名前の局所変数を使わない。既知の差として、構文解析器はパターンの束縛（`for geo in xs`、match の腕の `[geo]`）による隠しを、その前の最も近い `{` が閉じるまで広げる。そのため `for` の後や別の腕の `geo.hidden()` は局所変数のメソッド呼び出しになり、Rust の SHK-N004 ではなく SHK-N001 `unknown name 'geo'` になる。

## 計測

2026-12-19 に開発機の debug ビルドで計測した。`selfhost_check` 全体は約 112 秒かかる（テストは並列に走る）。最も長いのは `compiler_modules`（Rust 側の参照を含む）である。
`shiki test compiler` は 34 件のテストを約 6 秒で終える。

## 再現

```sh
cargo build -p shiki-cli --bin shiki
./target/debug/shiki fmt --check compiler
./target/debug/shiki check compiler/main.shiki
./target/debug/shiki test compiler
printf 'fn f(x: Int) -> Int {\n  let x = x + 1\n  x\n}\n' \
  | ./target/debug/shiki run compiler/main.shiki --stdin -- check
cargo test -p shiki-cli --test selfhost_check
SHIKI_SELFHOST_REPORT=1 SHIKI_SELFHOST_FILTER=conformance/ cargo test -p shiki-cli --test selfhost_check -- repository_corpus
```
