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
Err("permission denied: Sql.transaction")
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

## 型の異なる値を束縛する

`Sql.query_params` はメモリ内の読み取り専用問い合わせです。`sqlite` で許可します。引数がない場合は `()`、1個なら値そのもの、2個以上ならタプルを使います。整数配列をパラメーター一覧とする従来の `Sql.query` も引き続き使えます。

```shiki
struct Sample {
  name: String,
  volts: F64,
  active: Bool,
  memo: Option[String],
  payload: Array[Int],
}

async fn sample() -> Result[Array[Sample], String] effects { Async, Database } {
  let missing: Option[String] = None
  await Sql.query_params(
    "SELECT ?1 AS name, ?2 AS volts, ?3 AS active, ?4 AS memo, ?5 AS payload",
    ("東", 1.5, true, missing, [0, 127, 255])
  )
}
```

| Shiki | SQLite |
| --- | --- |
| `Int` | 符号付き64ビット整数 |
| `F64` | 有限の実数 |
| `Bool` | 整数の 0 または 1 |
| `String` | UTF-8 の TEXT |
| `Array[Int]` | 各要素が 0〜255 の BLOB |
| `Option[T]` | `Some` は上記の値、`None` は NULL |

`Sql.transaction_params` は `database.transactions` で指定した複数の SQL 文を順に実行します。次の例では、あらかじめホストが `samples(id INTEGER PRIMARY KEY, name TEXT, volts REAL, active INTEGER, memo TEXT, payload BLOB)` を作成し、次の操作を登録しておきます。

```json
{
  "database": {
    "path": "samples.sqlite3",
    "transactions": {
      "save": [
        "INSERT INTO samples VALUES (?1,?2,?3,?4,?5,?6)",
        "UPDATE samples SET volts=volts+?1 WHERE id=?2",
        "SELECT name,volts,active,memo,payload FROM samples WHERE id=?1"
      ]
    }
  }
}
```

```shiki
struct Sample {
  name: String, volts: F64, active: Bool, memo: Option[String], payload: Array[Int],
}

async fn save() -> Result[Array[Sample], String] effects { Async, Database } {
  let missing: Option[String] = None
  let values = (3, "東", 1.5, true, missing, [0, 127, 255])
  await Sql.transaction_params("save", (values, (0.25, 3), 3))
}
```

複数文なら外側のタプルの各要素が順に1文分です。上の例では1件を保存し、その電圧を 0.25 加算してから読み取ります。1文の操作ではその文の引数を直接渡します。1文につき256個、合計64 KiBまで束縛できます。最後に列名、型、NULL の可否、BLOB を含む結果全体のサイズを検査します。途中の文や最後の検査が失敗したときは全変更を取り消します。

## 期限とアクセス範囲

- 待ち時間を短くするときは `await Task.timeout(500, summary(7))` のようにミリ秒で指定します。外側の `Err("timeout")` は期限切れです。内側の `Err` は SQL の処理や結果の検査に失敗したことを表します。
- ロック待ちや計算の途中で中止を検知したら未確定の変更を取り消します。確定直後に期限を迎えた場合、変更はすでに保存されている可能性があります。追加処理を再実行する前に記録を確認してください。
- 登録した操作は、呼び出し側が異なる引数を選んで何度も実行できます。許可する文とテーブルの制約を確認してください。集計だけを許可する場合は `transactions` に `summary` だけを残します。
- SQLite はデータベースと同じディレクトリにジャーナルなどを作ることがあります。信頼できる専用ディレクトリ内の既存ファイルを使ってください。シンボリックリンクは指定できません。
- `Sql` と `Db` は `--target native --pipeline core` の[単体の実行ファイル](../build/)でも同じポリシーで動きます。問い合わせは終わるまでスレッドを 1 つ使います。

## ドライバー共通の Db 操作（SQLite・PostgreSQL）

