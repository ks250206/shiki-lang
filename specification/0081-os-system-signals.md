# 0081 — OS・システムの情報、一時ファイル、シグナル

採用（#123）。実行中のホストについての情報（プラットフォーム、ホスト名、プロセス ID、作業ディレクトリ、ホーム・一時ディレクトリ）、後片付けされる一時ファイル・一時ディレクトリ、SIGINT・SIGTERM による段階的な停止を扱えるようにする。新しい Cargo 依存は追加しない（標準ライブラリ、既存の cap-std と tokio、標準ライブラリがすでにリンクしている C ライブラリの関数だけを使う）。

## 原則

[ADR 0009](0009-host.md) と [0065](0065-host-files-process.md) の権限モデルをそのまま適用する。

1. **実行するホストに依存する値は、すべてエフェクト付きのホスト操作で得る。** 純粋な関数・`comptime`・定数畳み込みからは読めない。純粋な部分はどのホストでも同じ結果を返す（検証・キャッシュ・Wasm との一致の前提）ので、OS 名や CPU 数を純粋な値にすると、ビルドしたマシンの値が成果物に焼き込まれ、検証済みの性質がホストごとに変わってしまう。
2. **エフェクトの宣言は許可を与えない。** 実行時の許可はポリシーで項目ごとに明示し、既定はすべて拒否する。拒否は `Err("permission denied: <操作>")`。
3. **ファイルへのアクセスは `files.root`（[ADR 0068](0068-unified-file-root.md)）の外に出ない。** ホストの絶対パスを返す操作は表示・記録用で、その値を `Fs` に渡しても絶対パスとして拒否される。作業ディレクトリを変更する操作は提供しない。一時ファイルは root の中にだけ作る。
4. **対応しない実行環境では fail-closed。** ネイティブ・WASI・JavaScript の出力とブラウザーの評価器は、これらの操作を含むプログラムを `SHK-B001` で拒否する。標準インタプリタでも OS が機能を持たない場合は、黙って既定値を返さずに `Err` を返す。

## 操作

すべて `await` で呼び、結果は `Result[T, String]`。`async fn` と `Async` に加え、表のエフェクトが必要になる。

| 呼び出し | `T` | エフェクト | 実行時の許可 |
| --- | --- | --- | --- |
| `Sys.platform()` | `Platform` | `Environment` | `system` に `"platform"` |
| `Sys.hostname()` | `String` | `Environment` | `system` に `"hostname"` |
| `Sys.pid()` | `Int` | `Environment` | `system` に `"pid"` |
| `Sys.cwd()` | `String` | `Environment` | `system` に `"cwd"` |
| `Sys.home_dir()` | `Option[String]` | `Environment` | `system` に `"home_dir"` |
| `Sys.temp_dir()` | `String` | `Environment` | `system` に `"temp_dir"` |
| `Fs.create_temp_dir(prefix: String)` | `String` | `FileSystem` | `files.temp` と `create`・`modify` |
| `Fs.create_temp_file(prefix: String, suffix: String)` | `String` | `FileSystem` | `files.temp` と `create`・`modify` |
| `Fs.remove_temp(path: String)` | `Unit` | `FileSystem` | `modify` |
| `Signal.listen()` | `Unit` | `Process` | `signals` に 1 つ以上 |
| `Signal.next()` | `String` | `Process` | `signals` に 1 つ以上 |
| `Http.shutdown(server: HttpServer)` | `Unit` | `Network` | 待受の許可（`Http.listen` と同じ） |
| `Http.drain(server: HttpServer, timeout_ms: Int)` | `Bool` | `Network` | 待受の許可（`Http.listen` と同じ） |

`Sys` と `Signal` は `Smtp`・`Dns` と同じく、同名のローカル変数・取り込みの別名がないときだけホスト操作の名前空間として読む（Edition 2026 で `Sys.x()`・`Signal.x()` は有効なプログラムでなかった）。

### プラットフォーム（`Sys.platform`）

