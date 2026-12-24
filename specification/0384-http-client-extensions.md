# ADR 0384 — HTTP クライアント拡張（リダイレクト・自動展開・Cookie・プロキシ）

採用。Issue #706。`std.web` の既存関数（`web.request`・`web.https`・`web.http3`・`web.send`）の動作と制限を一切変えずに、リダイレクト追従・gzip 自動展開・メモリ内 Cookie ジャー・明示的 HTTP プロキシを独立に構成できる HTTP クライアント API を追加する。対象は標準インタプリタと Native Core（`--target native --pipeline core`）で、両者の出力・エラーを完全一致させる。

## 背景と原則

既存の `web.request(address, req)`・`web.https(name, address, req)`・`web.send(client, req)` は 1 往復の低水準トランスポート操作であり、リダイレクトの自動追従、応答の自動展開、Cookie の保持、プロキシ経由の送信を行わない。これらを後から変更すると既存プログラムのセキュリティ前提（単一宛先・単一往復・明示的ヘッダー）が崩れるため、既存 API は凍結し、別個の構成可能なクライアント型 `web.Client`（設定 `web.ClientOptions`・応答 `web.FetchResult`）と純粋な `http.CookieJar` を導入する。

4 つの機能はいずれも **既定無効（opt-in）** かつ **互いに独立** とする。

| 機能 | `ClientOptions` フィールド | 既定値 | 許容範囲 |
| --- | --- | --- | --- |
| リダイレクト追従 | `max_redirects: Int` | `0`（無効） | `0..=20` |
| gzip 自動展開 | `auto_decompress: Bool` | `false` | `true` / `false` |
| 展開後応答サイズ上限 | `max_response_bytes: Int` | `65536` | `1..=524288` |
| Cookie ジャー | `use_cookies: Bool` | `false` | `true` / `false` |
| 明示的 HTTP プロキシ | `proxy: Option[String]` | `None` | `http://host:port` |

## 接続先と `Location` ホスト名の解決ポリシー

Shiki のネットワーク権限モデルでは、数値の `IP:port`（`network`）、証明書検証名と `IP:port` の組（`tls`）、名前解決の許可（`dns`）が独立に付与される。DNS の名前解決だけでは接続を許可しない（`Dns.resolve` は `policy.dns` に一致する名前を解決し、その結果のうち `policy.network` に含まれるアドレスだけを返す）。

`web.fetch` の初期 URL およびリダイレクト応答の `Location` ヘッダー（現在 URL に対して `url.resolve` で解決し、フラグメント `#...` を除去したもの）は、次の規則で数値アドレスと TLS 名へ変換する。

### 1. URL の基本検証

- スキームは `http` または `https` のみ許可する。`file:`・`ftp:`・`javascript:`・`data:` 等は拒否して `Err` を返す。
- `userinfo`（`user:pass@host`）を含む URL は資格情報漏えいと混同を防ぐため常に `Err` とする。
- `host` が空の URL、および要求ターゲットやホストに未エスケープの空白（`0x20` 以下）や DEL（`0x7f`）を含む URL（相対 `Location` 解決後を含む）はリクエスト行インジェクションを防ぐため常に `Err` とする。
- 既定ポートは `http` が `80`、`https` が `443`。

### 2. 直接接続（`proxy == None`）における解決手順

すべてのホップ（初期要求および各リダイレクト先）で、接続直前に次を評価する。

1. **HTTPS のダウングレード禁止**: 現在のホップが `https` で、次の `Location` のスキームが `http` である場合は、DNS 解決や接続を行う前に即座に `Err` を返す。
2. **固定接続先の再利用（同一オリジン限定）**:
   - `web.client_request(client, address, req)` は `http://<address>` の初期接続先 `address` を固定する。
   - `web.client_https(client, name, address, req)` は `https://<name>[:port]` に対する `(name, address)` を固定する。
   - リダイレクト先の `url.origin(next)` が直前ホップの `url.origin(current)` と一致する場合（例: `Location: /next` の相対リダイレクト）に限り、固定済みの数値 `address` を再利用する。ただし再送時は必ず `Http.request` / `Https.request` を通るため、`policy.network`（および HTTPS では `policy.tls`）の照合は毎回実行される。これにより、同一オリジン内の相対リダイレクトだけで不要な `policy.dns` 権限を要求しない。
