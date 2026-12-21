#![cfg(not(target_family = "wasm"))]
use rusqlite::Connection;
use serde_json::{Value, json};
use shiki_interpreter::{Policy, check};
use shiki_syntax::parse;
use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};

const UPDATE: &str = "UPDATE counters SET n=n+?1 WHERE id=?2";
const SELECT: &str = "SELECT n FROM counters WHERE id=?1";

fn open(dir: &Path) -> Connection {
    Connection::open(dir.join("host.sqlite3")).unwrap()
}

fn seed() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    open(dir.path())
        .execute_batch(
            "CREATE TABLE counters(id INTEGER PRIMARY KEY, n INTEGER CHECK(n>=0)) STRICT;
             INSERT INTO counters VALUES (1, 12), (2, 18);
             CREATE TABLE refs(id INTEGER REFERENCES counters(id) DEFERRABLE INITIALLY DEFERRED);",
        )
        .unwrap();
    dir
}

fn policy(dir: &Path, transactions: Value) -> Policy {
    let path = dir.join("policy.json");
    let grants = json!({"database": {"path": "host.sqlite3", "transactions": transactions}});
    fs::write(&path, grants.to_string()).unwrap();
    Policy::load(path.to_str().unwrap()).unwrap()
}

fn run(src: &str, grants: &Policy) -> String {
    let program = parse(src).unwrap();
    let mut out = Vec::new();
    check(&program).unwrap().run_with(&mut out, grants).unwrap();
    String::from_utf8(out).unwrap()
}

fn call(grants: &Policy, name: &str, args: &str) -> String {
    run(
        &format!(
            r#"
struct Row {{ n: Int }}
async fn main() effects {{ Async, Console, Database }} {{
  let result: Result[Array[Row], String] = await Sql.transaction({name:?}, {args})
  println(result)
}}
"#
        ),
        grants,
    )
}

fn read(dir: &Path) -> i64 {
    open(dir)
        .query_row("SELECT n FROM counters WHERE id=1", [], |r| r.get(0))
        .unwrap()
}

#[test]
fn host_file_persists_and_named_reads_use_bound_parameters() {
    let dir = seed();
    let grants = policy(
        dir.path(),
        json!({"change": [UPDATE, SELECT], "read": [SELECT]}),
    );
    assert_eq!(
        call(&grants, "change", "[[30,1],[1]]"),
        "Ok([Row { n: 42 }])\n"
    );
    assert_eq!(read(dir.path()), 42);
    assert_eq!(call(&grants, "read", "[[2]]"), "Ok([Row { n: 18 }])\n");
    assert_eq!(call(&grants, "read", "[[-1]]"), "Ok([])\n");
}

#[test]
fn example_appends_two_samples_and_returns_the_updated_mean() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("policy.json");
    fs::write(
        &path,
        include_str!("../../../examples/database/policy.json"),
    )
    .unwrap();
    let db = Connection::open(dir.path().join("measurements.sqlite3")).unwrap();
    db.execute_batch(include_str!("../../../examples/database/schema.sql"))
        .unwrap();
    let grants = Policy::load(path.to_str().unwrap()).unwrap();
    let source = include_str!("../../../examples/database/main.shiki");
    assert_eq!(run(source, &grants), "7\n2\n15\n");
    assert_eq!(run(source, &grants), "7\n4\n15\n");
    let rows: i64 = db
        .query_row("SELECT count(*) FROM readings", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 4);
}

#[test]
fn separate_grant_and_exact_name_are_required() {
    let dir = seed();
    let memory = serde_json::from_value(json!({"sqlite": true})).unwrap();
    let denied = "Err(\"permission denied: Sql.transaction\")\n";
    assert_eq!(call(&Policy::default(), "change", "[[3,1],[1]]"), denied);
    assert_eq!(call(&memory, "change", "[[3,1],[1]]"), denied);
    let grants = policy(dir.path(), json!({"read": [SELECT]}));
    for name in ["change", "READ", "host.sqlite3", "SELECT n FROM counters"] {
        assert_eq!(call(&grants, name, "[[1]]"), denied);
    }
    let src = r#"async fn main() effects { Async, Console, Database } {
        println(await Sql.query_int("SELECT 1", []))
    }"#;
    assert_eq!(
        run(src, &grants),
        "Err(\"permission denied: Sql.query_int\")\n"
    );
    let path = dir.path().join("host.sqlite3");
    let actual = dir.path().join("real.sqlite3");
    fs::rename(&path, &actual).unwrap();
    assert!(call(&grants, "read", "[[1]]").starts_with("Err("));
    assert!(!path.exists());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&actual, &path).unwrap();
        assert!(call(&grants, "read", "[[1]]").starts_with("Err("));
    }
}

