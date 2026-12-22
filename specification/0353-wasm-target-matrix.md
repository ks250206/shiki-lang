# ADR 0353 — Wasm の出力先別の対応表と判定基準

- **状態** 採択
- **日付** 2026-12-22
- **対象** [#636](https://github.com/ks250206/shiki-lang/issues/636)（Epic [#634](https://github.com/ks250206/shiki-lang/issues/634) Phase 15.0b）。経路の記録は [ADR 0262](0262-pipeline-route-accounting-and-fallback-detection.md)、WASI の権限は [ADR 0335](0335-wasip2-direct-component-target.md)、HTTP プロキシは [ADR 0337](0337-wasi-http-and-sockets-components.md) に従う。

## 目的

`wasm-gc`、`wasm`（WASI Preview 1）、`wasip2` の対応範囲を、同じ入力と同じ基準で測る。
対応率を示すときは、必ず本 ADR の分母を使う。

個々の機能の実装は扱わない。未対応の入力は除外せず、未達として残す。

## 集計の単位

（入力、出力先、形式、権限）の組を 1 件とする。

| 形式 | 出力先 |
| --- | --- |
| `command` | `wasm-gc`、`wasm`、`wasip2:cli` の 3 件 |
| `http` | `wasip2:http`（`handle` を公開する `wasi:http/proxy`）の 1 件 |
| `prove` | 出力先を持たない 1 件 |

出力先は形式から決まる。入力ごとに出力先を減らす指定はできない。同じ入力を異なる権限で
測るときは `variant` を付け、別の件として数える。

入力は `examples/` と `tests/` にある全ての `.shiki` である。`main` を持たない部品は、それを
import する入力に紐付ける。どちらにも載っていないファイルがあれば検査は失敗する。

## 分類

| 分類 | 成功の条件 | 直接生成の分母 |
| --- | --- | --- |
| `required_ok` | 直接生成し、出力と終了状態がインタプリタに一致する | 含む |
| `required_runtime_error` | 直接生成し、診断のコード、文言、位置と、それまでの出力が一致する | 別に集計 |
| `expected_compile_error` | 診断と位置が `shiki check` に一致し、成果物を残さない | 含まない |
| `intentional_unsupported` | 位置付きの、期待した診断で失敗し、成果物を残さない | 含まない |
| `proof_only` | `shiki prove` の結果が期待に一致する | 含まない |

分類とは別に、測定結果の状態を持つ。`pass` 以外は全て未達で、件数と理由を必ず残す。

| 状態 | 意味 |
| --- | --- |
| `gap` | Stage 2 が生成を拒否した |
| `legacy_fallback` | 実行系を同梱した成果物になった |
| `host_generated` | 成果物を Stage 2 以外が生成した |
| `mismatch` | 実行できたが、期待と異なる |
| `invalid_artifact` | エンジンが成果物を受理しない |
| `not_stage2` | Stage 2 を使わない CLI で測った |
| `timeout` | 生成または実行の時間切れ |
| `env_error` | 相手のサーバーや基準の実行など、環境の失敗 |

比較の基準は、実行する入力では `shiki run` のインタプリタ、コンパイルエラーでは
`shiki check --frontend stage0` とする。Stage 0 は基準を得るためだけに使い、成果物の測定には使わない。
基準を得られなかった入力は集計に一覧で示し、成功にしない。

経路の判定は出力の比較より先に行う。出力が一致しても、直接生成でなければ成功にしない。
経路は `SHIKI_PIPELINE_TRACE` の記録で判定し、同梱された実行系の有無は成果物の中身でも
独立に確かめる。

## 意図的な非対応

`target`、`operation`、`reason`、`adr`、`expected_diagnostic`、`owner`、`review_condition` の
7 項目を全て持ち、`kind` で次の 2 つを区別する。

- `impossible` その出力先の規格では実現できない。
- `out_of_scope` 実現の余地はあるが、Phase 15 では扱わない。

診断は、位置を持つだけでなく、その操作を指さなければならない。別の未対応の機能で先に止まった
場合は、意図した拒否とみなさず未達とする。

Phase 15 では次だけを認める。単なる未実装をここに加えてはならない。

| 操作 | 出力先 | 区別 | 根拠 |
| --- | --- | --- | --- |
| 接続の待ち受け（`Http.listen`、`Http.serve_once`、`WebSocket.accept`） | `wasm` | `impossible` | ADR 0337 |
| 同上 | `wasip2`、`wasm-gc` | `out_of_scope` | ADR 0337、本 ADR |
| 外向きの通信 | `wasm` | `impossible` | ADR 0337 |
| HTTP プロキシからのファイル操作 | `wasip2:http` | `impossible` | ADR 0337 |
| SQLite（`Sql`、`std.eventstore` の保存） | 3 つ全て | `out_of_scope` | 本 ADR |
| `extern "C"` の静的ライブラリ | 3 つ全て | `out_of_scope` | [ADR 0350](0350-user-extern-c-ffi.md) |

`wasip2` で HTTP の要求を受けるには `handle` を公開する。これは必須の対象である。
外向きの通信は `wasip2` と `wasm-gc` では必須の対象である。シリアルポート、プロセスの起動、
WebRTC、HTTP/3、WebSocket のクライアント、`wasm-gc` のホスト操作も、対象外とする決定が
ないため必須に置く。対象から外すには ADR を改める。

## 標準モジュール

`crates/shiki-syntax/std/` の 123 件を次に分ける。

| 区分 | 件数 | 対象 |
| --- | ---: | --- |
| `public` | 111 | 利用者が import する直下の 110 件と `std.plot.export` |
| `internal` | 10 | `std.ident`、`std.webformat`（ADR 0291）、`std.plot.export.*` の 8 件（ADR 0346） |
| `proof_only` | 2 | `std.proof.array`、`std.proof.int` |

`public` のモジュールには、その公開操作を `main` または `handle` から呼ぶ入力を紐付ける。
import、コメント、文字列、呼ばれない関数は使用とみなさない。

## 成果物

| ファイル | 内容 |
| --- | --- |
| `tests/wasm-matrix/manifest.json` | 入力、分類、権限、標準モジュールの区分 |
| `tests/wasm-matrix/classes.json` | 失敗の理由と、担当 Issue、最小の再現例 |
| `tests/wasm-matrix/gaps/` | 失敗の理由ごとの最小の再現例。`required_ok` として分母に含め、これを除いた値も示す |
| `tests/wasm-matrix/baseline/draft-issues.md` | 既存の Issue に入らない課題の案 |
| `tests/wasm-matrix/baseline/report.json` | 測定値。1 行 1 件 |
| `tests/wasm-matrix/baseline/summary.md` | 測定値から生成した集計 |

`python3 scripts/wasm_matrix.py check` は対応表を検査する。Stage 2 を必要とせず、CI で常に
実行する。`check --report` は、欠測、重複、測定後に変わった入力、証拠のない成功も検査する。
`check --strict` は、未達が 1 件でもあれば失敗する。#653 はこれを切り替えの条件に使う。

基準の測定値はその SHA の記録であり、CI では再測定しない。
