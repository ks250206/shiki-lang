# ADR 0102 — データベースの共通トレイトと PostgreSQL ドライバー

採用。v1.44 開発版で、ドライバーに依存しないデータベース操作 `Db.*`、その SQLite と PostgreSQL のドライバー、テスト用のメモリ内ハンドラー `Db.handle`、構造化した誤り `std.db.DbError` を定める。[ADR 0055](0055-database.md) の SQLite トランザクションと [ADR 0033](0033-host.md) の `Sql.*` は変更しない。新しい Cargo 依存は追加しない。

## 方針: ポリシーに書いた文だけを実行する

どのドライバーでもゲストは **データベース名、文の名前、型付きの位置パラメータ** だけを渡す。SQL、アドレス、ファイルパス、資格情報はホストのポリシーが与え、ゲストから任意の SQL を実行する経路はない。将来のドライバー（DuckDB など）も同じ規則に従う。

```json title="policy.json"
{
  "databases": {
    "ledger": {
      "driver": "postgres",
      "address": "10.0.0.5:5432",
      "user": "app",
      "database": "ledger",
      "password_file": "secrets/pg-password",
      "tls": { "name": "db.internal", "ca_der": [48, 130] },
      "auth": ["scram-sha-256"],
      "max_connections": 4,
      "statements": {
        "account": "SELECT id, name, balance FROM accounts WHERE id = $1",
        "deposit": "UPDATE accounts SET balance = balance + $1 WHERE id = $2"
      }
    },
    "local": {
      "driver": "sqlite",
      "path": "app.sqlite3",
      "read_only": false,
      "statements": { "add": "INSERT INTO notes(body) VALUES (?1)" }
    }
  }
}
```

- `databases` は名前から許可への対応表。`driver` は `sqlite` か `postgres`。未知のキー、ドライバー、認証方式は `Policy::load` で拒否する。
- `statements` の各文は先頭のキーワード（空白と注釈を除く。PostgreSQL と同じく `/* … */` の入れ子を数え、`/* /* */ SELECT */ DROP …` の `SELECT` は注釈とみなす。キーワードの直後は識別子の文字でないこと）が `SELECT`、`WITH`、`VALUES`、`TABLE`、`INSERT`、`UPDATE`、`DELETE`、`MERGE` のいずれかで、64 KiB 以下、NUL を含まないこと。`BEGIN`、`COMMIT`、`SET`、`COPY`、`PRAGMA`、`ATTACH` などは読み込み時に拒否し、実行直前にも同じ検査を行う。トランザクション制御はランタイムだけが発行する。
- 共通の上限: `row_limit`（既定 1,000 行、最大 100,000）、`result_limit`（結果の合計、既定 64 KiB、最大 1 MiB）、パラメータは 1 文あたり 256 個かつ合計 64 KiB。期限はポリシーの `timeout_ms`（既定 10 秒）と呼び出し側の `Task.timeout`・中止のうち早い方。
- 権限は `database`（ADR 0055）や `sqlite`（`Sql.query`）と独立している。未知のデータベース名・文の名前は接続前に `Err(permission denied: Db.<op>)` とする。

## 呼び出し

すべて `Async` と `Database` 効果を要求し、`Result[_, String]` を返す。

| 操作 | 型 |
| --- | --- |
| `Db.query(db, statement, params)` | `(String, String, P) -> Result[Array[Row], String]` |
| `Db.execute(db, statement, params)` | `(String, String, P) -> Result[Int, String]`（変更行数） |
| `Db.begin(db)` | `(String) -> Result[DbTransaction, String]` |
| `Db.query_in(tx, statement, params)` | `(DbTransaction, String, P) -> Result[Array[Row], String]` |
| `Db.execute_in(tx, statement, params)` | `(DbTransaction, String, P) -> Result[Int, String]` |
| `Db.commit(tx)`、`Db.rollback(tx)` | `(DbTransaction) -> Result[Unit, String]` |

