---
title: CLI ツールを作る
description: 構造体から引数とヘルプを定義し、サブコマンド、行単位の入力、並行処理、終了コードを扱います。
---

## 引数を構造体で受け取る

次のプログラムを `greet.shiki` に保存します。`cli.parse()` は戻り値の型 `Args` を調べ、各フィールドに対応する引数を読み取ります。構造体とフィールドの直前にある `///` コメントは、ヘルプの説明文になります。

```shiki title="greet.shiki"
import std.cli as cli

/// 名前を指定して挨拶する
@command(name = "greet", version = "1.0")
struct Args {
  /// 挨拶する相手
  @arg(positional, default = "世界")
  name: String,
  /// 挨拶の回数
  @arg(short = "n", long = "times", default = "1")
  times: Int,
  /// 詳細表示のレベル
  @arg(short = "v", count)
  verbose: Int,
}

async fn main() -> Result[Unit, String] effects { Async, Console } {
  let args: Args = (await cli.parse())?
  if args.verbose > 0 {
    (await cli.stderr("level " + args.verbose.to_string()))?
  }
  if args.times < 1 {
    (await cli.stderr("回数は 1 以上にしてください"))?
    await cli.exit(2)
  }
  for i in 0..<args.times {
    println("こんにちは、" + args.name)
  }
  Ok(())
}
```

```text title="実行結果"
こんにちは、世界
```

CLI の標準インタプリタで実行します。`shiki run` の最初の `--` より後がプログラムの引数です。プログラム側でも `--` を使うと、ハイフンから始まる名前を位置引数として渡せます。

```sh
shiki run greet.shiki -- --help
shiki run greet.shiki -- --version
shiki run greet.shiki -- -vv -n 2 花子
shiki run greet.shiki -- --times=2 -- -team
```

`--help` と `--version` は標準出力に表示して終了コード 0 で終了します。必須引数の不足、未知のフラグ、変換できない値は標準エラーに表示し、終了コードは 2 です。たとえば `--tims` を指定すると `--times` を候補として表示します。`await cli.exit(code)` で 0～255 の終了コードを指定できます。終了前には登録済みの [defer](../generator/) が実行されます。

## フィールドの決め方

| 宣言 | 受け取る値 |
| --- | --- |
| `@arg(positional) input: String` | 必須の位置引数 |
| `@arg(short = "o", long = "output") output: Option[String]` | `-o out` または `--output out`。省略すると `None` |
| `@arg(short = "a", long = "all") all: Bool` | `-a` または `--all` があれば `true` |
| `@arg(short = "v", count) verbose: Int` | `-vv` で 2。省略すると 0、上限は 255 |
| `@arg(long = "tag") tags: Array[String]` | `--tag a --tag=b` を順に格納。省略すると空配列 |
| `@arg(long = "gain", default = "1.0") gain: F64` | 有限の浮動小数点数。省略すると 1.0 |
| `@arg(long = "unit") unit: Scale` | `enum Scale { V, MilliV }` のいずれか。候補はヘルプにも表示 |

`short` と `long` を省略した通常のフィールドには、`output_file` なら `--output-file` が付きます。短いフラグは `-abc` のようにまとめられます。`Int` は符号付き 64 ビット整数です。位置引数は必須、省略可、配列の順に並べます。

引数の構造体には、参照できるフィールドだけを持つ通常の構造体を使います。型パラメーター、`affine`、`invariant` を持つ構造体は使えません。フィールド名と列挙子は ASCII の識別子を使います。`@command` の名前や長いフラグには ASCII の英数字、`_`、`-` を使い、先頭の `-` は省きます。指定のないコマンド名は型名から作り、バージョンは実行中の Shiki のバージョンを使います。

### 環境変数で補う

`times` の属性に `env = "GREET_TIMES"` を追加し、`main` に `Environment` 効果を追加します。次の内容を `policy.json` に保存します。

