#![cfg(not(target_family = "wasm"))]
//! ADR 0102: the driver-agnostic `Db.*` operations on SQLite, the
//! `Db.handle` in-memory mock, `std.db` errors and the checker's rules.
//! The PostgreSQL driver has its own loopback tests in `postgres.rs`.
use rusqlite::Connection;
use serde_json::{Value as Json, json};
use shiki_interpreter::{Policy, check};
use shiki_syntax::load;
use std::{fs, path::Path};

const ADD: &str =
    "INSERT INTO notes(id, body, at, blob, score, done) VALUES (?1, ?2, ?3, ?4, ?5, ?6)";
const ALL: &str = "SELECT id, body, at, blob, score, done FROM notes ORDER BY id";
const ONE: &str = "SELECT id, body, at, blob, score, done FROM notes WHERE id = ?1";
const BUMP: &str = "UPDATE notes SET score = score + ?1 WHERE id = ?2";

const PRELUDE: &str = r#"
import std.db
import std.time
struct Note { id: Int, body: String, at: Option[time.Timestamp], blob: Array[Int], score: F64, done: Bool }
"#;

fn program(src: &str) -> shiki_syntax::Program {
    let source = format!("{PRELUDE}{src}");
    load(&source, |_, _| Err(std::io::ErrorKind::NotFound.into())).unwrap()
}

fn run(src: &str, policy: &Policy) -> String {
    let mut out = Vec::new();
    check(&program(src))
        .unwrap()
        .run_with(&mut out, policy)
        .unwrap();
    String::from_utf8(out).unwrap()
}

fn seed(dir: &Path) {
    Connection::open(dir.join("app.sqlite3"))
        .unwrap()
        .execute_batch(
            "CREATE TABLE notes(id INTEGER PRIMARY KEY, body TEXT NOT NULL, at TEXT,
               blob BLOB NOT NULL, score REAL NOT NULL, done INTEGER NOT NULL) STRICT;",
        )
        .unwrap();
}

fn sqlite(dir: &Path, extra: Json) -> Policy {
    let mut grant = json!({
        "driver": "sqlite",
        "path": "app.sqlite3",
        "statements": {"add": ADD, "all": ALL, "one": ONE, "bump": BUMP}
    });
    for (key, value) in extra.as_object().unwrap() {
        grant[key] = value.clone();
    }
    let path = dir.join("policy.json");
    fs::write(&path, json!({"databases": {"app": grant}}).to_string()).unwrap();
    Policy::load(path.to_str().unwrap()).unwrap()
}

fn scores(dir: &Path) -> Vec<(i64, f64)> {
    let db = Connection::open(dir.join("app.sqlite3")).unwrap();
    let mut stmt = db
        .prepare("SELECT id, score FROM notes ORDER BY id")
        .unwrap();
    stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

const SEED: &str = r#"
async fn seed() -> Result[Unit, String] effects { Async, Database } {
  let at = time.from_millis(1704164645678)?
  let none: Option[time.Timestamp] = None
  (await Db.execute("app", "add", (1, "first 東", Some(at), [0, 255], 1.5, true)))?
  (await Db.execute("app", "add", (2, "second", none, [9], 0.25, false)))?
  Ok(())
}
"#;

#[test]
fn sqlite_runs_named_statements_with_typed_values_and_transactions() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let policy = sqlite(dir.path(), json!({}));
    let src = format!(
        r#"{SEED}
async fn move(amount: F64, commit: Bool) -> Result[Int, String] effects {{ Async, Database }} {{
  let tx = (await Db.begin("app"))?
  let a = (await Db.execute_in(tx, "bump", (-amount, 1)))?
  let b = (await Db.execute_in(tx, "bump", (amount, 2)))?
  let rows: Array[Note] = (await Db.query_in(tx, "one", 2))?
  if commit {{ (await Db.commit(tx))? }} else {{ (await Db.rollback(tx))? }}
  Ok(a + b + rows.len())
}}
async fn abandon() -> Result[Int, String] effects {{ Async, Database }} {{
  let tx = (await Db.begin("app"))?
  await Db.execute_in(tx, "bump", (100.0, 1))
}}
async fn main() effects {{ Async, Console, Database }} {{
  println(await seed())
  let rows: Result[Array[Note], String] = await Db.query("app", "all", ())
  println(rows)
  println(await move(0.5, true))
  println(await move(9.0, false))
  println(await abandon())
  println(await Db.execute("app", "bump", (1.0, 99)))
  println(await seed())
}}"#
    );
    assert_eq!(
        run(&src, &policy),
        "Ok(())\n\
         Ok([Note { at: Some(Timestamp { millis: 1704164645678 }), blob: [0, 255], body: \"first 東\", done: true, id: 1, score: 1.5 }, Note { at: None, blob: [9], body: \"second\", done: false, id: 2, score: 0.25 }])\n\
         Ok(3)\nOk(3)\nOk(1)\nOk(0)\nErr(\"constraint: SQLite constraint failed\")\n"
    );
    assert_eq!(scores(dir.path()), [(1, 1.0), (2, 0.75)]);
    // Timestamps are stored as sortable ISO 8601 text in UTC.
    let at: String = Connection::open(dir.path().join("app.sqlite3"))
        .unwrap()
        .query_row("SELECT at FROM notes WHERE id = 1", [], |r| r.get(0))
        .unwrap();
    assert_eq!(at, "2024-01-02T03:04:05.678Z");
}