- `P` は `()`、単一の値、または値の組。各値は `Int`、`F64`（有限）、`Bool`、`String`、`Array[Int]`（0〜255 のバイト列）、`std.time.Timestamp`、またはそれらの `Option`（`None` は SQL の NULL）。違反は型検査時の `SHK-T011`。
- `Row` は空でない構造体で、各フィールドは上の型か `Char` またはその `Option`。列名とフィールド名を 0 行でも照合し、未知・重複・不足の列を `decode:` の誤りにする。宣言した型に合わない値、NULL、非有限の浮動小数点も `decode:` とする。
- `Db.query` は行を返す文、`Db.execute` は行を返さない文に限る。PostgreSQL では文を実行する前に `Describe` で、SQLite では準備した文の列数で判定する。
- `DbTransaction` はハンドル型（型注釈で名前を書ける）で、ワーカーへは移動できない。`begin` で取得し、`commit` か `rollback` で終える。**ハンドルを終えずに手放すとロールバックする**（スコープ終了時の RAII）。トランザクション内の 1 文が失敗すると、その時点でロールバックし、以後の操作と `commit` は `Err(transaction: aborted by an earlier error)` を返す（全部か無か）。終了済みのハンドルは `Err(transaction: already finished)`。
- `Db` は上の 8 個の操作名が続く場合だけ組み込みとして解釈する。`struct Db` などの利用者の名前と衝突しない。

### 型付きの値

| Shiki | SQLite に束縛 | PostgreSQL（型 OID、テキスト形式） | 結果から読める列 |
| --- | --- | --- | --- |
| `Int` | INTEGER | `int8`、10 進数 | 整数（`int2/4/8`、`oid`） |
| `F64` | REAL | `float8`、往復可能な最短表記 | 実数（`float4/8`）、`numeric` |
| `Bool` | INTEGER 0/1 | `bool`、`t`/`f` | `bool`、SQLite の 0/1 |
| `String` | TEXT | 型を指定しない（列に合わせて推論） | 文字列型、`uuid`、`json` など |
| `Array[Int]` | BLOB | `bytea`、`\x` 16 進 | `bytea`、BLOB |
| `time.Timestamp` | TEXT `2024-01-02T03:04:05.678Z` | `timestamptz`、RFC 3339 UTC | `timestamptz`/`timestamp`（UTC として扱う）、ISO 8601 文字列、SQLite の整数（エポックミリ秒） |
| `Option[T]` の `None` | NULL | NULL | NULL |

`Timestamp` はミリ秒精度で、マイクロ秒以下は切り捨てる（負の時刻も床関数）。`infinity` は誤りにする。

## 共通トレイト

ランタイム内部の `Driver` と `Session`（[db.rs](../crates/shiki-interpreter/src/host/db.rs)）で各ドライバーを抽象化する。

- `Driver::open(ctrl, transaction)` はセッションを開く。`transaction` なら開始済みのトランザクションを持つ。`Driver::once(ctrl, sql, params, kind)` はトランザクション外の 1 文を実行する。`statements()` と `limits()` はポリシーの内容を返す。
- `Session::run(ctrl, sql, params, kind, limits)` は承認済みの 1 文を実行し、列名と `Cell`（NULL、整数、実数、真偽、文字列、バイト列、時刻、未型付きテキスト）の行を返す。`finish(ctrl, commit)` が確定か取り消しを行う。未完了のまま破棄したセッションはロールバックする。
- 型への変換（`decode`）と上限の検査は全ドライバーで共有する。ドライバーが返す誤りは次の安定した接頭辞を持つ: `permission denied:`、`connect:`、`tls:`、`auth:`、`query:`、`constraint:`、`conflict:`、`decode:`、`limit:`、`timeout`、`transaction:`、`protocol:`。サーバーやドライバーの本文（値やスキーマ名を含み得る）は返さず、PostgreSQL では `SQLSTATE` の 5 文字だけを含める（例 `constraint: SQLSTATE 23505`）。

`std.db` の `DbError` はこれを `Denied`、`Connection`、`Auth`、`Query`、`Constraint`、`Conflict`、`Decode`、`Limit`、`Timeout`、`Transaction`、`Protocol` に分類する。`db.classify(message)`、`db.check(result)`、`db.sqlstate(message)`、`db.retryable(error)`（`Conflict`・`Timeout`・`Connection`）、`db.describe(error)`、行の取り出し `db.optional`・`db.single` を提供する。

