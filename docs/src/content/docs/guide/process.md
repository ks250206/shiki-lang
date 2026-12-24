---
title: 長時間の外部プログラムを動かす
description: 数時間かかるコマンドを起動し、出力をファイルに書かせながら監視・停止します。許可するディレクトリと期限はポリシーで決めます。
---

シミュレーションのように長くかかるプログラムは、`std.process` の `start` で起動します。終了を待たずに戻り、出力は大きさの制限なくファイルに書かれます。短いコマンドの出力を文字列で受け取るだけなら [`Process.spawn`](../async/) で足ります。

```shiki title="simulate.shiki"
import std.process as process

async fn simulate(dir: String) -> Result[Int, String] effects { Async, Clock, Console, FileSystem, Process } {
  let command = process.command("/bin/sh").with_args(["simulate.sh", dir + "/input.txt"])
  let child = await process.start(command, process.to_files(dir + "/out.log", dir + "/err.log"))?
  while await child.try_wait()? == None {
    println("running")
    await Task.sleep(200)?
  }
  await child.wait()
}

async fn main() effects { Async, Clock, Console, FileSystem, Process } {
  println(await simulate("first"))
}
```

```json title="host.json"
{
  "starts": [{
    "argv": ["/bin/sh", "simulate.sh", {"within": "runs"}],
    "output": {"within": "runs"},
    "timeout_ms": 86400000
  }]
}
```

```sh
mkdir -p runs/first && printf '1\n2\n' > runs/first/input.txt
echo 'while read -r step; do echo "step $step"; sleep 0.3; done < "$1"' > simulate.sh
shiki run simulate.shiki --policy host.json
```

```text title="実行結果（running の数は変わります）"
running
running
running
running
Ok(0)
```

標準出力は `runs/first/out.log`、標準エラーは `runs/first/err.log` に入ります。もう一度実行すると `Err("first/out.log: File exists (os error 17)")` になります。前の結果を上書きしないためです。実行ごとに新しいディレクトリを使ってください。

## 起動した子プロセスを扱う

| 操作 | 結果 |
| --- | --- |
| `process.start(command, files)` | 起動できれば `Ok(child)`。実行ファイルがなければ `Err` |
| `child.try_wait()` | 実行中なら待たずに `Ok(None)`、終了後は `Ok(Some(code))` |
| `child.wait()` | 終了を待って `Ok(code)`。0 以外の終了コードも `Ok` |
| `child.kill()` | 子と、同じプロセスグループの子孫を止めて `Ok(())` |

`files` には `process.to_files(stdout, stderr)`、両方を 1 つにまとめる `process.to_file(path)`、捨てる `process.discard()` を渡します。期限切れは `process deadline exceeded`、停止した子は `process killed` という `Err` になります。

`child` を使い終えると、まだ動いている子は止まります。関数の終わり、`return`、`?`、トラップ、`Task.timeout` や `Task.select` による取り消しのどれでも同じです。親が強制終了されても子は残りません。起動したら、最後に必ず `wait` か `kill` を呼んでください。ネイティブビルドは `child` を最後に使った時点で子を止めるため、起動したきり `child` を使わないと、子はすぐに止まります。インタプリタが止めるのは関数の終わりです。

:::caution
`Task.timeout(1000, child.wait())` が期限切れになると子も止まります。途中経過を見るだけなら `try_wait` と `Task.sleep` を使ってください。
:::

## ポリシーで許可する

`starts` は `spawns`・`processes` とは別の許可です。既存のポリシーで `start` が使えるようになることはありません。

| 項目 | 指定する値 |
| --- | --- |
| `argv` | 実行ファイルの絶対パスと全引数。2 番目以降は文字列か `{"within": "ディレクトリ"}` |
| `env` | 渡す環境変数の名前と値。親の環境変数は渡らないため、MPI などが必要とする変数もここと `with_env` の両方に書きます |
| `cwd` | 絶対パスか `{"within": "ディレクトリ"}`。省略すると現在のディレクトリ |
| `output` | `{"within": "ディレクトリ"}`。省略すると出力は捨てる場合だけ起動できます |
| `timeout_ms` | 1〜604800000（7 日）。省略すると最上位の `timeout_ms`（既定 10 秒、最大 10 分） |

`within` のディレクトリはポリシーファイルからの相対パスで、先に作っておきます。プログラムは、そのディレクトリから見た相対パスを渡します。上の例の `first/input.txt` は `runs/first/input.txt` を指し、子プロセスには絶対パスで届きます。`Fs` のパスは `files.root` が基準なので、両方を使うときは違いに注意してください。

次のパスは起動前に `Err` になります。

- 絶対パス、`.`、`..`、空の要素、NUL、`\`、`:` を含むパス
- 途中か末尾がシンボリックリンクのパス。リンク先が許可したディレクトリの中でも同じです

`*` などのワイルドカードは展開せず、その名前のファイルとして扱います。許可したプログラム自体は OS の権限で動くため、信頼できるものだけを指定してください。

Linux と macOS のインタプリタとネイティブビルド（`--pipeline core`）で動きます。Windows、Wasm、JavaScript では使えません。`setsid` で別のグループに移った子孫は止まらないことなど、詳しい規則は [ADR 0376](https://github.com/ks250206/shiki-lang/blob/main/specification/0376-process-long-running-and-scoped-policy.md) にあります。
