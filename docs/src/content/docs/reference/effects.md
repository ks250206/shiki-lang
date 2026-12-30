---
title: エフェクト・権限・乱数
description: 13 種類の組み込みエフェクトを型検査と実行権限に分け、処理を差し替えられる範囲と、ハッシュ・UUID・擬似乱数の使い分けを示します。
---

## 型検査が確認すること

`effects` は、その関数が使ってよい操作の上限です。必要なエフェクトが呼び出し元の宣言から漏れていると、`shiki check` が `SHK-E001` を返します。宣言に含めた操作を実際に使う義務はありません。

[高階関数](../../guide/effects/)では `effects { | e }` を使ってコールバックのエフェクトを呼び出し元へ伝えられます。複数のコールバックで同じ行変数を使えば、必要なエフェクトの和集合になります。事前条件や事後条件には副作用のある呼び出しを書けません。

`Console.capture` と `Console.handle` は、同期関数内の `print` と `println` を捕捉できます。ほかのエフェクトは呼び出し側に残ります。標準インタプリタでは [独自のエフェクトを宣言し、同期関数や非同期タスクで処理する](../../guide/host-effects/)こともできます。継続を値として取り出す API はありません。

テストでは `Clock.handle`、`Random.handle`、`Http.handle`、`Http.handle_request`、`Fs.handle_read`、`Fs.handle_read_bytes` で対象の操作を差し替えられます。例えば `Http.request` を差し替えても、同じタスク内の TCP 接続には `Network` と実行時の許可が必要です。

## 操作を許可すること

下表は標準インタプリタでの代表例です。`await` を使う操作は、各行のエフェクトに加えて `async fn` と `Async` を必要とします。ポリシーは `shiki run main.shiki --policy policy.json` のように渡します。

> **注意**: パッケージの `shiki.toml` に記載する `[capabilities]` / `[permissions]` は、`shiki add` でのレビュー用に示す**自己申告のメタデータ専用**であり、**実行時権限を一切付与しません**。実行時のアクセス許可は厳密に `--policy` によってのみ制御されます。

