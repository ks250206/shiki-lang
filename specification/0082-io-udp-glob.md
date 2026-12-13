# 0082 — 入出力の共通インターフェース（Reader / Writer）、バッファ付き書き込み、UDP、glob

採用。ファイル・標準入出力・TCP・メモリ上のバッファを同じ操作で読み書きし、大量の出力をバッファ付きで書き、許可した宛先とだけ UDP で通信し、走査中に照合して不要なディレクトリに入らない glob を提供する（#124）。新しい依存クレートは追加しない。Edition 2026 の既存の宣言・挙動・文言（`Fs.lines`、`Fs.append_text`、`Tcp.*`、`path.matches_glob`、`fs.walk`、`fs.find_glob` を含む）は変えない。

## 背景

読み込みは `fs.open_lines` / `next_line`（行）、`Fs.read_bytes`（一括）、`cli.read_line`（標準入力）、`Tcp.chunks`（TCP）と入力ごとに別の API だった。書き込みは `Fs.write_text`（新規）か、呼ぶたびに開いて閉じる `Fs.append_text` しかなく、大きな出力は文字列を全部作ってから書くしかなかった。UDP は HTTP/3 と WebRTC の内部でだけ使われ、`fs.find_glob` はルート以下を全部走査してから照合していた。

## Reader と Writer

`Reader` と `Writer` は組み込みのトレイトで、`Send`・`Sync` と同じく型検査器が実装を知っている。実装するのはホストのストリームハンドルだけで、`impl Reader for T` は書けない（`SHK-T007`）。利用者が同名の `trait Reader` / `trait Writer` を宣言した場合は、そのプログラムではその宣言が優先する（既存のプログラムは変わらない）。

| 型 | 作成 | Reader | Writer | 効果 |
| --- | --- | --- | --- | --- |
| `FileReader` | `Fs.open_reader(path)` | ○ | | `FileSystem` |
| `FileWriter` | `Fs.create_writer(path)`、`Fs.append_writer(path)` | | ○ | `FileSystem` |
| `TcpStream` | `Tcp.connect(address)` | ○ | ○ | `Network` |
| `Stdin` | `Io.stdin()` | ○ | | `Console` |
| `Stdout`、`Stderr` | `Io.stdout()`、`Io.stderr()` | | ○ | `Console` |
| `ByteBuffer` | `Io.buffer()` | ○ | ○ | なし（`Async` のみ） |

操作は `Io` 名前空間のホスト操作で、すべて `await` し、`Result[T, String]` を返す。`Async` に加えて、引数のハンドルの型が定める上表の効果を要求する。

| 操作 | T | 意味 |
| --- | --- | --- |
| `Io.read(r, n)` | `Option[Array[Int]]` | 1〜`n` バイト（ハンドルごとの上限まで）。終端は `None` |
| `Io.read_until(r, delimiter, limit)` | `Option[Array[Int]]` | 区切りのバイトを含めて返す。区切りがないまま終端に達したら残りを返し、次は `None` |
| `Io.read_line(r)` | `Option[String]` | LF または CRLF を除いた UTF-8 の 1 行。改行のない最終行も返す |
| `Io.write(w, data)` | `Unit` | `data` は `String`（UTF-8）または `Array[Int]`（各 0〜255） |
| `Io.flush(w)` | `Unit` | バッファを OS または出力先へ書き出す |
| `Io.close(s)` | `Unit` | Reader と Writer のどちらでもよい。何度呼んでもよい |
| `Io.stdin()`、`Io.stdout()`、`Io.stderr()` | ハンドル | 標準入出力のハンドル |
| `Io.buffer()` | `ByteBuffer` | 空のメモリ上のバッファ |
| `Io.contents(buffer)` | `Array[Int]` | 未読のバイトの写し（消費しない） |

### 効果と総称関数

効果はハンドルの型から決まり、呼び出し箇所で明示される。`Io.read(file, 64)` は `FileSystem`、`Io.read(socket, 64)` は `Network` を要求する。総称関数 `async fn copy[R: Reader, W: Writer](r: R, w: W) ... effects { Async }` の本体では、型引数のハンドルに対する `Io` 操作は `Async` だけを要求する。代わりに、型引数を具体的なハンドルで具体化した関数が、そのハンドルの効果を宣言しなければならない（`SHK-E001`）。ファイルを TCP へ写す `io.copy(file, socket, n)` を呼ぶ関数は `FileSystem` と `Network` の両方を宣言する。ハンドルを選んだ場所が権限を使う場所なので、効果は呼び出し側の宣言から漏れない。`ByteBuffer` だけで具体化した呼び出しは追加の効果を要求しないため、同じ総称関数をテストではメモリ上のバッファで、本番ではファイルや TCP で実行できる。