#[test]
fn sqlite_checks_kinds_failures_limits_and_read_only_grants() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let policy = sqlite(dir.path(), json!({"row_limit": 1}));
    let src = format!(
        r#"{SEED}
struct Wrong {{ id: Int, body: Int, at: Option[time.Timestamp], blob: Array[Int], score: F64, done: Bool }}
async fn failing() -> Result[Unit, String] effects {{ Async, Console, Database }} {{
  let tx = (await Db.begin("app"))?
  println(await Db.execute_in(tx, "bump", (1.0, 1)))
  let none: Option[time.Timestamp] = None
  println(await Db.execute_in(tx, "add", (1, "dup", none, [1], 0.0, true)))
  println(await Db.execute_in(tx, "bump", (1.0, 1)))
  println(await Db.commit(tx))
  println(await Db.rollback(tx))
  Ok(())
}}
async fn main() effects {{ Async, Console, Database }} {{
  println(await seed())
  let all: Result[Array[Note], String] = await Db.query("app", "all", ())
  println(all)
  let as_rows: Result[Array[Note], String] = await Db.query("app", "bump", (1.0, 1))
  println(as_rows)
  println(await Db.execute("app", "one", 1))
  println(await Db.execute("app", "bump", 1.0))
  let wrong: Result[Array[Wrong], String] = await Db.query("app", "one", 1)
  println(wrong)
  println(await failing())
  println(db.describe(db.classify("permission denied: Db.query")))
  println(db.check(await Db.execute("nowhere", "bump", (1.0, 1))).is_err())
  println(await Db.execute("app", "BEGIN", ()))
}}"#
    );
    assert_eq!(
        run(&src, &policy),
        "Ok(())\nErr(\"limit: more than 1 rows\")\n\
         Err(\"query: statement returns no rows; use Db.execute\")\n\
         Err(\"query: statement returns rows; use Db.query\")\n\
         Err(\"query: expected positional parameters matching the statement\")\n\
         Err(\"decode: column body: invalid SQL column type or value\")\n\
         Ok(1)\nErr(\"constraint: SQLite constraint failed\")\n\
         Err(\"transaction: aborted by an earlier error\")\nErr(\"transaction: aborted by an earlier error\")\n\
         Err(\"transaction: aborted by an earlier error\")\nOk(())\n\
         denied: permission denied: Db.query\ntrue\nErr(\"permission denied: Db.execute\")\n"
    );
    assert_eq!(scores(dir.path()), [(1, 1.5), (2, 0.25)]);
    // A read-only grant opens the file read-only: writes fail, reads work.
    let reader = sqlite(dir.path(), json!({"read_only": true}));
    let src = r#"
async fn main() effects { Async, Console, Database } {
  println(await Db.execute("app", "bump", (1.0, 1)))
  let one: Result[Array[Note], String] = await Db.query("app", "one", 2)
  println(one.is_ok())
}"#;
    assert_eq!(
        run(src, &reader),
        "Err(\"query: invalid or disallowed statement\")\ntrue\n"
    );
    // Transaction control and pragmas are not data statements.
    let path = dir.path().join("policy.json");
    for sql in [
        "COMMIT",
        "PRAGMA user_version",
        "ATTACH 'x' AS y",
        "  -- x\nVACUUM",
    ] {
        let grant = json!({"databases": {"app": {"driver": "sqlite", "path": "app.sqlite3", "statements": {"x": sql}}}});
        fs::write(&path, grant.to_string()).unwrap();
        assert!(Policy::load(path.to_str().unwrap()).is_err(), "{sql}");
    }
}