`Platform` は `ProcessOutput`・`FileMetadata` と同じホストのレコード型で、利用者の宣言が優先する。

| フィールド | 値 |
| --- | --- |
| `os` | Rust の `std::env::consts::OS`（`"linux"`、`"macos"`、`"windows"`、`"freebsd"` など） |
| `arch` | `std::env::consts::ARCH`（`"x86_64"`、`"aarch64"` など） |
| `family` | `"unix"` または `"windows"`（`std::env::consts::FAMILY`） |
| `cpu_count` | このプロセスが使える並列度（`available_parallelism`、1 以上）。取得できなければ `Err` |

OS のバージョン、カーネル、CPU の型番は返さない（識別に使える情報を最小にする）。エフェクトを `Environment` にしたのは、値が「実行環境」の性質で、環境変数と同じく指紋採取に使えるためである。`Random` や `Clock` と同じく、許可がない限り読めない。

### ホスト名・プロセス ID・ディレクトリ

- `Sys.hostname()`：Unix は `gethostname(2)`、Windows は `COMPUTERNAME`。255 バイトを超える値、UTF-8 でない値、空の値は `Err`。
- `Sys.pid()`：`std::process::id()`。
- `Sys.cwd()`：プロセスの作業ディレクトリの絶対パス（`std::env::current_dir`）。
- `Sys.home_dir()`：`std::env::home_dir`。決められなければ `Ok(None)`。
- `Sys.temp_dir()`：OS の一時ディレクトリの絶対パス（`std::env::temp_dir`）。存在の確認や作成はしない。

`cwd`・`home_dir`・`temp_dir` は絶対パスだけを返す。`HOME=relative` や空の `TMPDIR` のように相対パスや空の値になる場合は、読む側によって別の場所を指してしまうため `Err("<home directory など> is not an absolute path")` とする（`home_dir` は値が空なら OS のユーザー情報に頼り、それでも決められなければ `Ok(None)`）。パスが UTF-8 でなければ `Err("path is not UTF-8")`。

#### 作業ディレクトリと `files.root` の関係

`Fs` には「現在のディレクトリ」がない。すべての相対パスはポリシーの `files.root` から解決し、プロセスの作業ディレクトリは参照しない（ルートはポリシーファイルの場所を基準に一度だけ開く）。そのため `chdir` に当たる操作を設けず、`Fs.current_dir()` も提供しない（パスが作業ディレクトリから解決されると誤解させるため）。`Sys.cwd()`・`Sys.home_dir()`・`Sys.temp_dir()` が返すのはホストの絶対パスで、次の理由でサンドボックスを越えない。

- `Fs` の全操作は絶対パス・親要素（`..`）・NUL・コロン・バックスラッシュを拒否し、ディレクトリハンドル（cap-std）から解決する。返された絶対パスを渡しても `Err` になる。
- `Process.spawn` の `cwd` はポリシーの `spawns` と完全一致したときだけ使える（ADR 0065）。
- 値を得ること自体を `system` で項目ごとに許可する。パスにはユーザー名などが含まれるため、既定では読めない。

### 一時ファイルと一時ディレクトリ

ポリシーの `files` に `temp` を追加する。`root` からの相対パスで、`relative` と同じ規則（絶対パス・`..`・NUL・コロン・バックスラッシュを拒否、`"."` は root 自体）で読み込み時に検査する。

```json
{"files": {"root": "workspace", "allow": ["read", "create", "modify"], "temp": ".tmp"}}
```