3. **数値 IP リテラル（IPv4 または `[IPv6]`）**:
   - `scheme == "http"`: `Dns.resolve` は呼ばず、`"<host>:<port>"` を直接 `Http.request` に渡す。`policy.network` に含まれなければ `Err("permission denied: Http.request")` となる。
   - `scheme == "https"`: Shiki の `policy.tls` は DNS 名による証明書検証のみをサポートするため、数値 IP 宛ての HTTPS は `Err("HTTPS requires a DNS hostname")` で拒否する。
4. **DNS ホスト名（新しいオリジン、または `web.fetch` でホスト名を指定した場合）**:
   - `await Dns.resolve(host, port)` を呼び出す。
   - `policy.dns` に `host` が含まれず、または解決された `IP:port` のいずれも `policy.network` に含まれない場合、`Dns.resolve` が `Err("permission denied: Dns.resolve")` を返す。
   - 返された許可済みアドレス列の先頭 `addresses[0]` を決定的に選択する。
   - `scheme == "http"` なら、URL の authority（`host`、非既定ポート時は `host:port`）または呼び出し側が明示した単一の `Host` ヘッダーを送る。`Host` が解決済み `IP:port` と一致する場合は `Http.request(addresses[0], ...)` を、異なる場合（例: `http://localhost:8080/app` に対する `Host: localhost:8080` や明示 `Host`）は `Tcp.connect(addresses[0])` 上の HTTP/1.1 トランスポートで元の `Host` を保持して送信する。`scheme == "https"` なら `Https.request(host, addresses[0], ...)` を呼び出し、`policy.network` に加え `policy.tls` に `(address == addresses[0], name == host)` の組が存在し、かつ証明書検証が通らなければ `Err` となる。

### 3. リダイレクトの安全性とメソッド・本文規則

- 追従対象はステータス `301`・`302`・`303`・`307`・`308` のみ。`300`・`304`・`305` 等は追従せずそのまま返す。
- `max_redirects == 0` のときは 3xx 応答をそのまま返す（ただし `use_cookies == true` なら応答の `Set-Cookie` は保存する）。
- 追従対象ステータスで `Location` ヘッダーが欠如・空・複数ある場合は `Err` を返す。
- **メソッドと本文（RFC 9110 §15.4）**:
  - `301`・`302`: 元メソッドが `POST` のとき `GET` に切り替え、要求本文と `Content-Type` を破棄する。それ以外のメソッド（`GET`・`HEAD`・`PUT`・`DELETE` 等）はメソッドと本文を維持する。
  - `303`: 元メソッドが `GET`・`HEAD` 以外のとき `GET` に切り替え、要求本文と `Content-Type` を破棄する。`HEAD` は `HEAD` のまま本文を空にする。
  - `307`・`308`: メソッド、要求本文、`Content-Type` を厳密に保持する。
- **クロスオリジンでの機密ヘッダー除去**:
  - `url.origin(next) != url.origin(current)` のとき、要求ヘッダーから `Authorization`、`Proxy-Authorization`、`Cookie`、`Host`（ASCII 大文字・小文字無視）をすべて除去する。
  - Cookie ジャーが有効な場合、除去後に新しい宛先 `(next.host, next.path, next.scheme == "https")` に一致する Cookie のみを改めて付与する。
- **リダイレクト中の現在時刻の更新**:
  - `fetch`・`client_request`・`client_https` は `use_cookies == true` のとき各ホップの送出前および応答の `Set-Cookie` 保存前に `Clock.now_millis()` を再取得し、遅延したリダイレクト中でも `Max-Age`・`Expires` を正確に評価する。`*_at(..., now_ms)` 変種は決定的な単一時刻を維持する。