## SQLite ドライバー

ADR 0055 と同じ強化を行う。既存の通常ファイルだけを URI 解釈・自動作成・末尾のシンボリックリンク追跡なしで開き、`DEFENSIVE`、`TRUSTED_SCHEMA` 無効、外部キー有効、長さと添付数の上限を設定する。許可フックで主データベースのテーブル読み書きと集計関数だけを許し、トランザクション制御はランタイムの `BEGIN IMMEDIATE`（`read_only` では読み取り専用で開き `BEGIN DEFERRED`）・`COMMIT`・`ROLLBACK` に限る。位置パラメータ（`?`、`?1`）の数を文と照合する。トランザクション外の `Db.query` と `Db.execute` は、[ADR 0413](0413-sqlite-connection-pool-and-caches.md) の規則で待機接続と準備済みの文を再利用する。呼び出しごとに 10 秒以内の期限を付け、トランザクションが複数の呼び出しにまたがっても各呼び出しの期限と中止で割り込む。制約違反は `constraint:`、ロック待ちは `conflict:` とする。

## PostgreSQL ドライバー

[postgres.rs](../crates/shiki-interpreter/src/host/db/postgres.rs) はフロントエンド／バックエンドプロトコル 3.0 を既存の Tokio と rustls で実装する。

1. **接続と TLS**: 許可した数値アドレスにだけ接続する。`tls` があれば `SSLRequest` を送り、1 バイトだけ読んで `S` 以外なら `tls:` で失敗する（平文へ降格しない。応答前の余分なデータを TLS に持ち込まない）。証明書は `tls.name` の DNS 名と、`ca_der` の CA（省略時は Web PKI）で検証する。`tls` を省略できるのはループバックのアドレスだけで、それ以外は `Policy::load` が拒否する。
2. **起動パラメータ**: `user`、`database`、`application_name=shiki`、`client_encoding=UTF8`、`DateStyle=ISO, YMD`、`TimeZone=UTC`、`extra_float_digits=3`、`bytea_output=hex`、`read_only` なら `default_transaction_read_only=on`。サーバーが UTF-8・ISO 日付・整数時刻以外を報告したら、また `read_only` なのに `default_transaction_read_only` を `on` 以外と報告したら接続を拒否する。
3. **認証**: ポリシーの `auth`（既定 `["scram-sha-256"]`）に挙げた方式だけを受け入れる。認証は一方向の状態機械で、各段階を 1 回ずつしか進めない（`Start` → 平文・MD5 の送信、または SASL → `SASLContinue` → `SASLFinal`）。順序外・重複した要求は `Err(auth: authentication messages out of order)`、通知を含め 16 通を超えたら打ち切る。**`AuthenticationOk` は、許可した方式の交換が完了した後（SCRAM ではサーバー署名の照合後）にだけ受け入れる。** 交換なしの `AuthenticationOk` は `auth` に `"trust"` があるときだけ受け入れ、`"trust"` はループバックのアドレスかつ `password_env`／`password_file` なしの許可に限る（`Policy::load` が検査する）。パスワードを設定した許可に対して認証を省くサーバーは `Err(auth: the server skipped the authentication the policy requires)` とする。
   - SCRAM-SHA-256（RFC 5802、RFC 7677）。チャネルバインディングなし（`n,,`）、18 バイトの OS 乱数ノンス。サーバーのノンスがクライアントのノンスを延長していること、反復回数が 4,096（RFC 7677 §4 の下限）〜1,000,000 であることを検査し、**サーバー署名 `v=` を定数時間で照合する**。署名を受け取る前の `AuthenticationOk` は拒否する。PBKDF2 は共有ランタイムのワーカーを塞がないよう `spawn_blocking` で計算し、期限や中止はその完了を待たずに返る。HMAC-SHA-256 と PBKDF2 は既存の `sha2` で実装し、RFC 4231・RFC 7914・RFC 7677 の試験値で確かめる。鍵・署名・証明などの中間値はゼロ化する。
   - `md5`（RFC 1321 を内部実装）。
   - `password`（平文）。TLS またはループバックの場合だけ。
   - `trust`（認証の交換なし）。ループバックかつパスワードを設定しない許可だけ。
   - パスワードは `password_file`（ポリシーからの相対パス、末尾の改行 1 個を除く）か `password_env` の一方から接続時に読み、1,024 バイト以下・制御文字なしを要求し、使用後にゼロ化する。サーバーが求めない限り読まない。Kerberos、GSSAPI、SSPI は拒否する。
