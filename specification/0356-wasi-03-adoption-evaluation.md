# ADR 0356 — WASI 0.3 の採用条件の評価

- **状態** 決定: **現時点では採用を保留する**。`--target wasip2` は変えない
- **日付** 2026-12-23（調査日。版と日付はこの時点のもの）
- **対象** [#650](https://github.com/ks250206/shiki-lang/issues/650)（Phase 15.3d、親 #634）
- **比較の基点** `61854182143e9c2b20a54c6db82691bb294e9db5`（`origin/main`）
- **試作と再現手順** [benchmarks/wasm/wasi03_eval](../benchmarks/wasm/wasi03_eval/README.md)

## 決定

1. WASI 0.3 を今は採用しない。Phase 15 の完了条件にも含めない。
2. 採用するときは、独立した出力先 `--target wasip3` を加える。`wasip2` の WIT、アダプター、ABI、既定値は変えない。
3. #638 と #649 の範囲と依存関係は変えない。ただし、後で作り直さずに済むよう、下の不変条件をレビューの基準に加える。
   #649 では、共有の作業領域を中断をまたいで使わないことを、WASI 0.2 のままでも守る必要がある。

保留の理由は、仕様の未成熟ではない。仕様は公開済みで、試作も動いた。足りないのは次の点である。

- **Wasmtime が自分の WASI 0.3 実装を本番用と認めていない。** 最新の 52.0.0 と main の説明文は、いまも
  「not ready for production use」であり、0.3 だけに関わる不具合と脆弱性の修正をパッチ版で出さないと書いている。
- **ホストから取り消しを届ける手段がない。** `wasmtime serve` は期限切れの要求を取り消さず、裏で走らせ続ける。
  #649 が求める期限と取り消しを、外側からは満たせない。
- **2 つ目の実装で同じ結果にならない。** jco 1.44.0 は、試作の 4 場面のうち 3 つ目で止まった。
- **受け皿がまだない。** 状態機械（#638）と中断できる通信（#649）が Wasm になく、今 0.3 に切り替えても利点を使えない。

## 三つの軸を分ける

「WASI 0.3 に対応」という表現は、次の三つを混同しやすい。本 ADR は別々に判定する。

| 軸 | 問い | 判定 |
| --- | --- | --- |
| 仕様の公開 | 安定した文書と WIT があるか | **ある**。0.3.0 は 2026-06-11 に承認され、最新は 0.3.3 |
| エンジンの実装 | そのコンポーネントが動くか | **動く**。Wasmtime 46 以降は既定で有効。ただし既定で満たすのは 0.3.0 まで |
| 本番利用 | 実装者が保守を約束しているか | **していない**（Wasmtime）。ホスト製品ごとの主張は分かれる |

### 仕様と WIT

| 項目 | 状態 | 資料 |
| --- | --- | --- |
| WASI 0.3.0 | 2026-06-11 公開。WASI Subgroup の投票で承認 | [v0.3.0](https://github.com/WebAssembly/WASI/releases/tag/v0.3.0) |
| 0.3.1 | 2026-08-11。`map`（🗺️）と `implements`（🏷️）を必須に追加 | [v0.3.1](https://github.com/WebAssembly/WASI/releases/tag/v0.3.1) |
| 0.3.2 | 2026-10-13。必須の機能の追加なし | [v0.3.2](https://github.com/WebAssembly/WASI/releases/tag/v0.3.2) |
| 0.3.3（最新） | 2026-12-08。協調スレッド（🧵）を必須に追加 | [v0.3.3](https://github.com/WebAssembly/WASI/releases/tag/v0.3.3) |
| 今後 | 2 か月ごと。次の 0.3.4 は 2027-02-09 の予定 | [Release.md](https://github.com/WebAssembly/WASI/blob/v0.3.3/docs/Release.md) |
| 0.2 系 | 最後の公開は 0.2.12（2026-06-02） | [v0.2.12](https://github.com/WebAssembly/WASI/releases/tag/v0.2.12) |
| Component Model の非同期（🔀） | 0.3.0 で採用。コア仕様の手続きでは Component Model 自体が Phase 1 | [Concurrency.md](https://github.com/WebAssembly/component-model/blob/6dc9ecfe6ff795c9a14a167d441ac3559c8c3d72/design/mvp/Concurrency.md)、[proposals](https://github.com/WebAssembly/proposals) |

必須の機能は累積する。0.3.3 への対応を名乗るには、🗺️・🏷️・🧵 の実装も要る（[ComponentModelFeatures.md](https://github.com/WebAssembly/WASI/blob/v0.3.3/docs/ComponentModelFeatures.md)）。
rc 版（`0.3.0-rc-2026-03-15` など）は 0.3.0 と名前が一致しないため、対象にしない。

各パッケージの版はすべて `@0.3.3` で揃う。Shiki に関わる変更は次のとおり。

| パッケージ | 0.2 からの主な変更 | WIT |
| --- | --- | --- |
| `wasi:io` | 廃止。`pollable` は `future`、`input-stream` と `output-stream` は `stream<u8>` になる | [v0.3.0 の対応表](https://github.com/WebAssembly/WASI/releases/tag/v0.3.0) |
| `wasi:cli` | `run` が `async func`。標準出力は `write-via-stream(stream<u8>)` に渡す | [cli](https://github.com/WebAssembly/WASI/tree/v0.3.3/proposals/cli/wit) |
| `wasi:clocks` | `wall-clock` が `system-clock` に改名。`subscribe-duration` は `wait-for: async func` | [clocks](https://github.com/WebAssembly/WASI/tree/v0.3.3/proposals/clocks/wit) |
| `wasi:http` | `proxy` が `service` と `middleware` に。`handle: async func(request) -> result<response, error-code>` となり、`response-outparam` はない | [http](https://github.com/WebAssembly/WASI/tree/v0.3.3/proposals/http/wit) |
| `wasi:sockets` | `network` 資源を廃止。`start-*` と `finish-*` の対は 1 つの `async func` になる | [sockets](https://github.com/WebAssembly/WASI/tree/v0.3.3/proposals/sockets/wit) |
| `wasi:filesystem` | 読み書きと一覧が `stream` と `future<result>` の組を使う | [filesystem](https://github.com/WebAssembly/WASI/tree/v0.3.3/proposals/filesystem/wit) |

### エンジンとホスト

「実装」と「本番利用」の列は別の根拠による。太字の版だけを本 ADR で実行した。

| ホスト | 実装 | 本番利用についての実装者の説明 | 資料 |
| --- | --- | --- | --- |
| Wasmtime **52.0.0**（2026-12-21、最新） | 0.3.0 の WIT。`component-model-async` と `-S p3` は既定で有効。🗺️ は有効、🏷️・🧵・🚝・🚟 は無効 | `component-model-async` は Tier 1。一方 `wasmtime-wasi::p3` と `wasmtime-wasi-http::p3` は「実験的、不安定、未完成」 | [p3/mod.rs](https://github.com/bytecodealliance/wasmtime/blob/v52.0.0/crates/wasi/src/p3/mod.rs)、[http の p3](https://github.com/bytecodealliance/wasmtime/blob/v52.0.0/crates/wasi-http/src/p3/mod.rs)、[tiers](https://github.com/bytecodealliance/wasmtime/blob/v52.0.0/docs/stability-tiers.md)、[機能の状態](https://github.com/bytecodealliance/wasmtime/blob/v52.0.0/docs/stability-wasm-proposals.md) |
| Wasmtime **51.0.0**（CI が固定）、**51.0.1**（この Mac） | 同上。🗺️ も既定では無効 | 同じ説明文 | [v51.0.1](https://github.com/bytecodealliance/wasmtime/blob/v51.0.1/crates/wasi/src/p3/mod.rs) |
| Wasmtime **48.0.12**（LTS） | 0.3.0 が動く | 同じ説明文。LTS でも 0.3 だけの修正は対象外と読める | [v48.0.12](https://github.com/bytecodealliance/wasmtime/blob/v48.0.12/crates/wasi/src/p3/mod.rs)、[LTS の規則](https://github.com/bytecodealliance/wasmtime/blob/v52.0.0/docs/stability-release.md) |
| Wasmtime 46.0.0（2026-06-22） | 0.3.0 を既定で有効にした最初の版 | — | [v46.0.0](https://github.com/bytecodealliance/wasmtime/releases/tag/v46.0.0) |
| jco **1.44.0**（2026-12-18）と preview3-shim 0.15.1、Node.js 26.13.0 | 雛形の既定が 0.3.0。コンポーネントを JavaScript に変換して動かす | 本番利用についての明示は見つからなかった | [jco](https://github.com/bytecodealliance/jco/tree/jco-v1.44.0)、[shim](https://github.com/bytecodealliance/jco/blob/preview3-shim-v0.15.1/packages/preview3-shim/README.md) |
| Spin 4.4.0（2026-12-16） | Wasmtime 51.0.1 の `p3` を使い、`wasi:http@0.3.*` を扱う | 4.0 の告知（2026-06-15）が「本番で使える」と述べる。基盤の Wasmtime の説明とは一致しない | [Cargo.toml](https://github.com/spinframework/spin/blob/v4.4.0/Cargo.toml)、[告知](https://spinframework.dev/blog/announcing-spin-4-0) |
| wasmCloud 2.14.0（2026-12-16） | Wasmtime 48.0.11 の `p3` を使い、0.3 の `wasi:cli/run` と `wasi:http` を扱う | 明示は見つからなかった | [Cargo.toml](https://github.com/wasmCloud/wasmCloud/blob/v2.14.0/Cargo.toml)、[wash-runtime](https://github.com/wasmCloud/wasmCloud/blob/v2.14.0/crates/wash-runtime/README.md) |
| WasmEdge 0.19.0（2026-12-18） | `--enable-component` で Component Model の仕様テストに合格（非同期を含む）。WASI 0.2 と 0.3 のホスト実装は確認できなかった | 追跡 Issue は未完了 | [0.19.0](https://github.com/WasmEdge/WasmEdge/releases/tag/0.19.0)、[#4236](https://github.com/WasmEdge/WasmEdge/issues/4236) |
| Wasmer 7.6.0（2026-12-04） | 確認できなかった。WASI 0.2 の要望は「対応予定なし」で閉じている | — | [#4439](https://github.com/wasmerio/wasmer/issues/4439) |
| ブラウザ | コンポーネントを直接読み込めない。jco などの変換が要る。変換後に使う JSPI は Chrome 137、Firefox 153、Safari 27 以降 | 変換器に依存する | [対応表](https://github.com/mdn/browser-compat-data/blob/main/webassembly/jspi.json) |

Tier 1 なのは、非同期呼び出しの**エンジン機能**である。その上の **WASI 0.3 のホスト実装**には別の注記がある。
#650 の背景にある「Wasmtime 52 の実装は実験的」という記述は、後者について今も正しい。
main（`ff72488937dc`、2026-12-22）でも注記は残る。

採用の判断に効く Wasmtime の未解決の課題:

| 課題 | 影響 |
| --- | --- |
| [#11833](https://github.com/bytecodealliance/wasmtime/issues/11833) ホストから task を取り消す API がない | `serve` は期限切れの要求を[取り消さずに走らせ続ける](https://github.com/bytecodealliance/wasmtime/blob/v52.0.0/crates/wasi-http/src/handler.rs#L1258) |
| [#12766](https://github.com/bytecodealliance/wasmtime/issues/12766) 取り消されたホスト呼び出しは結果を返せない | 送信を取り消したとき、送れたかどうかが分からない |
| [#15080](https://github.com/bytecodealliance/wasmtime/issues/15080) Component Model の GC ABI が非同期に対応しない | 値の受け渡しは今後も線形メモリを使う |
| [#13705](https://github.com/bytecodealliance/wasmtime/issues/13705) C API が非同期に対応しない | C から組み込むホストでは使えない |

### ツールチェーン

| ツール | 本リポジトリ | 最新 | 0.3 への対応 |
| --- | --- | --- | --- |
| `wit-component`、`wit-parser` | 0.245.1（2026-02-12） | 0.264.0（2026-12-02） | **0.245.1 のままで非同期の component を符号化でき、Wasmtime 48・51・52 で動いた** |
| `wasmparser` | 0.245.1（依存先には 0.264.0 もある） | 0.264.0 | `cm-async` の検証は 0.245.1 では既定で無効。1.252.0（crate は 0.252.0）から既定で有効 |
| `wasm-encoder` | 0.245.1（同上） | 0.264.0 | コアモジュールの出力には影響しない |
| `wat` | 1.264.0（`default-features = false`） | 1.264.0 | Shiki の設定では `component-model` 機能が無効で、**component のテキストは読めない**（[Cargo.toml](../crates/shiki-cli/Cargo.toml) の 38 行と 260 行）。今はコアモジュールの WAT だけを組み立て、component 化は `wit-component` が行うため、`wasip3` でも必須ではない。読むにはこの機能を有効にする |
| `wasm-tools` CLI | 使わない | [1.264.0](https://github.com/bytecodealliance/wasm-tools/releases/tag/v1.264.0) | 試作の検証だけに使った。1.264.0 は `async_cancel.wat` を読めるが、1.245.1 は現在の書式を読めない |
| `wit-bindgen` | 0.57.1（間接の依存だけ） | [0.64.1](https://github.com/bytecodealliance/wit-bindgen/releases/tag/v0.64.1)（2026-12-11） | Shiki は使わない |
| `wasmtime-wasi` | 依存しない。CLI を外部のプロセスとして使う | [52.0.0](https://docs.rs/wasmtime-wasi/52.0.0/wasmtime_wasi/p3/index.html) | ホストの表を参照 |
| Rust `wasm32-wasip3` | 使わない | Rust 1.100.0 から安定版で配布。Tier 2 | [Rust の資料](https://doc.rust-lang.org/nightly/rustc/platform-support/wasm32-wasip3.html)。CI では試験していないと書かれている |

`wasmtime` と `wasmtime-wasi` の crate は `Cargo.lock` にない。Cranelift の内部 crate（51.0.2）があるだけである。
ツールチェーンは採用の障害にならない。

## 試作の結果

`async_cancel.wat` は、呼び出し先と呼び出し元の 2 つの component を組み合わせた、WASI 0.3.0 の
コマンドである。Shiki のコンパイラは使っていない。呼び出し先のフレームを **Wasm GC の構造体**に置き、
表の番号だけを task の `i32` の文脈スロットに入れる。#638 が作るフレームの形に合わせた。

**既定の設定で実行した。** 0.3 と非同期のためのフラグは要らない。

```console
$ wasmtime run benchmarks/wasm/wasi03_eval/async_cancel.wat
concurrent: fast then slow, overlapped, cleanup 2323
cancel in flight: cancelled-before-returned, cleanup 123
cancel after return: returned, value kept, cleanup 23
cancel before start: cancelled-before-started, no cleanup
live frames: 0
```

`cleanup` の数字は後始末の順序である。1 は内側のタイマーを実際に取り消したことを示す。2 と 3 は、subtask と
waitable set を破棄し、フレームを表から外した後に付ける印で、内側と外側の `defer` の順序を模したものである。
実際の `defer` を動かしたわけではない。
Wasmtime 48.0.12、51.0.0、51.0.1、52.0.0（macOS arm64）で、すべて同じ出力と終了コード 0 になった。

| 場面 | 観測した動作 |
| --- | --- |
| 800 ms と 400 ms の待機を同時に開始 | 短い方が先に完了し、合計は 1200 ms 未満。GC の値は中断の後も使えた |
| 60 秒の待機を 20 ms 後に取り消し | `subtask.cancel` の中で後始末が 1 度だけ走り、`CANCELLED_BEFORE_RETURNED`（4）を返した。結果の領域は書き換わらない |
| 完了した後の取り消し | `RETURNED`（2）を返し、**値も届く** |
| 開始する前の取り消し | `CANCELLED_BEFORE_STARTED`（3）。呼び出し先は 1 命令も動かない |

次の制約も実測した。エラー文は 4 つの版で同じである。

| 操作 | 結果 |
| --- | --- |
| 同じ subtask を 2 度取り消す | トラップ（`` `subtask.cancel` called after terminal status delivered ``） |
| waitable set に入れたまま取り消す | トラップ（`waitable cannot be used synchronously while added to a waitable set`） |
| 非同期の `subtask.cancel` | 検証で拒否。仕様で未採用の 🚝 が要る。**使えるのは、相手が終わるまで呼び出し元を止める同期の取り消しだけ** |
| 同期の `stream.write` | 検証で拒否。同じく 🚝 が要る |
| `-S p3=n`、`-W component-model-async=n`、`-W gc=n` | それぞれ起動前に失敗する |
| import の名前を `@0.3.3` に変える | 動く。名前の版が互換と扱われただけで、0.3.3 が必須とする 🧵 への対応を示すものではない |

**jco 1.44.0** では、最初の 2 つの場面の出力だけが一致した。3 つ目（完了した後の取り消し）の行を出す前に、
試作の検査が `unreachable` でトラップし、終了コード 1 で止まった（[記録](../benchmarks/wasm/wasi03_eval/results/macos-arm64.json)の `jco`）。
4 つ目の場面には達していない。どの検査が外れたか、原因が jco にあるかは特定していない。
Wasmtime の 4 つの版は全場面を通るため、2 つの実装の結果が一致するとはまだ言えない。

試していないもの: `wasi:http` と `wasi:sockets` の 0.3、`stream` の途中での取り消し、Linux と Windows、
Spin と wasmCloud 上での実行、性能。

## 再評価の条件

次の G1〜G5 を**すべて**満たしたとき、`--target wasip3` の実装 Issue を作る。
「WASI 0.3.x が公開された」「Wasmtime で動いた」だけでは満たさない。

| 条件 | 判定方法 | 現在 |
| --- | --- | --- |
| **G1 保守の約束** | CI が固定する Wasmtime の版について、公式の文書が `wasmtime-wasi` と `wasmtime-wasi-http` の WASI 0.3 実装を**本番利用の対象と明記**し、不具合と脆弱性の修正をパッチ版で出すと**約束している**。注記が消えただけでは満たさない | **未達**（52.0.0 と main は、どちらも否定している） |
| **G2 外側からの取り消し** | ホストが要求の期限切れと切断を task に伝え、後始末が 1 度だけ走ることを `wasmtime serve` で確かめられる（#11833 の解決か同等の機能） | **未達** |
| **G3 2 つ目の実装** | Wasmtime を基盤にしないホスト 1 つ以上で、試作の全場面が一致する | **未達**（jco 1.44.0 は 4 場面中 2 場面） |
| **G4 受け皿の完成** | #638 と #649 が完了し、下の不変条件をテストで確かめている | **未達**（着手前） |
| **G5 実現可能性** | コンパイラから切り離した試作で、GC のフレームを持つコマンドと HTTP ハンドラーを、その時点で固定する `wit-component` で符号化できる。目標とする WASI の版で採用済みの機能だけを使い、G1 の版の既定の設定で動く | **一部**（コマンドは達成。HTTP は未試行） |

再評価の時期は、(a) Wasmtime の注記が変わったとき、(b) #649 が完了したとき、(c) Wasmtime の次の LTS が
出たとき、のうち最も早いものとする。LTS は 12 の倍数の版で、次は 60 になる。月 1 回の公開が続けば
2027 年 8 月ごろと見込む。そのときの手順は次のとおり。

```sh
python3 benchmarks/wasm/wasi03_eval/run.py --require --wasmtime PATH --wasm-tools PATH --jco PATH
```

G1 だけが長く満たされず、利用者が Spin など特定のホストで 0.3 を必要とする場合は、対象のホストを限った
実験用の出力先を別の ADR で検討する。

## 採用するときの計画

`--target wasip3` を加え、`wasip2` を残す。`wasip2` の廃止はこの計画に含めない。

| 部分 | 方針 |
| --- | --- |
| Core と状態機械 | #638 の結果を共有する。0.3 専用の lowering を作らない |
| コアモジュール | `wasmgc.shiki` を共有し、入口だけを変える。非同期の入口は**コールバック方式**（`[async-lift]` と `[callback]`）にする。試作の `stackless_core.wat` がこの形で、固定中の `wit-component` 0.245.1 で符号化できる |
| アダプター | `backend/wasip3/` を新設し、`wasip2/` の WAT を条件分岐で共用しない |
| 目標の版 | 0.3.0 の WIT から始める。🧵 などの新しい必須機能は使わない |
| 権限 | ADR 0312・0335・0337 のポリシーをゲスト側で調べる。0.3 では `network` 資源がないため、ホストの設定だけに頼らない |
| 識別 | `--target`、ABI の報告、キャッシュの鍵を `wasip2` と分ける。自動で切り替えない |
| 検証 | 同じ入力を 2 つの出力先で実行し、出力、診断、後始末の順序を比べる |

実装の完了条件（着手の条件ではない）は、Shiki が直接生成したコマンドと HTTP ハンドラーが、採用済みの機能だけを
使って既定の設定で動き、`wasip2` の結果と一致することとする。

最初の実装は、標準出力だけのコマンド、時計、HTTP ハンドラー、socket、ファイルの順に進める。
rc 版の WIT は受け付けない。

## #638 への影響

**設計の変更は不要。** ADR 0351 の「フレームと poll」の方式は、0.3 のコールバック方式とそのまま対応する。

| ADR 0351 の規約 | WASI 0.3 での対応 |
| --- | --- |
| `Start` の取り消しは何も実行しない | `CANCELLED_BEFORE_STARTED` |
| `now = CANCEL` の poll で後始末を行い `Gone` を返す | `TASK_CANCELLED` を受け、後始末の後に `task.cancel` を呼ぶ |
| 保留は状態を返して呼び出し元へ戻る | コールバックが `WAIT` と waitable set を返す |
| `defer` の中で `await` できない | 取り消しは同期なので、後始末が中断すると呼び出し元の component が止まる |
| `Done` と `Gone` の取り消しは何度でもよい | **一致しない**。`subtask.cancel` の 2 度目はトラップする |

#638 で守る不変条件:

1. **スタックに状態を残さない。** 中断のたびにフレームを保存し、最も外側の入口まで戻る。0.3 で取り消しを
   受け取れるのは、[コールバック方式で待機ループに戻った task だけ](https://github.com/WebAssembly/component-model/blob/6dc9ecfe6ff795c9a14a167d441ac3559c8c3d72/design/mvp/Concurrency.md#cancellation)である。JSPI や stack switching を前提にしない。
2. **実行器を「進められるだけ進めて戻る」関数にする。** 結果は「完了」か「待機中」とし、待機の本体は外側の
   駆動部に置く。0.2 の駆動部は `poll` を呼んで繰り返し、0.3 の駆動部は `WAIT` を返す。実行器の奥で
   ホストの待機を呼ばない。
3. **待つ理由を出力先に依存しない値で表す。** 時刻、子 task、外部の事象の番号に限る。`wake: Int` だけでは
   通信の完了を表せないので、外部の事象を加える余地を残す。`pollable` や waitable のハンドルをフレームに入れない。
4. **フレームは GC の値として持ち、外へは整数の番号を渡す。** 0.3 の文脈スロットは `i32` で、GC の参照を入れられない。
   番号の表は、完了と取り消しの両方で必ず空ける。
5. **完了と取り消しの競合では、遅れて届いた値を捨てずに解放する。** 取り消しは `RETURNED` を返しうる。
   `select` の敗者と期限切れの子の値は、採用せずに 1 度だけ解放する。
6. **外側の取り消しは 1 度だけにする。** Shiki の取り消しは何度行ってもよいが、ホストへの取り消しと破棄は
   アダプターが状態を見て 1 度に限る。
7. **準備ができた事象は、集めてから引数の順に処理する。** 0.3 では複数の事象が届く順序は非決定的である。
   届いた順に再開すると、ADR 0351 の `select` の決まり方が変わる。
8. **実行器の状態を最も外側の task ごとに分ける。** 0.3 の 1 つのインスタンスは複数の要求を同時に扱う。
   ある要求の子を別の要求の task の中で進めない（仕様の [guest task affinity](https://github.com/WebAssembly/component-model/blob/6dc9ecfe6ff795c9a14a167d441ac3559c8c3d72/design/mvp/Concurrency.md#guest-language-task-affinity)）。

2 と 3 は、#638 の「待機の仕組みは #647 と #649 が使える形にする」を具体化したものである。
#647 の `Channel` はゲスト内のキューとして実装し、`stream` に置き換えない。同じインスタンスの中で
`stream` の両端を読み書きすると、現在の仕様では[トラップする](https://github.com/WebAssembly/component-model/blob/6dc9ecfe6ff795c9a14a167d441ac3559c8c3d72/design/mvp/Concurrency.md#todo)場合がある。

## #649 への影響

**範囲と依存関係の変更は不要。** 完了条件にある「待機の仕組みを WASI 0.2 の型から分離する」を維持する。
ただし、現在のアダプターには、中断を入れる時点で必ず直す箇所がある。0.3 のためだけの変更ではない。

| 現在の実装 | 問題 | #649 での扱い |
| --- | --- | --- |
| `$begin` が呼び出しごとに作業領域を先頭から再利用する（定義は [adapter.wat](../crates/shiki-cli/src/backend/wasip2/adapter.wat) の 75〜78 行、通信での前提は [network.wat](../crates/shiki-cli/src/backend/wasip2/network.wat) の冒頭） | 操作の途中で中断し、別の task が操作を始めると領域が上書きされる | **変更が必要**。中断の前にゲストへ複写するか、操作ごとに領域を持つ |
| `$http` が要求から応答の本文までを 1 つの同期関数で行う（`http.wat`） | `pollable.block` の間、他の task が進まない | **変更が必要**。開始、進行、完了、破棄に分ける |
| `$request`、`$outparam`、`$sent` がグローバル（`http.wat`） | 0.3 では 1 つのインスタンスに要求が重なる。`wasmtime serve` の既定は、0.2 が 1 件、0.3 が 16 件 | 0.2 では動く。要求ごとの記録にまとめておくと、0.3 で作り直さずに済む |

#649 で守る不変条件:

1. **共通の操作は `開始 → 準備完了の通知 → 完了` と `取り消し` だけにする。** 0.2 は `subscribe` と `poll`、
   0.3 は非同期呼び出しの subtask で実装する。`pollable` の親子関係と `drop` の順序は 0.2 のアダプターの中に閉じる。
2. **渡した領域は、操作が決着するまで動かさず、再利用しない。** 0.3 では、ホストが後から結果を書き込む。
   取り消しを要求しただけでは決着しない。
3. **取り消した送信の結果を「送っていない」と報告しない。** 送信の途中で取り消すと、届いたかどうかは
   分からない（#12766）。期限切れと取り消しのエラーに、この区別を残す。
4. **応答の公開と task の終了を分ける。** 0.3 では `handle` が応答を返した後も、同じ task が本文の `stream` を
   書き続ける。公開は 1 度だけとし、公開後の失敗は `stream` と trailers の側で伝える。
5. **本文を分割して扱える形にする。** 今は 16 MiB まで溜める。公開 API を変える必要はないが、
   内部の操作は「一部だけ書けた」を扱い、`stream` の書き込み結果に合わせる。
6. **期限と切断は、ゲストの中で処理する。** 0.3 に移っても、Wasmtime が自動で取り消しを届けるとは仮定しない（G2）。

## 維持するもの

コンパイラ、ランタイム、`--target wasip2`、WIT、ABI の版、Stage 0 の凍結ファイル、`Cargo.lock` は変更していない。
追加したのは本 ADR と `benchmarks/wasm/wasi03_eval/` だけである。試作は CI に組み込んでいない。
CI の Wasmtime 51.0.0 でも動くことは手元で確認した。