- **循環検出と回数上限**:
  - `(method, canonical_url)` の履歴を保持し、すでに訪問した組へ戻った場合は即座に `Err("redirect loop detected")` を返す。メソッドを含めることで、`POST /submit -> 303 GET /submit`（PRG パターン）は許可しつつ、`GET /a -> 302 /b -> 302 /a` や `POST /a -> 307 /a` を確実に検出する。
  - ホップ数が `max_redirects` を超えた場合は `Err("too many redirects")` を返す。

## 自動展開（gzip）

- `auto_decompress == true` のとき、呼び出し側が `Accept-Encoding` ヘッダーを明示していなければ `Accept-Encoding: gzip` を付与する。
- 最終応答（非リダイレクト応答）の `Content-Encoding` が `gzip` または `x-gzip` の場合、`HEAD` 応答および `204`・`205`・`304` の空本文では展開せず `Content-Encoding`・`Content-Length` メタデータヘッダーをそのまま保持し、それ以外では `std.compress.gzip_decompress_limit(body, options.max_response_bytes)` で展開して応答ヘッダーから `content-encoding` と `content-length` を除去する。
- `compress.gzip_decompress_limit` はストリーミング読み取りを `max_response_bytes + 1` バイトで打ち切るため、小さな圧縮データから上限を超える出力を生じる応答（gzip bomb）はメモリを使い切らずに `Err("decompressed data exceeds limit")` で停止する。
- 非圧縮応答であっても最終本文が `options.max_response_bytes` を超える場合は `Err` を返す。

## メモリ内 Cookie ジャー（`std.http.CookieJar`）

`std.http` に純粋な値型 `StoredCookie`・`CookieJar` と HTTP 日時解析 `parse_http_date` を提供する。時刻 `now_ms: Int` を明示引数に取るため決定的にテストでき、`std.web` では `fetch` / `client_request` / `client_https` が `use_cookies == true` のときのみ `Clock.now_millis()` を読み、`*_at(..., now_ms)` 変種は `Clock` エフェクトなしで呼び出せる。

- **公開サフィックス一覧（PSL）を持たない安全な `Domain` 規則**:
  - 発行ホストを ASCII 小文字化した値 `origin_host` に対して、`Domain` 属性が省略された場合は `origin_host` のみに紐づける（host-only）。
  - `Domain` 属性が指定された場合、先頭の単一 `.` を除いて ASCII 小文字化した値が `origin_host` と完全一致する場合のみ受理する。親ドメイン（例: `sub.example.com` からの `Domain=example.com`）や公開サフィックス（`Domain=com`・`Domain=co.uk` 等）、別ホストは拒否して保存しない。
- **`Path` 一致（RFC 6265 §5.1.4）**:
  - `Path` 属性が省略または `/` 始まりでない場合、要求パスから RFC 6265 の既定パスを算出する。
  - `req_path == cookie.path`、`cookie.path` が `/` 終わりで `req_path.starts_with(cookie.path)`、または `req_path.starts_with(cookie.path + "/")` のときに一致する（`/app` は `/apple` に一致しない）。送信時は `path` の長い順に並べる。
- **`Secure` と接頭辞**:
  - `Secure`（および `HttpOnly`）属性は RFC 6265 §5.2 に従い `Secure=1` のように値が付いても属性名で認識する。`Secure` 属性のある Cookie は `https` 要求でのみ送信し、`http` 要求には決して付与しない。
  - `__Secure-` 接頭辞は `Secure` かつ HTTPS 応答からのみ、`__Host-` 接頭辞はさらに `Domain` 省略かつ明示的な `Path=/` 属性がある場合のみ受理する（既定パスが `/` になるだけでは不可）。