| エフェクト | 代表的な操作 | 実行時に必要な指定 |
| --- | --- | --- |
| `Async` | `Task.join`、`Task.zip`、`Task.all`、`Task.timeout`、`Channel.new` | タスクの操作自体に追加の許可は不要。子の操作にはそれぞれの許可が必要 |
| `Console` | `print`、`println`、`Cli.stdin` | 標準出力に追加指定は不要。標準入力には `--stdin` |
| `Clock` | `Clock.now_millis`、`Clock.monotonic_nanos`、`Task.sleep` | 追加指定は不要 |
| `Random` | `Uuid.v4`、`Random.bytes` | `random` を `true` に設定 |
| `Environment` | `Env.get`、`Env.list`、`Sys.platform`、`Sys.cwd` | `Env` は `environment` に変数名を、`Sys` は [`system` に項目名](../../guide/system/)を列挙 |
| `FileSystem` | `Fs.read_text`、`Fs.write_bytes`、`Fs.rename`、`Fs.remove`、`Fs.create_temp_dir` | [`files` の `root` と許可（`read`・`create`・`modify`）](../../guide/files/)。一時項目には [`files.temp`](../../guide/system/) も必要 |
| `Network` | `Http.get`、`Https.get`、`Http.serve_once`、`Http.shutdown`、`Smtp.send`、`std.web` の[ストリーミング](../../guide/http-streaming/) | [接続と待受の許可](../http/)。操作に応じて `network`、[`https_hosts`](../http/#ホスト名で許可する-https)、`tls`、`dns`、`listen`、`tcp_listen`、`smtp` |
| `Database` | `Sql.query_params`、`Sql.transaction_params`、`Db.query`、`Db.execute`、`Db.begin` | インメモリの `sqlite`、[永続データベースの database](../../guide/database/)、`databases`（SQLite・PostgreSQL、ADR 0102。[ライブラリの SQL](../../guide/database/) は `statements_from`） |
| `Process` | `Process.run`、`Process.spawn`、`process.start`、`Signal.next` | [実行ファイルと引数](../../guide/async/)を順に `processes`、`spawns`、[`starts`](../../guide/process/) に指定。シグナルは [`signals`](../../guide/system/) に名前を列挙 |
| `Serial` | `Serial.open`、`Serial.read`、`Serial.write` | [使用するポート名](../../guide/serial/)を `serial_ports` に列挙 |
| `LLM` | `Ai.generate`、`Ai.embed`、`Ai.embed_batch`、`Ai.stream` | `Network` の宣言と `network` の許可に加えて [操作ごとの接続設定](../../guide/ai-services/) |
| `State` | `Cell.new`、`Cell[T]` の `get`・`set`・`update`・`replace`（[共有される可変状態](../../guide/functions/#共有される可変状態cell)） | 追加指定は不要 |
| `Unsafe` | `C.abs`、`extern "C"`、`Wit.apply`、`Wit.call` | [C 関数](../../guide/async/)は `c_abs`・`c_functions`、[WIT](../../guide/wit/) は `wit`・`wit_modules` |

現在の検査では、時計の読み取りと明示的な待機の `Task.sleep` に `Clock` が必要です。`Task.timeout` で期限を与えること自体は `Async` に含まれます。時間や実行順序への依存がすべて `Clock` に現れるわけではありません。

### 乱数の例で検査と実行を比べる

```shiki title="uuid.shiki"
async fn main() effects { Async, Console, Random } {
  println(await Uuid.v4())
}
```

```text title="実行結果"
Err("permission denied: Uuid.v4")
```

1. `Random` を外して `shiki check uuid.shiki` を実行すると、型検査の段階で拒否されます。
2. `Random` を戻すと型検査を通過します。`shiki run uuid.shiki` だけで実行した結果が上の `Err` です。
3. `{"random":true}` を `policy.json` に保存し、`shiki run uuid.shiki --policy policy.json` で実行すると、OS の乱数を使った UUID v4 が `Ok` に入ります。

実行前に必要な権限やポリシーの過不足を確かめるには、`shiki policy explain` と `shiki policy check --policy policy.json --target <interpreter|native|wasm|wasm-gc|wasip2>` を使います（[コマンドと診断](../cli/#ポリシー診断shiki-policy-explain--shiki-policy-check--shiki-policy-bundle)）。静的に具体値を確定できないパスや接続先は推測せず `unknown` として報告されます。ハンドラ解析は関数内のみを対象とする保守的な方式で、先に評価される引数式やヘルパー関数内の呼び出しは除外しません。

## ハッシュと擬似乱数

| 目的 | API | 使い方 |
| --- | --- | --- |
| バイト列のダイジェスト | [std.hash](../std/#std-hash) | `sha256`、`sha512`、`sha3_256`、`blake3` は小文字の 16 進文字列を返します。`digest(algorithm, data)` で方式を選び、`hasher` で分割して処理します。MD5・SHA-1 は互換性専用です。 |
| UUID v4 の生成 | `await Uuid.v4()` | OS の乱数を用いて生成済みの UUID 文字列を返します。 |
| UUID v7 の構築 | [std.uuid](../std/#std-uuid) | `v7` に Unix 時刻のミリ秒と 10 バイトを渡します。関数内では乱数を取得しません。`v5`・`v3` は名前空間と名前から決まります。 |
| ULID と nanoid | [std.ulid](../std/#std-ulid)、[std.nanoid](../std/#std-nanoid) | `ulid.from_parts` と `nanoid.from_random` は時刻と乱数を引数で受け取ります。`ulid.new()` は `Clock` と `Random`、`nanoid.new()` は `Random` の効果を使います。 |
| 学習実験の再現 | [std.nn](../std/#std-nn) | `uniform(seed, count)` は Park–Miller 法を使います。同じシードなら結果も同じです。暗号用途には使えません。 |

```shiki
import std.bytes
import std.hash
import std.nn

fn main() effects { Console } {
  assert nn.uniform(42, 3) == nn.uniform(42, 3)
  println(hash.sha256(bytes.utf8("abc").unwrap_or([])))
}
```

```text title="実行結果"
Ok("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
```

[乱数と暗号のガイド](../../guide/crypto/)では、再現可能な `std.random` の分布・標本抽出と、OS から最大 64 KiB を受け取る `Random.bytes` の使い分けを説明しています。標準インタプリタとネイティブ・WASI の生成コードの `std.crypto` では HMAC-SHA256、HKDF、AES-256-GCM、Ed25519、PBKDF2-HMAC-SHA256 を利用できます。HTTPS クライアントの内部で行う証明書の検証は、[通信](../http/)の一部です。