4. **拡張問い合わせ**: 1 回目の往復で `Parse`（無名文、非テキスト値の型 OID を指定）、`Describe`（文）、`Flush` を送り、`ParameterDescription` の個数と `RowDescription`／`NoData` を呼び出しと照合する。一致しなければ `Sync` で破棄し、文は実行しない。2 回目に `Bind`（テキスト形式）、`Execute`（行を返す文は最大 `row_limit + 1` 行）、`Sync` を送る。`PortalSuspended` は `limit:` にする。負の列数、`-1` 未満の値の長さは `protocol:` とし、途中で切れた接続は `connect:` とする。`CommandComplete` のタグが `SELECT`、`INSERT`、`UPDATE`、`DELETE`、`MERGE` 以外なら接続を破棄する。拡張問い合わせは 1 つの文しか受け付けないため、`;` で連結した文も実行できない。
5. **トランザクション**: ランタイムが単純問い合わせで `BEGIN`（`read_only` では `BEGIN READ ONLY`）、`COMMIT`、`ROLLBACK` を発行する。失敗したトランザクションの `COMMIT` がサーバーから `ROLLBACK` を返した場合は `Err(transaction: rolled back by the server)`。各応答後の `ReadyForQuery` の状態（I/T/E）を期待と照合する。
6. **接続プール**: データベースごとに最大 `max_connections`（既定 4、最大 64）。待ちは期限で打ち切る。空き接続は `idle_timeout_ms`（既定 60 秒）まで保持し、再利用の前に `Sync` を送って `ReadyForQuery`（idle）を確かめる。切断されていれば破棄して新しく接続する。要求の途中で期限切れ・中止・プロトコル誤りがあった接続、トランザクション中のまま返された接続は再利用せず閉じる（サーバーがロールバックする）。応答を読み残した接続にはそれ以上何も送らない。`ROLLBACK` も送らずに閉じ（古い `ReadyForQuery` を新しい要求の応答と取り違えないため）、`commit` は `Err(connect: connection lost; the transaction was not committed)` とする。各ハンドルは 1 接続を占有するため、同じデータベースのトランザクションを保持したまま上限を超える接続を待つと期限で失敗する。
7. **上限**: バックエンドの 1 メッセージは 1 MiB まで。結果は `row_limit` 行と `result_limit` バイトまで。超過後の行は保持せず、`ReadyForQuery` まで読み捨てて接続を再利用可能に保つ。

接続は長寿命の Tokio ランタイム（2 ワーカー）に属し、ホスト呼び出しはそこで `block_on` する。期限切れで問い合わせを中断した場合はサーバーに `CancelRequest` を送らず、接続を閉じる。

## テスト用のメモリ内ハンドラー

[ADR 0060](0060-host-effects.md) のホスト操作の代替に `Db.handle` を加える。

```shiki
import std.db

fn fake(op: String, database: String, statement: String, params: Array[Option[String]]) -> Result[(Int, Array[String], Array[Array[Option[String]]]), String] {
  if op == "query" {
    db.rows(["id", "name"], [[params[0], Some("Ada")]])
  } else {
    db.affected(1)
  }
}

struct User { id: Int, name: String }

async fn main() effects { Async, Console, Database } {
  let users: Result[Array[User], String] = await Db.handle(Db.query("app", "user", 7), fake)
  println(users)
}
```

```text title="実行結果"
Ok([User { id: 7, name: Ada }])
```

