# ADR 0363 — Wasm の出力先別の対応表と判定基準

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
| `required_ok` | 直接生成し、実行の結果がインタプリタに一致する | 含む |
| `required_runtime_error` | 直接生成し、診断を含む実行の結果がインタプリタに一致する | 別に集計 |
| `expected_compile_error` | Stage 2 の診断が基準に一致し、成果物を残さない | 含まない |
| `intentional_unsupported` | Stage 2 が、その操作を指す期待した診断で直接拒否し、成果物を残さない | 含まない |
| `proof_only` | `shiki prove` の結果が期待に一致する | 含まない |

分類とは別に、測定結果の状態を持つ。`pass` 以外は全て未達で、件数と理由を必ず残す。

| 状態 | 意味 |
| --- | --- |
| `gap` | Stage 2 が生成を拒否した |
| `legacy_fallback` | 同梱の実行系への切り替えを試みた。同梱した成果物を公開したかどうかを問わない |
| `host_generated` | 成果物を Stage 2 以外が生成した |
| `mismatch` | 実行できたが、期待と異なる |
| `invalid_artifact` | 成果物が出力先や経路の記録と合わない、またはエンジンが受理しない |
| `not_stage2` | Stage 2 を使わない CLI で測った、または Stage 0 が答えた |
| `timeout` | 生成または実行の時間切れ |
| `env_error` | 相手のサーバーや基準の実行など、環境の失敗 |

比較の基準は、実行する入力では `shiki run` のインタプリタ、コンパイルエラーでは
`shiki check --frontend stage0` とする。Stage 0 は基準を得るためだけに使い、成果物の測定には使わない。
基準を得られなかった入力は集計に一覧で示し、成功にしない。

インタプリタに必要な機能が組み込まれていない場合（`requires a CLI built with …`）の出力も、
基準とは認めない。

### 経路と成果物

経路の判定は出力の比較より先に行う。出力が一致しても、直接生成でなければ成功にしない。
経路は `SHIKI_PIPELINE_TRACE` の記録で判定し、次を記録とは独立に確かめる。

- 経路の記録の `command` が `build`、`target` が測定中の出力先である。
- ファイルの先頭 8 バイトが、`wasm` と `wasm-gc` では module、`wasip2` では component を示す。
- ファイルの大きさが、記録された公開バイト数に等しい。
- アダプターの `world` が、`wasip2:cli` では `command`、`wasip2:http` では `proxy` である。成果物の
  中の `wasi:cli/run` または `wasi:http/incoming-handler` とも一致する。module にはアダプターがない。
- 成果物の中に、同梱された実行系がない。

切り替えの試行と、同梱した成果物の公開は別に数える。試行には、同梱した成果物を公開したものと、
切り替えにも失敗して何も公開しなかったものがある。どちらも未達である。

基準の測定では、試行は 300 件で、全て `wasm` である。252 件が同梱した成果物を公開し、48 件は切り替えにも
失敗した。48 件のうち 21 件は意図的な非対応、26 件は `required_ok`、1 件は `required_runtime_error` である。

### 実行の結果

次の全てが完全に一致したときに限り、結果が一致したとみなす。

- 標準出力
- JSON の診断を除いた標準エラー。診断のほかに出た警告も差である
- 終了コード。134 と 1 は一致しない
- 診断のコード、文言、ファイル、開始と終了の位置。ファイルは入力からの相対で比べ、ファイル名の
  ない診断は、名前のある診断と一致しない
- 権限を与えたディレクトリに実行後に残ったファイルの名前と内容

「成果物を残さない」は、ファイルがないことを指す。0 バイトのファイルも成果物である。

### コンパイルエラー

`shiki check` と `shiki build` は、Stage 2 が受理したプログラムも、Stage 2 が `SHK-T001` などで拒否した
プログラムも Stage 0 に引き渡すことがあり、どちらが診断を出したかを記録しない。そこで、単独の Stage 2 の
実行ファイルで `check` を実行し、その診断を記録する。環境変数 `SHIKI_STAGE2_HANDOFF` を渡さないため、
引き渡す相手がなく、診断は必ず Stage 2 のものになる。`build` の診断が単独の Stage 2 の診断と、コード、
文言、ファイル、位置の全てで一致しない入力は、利用者に見える診断が正しくても `not_stage2` とする。

## 意図的な非対応

`target`、`operation`、`reason`、`adr`、`expected_diagnostic`、`owner`、`review_condition` の
7 項目を全て持ち、`kind` で次の 2 つを区別する。

- `impossible` その出力先の規格では実現できない。
- `out_of_scope` 実現の余地はあるが、Phase 15 では扱わない。

成功とするのは、Stage 2 が自分でその操作を拒否したことを、経路の記録が示す場合だけである。

- 経路の記録がある。`actualRoute` は `unsupported` で、最初の拒否は `stage2` がその操作について行う。
- 切り替えを試みていない。切り替えに失敗した後で正しい診断が出ても、`legacy_fallback` として未達にする。
- 診断のコードが `expected_diagnostic` に等しい。文言にコードが含まれるだけでは足りない。
- 文言が操作の名前を含む。別の未対応の機能で先に止まった場合は、意図した拒否とみなさない。
- 位置がその操作を指す。

操作の位置は次のとおりとする。