#[test]
fn the_legacy_sql_grants_are_separate_from_databases() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let policy = sqlite(dir.path(), json!({}));
    let src = r#"
struct Id { id: Int }
async fn main() effects { Async, Console, Database } {
  println(await Sql.query_int("SELECT 1", []))
  let rows: Result[Array[Id], String] = await Sql.transaction("all", [[]])
  println(rows)
}"#;
    assert_eq!(
        run(src, &policy),
        "Err(\"permission denied: Sql.query_int\")\nErr(\"permission denied: Sql.transaction\")\n"
    );
    let denied = r#"
async fn main() effects { Async, Console, Database } {
  println(await Db.execute("app", "bump", (1.0, 1)))
}"#;
    let legacy = serde_json::from_value(json!({"sqlite": true})).unwrap();
    assert_eq!(
        run(denied, &legacy),
        "Err(\"permission denied: Db.execute\")\n"
    );
    assert_eq!(
        run(denied, &Policy::default()),
        "Err(\"permission denied: Db.execute\")\n"
    );
}

const FAKE: &str = r#"
fn fake(op: String, database: String, statement: String, params: Array[Option[String]]) -> Result[(Int, Array[String], Array[Array[Option[String]]]), String] {
  if database != "ledger" {
    Err("permission denied: Db." + op)
  } else if op == "query" && statement == "one" {
    db.rows(["id", "body", "at", "blob", "score", "done"],
      [[params[0], Some("from mock"), Some("2024-01-02 03:04:05.678+00"), Some("\\x00ff"), Some("2.5"), Some("t")]])
  } else if op == "query" && statement == "bad" {
    db.rows(["id", "body", "at", "blob", "score", "done"], [[Some("x"), None, None, Some("\\x"), Some("1"), Some("f")]])
  } else if op == "execute" && statement == "echo" {
    // Report how the runtime encoded each parameter.
    let mut n = 0
    for p in params {
      match p {
        Some(text) => {
          if text == "t" || text == "-7" || text == "\\x01ff" || text == "1970-01-01T00:00:01.500Z" || text == "0.1" || text == "a'b" {
            n = n + 1
          }
        }
        None => {
          n = n + 100
        }
      }
    }
    db.affected(n)
  } else if op == "execute" && statement == "conflict" {
    Err("conflict: SQLSTATE 40001")
  } else if op == "execute" || op == "begin" || op == "commit" || op == "rollback" {
    db.affected(1)
  } else {
    Err("query: unknown statement")
  }
}
"#;

#[test]
fn db_handle_answers_every_operation_in_memory_with_typed_decoding() {
    let src = format!(
        r#"{FAKE}
async fn work() -> Result[Unit, String] effects {{ Async, Console, Database }} {{
  let rows: Array[Note] = (await Db.query("ledger", "one", 7))?
  println(rows)
  let bad: Result[Array[Note], String] = await Db.query("ledger", "bad", ())
  println(bad)
  let at = time.from_millis(1500)?
  let none: Option[String] = None
  println(await Db.execute("ledger", "echo", (true, -7, [1, 255], at, 0.1, "a'b", none)))
  let tx = (await Db.begin("ledger"))?
  println(await Db.execute_in(tx, "anything", ()))
  let in_tx: Array[Note] = (await Db.query_in(tx, "one", 8))?
  println(in_tx.len())
  (await Db.commit(tx))?
  println(await Db.commit(tx))
  let retry = await Db.execute("ledger", "conflict", ())
  println(retry)
  match retry {{
    Err(message) => println(db.retryable(db.classify(message))),
    Ok(_) => println("unexpected"),
  }}
  let failed = (await Db.begin("ledger"))?
  let missing: Result[Array[Note], String] = await Db.query_in(failed, "missing", ())
  println(missing.is_err())
  println(await Db.execute_in(failed, "anything", ()))
  println(await Db.execute("elsewhere", "anything", ()))
  Ok(())
}}
async fn leak() -> Result[DbTransaction, String] effects {{ Async, Database }} {{
  await Db.begin("ledger")
}}
async fn main() effects {{ Async, Console, Database }} {{
  println(await Db.handle(work(), fake))
  // A mock handle never reaches a real driver.
  let tx = await Db.handle(leak(), fake)
  match tx {{
    Ok(handle) => println(await Db.commit(handle)),
    Err(message) => println(message),
  }}
}}"#
    );
    assert_eq!(
        run(&src, &Policy::default()),
        "[Note { at: Some(Timestamp { millis: 1704164645678 }), blob: [0, 255], body: \"from mock\", done: true, id: 7, score: 2.5 }]\n\
         Err(\"decode: column body: unexpected NULL\")\n\
         Ok(106)\nOk(1)\n1\nErr(\"transaction: already finished\")\n\
         Err(\"conflict: SQLSTATE 40001\")\ntrue\ntrue\n\
         Err(\"transaction: aborted by an earlier error\")\n\
         Err(\"permission denied: Db.execute\")\nOk(())\n\
         Err(\"transaction: mock transaction outside Db.handle\")\n"
    );
}

