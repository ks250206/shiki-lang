# ADR 0209 — ネイティブ AOT のコマンドライン引数・標準エラー・終了コード・環境変数

採用。対象はネイティブ AOT の完全なランタイム（`compiled.rs.in` の `cli`、Cargo の機能 `environment` と `environment.rs.in`）、AOT の lowering、`shiki run --target native` の `--` と `--policy`、終了コードの受け渡し。言語の意味、構文、予約語、演算子、prelude の名前、インタープリター、JavaScript、WASM は変えない。Issue #257 の「`--target native` で基本ホスト I/O（`Cli`、`Fs`、`Clock`、`Env` 等）を段階的にサポートする」に対応する。`Fs` は [ADR 0183](0183-aot-files-and-task-handlers.md)、`Clock` と `Task.sleep` はそれ以前からネイティブで動く。

```shiki
async fn main() -> Result[Unit, String] effects { Async, Console, Environment } {
  let args = (await Cli.args())?
  println(args)
  println(await Env.get("APP_MODE"))
  (await Cli.stderr("warning: dry run"))?
  if args.is_empty() {
    await Cli.exit(2)
  }
  Ok(())
}
```

```text title="APP_MODE=test shiki run --target native --policy policy.json app.shiki -- a b"
["a", "b"]
Ok(Some("test"))
```

`policy.json` は `{"environment": ["APP_MODE"]}`。標準エラーに `warning: dry run` を書く。引数がなければ同じ出力の後に終了コード 2 で終わる。インタープリターでも同じである。

## 背景

ネイティブの実行ファイルでは `Cli.args`・`Env.get` などが呼び出し位置の `SHK-B001: Cli.args requires the native interpreter` でビルドできず、引数を受け取る CLI ツールを単体の実行ファイルとして配布できなかった。`shiki run --target native` も `--` の後のプログラム引数を受け付けなかった。

## 決定

### 引数・標準エラー・終了コード

- `Cli.args` は実行ファイルの引数のうち、先頭の `--policy FILE` と、その後の 1 つの `--` を除いたものを返す。`shiki run --target native FILE -- ARG...` は実行ファイルに `[--policy FILE] -- ARG...` を渡すので、インタープリターと同じ引数になる。直接実行するときは `./app a b`、ポリシーと一緒なら `./app --policy policy.json -- a b`。`--policy` で始まる引数は `--` の後に書く。UTF-8 でない引数は置換文字で読む。
- `Cli.stderr(text)` は標準エラーに 1 行書く。
- `Cli.exit(code)` は 0〜255 の外なら `SHK-R011`「exit code must be 0..255」。範囲内なら終了コードを記録してトラップでプログラムを巻き戻し、`defer` の後始末を実行してから、診断を出さずにその終了コードで終わる。最初の `Cli.exit` の値を使う。インタープリターと同じ振る舞いである。
- `shiki run --target native` は、トラップの診断を出さずに 0 以外で終わった実行ファイルの終了コードを、そのまま自分の終了コードにする。これまでは `native execution or validation failed` で 1 だった。

### 環境変数

- ポリシーのキー `environment`（文字列の配列）を、ネイティブでも読む。`Env.get(name)` は名前が `environment` にあれば値を `Some`・`None` で返し、なければ `Err("permission denied: Env.get")`。`Env.list` は許可した名前のうち値のあるものを名前の昇順で返し、許可が空なら `Err("permission denied: Env.list")`。プロセスの環境を列挙しないこと、名前の検査（`invalid environment variable name`）、値の上限 64 KiB、UTF-8 でない値の `Err` はインタープリター（`host.rs`）と同じである。
- ポリシーは `files` などと同じく、`shiki run --target native --policy FILE` か実行ファイルの `--policy FILE` で渡す。ネイティブの `--policy` が受け付けるキーに `environment` を加える。
- `Env.*` を使うプログラムだけが Cargo の機能 `environment`（`serde_json`、監査済みの `Cargo.lock` にある版）をリンクする。新しいクレートは加えない（[ADR 0030](0030-portable-science.md)）。

## 対象外とした項目

- `Cli.stdin`・`Cli.read_line`・`Cli.is_terminal`・`Cli.color`・`Cli.progress`・`Cli.parse` は従来どおり `SHK-B001`。端末の扱いと `--stdin` の権限の受け渡しを別に決める必要がある。
- WASM では `Cli`・`Env` を従来どおり `SHK-B001` にする。Node.js の WASI ランナーは引数と環境変数を渡していない。
- `Http`・`Db`・`Process`・ネットワークはネイティブにまだない（Issue #221 の続き）。
- ネイティブの direct 経路（[ADR 0072](0072-small-array-loops.md)、[ADR 0156](0156-native-direct-structs-and-quantities.md)）を `Result[Struct, String]` を返す関数に広げることは、この ADR では行わない。direct 経路には列挙型の値、`match`、`?` の表現がなく、`Result` を扱うにはそれらを一度に設計する必要がある。そのようなプログラムは従来どおり完全なランタイムで正しく動き、`shiki build --explain` は `SHK-B004` で理由を示す。

## 互換性

- これまで `SHK-B001` で止まっていたプログラムが通るだけで、すでに動いていたネイティブのプログラムの結果は変わらない。ただし、`Cli.args` を使わないプログラムでも、`shiki run --target native` は実行ファイルに `--` を渡すようになる。
- `shiki run --target native` が 0 以外の終了コードを返すときの出力が変わる（上記）。

## 試験

`crates/shiki-cli/tests/backends.rs` の `native_cli_and_environment_match_the_interpreter`（引数、`--policy` を含む引数、ポリシーなし、範囲外の終了コードで、インタープリターと標準出力・標準エラー・終了コードを比較）と、`crates/shiki-cli/tests/cli.rs` の `--` の受け付け。