効果は呼び出し箇所で有効な効果行と照合する（関数の宣言ではなく、閉包の中ならその閉包の効果行）。`Reader` / `Writer` 制約の型引数を持つ総称関数は、値（コールバック）として渡せない（`SHK-E001`）。値の関数型の効果行は宣言どおり `Async` だけになり、型引数が決めるハンドルの効果を書けないためである。`Io.read_line` などのホスト操作も値にはならない。値として渡すには、具体的なハンドルの型とその効果を宣言した関数で包む。その関数は `effects { Async }` だけを許すコールバックの引数には渡せない。

Shiki のメソッドは非同期にできないため、`Reader` / `Writer` は利用者がメソッドを実装するトレイトではなく、組み込みのハンドルの集合に名前を付ける制約とする。利用者定義の型に実装できるようにするには非同期メソッドが必要で、別の ADR で扱う。

### 上限と失敗

- ハンドルごとの上限は `TcpStream` が `receive_limit`、それ以外が `file_limit` と 512 KiB の小さい方。`read` の `n` は 1 以上（0 以下は `Err("expected a positive read size")`）で、上限を超える `n` は上限まで読む。`read` は「最大 `n` バイト」なので、総称関数は上限を知らずに大きめの `n` で読める。`read_until` の `limit` は失敗の条件を決めるため切り詰めず、1 以上・上限以下でなければ `Err("expected a read size of 1..N")`。区切りは 0〜255 の `Int`。
- `read_until` が区切りのないまま `limit` バイトを読むと `Err("delimiter not found within N bytes")`。`read_line` の 1 行（改行を除く）は `TcpStream` が `receive_limit`、それ以外が `file_limit` まで。超えると `Err`。不正な UTF-8 も `Err`。
- 読み取りの失敗はストリームを閉じる（`Fs.lines` と同じ）。以後の操作は `Err("stream closed")`。終端に達したファイルは記述子を解放し、以後は `Ok(None)` を返す。
- 1 回の書き込みは `TcpStream` が 64 KiB まで（`Tcp.send` と同じ）。`FileWriter` は書き込みのたびに、開いた時点ではなく現在のファイルの大きさ（ほかの Writer や `Fs.append_text` による増加を含む）に自分のバッファと今回の分を足した値が `file_limit` を超えないかを確かめ、超える書き込みを書く前に拒否する。`ByteBuffer` は未読のデータが `file_limit` を超える書き込みを拒否する。これらの拒否は `Err` で、ストリームは開いたまま。
- ハンドルを複製しても位置とバッファは共有する。1 つのハンドルの同時使用は `Err("stream busy")`（TCP は従来どおり読みと書きを別々に数える）。`close` はすべての別名に作用する。

### ハンドルごとの規則

- `FileReader` は 64 KiB の読み取りバッファを持ち、`read` 権限で通常ファイルだけを開く。
- `FileWriter` は 64 KiB の書き込みバッファを持つ。`Fs.create_writer` は `create` 権限で新規作成のみ（既存なら `Err`、`Fs.write_text` と同じ）。`Fs.append_writer` は `modify` 権限で既存の通常ファイルに追記する（`Fs.append_text` と同じ）。`close` はバッファを書き出してから閉じ、書き出しの失敗を `Err` で返す。バッファを書き出す直前にもファイルの現在の大きさで `file_limit` を確かめるため、同じファイルの 2 つの Writer がそれぞれ上限内でも、合わせて上限を超える分は書き出されない。上限を超える書き出しや OS の書き込みに失敗した Writer は、バッファを捨てて閉じる（後で再試行しない）。`close` を呼ばずに最後の参照を破棄した場合も書き出すが、失敗は報告されない。`defer { let _ = await Io.close(w) }` を保険にし、成功時は `(await Io.close(w))?` で失敗を確かめる。
- `TcpStream` の読み取りは `Tcp.recv` と同じ位置とバッファを共有する。`read_until` と `read_line` が読み過ぎた分は次の `Tcp.recv`・`Tcp.recv_text`・`Io.read` が先に返す。中止・期限切れは従来どおり接続を閉じる。`flush` は何もしない。
- `Stdin` は `Cli.read_line` と同じ入力源（`--stdin` で読み込んだ内容、または対話的な行単位の読み取り）と位置を共有する。どちらも使えない実行では `Err("permission denied: Io.stdin")`。
- `Stdout` は `println` と同じ出力先に書くため、出力の順序は保たれる。`Stderr` は `Cli.stderr` と同じ条件（JSON 診断の表示中は拒否）で標準エラーに書く。`close` はハンドルだけを無効にし、プロセスの標準入出力は閉じない。
- `ByteBuffer` は先入れ先出しのバッファで、書き込みは末尾に足し、読み取りは先頭から消費する。空のときの読み取りは終端（`None`）で、待たない。ポリシーは不要。