- `Fs.create_temp_dir(prefix)` は `temp` の下に新しいディレクトリを作り、そのパスを `root` からの相対パス（区切りは `/`）で返す。`Fs.create_temp_file(prefix, suffix)` は空の通常ファイルを作る。返したパスは通常の `Fs` 操作にそのまま渡せる。
- 両方とも `create` と `modify` を要求する。後片付け（削除）は変更に当たるので、作る時点で消せることを保証する。中身の読み書きには通常の許可（`read`、一時ディレクトリの中に作る `write_text` は `create`、一時ファイルの上書き `replace_text`・追記 `append_text` は `modify`）が要る。暗黙の相互許可はない。
- `temp` がないポリシー、または従来の `read_root`・`create_root`・`modify_root` のポリシー（操作ごとにルートが異なり、返したパスが別のファイルを指しうる）では `Err("permission denied: …")`。
- 名前は `prefix + 連番 + suffix`。連番はポリシーごとに 1 から数え（同じポリシーを共有する実行どうしでも重ならない）、既に項目があれば次の番号を試す（1024 回まで）。作成は排他的（ディレクトリは `mkdir`、ファイルは `O_CREAT|O_EXCL`）で、既存の項目やシンボリックリンクを開くことはない。乱数を使わないのは、名前からプログラムが OS 乱数を得られないようにし（`random` の許可を迂回しない）、実行結果を再現可能にするためである。`prefix` は 64 バイト、`suffix` は 32 バイトまでで、`/`・`\`・`:`・NUL・制御文字を含められない。
- Unix では一時ディレクトリを `0700`、一時ファイルを `0600` で作る。`temp` のディレクトリがなければ（`create` の権限で）作る。`temp` は信頼できない利用者と共有しない場所を指定する（名前は予測できるため、共有すると番号を先取りされて作成に失敗しうる。内容が漏れたり別のファイルを開いたりはしない）。
- 作った一時項目は**実行ごと**に記録する。同じ実行のタスクは記録を共有し、同じ `Policy` を使う別の実行（埋め込み先の並行な `run_with` など）の項目は見えず、消さない。
- `Fs.remove_temp(path)` は、この実行で `create_temp_*` が返したパスだけを受け付け（同じ文字列）、ディレクトリは中身ごと削除する。シンボリックリンクはたどらず、リンク自体を消す（cap-std の `remove_dir_all`）。既に消えていれば成功とし、登録を外す。登録にないパスは `Err`。`Fs.remove` は従来どおり空のディレクトリしか消さない。誤ったパスで root を再帰的に消す事故を、登録の照合で防ぐ。
- **自動の後片付け**：`main` が終わったとき（正常終了、`Err`、実行時エラー、`Cli.exit`）、ホストはその実行で削除されずに残っている一時項目を作成と逆の順に削除する。記録はその実行の最後の参照が破棄されるときにも片付くので、インタプリタ内部のパニックで巻き戻る場合も残らない。`defer { let _ = await Fs.remove_temp(dir) }` で、ブロックを抜けた時点で早めに消せる。`defer` はタスクの中止時にも猶予の間に実行される。強制終了（SIGKILL、2 度目のシグナル、クラッシュ）では残ることがある。1 回の実行で同時に存在できる一時項目は 4096 個まで。

### シグナル

ポリシーの `signals` は受け取るシグナルの配列で、`"interrupt"`（SIGINT、端末の Ctrl-C）、`"terminate"`（SIGTERM、サービス管理やコンテナの停止）、`"hangup"`（SIGHUP）を指定できる。未知の名前と重複は読み込みエラー。

- `Signal.listen()` は許可されたシグナルのハンドラーを導入する。以後、それらのシグナルはプロセスを終了させずに保留される。導入はプロセス全体で一度だけ行い、取り消さない。何度呼んでもよい。
- `Signal.next()` は（未導入なら導入してから）許可されたシグナルが届くまで待ち、その名前を返す。`listen` 以後に届いたシグナルは、`next` を呼んでいない間も失われない（種類ごとに保留する）。同時に複数が保留されているときは `terminate`、`interrupt`、`hangup` の順に返す。許可していないシグナルは扱わず、既定の動作（終了）のままになる。
- **協調的な中止**：`Signal.next()` には通信のような既定の期限（`timeout_ms`）を適用せず、シグナルか中止まで待つ。`Task.timeout`、`Task.select` で他のタスクが先に終わった場合、グループの失敗はいずれも数ミリ秒以内に待ちを打ち切り、通常の中止（`SHK-R009`）として扱う。期限が欲しいときは `await Task.timeout(ms, Signal.next())` と書く。
- **中止で失わない**：待ちは保留を取る前に中止を確かめるので、中止された待ちはシグナルを取らない。取った直後に中止が重なった場合や、`Signal.next()` を直接渡したタスクの値を VM が捨てる場合（`Task.timeout` の期限切れ、`Task.select` で負けた枝、失敗した `Task.join`）は、そのシグナルを保留に戻し、次の `Signal.next()` が返す。プログラムの関数がいったん受け取った値は配送済みとして扱う。
- **強制終了の保証**：同じ種類のシグナルが未配送のまま保留されているときにもう一度届くと、ハンドラーはシグナル安全な `signal(SIG_DFL)` で既定の動作に戻し、`raise(sig)` で同じシグナルを送り直してプロセスを終了する。停止処理が止まっても、Ctrl-C を重ねればプログラムを終了できる（保留中の 1 回は配送待ちなので、配送後の停止処理中は 2 回）。このとき一時項目の後片付けは行われない。
- ハンドラーはシグナル安全な原子的カウンターの加算（と上の `signal`・`raise`）だけを行う。待つ側は数ミリ秒ごとに中止とカウンターを確かめる。
- ハンドラーは std がリンクする C ライブラリの `signal()` で導入する。`signal()` が BSD の意味論（ハンドラーが残り、中断された呼び出しは再開し、処理中は同じシグナルを止める）を持つ Linux（glibc・musl）、Android、macOS、iOS、FreeBSD、NetBSD、OpenBSD、DragonFly BSD で使える。illumos・Solaris・AIX など `signal()` が一度の配送でハンドラーを外しうる Unix、Windows などその他の OS では `Signal.listen`・`Signal.next` は `Err("signal handling is not supported on this platform")` を返す（ポリシーの読み込みは失敗させず、同じポリシーを OS 間で共有できる）。Windows のコンソール制御イベントは、閉じる操作の後に処理の猶予を確保する仕組みが別に要るため、後の課題とする。
- 終了コードの慣例として、`std.sys.exit_status(name)` は `128 + シグナル番号`（`interrupt` は 130、`terminate` は 143、`hangup` は 129）を返す。`Cli.exit` と組み合わせる。

### HTTP サーバーの段階的な停止

`Http.close`（[ADR 0069](0069-http-server-concurrency.md)）は実行中のハンドラーを中止する（後片付けの猶予 250 ms、応答の送出に最大 2 秒）。停止のシグナルを受けたサーバーには、処理中の要求を最後まで返してから止まる手順が要るため、`Http.shutdown(server)` を追加する。

- 新しい接続の受け付けをやめ、待ち受けのソケットを閉じてから戻る。戻った時点で同じアドレスを再び待ち受けられる。持続接続は処理中の要求に応答してから閉じる（hyper の graceful shutdown）。
- 「処理中の要求」は、ヘッダーを受け取ってから応答を送り出すまでの要求（本文の受信中、キューで待機中、ハンドラーの実行中）である。何もしていない持続接続は含まない。
- `Http.accept` は、処理中の要求が残る間はキューの要求を返し続け、なくなると `Err("HTTP server closed")` を返す。`web.serve_concurrent` の各レーンは処理中の要求を終えてから止まる。
- ハンドラーは中止しない（`Http.while_open` の中止スコープを発火させない）。その後の `Http.close` は従来どおり残りを中止し、最大 2 秒で閉じる。`shutdown`・`close` は何度呼んでもよい。

`Http.drain(server, timeout_ms)` は `Http.shutdown` の後で、処理中の要求がなくなり、`Http.accept` で渡した要求にすべて応答するまで最大 `timeout_ms`（0〜10000）待つ。なくなれば `Ok(true)`、時間切れなら `Ok(false)`、`shutdown` 前は `Err`。`Task.sleep` と同じく自身の時間で上限を決めるため、ポリシーの `timeout_ms` による暗黙の期限は適用せず、中止だけで打ち切る（`Task.sleep(10000)` も同様に、暗黙の 10 秒の期限と競合しない）。

`std.web.serve_until_signal(server, handle, options, grace_ms)` はこれらを組み合わせる。`serve_concurrent` と同じレーンと、`Signal.next()` を待つタスクを `Task.select` で並べ、シグナルを受けると `Http.shutdown` を呼び、処理中の要求が終わるのを最大 `grace_ms`（0〜600000）待つ。猶予は単調時計（`Clock.monotonic_nanos`）で測り、`Http.drain` を 10 秒以下に区切って呼ぶので、10 秒を超える猶予も途中で切れない。

- 期限内に処理中の要求がなくなれば、レーンが自然に終わり、その結果が返る：ハンドラーが失敗していれば最初の失敗の `Err(メッセージ)`、なければ `Ok(Some(シグナル名))`。ハンドラーの失敗はレーンの値として運び、サーバー終了の文字列と取り違えない。
- 何も処理していないサーバーは `grace_ms` が 0 でも `Ok(Some(シグナル名))` で止まる。
- 要求数（`options.count`）に達したなど他の理由で終われば `Ok(None)`（ハンドラーの失敗があれば `Err`）。
- 期限を過ぎればハンドラーを中止して `Err("graceful shutdown after <シグナル名> exceeded <grace_ms> ms")` を返す。
- 入口で `defer` に `Http.close` を登録するので、引数の誤り、シグナルの許可がない場合、呼び出し側の中止（`Task.timeout` など）を含むどの終わり方でもサーバーを閉じ、アドレスをすぐ再利用できる。通常の終了では明示的に `Http.close` を呼び、その失敗も返す。

エフェクトは `{ Async, Clock, Network, Process | e }`。シグナルの許可がなければ、待受を始めずに直ちに `Err("permission denied: Signal.listen")` を返す。

```shiki
import std.http
import std.sys
import std.web

