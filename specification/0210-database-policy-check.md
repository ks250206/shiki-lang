# ADR 0210 — `shiki check --policy` で `Db.*` の呼び出しをポリシーと照合する

採用。対象は `shiki check` の `--policy`、ポリシーの `databases`（[ADR 0102](0102-database-trait-and-drivers.md)）、診断コード `SHK-I006`。言語の意味、構文、予約語、演算子、prelude の名前、実行時の振る舞いは変えない。Issue #257 の「`Db.*` の文名・パラメータ数・結果列を静的検証する仕組み、およびマイグレーション／動的フィルタの扱い方を検討する」に対応する。

```shiki
struct User { id: Int, name: String }

async fn main() -> Result[Unit, String] effects { Async, Console, Database } {
  let users: Array[User] = (await Db.query("app", "user_by_id", (7, 8)))?
  println(users)
  Ok(())
}
```

```json title="policy.json"
{"databases": {"app": {"driver": "sqlite", "path": "app.db",
  "statements": {"user_by_id": "SELECT id, name FROM users WHERE id = ?"}}}}
```

```text title="shiki check --policy policy.json app.shiki"
app.shiki:4:65: error[SHK-I006]: statement 'user_by_id' of database 'app' takes 1 parameter, but the call passes 2
```

> [ADR 0474](0474-library-sql-policy.md) が、照合する範囲を `main` から呼ばれうる関数に限り、ライブラリの SQL を名前で許可する `statements_from` を加えた。

## 背景

`Db.*` の呼び出しはデータベース名と文の名前を文字列で渡し、SQL はポリシーにだけ書く。この分離は安全だが、文の名前の綴り、パラメーターの個数、結果の列と行の構造体のフィールドの対応は実行するまで分からず、ポリシーを書き換えたときの食い違いも実行時の `Err` で初めて見つかった。

## 決定

### 照合する内容

`shiki check FILE --policy FILE` は、通常の検査の後にポリシーを `shiki run` と同じ規則で読み（誤りは従来どおり `SHK-I005`）、プログラムのすべての関数とメソッドの `Db.query`・`Db.execute`・`Db.query_in`・`Db.execute_in` を調べる。文の名前が文字列リテラルの呼び出しだけを対象とし、変数で渡す名前は実行時に任せる。`Db.handle` の最初の引数の中の操作は、ポリシーではなく差し替えの関数が答えるので対象外である。

1. データベース名（`Db.query`・`Db.execute` の第 1 引数のリテラル）がポリシーにない：「database 'ap' is not in the policy (it names app)」。
2. 文の名前がそのデータベースで許可されていない：「statement 'list' is not approved for database 'app' (it approves add, all, bump, one)」。トランザクション（`_in`）ではデータベースが静的に分からないので、どのデータベースでも許可されていなければ「statement 'gone' is not approved for any database in the policy」とし、許可しているデータベースが 1 つだけならそのデータベースとして以下を続ける。
3. パラメーターの個数：渡す値の型が `()` なら 0、タプルなら要素の数、それ以外は 1 として、文のプレースホルダーの数と比べる：「statement 'one' of database 'app' takes 1 parameter, but the call passes 2」。プレースホルダーは、SQLite では `?` と `?N`、PostgreSQL では `$N` の最大値を、文字列・引用符付きの識別子・コメントを飛ばして数える。PostgreSQL のドル引用符の文字列を含む文は数えない。
4. SQLite のファイルが存在すれば、文をそのファイルに対して読み取り専用で準備（prepare）し、プレースホルダーの数、結果の列、行を返すかどうかを SQLite 自身から得る。
   - 準備できなければ「statement 'bad' of database 'app' does not prepare: no such table: missing …」。
   - `Db.query` で行を返さない文は「statement 'x' returns no rows; use Db.execute」、`Db.execute` で行を返す文は「statement 'all' returns rows; use Db.query」。
   - `Db.query` の行の構造体と結果の列は、実行時の対応付け（列名とフィールド名が 1 対 1）と同じ規則で比べる：「column 'at' of statement 'one' is not a field of Brief」「field 'extra' of Wide has no column in statement 'all'」、同じ列名が 2 回あれば「statement 'x' returns the column 'c' twice」。

食い違いはすべて呼び出し位置の `SHK-I006` で、最初の 1 件を報告する。`--policy` のない `shiki check` は従来どおりである。

### 照合しない内容

- PostgreSQL の結果の列と、文が行を返すかどうか。サーバーへの接続（`Describe`）が要るので、検査では接続しない。パラメーターの個数は上の方法で数える。
- 列の型とフィールドの型の対応。SQLite の列の型は値ごとに決まるので、準備した文からは確定しない。

### マイグレーションと動的な絞り込み

- DDL（`CREATE TABLE` など）は従来どおりポリシーの文として許可しない（ADR 0102 の `approved`）。スキーマの作成と移行は、アプリケーションの権限ではなく配備の手順に属するからである。マイグレーションはデータベースの道具で行い、`shiki check --policy` で、移行後のファイルに対してプログラムの文がすべて準備できることを確かめる。
- 任意の検索条件の組み合わせは、文の数を増やさずに、`None` が SQL の `NULL` を束縛すること（ADR 0102）を使って 1 つの文に書く。

```sql
SELECT id, title FROM tasks
WHERE (?1 IS NULL OR status = ?1) AND (?2 IS NULL OR priority = ?2)
```

```shiki
let rows: Array[Task] = (await Db.query("app", "search", (status, priority)))?
```

`status: Option[String]` と `priority: Option[Int]` が `None` の条件は常に真になる。SQL を組み立てる API は、静的なポリシーの保証（ゲストから SQL が来ない）を崩すので加えない。

## 互換性

`shiki check` に `--policy` を書けるようになるだけで、既存のコマンドとプログラムの結果は変わらない。`shiki check --all --policy` は、型検査を通った場合にポリシーと照合して該当するすべての `SHK-I006` をまとめて報告する（型エラーや構文エラーがある場合はそれらの診断と、ポリシー読み込み時の `SHK-I005` があればそれも併せて報告し、データベース呼び出しの照合は行わない）。

## 試験

`crates/shiki-interpreter/tests/db.rs` の `check_databases_matches_calls_to_the_policy`（ファイルがない場合とある場合、`Db.handle` の中の呼び出し）、`crates/shiki-cli/tests/cli.rs` の `check_with_a_policy_validates_database_calls`、プレースホルダーの数え方の単体試験。