`Db.query`、`Db.execute`、`Db.begin`、`Db.query_in`、`Db.execute_in`、`Db.commit`、`Db.rollback` は、ポリシーの `databases` に登録したデータベースと文名だけを受け付けます。ドライバーは SQLite と PostgreSQL です。どのドライバーでも任意の SQL 文字列は実行できません。パラメータには `Int`、`F64`、`Bool`、`String`、バイト列の `Array[Int]`、`std.time.Timestamp`、NULL を表す `Option[T]` を使えます。結果の行は構造体の各フィールドに列名で対応づけて復号します。PostgreSQL は TLS、SCRAM-SHA-256 認証、上限付きの接続プールを使います。macOS と Linux の SQLite でも、`Db.query` と `Db.execute` は接続と準備済みの文を再利用します。実行中にファイルを差し替えるときは、別名で用意してから改名します。同じファイルへの上書きには対応しません。WAL モードのファイルは、使用中のプログラムを止めてから差し替えます。ポリシーの書式は [ADR 0102](https://github.com/ks250206/shiki-lang/blob/main/specification/0102-database-trait-and-drivers.md) を参照してください。

`Db.handle` を使うと、サーバーを用意せずにメモリ内のハンドラーが各操作に答えます。`std.db` の `classify` は、失敗を `DbError` の種類（`Constraint`、`Conflict` など）に分けます。

```shiki
import std.db

fn fake(op: String, database: String, statement: String, params: Array[Option[String]]) -> Result[(Int, Array[String], Array[Array[Option[String]]]), String] {
  if op == "query" {
    db.rows(["id", "name"], [[params[0], Some("Ada")]])
  } else {
    Err("constraint: SQLSTATE 23505")
  }
}

struct User { id: Int, name: String }

async fn main() effects { Async, Console, Database } {
  let users: Result[Array[User], String] = await Db.handle(Db.query("app", "user", 7), fake)
  println(users)
  let added = await Db.handle(Db.execute("app", "add_user", "Bob"), fake)
  match added {
    Err(message) => println(db.describe(db.classify(message))),
    Ok(n) => println(n),
  }
}
```

```text title="実行結果"
Ok([User { id: 7, name: "Ada" }])
constraint: SQLSTATE 23505
```

## ポリシーとの食い違いを検査で見つける

`shiki check app.shiki --policy policy.json` は、データベース名と文名を文字列で書いた `Db.*` の呼び出しをポリシーと照合します。未登録の名前、パラメータの個数の違い、行の構造体のフィールドと結果の列の違いを、実行する前に呼び出しの位置で `SHK-I006` として報告します（[ADR 0210](https://github.com/ks250206/shiki-lang/blob/main/specification/0210-database-policy-check.md)）。

```text
app.shiki:4:65: error[SHK-I006]: statement 'user_by_id' of database 'app' takes 1 parameter, but the call passes 2
```

- SQLite のファイルがあれば、文をそのファイルに対して読み取り専用で準備し、結果の列と、`Db.query` と `Db.execute` の使い分けも確かめます。テーブルがなければ `does not prepare: no such table: …` です。
- PostgreSQL では接続しないので、名前とパラメータの個数だけを確かめます。
- `Db.handle` に渡した操作はハンドラーが答えるので照合しません。
- 調べるのは `main` から呼ばれうる関数だけです。ライブラリの使わない関数の SQL は登録しなくても通ります。`main` のないパッケージではすべての関数を調べます。

テーブルの作成や移行（DDL）はポリシーの文にできません。データベースの道具で移行した後に `shiki check --policy` を実行し、プログラムの文がすべて準備できることを確かめます。任意の検索条件は、`None` が `NULL` を束縛することを使って 1 つの文にまとめると、条件の組み合わせごとに文を登録せずに済みます。

```sql
SELECT id, title FROM tasks
WHERE (?1 IS NULL OR status = ?1) AND (?2 IS NULL OR priority = ?2)
```

`Db.query("app", "search", (status, priority))` の `status: Option[String]` と `priority: Option[Int]` のうち、`None` の条件は常に真になります。

## ライブラリの SQL を名前で許可する

`Db.*` を使うライブラリは、必要な SQL を自分のパッケージで配布できます。アプリはポリシーにライブラリの名前を書くだけで済み、SQL を写す必要はありません（[ADR 0474](https://github.com/ks250206/shiki-lang/blob/main/specification/0474-library-sql-policy.md)）。

ライブラリの `shiki.toml` に、ドライバーごとの JSON ファイルを書きます。

```toml title="tehai/shiki.toml"
[statements]
sqlite = "sql/sqlite.json"
postgres = "sql/postgres.json"
```

```json title="tehai/sql/sqlite.json"
{"tehai_enqueue": "INSERT INTO tehai_jobs(kind, body) VALUES (?1, ?2)"}
```

アプリのポリシーでは `statements_from` に、`[dependencies]` の名前を並べます。

```json title="policy.json"
{"databases": {"app": {
  "driver": "sqlite", "path": "app.sqlite3",
  "statements": {"rooms": "SELECT id, name FROM rooms"},
  "statements_from": ["tehai"]
}}}
```

- 依存に加えただけでは何も許可されません。名前のないライブラリの SQL は拒否されます。
- 使われるのは `shiki.lock` が固定した内容だけです。`shiki.lock` がなければ `shiki lock` を実行してください。
- 文の名前がアプリの文やほかのライブラリの文と重なるとエラーです。ライブラリの文の名前にはパッケージ名を付けてください。
- `shiki lock` と `shiki update` は、ライブラリの SQL に追加・変更・削除があれば文の名前を警告に出します。名前を書いたライブラリの新しい SQL も許可されるので、更新のときに確かめてください。

ネイティブの実行ファイルはパッケージを読みません。SQL をまとめたポリシーを書き出して渡します。

```sh
shiki policy bundle --policy policy.json -o policy.bundle.json
shiki run --target native --policy policy.bundle.json
```
