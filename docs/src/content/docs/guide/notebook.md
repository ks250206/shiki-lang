---
title: ブラウザで Notebook を使う
description: Playground でセルの依存関係を確かめ、変更した計算だけをやり直します。Console の承認とグラフ表示も試せます。
---

[Notebook を開く](../../playground/?example=notebook)と、左のコードにある **引数のない関数が 1 つずつセル**になります。「再計算」を押してみてください。どのセルが何を参照しているか、結果と一緒に表示されます。

```shiki title="notebook.shiki"
fn base() -> Int { 20 }
fn answer() -> Int { base() * 2 + 2 }
fn unrelated() -> Int { 7 }
fn show() effects { Console } { println(answer()) }
```

## 変更の影響を確かめる

`base` の `20` を `21` に書き換えて「再計算」を押します。キーボードなら Ctrl + Enter（Mac では ⌘ + Enter）でも実行できます。

| セル | 初回 | 編集後 | 理由 |
| --- | --- | --- | --- |
| `base` | 20 | 21 | 関数の中身を変更した |
| `answer` | 42 | 44 | `base` を参照する |
| `unrelated` | 7 | 7 | 変更と無関係なので結果を再利用する |
| `show` | 承認待ち | 承認待ち | Console を使う |

`show` の「Console 出力を今回だけ許可」にチェックを入れ、「選択したセルを許可して再計算」を押してください。`44` と表示されます。次の実行では再び承認が必要です。承認待ちのセルを参照するセルも、依存先の承認を待ちます。

## 出力を別の計算に使う

別のセルを呼び出すと、そのセルの**戻り値**が使われます。出力は元のセルにだけ表示されます。たとえば上の `show` を `Console.capture(show)` に渡すと、承認後も捕捉した文字列は空です。`show` がすでに表示した内容を再出力しないためです。

表示用の文字列も計算結果にしたいときは、同じセル内で[クロージャの出力を捕捉](../effects/)します。次の 2 セルだけで試すと、`42` と改行を含む文字列が得られます。

```shiki title="transcript.shiki"
fn answer() -> Int { 42 }

fn transcript() -> String {
  Console.capture(fn() effects { Console } { println(answer()) }).1
}
```

## 測定値をグラフにする

[ヒストグラムの Notebook](../../playground/?example=notebook-plot) で「再計算」を押します。`data` の数値を変更して、棒の高さがどう変わるか見てみましょう。[グラフ](../plot/)はセルの中で操作できます。

## 手元のコードを試す

Playground の実行形式を「Notebook」に切り替えます。初期サンプルを開いたまま切り替えると、セルの例が開きます。セルはスカラー、単位付き数、テンソル、`Unit`、またはそれらを組み合わせたタプル、`Array`、`Option`、`Result` を返せます。循環する依存関係は実行前にエラーになります。ファイルやネットワークへのアクセスはできません。

[多次元配列の例](../../playground/?example=ndarray) でも、`main` の戻り値を `Result[Unit, String]` のままにして「Notebook」→「再計算」と進めます。`main` の Console 出力を許可すると、最後に `[13, 26, 12, 25, 11, 24]` と表示されます。`Err` もセルの値として表示され、参照先で `?` や `match` を使って処理できます。

ブラウザ版 Notebook は **4,096 セル、全ファイル合計 512 KiB** までです。行数の制限はありません。日本語の文字は UTF-8 のバイト数で数えます。1 回の再計算は最長 10 秒で、セルの応答は表示情報を含めて合計 2 MiB までです。サンプルや実行形式を切り替えたとき、停止したとき、ページを再読み込みしたときは計算結果のキャッシュが消えます。編集内容は再読み込みで失われるので、残したいコードは手元に保存してください。[CLI での再計算と HTML の保存](../assist/)も利用できます。

## 手元のファイルを Notebook として開く

Playground では Web Worker 内の `shiki.wasm` がメモリ上の仮想ファイルを使ってセルを評価します。ローカル版では CLI が手元の PC で HTTP サーバーを起動し、ブラウザからの再計算要求を受けてネイティブの Rust インタプリタがセルを評価します。セルから手元のファイルを読み書きする場合は、起動時に `--policy policy.json` でアクセス範囲を指定し、対象のセルを承認します。

`shiki notebook serve book.shiki` を実行し、表示された `http://127.0.0.1:…/?token=…` をブラウザーで開きます。セルの編集・追加・削除・並べ替えと保存ができ、保存先は元の `.shiki` ファイルのままです。ほかのエディタでファイルを変更すると、ページが自動で読み直します。保存の直前にもファイルを読み直し、まだ取り込んでいない変更があれば上書きせずに知らせます。VS Code では「Shiki: Open Notebook」で同じ画面を開けます。

```shiki title="book.shiki"
//! # 周波数の確認
//! スライダーを動かすと、依存するセルだけが再計算されます。

import std.ui as ui

/// 周波数 [Hz]
fn freq() -> Int { ui.slider("周波数", 1, 100, 10) }

fn period_ms() -> F64 { 1000.0 / freq().to_f64() }

fn summary() -> String {
  ui.table(["項目", "値"], [["周波数", freq().to_string()], ["周期 ms", period_ms().to_string()]]).unwrap_or("")
}
```

- 行頭の `//!` の連続は Markdown セル、関数の直上の `///` はそのセルの説明として表示します。HTML は解釈せず、文字として表示します。
- `std.ui` のウィジェットは `shiki run` では既定値を返します。`main` のない Notebook も `shiki run book.shiki` で全セルを依存順に実行できます。このとき、ファイルが `//!` の Markdown セルを持つか `import std.ui` を含み、`module` を宣言していないことが条件で、それ以外のファイルは従来どおり `SHK-N001`（`main` がない）になります。失敗したセルや実行されなかったセルがあれば、コマンドは失敗します。
- 表（`ui.table`、DataFrame は `ui.frame`）、[グラフ](../plot/)、画像（`ui.svg`、`ui.png`）、Markdown（`ui.markdown`）を出力として表示します。
- ファイルやネットワークを使うセルには `--policy policy.json` と `--approve セル名` が必要です。承認したセルも Policy の範囲でしか動きません。
- `--app` を付けると、コードを隠した読み取り専用の画面になります。`shiki notebook book.shiki --ipynb -o book.ipynb` は Jupyter 形式に書き出します（読み込みはできません）。

詳しい仕様は [ADR 0101](https://github.com/ks250206/shiki-lang/blob/main/specification/0101-interactive-notebook.md) にあります。