| 操作の種類 | 位置 |
| --- | --- |
| 呼び出し（`Tcp.connect` など） | その呼び出し。標準モジュールを通す場合は、同じ名前の関数の呼び出し |
| 効果（`FileSystem`） | 効果を宣言する関数の名前、または宣言の中の効果の名前 |
| `extern "C"` | 宣言した外部関数の名前 |

`wasi:http/proxy` にはファイルシステム自体がなく、拒否の対象は個々の呼び出しではなく `FileSystem`
という効果である。したがって、`wasip2:http` の `FileSystem` の拒否が、その効果を宣言する `handle` の
名前を指すことは、上の規則を満たす。効果を宣言しない関数を指した場合は満たさない。

Phase 15 では次だけを認める。単なる未実装をここに加えてはならない。`scripts/wasm_matrix.py` は、
この表を（出力先、操作、区別、ADR）の組の一覧として持ち、一覧にない組を対応表の検査で拒否する。
加えるには、この表も改める。

| 操作 | 出力先 | 区別 | 根拠 |
| --- | --- | --- | --- |
| 接続の待ち受け（`Http.listen`、`Http.serve_once`、`WebSocket.accept`） | `wasm` | `impossible` | ADR 0337 |
| 同上 | `wasip2`、`wasm-gc` | `out_of_scope` | ADR 0337、本 ADR |
| 外向きの通信（`Ai.embed`、`Http.get`、`Http.send`、`Http3.request`、`Tcp.connect`、`Tcp.exchange`、`WebRtc.loopback`、`WebSocket.connect`） | `wasm` | `impossible` | ADR 0337 |
| 型付き `std.cli.parse` が使う `Cli.args`（呼び出し位置は `cli.parse()`） | `wasm-gc` | `out_of_scope` | [ADR 0457](0457-cli-parse-static-schema.md) |
| HTTP プロキシからのファイル操作（`FileSystem`） | `wasip2:http` | `impossible` | ADR 0337 |
| SQLite（`Sql.query_int`、`Sql.transaction`、`std.eventstore` が使う `EventStore.load`） | 3 つ全て | `out_of_scope` | 本 ADR |
| `extern "C"` の静的ライブラリ | 3 つ全て | `out_of_scope` | [ADR 0350](0350-user-extern-c-ffi.md) |

[ADR 0459](0459-wasip2-hostname-https-and-web-client.md) により、`examples/web/client.shiki` の
`Http.connect` は仮想クライアントを作る。Preview 1 では最初の `web.send` で通信を拒否するため、
その呼び出し位置と診断中の `Http.send` を検査する。対象、分類、必須件数は変わらない。

`wasm` の通信は、権限の有無にかかわらず静的に拒否する。WASI Preview 1 には、ソケットを作る、または
接続する呼び出しがなく、生成とリンクの時点で利用できる機能が存在しない。権限の方針（policy）は、
存在する機能の使用を実行時に許すかどうかを決めるものであり、存在しない機能には働かない。
ADR 0312 の検査も、空でない `network` の許可を持つ policy を Preview 1 では拒否する。したがって、
`capability/http-client.shiki` と `capability/tcp-client.shiki` の `denied` は、`wasm` では実行時の
`permission denied` ではなく、権限を与えた場合と同じコンパイル時の拒否を期待する。`wasip2` と `wasm-gc` では機能が存在するため、
同じ `denied` は `required_runtime_error` のままである。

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
import、コメント、文字列、呼ばれない関数は使用とみなさない。全ての出力先で `intentional_unsupported`
となる入力と、引数によって実行する処理が変わる入力は、モジュールの代表にできない。

さらに測定では、`shiki profile` で入力を実行し、その操作が 1 回以上呼ばれたことを記録する。実行された関数の
名前、ファイル、開始位置を、`crates/shiki-syntax/std/` にあるモジュールのソースと照合する。入力自身の関数は、
ファイル名がモジュールと同じでも数えない。列挙子は関数ではないため、`std.order` では、作った値の型のメソッドが
呼ばれたことで確かめる。`shiki profile` は標準入力を
許可できないため、`std.cli` では、許可のない実行が `Cli.read_line` で止まることで確かめる。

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
実行する。`check --report` は、欠測、重複、測定後に変わった入力とハーネスも検査する。保存された判定は
信用せず、全ての件について、記録した証拠から状態、理由、比較の結果、失敗の分類を計算し直して照合する。
入力、出力先、形式、権限も対応表と照合し、ダイジェストは 64 桁の SHA-256 に限る。

出力は先頭の 600 文字と、全体のバイト数、ダイジェスト、省略の有無を記録する。省略がなければ、本文は
バイト数とダイジェストの両方に一致しなければならない。省略があれば、本文はちょうど 600 文字で、全体は
それより長くなければならない。公開した成果物の大きさは正の整数に限る。
`check --strict` は、未達が 1 件でもあれば失敗する。#653 はこれを切り替えの条件に使う。

Stage 2 は、CLI に組み込まれた `program.o` と、単独の実行ファイルのダイジェストを別々に記録する。
生成の測定に使うのは前者、コンパイルエラーの検査に使うのは後者である。`program.o` の定数の領域が、
CLI と単独の実行ファイルの両方にそのまま存在することも確かめる。

中断した測定を再開するとき、CLI、道具の版、実行時の指定、制限時間、ハーネスのどれかが変わっていれば、
以前の結果を使わない。

基準の測定値はその SHA の記録であり、CI では再測定しない。