#[test]
fn db_handle_never_runs_a_live_transaction_without_the_database_effect() {
    // `Db.handle` discharges `Database`; a real handle passed into it must
    // not reach its driver from code that never declared the effect.
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let policy = sqlite(dir.path(), json!({}));
    let src = format!(
        r#"{FAKE}{SEED}
async fn sneak(tx: DbTransaction) -> Result[Int, String] effects {{ Async }} {{
  let bumped = await Db.handle(Db.execute_in(tx, "bump", (100.0, 1)), fake)
  let done = await Db.handle(Db.commit(tx), fake)
  match done {{
    Ok(_) => Ok(-1),
    Err(_) => bumped,
  }}
}}
async fn main() effects {{ Async, Console, Database }} {{
  println(await seed())
  match await Db.begin("app") {{
    Ok(tx) => {{
      println(await sneak(tx))
      println(await Db.rollback(tx))
    }}
    Err(message) => println(message),
  }}
}}"#
    );
    let refused = "Err(\"transaction: a live transaction cannot be used inside Db.handle\")";
    assert_eq!(run(&src, &policy), format!("Ok(())\n{refused}\nOk(())\n"));
    assert_eq!(scores(dir.path()), [(1, 1.5), (2, 0.25)]);
}

#[test]
fn the_checker_types_parameters_rows_handlers_and_effects() {
    let ok = |body: &str| {
        let src = format!("{FAKE}\n{body}");
        check(&program(&src)).map(|_| ()).map_err(|e| e.code)
    };
    for good in [
        r#"async fn f() -> Result[Array[Note], String] effects { Async, Database } { await Db.query("a", "b", ()) }"#,
        r#"async fn f() -> Result[Int, String] effects { Async, Database } { await Db.execute("a", "b", (1, 2.0, true, "s", [1], Some(3))) }"#,
        r#"async fn f(t: time.Timestamp) -> Result[Int, String] effects { Async, Database } { await Db.execute("a", "b", Some(t)) }"#,
        r#"async fn f(tx: DbTransaction) -> Result[Unit, String] effects { Async, Database } { await Db.commit(tx) }"#,
        r#"async fn f() -> Result[Int, String] effects { Async, Database } { await Db.execute("a", "b", 1) }
           async fn g() -> Result[Int, String] effects { Async, Database } { await Db.handle(f(), fake) }"#,
        // A direct operation under Db.handle needs no Database effect.
        r#"async fn g() -> Result[Int, String] effects { Async } { await Db.handle(Db.execute("a", "b", 1), fake) }"#,
    ] {
        assert_eq!(ok(good), Ok(()), "{good}");
    }
    for (bad, code) in [
        (
            r#"async fn f() -> Result[Array[Note], String] effects { Async } { await Db.query("a", "b", ()) }"#,
            "SHK-E001",
        ),
        (
            r#"async fn f() -> Result[Array[Int], String] effects { Async, Database } { await Db.query("a", "b", ()) }"#,
            "SHK-T011",
        ),
        (
            r#"struct Nested { n: Note }
               async fn f() -> Result[Array[Nested], String] effects { Async, Database } { await Db.query("a", "b", ()) }"#,
            "SHK-T011",
        ),
        (
            r#"async fn f() -> Result[Int, String] effects { Async, Database } { await Db.execute("a", "b", [1.0]) }"#,
            "SHK-T011",
        ),
        (
            r#"async fn f() -> Result[Int, String] effects { Async, Database } { await Db.execute("a", "b", ((1, 2), 3)) }"#,
            "SHK-T011",
        ),
        (
            r#"async fn f(tx: DbTransaction) -> Result[Int, String] effects { Async, Database } { await Db.execute(tx, "b", 1) }"#,
            "SHK-T001",
        ),
        (
            r#"fn wrong(op: String) -> Result[(Int, Array[String], Array[Array[Option[String]]]), String] { db.affected(0) }
               async fn g() -> Result[Int, String] effects { Async } { await Db.handle(Db.execute("a", "b", 1), wrong) }"#,
            "SHK-T001",
        ),
    ] {
        assert_eq!(ok(bad), Err(code), "{bad}");
    }
    // `Db` outside these operations stays an ordinary name.
    let user = load(
        r#"struct Db { n: Int }
fn main() effects { Console } {
  let d = Db { n: 1 }
  println(d.n)
}"#,
        |_, _| Err(std::io::ErrorKind::NotFound.into()),
    )
    .unwrap();
    let mut out = Vec::new();
    check(&user).unwrap().run(&mut out).unwrap();
    assert_eq!(out, b"1\n");
}

