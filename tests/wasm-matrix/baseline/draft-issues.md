# 新しい子 Issue の案

[#636](https://github.com/ks250206/shiki-lang/issues/636) の初回測定で見つかり、#637〜#653 の範囲に入らない課題の案。
まだ起票していない。測定値は [summary.md](summary.md)、対象は `52b99337`（`ca15e97b` に #635 の `35f1fb92` を統合）である。

再現コマンドは次の形に揃える。`TARGET` は `wasm-gc`、`wasm`、`wasip2` のいずれか。

```console
SHIKI_PIPELINE_TRACE=route.jsonl shiki build FILE --target TARGET --pipeline core --no-cache -o out.wasm
```

## 既存の Issue との関係

次の 2 件は Phase 15 の外にあるが、同じ `compiler/lower.shiki` の拒否を扱う。重複して起票せず、担当として記録した。

| Issue | 該当する未達 | 注意 |
| --- | ---: | --- |
| #657 基本 API を Native Core で使えるようにする | 290 件 | `native_user` の分岐の中で直すと、Wasm では有効にならない。下の `enable-shared-lowering` が続きになる |
| #656 Native Core の内部検証エラー | 9 件 | `std.jwt` の `ArityMismatch(4, 7)` は #656 の一覧にない。追記が必要 |

## 1. 配列の等値比較が不正な Wasm になる

- **キー** `array-equality-null-reference` ・ 優先度の案 P0 ・ 未達 12 件
- **再現** [array-equality.shiki](../gaps/array-equality.shiki)

```shiki
fn main() effects { Console } {
  println(["a"] == ["a"])
}
```

- **期待** `true`。インタプリタと Native Core は正しく動く。
- **実測** 3 つの出力先とも、生成したモジュールの検証に失敗する。`wasm-gc` は検証せずに成果物を公開し、実行時に
  `call[0] expected type (ref 0), found array.get of type (ref null 0)` で止まる。`wasip2` は拒否し、`wasm` は実行系の同梱になる。
- **範囲** 文字列、構造体、タプル、入れ子の配列で起きる。整数の配列では起きない。
- **見立て（未検証）** `compiler/wasmgc.shiki` の `structural` が、`array.get` の結果を null 不可の参照に変換せずに要素の比較へ渡している。
- **あわせて直すこと** `examples/http.shiki` と `std/msgpack.shiki` では、`wasm` と `wasip2` が位置のない `SHK-I001` で終わり、経路の記録も残らない。`wasm-gc` は公開の前に検証する。
- **完了条件** 上の型の等値と大小比較が 3 つの出力先で一致し、不正なモジュールを公開しない。

## 2. Native だけで有効な Core への変換を Wasm でも有効にする

- **キー** `enable-shared-lowering` ・ 優先度の案 P0 ・ 未達 78 件
- **依存** #637。同 Issue は「個々の機能を Wasm で有効にする作業は後続の Issue で行う」としているが、後続の Issue がない。

| 機能 | 再現 | 拒否理由 |
| --- | --- | --- |
| 範囲を値として使う | [range-value.shiki](../gaps/range-value.shiki) | `unsupported Core ..<` |
| 名前付きの項目を持つ列挙子 | [record-variant.shiki](../gaps/record-variant.shiki) | `unsupported Core Shape@Rect` |
| `affine struct` | [affine-struct.shiki](../gaps/affine-struct.shiki) | `unsupported Core record` |

- **実測** 3 例とも Native Core では生成でき、Wasm の 3 つの出力先では拒否される。`wasm-gc` の一部は、Stage 2 ではなくホスト側の生成器が成果物を作る。
- **完了条件** 3 例と、対応表でこの理由の入力が、次の拒否理由に進むか直接生成される。#657 で追加した変換も Wasm で確認する。

## 3. Stage 2 の検査器を Stage 0 に合わせる

- **キー** `stage2-checker-parity` ・ 優先度の案 P1 ・ 未達 36 件

Stage 2 が受理してしまう不正なプログラム（`shiki check --frontend stage0` は拒否する）：

| 入力 | 出るべき診断 |
| --- | --- |
| `tests/compile-fail/discarded_push.shiki` | `SHK-T015` |
| `tests/compile-fail/builtin_trait_indistinct.shiki`、`derive_ord_float.shiki` | `SHK-T007` |
| `tests/compile-fail/no_alloc_callee.shiki`、`no_alloc_concat.shiki` | `SHK-T014` |
| `tests/compile-fail/or_pattern_bindings.shiki` | `SHK-M004` |

診断が異なるもの：`hole.shiki`（`SHK-H001` のはずが `SHK-P001`）、`unknown_label.shiki`（`SHK-T005` の位置と文言）。

Stage 2 が拒否する正しいプログラム：

| 入力 | 拒否理由 |
| --- | --- |
| [flatten.shiki](../gaps/flatten.shiki) | `no method 'flatten' on Result[Result[Int, String], String]` |
| `tests/conformance/array-constants.shiki` | `unknown type 'T'` |
| `examples/reexports/main.shiki` | `unknown name 'shapes.Dir'` |

- **影響** 出力先に関係なく、Native Core でも同じ拒否が起きる。
- **完了条件** `tests/compile-fail/` の全例が、Stage 2 の全出力先で同じコードと位置になる。上の 3 例を受理する。

## 4. wasm-gc で複合値の順序と等値を生成する

- **キー** `structural-comparison` ・ 優先度の案 P1 ・ 未達 10 件
- **再現** [structural-order.shiki](../gaps/structural-order.shiki)

```shiki
fn main() effects { Console } {
  println([(2, "b"), (1, "a")].sort_by_key(fn(p: (Int, String)) { p }))
}
```

- **期待** `[(1, "a"), (2, "b")]`。`wasm`、`wasip2`、Native Core は正しい。
- **実測** `wasm-gc` は `intrinsic value.cmp` を拒否し、ホスト側の生成器に渡す。`examples/neural/main.shiki` は、3 つの出力先とも `value.eq` で拒否される。
- **完了条件** 文字列を含むタプル、構造体、配列の比較を、3 つの出力先で Stage 2 から生成する。

## 5. 利用者の型名が wasm-gc のホスト側 prelude と衝突する

- **キー** `wasmgc-prelude-names` ・ 優先度の案 P2 ・ 未達 7 件
- **再現** [prelude-name.shiki](../gaps/prelude-name.shiki)

```shiki
enum E { A, B }

fn main() effects { Console } {
  println((0..<3).map(fn(i: Int) { if i == 1 { E.A } else { E.B } }).collect())
}
```

- **期待** `[B, A, B]`。
- **実測** Stage 2 が拒否した後、ホスト側の生成器が `<std.wasmgc_prelude>` を指す `SHK-T002: invalid or shadowed type parameter` を返す。
  利用者は自分のソースのどこが原因か分からない。経路の記録も残らず、最初の拒否理由が失われる（#635 の残り）。
- **完了条件** 型名によって結果が変わらない。引き渡しの後に失敗しても、Stage 2 の拒否理由が記録に残る。

## 既存の子 Issue に追記する内容

| Issue | 内容 |
| --- | --- |
| #643 | WASI は浮動小数点を 16 桁で打ち切る。`println(0.1 + 0.2)` が `0.30000000000000004` ではなく `0.3000000000000000` になる。直接生成に成功し、診断も出ない（[float-text.shiki](../gaps/float-text.shiki)） |
| #648 | 権限の拒否の文言が、インタプリタの `permission denied: Env.get; pass --policy FILE with environment` に対して `permission denied: Env.get` だけになる。どちらに揃えるかの決定が要る |
| #653 | 意図的な非対応が、`wasip2` では位置のない診断になり、`wasm-gc` では操作名を含まない `async state machine subset` になる。計 18 件 |
