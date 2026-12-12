---
title: ファイルと標準入力
description: 引数の渡し方、標準入力の読み取り、ディレクトリを限定した UTF-8 ファイルの読み書き。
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

## 読み取りと作成を個別に許可する

`access.json` を展開先に置きます。相対パスの基準はこの設定ファイルの親ディレクトリです。信頼できる設定と専用のディレクトリを使ってください。

```json title="access.json"
{"read_root":"input","create_root":"output"}
```

```sh
mkdir input output
printf 'A\r\nB\r\n' >input/rows.txt
./shiki run examples/files.shiki --policy access.json -- rows.txt clean.txt
cat output/clean.txt
```

`--` 以降が `(await Cli.args())?` の配列です。プログラム名や CLI のオプションは入りません。上の例は `input/rows.txt` を読み、改行を LF に揃えて `output/clean.txt` を新規作成し、`2 lines` と表示します。もう一度実行すると既存の出力は保護され、終了コード 1 になります。

```shiki
async fn copy_lines(src: String, dst: String) -> Result[Unit, String] effects { Async, FileSystem } {
  let input = (await Fs.read_text(src))?
  await Fs.write_text(dst, input.lines().join("\n"))
}
```

各操作は `Task[Result[T, String]]` を返します。`await` には `Async` と表の効果を宣言します。`?` は失敗を呼び出し元に返します。`async fn main() -> Result[Unit, String]` の `Err` は `SHK-R011` になります。

| 操作 | 成功時の値 | 効果と条件 |
| --- | --- | --- |
| `Cli.args()` | `Array[String]` | Console |
| `Cli.stdin()` | `String` | Console と `--stdin` |
| `Cli.stderr("info")` | `Unit` | Console、通常表示で 1 行出力。JSON 診断時は拒否 |
| `Fs.read_text(path)` | `String` | FileSystem と read_root、通常ファイルのみ |
| `Fs.list(".")` | `Array[String]` | FileSystem と read_root、直下の名前を昇順で最大 16,384 件 |
| `Fs.create_dir(path)` | `Unit` | FileSystem と create_root、親は作成済み |
| `Fs.write_text(path, text)` | `Unit` | FileSystem と create_root、新規作成のみ |

標準入力と各ファイルの内容は UTF-8、上限は各 4 MiB です。入出力の途中で失敗した場合、作成中のファイルが残ることがあります。

パスは `/` 区切りで、絶対パスや `..` は使えません。`"in".join_path("a.txt")`、`"in/a.txt".parent()`、`"in/a.txt".file_name()` はそれぞれ `Some("in/a.txt")`、`Some("in")`、`Some("a.txt")` を返します。これらの文字列操作だけではディスクにアクセスしません。
