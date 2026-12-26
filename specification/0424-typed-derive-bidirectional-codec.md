# ADR 0424 — 外部ライブラリの双方向コーデックに使える型付き derive

- **状態** 採択
- **日付** 2026-12-26
- **対象** [#798](https://github.com/ks250206/shiki-lang/issues/798)
- **拡張元** [ADR 0400](0400-typed-derive-templates.md)

## 最小再現

#793 を含む #794 の基点で、別パッケージ `wire` の `src/lib.shiki` に次の定義を置き、
利用側の `shiki.toml` からパス依存として取り込んだ。

```text
module lib
pub trait Wire {
  fn enc(self: Self) -> Int
  fn dec(n: Int) -> Self
}
fn read[A](n: A) -> A { n }
pub derive Wire for T {
  fn enc(self: T) -> Int { comptime for f in T.fields { let y = f.get(self) }; self.n }
  fn dec(n: Int) -> T { construct(comptime for f in T.fields { n }) }
}
```

```text
import wire.{Wire}
@derive(Wire)
struct S { n: Int }
fn main() {}
```

このままなら `shiki check --no-cache src/main.shiki` は成功した。
型付きの読み取りと構造体の組み立ては既に可能だった。以下は一つずつ置き換えたときの結果。
列挙型の検査では `enc` の本体を `0` または表中の式にした。

| 変更 | 拡張前の結果 |
| --- | --- |
| 構築式の `n` を `read[f.Type](n)` にする | SHK-N001 `unknown type 'f.Type'`。既存の `f.type` は文字列 |
| 同じ位置で `Ok(n)?` を使う | SHK-T007 `unsupported derive expression; only pure method expressions and comptime for are allowed`。伝播先の型検査より前に拒否 |
| フィールドに `@cbor(rename = "id")` | SHK-P001 `expected @arg, @csv, @json or @serde` |
| バリアントに `@cbor(rename = "E")` | SHK-P001 `expected @serde`。既存の `attributes` はソース表記のみ |
| `enum S { P(Int), End }` に同じ `construct` | SHK-T007 `cannot derive Default: the first variant 'P' carries a payload; declare a unit variant first or implement Default` |
| `enum S { End, P(Int) }` の `T.variants`、`v.fields` の二重反復で `f.value` | SHK-T007 `unknown field metadata 'value'` |
| `match_variants(self, comptime for v in T.variants { 0 })` | SHK-N001 `unknown name 'match_variants'` |
| `T.variants` の反復で `construct(comptime for f in v.fields { n })` | SHK-T007 `expected comptime for over T.fields, T.variants or variant.fields` |

## 属性の宣言と指定

```text
pub derive CborCodec for T: CborCodec attributes(field rename: String = "", variant rename: String = "") {
  // トレイトのメソッド
}

@derive(CborCodec)
struct User { @attr(CborCodec, rename = "id") number: Int }

@derive(CborCodec)
enum Event {
  Idle,
  @attr(CborCodec, rename = "p") Pair(Int, User),
  Named { @attr(CborCodec, rename = "x") value: Option[Int] },
}
```

- 任意の `attributes(...)` 節を型パラメーターと制約の後に置く。各項目は
  `field` または `variant`、キー、型、必須の既定リテラルから成る。型は `String`、`Int`、`Bool`。
  文字列のエスケープや負の整数は通常の字句解析器が解釈する。関数呼び出しや計算式は許さない。
- 名前付きフィールド（バリアント内も含む）またはバリアントに `@attr(トレイト名, キー = リテラル, ...)` を置く。
  トレイト名には同じ型の `@derive` と同じ表記を使う。例えば `@derive(w.CborCodec)` なら
  `@attr(w.CborCodec, rename = "id")` と書く。テンプレートの公開範囲と選択規則は ADR 0400 に従う。
  標準 derive は対象外。位置引数の要素には属性を書く構文を追加しない。
- キーの名前空間はテンプレートと配置ごとに独立する。宣言の重複、同じメンバーでの重複（複数の
  `@attr` に分けた場合も含む）、未知のキー、配置違い、型違いは使用の有無を問わず検査する。
  構文と既定値の誤りには SHK-P001、解決後の照合には SHK-T007 を使い、問題のキー、値または属性名を指す。
- `f.attr.rename`、`v.attr.rename` は指定値または宣言した既定値の型付きリテラルに展開する。
  属性のトークンを構文解析時に値と位置に変換し、ソースの切り出しや再解析は行わない。
  従来の `f.attributes`、`v.attributes` と `@serde` の意味は保つ。

## 式の展開

`by_shape(構造体用の式, 列挙型用の式)` は宣言の種類で選んだ一方だけを展開する。
定義側に `by_shape` という関数やローカル変数があれば通常の呼び出しを優先する。普通の `if` は両方を型検査する。例えば構造体の復号では次の式を使う。

```text
Ok(construct(comptime for f in T.fields {
  read[f.Type](fields, key(f.name, f.attr.rename))?
}))
```

`f.get(self)` は従来通り型付きの読み取り。型の位置の `f.Type` は適用側の型構文木そのものを使い、
型変数、別名、入れ子の型引数を保つ。例えばライブラリの `read[A: CborCodec]` が `A.from_cbor(...)`
を呼ぶことで、通常の境界検査と特殊化を利用できる。`?` は生成したメソッド内で通常のエラー伝播を行う。
`construct` は宣言順に各式を一度ずつ評価する。不変条件と newtype の検査を迂回する構築は禁止のまま。

```text
match_variants(self, comptime for v in T.variants {
  let mut payload = writer()
  comptime for f in v.fields {
    payload = put(payload, key(f.name, f.attr.rename), encode(f.value)?)?
  }
  Ok(put(writer(), key(v.name, v.attr.rename), payload.data)?.data)
})
```

列挙型の `match_variants` は対象を一度評価し、各バリアントにつき一つの分岐を持つ通常の
`match` を生成する。空の列挙型は診断する。束縛名にはソースから書けない接頭辞と対象式の
アリーナ位置を使う。該当分岐の `v.fields` 内でのみ `f.value` が束縛済みの値を読む。
パターンと構築式では、プレリュードと衝突する `Ok`、`Err`、`Some`、`None` だけを対象の列挙型名で修飾する。
それ以外のタグは Stage 0 と同じ表記を保つ。例えば `Choice.None` は導出先の値であり、
外部テンプレートが使う `None`、`Some`、`Ok`、`Err` は定義側の宣言またはプレリュードに従う。
単位バリアントは 0 要素、位置引数は `"0"` からの連番、名前付き引数は内部レコードの各フィールドになる。

```text
comptime for v in T.variants {
  let tag = key(v.name, v.attr.rename)
  if fields.contains_key(tag) {
    let payload = entries(fields.get(tag).unwrap())?
    return Ok(construct(comptime for f in v.fields {
      read[f.Type](payload, key(f.name, f.attr.rename))?
    }))
  }
}
Err("unknown tag")
```

復号時のタグの比較とエラー方針はライブラリが記述する。`construct` の反復元を `v.fields` にすると
そのバリアントを構築する。単位の場合は値、位置引数ならコンストラクター呼び出し、名前付きなら
内部レコードを作って渡す。従来の `T.fields` を使った列挙型の `Default` は変更しない。

## 制限と検証

展開は型宣言とトレイトの組ごとに 1 回。ライブラリのヘルパーは定義側、対象の型とバリアントは適用側で解決する。
純粋な非総称メソッドだけを生成し、任意のコードを展開中に実行しない。生成したパターンと構築式も
16,384 ノード、深さ 48、モジュールの合成位置 65,536 個という既存の上限に含める。
テンプレートのソース全体を含む既存の依存ハッシュを利用する。ランタイムのリフレクションや ABI の追加はない。

[外部ライブラリ](../crates/shiki-cli/tests/derive_cbor/lib.shiki) と
[利用側](../crates/shiki-cli/tests/derive_cbor/main.shiki) で確定長の CBOR の一部を検証する。
整数、ASCII キーのバイト数、配列とマップの要素数は 0〜23。列挙型はタグからペイロードのマップへの
1 項目のマップ。ライブラリは符号化と復号の両方で、改名後のフィールド名とタグの重複を拒否する。
タグは分岐を選ぶ前に全件検査する。`None` は null のため入れ子の `Some(None)` と区別できない。完全な CBOR 実装は対象外。
[統合テスト](../crates/shiki-cli/tests/selfhost_phase17_derive_templates.rs) は Native と WASI で
既知のバイト列、往復、欠落・型違い・未知タグ、JSON の別名を検査する。さらに外部総称関数、
`show --impls` の由来、テンプレート本体編集後のキャッシュ有無による診断の一致も確認する。
