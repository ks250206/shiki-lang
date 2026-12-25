# ADR 0394 — `const N: Nat` の関数本体内での読み取り専用 `Int` 値参照（Phase 17.2a / A1）

- **状態** 採択
- **日付** 2026-12-25
- **対象** [#721](https://github.com/ks250206/shiki-lang/issues/721)（親 Epic #717、依存 #718 [ADR 0389](0389-requires-stage2-routing-and-diagnostics.md) / #719）。Stage 2 コンパイラ（`compiler/` の `comptime`、`parser`、`resolve`、`infer`、`hir`、`mono`、`shapes`、`tensor`、`lower`、`ir`、`stage2_req`）および CLI 入口判定（`crates/shiki-cli/src/stage2_detect.rs`）。

## 背景

[ADR 0041](0041-type-system.md) で導入された `const N: Nat` は型レベルの次元パラメータであり、関数本体やメソッド本体の中から値として参照する手段がなかった。そのため、汎用関数やジェネリックな `impl[const N: Nat]` メソッド内で次元 `N` をループ上限・配列サイズ・戻り値・クロージャの捕捉値として使うことができなかった。

本 ADR は Stage 0 凍結ファイル（`specification/stage0-seed.json` の 33 ファイル）および Runtime ABI / Core IR 命令セットを一切変更せず、Stage 2 フロントエンド＋単相化（monomorphization）のみで `const N: Nat` の値参照を実現する仕様と不変条件を定める。

## 決定

### 1. 読み取り専用 `Int` 値参照と字句スコープ規則

1. **対象範囲**: 自由関数（`fn f[const N: Nat]`）、`impl[const N: Nat]` ブロック（固有 `impl` およびトレイト `impl` のメソッド本体）、および固有 `impl` メソッド自身の `const M: Nat` において宣言された `const N: Nat` は、本体・契約（`requires` / `ensures` / `decreases`）・クロージャ内で **読み取り専用の `Int` 値** として参照できる。
   - **対象外**: `trait` 宣言ヘッダおよび `trait` メソッドの `const N: Nat` パラメータは [ADR 0041](0041-type-system.md) と同じく本 ADR の対象外であり、構文解析で `SHK-P001` として拒否される（トレイト汎用パラメータ拡張は後続課題の所管）。
2. **スコープとシャドーイング**:
   - `const N: Nat` は実行時引数・ローカル変数より外側、モジュールレベル `const N` より内側に束縛される。
   - したがって、関数・メソッド本体内の式位置にある `N` は同じ名前のモジュールレベル `const N` を隠蔽（shadow）する。
   - 反対に、関数パラメータ（`N: Int`）、ローカル束縛（`let N = ...` / `let mut N = ...`）、クロージャ引数（`fn(N: Int) { ... }`）、量化子束縛（`forall N: Int :: ...` / `exists N: Int :: ...`）、`ensures` 内の `result`、および小文字の `const n: Nat` に対するパターン束縛（`for n in ...`、`Some(n)` 等）が同名を宣言した場合は、通常の字句スコープに従って内側束縛が `const N: Nat` を隠蔽する。なお大文字識別子 `N` はパターン構文上バリアント／定数パターンとして解析される。
3. **不変性（読み取り専用）**:
   - 未隠蔽の `const N: Nat` への代入（`N = 1`、`N += 1`、`N -= 1`、`N .= ...`、同時代入 `(N, x) = (1, 2)`、クロージャ内からの代入を含む）は `SHK-T004`（`const generic parameter 'N' is read-only and cannot be assigned to`）で拒否する。
   - 通常の `Int` 式（算術・比較・返却・関数引数・クロージャでの捕捉・`0..<N` ループ・`if` / `match`・レコード省略記法・f-string・メソッド呼び出し等）はすべて許可する。
   - `String` など `Int` 以外の型が期待される位置に `N` を置いた場合は通常の型不一致（`SHK-T001`）で拒否する。
4. **未拘束・範囲外・非十進 `const` 引数の検査**:
   - 呼び出し時に推論で確定せず明示指定もない `const N: Nat` 引数（例：`fn size[const N: Nat]() -> Int { N }` に対する `size()`）は型検査段階で `SHK-T003` として拒否する。
   - 明示指定（`size[3]()`、`let f = size[3]`、`b.m[3]()`、テンソル引数付きメソッド `b.tag[3](t)`、およびジェネリック転送 `outer[N]()`）は [ADR 0041](0041-type-system.md) に従い **符号なし十進リテラル（`0..=4294967295`）** または宣言済み定数／`const` パラメータを要求する。
   - 16 進数（`0x3`）・型サフィックス付き（`3i64`）・負数（`-1`）・範囲外（`4294967296`）は `SHK-T002` で拒否し、符号付き 64 ビット `Int` 範囲を超える巨大リテラル（`99999999999999999999`）は字句解析で `SHK-L002` として拒否する。
   - 単体 `size[0]()` は `0` として受理する一方、推論または具体化により次元 0 となった `Vector[T, 0]` / `Matrix`（例：`width([])`）は [ADR 0107](0107-elementwise-vectors-matrices.md) に従い `SHK-T009` で拒否する。

### 2. ゼロオーバーヘッド単相化置換（Core IR 不変）

1. 単相化低下（`compiler/lower.shiki`）では、未隠蔽の `const N: Nat` 参照を対応する具体 `Ty.TyNat(n)` から直接整数リテラル命令 `Op.Literal(Literal.Int(n))` へ置換する。
   - 新しい Core IR 命令・追加の実行時引数・クロージャ環境スロットは一切増やさない（クロージャ内で `N` を参照しても捕捉スロットを消費せず、リテラルとして直接埋め込まれる）。
2. `Nat` 範囲 `0..=4294967295`（`u32::MAX`）は符号付き 64 ビット `Int` に常に非負で収まる。`resolve.axis` および `lower.const_nat_value` の双方で範囲外を防御的に拒否する。
3. 組み込みの `Vector[T, N]`（および `Matrix[T, M, N]`）を `compiler/shapes.shiki` で `ir.Ty.Array(...)`（[ADR 0107](0107-elementwise-vectors-matrices.md) の実行時表現）へ低下させ、要素ごとの二項演算（`v + N` 等）・複合代入・単項符号反転（`-v`）・等値比較・文字列化を配列キャリアに正規化する。
   - ユーザー定義の `struct Vector` / `struct Vector[A, B]` / `struct Matrix` は [ADR 0107](0107-elementwise-vectors-matrices.md) の優先規則に従い `tensor.is_sized(g, t)` で組み込みと区別し、独自の Core ADT レイアウトおよびメソッド・演算子をそのまま保持する。
4. メソッド自身の `const M: Nat` 引数（明示指定 `b.tag[3](t)` および推論 `b.width(v)` の両方）を `generic_method` で統一的に単相化し、Native Core / WasmGC / WASI / JS Core / Core VM の全ターゲットでフォールバックなしの直接 Core 経路で実行可能にする。

### 3. `comptime.shiki` の `params_of` シャドーイング修正と定数パターン規則

従来の `compiler/comptime.shiki` の `params_of` は関数の実行時パラメータ名のみを収集し、`const N: Nat` 型引数（および `impl[const N: Nat]` の外側 `const` 型引数）を含めていなかった。そのため、モジュールに `const N: Int = 999` があると `fn f[const N: Nat](...) -> Int { N }` 内の `N` が構文レベルで `999` に早期置換される不具合があった。

本 ADR により、`params_of` に `g.constant` なジェネリックパラメータを含め、`record_uses` で `impl` の外側 `const` パラメータも引き継ぐ。さらに `scan` では通常のローカル束縛 `bound` と `const` 型パラメータ集合 `const_params` を分離する：

- **式位置 (`ExprKind.Var`)**: `bound`（パラメータ・ローカル・`const_params`）に含まれる名前はモジュール `const` 置換を行わない。
- **パターン位置 (`Pattern.Variant`)**: [ADR 0099](0099-syntax-completion.md) の定数パターン規則（`const N: Int = 7; let N = 99; match x { N => 1, _ => 0 }` が `7` にマッチする）を壊さないよう、通常のローカル `bound` による抑止は行わず、`const_params` に含まれる場合のみモジュール `const N` の置換を抑止する（`const N: Nat` を比較したい場合はガード `match x { v if v == N => ... }` を用いる）。

### 4. `Instance.types` 非重複排除不変条件（Non-Dedup Invariant）

Core IR の `ir.Instance.types` はデバッグ・由来メタデータ用であり、`Ty.TyNat(n)` をすべて `ir.Ty.Int` へ消去する。そのため、`fn size[const N: Nat]() -> Int { N }` に対する `size[3]` と `size[5]` は、どちらも Core IR 上は `ir.Instance { source, types: [ir.Ty.Int] }` を持つ。

**不変条件**: 単相化ジョブの重複排除は `ir.Instance.types` に依存してはならない。重複排除は必ず `compiler/mono.shiki` の `Queue` が保持するソース型 `types.Ty`（`types.key(Ty.TyNat(n)) == "N<n>;"` の単射キーおよび `Job` 同値性）のみで行う。これにより、`N` が実行時引数型・戻り値型のいずれにも現れない関数（`size[3]()` と `size[5]()`、`add_n[3](x)` と `add_n[5](x)`）でも必ず別々の具体化が生成され、衝突しない。

### 5. `requires_stage2` 判定整合（Stage A / Stage B）

`const N: Nat` を自由関数または `impl` メソッド本体・契約内で未隠蔽のまま参照・代入するプログラムは、Stage A（`crates/shiki-cli/src/stage2_detect.rs`）と Stage B（`compiler/stage2_req.shiki`）の双方で `requires_stage2`（`const generic value expression`）として検出する。

- Stage A と Stage B は同一の字句シャドーイング規則（パラメータ・`let`・`Bind`・クロージャ・`match`・`for`・量化子 `forall`/`exists`・`ensures` の `result`）および代入ターゲット検査を共有し、両段階の判定ズレを防ぐ。
- Stage 0 のみビルドおよび `--frontend stage0` では `SHK-B002` で fail-closed とし、旧検査器へ誤ルーティングしない。
- 型位置のみで `const N: Nat` を使う従来の Edition 2026 コード（例：`fn add[const N: Nat](a: Vector[F64, N], b: Vector[F64, N]) -> Vector[F64, N] { a + b }`）は引き続き `requires_stage2` にしない。

## 検証

- 単体テスト:
  - `compiler/mono.shiki` の `const_nat_specializations_never_collide`（`TyNat(3)` と `TyNat(5)` の非衝突・再参照時の重複排除）
  - `crates/shiki-cli/src/stage2_detect.rs` の単体テスト（参照・代入・ローカルシャドーイング・量化子シャドーイング整合）
- 統合テスト（`crates/shiki-cli/tests/selfhost_phase17_const_nat.rs`）:
  - 全ターゲット（Native Core / WasmGC / WASI / JS Core / Core VM 既定 Stage 2）で `SHIKI_PIPELINE_TRACE` の `frontend == "stage2"`・`actualRoute == "core"`・`event` 配列に `"handoff"` / `"fallback"` が存在しないことを検証（偽 handoff トレースを拒否する単体テスト付き）。
  - 正常系: `Vector[Int, N]` 関数、`size[3]()` / `size[5]()` 非衝突、`0` / `4294967295` 境界値、`impl[const N: Nat]`・明示/推論メソッド（テンソル引数付き `b.tag[3](t)` および `b.width(v)` を含む）、クロージャ捕捉、要素ごと演算 `v + N` / `-v` / 複合代入 / 等値比較 / `Vector`・`Matrix` フォーマット、契約・レコード省略記法・f-string、モジュール `const N: Int = 999` シャドーイング、ADR 0099 定数パターン維持、ユーザー定義 `struct Vector` / `struct Vector[A, B]`、モジュール横断インポート、および別名シャドーイング時の `dimlib.arr[0]()` / `dimlib.arr[2 + 1]()`。
  - 異常系: `N = 1` / `N += 1` / `N -= 1` / `(N, x) = (1, 2)` / クロージャ内代入（`SHK-T004`）、`let s: String = N`（`SHK-T001`）、未拘束 `size()`（`SHK-T003`）、`0x3` / `3i64` / `-1` / `4294967296` / 非 Nat 引数（`SHK-T002`）、`99999999999999999999`（`SHK-L002`）、`width([])`（`SHK-T009`）、`trait` 上の `const N: Nat`（`SHK-P001`）、`match x { N => ... }` 内での `const N: Nat` パターン誤置換抑止、Stage 0 のみ fail-closed（`SHK-B002`）、`--pipeline legacy` 拒否（`SHK-B001`）。
- 凍結・静的検査: `python3 -B scripts/check_stage0_freeze.py`（33/33）、`python3 -B scripts/check_spec_links.py`、Stage 2 Core インスタンス数 `<= 8,192`。
