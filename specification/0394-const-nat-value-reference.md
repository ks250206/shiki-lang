# ADR 0394 — `const N: Nat` の関数本体内での読み取り専用 `Int` 値参照（Phase 17.2a / A1）

- **状態** 採択
- **日付** 2026-12-25
- **対象** [#721](https://github.com/ks250206/shiki-lang/issues/721)（親 Epic #717、依存 #718 [ADR 0389](0389-requires-stage2-routing-and-diagnostics.md) / #719）。Stage 2 コンパイラ（`compiler/` の `comptime`、`resolve`、`infer`、`hir`、`mono`、`shapes`、`lower`、`ir`、`stage2_req`）および CLI 入口判定（`crates/shiki-cli/src/stage2_detect.rs`）。

## 背景

[ADR 0041](0041-type-system.md) で導入された `const N: Nat` は型レベルの次元パラメータであり、関数本体やメソッド本体の中から値として参照する手段がなかった。そのため、汎用関数やジェネリックな `impl[const N: Nat]` メソッド内で次元 `N` をループ上限・配列サイズ・戻り値・クロージャの捕捉値として使うことができなかった。

本 ADR は Stage 0 凍結ファイル（`specification/stage0-seed.json` の 33 ファイル）および Runtime ABI / Core IR 命令セットを一切変更せず、Stage 2 フロントエンド＋単相化（monomorphization）のみで `const N: Nat` の値参照を実現する仕様と不変条件を定める。

## 決定

### 1. 読み取り専用 `Int` 値参照と字句スコープ規則

1. 関数・固有 `impl` メソッド・トレイト `impl` メソッド・トレイト既定メソッドにおいて宣言された `const N: Nat`（関数自身の型引数および外側の `impl[const N: Nat]` / `trait[const N: Nat]` の型引数の両方）は、本体・契約（`requires` / `ensures` / `decreases`）・クロージャ内で **読み取り専用の `Int` 値** として参照できる。
2. **スコープとシャドーイング**:
   - `const N: Nat` は実行時引数・ローカル変数より外側、モジュールレベル `const N` より内側に束縛される。
   - したがって、関数本体内の `N` は同じ名前のモジュールレベル `const N` を隠蔽（shadow）する。
   - 反対に、関数パラメータやローカル `let N = ...` / `let mut N = ...` / クロージャ引数 `fn(N: ...)` / `for N in ...` / `ensures` 内の `result` が同名を宣言した場合は、通常の字句スコープに従って内側束縛が `const N: Nat` を隠蔽する。
3. **不変性（読み取り専用）**:
   - 未隠蔽の `const N: Nat` への代入（`N = 1`、`N += 1`、`N .= ...`、クロージャ内からの代入を含む）は `SHK-T004`（`const generic parameter 'N' is read-only and cannot be assigned to`）で拒否する。
   - 通常の `Int` 式（算術・比較・返却・関数引数・クロージャでの捕捉・`0..<N` ループ・`if` / `match`・メソッド呼び出し等）はすべて許可する。
   - `String` など `Int` 以外の型が期待される位置に `N` を置いた場合は通常の型不一致（`SHK-T001`）で拒否する。
4. **未拘束 `const` 引数の検査**:
   - 呼び出し時に推論で確定せず明示指定もない `const N: Nat` 引数（例：`fn size[const N: Nat]() -> Int { N }` に対する `size()`）は型検査段階で `SHK-T003` として拒否する。
   - 明示指定（`size[3]()`、`let f = size[3]`、`b.m[3]()`、およびジェネリック転送 `outer[N]()`）は `0..=4294967295`（[ADR 0041](0041-type-system.md) の `Nat` 範囲）を検査した上で受理する。

### 2. ゼロオーバーヘッド単相化置換（Core IR 不変）

1. 単相化低下（`compiler/lower.shiki`）では、未隠蔽の `const N: Nat` 参照を対応する具体 `Ty.TyNat(n)` から直接整数リテラル命令 `Op.Literal(Literal.Int(n))` へ置換する。
   - 新しい Core IR 命令・追加の実行時引数・クロージャ環境スロットは一切増やさない（クロージャ内で `N` を参照しても捕捉スロットを消費せず、リテラルとして直接埋め込まれる）。
2. `Nat` 範囲 `0..=4294967295`（`u32::MAX`）は符号付き 64 ビット `Int` に常に非負で収まる。`resolve.axis` および `lower.const_nat_value` の双方で範囲外を防御的に拒否する。
3. `Vector[T, N]`（および `Matrix[T, M, N]`）を `compiler/shapes.shiki` で `ir.Ty.Array(...)`（[ADR 0107](0107-elementwise-vectors-matrices.md) の実行時表現）へ低下させることで、`fn f[const N: Nat](v: Vector[Int, N]) -> Int { N }` を含むプログラムを Native Core / WasmGC / WASI / JS Core / Core VM の全ターゲットでフォールバックなしの直接 Core 経路で実行可能にする。

### 3. `comptime.shiki` の `params_of` シャドーイング修正

従来の `compiler/comptime.shiki` の `params_of` は関数の実行時パラメータ名のみを収集し、`const N: Nat` 型引数（および `impl[const N: Nat]` / `trait[const N: Nat]` の外側 `const` 型引数）を含めていなかった。そのため、モジュールに `const N: Int = 999` があると `fn f[const N: Nat](...) -> Int { N }` 内の `N` が構文レベルで `999` に早期置換される不具合があった。

本 ADR により、`params_of` に `g.constant` なジェネリックパラメータを含め、`record_uses` で `impl` / `trait` の外側 `const` パラメータも `bound` 集合に引き継ぐ。さらに `Pattern.Variant(n)` 走査でも `!bound.contains(n.text)` を検査し、モジュール `const N` が `const N: Nat` を誤置換しないことを保証する。

### 4. `Instance.types` 非重複排除不変条件（Non-Dedup Invariant）

Core IR の `ir.Instance.types` はデバッグ・由来メタデータ用であり、`Ty.TyNat(n)` をすべて `ir.Ty.Int` へ消去する。そのため、`fn size[const N: Nat]() -> Int { N }` に対する `size[3]` と `size[5]` は、どちらも Core IR 上は `ir.Instance { source, types: [ir.Ty.Int] }` を持つ。

**不変条件**: 単相化ジョブの重複排除は `ir.Instance.types` に依存してはならない。重複排除は必ず `compiler/mono.shiki` の `Queue` が保持するソース型 `types.Ty`（`types.key(Ty.TyNat(n)) == "N<n>;"` の単射キーおよび `Job` 同値性）のみで行う。これにより、`N` が実行時引数型・戻り値型のいずれにも現れない関数（`size[3]()` と `size[5]()`、`add_n[3](x)` と `add_n[5](x)`）でも必ず別々の具体化が生成され、衝突しない。

### 5. `requires_stage2` 判定整合（Stage A / Stage B）

`const N: Nat` を関数・メソッド・トレイト既定メソッド本体または契約内で未隠蔽のまま参照・代入するプログラムは、Stage A（`crates/shiki-cli/src/stage2_detect.rs`）と Stage B（`compiler/stage2_req.shiki`）の双方で `requires_stage2`（`const generic value expression`）として検出する。

- Stage A の `expr_uses_const_var` も Stage B と同一の字句シャドーイング規則および `Statement::Assign` ターゲット検査を行い、両段階の判定ズレを防ぐ。
- Stage 0 のみビルドおよび `--frontend stage0` では `SHK-B002` で fail-closed とし、旧検査器へ誤ルーティングしない。
- 型位置のみで `const N: Nat` を使う従来の Edition 2026 コード（例：`fn add[const N: Nat](a: Vector[F64, N], b: Vector[F64, N]) -> Vector[F64, N] { a + b }`）は引き続き `requires_stage2` にしない。

## 検証

- 単体テスト:
  - `compiler/mono.shiki` の `const_nat_specializations_never_collide`（`TyNat(3)` と `TyNat(5)` の非衝突・再参照時の重複排除）
  - `crates/shiki-cli/src/stage2_detect.rs` の単体テスト（参照・代入検出およびローカルシャドーイング除外）
- 統合テスト（`crates/shiki-cli/tests/selfhost_phase17_const_nat.rs`）:
  - 正常系（Native Core / WasmGC / WASI / JS Core / Core VM 既定 Stage 2 すべてで直接 Core 経路・フォールバックなしを検証）:
    - `fn f[const N: Nat](v: Vector[Int, N]) -> Int { N }`
    - `fn size[const N: Nat]() -> Int { N }` の `size[3]()` / `size[5]()` 同時呼び出し（非衝突回帰）
    - `impl[const N: Nat]` メソッドでの `N` 参照およびメソッド固有 `const M: Nat` 参照
    - クロージャによる `N` の捕捉とローカル `let N = ...` シャドーイング
    - モジュール `const N: Int = 999` 存在下での `const N: Nat` シャドーイング回帰（`3` を返し `999` を返さない）
    - 別モジュールからインポートしたジェネリック関数の `const N: Nat` 値参照
  - 異常系:
    - `N = 1` / `N += 1` による代入拒否（`SHK-T004`）
    - `let s: String = N` の型不一致拒否（`SHK-T001`）
    - 未拘束 `size()` の推論不可拒否（`SHK-T003`）
    - Stage 0 のみ / `--frontend stage0` の fail-closed（`SHK-B002`）
- 凍結・静的検査: `python3 -B scripts/check_stage0_freeze.py`（33/33）、`python3 -B scripts/check_spec_links.py`、Stage 2 Core インスタンス数 `<= 8,192`。
