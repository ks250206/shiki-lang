# ADR 0389 — `std.exact.Interval` の初等関数と区間集合演算

- **Status**: Accepted
- **Issue**: [#760](https://github.com/ks250206/shiki-lang/issues/760)
- **Builds on**: [ADR 0086](0086-exact-arithmetic-and-quad.md), [ADR 0173](0173-javascript-exact-numbers.md), [ADR 0245](0245-larger-exact-numbers.md), [ADR 0357](0357-wasm-compute-provider-policy.md)

## 背景

`std.exact.Interval` は有限な IEEE 754 `F64` を両端とする閉区間であり、これまでは基本アクセサ（`lower`・`upper`・`width`・`midpoint`・`contains`）と四則演算（`add`・`sub`・`mul`・`div`）のみを提供していた。検証付き数値計算で初等関数の厳密包含を行うには利用側でテイラー展開と剰余項を都度実装する必要があり、保守性と性能の双方でボトルネックとなっていた。

また、区間演算は全ターゲット（Interpreter / Native / WASI / WasmGC / JavaScript）でビット一致する保証付き外向き丸めが求められるため、OS の `libm` には依存できない。

## 決定

### 公開 API

`std.exact.Interval` に次の初等関数（外向き丸め・定義域検査・オーバーフロー検査付き）と単項・集合演算を追加する。

#### 初等関数と依存性考慮の平方

| メソッド | 戻り値型 | 規則・エラー条件 |
| --- | --- | --- |
| `sqr(self)` | `Result[Interval, String]` | 依存性を考慮した $x^2$ の包含。`0` を跨ぐ区間で下端 `0.0` を保証。上端溢れは `Err("interval has no finite enclosure")` |
| `sqrt(self)` | `Result[Interval, String]` | `lower < 0` は `Err("sqrt of negative interval")` |
| `exp(self)` | `Result[Interval, String]` | 上端溢れは `Err("interval has no finite enclosure")` |
| `ln(self)` | `Result[Interval, String]` | `lower <= 0` は `Err("ln of non-positive interval")` |
| `sin(self)` / `cos(self)` | `Result[Interval, String]` | 高精度 $\pi$ 引数縮小＋区間内極値 $\pm 1$ の厳密包含、幅 $\ge 2\pi$ で `[-1.0, 1.0]` へ飽和、常に `[-1.0, 1.0]` にタイトにクランプ |
| `atan(self)` | `Result[Interval, String]` | すべての有限区間で成功（真の像は厳密に $(-\pi/2, \pi/2)$ に含まれ、外向き丸め後の `F64` 端点は大きな正負の引数で $\pm\mathrm{next\_up}(\mathrm{F64}(\pi/2))$（`0x3ff921fb54442d19`）に達しうる） |
| `sinh(self)` / `cosh(self)` | `Result[Interval, String]` | `cosh` は `0` を跨ぐ区間で下端 `1.0` を保証。溢れは `Err("interval has no finite enclosure")` |
| `powi(self, n: Int)` | `Result[Interval, String]` | `n == 0` は `[1.0, 1.0]`。偶数正冪で `0` を跨ぐと下端 `0.0`。`n < 0` かつ `0` を含む区間は `Err("negative power of interval containing zero")` |

#### 単項・集合演算（純粋・失敗しない IEEE 754 演算）

| メソッド | 戻り値型 | 意味 |
| --- | --- | --- |
| `neg(self)` | `Interval` | `[-upper, -lower]`（`-0.0` は `0.0` に正規化） |
| `abs(self)` | `Interval` | $\{|x| : x \in \text{self}\}$ の厳密包含（`0` 跨ぎは `[0.0, max(-low, high)]`） |
| `hull(self, other)` | `Interval` | $[\min(a, c), \max(b, d)]$ |
| `intersect(self, other)` | `Option[Interval]` | 共通部分 $[\max(a, c), \min(b, d)]$（空なら `None`） |
| `overlaps(self, other)` | `Bool` | 閉区間として 1 点以上共有するか（`a <= d && c <= b`） |
| `subset_of(self, other)` | `Bool` | `other.low <= self.low && self.high <= other.high` |

### 決定的な多倍長アルゴリズムと外向き丸め

OS の `libm` は一切使わず、すべての初等関数を多倍長整数（Rust `num-bigint` / JavaScript `BigInt`）上の二進有理数（dyadic）演算と証明可能な剰余上界で計算し、最後に単一の正確な二進→`f64` 外向き丸め（`round_pos_i128`）に通す。

- **`sqr` / `sqrt`**: 106 ビット以内の整数乗算・整数平方根（`isqrt`）により、subnormal を含む全有限 `F64` で最短（最タイト）の `F64` 包含を直接得る。
- **`powi`**: 192 ビット正規化正二進区間（指数は `i128`）上の二進冪乗法により、`Int.MIN` や `Int.MAX`、$(1 + 2^{-52})^{2^{60}}$ のような極端な指数でも $O(\log |n|)$ 回（最大 126 回）の乗算で完了し、溢れ・メモリ膨張を起こさずに 126 ビット以上の精度を保つ。
- **`exp` / `sinh` / `cosh`**: 160 ビット固定小数点の $\ln 2$ による引数縮小＋8 回の半減＋18 次テイラー展開（剰余 $< 2^{-227}$）＋8 回の二乗。$|x| \le 2^{-30}$ での桁落ちは解析的な最短 1-ULP 包含で回避し、`sinh`/`cosh` は $e^x$ を二進指数表現のまま扱うことで `exp(710)` が溢れる領域でも `sinh(710)`・`cosh(710)` を有限に包含する。
- **`ln`**: $x = u \cdot 2^k$（$u \in [\sqrt{2}/2, \sqrt{2}]$）への分解と $y = (u-1)/(u+1)$ による非負項のみの $\operatorname{atanh}$ 級数（35 項、剰余 $< 2^{-189}$）＋160 ビット $k \ln 2$。
- **`atan`**: $|x| \le 2^{-30}$ と $|x| \ge 2^{60}$ は最短 1-ULP 境界を直接返し、中間域は逆数変換と 3 回の半角公式 $u \mapsto u / (1 + \sqrt{1 + u^2})$ で $[0, 0.1)$ に縮小したうえで 25 項の交代級数（剰余 $< 2^{-181}$）を評価する。
- **`sin` / `cos`**: 1280 ビット定数 $\lfloor (2/\pi) \cdot 2^{1280} \rfloor$ によるフル精度 Payne–Hanek 引数縮小を行い、`F64.MAX` や Kahan/Ng 最悪ケースの近傍でも 200 ビット固定小数点（134 ビット以上の相対精度）で縮小角と象限 $q$ を得る。区間 $[a, b]$ では $[\lceil u_{\text{lo}}(a) \rceil, \lfloor u_{\text{hi}}(b) \rfloor]$ に含まれる整数 $n \bmod 4$ を走査して極値 $\pm 1$ を漏れなく包含し、幅 $\ge 2\pi$ では `[-1.0, 1.0]` に飽和させる。

### 配線と不変条件

- Rust 実装は `crates/shiki-interpreter/src/standard/interval_math.rs` に単一実装を置き、インタプリタ（`standard/exact.rs`）、生成 Rust（`backend.rs`）、Native プロバイダ（`shiki-providers/src/exact.rs` の `"interval-bits"` / `"interval"`）、WASI プロバイダ（`shiki-providers/src/science/standard.rs`）で共有する。
- JavaScript / WasmGC 実装は `crates/shiki-cli/src/backend/javascript/exact.mjs` に同一アルゴリズムを移植し、`crates/shiki-cli/src/backend/wasmgc/compute.mjs`・`compiler/compute_std.shiki`・`crates/shiki-providers/src/science/builtins.txt` の組み込み表を更新する。
- Stage 0 凍結ファイル（`specification/stage0-seed.json` および 33 ファイル）と既存 ABI（Runtime ABI v3、Slot ABI v3、Provider ABI v1、Host ABI v2）は変更しない。

## 確認

- `crates/shiki-interpreter/src/standard/interval_math.rs`: 単体試験（高精度包含、極値跨ぎ、Payne–Hanek 巨大引数、`0` 跨ぎ、subnormal、溢れ、定義域エラー）。
- `crates/shiki-providers/src/exact.rs`: `interval-bits` とテキスト `interval` ABI の試験。
- `crates/shiki-interpreter/tests/exact_arithmetic.rs`: Shiki API 経由の初等関数・集合演算・エラー網羅試験。
- `crates/shiki-cli/tests/portable_standard.rs`・`crates/shiki-cli/tests/wasm_compute.rs`・`crates/shiki-cli/tests/javascript.rs`: Interpreter / Native / WASI / WasmGC / JS の 5 ターゲット IEEE 754 ビット一致試験。