#[test]
fn failures_in_later_statements_final_schema_and_commit_rollback_all_writes() {
    let dir = seed();
    for (plan, args) in [
        (json!([UPDATE, UPDATE, SELECT]), "[[30,1],[-100,2],[1]]"),
        (json!([UPDATE, UPDATE, SELECT]), "[[30,1],[5,999],[1]]"),
        (json!([UPDATE, SELECT]), "[[30,1],[]]"),
        (json!([UPDATE, "SELECT 1 AS other WHERE 0"]), "[[30,1],[]]"),
        (
            json!([UPDATE, "SELECT 1 AS n UNION ALL SELECT 'x'"]),
            "[[30,1],[]]",
        ),
        (
            json!([UPDATE, "INSERT INTO refs VALUES (999)", SELECT]),
            "[[30,1],[],[1]]",
        ),
        (json!([UPDATE, "COMMIT", SELECT]), "[[30,1],[],[1]]"),
        (
            json!([UPDATE, "DELETE FROM counters RETURNING n"]),
            "[[30,1],[]]",
        ),
        (json!([UPDATE, "SELECT ?1 AS n; SELECT 1"]), "[[30,1],[1]]"),
    ] {
        let grants = policy(dir.path(), json!({"change": plan}));
        let out = call(&grants, "change", args);
        assert!(out.starts_with("Err("), "{plan}: {out}");
        assert_eq!(read(dir.path()), 12, "{plan}");
    }
}

#[test]
fn read_only_plans_reject_writes_and_non_query_operations() {
    let dir = seed();
    for sql in [
        "UPDATE counters SET n=42 RETURNING n",
        "PRAGMA user_version",
        "ATTACH ':memory:' AS db",
        "EXPLAIN SELECT 1 AS n",
        "SELECT 1 AS n; SELECT 2",
        "SELECT 1 AS n WHERE 1=:id",
    ] {
        let grants = policy(dir.path(), json!({"read": [sql]}));
        let args = if sql.contains(":id") { "[[1]]" } else { "[[]]" };
        assert!(call(&grants, "read", args).starts_with("Err("), "{sql}");
    }
    assert_eq!(read(dir.path()), 12);
}

#[test]
fn aggregate_result_and_instruction_budgets_abort_writes() {
    let dir = seed();
    open(dir.path())
        .execute_batch(
            "CREATE TABLE payload(body TEXT);
         INSERT INTO payload VALUES (printf('%017000d',1));",
        )
        .unwrap();
    let query = "SELECT body AS text FROM payload,counters AS a,counters AS b";
    let grants = policy(dir.path(), json!({"oversized": [UPDATE, query]}));
    let src = r#"
struct Row { text: String }
async fn main() effects { Async, Console, Database } {
  let result: Result[Array[Row], String] = await Sql.transaction("oversized", [[30,1],[]])
  println(result)
}"#;
    assert_eq!(run(src, &grants), "Err(\"SQL result exceeds 64 KiB\")\n");
    assert_eq!(read(dir.path()), 12);
    let tables = (0..24)
        .map(|i| format!("counters AS c{i}"))
        .collect::<Vec<_>>()
        .join(",");
    let expensive = format!("SELECT count(*) AS n FROM {tables}");
    let grants = policy(dir.path(), json!({"expensive": [UPDATE, expensive]}));
    assert!(call(&grants, "expensive", "[[30,1],[]]").starts_with("Err("));
    assert_eq!(read(dir.path()), 12);
}

