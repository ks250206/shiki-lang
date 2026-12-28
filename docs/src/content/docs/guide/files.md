---
title: ファイルと標準入力
description: 引数の渡し方、標準入力の読み取り、ファイルの容量制限、測定装置が出力するテキストの行単位の読み取り、バッファ付きの書き込み、位置を指定した読み書き、Reader / Writer と glob。
---

[CLI の開発版](../rc/) に同梱されている例を使います。ここでの `Cli` と `Fs` は、手元の CLI で `shiki run` を使うときに利用できます。`Fs` の操作は、`Fs.open_reader`・`Fs.create_writer`・`Fs.append_writer` のストリームと `Io` の読み書きを含めて `--target native` でも使えます。権限は `shiki run --target native --policy FILE` か、ビルドした実行ファイルの `./program --policy FILE --` で渡し、ネイティブが読むのは `files`・`read_root`・`create_root`・`modify_root`・`file_limit`（と乱数の `random`、環境変数の `environment`）です。Stage 2 のネイティブビルドは[ほかのホスト操作の許可](../build/)も読みます。`Cli.args`・`Cli.stderr`・`Cli.exit` もネイティブで使えます（[ADR 0209](https://github.com/ks250206/shiki-lang/blob/main/specification/0209-native-cli-and-environment.md)）。パスの検査やエラーの文言はインタプリタと同じです（[ADR 0183](https://github.com/ks250206/shiki-lang/blob/main/specification/0183-aot-files-and-task-handlers.md)）。Playground と `--target wasm` ではファイルを扱えません。

## パイプから数値を読む

展開したフォルダで次のコマンドを実行すると、平均の `1.50` が表示されます。以下は macOS と Linux 用の例です。

```sh
printf '1\n2\n' | ./shiki run examples/stdin.shiki --stdin
```

`--stdin` は標準入力を起動時に一度読み取ります。`(await Cli.stdin())?` でその内容を文字列として取得します。指定を省くと読み取りは `Err` になります。`.lines()` で LF と CRLF の各行を区切り、末尾の改行による空行は追加しません。

```shiki
fn parse_line(i: Int, line: String) -> Result[F64, String] {
  line.trim().to_f64().ok_or("invalid number on line " + (i + 1).to_string())
}

fn main() effects { Console } {
  for (i, line) in " 2.25\r\nNaN\n".lines().iter().enumerate() {
    println(parse_line(i, line))
  }
  println(2.25.sqrt().to_fixed(2))
}
```

```text title="実行結果"
Ok(2.25)
Err("invalid number on line 2")
Some("1.50")
```

`String.to_f64()` は有限の十進数と指数表記を受け付けます。`F64.to_fixed(n)` は有限値かつ小数部 0〜18 桁のときだけ `Some` を返します。`Int.to_f64()` は大きな整数で精度を失う場合があります。`+` で文字列を連結するときは数値を `.to_string()` で変換します。

## ファイルを扱うディレクトリを許可する

`access.json` を展開先に置きます。`files.root` はプログラムがファイルを扱うディレクトリで、相対パスの基準はこの設定ファイルの親ディレクトリです。すべてのファイル操作はこの 1 つのディレクトリからパスを解決するので、同じ `"output/clean.txt"` は存在の確認・作成・上書き・削除のどれでも同じファイルを指します。`files.allow` には `"read"`（読み取り・一覧・存在確認・情報）、`"create"`（新規作成・ディレクトリ作成）、`"modify"`（追記・上書き・名前変更・削除）から必要なものだけを指定します。信頼できる設定と専用のディレクトリを使ってください。

作業用の一時ファイルや一時ディレクトリが必要なら、`files.temp` を指定して `Fs.create_temp_dir` を使います。root の中に作られ、`main` の終了時に自動で削除されます（[OS の情報・一時ファイル・シグナル](../system/)）。

```json title="access.json"
{"files":{"root":"work","allow":["read","create"]}}
```

```sh
mkdir -p work/input work/output
printf 'A\r\nB\r\n' >work/input/rows.txt
./shiki run examples/files.shiki --policy access.json -- input/rows.txt output/clean.txt
cat work/output/clean.txt
```

`--` 以降が `(await Cli.args())?` の配列です。プログラム名や CLI のオプションは入りません。上の例は `work/input/rows.txt` を読み、改行を LF に揃えて `work/output/clean.txt` を新規作成し、`2 lines` と表示します。もう一度実行すると既存の出力は保護され、終了コード 1 になります。

```shiki
async fn copy_lines(src: String, dst: String) -> Result[Unit, String] effects { Async, FileSystem } {
  let input = await Fs.read_text(src)?
  await Fs.write_text(dst, input.lines().join("\n"))
}
```

各操作は `Task[Result[T, String]]` を返します。OS のエラーは `Err("file not found: input/rows.txt")` のように、原因とプログラムが渡したパスで表します（`permission denied`、`file already exists`、`is a directory`、`not a directory`、`directory not empty`。それ以外は `パス: OS のメッセージ`）。`await` には `Async` と表の効果を宣言します。`?` は失敗を呼び出し元に返します。`main`（`fn` と `async fn` のどちらでも）が `Result[Unit, String]` の `Err` を返すと `SHK-R011` になり、終了コードは 1 です。

| 操作 | 成功時の値 | 効果と条件 |
| --- | --- | --- |
| `Cli.args()` | `Array[String]` | Console |
| `Cli.stdin()` | `String` | Console と `--stdin` |
| `Cli.stderr("info")` | `Unit` | Console、通常表示で 1 行出力。JSON 診断時は拒否 |
| `Fs.read_text(path)` | `String` | FileSystem と `read`、通常ファイルのみ |
| `Fs.list(".")` | `Array[String]` | FileSystem と `read`、直下の名前を昇順で最大 16,384 件 |
| `Fs.create_dir(path)` | `Unit` | FileSystem と `create`、親は作成済み |
| `Fs.write_text(path, text)` | `Unit` | FileSystem と `create`、新規作成のみ |
| `Fs.replace_text(path, text)` | `Unit` | FileSystem と `modify`。存在しない場合は `create` も必要 |

標準入力と `Fs.read_text`・`Fs.write_text` は UTF-8 を使います。`--stdin` を付けた一括読み込みは 4 MiB まで、ファイルの既定の上限は 4 MiB です。大きな標準入力には `--stdin` を付けず、[cli.read_line()](../cli-tools/) で 1 行ずつ読み取れます。入出力の途中で失敗した場合、作成中のファイルが残ることがあります。

パスは `/` 区切りで、絶対パスや `..` は使えません。`"in".join_path("a.txt")`、`"in/a.txt".parent()`、`"in/a.txt".file_name()` はそれぞれ `Some("in/a.txt")`、`Some("in")`、`Some("a.txt")` を返します。これらの文字列操作だけではディスクにアクセスしません。

## 測定ファイルを 1 行ずつ読む

長時間の測定では、先頭の数行だけを見たい場合にもファイルが数十 MiB になることがあります。`Fs.lines` で読み取り用のハンドルを開くと、`Fs.next` のたびに 1 行だけ取り出せます。下の例は Latin-1 のファイルを最後まで走査し、先頭行と行数を表示します。

```shiki title="count.shiki"
async fn count(path: String) -> Result[Int, String] effects { Async, FileSystem, Console } {
  let rows: FileLines = await Fs.lines(path, "Latin-1")?
  defer { let _ = await Fs.close(rows) }
  let mut total = 0
  while true {
    match await Fs.next(rows)? {
      Some(line) => {
        if total == 0 { println(line) }
        total += 1
      },
      None => break,
    }
  }
  Ok(total)
}

async fn main() effects { Async, FileSystem, Console } {
  println(await count("sample.mpt"))
}
```

```sh
mkdir -p input
printf 'time/s\tI/\265A\r\n0\t1.5\r\n' > input/sample.mpt
printf '{"files":{"root":"input","allow":["read"]}}' > access.json
shiki run count.shiki --policy access.json
```

先頭行の `µ` は Latin-1 の 1 バイトです。実行すると `time/s` と `I/µA` がタブ区切りで表示され、次に `Ok(2)` と表示されます。

- `Fs.lines(path)` の既定は UTF-8 です。第 2 引数には `"UTF-8"`、`"Latin-1"`、`"Windows-1252"`、`"Shift_JIS"` を指定できます。文字コードが分かっている小さなファイルは、`Fs.read_bytes` の結果を [std.bytes](../standard/) に渡す方法もあります。
- `Fs.next(rows)` は LF または CRLF を取り除いた `Ok(Some(line))` を返します。空行は `Some("")`、終端は `None` です。改行のない最終行も読み取れます。読み取りや文字コード変換に失敗した場合は `Err` を返し、ストリームを閉じます。
- ハンドルをコピーしても読み取り位置は共有されます。`Fs.close` で途中終了でき、同じハンドルを複数回閉じても構いません。終端でもファイルは解放されます。これらの操作は標準インタプリタで使えます。

## 容量の上限を指定する

`file_limit` にはバイト単位で 1〜67,108,864 の整数を指定します。既定値は 4,194,304 です。次の設定では、`Fs.read_text` で 16 MiB までの UTF-8 テキストを一括して読めます。

```json title="access.json"
{"files":{"root":"input","allow":["read"]},"file_limit":16777216}
```

引用符の中に改行を含む CSV を 1 レコードずつ読むには `std.csv` の `csv.open` を使います。権限とレコードごとの上限は `Fs.lines` と同じです（[CSV を 1 行ずつ読む](../data-exchange/)）。

`Fs.lines` では、改行を除く各行の変換前のバイト数に上限を適用します。各行が短ければ、既定の設定でも 4 MiB を超えるファイルを処理できます。`Fs.read_bytes` と `Fs.write_bytes` の上限は `file_limit` と 16 MiB（WASM では 1 MiB）の小さい方です。設定を変えても、ディレクトリへのアクセス許可や CSV などの形式ごとの制限は変わりません。

## 既存のファイルを変更する

ネイティブ CLI の標準インタプリタで、作成済みのログに 1 行を追記してから名前を変更します。`read` で存在と情報を調べ、`modify` で変更を許可します。`create` だけでは既存ファイルを変更できません。

```json title="host.json"
{"files":{"root":"work","allow":["read","modify"]}}
```

```shiki title="rotate.shiki"
async fn rotate() -> Result[Int, String] effects { Async, FileSystem } {
  if !await Fs.exists("today.txt")? { return Err("missing log") }
  await Fs.append_text("today.txt", "done\n")?
  let info = await Fs.metadata("today.txt")?
  await Fs.rename("today.txt", "finished.txt")?
  Ok(info.size)
}

async fn main() effects { Async, FileSystem, Console } {
  println(await rotate())
}
```

```sh
mkdir work
printf 'start\n' > work/today.txt
shiki run rotate.shiki --policy host.json
cat work/finished.txt
```

`Ok(11)` は追記後のバイト数です。`Fs.metadata` が返す `FileMetadata` の `size` はバイト数、`modified_ms` は Unix エポックからのミリ秒、`kind` は `"file"`、`"directory"`、`"symlink"`、`"other"` のいずれかです。`Fs.exists` と `Fs.metadata` は末尾のシンボリックリンク自体を調べます。権限がないときの `Fs.exists` は `Err` になります。

`Fs.append_text` は既存の通常ファイル専用です。追記後の合計が `file_limit` 以内かを事前に検査します。`Fs.rename` の両方のパスは同じルート内に限ります。OS によっては移動先の既存ファイルが置き換わるので、専用のディレクトリを使ってください。`(await Fs.remove("finished.txt"))?` で通常ファイルまたは空のディレクトリを 1 件削除できます。再帰削除は行いません。

## 既存のファイルを上書きする

`Fs.replace_text(path, text)` と `Fs.replace_bytes(path, data)` は、同じディレクトリの一時ファイルに書いてから名前を変えて置き換えます。途中で失敗しても元のファイルは残ります。既存のファイルには `modify`、存在しないファイルを作るには `create` も必要です。`Fs.write_text` は従来どおり新規作成だけで、既存のファイルがあれば `Err` になります。出力を上書きしてよい場合だけ `replace_text` を使うと、うっかりした上書きを防げます。

```shiki
async fn save(path: String, text: String, force: Bool) -> Result[Unit, String] effects { Async, FileSystem } {
  if force {
    return await Fs.replace_text(path, text)
  }
  await Fs.write_text(path, text)
}
```

## 大きな出力を少しずつ書く

`Fs.create_writer(path)` は新しいファイルを開き、64 KiB のバッファを介して書き込む `FileWriter` を返します。行ごとに `Fs.append_text` を呼ぶと毎回ファイルを開き直しますが、`FileWriter` は開いたまま書き続けます。権限、パスの解決と `file_limit` は `Fs.write_text` と同じで、既存のファイルがあれば `Err` になります。既存のファイルに追記するには `modify` 権限で `Fs.append_writer(path)` を使います。

```shiki title="squares.shiki"
import std.io

async fn squares(count: Int) -> Result[Unit, String] effects { Async, FileSystem } {
  let out = await Fs.create_writer("squares.csv")?
  defer { let _ = await Io.close(out) }
  await io.write_line(out, "n,square")?
  let mut n = 0
  while n < count {
    await io.write_line(out, n.to_string() + "," + (n * n).to_string())?
    n += 1
  }
  await Io.close(out)
}

async fn main() effects { Async, FileSystem, Console } {
  println(await squares(100000))
}
```

```sh
mkdir -p output
printf '{"files":{"root":"output","allow":["create"]}}' > write.json
shiki run squares.shiki --policy write.json
```

- 書いた内容は、バッファが満ちたとき、`Io.flush(out)` を呼んだとき、`Io.close(out)` で閉じたときにファイルへ書き出されます。
- 最後の `await Io.close(out)` は書き出しの失敗を `Err` で返します。`defer` の `close` は途中で `?` によって抜けた場合の保険で、2 回目の `close` は何もしません。
- 書き込みのたびに、ファイルの現在の大きさとバッファの合計が `file_limit` を超えないかを確かめます。超える書き込みは書く前に `Err("file would exceed N bytes")` で拒否され、`FileWriter` は開いたままです。同じファイルにほかの `FileWriter` や `Fs.append_text` が書いた分も数えるため、バッファを書き出す直前にも同じ検査をします。
- 上限を超える書き出しや OS の書き込みに失敗した `FileWriter` は、残りのバッファを捨てて閉じます。途中で失敗した場合、そこまでの内容は残ります。置き換えを原子的にしたい場合は `Fs.replace_text` を使ってください。

## 位置を指定して読み書きする

`std.io` の `read_at`・`seek`・`position` は `FileReader` を任意の位置から読み、`std.fs` の `write_at` は既存のファイルの一部を書き換えます。次の例は、ログ全体を読まずに末尾の行を取り出し、先頭の 1 バイトを書き換えて読み直します。

```shiki title="tail.shiki"
import std.fs
import std.io

async fn tail(path: String, bytes: Int) -> Result[Array[String], String] effects { Async, FileSystem } {
  let r = await Fs.open_reader(path)?
  defer { let _ = await Io.close(r) }
  let size = await io.seek(r, io.SeekFrom.End(0))?
  if size > bytes {
    // 範囲より前から続く行の残りを読み飛ばす。1 バイト手前から始めると、
    // 範囲の先頭がちょうど行頭でも、その行を失わない。
    let _ = await io.seek(r, io.SeekFrom.End(0 - bytes - 1))?
    let _ = await Io.read_until(r, 10, bytes + 1)?
  } else {
    let _ = await io.seek(r, io.SeekFrom.Start(0))?
  }
  await io.read_lines(r, bytes)
}

async fn mark(path: String) -> Result[Array[Int], String] effects { Async, FileSystem } {
  await fs.write_at(path, 0, [35])?
  let r = await Fs.open_reader(path)?
  defer { let _ = await Io.close(r) }
  await io.read_at(r, 0, 4)
}

async fn main() effects { Async, FileSystem, Console } {
  println(await tail("app.log", 4096))
  println(await mark("app.log"))
}
```

| 操作 | 成功時の値 | 動作 |
| --- | --- | --- |
| `io.read_at(r, offset, n)` | `Array[Int]` | `offset` から最大 `n` バイトを読む。`n` より短ければ、そこがファイルの終端 |
| `io.seek(r, to)` | `Int` | 読み取り位置を動かし、新しい位置を返す。`to` は `io.SeekFrom.Start(n)`・`Current(n)`・`End(n)` |
| `io.position(r)` | `Int` | 次に読むバイトの位置 |
| `fs.write_at(path, offset, data)` | `Unit` | 既存のファイルの `offset` からのバイトを置き換える |

- `read_at` は `Io.read` などの読み取り位置を使わず、変えもしません。1 つの `FileReader` を複数のタスクで共有し、`Task.all` で別々の範囲を同時に読めます。
- `seek` は先読みしたバイトを捨てるので、その後の読み取りはファイルの現在の内容を返します。`position` は先読みした分を数えません。`Io.read_line` で 1 行読んだ直後なら、次の行の先頭です。
- 位置はバイト単位なので、行や UTF-8 の文字の途中にもなります。文字の途中から `Io.read_line` を呼ぶと `invalid UTF-8 line` で失敗し、`FileReader` は閉じます。例では、バイト単位で読む `Io.read_until` を使って次の行頭まで進めています。
- 終端の `None` は、`seek` するまで変わりません。読み終えたファイルに追記された分は、`io.seek(r, io.SeekFrom.Current(0))` の後に読めます。
- 指定できる位置は 0 からファイルの大きさまでです。範囲外と桁あふれは `Err("position is before the start of the file")` または `Err("position is past the end of the file")` です。これらの操作が失敗しても `FileReader` は開いたままで、位置も変わりません。
- `read_at` の `n` は 1 から、`file_limit` と 16 MiB の小さい方までです。ファイル自体の大きさは制限しないので、上限より大きなファイルの末尾も読めます。
- `write_at` には `modify` 権限が必要です。`create` だけでは使えず、`create` があってもファイルを作りません。切り詰めることもなく、終端より先に隙間を作る位置は `Err` です。1 回に書けるのは `file_limit` と 16 MiB の小さい方までで、ファイルが大きくなる場合だけ、書いた後の大きさが `file_limit` 以内かを確かめます。
- `write_at` はシンボリックリンクをたどりません。ファイル自体だけでなく途中のディレクトリがリンクの場合も同じで、リンク先がルートの中でも `Err("permission denied: …")` です。
- `write_at` は書き換えを直接行うため、途中で失敗すると一部だけが書き換わることがあります。全体を原子的に置き換えるには `Fs.replace_bytes` を使ってください。
- `TcpStream` や `Stdin` のように位置を持たないハンドルを渡すと、型検査で `SHK-T001` になります。

インタプリタとネイティブビルド（Windows の Native Core を含む）で `Fs.write_at` を使えます。Windows の Native Core では、ローカルの NTFS と ReFS でディレクトリの一覧とメタデータを取得できます。書き込み・置換・名前変更・削除や、一時ファイル・一時ディレクトリの作成にはローカルの NTFS が必要です。Windows の Native Core で `Process`・`Signal` を使うと、引き続き `SHK-B001` になります。WASM・JavaScript・ブラウザ向けのビルドで `Fs.write_at` を使うと `SHK-B001` になります。設計の理由は [ADR 0381](https://github.com/ks250206/shiki-lang/blob/main/specification/0381-file-random-access.md) にあります。

## 入力の種類によらずに読み書きする

ファイル、標準入出力、TCP 接続、メモリ上のバッファは、どれも `Io` の同じ操作で読み書きできます。読み取りができるハンドルは組み込みのトレイト `Reader`、書き込みができるハンドルは `Writer` を満たします。

| ハンドル | 作り方 | 読む | 書く | 必要な効果 |
| --- | --- | --- | --- | --- |
| `FileReader` | `Fs.open_reader(path)` | ○ | | `FileSystem` |
| `FileWriter` | `Fs.create_writer(path)`、`Fs.append_writer(path)` | | ○ | `FileSystem` |
| `TcpStream` | `Tcp.connect(address)` | ○ | ○ | `Network` |
| `Stdin` | `Io.stdin()` | ○ | | `Console` |
| `Stdout`、`Stderr` | `Io.stdout()`、`Io.stderr()` | | ○ | `Console` |
| `ByteBuffer` | `Io.buffer()`、`io.from_text(text)` | ○ | ○ | なし |

<!-- shiki-guide files: Reader トレイトで入力の種類によらず読む -->

次の関数は `Reader` なら何でも受け取ります。ここではメモリ上のバッファで試しています。

```shiki title="longest.shiki"
import std.io

async fn longest[R: Reader](input: R) -> Result[String, String] effects { Async } {
  let mut best = ""
  while true {
    match await io.read_line(input)? {
      Some(line) => {
        if line.len() > best.len() { best = line }
      },
      None => break,
    }
  }
  Ok(best)
}

async fn demo() -> Result[String, String] effects { Async } {
  let sample = await io.from_text("short\r\nthe longest line\nmid")?
  await longest(sample)
}

async fn main() effects { Async, Console } {
  println(await demo())
}
```

```text title="実行結果"
Ok("the longest line")
```

`longest` 自体は `Async` だけを宣言します。必要な権限は、具体的なハンドルを渡す呼び出し側が宣言します。`longest((await Fs.open_reader("log.txt"))?)` を呼ぶ関数は `FileSystem` を、`longest((await Io.stdin())?)` を呼ぶ関数は `Console` を宣言しないと `SHK-E001` になります。

- `Io.read(r, n)` は最大 `n` バイトを `Option[Array[Int]]` で返します。終端は `None` です。`n` がハンドルの上限（TCP は `receive_limit`、それ以外は `file_limit` と 16 MiB の小さい方）を超える場合は、上限まで読みます。
- `Io.read_until(r, byte, limit)` は区切りのバイトまでを返し、`limit` バイト以内に区切りがなければ `Err` を返します。`Io.read_line(r)` は LF または CRLF を除いた 1 行です。読み取りに失敗したハンドルは閉じられます。
- `Io.write(w, data)` は文字列またはバイト列を書きます。`std.io` には `read_to_end`、`read_lines`、`write_line`、`write_lines`、`copy` があり、いずれも件数やバイト数の上限を引数に取ります。
- `Stdin` は `Cli.read_line` と読み取り位置を共有し、`Stdout` は `println` と同じ出力先に順序どおりに書きます。`ByteBuffer` は先入れ先出しで、空のときの読み取りは待たずに `None` を返します。
- `Reader` と `Writer` を利用者の型に実装することはできません（`SHK-T007`）。
- `longest` のように `Reader` / `Writer` 制約を持つ総称関数は、直接呼び出します。コールバックとして値で渡すと、ハンドルの効果を関数型に書けないため `SHK-E001` になります。渡したい場合は `async fn line(r: FileReader) -> Result[Option[String], String] effects { Async, FileSystem }` のように、ハンドルの型と効果を宣言した関数で包んでください。

## 圧縮しながら読み書きする

`std.compress` は、`Reader` や `Writer` を、展開しながら読む Reader や圧縮しながら書く Writer で包みます。結果の型は中のハンドルと同じです。そのため `Io` の操作と `std.io` の関数をすべて使え、必要な効果も変わりません。メモリ使用量はデータの大きさによりません。

```shiki title="compressed.shiki"
import std.compress
import std.io

async fn export(path: String, rows: Int) -> Result[Unit, String] effects { Async, FileSystem } {
  let file = await Fs.create_writer(path)?
  defer { let _ = await Io.close(file) }
  let w = await compress.gzip_writer(file)?
  for i in 0..<rows { await io.write_line(w, i.to_string())? }
  await compress.finish(w)
}

async fn total(path: String) -> Result[Int, String] effects { Async, FileSystem } {
  let file = await Fs.open_reader(path)?
  defer { let _ = await Io.close(file) }
  let r = await compress.gzip_reader(file, 64 * 1024 * 1024)?
  let mut sum = 0
  while let Some(line) = await io.read_line(r)? { sum += line.to_int().ok_or("not a number")? }
  Ok(sum)
}

async fn main() effects { Async, FileSystem, Console } {
  println(await export("rows.gz", 1000))
  println(await total("rows.gz"))
}
```

| 関数 | 動作 |
| --- | --- |
| `gzip_reader(r, max_total_bytes)`・`zstd_reader`・`zlib_reader`・`deflate_reader` | 展開したデータを読む。上限は必須で、`gzip_decompress_limit` の 16 MiB を超えてもよい |
| `gzip_writer(w)`・`zstd_writer`・`zlib_writer`・`deflate_writer` | 書いたデータを圧縮する |
| `finish(w)` | 圧縮データの終わりを書き、中の Writer を flush する。中の Writer は開いたまま残る |

- **すべて書き終えたら `finish` を呼びます。** その前に破棄・キャンセル・クローズした Writer は未完成のデータを残し、どの Reader もそれを拒否します。`Io.close` は `Err("compressed stream closed before finish")` を返します。
- **データが最後まで正しいと分かるのは、読み取りが `None` を返したときだけです。** 途中で切れた入力や壊れた入力では、その手前の正しいバイトを返した後に `Err("invalid compressed data")` になります。終わりに達する前の結果を確定させないでください。
- 上限を超えるデータは、上限までのバイトを返した後に `Err("decompressed data exceeds limit")` になります。
- 空の gzip が延々と続くなど、1 MiB 読んでも中身が出てこない入力は `Err("too much compressed data without content")` になります。
- 連結した gzip は 1 つのデータとして読みます。終わりの後の余分なバイトは、gzip と zstd では拒否し、zlib と deflate では無視します。一括で展開する関数と同じです。
- gzip と zstd は、終わりの後に続きがあるかを確かめます。開いたままのソケットから読むときは、最後の行を読んだところで止めて Reader を閉じてください。
- `Io.flush` までに書いたバイトは相手側で読めます。ただし zstd の展開は、終わりまで最大 128 KiB を保留します。
- 包んだ側の `Io.close` は中のハンドルを閉じません。中のハンドルも閉じてください。

## 大きなアーカイブを読み書きする

`std.archive` は tar と zip を 1 エントリずつ読み書きします。次のプログラムは `.tar.gz` を展開します。

```shiki title="unpack.shiki"
import std.archive
import std.fs
import std.io
import std.path

async fn unpack(source: String, dir: String) -> Result[Int, String] effects { Async, FileSystem } {
  let file = await Fs.open_reader(source)?
  defer { let _ = await Io.close(file) }
  let limits = archive.StreamLimits { max_entries: 100, max_entry_bytes: 64 * 1024 * 1024, max_total_bytes: 256 * 1024 * 1024 }
  let t = await archive.tar_gz_reader(file, limits)?
  let mut n = 0
  while let Some(e) = await archive.tar_next(t)? {
    let target = path.join(dir, e.name)
    await fs.create_dir_all(path.parent(target).unwrap_or(dir))?
    let out = await Fs.create_writer(target)?
    await io.copy(e.reader, out, e.size.max(1))?
    await Io.close(out)?
    n += 1
  }
  Ok(n)
}

async fn main() effects { Async, FileSystem, Console } {
  println(await unpack("backup.tar.gz", "restored"))
}
```

| 目的 | 関数 |
| --- | --- |
| tar を読む | `tar_reader(r, limits)` または `tar_gz_reader(r, limits)` の後、`None` になるまで `tar_next(t)` |
| tar を書く | `tar_writer(w)` または `tar_gz_writer(w)` の後、`tar_create(t, archive.tar_header(name, size))` か `tar_add(t, entry)`、最後に `tar_finish(t)` |
| zip を読む | `zip_reader(file, limits)` の後、`z.entries` の要素を `zip_open(z, e)` で開く。順序は自由 |
| zip を書く | `zip_writer(w)` の後、`zip_create(z, archive.zip_header(name))` か `zip_add(z, entry)`、最後に `zip_finish(z)` |

- 3 つの上限はすべて必須です。上限を超えるアーカイブと、`..`・先頭の `/`・`\`・`:`・NUL を含むパスは、そのエントリのデータを読む前にエラーになります。
- エントリの Reader と Writer は、次のエントリに進むまで有効です。`tar_next` は読み残したデータを飛ばします。
- tar の Writer には、宣言した大きさちょうどのデータを書きます。zip の Writer に大きさの指定は要りません。
- 終わりのないアーカイブはエラーです。`finish` しなかった Writer が残したものも同じです。
- エントリの一覧はファイルの末尾にあるため、`zip_reader` には `FileReader` が必要です。Reader の位置は変わりません。
- ZIP64・暗号化・リンクなどの特殊なファイルには対応していません。
- `zip_reader` は `from_zip` より厳密です。同じバイトを共有するエントリ、誤ったデータ記述子、圧縮データの終わりの後の余分なバイトはエラーになります。
- アーカイブには同じ名前が 2 回入っていることがあります。Reader は両方を順番どおりに返します。上のプログラムでは、2 つ目を `Fs.create_writer` が拒否します。

ストリームの関数が動くターゲットは、一括処理の関数より少なくなります。

| ターゲット | ストリーム | 一括処理 |
| --- | --- | --- |
| インタプリタ | ○ | ○ |
| Linux と macOS の Native Core（`--target native --pipeline core`） | ○ | ○ |
| Windows の Native Core | ○（ファイルへの書き出しにはローカルの NTFS が必要） | ○ |
| インタプリタを同梱するネイティブビルド（`--pipeline legacy`、またはそこへ切り替わった `auto`） | ファイルを使うプログラムのみ | ○ |
| `wasm`・`wasip2` | `SHK-B001` | ○ |
| `js` | `SHK-B001` | 非圧縮の tar のみ |
| `wasm-gc`・`component`・`browser` | `SHK-B001` | × |

設計は [ADR 0382](https://github.com/ks250206/shiki-lang/blob/main/specification/0382-streaming-compress-and-archive.md) を参照してください。

## パターンでファイルを探す

`std.fs` の `fs.glob(pattern)` は、ファイルのルートからの相対パターンに一致するパスを昇順で返します。`*` と `?` は 1 つの要素の中で、`**` は 0 個以上のディレクトリにわたって一致します。`{a,b}` はいずれかの候補に展開され、入れ子や `/` を含む候補も使えます。

```shiki title="sources.shiki"
import std.fs

async fn main() effects { Async, FileSystem, Console } {
  println(await fs.glob("{src,tests}/**/*.shiki"))
}
```

`fs.glob` は走査しながら照合し、一致し得ないディレクトリには入りません。上の例では `src` と `tests` の下だけを調べ、ワイルドカードを含まない要素は一覧を取らずに有無だけを確かめます。シンボリックリンクはたどりません。調べた項目が 65,536 件を超えると `Err` になり、上限は `fs.glob_limit(pattern, max_entries)` で変えられます。`read` 権限が必要です。従来の `fs.find_glob(root, pattern, max_entries)` は変わらず、`{` を通常の文字として扱います。

- シェルと異なり、`*` と `?` は `.` で始まる名前にも一致します。`{a}` と `{}` も候補が 1 つの組として展開され、波括弧をエスケープする方法はありません。波括弧を含む名前は `fs.find_glob` で探してください。
- 一覧には `Fs.list` と同じ制限があります。項目が 16,384 を超えるディレクトリや、UTF-8 でない名前を含むディレクトリの一覧が必要なパターンは `Err` になります。`big/report.txt` のようにワイルドカードを含まない名前は一覧を取らないため、影響を受けません。
- 大文字と小文字を区別しないファイルシステム（macOS の既定など）では、ワイルドカードを含まない要素は OS の名前解決に従って一致し、結果はパターンの綴りになります。`{A,a}.txt` のように大文字と小文字だけが異なる候補は一覧を取って実際の名前と照合するため、同じファイルを 2 度返しません。
- パターンは 4,096 文字、`{}` の組は 64 個、入れ子は 16 段、展開結果は 1,024 通りかつ合計 65,536 文字までです。超えると展開を始める前に `Err` を返します。

展開と照合だけを行う `std.path` の関数は純粋で、Playground を含むすべての実行先で同じ結果になります。

```shiki title="braces.shiki"
import std.path

fn main() effects { Console } {
  println(path.expand_braces("{src,tests/unit}/*.{rs,md}"))
  println(path.matches_glob_braces("src/**/*.{rs,md}", "src/a/b.md"))
  println(path.expand_braces("x{a"))
}
```

```text title="実行結果"
Ok(["src/*.rs", "src/*.md", "tests/unit/*.rs", "tests/unit/*.md"])
Ok(true)
Err("unbalanced '{' in glob pattern")
```

## 従来の設定

`read_root`、`create_root`、`modify_root` で操作ごとに別のディレクトリを指定する従来の設定も使えます。この場合はパスの基準が操作ごとに異なり、`Fs.replace_text` は `modify_root` にある既存のファイルだけを置き換えます。`files` と従来の 3 つのキーは同時に指定できません。新しい設定には `files` を使ってください（[ADR 0068](https://github.com/ks250206/shiki-lang/blob/main/specification/0068-unified-file-root.md)）。

## 測定値を読み込んで電荷を求める

小さなファイルは `(await Fs.read_bytes("sample.mpt"))?` で読み、`bytes.from_latin1` などで文字列に変換できます。列名が分かっていれば `Csv.decode_with`、列の型も推定する場合は `data.read_csv_with` を使います。[区切りと小数点の指定](../data-exchange/)も参照してください。

この例では、ヘッダーの `µ` を Latin-1 の 181 として読み込みます。タブで区切った 3 行から、直線の傾きと 2 秒間の電荷を求めます。電流を µA、時間を秒で読んでいるため、積分値の単位は µC です。

```shiki title="examples/current-ramp.shiki"
import std.bytes
import std.ml
import std.numeric

struct Reading {
  @csv("time/s") t: F64,
  @csv("I/µA") current: F64,
}

fn main() -> Result[Unit, String] effects { Console } {
  let header = bytes.from_latin1([116, 105, 109, 101, 47, 115, 9, 73, 47, 181, 65, 10])?
  let text = header + "0,0\t1,0\n1,0\t3,0\n2,0\t5,0\n"
  let rows: Array[Reading] = Csv.decode_with(text, '\t', ',')?
  let times = rows.iter().map(fn(r: Reading) { r.t }).collect()
  let currents = rows.iter().map(fn(r: Reading) { r.current }).collect()
  let x = times.iter().map(fn(t: F64) { [t] }).collect()
  let model = ml.fit_linear_qr(x, currents)?
  let fit = ml.original_coefficients(model)?
  println(fit.weights[0].to_fixed(2).unwrap_or("?") + " µA/s")
  let area = numeric.trapezoid(times, currents)?
  println(area.to_fixed(2).unwrap_or("?") + " µC")
  Ok(())
}
```

```text title="実行結果"
2.00 µA/s
6.00 µC
```

[シリアルポートで測定器から受信する](../serial/)場合も、1 行の終わりまでバイト列をつなげてから復号すれば、同じ変換処理が使えます。
