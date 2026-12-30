# ADR 0401 — `affine + invariant` 併用、直接同期 `local` 非移動借用、および Stage 2 発出 `Result` 破棄 lint（`SHK-W011`）

- **状態** 採択
- **日付** 2026-12-26
- **対象** [#727](https://github.com/ks250206/shiki-lang/issues/727)（親 Epic #717、依存 [ADR 0389](0389-requires-stage2-routing-and-diagnostics.md) / #718、関連 [ADR 0390](0390-stage2-versioned-query-api-and-bundle-effects.md) / #732、後続 #733）。Stage 2 コンパイラ（`compiler/parser.shiki`、`compiler/moves.shiki`、`compiler/local.shiki`、`compiler/arguments.shiki`、`compiler/infer.shiki`、`compiler/query.shiki`、`compiler/verify.shiki`、`compiler/ir.shiki`、`compiler/dump.shiki`、`compiler/core_bin.shiki`、`compiler/core_json.shiki`、`compiler/shapes.shiki`、`compiler/lower.shiki`、`compiler/wasmgc.shiki`、`compiler/stage2_req.shiki`）と Rust 側（`crates/shiki-interpreter/src/ir/`、`crates/shiki-cli/src/stage2_detect.rs`、`crates/shiki-cli/src/development.rs`、`crates/shiki-cli/src/package/manifest.rs`、`crates/shiki-cli/src/frontend.rs`、`crates/shiki-cli/src/main.rs`）。

## 背景

`affine` リソースを実務で扱う際、次の 3 点が主要な障壁となっていた。

1. **`affine struct` と `invariant` の併用不可・実装ズレ**: Stage 0 の凍結済み Rust パーサー（`crates/shiki-syntax/src/parser.rs`）は `affine struct` の `invariant` 宣言を構文エラーとして拒否していた一方、Stage 2 の `compiler/parser.shiki` はすでに受理して `T@try_from` を生成していた。述語の純粋性・コピー可能フィールド限定の検査や `try_from` 失敗時の所有権規則も明文化されていなかった。
2. **`local` 引数への `affine` 値渡しによる強制 move**: 読み取り専用にリソースを観測する関数（例: `fn inspect(local h: Session) -> Int`）を呼び出すだけで、呼び出し側の `h` が消費済み（move）となり、後続の観測や最終消費（`consume(h)`）が書けなかった。また `compiler/local.shiki` および Core 検証器 `compiler/verify.shiki` の `may_borrow` は view・関数・`dyn` 等のみを追跡し、`affine struct Session { id: Int }` のようなアフィン構造体を追跡していなかった。
3. **`Result` 戻り値の無言破棄**: [ADR 0122](0122-discarded-values.md) の `SHK-T015` は副作用のない組み込み式のみを対象とし、エフェクト付き呼び出し（例: `Fs.write_text(...)`）やユーザー定義関数の `Result` 戻り値を文として黙って捨てても警告されなかった。

## 決定

Runtime ABI v3（`sizeof(Header) == 80`）、Slot ABI v3、Provider ABI v1、Host Provider ABI v2、および Stage 0 凍結ファイル（`specification/stage0-seed.json` の 33 ファイル）は一切変更しない。

### 1. `affine + invariant` の正式サポート

- **Stage 2 での正式受理と Stage 0 の fail-closed**:
  - 凍結済み Rust `parser.rs` は変更せず、Stage 2 を正規フロントエンドとして `affine struct` の `invariant` 宣言をサポートする。
  - Stage A（`crates/shiki-cli/src/stage2_detect.rs`）と Stage B（`compiler/stage2_req.shiki`）の双方が `affine struct ... { ... invariant ... }` を `requires_stage2`（理由: `affine struct with invariant`）として検出し、Stage 0 のみビルドでは `SHK-B002` で fail-closed とする。
- **不変条件述語の制約**:
  - 生成される `T@try_from` の効果行は空（純粋）であり、述語内のエフェクト呼び出しは `SHK-E001`、ghost 式（`forall` / `exists`）は `SHK-T005` で拒否する。
  - `compiler/moves.shiki` は `affine struct` の `T@try_from` の述語を `in_invariant: true` で検査し、アフィン（非コピー）フィールドの消費・借用・参照をすべて `SHK-T013` で拒否する（コピー可能フィールドの純粋観測のみ許可）。
  - 総称 `affine struct S[T]` で `invariant` がフィールド `x` を参照する場合、`x` に現れる型引数 `T` を `moves.Rules.reused` に登録し、コピー可能な型引数のみ許可する。
- **`try_from` 成功・失敗時の所有権規則**:
  - `T.try_from(f1, f2, ...)` は各フィールド引数を**所有権移動（move）**で受け取る。
  - **成功時（`Ok(v)`）**: 移動された各フィールドの所有権は構築されたアフィン値 `v` へ移る。
  - **失敗時（`Err(msg)`）**: 呼び出し時点で引数として渡されたアフィン値はすでに `try_from` へ移動・消費されており、呼び出し元の `Err` 分岐でも元の変数は再利用できない（`SHK-T013`）。移動された入力は `try_from` が `Err` を返す際に解放・破棄される。
  - 直接リテラル `T { ... }` および更新構文 `T { f: v, ..s }` も従来どおり定数時の静的検査（`SHK-T012`）および実行時検査（偽なら `SHK-R004` トラップ）を経由し、フィールド直接代入 `s.f = v` は `SHK-T012` で拒否する。定義モジュール外からの直接構築は `SHK-N004` で拒否し、公開型の構築は `pub` な `T.try_from` を経由する。

### 2. 直接同期 `local` 非移動借用

- **適用範囲（初期範囲は厳格限定）**:
  - 直接呼び出し（名前解決済みの関数、固有メソッド、トレイト実装の具体メソッド、`local self: Self`、関連関数）、かつ同期（非 `async`）・非 `extern "C"`・非 `@generator` の呼び出しに限り、`local` 引数へのアフィン変数渡しを**移動しない読み取り専用借用**として扱う。
  - 呼び出し後、呼び出し元は元のアフィン値の所有権を保持したまま再度 `local` 借用でき、最終的に非 `local` 関数へ渡して消費（move）できる。
  - **`async`・`extern "C"`・`@generator`・`dyn` の除外**:
    - `async fn`・`extern "C"`・`@generator` の `local` 引数は従来どおり `SHK-T016` で拒否する。
    - トレイトオブジェクト（`dyn Trait`）経由のメソッド呼び出しでアフィン値を `local` 引数へ渡す操作は `moves.shiki`（`SHK-T013`）および `local.shiki`（`SHK-T016`）の双方で明示的に拒否する。
    - クロージャ・関数値（`Apply`）・エフェクト操作（`Perform`）・`defer` 内の借用も非移動借用の対象外とする。
  - Stage A（`stage2_detect.rs`）および Stage B（`stage2_req.shiki`）は単一モジュールおよびモジュール跨ぎの `local` アフィン借用を `requires_stage2`（理由: `local affine borrow`）として検出し、Stage 0 のみビルドでは `SHK-B002` で fail-closed とする。
- **借用安全不変条件（`moves.shiki`・`local.shiki`・`verify.shiki` の三層保証）**:
  - **`moves.shiki`（`SHK-T013`）**:
    - 借用された `local` アフィン引数（`s.borrowed`）に対して、コピー可能フィールドの読み取り（`h.id`）と別の直接同期 `local` 引数への再借用転送のみを許可する。
    - 借用引数からの move（`let x = h`・タプル/列挙/レコードへの格納・返却・非 `local` 関数への転送）、アフィン（非コピー）フィールドの取り出し（`h.inner_token`）、再代入・変更（`h = ...`・`local mut`）、クロージャ捕捉を禁止する。
    - 同一呼び出し内の借用・消費／変更競合（`inspect(h, consume(h))`、`pair(consume(h), h)`、`h.check(consume(h))`、`inspect(h, { let _ = consume(h); h = next; 1 })` 等）を `call_borrows` と `touched` / `moved` 集合で確実に拒否する。
  - **`local.shiki`（`SHK-T016`）**:
    - `may_borrow` が `r.source.affine` および `en.source.affine` を `true` として追跡し、借用されたアフィン値（およびそれを包む値）の返却・非 `local` 引数への受け渡し・非 `local` 変数への格納・エフェクト/クロージャ経由の脱出を拒否する。
  - **`verify.shiki` / Core IR（`ViolationKind.LocalEscape`）**:
    - `ir.Adt` に `pub affine: Bool` を持たせ、`shapes.shiki` で構造体・列挙型の `affine` 属性を伝達する。`shiki-core v1` テキスト形式（省略可能な末尾 `affine` 接尾辞）および `core_json`（`#[serde(default, skip_serializing_if = "std::ops::Not::not")]`）は非アフィン ADT について後方互換であり、Stage 2 と Rust CLI 間で同期される `core_bin` ワイヤ形式（`compiler/core_bin.shiki` / `crates/shiki-cli/src/core_bin.rs`）は各 `ir::Adt` 末尾に 1 バイトの `flag(x.affine)` フィールドを追加する。
    - `verify.shiki` の `borrow_summary` および Rust Core 検証器 `crates/shiki-interpreter/src/ir/seq.rs` の `Borrows::new` が `adt.affine` を初期種として不動点伝播し、さらに双方の `local_escapes` が `component.cell.set` の格納先オペランドを脱出シンクとして検査することで、`affine struct Session { id: Int }` を含む構造体に対しても Core 検証器が `LocalEscape` を強制する。
    - `shapes.shiki` で WasmGC / JS Core を含む全ターゲットへのアフィン構造体降格を許可しつつ、`wasmgc.shiki` の `check_messages` が `(!wasi && p.adts[a].affine)` を維持することで既存の `wasm-gc` チャネル送信制限との後方互換を保つ。

### 3. Stage 2 発出 `Result` 破棄 lint（`SHK-W011`）とツールチェーン境界

- **検出規則（`compiler/infer.shiki`）**:
  - `Statement.Discard` において、既存の純粋式エラー `SHK-T015` が発出されなかった式の結果型が `Result[T, E]` である場合（エフェクト付き呼び出し、ユーザー定義純粋関数・エフェクト関数・メソッド、`try_from` 等。`Task.sleep` は次節の `SHK-W012`）、Stage 2 が警告コード **`SHK-W011`**（ルール名 `unused_result`）を `Checked.warnings` に記録する。
  - `let _ = ...`、`?`、変数束縛、`match` / `if let`、または戻り値型が `Unit` の関数（例: ユーザー定義 `ignore(...)`）は `Statement.Discard` の `Result` とならないため警告しない。
  - 既存の `SHK-T015` エラー（`xs.push(1)`、`a + b`、`"42".parse[Int]()` 等）の挙動および Stage 0 / Stage 2 パリティは一切変更しない。
- **Stage 2 問い合わせ API と Rust 側の責務境界（関連: #733）**:
  - `compiler/query.shiki`（`analysis`, `schemaVersion: 1`）は `checked.warnings` を重複除去・元ソース UTF-8 バイト範囲へ逆写像したうえで `severity: "warning"`、`code: "SHK-W011"`、および `let _ = ` 挿入の `suggestedFixes` 付きで返す。
  - Rust 側（`crates/shiki-cli/src/development.rs`）には新しい lint 規則検出ロジックを一切追加しない。`development.rs` は `stage2_query::query_analysis` から受け取った Stage 2 警告に対し、`// shiki-allow SHK-W011 <理由>` 抑制、`shiki.toml` の `[lint]` 重大度設定（`SHK-W011` / `unused_result` の `allow`・`warn`・`deny`）、`--fix` 適用、および表示のみを担当する。

### 4. 結果を捨てた `Task.sleep`（`SHK-W012`）

`let _ =` は `SHK-W011` の対象外だが、`Task.sleep` では例外とする（#1106）。上限（既定 10 秒）を
超える待ちは待たずに `Err` を返すため、結果を捨てたポーリングは待たずに回り続ける。
`let _ = await Task.sleep(ms)` と、文として捨てた `await Task.sleep(ms)` を **`SHK-W012`**（ルール名
`discarded_sleep`）で警告し、`ms` が 10000 を超える定数なら、`timeout_ms` を上げない限り待たないことも
メッセージに加える。定数は整数リテラル、同じファイルの `const`、それらの和・差・積に限る。

`SHK-W011` の修正は `let _ = ` の挿入であり、`Task.sleep` では `SHK-W012` に変わるだけなので、文として捨てた
`Task.sleep` には `SHK-W011` を出さない。したがって `unused_result = "allow"` や `// shiki-allow SHK-W011` は
この警告を抑制しない。`SHK-W012` は修正を提案しない。検出は `compiler/query.shiki` と `development.rs` の両方で
行い、関数、メソッド、トレイトの既定の本体、クロージャ、テストのどこに書いても、どちらのフロントエンドでも
同じ位置に同じメッセージを出す。プログラムが型 `Task` を宣言しているときは対象外とする。
後置の `Task.sleep(ms).await` も同じ構文木になるので、同じく警告する。入れ子の前置 `await` の lint
`SHK-W013` は [ADR 0469](0469-postfix-await-expressions.md) が定め、両者は独立に報告する。

## 検証

- Stage 0 凍結検査: `python3 -B scripts/check_stage0_freeze.py`（33/33）
- 仕様リンク検査: `python3 -B scripts/check_spec_links.py`
- コンパイラ自己検査・単体テスト: `shiki check compiler/main.shiki`、`shiki fmt --check compiler`、`compiler/verify.shiki` 等の単体テスト
- 統合・全ターゲット回帰テスト: `crates/shiki-cli/tests/selfhost_phase17_affine_borrow.rs` にて `affine + invariant`（正負・`try_from` 成功/失敗所有権・非コピー参照拒否・Stage 0 `SHK-B002`）、直接同期 `local` 非移動借用（複数回 `inspect` + 最終 `consume`、move/所有フィールド抽出/再代入/所有転送/脱出拒否、同一呼び出し競合 `inspect(h, consume(h))` と `consume_first(consume(h), h)` 拒否、`async`/`dyn`/`extern` 除外）、Stage 2 発出 `SHK-W011`（ユーザー純粋関数・ユーザーエフェクト関数・組み込みエフェクト関数・`let _ = ...`・`// shiki-allow`・`[lint]` 設定）、および Core VM / Native Core / WasmGC / JS Core の 4 ターゲット実行一致（`frontend == "stage2"`、`actualRoute == "core"`、フォールバック 0 件）を検証する。