`std.io` は上の操作を型付きの関数で包み、`read_to_end`、`read_lines`、`write_line`、`write_lines`、`copy`、`contents_text` などの総称関数を提供する。

## バッファ付きの書き込み

```shiki
async fn save(rows: Array[String]) -> Result[Unit, String] effects { Async, FileSystem } {
  let out = (await Fs.create_writer("out/rows.csv"))?
  defer { let _ = await Io.close(out) }
  for row in rows {
    (await io.write_line(out, row))?
  }
  await Io.close(out)
}
```

`Fs.create_writer(path)` と `Fs.append_writer(path)` の権限、パスの解決、`file_limit` は対応する `Fs.write_text`・`Fs.append_text` と同じ。書き込みのたびにファイルを開き直さない。途中で失敗した場合は、そこまで書いた内容が残る（原子的な置き換えには `Fs.replace_text` を使う）。

## UDP

| 操作 | T |
| --- | --- |
| `Udp.bind(address)` | `UdpSocket` |
| `Udp.send_to(socket, address, data)` | `Unit` |
| `Udp.recv_from(socket)`、`Udp.recv_from(socket, n)` | `(String, Array[Int])` |
| `Udp.local_address(socket)` | `String` |
| `Udp.close(socket)` | `Unit` |

効果は `Async` と `Network`。許可はポリシーの `udp` で与え、TCP の `network`、HTTP/3 の `http3`、WebRTC の `webrtc` とは独立している。

```json
{"udp": [{"bind": "127.0.0.1:0", "peers": ["127.0.0.1:9000", "[::1]:9000"]}]}
```

- `bind` は待受アドレス。`Udp.bind` の引数と完全に一致しなければならない。ポート 0 を許可した場合だけ OS が選ぶ一時ポートを使え、実際のアドレスは `Udp.local_address` で得る。同じ `bind` の重複、マルチキャストまたはブロードキャストの `bind`、空の `peers`、ポート 0 の相手、未指定（`0.0.0.0`、`::`）・マルチキャスト・ブロードキャストの相手、重複した相手はポリシー読み込みエラー。
- `peers` はそのソケットが送受信できる相手の `IP:port`。`send_to` の宛先はこの一覧と一致しなければならない（`Err("permission denied: Udp.send_to")`）。受信では一覧にない送信元のデータグラムを捨て、次を待つ。IPv4 射影 IPv6 アドレスは IPv4 として照合する。IPv6 のスコープ（`[fe80::1%2]:9` の `%2`）は区別し、フローラベルは無視する。名前解決はしない（アドレスは数値のみ）。
- 送信は 1 データグラム 65,507 バイトまで。`recv_from` の `n` は 1〜65,507（既定 65,507）で、`n` を超えるデータグラムは消費したうえで `Err("datagram exceeds N bytes")` を返す（切り詰めて返さない）。
- ホストの `timeout_ms`、`Task.timeout`、`Task.select` による中止は `Err("timeout or cancellation")`。データグラムは途中の状態を持たないので、ソケットは開いたまま再利用できる。送信と受信はそれぞれ同時に 1 件まで（`Err("UDP sender busy")`、`Err("UDP receiver busy")`）。`close` は全別名に作用し、何度呼んでもよい。ブロードキャストとマルチキャストは有効にしない。

## glob

