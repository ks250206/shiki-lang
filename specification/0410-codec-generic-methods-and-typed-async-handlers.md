# ADR 0410 — Codec 制約付きメソッドと型付き非同期ハンドラー

採用。Issue #783。対象は Stage 2 の型検査、Core インタープリターと Native AOT。

## 動機

ルーターは異なる型のリクエストを同じ配列に保持する。各経路の登録時に入力の型と関数の引数を照合し、受信時にその型で本文を復号したい。型ごとにラッパーを宣言したり、ハンドラー内で動的な値をキャストしたりする必要はない。

~~~shiki
struct Context { body: String }
impl Context {
  fn json_body[T: Codec](self: Self) -> Result[T, String] {
    Json.decode(self.body)
  }
}
~~~

## 決定

- [ADR 0204](0204-codec-bound.md) の構造的な制約を固有メソッドとトレイトのメソッドに適用する。明示または推論した型を呼び出し位置で検査する。変換できない型は `SHK-T007`。JSON・TOML・YAML の変換規則は変えない。
- `impl[T: Codec, H: JsonHandler[T]] Handler for Adapter[T, H]` のように、別の型引数を参照する制約を許す。[ADR 0393](0393-trait-orthogonalization.md) の実装選択で引数も照合する。impl の制約内の関連型等式は対象外。
- [ADR 0199](0199-async-closures-and-nested-async-functions.md) の引数位置に加え、構造体のフィールドに `async fn(T) -> R effects { Async }` を書ける。保存するのは関数値で、未開始のタスクは保存しない。名前付き関数も値を取り込む非同期クロージャーも、既存の関数値の表現を使う。取り込みの Send 検査は作成時に行い、同期クロージャーや Cell の取り込みを拒否する。格納しただけで構造体に Sync を与えない。効果は型の一部で、呼び出しには `await` などが必要。関数の結果型の文法は変えない。

## 実行

`app.post_json[Input]("/users", create_user)` は引数を `async fn(Input) -> String effects { Async }` と照合し、共通の `Callback[Input]` と `Adapter` を作る。実装の制約を満たした後で `dyn Handler` に変換する。復号に失敗したらコールバックを実行しない。[実行例](../crates/shiki-cli/tests/typed_handlers/router.shiki) は同じパスの POST・PUT・PATCH にそれぞれ異なる型を登録する。これらの型とメソッドはアプリケーションが定義する。

メソッド内の変換では、通常の単相化キューを使って到達可能な呼び出しのモジュール、操作、具体型を収集する。調査用の本体は破棄する。既存の静的コーデック生成器で関数を作って再検査し、最終的な Core では直接呼び出す。DTO を定義したモジュールで型を表記できる場合は、そこに変換関数を生成する。ルーターからアプリケーションをインポートする必要はなく、非公開フィールドも扱える。トレイトの既定メソッドも対象にする。通常実行の起点は main、テストの起点は選択されたテスト関数で、Native のベンチマークとも生成処理を共有する。実行時の型探索や ABI の変更はない。

Core VM の `std.wire` は Unicode に加えて `formats` のパケットを扱う。TOML・YAML の制限やスキーマの解釈は Native と同じ実装を使う。未対応のドメインを含むプログラムは実行前に拒否する。

非総称トレイトの非同期メソッドを動的に呼べるのは、実装が中断用フレームを必要としない場合に限る。関数値の呼び出しには既存のタスク実行経路がある。一方、動的メソッドのスロットは実装ごとに異なるフレームやポーリング関数を返せない。フレームを要する実装や総称トレイトの非同期スロットは引き続き `SHK-B001` とする。新しいスケジューラーやスロットの変更は導入しない。

`T: Codec` メソッドの実行対象は Core VM・Native AOT・JS。WASI・WasmGC で未対応の変換が残る場合は `SHK-B001` で拒否する。Core VM の `shiki run` は格納したコールバック内でも `Task.sleep` などの中断操作を実行できない。中断には Native のタスク実行系を使う。

取り込みの検査は、作成した関数値のスレッド間転送を保証しない。`async fn` フィールドを含む構造体は保守的に Send・Sync の対象外とする。`dyn Handler + Send` への変換や Channel での送信はできない。列挙型のレコード形式のバリアントにはこのフィールド構文を許可しない。既定メソッドや適用可能な包括実装とフィールドの同名定義は `SHK-T007` とする。

## JavaScript

`--target js` は、Stage 2 を必須とするパッケージを Rust の JS バックエンドへ引き渡せない（[ADR 0389](0389-requires-stage2-routing-and-diagnostics.md)）。このため、そのパッケージに限り Stage 2 が次の処理まで行う。Stage 2 を必須としないパッケージの経路と出力は変えない。

- `main` とエントリモジュールの具象の `pub fn` から到達する Codec の実体を集め、Native と同じ生成器で変換関数を作る。ライブラリの実装は WasmGC と共通で、TOML・YAML の文書処理は JS のホスト実装を使う。
- 公開関数の引数と戻り値に現れる構造体・列挙型・固定幅整数の変換表を出力する。`where` 付きの `newtype` と `invariant` 付きの構造体は、JavaScript から渡された値も検査する。非公開フィールドを持つ構造体と、`Map`・`Set` を含む公開シグネチャは `SHK-B001` とする。関数の内部では `Map`・`Set` を使える。変換表のキーはモジュールのパスを含むので、別のモジュールの同名の型は混ざらない。名前付きフィールドを持つ列挙子（[ADR 0120](0120-record-variants-and-nested-functions.md)）は Core では各フィールドを直接持つため、変換表にフィールド名を添え、Rust 側と同じ `{ tag, value: { x, y } }` の形で受け渡す。
- 生成した変換関数を挿入しても、実行時エラー・スタックトレース・ソースマップは元のソースの位置を指す。

`--bindings typescript` は Rust 側だけが生成できるため、Stage 2 を必須とするパッケージでは引き続き使えない。

## ルーティングと試験

[ADR 0389](0389-requires-stage2-routing-and-diagnostics.md) の両段階でメソッドの Codec 制約、型引数付きの impl 制約、非同期コールバックのフィールドを検出する。Stage 0 単独なら `SHK-B002`。トップレベルの総称関数と既存のコールバック引数の経路は変えない。[統合試験](../crates/shiki-cli/tests/selfhost_typed_handlers.rs) は実行結果、型の不一致、効果、取り込み、Stage 0 の拒否を確認する。