- **有効期限（`Max-Age` と `Expires`）**:
  - `Max-Age` は `Expires` より優先する。`Max-Age <= 0` または `Expires <= now_ms` の場合は既存の同名 `(domain, path, name)` Cookie を即座に削除し保存しない。
  - `Expires` は RFC 9110 §5.6.7 の 3 形式（IMF-fixdate、RFC 850、asctime）を曜日名も含めて純粋な整数暦計算で解析する。
- **サイズ上限**:
  - 1 件の `Set-Cookie` ヘッダーは最大 4,096 バイト、ジャー全体は最大 256 件（超過時は期限切れを削除した上で最古の 1 件を破棄）、送出する `Cookie` ヘッダー（手動指定とジャーの結合後）は最大 8,192 バイトとし、結合後に 8,192 バイトを超える場合は `Err` を返す。

## 明示的 HTTP プロキシ

- プロキシは `ClientOptions.proxy = Some("http://host:port")` で明示的に指定した場合のみ使用する。
- **`HTTP_PROXY`・`HTTPS_PROXY`・`ALL_PROXY`・`NO_PROXY` などの環境変数は一切参照しない。** `std.web` は `Environment` エフェクトを宣言しないため、環境変数の暗黙読み取りは型・エフェクト検査の段階で不可能である。
- プロキシ URL はスキーム `http`、非空ホスト、明示ポート `1..=65535`、`userinfo`・クエリ・フラグメントなし、パス `/` のみを受け入れる。
- プロキシへの接続は `Tcp.connect` を用い、プロキシのホストが数値 IP なら `policy.network`、DNS ホスト名なら `Dns.resolve`（`policy.dns` かつ `policy.network`）で毎回検証する。ポリシーで許可されていないプロキシ宛先は `Err("permission denied: ...")` となる。
- **プロキシ経由時の宛先ポリシー検証**: プロキシ自体に加えて、初期要求およびすべてのリダイレクト先のターゲット宛先もプロキシへ接続する前に毎回 `Policy` で検証する。ターゲットには DNS ホスト名を要求し、`Dns.resolve(host, port)` で `policy.dns` と `policy.network` の両方を照合する（ターゲットへの直接 TCP 接続は行わない）。接続せずに `policy.network` を照合できない数値 IP リテラル宛てのプロキシ要求・リダイレクトは SSRF 防止のため `Err` で拒否する。
- 平文 HTTP 対象に対しては RFC 9112 §3.2.2 の絶対形式リクエストターゲット（`METHOD http://host[:port]/path HTTP/1.1` + `Host: host[:port]` + `Connection: close`）を送信する。応答の `Transfer-Encoding` と `Content-Length` はボディなし応答（`HEAD`・`204`・`205`・`304`）を含め無条件に検証し、同時指定・矛盾する重複 `Content-Length`・単一 `chunked` 以外の `Transfer-Encoding`（`gzip, chunked` や `chunked, chunked` 等）は密輸防止のため `Err` とする。`HEAD`・`304` の有効な `Content-Length` メタデータは本文を読まずに受理する。
- `https://` 対象に対する平文 HTTP プロキシ経由の送信は、平文フォールバックによる漏えいを防ぐため `Err("HTTPS via HTTP proxy (CONNECT tunnel) is not supported")` で拒否する（既存 TCP ストリームを TLS に昇格するホスト操作は将来の別 ADR で検討する）。

## 公開 API 一覧

- `std.http`:
  - `StoredCookie`, `CookieJar`, `cookie_jar()`
  - `parse_http_date(text: String) -> Result[Int, String]`
  - `store_set_cookie(...)`, `store_response_cookies(...)`, `cookie_header_for(...)`, `prune_cookies(...)` および `CookieJar` メソッド群
- `std.web`:
  - `ClientOptions`, `client_options()`, `Client`, `FetchResult`
  - `client(options)`, `client_with_cookies(options, cookies)`
  - `fetch(client, url, req)`, `fetch_at(client, url, req, now_ms)`
  - `client_request(client, address, req)`, `client_request_at(client, address, req, now_ms)`
  - `client_https(client, name, address, req)`, `client_https_at(client, name, address, req, now_ms)`