- `path.expand_braces(pattern) -> Result[Array[String], String]` は `{a,b}` を左から順に展開する。入れ子と `/` を含む候補（`{src,tests/unit}/*.shiki`）、空の候補（`a{,.bak}`）を受け付ける。シェルと異なり、`{a}` と `{}` も候補が 1 つの組として展開する（`a` と空文字列）。組の外の `,` は通常の文字で、`{` と `}` をエスケープする方法はない（波括弧を含む名前は `fs.find_glob` や `path.matches_glob` で探す）。
- 展開は再帰せず明示的なスタックで行い、上限を超える前に `Err` を返す。パターンは 4,096 文字、組は 64 個、入れ子は 16 段、展開結果は 1,024 通りかつ合計 65,536 文字まで。対応しない `{` / `}` も `Err`。
- `path.matches_glob_braces(pattern, p) -> Result[Bool, String]` は展開した候補のいずれかが `path.matches_glob` と一致するかを返す。どちらも純粋な関数で、すべてのターゲットで同じ結果になる。`path.matches_glob` 自体は `{` を通常の文字として扱い続ける。
- `fs.glob(pattern)` と `fs.glob_limit(pattern, max_entries)` はファイルのルートからの相対パターンで照合し、一致したパスを重複なく昇順で返す（効果は `Async` と `FileSystem`、`read` 権限）。`*`・`?`・`**` の意味は `path.matches_glob` と同じで、結果は「ルート以下の全項目のうち `path.matches_glob_braces` と一致するもの」に等しい。シェルと異なり、`*` と `?` は `.` で始まる名前にも一致する。同じ候補が繰り返されても（`{a,a}`）結果は重複しない。
- 走査は展開した各パターンの位置の集合を持ってディレクトリを下る。位置には番号を付けて集合で重複を除くため、1 段の処理は位置の数に比例する。続きが一致し得ないディレクトリには入らない。次の要素がワイルドカードを含まない名前だけなら、一覧を取らずにその名前の有無だけを調べる。このため大文字と小文字を区別しないファイルシステムでは、ワイルドカードを含まない要素は（シェルの glob と同じく）OS の名前解決に従って一致し、結果のパスはパターンの綴りになる。ただし大文字と小文字だけが異なる名前（`{A,a}.txt`）を同じディレクトリで調べる場合は一覧を取り、実際の名前とだけ照合するため、1 つの項目を 2 度返さない。
- 一覧は `Fs.list` と同じ制限に従う。1 つのディレクトリの項目が 16,384 を超える場合や UTF-8 でない名前を含む場合、そのディレクトリの一覧が必要なパターンは `Err` になる。名前の有無を調べるだけのディレクトリには影響しない。`**` の下だけを全走査する。シンボリックリンクはたどらない（リンク自体は一致し得る）。
- 調べた項目の数が `max_entries`（`fs.glob` では 65,536）を超えると `Err("glob entry limit exceeded")`。空・絶対パス・`..` を含むパターンは `Err`。
- `fs.find_glob(root, pattern, max_entries)` と `fs.walk` は変えない。

## ターゲット

`Io`・`Udp`・`Fs.open_reader`・`Fs.create_writer`・`Fs.append_writer` は標準インタプリタで実行する。ネイティブ AOT・WASM AOT・JavaScript・ブラウザでは、ほかのホスト操作と同じくビルド時に `SHK-B001` で拒否する。`path.expand_braces` と `path.matches_glob_braces` は純粋な `std.path` の関数で、すべてのターゲットで同じ結果を返す。

## 検証

`crates/shiki-interpreter/tests/io_streams.rs` は各ハンドルの読み書き、`read_until`・`read_line` の上限と終端、別名と `close`、`defer` による書き出し、権限と `file_limit`、効果の要求（具体的な型と総称関数の具体化）、TCP の読み過ぎた分の共有、UDP の許可・拒否・切り詰めの拒否・期限切れ後の再利用、glob の展開・枝刈り・`matches_glob_braces` との一致を確かめる。レビューで見つかった不具合の回帰試験として、総称関数を値として渡す経路（`FileReader`・`TcpStream`・`Stdout`）の拒否、`Mutex` に入れた `Stdout`、同じファイルへの 2 つの Writer と失敗後の破棄、展開の各上限、多数の候補と `**` を含む glob、大文字と小文字だけが異なる名前・ドットファイル・一覧の上限、UDP のスコープと非ユニキャストの拒否も確かめる。`crates/shiki-cli/tests/files.rs` は `Stdin` と `Cli.read_line` の位置の共有、`Stdout` と `println` の順序、JSON 診断時の `Stderr` の拒否を、`crates/shiki-cli/tests/portable_standard.rs` は `path.expand_braces`・`path.matches_glob_braces` がインタプリタ・JavaScript・ネイティブ・WASM で同じ結果を返すこと、`Io`・`Udp`・`Fs.create_writer` がほかのターゲットで `SHK-B001` になることを確かめる。`fs.find_glob` の既存の試験はそのまま通る。