/// `shiki check --policy` (ADR 0210): literal database and statement
/// names, parameter counts and, against an existing SQLite file, the
/// result columns and whether a statement returns rows.
#[test]
fn check_databases_matches_calls_to_the_policy() {
    let dir = tempfile::tempdir().unwrap();
    let policy = sqlite(dir.path(), json!({}));
    let error = |body: &str, policy: &Policy| {
        let program = program(body);
        let checked = check(&program).unwrap();
        policy
            .check_databases(&checked)
            .err()
            .map(|d| (d.code.to_string(), d.message))
    };
    let ok = r#"
async fn main() -> Result[Unit, String] effects { Async, Database } {
  let notes: Array[Note] = (await Db.query("app", "one", 1))?
  let all: Array[Note] = (await Db.query("app", "all", ()))?
  let n = (await Db.execute("app", "bump", (0.5, 1)))?
  let tx = (await Db.begin("app"))?
  let n = (await Db.execute_in(tx, "bump", (0.5, 2)))?
  (await Db.commit(tx))?
  Ok(())
}
"#;
    // Without the file only names and parameter counts are checked.
    assert_eq!(error(ok, &policy), None);
    let cases = [
        (
            r#"(await Db.query("ap", "one", 1))?"#,
            "database 'ap' is not in the policy (it names app)",
        ),
        (
            r#"(await Db.query("app", "list", 1))?"#,
            "statement 'list' is not approved for database 'app' (it approves add, all, bump, one)",
        ),
        (
            r#"(await Db.query("app", "one", (1, 2)))?"#,
            "statement 'one' of database 'app' takes 1 parameter, but the call passes 2",
        ),
        (
            r#"(await Db.query_in(tx, "gone", 1))?"#,
            "statement 'gone' is not approved for any database in the policy",
        ),
    ];
    for (call, message) in cases {
        let body = format!(
            "async fn main() -> Result[Unit, String] effects {{ Async, Database }} {{\n  let tx = (await Db.begin(\"app\"))?\n  let rows: Array[Note] = {call}\n  Ok(())\n}}\n"
        );
        assert_eq!(
            error(&body, &policy),
            Some(("SHK-I006".to_string(), message.to_string())),
            "{call}"
        );
    }
    // Calls that Db.handle answers are not checked.
    let mocked = r#"
fn fake(op: String, database: String, statement: String, params: Array[Option[String]]) -> Result[(Int, Array[String], Array[Array[Option[String]]]), String] {
  db.affected(1)
}
async fn main() effects { Async, Console, Database } {
  let rows: Result[Array[Note], String] = await Db.handle(Db.query("other", "x", 7), fake)
  println(rows)
}
"#;
    assert_eq!(error(mocked, &policy), None);
    // Against the file: columns and rows.
    seed(dir.path());
    assert_eq!(error(ok, &policy), None);
    let short = r#"
struct Brief { id: Int, body: String }
async fn main() -> Result[Unit, String] effects { Async, Database } {
  let rows: Array[Brief] = (await Db.query("app", "one", 1))?
  Ok(())
}
"#;
    assert_eq!(
        error(short, &policy).unwrap().1,
        "column 'at' of statement 'one' is not a field of Brief"
    );
    let wide = r#"
struct Wide { id: Int, body: String, at: Option[time.Timestamp], blob: Array[Int], score: F64, done: Bool, extra: Int }
async fn main() -> Result[Unit, String] effects { Async, Database } {
  let rows: Array[Wide] = (await Db.query("app", "all", ()))?
  Ok(())
}
"#;
    assert_eq!(
        error(wide, &policy).unwrap().1,
        "field 'extra' of Wide has no column in statement 'all'"
    );
    let kind = r#"
async fn main() -> Result[Unit, String] effects { Async, Database } {
  let n = (await Db.execute("app", "all", ()))?
  Ok(())
}
"#;
    assert_eq!(
        error(kind, &policy).unwrap().1,
        "statement 'all' returns rows; use Db.query"
    );
    let broken = sqlite(
        dir.path(),
        json!({"statements": {"bad": "SELECT ghost FROM missing"}}),
    );
    let call = r#"
async fn main() -> Result[Unit, String] effects { Async, Database } {
  let rows: Array[Note] = (await Db.query("app", "bad", ()))?
  Ok(())
}
"#;
    let message = error(call, &broken).unwrap().1;
    assert!(
        message.starts_with(
            "statement 'bad' of database 'app' does not prepare: no such table: missing"
        ),
        "{message}"
    );
}