#[test]
fn deadlines_and_sibling_cancellation_rollback_while_waiting_for_commit() {
    let dir = seed();
    let grants = policy(dir.path(), json!({"change": [UPDATE, SELECT]}));
    let mut db = open(dir.path());
    // Hold a shared lock. BEGIN IMMEDIATE and the UPDATE may proceed, but
    // COMMIT must wait until this read transaction releases its lock.
    let reader = db.transaction().unwrap();
    reader
        .query_row("SELECT n FROM counters", [], |_| Ok(()))
        .unwrap();
    let src = r#"
struct Row { n: Int }
async fn first() -> Result[Array[Row], String] effects { Async, Clock } {
  (await Task.sleep(20))?
  Ok([])
}
async fn main() effects { Async, Console, Clock, Database } {
  let timed: Result[Result[Array[Row], String], String] = await Task.timeout(20, Sql.transaction("change", [[30,1],[1]]))
  println(timed)
  let (winner, result) = await Task.select(Sql.transaction("change", [[30,1],[1]]), first())
  println(winner)
  assert result.is_ok()
}"#;
    let start = Instant::now();
    assert_eq!(run(src, &grants), "Err(\"timeout\")\n1\n");
    assert!(start.elapsed() < Duration::from_secs(4));
    drop(reader);
    assert_eq!(read(dir.path()), 12);
    assert_eq!(
        call(&grants, "change", "[[1,1],[1]]"),
        "Ok([Row { n: 13 }])\n"
    );
}

#[test]
fn type_checker_requires_the_effect_integer_bindings_and_a_concrete_row_schema() {
    for (effects, params, row, code) in [
        ("Async", "[[1]]", "Row", "SHK-E001"),
        ("Async, Database", "[1]", "Row", "SHK-T001"),
        ("Async, Database", "[[1.0]]", "Row", "SHK-T001"),
        ("Async, Database", "[[1]]", "Int", "SHK-T011"),
    ] {
        let src = format!(
            r#"
struct Row {{ n: Int }}
async fn f() -> Result[Array[{row}], String] effects {{ {effects} }} {{
  await Sql.transaction("read", {params})
}}"#
        );
        let p = parse(&src).unwrap();
        assert_eq!(check(&p).err().unwrap().code, code, "{src}");
    }
}

#[test]
fn malformed_plans_and_triggered_statements_do_not_modify_the_file() {
    let dir = seed();
    let many = vec!["SELECT 1 AS n"; 33];
    let plans = json!({
        "empty": [],
        "many": many,
        "long": [" ".repeat(65536) + "SELECT 1 AS n"],
        "read": [SELECT],
        "change": [UPDATE, SELECT],
        "schema": ["CREATE TABLE other(n INTEGER)", SELECT]
    });
    let grants = policy(dir.path(), plans);
    for (name, args) in [
        ("empty", "[]"),
        ("many", &format!("[{}]", ["[]"; 33].join(","))),
        ("long", "[[]]"),
        ("read", &format!("[[{}]]", ["1"; 257].join(","))),
        ("change", "[[1,1]]"),
        ("schema", "[[],[1]]"),
    ] {
        assert!(call(&grants, name, args).starts_with("Err("), "{name}");
    }
    let db = open(dir.path());
    db.execute_batch(
        "CREATE TABLE log(n INTEGER);
         CREATE TRIGGER track AFTER UPDATE ON counters
         BEGIN INSERT INTO log VALUES (new.n); END;",
    )
    .unwrap();
    assert!(call(&grants, "change", "[[30,1],[1]]").starts_with("Err("));
    assert_eq!(read(dir.path()), 12);
    let entries: i64 = db
        .query_row("SELECT count(*) FROM log", [], |r| r.get(0))
        .unwrap();
    assert_eq!(entries, 0);
}

