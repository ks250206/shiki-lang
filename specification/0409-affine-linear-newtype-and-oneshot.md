# ADR 0409 — `affine newtype` / `linear newtype` 構文と標準ワンショット型 `Oneshot[T]` / `MustConsume[T]`

- **状態** 採択
- **日付** 2026-12-26
- **対象** [#761](https://github.com/ks250206/shiki-lang/issues/761)（依存 [ADR 0401](0401-affine-invariant-local-borrow-result-lint.md) / #727、[ADR 0405](0405-linear-types-and-non-escaping-use-borrow.md) / #728、[ADR 0389](0389-requires-stage2-routing-and-diagnostics.md) / #718）。Stage 2 コンパイラ（`compiler/parser.shiki`、`compiler/derive.shiki`、`compiler/resolve.shiki`、`compiler/infer.shiki`、`compiler/moves.shiki`、`compiler/lower.shiki`、`compiler/format.shiki`、`compiler/stage2_req.shiki`、`compiler/cli.shiki`）と Rust 側（`crates/shiki-cli/src/stage2_detect.rs`、`crates/shiki-cli/src/development.rs`、`crates/shiki-cli/src/main.rs`）。

## 背景

[ADR 0401](0401-affine-invariant-local-borrow-result-lint.md) および [ADR 0405](0405-linear-types-and-non-escaping-use-borrow.md) により、`affine`・`linear` の構造体と列挙型が実用化された。しかし次の 2 つの場面で冗長なボイラープレートが残っていた。

1. **1 行で書ける検証付き単一消費ラッパの欠如**: 通常の `newtype` では `pub newtype Name = String where self.len() > 0` のように 1 行で `try_from` と `.value()` を自動生成できるが、Stage 2 パーサ（`compiler/parser.shiki`）が `affine` / `linear` 修飾を `struct` / `enum` のみに制限し、`derive.wrapper` もジェネリクスを扱えなかった。
2. **局所的な 1 回限り消費ラッパの不在**: 関数内やモジュール内で任意の値（`String`・`Int`・ハンドル等）を一時的に 1 回限り消費（`affine`）または厳密 1 回消費（`linear`）として扱いたい場面で、都度専用の `affine struct` / `linear struct` を定義する必要があった。

## 決定

Runtime ABI v3（`sizeof(Header) == 80`）、Slot ABI v3、Provider ABI v1、Host Provider ABI v2、および Stage 0 凍結ファイル（`specification/stage0-seed.json` の 33 ファイル）は一切変更しない。すべて Stage 2 専用の構文・静的検査および Stage 2 標準モジュールとして提供する。

### 1. `affine newtype` / `linear newtype` 構文

`affine` および `linear` 修飾を `newtype` 宣言に対しても受理する（`pub` / `pub(pkg)` 可視性、ジェネリクス `[T]` およびトレイト境界、任意で `where self ...` 述語と併用可能）。

```shiki
pub affine newtype Nonce = String where self.len() > 0
pub linear newtype Token[T] = T
```

- **コンストラクタ生成と可視性・検証規則**:
  - `where` なしの場合、宣言と同じ可視性を持つコンストラクタ関数 `Nonce(v)`（ジェネリクス・境界を含む）を自動生成する。
  - `where` ありの場合、宣言と同じ可視性を持つ検証付きコンストラクタ `Nonce.try_from(v) -> Result[Nonce, String]` のみを自動生成し、`Nonce(v)` による検証迂回を禁止する。`where` 述語は純粋式（`SHK-E001`）かつコピー可能な `self` の観測に限定され、非コピー値へのアクセスは `SHK-T013` で拒否する。ジェネリックな refined newtype の `where` 述語が `self` を参照する場合、基底型に現れる型引数を `moves.Rules.reused` に登録し、コピー可能な型引数のみ許可する。
  - 通常の `affine` / `linear` 構造体と同じく、定義モジュール外からの直接レコード構築は `SHK-N004` で禁止され、非公開コンストラクタ・非公開 `try_from` へのモジュール外アクセスも `SHK-N004` で禁止される。
  - `@derive(...)` はコピー不能型のため `SHK-T007` で拒否する。
- **所有権・消費規則と `.value(self)` / パターン分解**:
  - 生成される型は内部的に単一フィールド `@inner` を持つ `affine`（または `linear`）構造体として扱われ、既存の `affine` / `linear` の所有権規則（再使用 `SHK-T013`、`linear` 未消費破棄・部分経路消費の検出、`defer` / `errdefer`、`local` 非移動借用、`local once` コールバック契約）をそのまま継承する。
  - 自動生成される `.value(self) -> Base` はレシーバ `self` を所有権移動（消費）して基底値を取り出す。`linear newtype` に対しても `.value()` は `self` の終端消費として受理され、2 回目の使用は `SHK-T013` で拒否される。
  - 同じ基底型を持つ異なる `affine newtype` / `linear newtype` 同士（および基底型自体）は名目的に区別され、代入・引数渡しで取り違えられない（`SHK-T001`）。
  - パターン分解 `let Nonce(s) = n` や `match o { Oneshot(v) => v }` も Stage 2 で同一モジュール・モジュール跨ぎの双方でサポートし、所有権移動（`linear` 値の終端消費）として検査する。
  - `local` 非移動借用（[ADR 0401](0401-affine-invariant-local-borrow-result-lint.md)）と整合し、`local n: Nonce` / `local self: Self` への借用渡しは `n` を消費せず複数回観測・再借用転送でき、借用中からの `.value()` 呼び出し・move・脱出・同一呼び出し競合は `SHK-T013` / `SHK-T016` で拒否する。
- **ジェネリックコンストラクタの非コピー型引数対応**:
  - `where` なし（または `self` を観測しない）のジェネリック `affine newtype` / `linear newtype` コンストラクタは、`moves.Rules.reused` に属さない型引数に対して非コピー（`affine` / `linear`）型を受け入れられる。これにより `Oneshot(handle)` や `Token(tx)` のように既存のハンドルをそのまま包める。`linear` 値を包んだ `Oneshot[Tx]` は推移的線形性（[ADR 0405](0405-linear-types-and-non-escaping-use-borrow.md)）により自動的に `linear` として追跡される。

### 2. 標準ワンショット型 `Oneshot[T]` と `MustConsume[T]`

Stage 2 の組み込み標準モジュール `std.oneshot` に以下の 2 型を定義し、Stage 2 プレリュードとしても暗黙インポート可能にする（明示的に `import std.oneshot` / `import std.oneshot.{Oneshot, MustConsume}` と書くこともできる。ユーザー側で同名宣言・同名インポートがある場合は暗黙インポートを自動で抑止し、既存コードと衝突しない）。

```shiki
module std.oneshot

pub affine newtype Oneshot[T] = T

impl[T] Oneshot[T] {
  pub fn take(self) -> T { self.value() }
  pub fn into_inner(self) -> T { self.value() }
  pub fn map[U](self, f: fn(T) -> U) -> Oneshot[U] { Oneshot(f(self.value())) }
}

pub linear newtype MustConsume[T] = T

impl[T] MustConsume[T] {
  pub fn take(self) -> T { self.value() }
  pub fn into_inner(self) -> T { self.value() }
  pub fn map[U](self, f: fn(T) -> U) -> MustConsume[U] { MustConsume(f(self.value())) }
}
```

- **`Oneshot[T]`（`affine`）**:
  - `Oneshot(v)` で構築し、`.take()` / `.into_inner()` / `.value()` / パターン分解 `let Oneshot(v) = o` のいずれかで 1 回だけ消費して中身を取り出す。2 回目の使用は `SHK-T013` となる。使わずに破棄することは許される。
  - `.map(f)` は `self` を消費して純粋関数 `f: fn(T) -> U` で中身を変換し、新しい `Oneshot[U]` を返す（`U` はメソッド固有の型引数のためコピー可能な型を必要とする。非コピー型へ変換したい場合は `.take()` で取り出して新しいラッパを構築する）。
- **`MustConsume[T]`（`linear`）の採用と命名根拠**:
  - `#761` で検討事項となっていた `linear` 版ラッパについては、使い忘れ禁止（コミット・ACK・ワンタイムトークンの必須消費）の需要が明確であり、同じ `std.oneshot` モジュールに最小限の対称 API（`MustConsume(v)`、`take`、`into_inner`、`value`、`map`；`.map(f)` は同様に純粋関数 `f: fn(T) -> U` とコピー可能な戻り値型 `U` を要求）として同梱することが最も簡潔で有用と判断した。
  - `Oneshot[T]` のみを使用し `MustConsume[T]` を参照しないプログラムでは、`moves.Rules.strict`（[ADR 0405](0405-linear-types-and-non-escaping-use-borrow.md) の `defer`/`errdefer` 内 `return`/`?` 禁止）は有効化しない。
  - 名称を `Linear[T]` ではなく **`MustConsume[T]`** とした理由: Shiki には既に線形代数組み込み名前空間 **`Linear`**（`Linear.eig`、`Linear.svd`、`Linear.solve` 等、`compiler/parser.shiki` の `builtin_owner` および `std.linalg` / `std.sparse` / `std.pde` で広く使用）および `TempScale.Linear` / `FillPaint.Linear` が存在する。`Linear[T]` をプレリュードへ導入すると既存の線形代数 API と名前衝突するため、ゼロ衝突かつ意図が明確な `MustConsume[T]` を採用した。

### 3. Stage 2 ルーティングと Stage 0 凍結維持

- Stage A（`crates/shiki-cli/src/stage2_detect.rs`）および Stage B（`compiler/stage2_req.shiki`）の双方で以下を `requires_stage2` として検出し、`--pipeline auto` では Stage 2 へルーティング、Stage 0 のみビルドでは `SHK-B002` で fail-closed とする。
  - `affine newtype` → `affine newtype declaration`
  - `linear newtype` → `linear type declaration`（既存の `linear` 検出規則に統合）
  - `std.oneshot` のインポート、またはローカル定義でシャドウされていない `Oneshot` / `MustConsume` 識別子の使用 → `standard one-shot wrapper`
- `collect_affine_names_tokens`（Stage A）および `handle_types`（Stage B）に `newtype` を含め、`affine newtype` / `linear newtype` を含むモジュール跨ぎの `local` 借用やコールバック借用も一貫して検出する。
- `crates/shiki-cli/src/development.rs` の `stage2_lint_supported_reason` に上記理由を追加し、`shiki lint` も Stage 2 で処理できるようにする。
- Stage 0 の 33 凍結ファイル（`crates/shiki-syntax/src/link.rs`・`crates/shiki-syntax/src/format.rs` 等を含む）には一切変更を加えず、`resolve.ONESHOT_SOURCE` を `compiler/resolve.shiki` と `compiler/cli.shiki` から供給する（`std.sync_events` と同じパターン）。なお、Stage 2 フォーマッタ（`compiler/format.shiki`）では `where (a && b)` および `where -self > 0` の空白整形を改善しており、凍結された Stage 0 フォーマッタには反映していない。

## 検討した代替案

- **`Linear[T]` という名称にする**: 組み込み名前空間 `Linear.*`（`Linear.solve` 等）と衝突するため却下し、`MustConsume[T]` を採用した。
- **`std/oneshot.shiki` を `crates/shiki-syntax/src/link.rs` に登録する**: `link.rs` は `specification/stage0-seed.json` の凍結対象（33 ファイル）であり変更禁止のため不採用。`std.sync_events` と同じく Stage 2 コンパイラ内蔵の `std.oneshot`（明示インポート・プレリュード併用）とした。
- **`Oneshot[T]` の `map` を `local once f: fn(T) -> U` にする**: `compiler/local.shiki` はジェネリック型引数 `U` を `may_borrow = true` として保守的に扱うため、`local` クロージャの戻り値 `U` を `Oneshot[U]` に包んで返却すると `SHK-T016` となる。標準の `f: fn(T) -> U` とすることで、`Oneshot[U]` への変換を汎用的に利用できるようにした。

## 検証

- 型検査（正例・`SHK-T013` 二重使用・`where` 失敗・`where` 内非コピー拒否・`linear newtype` 未消費破棄と `defer`/`errdefer`・可視性とモジュール跨ぎ構築制限・名目型の区別・`local` 非移動借用と借用中 `.value()` 拒否・`Oneshot[T]` / `MustConsume[T]` の構築/`take`/`into_inner`/`value`/`map`/パターン分解・Stage 0 `SHK-B002`）および 5 ターゲット実行一致（Interpreter / Native / WASI / WasmGC / JS）を `crates/shiki-cli/tests/selfhost_phase17_newtype_oneshot.rs` で検証する。
- 単体テスト: `crates/shiki-cli/src/stage2_detect.rs`、`compiler/stage2_req.shiki`、`compiler/format.shiki`、`compiler/check.shiki`。
- Stage 0 凍結検査（33/33）と仕様リンク検査。