```json
{"environment":["GREET_TIMES"]}
```

```sh
GREET_TIMES=3 shiki run greet.shiki --policy policy.json -- 太郎
```

コマンドラインの指定、許可された環境変数、既定値の順に採用します。変数が未設定なら既定値を使います。許可のない変数を読もうとするとエラーになります。ヘルプには変数名だけが載ります。

## サブコマンドと標準入力

リポジトリの `examples/cli-tool.shiki` には、電圧を換算する `convert` と、標準入力の平均を求める `stats` があります。

```sh
shiki run examples/cli-tool.shiki -- convert --help
shiki run examples/cli-tool.shiki -- -v convert -j 2 1.25 -0.5 0.2
printf '1.5\n2.5\n' | shiki run examples/cli-tool.shiki -- stats
```

`convert` の結果は `[1250, -500, 200]`、`stats` は `2` です。`@arg(subcommand)` を付けたフィールドの型を `enum Command { Convert(ConvertArgs), Stats }` と宣言して振り分けます。`ConvertArgs` にもサブコマンドを定義すれば入れ子にできます。`Option[Command]` ならコマンドを省略できます。

`(await cli.read_line())?` は改行を除いた `Some(line)` を 1 行ずつ返し、終端で `None` を返します。空行は `Some("")` です。通常は `--stdin` を付けずに使います。入力全体のサイズ制限はなく、1 行分のメモリを使います。`--stdin` を付けた場合は従来の `Cli.stdin()` と同じ一括読み込み済みの入力から読み取り、4 MiB の上限が適用されます。

### 件数が実行時に決まる処理

`await Task.all(items, limit, worker)` は、配列の各要素を引数 1 個の名前付き `async fn` に渡します。`fn(x) { convert(x, unit) }` のように、本体が非同期関数の呼び出し 1 つのクロージャーも書けます（[ワーカーをクロージャーで書く](../concurrency/#ワーカーをクロージャーで書く)）。`limit` は 1～32 です。最大 `limit` 件ずつまとめて実行し、その組が終わると次の組を始めます。戻り値と標準出力は入力順です。空配列には空配列を返します。

```shiki
async fn square(x: Int) -> Int effects { Async } {
  x * x
}

async fn main() effects { Async, Console } {
  let numbers = [3, 1, 4, 2, 5]
  println(await Task.all(numbers, 2, square))
}
```

```text title="実行結果"
[9, 1, 16, 4, 25]
```

`Task.join` と同じく、ワーカーの効果は呼び出し元でも宣言します。異常終了時にはほかの処理を中止し、`Err` は通常の値として収集します。全体に期限を付けるには `await Task.timeout(5000, Task.all(numbers, 2, square))` と書きます。

### 端末への表示

`(await cli.is_terminal("stdout"))?` と `(await cli.is_terminal("stderr"))?` は出力先が端末かどうかを返します。`println((await cli.color("完了", "green"))?)` は標準出力が端末のときだけ色を付けます。`NO_COLOR` が空でない場合も色を付けません。色は `black`、`red`、`green`、`yellow`、`blue`、`magenta`、`cyan`、`white` です。`(await cli.progress(3, 10, "変換中"))?` は標準エラーが端末の場合にだけ進捗を更新します。

## シェルの補完

`--completions` にシェル名を指定します。生成されるスクリプトは `@command(name = "voltage", ...)` の名前を使います。次の例では Bash の関数で `voltage` を呼べるようにします。

```sh
voltage() { shiki run examples/cli-tool.shiki -- "$@"; }
voltage --completions bash > voltage.bash
source voltage.bash
voltage --completions zsh > _voltage
voltage --completions fish > voltage.fish
```

Zsh では `_voltage` を `fpath` のディレクトリに、Fish では `voltage.fish` を `~/.config/fish/completions/` に置き、それぞれのシェルでも `voltage` を起動できるようにします。
