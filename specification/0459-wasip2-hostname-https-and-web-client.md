# ADR 0459 — WASI 0.2 のホスト名限定 HTTPS 権限と std.web クライアント

承認済み（2026-12-27）。[#831](https://github.com/ks250206/shiki-lang/issues/831)（14.9b）、
[Epic #818](https://github.com/ks250206/shiki-lang/issues/818) 判断 1。
[ADR 0337](0337-wasi-http-and-sockets-components.md) の送信権限を拡張する。
インタプリタと Native には [ADR 0472](0472-hostname-https-on-interpreter-and-native.md) が同じ権限を加えた。
Opus 5.6 の承認後、[#830](https://github.com/ks250206/shiki-lang/issues/830)
（14.9a）の承認済みステージング版を基点に実装した。

## 決定と使い分け

`--target wasip2` のコマンドと HTTP ハンドラーに、**ホストが名前解決する HTTPS** を
許す独立した権限 `https_hosts` を追加する。呼び出し側も `https://` を明示する。
既存の型と引数を使う。新しい組み込み関数や `Https.request` の省略形は設けない。

```json
{
  "https_hosts": ["api.example.org", "files.example.org:8443"],
  "http": ["plain.example.org:80"]
}
```

```shiki
import std.http
import std.web

async fn main() -> Result[Unit, String] effects { Async, Network } {
  let _ = await web.request("https://api.example.org", http.get("/items?page=1"))?
  let client = await Http.connect("https://files.example.org:8443")?
  let second = await web.send(client, http.get("/index"))
  await Http.disconnect(client)?
  let _ = second?
  Ok(())
}
```

この許可で `await web.https("api.example.org", "192.0.2.1:443", req)` は
**コンパイル時に SHK-B001** となる。対して `web.request("https://api.example.org", req)`
はビルドでき、許可がなければ `Err("permission denied: Http.request")` を返す。
呼び出し側が IP を固定したプログラムを権限ファイルだけで移行する方法はない。

[インタプリタと Native の TLS 接続](../crates/shiki-interpreter/src/host/network.rs) は
`network` の数値アドレスと `tls` の同一 `(name, address)` を確認し、そのアドレスへ
TCP 接続して名前を検証する。[TLS 設定](../crates/shiki-interpreter/src/host/network/tls.rs)
は Web PKI または明示した `ca_der` を使う。WASI 0.2 の
[handle](https://github.com/WebAssembly/wasi-http/blob/v0.2.0/wit/handler.wit) と
[リクエスト型](https://github.com/WebAssembly/wasi-http/blob/v0.2.0/wit/types.wit)
には、authority と独立に接続先 IP を指定し、実際の相手を照合する手段がない。
先に `Dns.resolve` を実行してもホストの再解決を拘束できない。
IP を authority にして `Host` で名前を補う方法でも証明書検証名を保証できない。
両方式とも採用しない。IP 固定が必要なら Native またはインタプリタを使う。

## ポリシーの文法と照合

[backend/wasi_policy.rs](../crates/shiki-cli/src/backend/wasi_policy.rs) の
`Grants` に既定値が空の `https_hosts: Vec<String>` を加える。別名なし。
ポリシーなし、キー省略、空配列はいずれも HTTPS を一切許可しない。
各要素は次の文法の authority 1 個。配列は許可の和とし、拒否規則や順序依存を設けない。

```text
authority = hostname [ ":" port ]
hostname  = label *( "." label )
label     = ASCII の英数字または "-" が 1..63 バイト、両端は英数字
port      = 1..65535 の十進 ASCII 数字列、符号と先頭ゼロなし
```

1. JSON 復号後の文字列をそのまま検査する。空白除去、末尾ドット除去、
   パーセント復号はしない。ホスト名は全体で 1..253 バイト。
   既存の `hostname` に加え、**最終ラベルに ASCII 英字を要求し、
   最終ラベルが `0x` または `0x` と十六進数字だけの場合も拒否**する
   （大文字小文字不問）。これで IPv4、短縮・整数・八進・十六進表記を除く。
   IPv6、角括弧、ゾーン ID、空ラベル、ワイルドカード、サフィックス指定、
   userinfo、URL、パス、クエリ、フラグメントも不可。`localhost` は有効。
2. ASCII の A–Z だけを小文字化。Unicode 名は拒否し、IDNA 変換は行わない。
   `xn--` で始まるラベルは上の構文を満たす ASCII 名としてのみ照合する。
   Punycode の復号や同値判定はしない。ポート省略時は 443。
   `API.example.org` と `api.example.org:443` は同じキーで、重複はエラー。
3. `destinations` で正規形 `lowercase-host:decimal-port` を
   `Network::add(6, 0, canonical, None, 0)` に渡す。既存の種別 1〜5 は不変。
   6 はポリシーレコードの種別で、I/O 操作番号とは別。ホスト名だけで
   `Network.sockets` や `Network.dns` を有効にしない。
   `snapshot` で読み取った同一内容をビルド・実行に使い、Core キャッシュ取得後に
   整数定数として埋め込む。公開済み成果物の権限変更には再ビルドが必要。
4. ゲストも同じ文法で検査する。**照合キーには既定ポートも含める**。
   HTTPS は種別 6 の完全一致だけを許す。`network`、`dns`、`http`、TCP ハンドル、
   受信リクエストの authority は代用できない。逆に 6 は平文 HTTP、DNS、TCP、UDP、
   TLS ソケット、待受を許可しない。同名同ポートを両スキームで許すには別々の許可が要る。

### 照合キーと送信用 authority

[Wasmtime 51 の HTTP 実装](https://github.com/bytecodealliance/wasmtime/blob/v51.0.0/crates/wasi-http/src/p2/http_impl.rs)
は既定で authority をそのまま Host に写す。許可を確認したホストと実効ポートから
送信用 authority を組み立て、[web_connect](../crates/shiki-interpreter/src/host/web.rs)
と [url_authority](../crates/shiki-syntax/std/web.shiki) に合わせて、次の経路では
明示された既定ポートも省く。呼び出し側から Host を渡して補正しない。

| 経路と入力 | 照合キー | `$set-authority` と Host |
| --- | --- | --- |
| 全 HTTPS 経路で `https://API.test` または `https://api.test:443` | `api.test:443` | `api.test` |
| 全 HTTPS 経路で `https://api.test:8443` | `api.test:8443` | `api.test:8443` |
| fetch / fetch_at で `http://Plain.Example.org/` または `http://plain.example.org:80/` | `plain.example.org:80` | `plain.example.org` |
| fetch / fetch_at で `http://plain.example.org:8080/` | `plain.example.org:8080` | `plain.example.org:8080` |

HTTP の fetch / fetch_at では種別 5 のポリシー側と URL 側のホスト名をともに
ASCII 小文字化して比較する。ポートは完全一致。`{"http":["Plain.Example.org:80"]}`
は表の 80 番の両 URL と `web.request("Plain.Example.org:80", req)` を許可する。
数値 HTTP の fetch も 80 を省き、IPv6 の角括弧は残す。種別 1 は数値完全一致のまま。
従来のスキームなしの平文呼び出しは引き続き大文字小文字を含め完全一致とし、
送信にも明示ポートを残す。平文の仮想クライアントと `client_request*` もこれに従う。
照合キーは仮想枠の再検査にも使い、送信用に短縮した値を照合に戻さない。

| 項目 | 14.9b での契約 |
| --- | --- |
| スキームとパス | キー自体が HTTPS を表す。許可は全パス・全クエリに及ぶ。パス単位の制限なし。要求ターゲットの検証は後述。 |
| リダイレクト | ホストの自動追従は禁止。設定可能なクライアントだけが同一オリジン内で明示的に追従できる。 |
| 時間 | 個別の `timeout_ms` は持たない。既存のトップレベル `timeout_ms` の数値は 1..600,000 ms（`bounded` で検査）。これは WASI の待機設定であり、HTTP 全体の期限にはならない。プロキシに CLI 環境設定は渡らない。WIT の request-options は従来どおり None。ホストの輸送期限に加え、全ホップに期限を設ける場合は呼び出し全体を `Task.timeout` で囲む。 |
| バイト数 | HTTPS 個別の `max_bytes` は受け付けない。#830 のトップレベル `max_bytes`（`receive_limit` の別名）は TCP 用で HTTP には適用しない。HTTPS、仮想クライアント、設定付きクライアントの送信・受信は各ホップ各方向 16,777,216 バイト以下。既存平文の受信上限も 16 MiB。設定可能なクライアントの最終本文にはさらに `max_response_bytes` がかかる。 |
| 認証 | ホストの信頼ストアとサーバー名検証を必須とする。ゲストからの CA 指定、クライアント証明書、証明書・公開鍵・IP の固定、検証無効化は不可。 |

### 入力エラー

`Grants` の `#[serde(default, deny_unknown_fields)]` を保つ。ポリシーの不正は
使用箇所の有無にかかわらず **SHK-I005** とし、成果物を公開しない。

| 入力 | 診断本文 |
| --- | --- |
| 型違い、null 配列、文字列以外の要素、重複キー、未知キー | 既存の `invalid policy: {e}`（serde の原因と位置）。オブジェクト形式や `tls`、`ca_der`、`client_cert`、`pin`、`scheme`、`path`、`redirect` 等の追加設定も拒否する。 |
| 不正な authority | `invalid policy: expected an HTTPS hostname[:port]` |
| 正規化後の重複 | `invalid policy: duplicate HTTPS authority` |
| P1 の `snapshot(..., false)` に有効な非空リスト | `invalid policy: network requires --target wasip2` |
| 別ターゲット `component` の `Library::parse` に非空リスト | `invalid policy: a component library cannot use 'https_hosts'` |

### shiki policy の静的検査

[policy_cli.rs](../crates/shiki-cli/src/policy_cli.rs) にも同じ規則を適用する。
実行時には静的な検査結果にかかわらずゲストが各宛先を照合する。

1. P2 の `PolicyGrants::from_json` は検証済みの `https_hosts` を正規化した集合に
   取り込み、`has_any_network`、`fallback_effect_requirement("Network")` の
   フィールド一覧と `effect.Network` の判定に含める。
2. 組み込みと標準ラッパーの `policy_fields` を揃える。Http.get/post/request/connect、
   web.request は第 1 引数、web.fetch/fetch_at は第 2 引数から宛先を取る。
   P2 で HTTPS が確定したものは `https_hosts` だけ、平文は `network` と `http`、
   どちらもあり得る場合は 3 項目を候補とする。共有の `network.connect` 分岐で
   TCP にまで権限を広げない。send/disconnect はハンドル操作として扱う。
3. `shiki policy check --target wasip2` は許可照合より先に
   `unsupported_operation_reason` で `Https.request`、`Https.get`、`Https.connect`、
   `web.https`、`web.https_stream`、`web.client_https`、`web.client_https_at` を
   引数の静的判定可否によらず拒否する。
   ビルドの SHK-B001 と同じ IP 固定不可の理由を示し、policy check は既存の
   `target_unsupported_operation` と非ゼロ終了を使う。`network.tls` の
   `via_http` と動的な宛先に対する同様の代替判定を適用しない。
4. `GrantUsage` に HTTPS の使用済みキー集合と全件候補フラグを分けて持つ。
   リテラルは照合したキーだけを記録し、不一致は `denied_target`。
   HTTP の fetch は一致した元の許可表記を記録する。動的宛先は候補の許可が
   なければ `missing_capability`、あれば未確定の警告とし、該当する集合だけを
   全件候補にする。効果しか分からない場合は HTTPS も全件候補とする。
   `collect_unused_grants` は全件候補でない未使用の各 `https_hosts[host:port]`
   を `unusedGrants` に出す。固定 API の拒否で HTTPS を使用済みにしない。

## 呼び出し契約

`wasip2:cli` と `wasip2:http` はテスト上の名称で、ビルド指定はどちらも
`--target wasip2`。前者は `main` を持つ `wasi:cli/run`、後者は `main` を持たず
ADR 0337 の `pub [async] fn handle` を公開する `wasi:http/incoming-handler`。
後者でも受信中に外向き HTTPS を待てる。受信の TLS 終端・待受はホストに属する。

### 両 world 共通の低水準 API

以下で `a`、`name`、`method`、`path` は String、`h` は
`Array[(String, String)]`、`b` は `Array[Int]`、`c` は `HttpClient`。
通信はすべて `await`、`effects { Async, Network }`、結果は `Result[T, String]`。
`parts` は `(Int, Array[(String, String)], Array[Int])` を表す。

| 呼び出し | 成功値 T と動作 |
| --- | --- |
| `Http.request(a, method, path, h, b)` | parts。1 回送信する。 |
| `Http.get(a, path)` | String。GET の応答本文を UTF-8 として返す。ステータスは露出しない。 |
| `Http.post(a, path, h, b)` | parts。POST の 1 回送信。 |
| `Http.connect(a)` | HttpClient。権限を確認して仮想クライアントを作る。 |
| `Http.send(c, method, path, h, b)` | parts。保存した宛先を再検査して 1 回送信する。 |
| `Http.disconnect(c)` | Unit。以後の送信を禁止する。 |
| `Https.request(name, a, method, path, h, b)`、`Https.get(name, a, path)`、`Https.connect(name, a)` | すべて IP 固定を要求するため SHK-B001。空文字や同じ名前を第 2 引数に渡しても変わらない。 |

`a` は、従来のスキームなしの宛先（種別 1 の数値 `network` または種別 5 の
`http`、いずれも明示ポート）か、小文字の固定接頭辞 `https://` と上記 authority の
連結だけ。前者はポート 443 でも平文。後者に末尾の `/` も付けない。
`http://`、完全 URL、未知スキーム、壊れた HTTPS を平文として再試行しない。
パスとクエリは独立した `path` に渡す。完全 URL は `web.fetch` 系で扱う。

低水準 API は引数の符号化成功後、先頭の 8 バイトが厳密に `https://` なら
HTTPS として authority を検査する。文法違反（IP、パス付きなど）は 0
（`network operation failed: OP`）、有効で許可なしは 1（`permission denied: OP`）。
接頭辞が一致しなければ従来どおり入力全体を平文の許可に完全一致で照合する。
`HTTPS://host`、`http://host:80`、`ftp://host` は合法な平文キーに一致せず
すべて 1。スキームを取り除かず、どの場合も拒否時の送信は 0 回。

**仮想クライアントの寿命**。connect は DNS、TCP、TLS を開始せず、接続可能性や
証明書の有効性は最初の send まで分からない。各 send は独立した
`outgoing-handler.handle`。接続プール、再利用、HTTP バージョンはホストが決める。
同じ物理接続、順序、セッション継続を保証しない。`Http.protocol` と
`Http2.connect` は SHK-B001。クライアントは Cookie や資格情報を持たない。

- 既存の 64 ビット `HttpClient.handle` は、インスタンス内で一意な非ゼロの世代付き ID。
  最大 32 個の生存枠に、世代と検査済みポリシーレコードの相対位置を保持する。
  スキームはレコード種別で確定する。満杯・世代枯渇時は connect を失敗させ、
  世代を周回させない。切断後の枠を再利用しても過去の ID は復活しない。
- send 開始時に生存確認し、再構成したレコードから宛先を確定する。
  同時送信は各自の操作状態を使う。disconnect は全別名に効き、二重切断は
  `Ok(())`。古い ID で新しい枠を閉じない。開始済みの送信は完了またはタスク取消まで
  独立して進む。ホストの共有接続は閉じない。
- 使用後は明示的に切断する。未切断の枠はコマンド終了または handle 返却時に全破棄し、
  次の受信に持ち越さない。値を捨てただけでは即時の枠回収を保証しない。
  トラップ後はホストが当該インスタンスとリソースを破棄する。

### std.web のクライアント全体

[web.shiki](../crates/shiki-syntax/std/web.shiki) の公開名を基準とする。
`req: http.Request` は method、path、headers、body を持つ。
`http.get(path)`、`http.post(path)`、`http.request(method, path)` は
[std.http](../crates/shiki-syntax/std/http.shiki) の純粋な要求生成関数。
`web.get` と `web.post` は存在しない。

| std.web（接頭辞 web. を省略） | wasip2:cli | wasip2:http | 経路・結果 |
| --- | --- | --- | --- |
| `request(a, req)` | 可 | 可 | Http.request → http.Response |
| `send(c, req)` | 可 | 可 | Http.send → http.Response |
| `https(name, a, req)` | SHK-B001 | SHK-B001 | Https.request の IP 固定 |
| `http3(name, a, req)` | SHK-B001 | SHK-B001 | Http3.request、QUIC |
| `client_options()`、`client(options)`、`client_with_cookies(options, cookies)` | 可 | 可 | 純粋な設定・検証。web.Client は HttpClient と別型 |
| `fetch(client, target_url, req)`、`fetch_at(client, target_url, req, now_ms)` | 可 | 可 | URL が接続先と path・query を決める。各ホップを Http.request に渡し FetchResult を返す |
| `client_request(client, a, req)`、`client_request_at(client, a, req, now_ms)` | 可 | 可 | 数値 IP:port への平文限定。req.path を使い、数値宛先を保持。FetchResult |
| `client_https(client, name, a, req)`、`client_https_at(client, name, a, req, now_ms)` | SHK-B001 | SHK-B001 | 初回から IP 固定。共有ループに入る前に拒否 |
| `stream_options()`、`StreamResponse.header`、`event_source`、`event_source_limit`、`EventSource.last_event_id` | 純粋 | 純粋 | 値の構築・参照だけ。HTTP 本文ハンドルを取得する機能は含まない |
| `request_stream`、`send_stream`、`https_stream`、`start_upload`、`finish_upload`、`upload`、`abort_stream` | SHK-B001 | SHK-B001 | [ADR 0383](0383-http-streaming-and-sse.md) の本文操作は #832 へ。https_stream の IP 固定要件も残る |
| `next_event(source)` | Io.read に従う | Io.read に従う | 単独では拒否しない。通常の TcpStream は #830 の読み取り対応範囲に従う。HTTP の SSE では本文を生成する request_stream 等の呼び出し位置で SHK-B001（#832 へ延期） |

`web.request`、`web.send` は status、headers、body を組み直すだけで、自動転送、
展開、Cookie 保存はしない。設定付きの 4 関数は `Result[web.FetchResult, String]`
（response、final_url、redirects、更新後の client）。時刻は `Int`。
`*_at` は指定時刻を使い、他の 2 関数には `Clock` 効果も必要。
`use_cookies` のときだけ各送信前と応答保存前に `Clock.now_millis` を読む。
プロキシでも既存の clock 許可を通し、拒否を迂回しない。

`Http.listen`、`Https.listen`、accept・respond・serve 系、サーバー設定と
WebSocket upgrade、`Http.stream_*`、`Https.stream_listen`、`Tcp.listen`、
`Tcp.accept`、`Tcp.connect_tls`（[net.tcp_connect_tls](../crates/shiki-syntax/std/net.shiki)
を含む）は両 world で SHK-B001。ハンドラーの返り値による応答は引き続き可能。
到達可能な未対応操作は元の呼び出しスパンで拒否する。標準モジュールを import
しただけでは拒否しない。未対応の輸送関数を常に Err を返すスタブに落とさない。

### 他ターゲットとの境界

| ターゲット | 契約 |
| --- | --- |
| インタプリタ、Native Core | [web_connect](../crates/shiki-interpreter/src/host/web.rs) の数値接続と IP 固定 TLS を維持。`Http.request`、`Http.connect`、`web.request` の address に `https://` を渡しても数値解析で失敗（[ADR 0472](0472-hostname-https-on-interpreter-and-native.md) で変更し、`https_hosts` で許可できる）。URL の `web.fetch` は [ADR 0384](0384-http-client-extensions.md) の DNS 許可・数値アドレス選択・TLS 照合を維持する。 |
| JS | P2 のキー・接頭辞を解釈しない。IP 固定 HTTPS、接続型クライアントは未対応（SHK-B001）。基点の [JS ホスト](../crates/shiki-cli/src/backend/javascript/host.mjs) は Http.get と Http.request の宛先を数値に限定し、`https://` は `permission denied: OP`。Http.request の許可時のハンドラー要件は #820 の範囲。 |
| `wasm`（P1） | すべての到達可能なネットワーク操作をビルド時 SHK-B001。通常の P1 設定で検証する。先に不正な P1 ポリシーを与えた場合の SHK-I005 とは区別する。 |
| `wasm-gc`、WIT ライブラリ `component` | HTTPS 機能を追加しない。後者の既存の同期 HTTP と [ADR 0364](0364-component-model-wit-first-and-interop-boundaries.md) の世界ごとの制限を維持する。 |

## 1 ホップの安全条件

### 要求と応答

新しい HTTPS と仮想クライアント、設定付きクライアントの各送信に次を適用する。
従来の ADR 0337 の平文単発 API に新たなメソッド制限や送信上限を課さない。

1. ゲストで引数を符号化し、宛先を検査して許可を照合する。続いてメソッド、
   ターゲット、ヘッダー、本文長を検査する。すべて通るまで WIT の fields や
   request を作らず、ホストへの送信は 0 回。送信用 authority は上記の表に従う。
2. メソッドは GET、HEAD、POST、PUT、PATCH、DELETE、OPTIONS の完全一致。
   ターゲットは先頭が単一の `/` の origin-form、クエリ込み 1..65,536 バイト。
   `//` 始まり、絶対 URL、バックスラッシュ、`#`、空白・制御文字、DEL、非 ASCII、
   十六進数字 2 桁を伴わない `%` を拒否する。非 ASCII データは UTF-8 の各バイトをパーセント符号化する。
   ターゲットから authority を再解析しない。
3. [インタプリタの検査](../crates/shiki-interpreter/src/host/web.rs) に合わせ、
   各方向 100 組以下、UTF-8 の名前長＋値長＋4 の総和が 65,536 バイト以下。
   名前は空でない HTTP token、値は UTF-8 で HTAB 以外の C0 制御文字と DEL を禁止。
   名前の ASCII 大文字小文字を無視し、要求の `host`、`content-length`、
   `transfer-encoding`、`connection`、`proxy-connection`、`upgrade`、
   `keep-alive`、`te`、`trailer`、`expect`、`proxy-authorization`、
   `proxy-authenticate`、`http2-settings` を拒否する。疑似ヘッダーも不可。
   禁止ヘッダーを黙って削除しない。応答では WIT が渡す重複と順序を
   保ち、Set-Cookie を結合しない。受信ヘッダー上限は fields 取得後、値の公開前に検査する。
4. 本文の各 Int は 0..255。送信は分割前の全長、受信はチャンクを足す前の残量で
   上限を確認し、超過分を GC 配列に追加しない。途中までの成功値を返さない。
   本文のない応答、早期応答、4xx・5xx も正常な HTTP 応答として扱う。
   ホスト側にもヘッダー・メモリ・時間の上限が必要で、WIT の割り当て前に
   ゲストが受信量を制限できるとは限らない。

### URL とリダイレクト

ホストには 1 呼び出し 1 ホップを要求する。Wasmtime 51 の
[既定の送信処理](https://github.com/bytecodealliance/wasmtime/blob/v51.0.0/crates/wasi-http/src/default_send_request.rs)
は 3xx を応答として返す。WIT に自動追従を無効にするスイッチはない。
勝手に転送するホストはこの契約を満たさず、ゲストから隠れた転送を検査できない。

`web.fetch` と `fetch_at` は HTTP(S) の階層 URL を受け取る。初期 URL と
Location（`//host/path` を含む）での検査順は次のとおり。失敗した時点で停止する。

1. 小文字化・ポート整数化で元の表記が失われるため、入力の authority を変換前に
   保存する。この時点では診断しない。[std.url](../crates/shiki-syntax/std/url.shiki)
   の parse（入力 8,192 バイトまで）または resolve が失敗したら、その構文エラーを返す。
   相対参照に authority がなければ検証済みのものを継承する。
2. `validate_http_url` の順でスキーム、userinfo、ホスト、ターゲットを検査する。
   スキームは ASCII 大文字小文字を無視し、`HTTPS://api.test/` は有効。
   他のスキームは `unsupported URL scheme`。HTTPS で userinfo と IPv4 が
   共存すれば `URL userinfo is not allowed` を優先する。空パスは `/`、fragment は送信しない。
3. HTTPS で `is_ip_host` が真（通常の IPv4 または角括弧付き IPv6）なら
   `HTTPS requires a DNS hostname`。次に保存した生の authority を検査し、
   非 ASCII、空ポート、先頭ゼロ、HTTPS の短縮数値表記などの追加違反は
   `invalid URL authority`。以上の ADR 0384 のエラーをこの汎用エラーで覆わない。
4. 既定ポートは HTTPS が 443、HTTP が 80。転送時には以下のオリジン制限を適用し、
   各送信で照合キーを再構成する。HTTP の名前を DNS で数値許可に読み替えない。

設定とホップ間の処理は次の規則に従う。

- `ClientOptions.proxy` は P2 の直接送信権限の対象外。値の構築時は ADR 0384 と
  同じ構文検証を行う。実行時に再検証し、Some なら送信前に HTTPS では
  `Err("HTTPS via HTTP proxy (CONNECT tunnel) is not supported")`、HTTP では
  `Err("permission denied: HTTP proxy")`。直接接続への切替、環境変数からの選択、
  #830 の TCP による迂回は禁止する。
- `max_redirects` は 0..20、既定 0 で 3xx を返す。正なら 301、302、303、
  307、308 だけを追う。Location は空白を除いて非空の 1 件に限り、相対参照を
  現在 URL に対して解決する。欠落・空、複数、上限到達の順に
  `redirect response missing Location header`、`redirect response has multiple Location headers`、
  `too many redirects`。URL 検証後、HTTPS → HTTP は
  `refusing HTTPS to HTTP downgrade redirect`、その他のオリジン変更は
  `refusing cross-origin redirect`。ここでオリジンはスキーム・正規化ホスト・実効ポートの組。
- P2 の自動追従先は **同一オリジンかつ当該ホップで再度許可された宛先** に限る。
  別ポート、HTTP → HTTPS、許可リスト内の別ホストにも転送しない。
  ADR 0384 の別オリジン時のヘッダー除去だけでは独自の認証ヘッダーや
  307/308 の本文まで保護できないため、次の Cookie 選択・送信前に停止する。
  独立の新規要求には呼び出し側が送信するヘッダーと本文を選び直す。
- 同一オリジンでは ADR 0384 の規則を維持する。301/302 の POST は GET、
  303 は HEAD を除き GET。これらの書換えと全 303 で本文と
  Content-Type、Content-Encoding、Content-Language、Content-Location を破棄する。
  307/308 はメソッドと本文を維持。変更後のメソッドと正規 URL の再訪は
  `redirect loop detected`。毎回 Http.request の検査からやり直す。
- `use_cookies` と `auto_decompress` は既定 false。前者は ADR 0384 の
  host-only・Path・Secure・有効期限と 8,192 バイトの送出制限を適用する。
  後者は既存の gzip 処理を最終応答にだけ適用する。`max_response_bytes`
  は 1..524,288、既定 65,536。展開超過は `decompressed data exceeds limit`、
  その他の最終本文超過は `response body exceeds max_response_bytes`。
  これは各ホップの転送時の 16 MiB 上限とは独立している。

### ホストに委ねる範囲

ホストは検査済みの名前を DNS、SNI、証明書の名前検証に使い、信頼チェーン・
有効期間も検証する。平文への再試行、検証の省略、暗黙の資格情報追加を禁止する。
これらは配備側の信頼条件であり、ゲストは証明書も実接続先も取得できない。
名前の許可だけでは DNS 再束縛、CNAME、ループバック、プライベート IP、
リンクローカルやメタデータサービスへの到達を防げない。SSRF 対策が必要な配備では
ホストの HTTP 送信処理または出口制御で、再解決・再接続も含め実際の接続先を
毎回制限する。その保証がない環境では該当する名前を許可しない。
受信ヘッダーや URL をそのまま外向きの宛先や資格情報に転送しない。

### エラー境界

| 条件 | 観測結果 |
| --- | --- |
| 到達可能な固定 API | SHK-B001。例として `unsupported WASI Https.request: WASI HTTP cannot pin an IP address`。固定を外す変更が必要であることを示す。 |
| P1 の対応外操作 | SHK-B001。例として `unsupported WASI network operation Http.send (requires --target wasip2)`。実行時スタブや未解決 import を残さない。 |
| 検査済み宛先に一致する許可なし | アダプターの 1 → `Err("permission denied: OP")`。OP は Http.get、Http.post、Http.request、Http.connect、Http.send の実際の演算名。 |
| 新経路での宛先・ターゲット・メソッド・ヘッダー・本文・UTF-8 の不正、上限超過、枠不足、閉じたハンドル、WIT エラー（ホスト拒否・DNS・TLS・輸送期限を含む） | 0 → `Err("network operation failed: OP")`。例えば切断後は `network operation failed: Http.send`。インタプリタの `HTTP client closed` とは異なる既存の WASI の 2 種類の失敗表現を維持する。ホストの詳細や認証情報は返さない。 |
| 設定付きクライアントの送信前検証 | ADR 0384 の `URL userinfo is not allowed`、`unsupported URL scheme`、`expected numeric IP:port address`、`HTTPS requires a DNS hostname`、`expected an origin-form HTTP target` 等を保持。追加の生 authority 検査の失敗は `invalid URL authority`。時刻許可なしは `permission denied: Clock.now_millis`。 |
| `Task.timeout` が先に満了 | 外側の `Err("timeout")`。内側の操作を取り消す。 |
| コマンドが Err を捕捉 | 通常の値。診断を出さない。main の Err として伝播したときのみ SHK-R011、終了 1。 |
| プロキシの Err | 捕捉すれば選んだ応答を返せる。公開前に handle が Err を返せば空の 500 を 1 回。公開後の失敗で 2 回目を送らない。 |

## Phase 2 の実装境界

1. [compiler_host.rs](../crates/shiki-cli/src/compiler_host.rs) の標準モジュール選択で、
   **P2 専用**の `std.web` の 1 ホップ送信処理を選ぶ。現行の `send_single_hop`
   は HTTPS で `resolve_socket_addr` と `web.https` に到達し、HTTP プロキシでは
   TCP を使う。これをそのままリンクすると実行時オプションに関係なく固定 API が
   到達可能になる。共通の `execute_client`、Cookie、gzip、URL 処理を再利用し、
   P2 の送信先生成・転送判定だけを分離する。`client_request*` の数値指定は保持し、
   `client_https*` は公開関数の呼び出しで明示拒否する。固定アドレス付き HTTPS が
   専用経路に入り得ないことを検査する。平文の設定付き要求も、共通の
   Http.request に渡す前に専用経路で追加の入力制限を検査する。解決済みの標準モジュールに限定し、
   ユーザーの同名関数を書き換えない。現状の `wasm_source(key, wasi)` の bool だけでは
   P1 と P2 を区別できないため、選択とキャッシュキーにターゲットを反映する。
   `auto_decompress` は実行時オプションなので、既定の false でも `web.fetch` から
   `maybe_decompress` を経て `gzip_decompress_limit` への経路がビルド時に残る。両 world で
   [ADR 0414](0414-domain-split-provider-wasm.md) の圧縮プロバイダーを静的リンクする
   （単独なら `shiki_providers_compress.wasm`、必要に応じフル版）。
   web.request/send だけの利用にこの依存を加えない。
2. [shapes](../compiler/shapes.shiki) の WASI 操作表と
   [wasmgc](../compiler/wasmgc.shiki) の import 収集・`check_preview1_network`
   に connect/send/disconnect を加える。[wasi_host](../compiler/wasi_host.shiki)
   の `unavailable` と [lower](../compiler/lower.shiki) で未対応操作に理由を付け、
   標準ラッパー経由でも元の利用位置を保持する。ライブラリ用 `interfaces` は広げない。
   `main` と `handle` の両経路、非同期クロージャ、cleanup、最適化前の到達可能な
   perform を検査する。P1 はリンク時の Services 検査も残す。
3. connect/disconnect は `network_effect` の即時呼び出し。既存の Int 1 個の
   レコードと Unit の codec を使う。send は [async_sm.WASI_NETWORK](../compiler/async_sm.shiki)
   と `network_task` の本文分割対象に加える。引数スロットは先頭の handle 以外
   Http.request と同じ。再開時に二重送信しない。
4. [wasip2.rs](../crates/shiki-cli/src/backend/wasip2.rs) の `shiki_Http.*` 検出を
   維持し、[http.wat](../crates/shiki-cli/src/backend/wasip2/http.wat) と
   [http-client.wat](../crates/shiki-cli/src/backend/wasip2/http-client.wat) に仮想枠と
   共通の宛先検査を置く。`$begin` 後にポリシーを展開し、照合キーを `$lookup` で
   完全一致させる。平文 fetch / fetch_at のみ、解決済みの標準ライブラリからの
   呼び出しを内部入口 `Http.fetch` で区別し、種別 5 の比較時にホスト部分を ASCII 小文字化する。
   `client_request*` は別の内部入口 `Http.numeric` で種別 1 に限定する。
   公開 API、5 スロットの引数、診断上の名前 Http.request は共通とする。
   `$http` で `$set-scheme` に Some(HTTP=0) または Some(HTTPS=1)、
   `$set-authority` に表の送信用 authority、`$set-path` にターゲットを渡す。既存の
   [imports.wat](../crates/shiki-cli/src/backend/wasip2/imports.wat) と
   [command.wit](../crates/shiki-cli/src/backend/wasip2/command.wit) で足りる。
   HTTPS だけで socket、名前検索、CLI 環境、追加の TLS import を要求しない。
   [library.wat](../crates/shiki-cli/src/backend/wasip2/library.wat) の同期呼び出しに
   種別 6 や仮想枠を公開しない。
5. [network.wat](../crates/shiki-cli/src/backend/wasip2/network.wat) の操作種別は
   Http.get が 1、その他の送信が 2 のまま。`$http-step`、`$http-finish` と
   0 失敗・1 拒否・2 待機・3 続行・4 完了の手順を共有する。
   [wasm_io](../compiler/wasm_io.shiki) の保存領域は基点で 14 ワード。
   [ADR 0367](0367-wasm-core-lowering-and-ownership.md) に従い、中断をまたぐ状態は
   GC に退避し、アリーナのポインターを保持しない。仮想枠の永続情報は
   アダプターの整数グローバルに限る。送信全長は開始時に確認し、受信は
   `$pump-in` が上限超過のチャンクを渡す前に失敗させる。Http.post は
   引数スロットの並べ替え前に本文長を読み取る。
6. [sockets.wat](../crates/shiki-cli/src/backend/wasip2/sockets.wat) の #830 の
   TCP ハンドル表・世代・close と HTTP 枠を分離する。HTTP のために TCP 枠を
   確保しない。プロキシ終了時の共通後始末には TCP、UDP、HTTP を併記し、
   既存の解放箇所を置換して他の処理を消さない。HTTP だけのビルドで socket 用の
   分岐と import が除去されることを確認する。

### 本文の所有権と #832

`outgoing-request.body` を取得し、handle に request を移譲してから書き始める。
check-write の許容量だけ書き、flush、出力ストリームの drop、outgoing-body の
finish の順とする。早期応答なら未完了の送信を破棄して応答を調べる。
future から応答を 1 回取得し、incoming-body を最大 32 KiB ずつ読み、
入力ストリームを落としてから finish し、future-trailers も解放する。
完了時に応答の status と fields を回収する。失敗・取消・select 敗退は
`io_drop` と `$abandon` に集約し、pollable、子ストリーム、未完了の body、
future・応答の順に所有しているものだけを 1 回解放する。未移譲の request も
失敗箇所で破棄する。解放は defer と親タスクの続行に先行する。

14.9b の公開境界は配列。内部の分割 I/O だけでストリーミング対応を名乗らない。
[#832](https://github.com/ks250206/shiki-lang/issues/832) はヘッダーと本文取得の
境界で所有権を逐次読み書き用ハンドルへ移し、上記の送信前検査、ポンプ、取消、
プロキシの単一応答を再利用する。仮想クライアントには body を持たせない。
16 MiB 超の逐次処理、アイドル期限、SSE はその段階で検証する。

### Phase 2 から Wave 3 統合への引き継ぎ

- [wasm_matrix_run.py](../scripts/wasm_matrix_run.py) の `WASI_GRANTS` に
  `https_hosts` を追加し、生成された P2 用ポリシーに許可が残ることを両 world で検証する。
  P1 の非対応試験には P2 用ポリシーを渡さない。
- HTTP リファレンスの [日本語版](../docs/src/content/docs/reference/http.md) と
  [英語版](../docs/src/content/docs/en/reference/http.md) に同じ権限例と
  既定ポート、IP 固定の拒否、仮想接続、転送制限、ホストの責任範囲を反映する。

## 受け入れ条件（実装後に実施）

[既存の HTTP・ソケット試験](../crates/shiki-cli/tests/wasi_http_sockets.rs)、
[中断試験](../crates/shiki-cli/tests/wasip2_interruptible_net.rs)、
[コマンド試験](../crates/shiki-cli/tests/wasip2.rs) を両フロントエンドで維持する。
下表の「両方」はコマンドと、外向き通信を行う非同期ハンドラーのそれぞれで実施する。

### 外部ネットワークを使わない TLS 試験

試験専用ホストは `crates/shiki-wasip2-https-test-host/` に置く。
[component-helper](../crates/shiki-component-helper/Cargo.toml) と同様に
独立した `[workspace]` と Cargo.lock を持ち、[ルート](../Cargo.toml) の
`workspace.exclude` に加える。配布物、通常ビルド、ルート Cargo.lock に含めない。
試験専用ホストは `cargo audit --deny warnings` を通すため、セキュリティ修正を含む
`=51.0.2` に `wasmtime`、`wasmtime-wasi`、`wasmtime-wasi-http` の 3 件を固定する。
CI の Wasmtime CLI は 51.0.0 を維持する。別用途の component-helper のエンジン版には
追随しない。CLI 更新時はこの固定と Host の挙動を同時に再検証する。

[ci.yml](../.github/workflows/ci.yml) の `linux-wasi-test-build` で依存を
事前取得し、独立 manifest から `--locked --offline` で一度ビルドする。
実行ファイルを試験専用 artifact として渡し、`selfhost-wasi` の両 shard で
取得して該当の nextest から起動する。ホストの欠落をスキップ扱いにしない。
`audit` ジョブの [scripts/audit.py](../scripts/audit.py) に
`crates/shiki-wasip2-https-test-host/Cargo.lock` を登録し、component-helper と同じ
RustSec 検査、警告・除外の検査、依存数と SHA-256 の記録を行う。

[CI が固定する Wasmtime 51.0.0](../.github/actions/install-wasmtime/action.yml)
の既定送信処理は組み込みの Web PKI ルートを使う。環境変数で自己署名 CA を
追加できると仮定しない。次の二経路を必須とする。

- 試験専用の Wasmtime 51.0.2 ホストで実際のコンポーネントをロードする。
  [WasiHttpHooks::send_request](https://github.com/bytecodealliance/wasmtime/blob/v51.0.2/crates/wasi-http/src/ctx.rs)
  で送信回数と authority を記録し、テスト名 `api.test`、`other.test`、
  `xn--bcher-kva.test`、平文用の `plain.example.org` だけを
  ループバックに割り当てる。別プロセスのローカル TLS サーバーを
  `127.0.0.1:0` に bind する。ホストは論理ポート 443 と 8443 の接続先だけを
  テスト用ポートに向け、URI、SNI、Host を書き換えない。平文も別のループバック
  サーバーに 80 と 8080 を割り当てる。両 world で「照合キーと送信用 authority」の
  表の各入力を個別に実行し、フックの
  authority とサーバーが受信した唯一の Host 値を完全一致で検査する。
  443 省略と明示 443 はともに `api.test`、8443 は `api.test:8443` とする。
  一時 CA と SAN に api.test と xn--bcher-kva.test を持つ短命証明書を生成し、ホスト内の試験用 rustls
  ストアだけに CA を登録する。実際に TLS を確立し、SNI、Host、本文をサーバーで
  照合する。誤った SAN と別 CA も試す。自動転送・検証無効化・外部 DNS・
  システムストア変更は禁止。鍵は一時領域に限定して破棄する。
- 標準の `wasmtime run -S http` と `wasmtime serve -S cli=n` でも
  `localhost` のループバック TLS を試す。localhost の SAN と未信頼 CA を使い、
  TLS 到達後の検証失敗と平文再試行 0 件を確認する。接続失敗だけでは合格にしない。

### 判定表

| 対象 | 入力と観測する結果 |
| --- | --- |
| policy check | HTTPS 単独の許可、許可漏れ、動的 URL、未使用の別ポート、大文字小文字が混在する平文許可を検査。固定 API は http と https_hosts の併記でも `target_unsupported_operation`。 |
| 両方・診断順 | 低水準の `HTTPS://host`、`http://host:80`、未知スキームは 1、`https://host/` は 0。fetch では大文字 HTTPS を受理し、userinfo 付き IP、IP 単独、先頭ゼロのポートでそれぞれ上記の別のエラーと送信 0 回を確認。 |
| wasip2:http・圧縮 | web.fetch を呼ぶ handle を圧縮プロバイダー込みでリンクし、未解決 import がないことを確認。同一成果物で実行時の auto_decompress を切り替え、false は gzip の生バイト、true は展開済み本文を返す。 |
| 両方・成功 | 名前のみ、大小文字、明示 443、非標準ポート、ASCII の xn-- 名。Http.get の UTF-8、Http.post と Http.request の 201・重複ヘッダー・バイナリ 0/255・クエリ、web.request の GET/POST、4xx と 3xx の非追従を実測。HTTPS 単独で socket・DNS import なし。 |
| 両方・拒否 | なし、空、http のみ、network と dns のみ、別名・別ポート・サブドメイン、HTTPS 許可だけで平文。正確な OP の拒否とホスト送信 0 回。connect 自体の拒否も確認。許可と拒否を同じ Core キャッシュで再ビルドし、以前の成果物は元の判定を維持。 |
| 両方・入力 | 数値・短縮 IPv4、IPv6、Unicode、末尾ドット、空ラベル、64 バイトラベル、254 バイト名、0・65536・先頭ゼロ、URL、重複、未知キー、CA・pin・型違いはポリシーで SHK-I005。実行引数の不正、Host 混入、CR/LF、CONNECT、origin-form 違反、101 ヘッダー、65,537 バイト、本文の 256 は送信 0 回。 |
| 両方・仮想枠 | connect だけでは送信 0 回。Http.send と web.send を同一枠で複数回、同時に別宛先、切断・再切断・古い別名・枠再利用・33 個目・defer を検証。接続再利用数を合否に使わない。 |
| 両方・設定付き | fetch、fetch_at、client_request、client_request_at、Cookie 時刻と clock 拒否、gzip 上限、proxy 指定拒否。301/302/303/307/308 のメソッドと本文、相対 Location、欠落・複数、ループ、回数超過を照合。別許可名・別ポート・平文への転送で第 2 送信 0 回。Authorization、Cookie、独自ヘッダー、本文の漏えい 0 件。 |
| 両方・境界と中断 | HTTPS の両方向で 16 MiB と +1、切断、早期応答、TLS・送信・応答待ち・本文受信中の timeout、select 敗退、兄弟失敗、#830 の TCP との混在。40 リソース・40 ハンドル制限で 2,000 回以上の小要求と取消を反復し、最後の正常要求、解放数と生存数を確認。 |
| wasip2:cli | shiki run とビルド済みコマンドで拒否を捕捉。伝播時は SHK-R011 と終了 1。 |
| wasip2:http | 受信と別の authority へ送信し、捕捉時 502、伝播時 500、成功時の中継を各 1 回。連続ハンドラー間の枠・資格情報の残留なし。トラップ後のホスト回収を確認。 |
| 両方・非対応 | 正常な許可を付けても固定 API 全種、web.https、client_https と client_https_at、http3、protocol、listen、tcp_connect_tls、本文操作は元スパン付き SHK-B001。Network 効果欠落は型・効果検査で失敗。 |
| wasm（P1） | 直接呼び出し、ラッパー、Task.timeout 内、クロージャ、cleanup の各通信は SHK-B001、成果物なし。純粋な要求生成は成功。不正ポリシーは別試験。 |
| 他ターゲット | Native・インタプリタは正しい名前でも固定 IP 違いを拒否。JS・wasm-gc・component に P2 の許可が流入しない。既存の平文・UDP・DNS と #830 の回帰試験も通す。 |

## 予算と凍結

設計時は Phase 2 の増分を +9（目標 +5〜15）と見積もった。実装後、
[計測スクリプト](../scripts/selfhost_determinism.py) の `capture` で
`compiler/main.shiki` を `compiler-bootstrap` プロファイルで 1 回ビルドした。
Stage 2 の `core.json` の `core.functions` は **6,593 件**。
#830（`5c01bbbe`）の 6,589 件から **+4**、
[ADR 0446](0446-v013-final-gate-and-measurements.md) の 6,584 件から **+9**。
WAT の関数や利用者プログラムのインスタンスは含めない。
Epic の合計は 7,000 未満を維持する。

[Stage 0 凍結](0310-stage2-primary-pipeline-and-frozen-stage0-seed.md) の 33 件、
`specification/stage0-seed.json`、ルート `Cargo.lock` の変更は 0 件を要求する。
Provider ABI v1、Host ABI v2、Runtime・Slot ABI v4 は維持する。
各段階で `python3 scripts/check_stage0_freeze.py`、`python3 scripts/check_spec_links.py`、
`git diff --check`、変更ファイルと公開差分の機密情報検査を行う。
個別 Issue では対象試験に絞り、Stage 0→3 の固定点検証は Wave 統合時に行う。