async fn hello(req: http.Request) -> Result[http.Response, String] effects { Async } {
  http.text(200, "hello " + req.path)
}

async fn serve() -> Result[Option[String], String] effects { Async, Clock, Network, Process } {
  let server = (await Http.listen("127.0.0.1:8080"))?
  await web.serve_until_signal(server, hello, web.serve_options(), 5000)
}

async fn main() effects { Async, Clock, Console, Network, Process } {
  match await serve() {
    Ok(Some(name)) => await Cli.exit(sys.exit_status(name)),
    Ok(None) => println("served all requests"),
    Err(e) => println(e),
  }
}
```

## 実行環境

| 実行環境 | `Sys.*` | 一時ファイル | `Signal.*` | `Http.shutdown`・`Http.drain` |
| --- | --- | --- | --- | --- |
| 標準インタプリタ（Linux、Android、macOS、iOS、BSD） | ○ | ○ | ○ | ○ |
| 標準インタプリタ（その他の Unix） | ○ | ○ | `Err`（未対応） | ○ |
| 標準インタプリタ（Windows） | ○（ホスト名は `COMPUTERNAME`） | ○（権限ビットなし） | `Err`（未対応） | ○ |
| ネイティブ（AOT）・WASI | `SHK-B001` | `SHK-B001` | `SHK-B001` | `SHK-B001` |
| JavaScript | `SHK-B001`（`Environment` は対象外） | `SHK-B001` | `SHK-B001`（`Process` は対象外） | `SHK-B001` |
| ブラウザーの評価器（Playground） | `SHK-B001` | `SHK-B001` | `SHK-B001` | `SHK-B001` |

ネイティブ・WASI の出力はポリシーを持たず、許可を確かめられないため、ポリシーを要するホスト操作をすべて拒否する（`Env.get`・`Fs.*` と同じ）。WASI にプロセスやシグナルの概念はない。ブラウザーにはプロセス、ホスト名、シグナルがない。いずれも型検査は通り、成果物を作る段階で `SHK-B001 … requires the native interpreter`（JavaScript は `unsupported on the js target: …`）になる。

## ポリシーの検査

- `system`：`"platform"`、`"hostname"`、`"pid"`、`"cwd"`、`"home_dir"`、`"temp_dir"` の配列。
- `signals`：`"interrupt"`、`"terminate"`、`"hangup"` の配列。
- `files.temp`：上記の相対パス。
- 未知の値は近い名前を添えた読み込みエラー、重複も読み込みエラー。空の配列は「何も許可しない」。

## std.sys

`std.sys` は薄いラッパーと補助関数を提供する。`platform`、`hostname`、`pid`、`cwd`、`home_dir`、`temp_dir`、`is_unix(p)`・`is_windows(p)`、`create_temp_dir`・`create_temp_file`・`remove_temp`、一時ディレクトリを作って処理後に必ず消す `with_temp_dir(prefix, body)`、`listen_signals`・`next_signal`、`wait_for_shutdown()`（`interrupt` か `terminate` を待ち、`hangup` は読み捨てる）、`exit_status(name)`、`signal_number(name)`。

## 互換性

`Sys`・`Signal` の名前空間、`Fs`・`Http` のメンバー、`Platform` 型、ポリシーのキーを追加するだけで、Edition 2026 の予約語、型、値、組み込みメソッド、エフェクトの一覧、既存の操作の挙動は変えない（`shiki compat --against specification/edition-2026.json` が `compatible: true`）。`Http.close` の挙動も変えない（`shutdown` が先行した場合だけ、`close` までの間に処理中の要求を待つ）。`Task.sleep` は最大 10 秒のまま、暗黙の 10 秒の期限との競合をなくした（中止の扱いは同じ）。

## 却下した案

- **`Sys.platform()` を純粋にする**：原則 1 のとおり、成果物と検証結果がビルドしたホストに依存する。
- **`Fs.current_dir()`・`chdir`**：`Fs` のパスは root から解決するため、作業ディレクトリの変更は意味を持たないか、root の外への抜け道になる。
- **OS の一時ディレクトリに直接作る**：root の外の項目を `Fs` で扱うには別の名前空間か絶対パスが要り、原則 3 を崩す。OS の一時ディレクトリを使いたい場合は、ポリシーの作成者が `files.root` をそこに向ける。
- **乱数の名前**：上記のとおり、`random` の許可なしに OS 乱数を観測できてしまう。
- **最初の `Signal.next()` で暗黙に導入するだけにする**：導入前のシグナルは既定どおりプロセスを終了させるため、準備が整った時点を明示できる `Signal.listen()` を併せて設けた。
- **新しいエフェクト（`System`・`Signal`）**：既存の `Environment`（実行環境の読み取り）、`FileSystem`、`Process`（プロセスの生存期間）で意味が足り、エフェクトの一覧を増やす利点が小さい。

## 検証

`crates/shiki-interpreter/tests/system.rs` で、各 `Sys` 操作の値と許可・拒否、ポリシーの未知の値と重複の拒否、`files.temp` の検査、一時項目の名前・権限ビット・排他的な作成・登録外のパスの拒否・再帰削除・`defer` による削除・実行終了時の自動削除・従来のポリシーでの拒否、同じポリシーを共有する並行な実行が互いの一時項目を消さないこと、プロセス内で送ったシグナルの受信・保留・順序・中止・許可の拒否、`Task.timeout` の期限と `Task.select` で負けた枝がシグナルを失わないこと、`Http.shutdown` 直後の再待受と `Http.drain`、`serve_until_signal` の段階的停止・ハンドラーの失敗の報告・猶予 0 の待機中サーバー・10 秒を超える猶予・早期に戻る場合のサーバーの解放を試験する。`crates/shiki-cli/tests/cli.rs` で、`shiki run` に SIGTERM を送って一時項目が消えることと終了コード、相対パスや空の `HOME`・`TMPDIR` の拒否、`crates/shiki-cli/tests/backends.rs`・`javascript.rs` でネイティブ・WASI・JavaScript の `SHK-B001` を試験する。
