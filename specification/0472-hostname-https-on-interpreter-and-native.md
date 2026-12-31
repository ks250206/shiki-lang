# ADR 0472 — インタプリタと Native のホスト名限定 HTTPS 権限

採用。[#1127](https://github.com/ks250206/shiki-lang/issues/1127)、v0.14.3。
[ADR 0459](0459-wasip2-hostname-https-and-web-client.md) の `https_hosts` を、
`shiki run`（インタプリタ）と `--target native` にも広げる。Core Δ = 0。
Runtime ABI v4、Host ABI v2、Provider ABI v1 は変えない。

## 背景

インタプリタと Native の HTTPS は、`network` に書いた数値の `IP:ポート` と、同じ
アドレスの `tls` を必要とした。CDN やクラウドの API は IP アドレスを予告なく変える
ため、運用中のプログラムが突然つながらなくなる。wasip2 だけはホスト名で許可できた。

## 決定

ポリシーに `https_hosts` を加える。文法、正規化、重複の扱いは ADR 0459 と同じ。
ASCII のホスト名と任意のポートを完全一致で照合し、ポートの既定値は 443。
ワイルドカード、サフィックス指定、IP アドレス、URL は書けない。

```json
{ "https_hosts": ["api.example.org", "files.example.org:8443"] }
```

宛先は `https://` とホスト名、任意のポートで書く。`https://` は小文字の完全一致で、
ほかの綴りと数値の宛先は従来どおり平文の `network` として照合する。

名前解決、接続、証明書の名前の検証は、ランタイムの 1 回の操作とする。

1. 宛先を解析し、`https_hosts` と照合する。許可がなければ、名前解決をする前に
   `permission denied: OP` を返す。
2. 名前を 1 回だけ解決する。答えから、届いてよいアドレスだけを残す（次節）。
3. 残ったアドレスのどれかに、数値のまま接続する。名前を再び解決することはない。
4. 許可した名前で TLS の証明書を検証し、HTTP の `Host` と `:authority` にも同じ
   名前を使う。

プログラムは解決結果を受け取らず、差し替えることもできない。検査した後に別の
アドレスへ接続する隙がないので、DNS リバインディングで検査を通り抜けられない。

`https_hosts` は独立した権限である。平文 HTTP、`Dns.resolve`、TCP、UDP、待ち受けは
許可しない。逆に `network`、`dns`、`tls` は `https://` の宛先を許可しない。
`web.https` など IP を固定する API は、これまでの `network` と `tls` で動く。

## 社内のアドレス

公開された名前が社内のアドレスを指すと、許可した名前を通して内部のサービスに届く
（SSRF）。そこで、**公開アドレス以外には既定で接続しない**。判定は IANA の特殊用途
アドレスの一覧（RFC 6890）に従い、公開と分からないものは拒否する。

- IPv4：ループバック、プライベート、リンクローカル（クラウドのメタデータの
  169.254.169.254 を含む）、共有（100.64.0.0/10）、文書用、測定用、マルチキャスト、
  予約、ブロードキャスト。
- IPv6：2000::/3 の外側すべて（ループバック、ユニークローカル、リンクローカルなど）と、
  その中の Teredo、6to4、文書用。
- `::ffff:a.b.c.d` と NAT64（64:ff9b::/96）は、中の IPv4 アドレスで判定する。

社内の HTTPS サーバーには、名前を `https_hosts` に、そのアドレスとポートを `network`
に書く。ポートを含めて一致したアドレスだけに届く。新しい設定は増やさない。

```json
{
  "https_hosts": ["api.corp.example:8443"],
  "network": ["10.0.0.5:8443"]
}
```

答えに公開アドレスと内部のアドレスが混ざるときは、内部のアドレスだけを外す。
1 つも残らなければ、名前を示して `network` の指定を案内する。

独自の認証局を使うサーバーには、同じ名前とアドレスの `tls` に `ca_der` を書く。
接続先がその項目と一致したときだけ、その認証局で検証する。一致しなければ公開の
認証局で検証するので、`tls` を書いても検証が弱くなることはない。

## 使える API

| API | `https_hosts` |
| --- | --- |
| `Http.get`、`Http.post`、`Http.request`、`Http.connect` | 使える |
| `web.request`、`web.send`、`web.request_stream`、`web.send_stream`、`web.start_upload`、`web.upload` | 使える（上の API の上にある） |
| `web.fetch`、`web.fetch_at` | 使える。許可がなければ、従来どおり `dns`・`network`・`tls` で判定する |
| `Https.*`、`web.https`、`web.https_stream`、`web.client_https` | 使えない。IP を固定する API のまま |
| `Tcp.connect_tls`、WebSocket、`Http3.*`、`Smtp.send` | 使えない |

`Tcp.connect_tls` を含めないのは、`https_hosts` が HTTP の要求だけを許す権限で、
wasip2 と同じ意味を保つためである。任意のバイト列を送れる TLS ソケットは、より広い
権限になる。署名付き URL への大きな本文の送信は
[ADR 0383](0383-http-streaming-and-sse.md) の長さの宣言（#1128）でできるので、
自作の HTTP を TLS ソケットに流す必要はない。

`web.fetch` は、送信前に返る 2 つの誤り（許可がない、名前が文法に合わない）のときだけ
従来の経路に移る。一度送った要求を別の経路で送り直すことはない。

## リダイレクト、プロキシ

- `web.fetch` のリダイレクトは既定で追わない。`max_redirects` を指定すると、宛先ごとに
  同じ手順で許可を調べる。許可していない名前とポートには接続しない。HTTPS から
  HTTP への転送は拒否する。wasip2 と違い、許可した別の名前へは移れる。IP を固定する
  権限で以前からできたことに合わせた。別の名前に移ると、`Authorization`、`Cookie` などは
  従来どおり取り除く。
- `web.request` と `Http.*` はリダイレクトを追わない。
- プロキシは使わない。`HTTPS_PROXY` などの環境変数も読まず、`web.ClientOptions` の
  `proxy` と HTTPS の宛先の組は従来どおり拒否する。プロキシを通すと、接続先の検査が
  意味を失う。

## 接続と時間

- 1 つの名前から試すアドレスは 16 個まで。`timeout_ms` を個数で分け、応答しない
  アドレスが 1 つあっても残りを試す。全体は従来どおり `timeout_ms` で終わる。
- `Http.connect` は、この時点で名前解決から TLS まで終える。その後は同じ接続を使い、
  解決し直さない。HTTP/2 と HTTP/1.1 は ALPN で選ぶ。
- 平文の HTTP をホスト名で許可する `http` は wasip2 だけに残す。平文では相手を
  確かめる手段がない。

## ほかのターゲット

JavaScript は `https_hosts` を読むが使わず、警告を出す。`shiki policy check` は
インタプリタ、Native、wasip2 で宛先と許可を照合し、使っていない許可を報告する。
`network` と `tls` の項目は、同じポートや名前の `https_hosts` を使う呼び出しがあれば
使用済みとする。動的な宛先は、これまでどおり「不明」とする。

Native では、HTTP クライアントを使うプログラムに TLS の実装もリンクする。宛先が
実行時に決まるためである。サーバーだけのプログラムには加えない。

## 採らなかった案

- **`network` にホスト名を書けるようにする。** 数値の許可は平文と TCP にも効く。
  ホスト名では、その 2 つで相手を確かめられない。
- **`*.example.org`。** 利用者が名前を作れるサービスでは、許可の範囲が広がり過ぎる。
- **社内のアドレスを許す真偽値。** 1 つの名前のために、すべての内部のポートが開く。
- **`Dns.resolve` の結果を `Https.request` に渡す。** 許可するアドレスを先に書けない
  という元の問題が残る。

## 検証

- `crates/shiki-interpreter/src/host/network/https_hosts.rs`：文法、照合、アドレスの判定。
- `crates/shiki-cli/tests/selfhost_net.rs`：インタプリタと Native で同じ結果になること。
  許可した名前、許可していない名前・ポート・転送先、証明書の名前の不一致、
  内部のアドレス、平文への転送、ストリーミング。
- `crates/shiki-cli/tests/policy_cli.rs`：`shiki policy` の照合と未使用の許可。