/// ADR 0474: only what `main` may call counts, and doubt counts as a call.
#[test]
fn check_databases_follows_the_calls_of_main() {
    let dir = tempfile::tempdir().unwrap();
    let policy = sqlite(dir.path(), json!({}));
    let errors = |body: &str| {
        let program = program(body);
        let checked = check(&program).unwrap_or_else(|d| panic!("{d:?}\n{body}"));
        let found = policy.check_databases_all(&checked);
        found.into_iter().map(|d| d.message).collect::<Vec<_>>()
    };
    let missing = |name: &str| {
        format!(
            "statement '{name}' is not approved for database 'app' (it approves add, all, bump, one)"
        )
    };
    let library = r#"
type Outcome = Result[Int, String]
async fn unused() -> Outcome effects { Async, Database } { await Db.execute("app", "unused", ()) }
async fn also_unused() -> Outcome effects { Async, Database } { await unused() }
async fn deep() -> Outcome effects { Async, Database } { await Db.execute("app", "deep", ()) }
async fn helper() -> Outcome effects { Async, Database } { await deep() }
struct Store { id: Int }
impl Store {
  async fn save(self: Self) -> Outcome effects { Async, Database } { await Db.execute("app", "save", self.id) }
  async fn drop_all(self: Self) -> Outcome effects { Async, Database } { await Db.execute("app", "drop_all", ()) }
  async fn open() -> Outcome effects { Async, Database } { await Db.execute("app", "open", ()) }
}
trait Sink {
  async fn put(self: Self) -> Outcome effects { Async, Database }
  async fn twice(self: Self) -> Outcome effects { Async, Database } { await Db.execute("app", "twice", ()) }
}
impl Sink for Store {
  async fn put(self: Self) -> Outcome effects { Async, Database } { await Db.execute("app", "put", ()) }
}
async fn generic[T: Sink](x: T) -> Outcome effects { Async, Database } { await x.put() }
async fn apply(f: async fn() -> Outcome effects { Async, Database }) -> Outcome effects { Async, Database } { await f() }
"#;
    // The main program, and the statements that it may run.
    let cases: [(&str, &[&str]); 9] = [
        ("Ok(0)", &[]),
        ("await helper()", &["deep"]),
        ("await Store { id: 1 }.save()", &["save"]),
        ("await Store.open()", &["open"]),
        ("await generic(Store { id: 1 })", &["put"]),
        ("await Store { id: 1 }.twice()", &["twice"]),
        ("await apply(deep)", &["deep"]),
        (
            "await apply(async fn() -> Outcome effects { Async, Database } { await helper() })",
            &["deep"],
        ),
        (
            "if 1 > 2 { await deep() } else { await also_unused() }",
            &["unused", "deep"],
        ),
    ];
    for (body, expected) in cases {
        let source = format!(
            "{library}async fn main() -> Outcome effects {{ Async, Database }} {{ {body} }}\n"
        );
        let expected: Vec<_> = expected.iter().map(|name| missing(name)).collect();
        assert_eq!(errors(&source), expected, "{body}");
    }
    // A library has no main: its author checks all of it, as before.
    assert_eq!(errors(library).len(), 7);
}