- コールバックは純粋な同期関数で、`(操作, データベース名, 文の名前, パラメータ)` を受け取り `(変更行数, 列名, 行)` を返す。操作は `query`、`execute`、`begin`、`commit`、`rollback`。トランザクション内の文も `query`・`execute` として届く。
- パラメータは PostgreSQL のテキスト形式（`t`/`f`、`\x` 16 進、RFC 3339 UTC など）で渡し、返したセルは PostgreSQL の未型付きテキストと同じ規則で宣言した行の型に変換する。つまり型付きの変換、上限、`decode:` の誤りを本物のサーバーなしで試験できる。
- `Db.begin` の結果は模擬トランザクションのハンドルになる。`Db.handle` の外で使うと `Err(transaction: mock transaction outside Db.handle)`。
- **`Db.handle` の内側では本物のドライバーに届く操作はない。** `Db.handle` は `Database` 効果を除くため、外から渡された本物の `DbTransaction` を `Db.query_in`・`Db.execute_in`・`Db.commit`・`Db.rollback` に使うと、ドライバーを呼ばずに `Err(transaction: a live transaction cannot be used inside Db.handle)` を返す（トランザクションはそのまま残り、所有者が終える）。これにより `Database` を宣言しない関数が本物の SQL を実行することはない。
- 直接の操作を囲む場合は `Database` 効果を除く。宣言された非同期関数を囲む場合、その関数が `Sql.*` や `EventStore.*` も使い得るため `Database` を残す。

## DuckDB への道筋

分析用のドライバーとして DuckDB を追加するときも、ポリシーの `databases` に `"driver": "duckdb"` の項目を加え、同じ `Driver`／`Session` を実装する。

- ファイルは SQLite と同じく既存の通常ファイルだけを開き、`enable_external_access=false`、`autoload_known_extensions=false`、`allow_community_extensions=false`、`lock_configuration=true` で外部ファイル・拡張・設定変更を禁止する。`read_csv`、`read_parquet`、`ATTACH`、`COPY`、`INSTALL`、`LOAD` は文の検査と設定の両方で拒否する。
- 列指向の大きな結果は既存の `Cell` と `result_limit` で受け、必要になれば `Array[Row]` の代わりに列ごとの配列を返す操作を別に設ける（`std.columnar` と同じ形）。
- `decimal`、`hugeint`、`list`、`struct` は当面 `Raw` テキストとして宣言した型で解釈する。
- 依存の追加（`duckdb` クレートと同梱ビルド）は別の ADR で、ビルド時間とバイナリの大きさを評価して判断する。この ADR の範囲には含めない。

## 互換性

- Edition 2026 の予約語、効果、組み込み型・値、メソッドは変えない（`shiki compat --against specification/edition-2026.json` が互換）。`Db` と `DbTransaction` は利用者の宣言が優先する。
- `Sql.query`、`Sql.query_params`、`Sql.transaction`、`Sql.transaction_params`、ポリシーの `database` と `sqlite`、`std.sql` は従来どおり動作する。ADR 0055 の SQLite のオープン処理は共通関数に移しただけで挙動は同じ。
- 新しい Cargo 依存はない。TLS は `tokio-rustls`、ハッシュは `sha2`、乱数は `getrandom`、時刻は `jiff` を使う。

## 検証

- [ドライバー共通・SQLite・模擬ハンドラー・型検査の試験](../crates/shiki-interpreter/tests/db.rs)
- [PostgreSQL v3 のループバック試験](../crates/shiki-interpreter/tests/postgres.rs): 実際の TCP、`SSLRequest` と TLS、SCRAM-SHA-256（サーバー側は aws-lc-rs で独立に証明を検証）・MD5・平文・`trust`・偽の署名・認証の省略・`SASLFinal` の省略・弱い反復回数・重複した `SASLContinue`、読み取り専用を無視するサーバー、応答を読み残した接続の破棄、`Parse`/`Describe`/`Bind`/`Execute`/`RowDescription`/`DataRow`/`CommandComplete`、型付きの値と NULL、確定・取り消し・ハンドルの破棄、同時実行とプールの再利用、期限、行の上限、切断された空き接続の再接続、ポリシーによる拒否。
- 単体試験: MD5（RFC 1321）、HMAC（RFC 4231）、PBKDF2（RFC 7914）、SCRAM（RFC 7677）、時刻の解析と表記、テキストセルの変換、文の承認。

```sh
cargo test --locked -p shiki-interpreter --test suite -- db:: postgres:: database::
cargo test --locked -p shiki-interpreter --lib host::db
```
