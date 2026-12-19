# ADR 0306 — 型修飾付き関連関数、オプショナル連鎖、コレクションの型検査

対象は [#525](https://github.com/ks250206/shiki-lang/issues/525)（Epic #523、6.2）。ADR 0294・0295 の差分検査を継続する。

## 決定

- `Box[U8].of(200)` の角括弧を、同名の局所変数がない場合に型引数として解釈する。関連関数の参照先はメンバー名の位置に記録する。型修飾部を値として評価しない。導出した `Default` とトレイトの既定本体では生成された宣言とソース上の位置を区別する。
- `p?.field` と `p?.method()` は戻り値型と `??` の文脈によって伝播と連鎖を区別する。連鎖では既に Option の結果を二重に包まず、途中の `?` に型を記録しない。伝播では取り出した型を記録する。
- 標準メソッド表は Rust の `prelude::signatures()` と同じ内容・順序を維持する。ビューの検索パターン、ヒープ、Map・Set の構築、ロック、GC など、Rust が表の外で扱う規則は推論器側で扱う。配列とイテレータを返す `flat_map` の両方を検査する。動的トレイトへの変換ではビルダーの先頭まで期待型を伝える。
- `collect()` の基本結果は配列で、文脈により `Option[Array[T]]` や `Result[Array[T], E]` を選ぶ。基準コミット 1ca34c67 の Rust 版は Set・Map への直接の `collect()`、`collect[Array[Int]]()`、`Map[Int, String].new()` を拒否する。これらの診断も差分テストに含める。型注釈付きの `Map.new()`、`Map.from`、`Set.from` が使える。

## Core の範囲

明示的な型引数を実行時の引数から除外し、単相化の型を指定する。入れ子の型は内側から登録する。`selfhost_lower` は明示的な関数呼び出し、非ジェネリックな関連関数、Option を返す関数での `p?.n` の伝播について Core ダンプと CoreVm の結果を比較する。Rust の Core 変換が拒否するジェネリックな固有 impl（`generic inherent impl`）と連鎖・合体の書き換え（`rewrite`）は別のテストで境界を確認する。

## 差分検査

`SHIKI_SELFHOST_REPORT=1 cargo test --release --locked -p shiki-cli --test selfhost_check repository_corpus -- --nocapture` で import のない 193 件を比較した。宣言参照、型、診断の一致は 144 件から 157 件に増え、`KNOWN_GAPS` は 49 件から 36 件に減った。残る項目も差分があることをテストで検査する。

今回調べた 17 件のうち 13 件が一致した。残る 4 件について、最初の差分は次のとおり。

| プログラム | 最初の差分 | 後続作業 |
| --- | --- | --- |
| examples/exchange.shiki | Csv.decode | #526 バイナリレイアウト・コーデック・SoA |
| examples/type_system.shiki | Tensor.matmul | #527 テンソル・自動微分・単位 |
| tests/conformance/collection-numeric-additions.shiki | Quantity[F64, Meter] | #527 |
| tests/conformance/language-fixes.shiki | Quantity[F64, Meter] | #527 |

最初の診断で検査が止まるため、それ以降の式の一致は未確認。個別の Rust 側の記録は `PROBE="$PWD/examples/type_system.shiki" cargo test --release -p shiki-cli --test selfhost_check probe -- --nocapture` で取得できる。

Phase 6.2 で ADR 0308 と統合した結果、リポジトリ内の import のない全 193 件が Rust 版と一致した（193/193、`KNOWN_GAPS = 0`）。