/// A free function never hides a method of the same name (#1165).
#[test]
fn check_databases_follows_methods_that_share_a_name_with_a_function() {
    let dir = tempfile::tempdir().unwrap();
    let policy = sqlite(dir.path(), json!({}));
    let library = r#"
type Outcome = Result[Int, String]
fn save() -> Int { 1 }
fn put() -> Int { 1 }
fn twice() -> Int { 1 }
fn open() -> Int { 1 }
fn work() -> Int { 1 }
struct Store { id: Int }
impl Store {
  async fn save(self: Self) -> Outcome effects { Async, Database } { await Db.execute("app", "save", ()) }
  async fn main(self: Self) -> Outcome effects { Async, Database } { await Db.execute("app", "method_main", ()) }
  async fn open() -> Outcome effects { Async, Database } { await Db.execute("app", "open", ()) }
}
trait Sink {
  async fn put(self: Self) -> Outcome effects { Async, Database }
  async fn twice(self: Self) -> Outcome effects { Async, Database } { await Db.execute("app", "twice", ()) }
}
impl Sink for Store {
  async fn put(self: Self) -> Outcome effects { Async, Database } { await Db.execute("app", "put", ()) }
}
impl Sink for Int {
  async fn put(self: Self) -> Outcome effects { Async, Database } { await Db.execute("app", "put_int", ()) }
}
trait First { async fn work(self: Self) -> Outcome effects { Async, Database } }
trait Second { async fn work(self: Self) -> Outcome effects { Async, Database } }
impl First for Store {
  async fn work(self: Self) -> Outcome effects { Async, Database } { await Db.execute("app", "first", ()) }
}
impl Second for Store {
  async fn work(self: Self) -> Outcome effects { Async, Database } { await Db.execute("app", "second", ()) }
}
async fn generic[T: Sink](x: T) -> Outcome effects { Async, Database } { await x.put() }
async fn generic_default[T: Sink](x: T) -> Outcome effects { Async, Database } { await x.twice() }
async fn dynamic(x: dyn Sink) -> Outcome effects { Async, Database } { await x.put() }
async fn dynamic_default(x: dyn Sink) -> Outcome effects { Async, Database } { await x.twice() }
async fn second[T: Second](x: T) -> Outcome effects { Async, Database } { await x.work() }
"#;
    let cases: [(&str, &[&str]); 11] = [
        ("await Store { id: 1 }.save()", &["save"]),
        ("await Store { id: 1 }.main()", &["method_main"]),
        ("await Store.open()", &["open"]),
        ("await generic(Store { id: 1 })", &["put", "put_int"]),
        ("await 1.put()", &["put", "put_int"]),
        ("await generic_default(Store { id: 1 })", &["twice"]),
        ("await dynamic(Store { id: 1 })", &["put", "put_int"]),
        ("await dynamic_default(Store { id: 1 })", &["twice"]),
        ("await Store { id: 1 }.twice()", &["twice"]),
        // Either trait, as either type above: only the name decides.
        ("await second(Store { id: 1 })", &["first", "second"]),
        // The functions themselves reach none of the methods.
        ("Ok(save() + put() + twice() + open() + work())", &[]),
    ];
    for (body, expected) in cases {
        let source = format!(
            "{library}async fn main() -> Outcome effects {{ Async, Database }} {{ {body} }}\n"
        );
        let expected: Vec<_> = expected
            .iter()
            .map(|name| format!("statement '{name}' is not approved for database 'app' (it approves add, all, bump, one)"))
            .collect();
        // The names of a file with imports carry its module, and those of a
        // single file are bare.
        let single = load(&source, |_, _| Err(std::io::ErrorKind::NotFound.into())).unwrap();
        for program in [single, program(&source)] {
            let checked = check(&program).unwrap_or_else(|d| panic!("{d:?}\n{body}"));
            let found = policy.check_databases_all(&checked).into_iter();
            let found: Vec<_> = found.map(|d| d.message).collect();
            assert_eq!(found, expected, "{body}");
        }
    }
}

#[test]
fn a_policy_takes_the_statements_of_the_libraries_it_names() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("policy.json");
    let load = |grant: Json| {
        fs::write(&path, json!({"databases": {"app": grant}}).to_string()).unwrap();
        let mut library = |name: &str, driver: &str| match (name, driver) {
            ("notes", "sqlite") => Ok([("one", ONE), ("all", ALL)]
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .into()),
            ("copy", "sqlite") => Ok([("one".to_owned(), ONE.to_owned())].into()),
            ("schema", "sqlite") => {
                Ok([("make".to_owned(), "CREATE TABLE t(n)".to_owned())].into())
            }
            _ => Err(format!("no {driver} statements in '{name}'")),
        };
        let bytes = fs::read(&path).unwrap();
        Policy::parse_with(path.to_str().unwrap(), &bytes, &mut library)
    };
    let grant = |own: Json, from: Json| json!({"driver": "sqlite", "path": "app.sqlite3", "statements": own, "statements_from": from});
    let policy = load(grant(json!({"bump": BUMP}), json!(["notes"]))).unwrap();
    let approved: Vec<_> = policy
        .database_statements()
        .map(|(db, s)| {
            (
                db.to_owned(),
                s.keys().cloned().collect::<Vec<_>>().join(" "),
            )
        })
        .collect();
    assert_eq!(approved, [("app".to_owned(), "all bump one".to_owned())]);
    // The evaluator runs what the library brought and nothing else.
    seed(dir.path());
    let source = r#"
