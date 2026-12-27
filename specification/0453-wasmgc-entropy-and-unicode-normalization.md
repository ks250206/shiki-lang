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

埋め込み先ではリンク前に権限を検査する。`permissions.entropy` を省略した場合、
`false` の場合、`random: true` だけを渡した場合は `SHK-B002` で停止し、ゲストを実行しない。
独自の import を渡しても検査は省略しない。

CLI のポリシーは真偽値の `random` と `clock` だけを受け付ける。ファイルを指定しない場合は
従来どおり時計だけを許可する。[ADR 0432](0432-wasmgc-clock-and-async.md) の時計と同様に、
CLI は常にインターフェースをリンクし、乱数の許可がない場合は `denyEntropyReads` を設定する。
このとき `bytes` と `v4` は Web Crypto に触れずに 2 を返す（成功は 0、乱数源の失敗は 1）。
ゲストは `Err("permission denied: Random.bytes")` または `Err("permission denied: Uuid.v4")`
を返すので、呼び出し側が `match` で処理できる。`?` で `main` から返すと、先行する出力を残して
`SHK-R011` になる。[ADR 0188](0188-aot-random-bytes-and-uuid.md) に従い、ゲストは
`bytes(0)` で権限を確認してから個数を検査する。`Random.bytes(-1)` でも拒否が優先される。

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
`4035eef4` を基点とし、macOS arm64 で初回実装と権限拒否の修正後にそれぞれ 1 回、
Stage 1 から Stage 2 を生成した。修正前後で件数は変わらず、
`scripts/selfhost_determinism.py capture` の `coreInstances` と保存した
`core.json` の `core.functions` はともに **6,585 件（+1）**。Stage 3 は今回の測定範囲外。
単体の Stage 2 から暗号サンプル、識別子、正規化を Wasm-GC に直接出力して実行した。
Stage 0 と Stage 2 で、乱数の拒否を `match` で処理できることと、
`tests/wasm-matrix/capability/random.shiki` が拒否時に `before` を出力してから
`SHK-R011` を報告することを確認した。

`scripts/wasm_matrix.py check --report` は測定器のハッシュを検証する。
Wave 2 の統合時に `scripts/wasm_matrix_run.py` を以下のように更新してから、
Wave 1 を含む基準値を一度だけ再測定する。最初の 4 引数と時計の既定値を保ち、
5 番目の引数に明示的な乱数の許可だけを渡す。拒否を伝える診断には CLI と同じヒントを付ける。

```diff
-  const [host, path, report, clock] = workerData;
+  const [host, path, report, clock, entropy] = workerData;
-    permissions: { async: true, clock: true }, denyClockReads: clock !== "allow",
+    permissions: { async: true, clock: true, entropy: true },
+    denyClockReads: clock !== "allow", denyEntropyReads: entropy !== "allow",
-    row = execute(["node", runner, WASMGC_HOST.as_uri(), artifact, report, "allow" if clock else "deny"],
+    entropy = item.get("grants", {}).get("random") is True
+    row = execute(["node", runner, WASMGC_HOST.as_uri(), artifact, report, "allow" if clock else "deny",
+                   "allow" if entropy else "deny"],
-        if message.startswith("permission denied: Clock."):
+        if message.startswith(("permission denied: Clock.", "permission denied: Random.", "permission denied: Uuid.")):
```

同じ統合時に `docs/src/target-support.mjs` の `std.text` の `wasm_gc` 欄（基点の 225 行目）を
`partial` から `full` に変更する。日英ともに正規化の `SHK-B001` という記述を削除し、
JavaScript と同じく実行環境の Unicode 版に従うことを明記する。
