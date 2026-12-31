---
title: VS Code と開発ツール
description: Shiki の VS Code 拡張をインストールし、保存時の整形、型の確認、定義への移動と対話環境を試します。
---

[配布版の CLI](../rc/) を展開して PATH に追加するか、[最初のプログラム](../start/)の手順でソースからインストールします。ターミナルで `shiki doctor --format json` を実行し、`Tooling` に `fmt`、`REPL`、`LSP` があることを確認してください。

## VS Code に拡張機能を入れる

1. [Shiki Language 拡張をダウンロード](https://ks250206.github.io/shiki-lang/shiki-lang.vsix)します。
2. VS Code のコマンドパレットで「Extensions: Install from VSIX...」を選び、`shiki-lang.vsix` を開きます。ターミナルからは `code --install-extension shiki-lang.vsix` でもインストールできます。
3. 信頼できるフォルダーで `hello.shiki` を開きます。拡張が `shiki lsp` を自動で起動します。

CLI が見つからない場合は、VS Code のユーザー設定で `shiki.executablePath` に実行ファイルの絶対パスを指定し、ウィンドウを再読み込みします。実行ファイルの場所は macOS・Linux では `command -v shiki`、Windows では `where.exe shiki` で調べられます。

## 型を調べて定義に移動する

`hello.shiki` を次の内容に置き換えます。

```shiki title="hello.shiki"
fn double(n: Int) -> Int { n * 2 }

fn main() effects { Console } {
  let answer = double(21)
  println(answer)
}
```

```text title="実行結果"
42
```

- `answer` にポインターを重ねると型が表示されます。`double(21)` の関数名で F12 を押すと定義に移動します。
- `21` を `false` に変え、問題パネルで `SHK-T001` を確認してください。最初のエラーから順に直すと、型表示や定義ジャンプが再び使えるようになります。
- Ctrl + Space で補完候補を開けます。キーワードや名前のほか、インポートしたモジュールの別名に `.` を付けると公開項目が候補になります。

[レジストリから取得した依存](../distribution/)でも F12 を使えます。最初に `shiki check --locked --registry ../store` などでキャッシュを用意してください。VS Code では検証済みの内容が読み取り専用で開きます。

VS Code 以外でも、LSP クライアントの起動コマンドに `shiki lsp` を指定すると、標準入出力で同じ言語サーバーに接続できます。

[型ヒントの表示、変数名の変更、契約の検証](../lsp/)も試してみてください。

## 複数の誤りをまとめて調べる

先ほどの例で、`n * 2` の `2` と `double(21)` の `21` を両方とも `false` に変えてください。VS Code の問題パネルに二つの型エラーが表示されます。ターミナルからは次のコマンドで同じ診断を得られます。

```sh
shiki check hello.shiki --all
shiki check hello.shiki --all --format json
shiki check app.shiki --all --policy policy.toml
```

`--all` を付けると構文上の誤りの後も、文や宣言の境界を探して解析を続けます。構文が正しく、宣言を解決できるときは、同じ関数の独立した文や別の関数も検査します。`--policy` を併用すると、型検査を通った後にデータベース呼び出しの不一致（`SHK-I006`）もすべてまとめて報告します。編集中の応答時間を抑えるため、一つの関数で読み飛ばす文は最大16個です。ファイルの読み込み、宣言の解決、証明など、後続の検査に必要な段階で失敗した場合は、その原因を先に直してください。

JSON では標準エラーに1行1件で[診断](../../reference/cli/#json-と終了コード)を出力します。`--all` を付けない `check`・`run`・`test` も、テキストの出力では別の関数や文にある独立した型エラーを続けて表示します。先頭の行は従来どおり最初に見つかった誤りです。`--all` を付けない `--format json` は最初の1件だけを出力します。エラーの残るコードを実行したり、壊れたファイルを整形して上書きしたりすることはありません。

## コードを整形する

拡張機能を入れると、`.shiki` ファイルの保存時に空白やインデントが整います。元に戻すには「元に戻す」を使います。自動整形を切るには、VS Code の `settings.json` で次のように指定します。

```json
{
  "[shiki]": {
    "editor.formatOnSave": false
  }
}
```

ターミナルでは、先に結果を表示してから書き込めます。

```sh
shiki fmt --stdout hello.shiki
shiki fmt hello.shiki
shiki fmt --check hello.shiki
```

[パッケージ](../../next/packages/)内で引数なしの `shiki fmt` を実行すると `src` 以下が対象です。`shiki fmt --check src` は未整形のファイルがあれば終了コード `1` を返すため、CI にも使えます。構文エラーがあると、その回の対象ファイルはどれも書き換えません。

整形器は行の結合や分割をせず、空白と字下げだけを整えます。行頭のコメントは次のコードの行と同じ深さに置き、`requires`・`ensures` の前のコメントも契約の行と同じく一段深くします。コメントの直後の `)`・`]`・`,` の前には空白を入れません。`+` や `&&` などの二項演算子で終わる行の次の行は、文より一段深く字下げします。

```shiki
fn total(n: Int) -> Int
  // 入力は正
  requires n > 0
{
  let sum = n +
    1
  sum
}
```

[Playground](../../playground/?example=modules) の「整形」は現在のタブだけに適用されます。Ctrl + Space でキーワードと組み込み名を補完できます。ブラウザ版の候補は固定です。

## 対話環境で式を試す

ターミナルで `shiki repl` を実行します。`shiki>` の右側を入力してみましょう。

```text
shiki> let n = 21
shiki> :type n * 2
Int
shiki> n * 2
42
shiki> :reset
shiki> :quit
```

`:type 式` は式を実行せず型だけを表示します。`:help` でコマンドの一覧を表示し、知らないコマンドは `unknown command ':foo'; try :help` と報告します。入力した変数や関数は `:reset` か終了まで残ります。括弧を閉じるまで複数行に分けて入力できます。入力に失敗しても、それ以前の変数の値は保たれます。

`import` は 1 行で入力します。標準ライブラリのほか、`shiki repl` を実行したディレクトリの `.shiki` ファイルを読み込めます。

```text
shiki> import std.math
shiki> math.sqrt2()
1.4142135623730951
shiki> f"{1 + 1}"
2
```

`f"..."` を使えるのは配布版の CLI（Stage 2）です。Stage 0 だけのビルドは `SHK-B002` を報告します。