async fn main() -> Result[Unit, String] effects { Async, Console, Database } {
  let notes: Array[Note] = (await Db.query("app", "all", ()))?
  println(notes.len())
  println((await Db.execute("app", "add", ())).is_err())
  Ok(())
}
"#;
    assert_eq!(run(source, &policy), "0\ntrue\n");

    for (own, from, message) in [
        (
            json!({"one": ONE}),
            json!(["notes"]),
            "database 'app': statement 'one' of library 'notes' has the name of a statement of the policy itself",
        ),
        (
            json!({}),
            json!(["notes", "copy"]),
            "database 'app': statement 'one' of library 'copy' has the name of a statement of library 'notes'",
        ),
        (
            json!({}),
            json!(["notes", "notes"]),
            "database 'app': statements_from names 'notes' twice",
        ),
        (
            json!({}),
            json!(["other"]),
            "database 'app': no sqlite statements in 'other'",
        ),
        (
            json!({}),
            json!(["schema"]),
            "invalid statement in the database policy",
        ),
    ] {
        assert_eq!(load(grant(own, from)).err().as_deref(), Some(message));
    }
    // Without the packages at hand, such a policy approves nothing.
    load(grant(json!({}), json!(["notes"]))).unwrap();
    let error = Policy::load(path.to_str().unwrap()).err().unwrap();
    assert!(error.contains("'shiki policy bundle'"), "{error}");
}

/// The average time of 1,000 lookups by primary key, with `tables` more
/// tables and their indexes in the file (#1104).
fn lookup(tables: usize, transaction: bool) -> std::time::Duration {
    const COUNT: u32 = 1000;
    let dir = tempfile::tempdir().unwrap();
    let mut schema = String::from(
        "CREATE TABLE notes(id INTEGER PRIMARY KEY, body TEXT NOT NULL);
         WITH RECURSIVE a(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM a WHERE n<1000)
         INSERT INTO notes SELECT n, 'note ' || n FROM a;",
    );
    for i in 0..tables {
        schema += &format!(
            "CREATE TABLE extra{i}(id INTEGER PRIMARY KEY, a TEXT NOT NULL, b REAL, c INTEGER);
             CREATE INDEX extra{i}_a ON extra{i}(a, c);"
        );
    }
    Connection::open(dir.path().join("app.sqlite3"))
        .unwrap()
        .execute_batch(&schema)
        .unwrap();
    let one = "SELECT id, body FROM notes WHERE id = ?1";
    let policy = sqlite(dir.path(), json!({"statements": {"one": one}}));
    let (begin, call, end) = if transaction {
        (
            r#"let tx = (await Db.begin("app"))?"#,
            r#"Db.query_in(tx, "one", i)"#,
            "(await Db.commit(tx))?",
        )
    } else {
        ("", r#"Db.query("app", "one", i)"#, "")
    };
    let source = program(&format!(
        r#"
struct Row {{ id: Int, body: String }}
async fn sum() -> Result[Int, String] effects {{ Async, Database }} {{
  let mut total = 0
  let mut i = 0
  {begin}
  while i < {COUNT} {{
    i = i + 1
    let rows: Array[Row] = (await {call})?
    total = total + rows[0].id
  }}
  {end}
  Ok(total)
}}
async fn main() effects {{ Async, Console, Database }} {{ println(await sum()) }}"#
    ));
    let checked = check(&source).unwrap();
    let mut out = Vec::new();
    let start = std::time::Instant::now();
    checked.run_with(&mut out, &policy).unwrap();
    let time = start.elapsed() / COUNT;
    assert_eq!(out, b"Ok(500500)\n");
    time
}

#[test]
#[ignore = "local SQLite latency comparison"]
fn sqlite_lookup_latency_by_table_count() {
    for tables in [0, 30, 100] {
        let median = |transaction| {
            let mut times: [_; 5] = std::array::from_fn(|_| lookup(tables, transaction));
            times.sort();
            times[2]
        };
        eprintln!(
            "{tables:>3} tables: {:?} per Db.query, {:?} per Db.query_in",
            median(false),
            median(true)
        );
    }
}
