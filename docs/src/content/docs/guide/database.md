---
title: SQLite のトランザクション
description: 測定値を 2 件まとめて記録し、型を検査した集計結果を受け取ります。ファイル、SQL、期限の指定方法と失敗時の扱いを説明します。
---

## 測定値を 2 件まとめて保存する

チャンネル 7 の測定値 12 と 18 を SQLite に記録し、件数と平均を取り出します。2 件目の保存や集計結果の検査に失敗したときは、1 件目の変更も取り消します。

```shiki
struct Summary {
  channel: Int,
  samples: Int,
  mean: F64,
}

async fn main() effects { Async, Console, Database } {
  let rows: Result[Array[Summary], String] = await Sql.transaction("record_pair", [[7, 12], [7, 18], [7]])
  println(rows)
}
```

```text title="実行結果"
Err(permission denied: Sql.transaction)
```

この例は権限を渡すまでファイルを開きません。`Async` と `Database` は操作に必要な効果です。使用する SQLite ファイルと許可する SQL は実行者がポリシーで指定します。[メモリ内の問い合わせ](../async/) に使う `"sqlite": true` はファイルへのアクセスを許可しません。

## 許可する操作を決める

`examples/database/policy.json` に、登録と集計を行う `record_pair`、集計だけを行う `summary` を定義しています。

```json title="examples/database/policy.json"
{
  "database": {
    "path": "measurements.sqlite3",
    "transactions": {
      "record_pair": [
        "INSERT INTO readings(channel, value) VALUES (?1, ?2)",
        "INSERT INTO readings(channel, value) VALUES (?1, ?2)",
        "SELECT channel, count(*) AS samples, avg(value) AS mean FROM readings WHERE channel = ?1 GROUP BY channel"
      ],
      "summary": [
        "SELECT channel, count(*) AS samples, avg(value) AS mean FROM readings WHERE channel = ?1 GROUP BY channel"
      ]
    }
  }
}
```

`database.path` の相対パスはポリシーが置かれたディレクトリを基準に解決します。Shiki 側では操作名と整数の配列を渡します。パラメータは文ごとに `?1` から始まります。

| 文 | 渡す値 | 処理 |
| --- | --- | --- |
| 1 | `[7, 12]` | チャンネル 7 の測定値 12 を追加 |
| 2 | `[7, 18]` | チャンネル 7 の測定値 18 を追加 |
| 3 | `[7]` | チャンネル 7 の集計を取得 |

最後の文は読み取り専用で、列名と値を `Summary` のフィールドに照らして検査します。それ以前の各文は 1 行ずつ変更します。パラメータがない文には空配列 `[]` を 1 つ割り当てます。

## ファイルを用意して試す

ネイティブ CLI のインタプリタを使います。リポジトリ直下で次のコマンドを実行すると、新しいディレクトリにポリシーとデータベースができます。ここでは SQLite 3.37 以降に対応する Python の標準ライブラリで初期テーブルを作ります。

```sh
cargo build --locked -p shiki-cli
work="$(mktemp -d)"
cp examples/database/policy.json "$work/policy.json"
python3 - "$work/measurements.sqlite3" <<'PY'
from pathlib import Path
import sqlite3, sys
with sqlite3.connect(sys.argv[1]) as db:
    db.executescript(Path("examples/database/schema.sql").read_text())
PY
target/debug/shiki run examples/database/main.shiki --policy "$work/policy.json"
```

`main.shiki` は結果の 3 項目を 1 行ずつ表示します。最初はチャンネル 7、件数 2、平均 15 です。最後のコマンドだけをもう一度実行すると、件数は 4 に増えます。

`schema.sql` は測定値の範囲を −1,000〜1,000 に制限しています。2 件目を `[7, 1001]` に変えて実行すると、制約違反で両方の追加を取り消します。読み取り専用の `summary` ならデータを変更せずに件数を確認できます。

```shiki
struct Summary { channel: Int, samples: Int, mean: F64 }

async fn summary(channel: Int) -> Result[Array[Summary], String] effects { Async, Database } {
  await Sql.transaction("summary", [[channel]])
}
```

## 期限とアクセス範囲

- 待ち時間を短くするときは `await Task.timeout(500, summary(7))` のようにミリ秒で指定します。外側の `Err("timeout")` は期限切れです。内側の `Err` は SQL の処理や結果の検査に失敗したことを表します。
- ロック待ちや計算の途中で中止を検知したら未確定の変更を取り消します。確定直後に期限を迎えた場合、変更はすでに保存されている可能性があります。追加処理を再実行する前に記録を確認してください。
- 登録した操作は、呼び出し側が異なる整数を選んで何度も実行できます。許可する文とテーブルの制約を確認してください。集計だけを許可する場合は `transactions` に `summary` だけを残します。
- SQLite はデータベースと同じディレクトリにジャーナルなどを作ることがあります。信頼できる専用ディレクトリ内の既存ファイルを使ってください。シンボリックリンクは指定できません。
