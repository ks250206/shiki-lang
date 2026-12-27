# ADR 0453 — Wasm-GC の OS 乱数権限と Unicode 正規化

- **状態** 採択
- **日付** 2026-12-27
- **対象** [#824](https://github.com/ks250206/shiki-lang/issues/824)、[#818 の判断 4](https://github.com/ks250206/shiki-lang/issues/818)

## OS 乱数を許可する境界

`std.random` のシード付き疑似乱数は再現可能な計算であり、既定で有効な
`shiki:random` を引き続き使う。OS 乱数を読む命令に到達する Wasm-GC コマンドだけが
`shiki:entropy` を import する。コンパイラは Shiki の `Async` と `Random` の効果を検査する。

| 実行方法 | OS 乱数を許可する設定 |
|---|---|
| CLI | `shiki run examples/crypto.shiki --target wasm-gc --policy policy.json`、内容は `{"random":true}` |
| Node.js、ブラウザー、Fetch | `permissions: { async: true, entropy: true }` |

ホストはリンク前に権限を検査する。許可を省略した場合、`false` の場合、埋め込み先が
`random: true` だけを渡した場合は `SHK-B002` で停止し、ゲストを実行しない。
独自の import を渡しても検査は省略しない。CLI のポリシーは真偽値の `random` と
`clock` だけを受け付ける。ファイルを指定しない場合は従来どおり時計だけを許可する。
`std.nanoid` は乱数を、`ulid.new()` は時計と乱数の両方を使う。

- `Random.bytes(n)` は符号付き 64 ビットの引数を 32 ビットに縮める前に検査する。
  0〜65,536 の範囲外は `Err("expected a random byte count of 0..65536")`。
  0 は空配列で、Web Crypto を呼ばない。最大値も 1 回の `getRandomValues` の上限内に収まる。
  ホストの `bytes(n)` はインスタンスごとにバッファを用意し、ゲストは中断せずに
  `byte(i)` で順に読み取る。読み取ったバイトを消去する。
- `Uuid.v4()` は `v4()` が同じ乱数源から 16 バイトを読み、バージョンを 4、
  バリアントの上位 2 ビットを 10 に設定する。小文字の文字列を既存の UTF-8 ブリッジで返す。
- Web Crypto の呼び出しに失敗した場合はどちらも `Err("OS entropy unavailable")` を返す。
  疑似乱数には切り替えない。

Rust の seed エミッターにこれらの操作の実装はない。ソースツリーの CLI は時計と同様に
直接出力を行う Shiki エミッターを使う。配布用の manifest は実際の import から必要な権限を列挙する。

## 正規化の表と上限

[ADR 0385](0385-unicode-normalization.md) を改訂した。`std.text` の NFC、NFD、NFKC、NFKD と
各 `is_*` は、JavaScript と Wasm-GC で同じ `String.prototype.normalize` の実装を呼ぶ。
Unicode の版は Node.js またはブラウザーに従う。実行環境より後の版で追加された文字は
Unicode 18.0.0 の表を使うインタプリタ、Native、WASI と結果が異なり得る。

正規化に到達するときだけ、既定で有効な `shiki:unicode.call` を import する。
[ADR 0371](0371-wasm-static-codecs.md) のパケット転送を共用し、文書形式の権限とは独立させる。
JavaScript と共通の `normalization.mjs` が変換の入力と結果をそれぞれ UTF-8 で 1 MiB までに制限する。
検査にはこの上限を設けない。文字列の比較やキーには暗黙の正規化を加えない。

## 測定と統合

[ADR 0446](0446-v013-final-gate-and-measurements.md) の v0.13.0 基準は 6,584 件。
`4035eef4` を基点とし、macOS arm64 で Stage 1 から Stage 2 を 1 回生成した。
`scripts/selfhost_determinism.py capture` の `coreInstances` と保存した
`core.json` の `core.functions` はともに **6,585 件（+1）**。Stage 3 は今回の測定範囲外。
単体の Stage 2 から暗号サンプル、識別子、正規化を Wasm-GC に直接出力して実行した。

`scripts/wasm_matrix.py check --report` は測定器のハッシュを検証する。
Wave 2 の統合時に `scripts/wasm_matrix_run.py` の次の 2 行を差し替えてから、
Wave 1 を含む基準値を一度だけ再測定する。最初の 4 引数と時計の既定値を保ち、
5 番目の引数に明示的な乱数の許可だけを渡す。

```diff
-    permissions: { async: true, clock: true }, denyClockReads: clock !== "allow",
+    permissions: { async: true, clock: true, entropy: workerData[4] === "allow" }, denyClockReads: clock !== "allow",
-    row = execute(["node", runner, WASMGC_HOST.as_uri(), artifact, report, "allow" if clock else "deny"],
+    row = execute(["node", runner, WASMGC_HOST.as_uri(), artifact, report, "allow" if clock else "deny", "allow" if item.get("grants", {}).get("random") is True else "deny"],
```