#[test]
fn typed_parameters_preserve_blobs_null_and_mixed_statement_orders() {
    let dir = seed();
    open(dir.path()).execute_batch(
        "CREATE TABLE samples(id INTEGER PRIMARY KEY, name TEXT, volts REAL, active INTEGER, memo TEXT, payload BLOB) STRICT"
    ).unwrap();
    let insert = "INSERT INTO samples VALUES (?1,?2,?3,?4,?5,?6)";
    let augment = "UPDATE samples SET volts=volts+?1 WHERE id=?2";
    let read = "SELECT name,volts,active,memo,payload FROM samples WHERE id=?1";
    let grants = policy(
        dir.path(),
        json!({
            "save": [insert,augment,read],
            "read": [read],
            "bad": [insert,augment,"SELECT name,volts,active,memo,name AS payload FROM samples WHERE id=?1"]
        }),
    );
    let src = r#"
struct Sample { name: String, volts: F64, active: Bool, memo: Option[String], payload: Array[Int] }
async fn main() effects { Async, Database, Console } {
    let missing: Option[String] = None
    let values = (3,"東'λ",1.5,true,missing,[0,127,255])
    let args = (values,(0.25,3),3)
    let answer: Result[Array[Sample],String] = await Sql.transaction_params("save",args)
    println(answer)
}"#;
    assert_eq!(
        run(src, &Policy::default()),
        "Err(\"permission denied: Sql.transaction_params\")\n"
    );
    assert!(run(&src.replace("\"save\"", "\"bad\""), &grants).starts_with("Err("));
    assert_eq!(
        open(dir.path())
            .query_row("SELECT count(*) FROM samples", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
    let expected = "Ok([Sample { active: true, memo: None, name: \"東'λ\", payload: [0, 127, 255], volts: 1.75 }])\n";
    assert_eq!(run(src, &grants), expected);
    assert_eq!(
        run(&src.replace("\"save\",args", "\"read\",3"), &grants),
        expected
    );
    assert_eq!(
        open(dir.path())
            .query_row("SELECT payload FROM samples", [], |r| r
                .get::<_, Vec<u8>>(0))
            .unwrap(),
        [0, 127, 255]
    );
}

#[test]
fn query_params_rejects_bad_cells_and_non_scalar_shapes() {
    let policy = serde_json::from_value(json!({"sqlite":true})).unwrap();
    let src = r#"
struct Sample { active: Bool, memo: Option[String], payload: Option[Array[Int]], volts: F64 }
async fn main() effects { Async, Database, Console } {
    let row: Result[Array[Sample],String] = await Sql.query_params(
        "SELECT ?1 AS active,?2 AS memo,?3 AS payload,?4 AS volts",
        (true, Some("a'b"), Some([0,255]), 2.5))
    println(row)
}"#;
    assert_eq!(
        run(src, &policy),
        "Ok([Sample { active: true, memo: Some(\"a'b\"), payload: Some([0, 255]), volts: 2.5 }])\n"
    );
    assert_eq!(
        run(src, &Policy::default()),
        "Err(\"permission denied: Sql.query_params\")\n"
    );
    for bad in [
        src.replace("0,255", "0,256"),
        src.replace("2.5", "(-1.0).sqrt()"),
        src.replace("Some([0,255])", "Some(\"text\")"),
    ] {
        assert!(run(&bad, &policy).starts_with("Err("));
    }
    for bad in [
        src.replace("0,255", "true,false"),
        src.replace("Array[Int]", "Array[String]"),
    ] {
        let program = parse(&bad).unwrap();
        assert_eq!(check(&program).err().unwrap().code, "SHK-T011");
    }
}

#[test]
fn repeated_statements_rebind_and_stay_with_the_open_transaction() {
    let a = seed();
    let b = seed();
    let plan = json!({"transfer": [UPDATE, UPDATE, SELECT]});
    let first = policy(a.path(), plan.clone());
    let second = policy(b.path(), plan);
    let transfer = |db: &Policy| call(db, "transfer", "[[-1,1],[1,2],[2]]");
    assert_eq!(transfer(&first), "Ok([Row { n: 19 }])\n");
    assert_eq!(transfer(&first), "Ok([Row { n: 20 }])\n");
    assert_eq!(transfer(&second), "Ok([Row { n: 19 }])\n");
    assert_eq!(read(a.path()), 10);
    assert_eq!(read(b.path()), 11);
    // A missing row on reuse must roll back the first write too.
    assert_eq!(
        call(&first, "transfer", "[[1,1],[-1,99],[1]]"),
        "Err(\"expected each statement to change exactly one row\")\n"
    );
    assert_eq!(read(a.path()), 10);
    // A failure on the second execution still rolls back the first.
    assert!(call(&first, "transfer", "[[1,1],[-99,2],[1]]").starts_with("Err("));
    assert_eq!(read(a.path()), 10);
    open(a.path())
        .execute_batch("ALTER TABLE counters RENAME COLUMN n TO other")
        .unwrap();
    assert!(transfer(&first).starts_with("Err("));
    fs::remove_file(a.path().join("host.sqlite3")).unwrap();
    assert!(transfer(&first).starts_with("Err("));
    assert_eq!(transfer(&second), "Ok([Row { n: 20 }])\n");
}
