---
title: ファイルと標準入力
description: 引数の渡し方、標準入力の読み取り、ファイルの容量制限、測定装置が出力するテキストの行単位の読み取り。
---

[CLI の開発版](../rc/) に同梱されている例を使います。ここでの `Cli` と `Fs` は、手元の CLI で `shiki run` を使うときに利用できます。Playground や `--target native`、`--target wasm` での外部操作には対応していません。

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
Err(invalid number on line 2)
Some(1.50)
```

`String.to_f64()` は有限の十進数と指数表記を受け付けます。`F64.to_fixed(n)` は有限値かつ小数部 0〜18 桁のときだけ `Some` を返します。`Int.to_f64()` は大きな整数で精度を失う場合があります。`+` で文字列を連結するときは数値を `.to_string()` で変換します。

## ファイルを扱うディレクトリを許可する

`access.json` を展開先に置きます。`files.root` はプログラムがファイルを扱うディレクトリで、相対パスの基準はこの設定ファイルの親ディレクトリです。すべてのファイル操作はこの 1 つのディレクトリからパスを解決するので、同じ `"output/clean.txt"` は存在の確認・作成・上書き・削除のどれでも同じファイルを指します。`files.allow` には `"read"`（読み取り・一覧・存在確認・情報）、`"create"`（新規作成・ディレクトリ作成）、`"modify"`（追記・上書き・名前変更・削除）から必要なものだけを指定します。信頼できる設定と専用のディレクトリを使ってください。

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
  let input = (await Fs.read_text(src))?
  await Fs.write_text(dst, input.lines().join("\n"))
}
```

各操作は `Task[Result[T, String]]` を返します。`await` には `Async` と表の効果を宣言します。`?` は失敗を呼び出し元に返します。`main`（`fn` と `async fn` のどちらでも）が `Result[Unit, String]` の `Err` を返すと `SHK-R011` になり、終了コードは 1 です。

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
  let rows: FileLines = (await Fs.lines(path, "Latin-1"))?
  defer { let _ = await Fs.close(rows) }
  let mut total = 0
  while true {
    match (await Fs.next(rows))? {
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

`Fs.lines` では、改行を除く各行の変換前のバイト数に上限を適用します。各行が短ければ、既定の設定でも 4 MiB を超えるファイルを処理できます。`Fs.read_bytes` と `Fs.write_bytes` の上限は `file_limit` と 512 KiB の小さい方です。設定を変えても、ディレクトリへのアクセス許可や CSV などの形式ごとの制限は変わりません。

## 既存のファイルを変更する

ネイティブ CLI の標準インタプリタで、作成済みのログに 1 行を追記してから名前を変更します。`read` で存在と情報を調べ、`modify` で変更を許可します。`create` だけでは既存ファイルを変更できません。

```json title="host.json"
{"files":{"root":"work","allow":["read","modify"]}}
```

```shiki title="rotate.shiki"
async fn rotate() -> Result[Int, String] effects { Async, FileSystem } {
  if !(await Fs.exists("today.txt"))? { return Err("missing log") }
  (await Fs.append_text("today.txt", "done\n"))?
  let info = (await Fs.metadata("today.txt"))?
  (await Fs.rename("today.txt", "finished.txt"))?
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
