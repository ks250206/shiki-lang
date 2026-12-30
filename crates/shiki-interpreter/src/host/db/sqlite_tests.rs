//! Calls outside a transaction on reused connections (#1104). The native host
//! provider runs these tests too.
use super::*;
use rusqlite::StatementStatus;
use std::fs;

const ONE: &str = "SELECT * FROM t WHERE id = ?1";
const ADD: &str = "INSERT INTO t(id) VALUES (?1)";
const BUMP: &str = "UPDATE t SET n = n + 1";
const SUM: &str = "SELECT sum(n) AS n FROM t";

fn seed(path: &Path, n: i64) -> Connection {
    let db = Connection::open(path).unwrap();
    db.execute_batch("CREATE TABLE t(id INTEGER PRIMARY KEY, n INTEGER DEFAULT 0)")
        .unwrap();
    db.execute("INSERT INTO t VALUES (1, ?1)", [n]).unwrap();
    db
}

fn config(path: &Path, read_only: bool) -> Config {
    serde_json::from_value(serde_json::json!({
        "path": path, "read_only": read_only, "row_limit": 1000, "statements": {}
    }))
    .unwrap()
}

fn within(limit: Duration) -> Control {
    let mut control = Control::default();
    control
        .deadlines
        .push(Deadline::new(Instant::now() + limit));
    control
}

fn call(db: &Config, sql: &str, params: &[i64], kind: Kind) -> std::result::Result<Reply, String> {
    let params: Vec<_> = params.iter().map(|&n| Param::Int(n)).collect();
    db.once(&Control::default(), sql, &params, kind)
        .map_err(|e| e.to_string())
}

fn query(db: &Config, sql: &str, params: &[i64]) -> std::result::Result<Vec<Vec<Cell>>, String> {
    call(db, sql, params, Kind::Query).map(|r| r.rows)
}

fn execute(db: &Config, sql: &str, params: &[i64]) -> std::result::Result<u64, String> {
    call(db, sql, params, Kind::Execute).map(|r| r.affected)
}

fn row(cells: &[i64]) -> std::result::Result<Vec<Vec<Cell>>, String> {
    Ok(vec![cells.iter().map(|&n| Cell::Int(n)).collect()])
}

fn idle(db: &Config) -> usize {
    db.idle.lock().unwrap().len()
}

/// How often the next idle connection has run `sql` since preparing it.
fn runs(db: &Config, sql: &str) -> i32 {
    let owner = Owner {
        path: &db.path,
        idle: &db.idle,
    };
    checkout(owner, db.read_only, &Control::default())
        .unwrap()
        .single(sql, |_, stmt| Ok(stmt.get_status(StatementStatus::Run)))
        .unwrap()
}

#[test]
fn a_large_schema_is_read_and_a_statement_prepared_once() {
    let file = tempfile::NamedTempFile::new().unwrap();
    let admin = seed(file.path(), 7);
    for i in 0..100 {
        admin
            .execute_batch(&format!(
                "CREATE TABLE extra{i}(a, b); CREATE INDEX extra{i}_a ON extra{i}(a)"
            ))
            .unwrap();
    }
    let db = config(file.path(), false);
    for _ in 0..200 {
        assert_eq!(query(&db, ONE, &[1]), row(&[1, 7]));
    }
    assert_eq!(idle(&db), 1);
    assert_eq!(runs(&db, ONE), 200);
    // Another grant for the same file has connections of its own.
    assert_eq!(runs(&config(file.path(), false), ONE), 0);
}

#[test]
fn a_schema_change_updates_cached_statements() {
    let file = tempfile::NamedTempFile::new().unwrap();
    let admin = seed(file.path(), 7);
    let db = config(file.path(), false);
    let columns = |id| call(&db, ONE, &[id], Kind::Query).unwrap().columns;
    assert_eq!(columns(1), ["id", "n"]);
    admin
        .execute_batch("ALTER TABLE t ADD COLUMN extra INTEGER DEFAULT 5")
        .unwrap();
    assert_eq!(columns(1), ["id", "n", "extra"]);
    assert_eq!(query(&db, ONE, &[1]), row(&[1, 7, 5]));
    // An empty result has the current names as well.
    admin
        .execute_batch("ALTER TABLE t RENAME COLUMN extra TO other")
        .unwrap();
    assert_eq!(columns(2), ["id", "n", "other"]);
    // SQLite did all of this on one connection.
    assert_eq!(idle(&db), 1);
    assert!(runs(&db, ONE) > 0);

    // What a new connection would refuse is refused on a warm one, in the
    // same words: missing tables, views and virtual tables.
    let refused = || Err("query: invalid or disallowed statement".to_owned());
    for change in [
        "DROP TABLE t",
        "CREATE TABLE u(id, n); CREATE VIEW t AS SELECT * FROM u",
        "DROP VIEW t; CREATE VIRTUAL TABLE t USING fts5(id, n)",
    ] {
        admin.execute_batch(change).unwrap();
        assert_eq!(query(&db, ONE, &[1]), refused(), "{change}");
        assert_eq!(query(&config(file.path(), false), ONE, &[1]), refused());
    }
    admin
        .execute_batch("DROP TABLE t; CREATE TABLE t(id INTEGER PRIMARY KEY, n INTEGER)")
        .unwrap();
    assert_eq!(
        execute(&db, "INSERT INTO t VALUES (?1, ?2)", &[3, 4]),
        Ok(1)
    );
    assert_eq!(query(&db, ONE, &[3]), row(&[3, 4]));
    // The warm writer sees a constraint added after it prepared the insert.
    assert_eq!(execute(&db, ADD, &[4]), Ok(1));
    admin
        .execute_batch("CREATE UNIQUE INDEX one ON t(n) WHERE n IS NOT NULL")
        .unwrap();
    assert_eq!(
        execute(&db, "INSERT INTO t VALUES (?1, ?2)", &[5, 4]),
        Err("constraint: SQLite constraint failed".into())
    );
}

#[test]
fn a_statement_prepared_before_a_table_became_virtual_is_refused() {
    let file = tempfile::NamedTempFile::new().unwrap();
    let admin = seed(file.path(), 7);
    let db = config(file.path(), true);
    for change in [
        "DROP TABLE t; CREATE VIRTUAL TABLE t USING fts5(id, n)",
        "DROP TABLE t; CREATE VIEW t AS SELECT 1 AS id, 2 AS n",
    ] {
        assert_eq!(query(&db, ONE, &[1]).map(|r| r.len()), Ok(1));
        assert_eq!(idle(&db), 1);
        admin.execute_batch(change).unwrap();
        assert_eq!(
            query(&db, ONE, &[1]),
            Err("query: invalid or disallowed statement".into())
        );
        assert_eq!(idle(&db), 0);
        let kind = if change.contains("VIRTUAL") {
            "TABLE"
        } else {
            "VIEW"
        };
        admin
            .execute_batch(&format!(
                "DROP {kind} t; CREATE TABLE t(id INTEGER PRIMARY KEY, n INTEGER); INSERT INTO t VALUES (1, 1)"
            ))
            .unwrap();
    }
}

#[test]
fn replaced_deleted_and_linked_files_retire_connections() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let next = dir.path().join("next");
    drop(seed(&path, 1));
    let db = config(&path, false);
    assert_eq!(query(&db, SUM, &[]), row(&[1]));
    assert_eq!(idle(&db), 1);
    drop(seed(&next, 2));
    fs::rename(&next, &path).unwrap();
    assert_eq!(query(&db, SUM, &[]), row(&[2]));
    assert_eq!(runs(&db, SUM), 1);
    // A write reaches the new file.
    assert_eq!(execute(&db, BUMP, &[]), Ok(1));
    let value: i64 = Connection::open(&path)
        .unwrap()
        .query_row("SELECT n FROM t", [], |r| r.get(0))
        .unwrap();
    assert_eq!(value, 3);

    let failed = || Err("connect: cannot open approved SQLite database".to_owned());
    fs::remove_file(&path).unwrap();
    assert_eq!(query(&db, SUM, &[]), failed());
    assert_eq!(idle(&db), 0);
    assert!(!path.exists());
    drop(seed(&path, 4));
    assert_eq!(query(&db, SUM, &[]), row(&[4]));
    fs::rename(&path, &next).unwrap();
    std::os::unix::fs::symlink(&next, &path).unwrap();
    assert_eq!(query(&db, SUM, &[]), failed());
    assert_eq!(idle(&db), 0);
}

#[test]
fn a_replaced_file_never_gets_the_write_ahead_log_of_the_old_one() {
    let wal = |db: Connection| {
        db.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()))
            .unwrap();
    };
    for reopen in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db");
        let (old, next) = (dir.path().join("old"), dir.path().join("next"));
        wal(seed(&path, 1));
        wal(seed(&next, 10));
        let db = config(&path, false);
        assert_eq!(execute(&db, BUMP, &[]), Ok(1));
        // An idle connection keeps the change in the log only.
        assert!(fs::metadata(dir.path().join("db-wal")).unwrap().len() > 0);
        fs::hard_link(&path, &old).unwrap();
        fs::rename(&next, &path).unwrap();
        if reopen {
            assert_eq!(query(&db, SUM, &[]), row(&[10]));
        }
        drop(db);
        let read = |path: &Path| {
            let db = Connection::open(path).unwrap();
            let check: String = db
                .query_row("PRAGMA integrity_check", [], |r| r.get(0))
                .unwrap();
            assert_eq!(check, "ok");
            db.query_row(SUM, [], |r| r.get::<_, i64>(0)).unwrap()
        };
        assert_eq!(read(&path), 10);
        // The old file has its change.
        assert_eq!(read(&old), 2);
    }
}

#[test]
fn read_only_and_writable_grants_never_share_a_connection() {
    let file = tempfile::NamedTempFile::new().unwrap();
    drop(seed(file.path(), 1));
    let (reader, writer) = (config(file.path(), true), config(file.path(), false));
    for n in 2..5 {
        assert_eq!(execute(&writer, BUMP, &[]), Ok(1));
        assert_eq!(query(&reader, SUM, &[]), row(&[n]));
        assert_eq!(
            execute(&reader, BUMP, &[]),
            Err("query: invalid or disallowed statement".into())
        );
        assert_eq!(query(&reader, SUM, &[]), row(&[n]));
    }
    // Even within one pool, a connection serves only its own mode.
    let owner = Owner {
        path: &writer.path,
        idle: &writer.idle,
    };
    let write = |read_only| {
        checkout(owner, read_only, &Control::default())
            .unwrap()
            .single(BUMP, |_, stmt| Ok(stmt.execute([])?))
    };
    assert_eq!(idle(&writer), 1);
    assert!(write(true).is_err());
    assert_eq!(write(false).unwrap(), 1);
    assert_eq!(idle(&writer), 1);
}

#[test]
fn failed_calls_discard_their_connection_and_change_nothing() {
    let file = tempfile::NamedTempFile::new().unwrap();
    let admin = seed(file.path(), 1);
    admin
        .execute_batch(
            "WITH RECURSIVE a(n) AS (VALUES(2) UNION ALL SELECT n+1 FROM a WHERE n<2000)
             INSERT INTO t SELECT n, 1 FROM a",
        )
        .unwrap();
    let db = config(file.path(), false);
    let endless = "SELECT count(*) AS n FROM t a, t b, t c";
    for (sql, params, kind, error) in [
        (
            ADD,
            &[1][..],
            Kind::Execute,
            "constraint: SQLite constraint failed",
        ),
        // The second row violates the key after the first one was changed.
        (
            "UPDATE t SET id = 9999 WHERE id < 3",
            &[],
            Kind::Execute,
            "constraint: SQLite constraint failed",
        ),
        (
            "SELECT id FROM t",
            &[],
            Kind::Query,
            "limit: more than 1000 rows",
        ),
        (
            endless,
            &[],
            Kind::Query,
            "timeout: SQLite statement interrupted",
        ),
        (
            ONE,
            &[],
            Kind::Query,
            "query: expected positional parameters matching the statement",
        ),
        (
            BUMP,
            &[],
            Kind::Query,
            "query: statement returns no rows; use Db.execute",
        ),
        (
            SUM,
            &[],
            Kind::Execute,
            "query: statement returns rows; use Db.query",
        ),
        (
            "SELECT cid FROM pragma_table_info('t')",
            &[],
            Kind::Query,
            "query: invalid or disallowed statement",
        ),
        (
            "SELECT sum(9223372036854775807) AS n FROM t",
            &[],
            Kind::Query,
            "query: SQLite statement failed",
        ),
    ] {
        assert_eq!(query(&db, SUM, &[]), row(&[2000]));
        assert_eq!(idle(&db), 1);
        assert_eq!(
            call(&db, sql, params, kind).map(|r| r.affected),
            Err(error.into()),
            "{sql}"
        );
        assert_eq!(idle(&db), 0, "{sql}");
    }
    // Transaction control stays with the runtime on a warm connection.
    query(&db, SUM, &[]).unwrap();
    assert!(execute(&db, "BEGIN", &[]).is_err());
    assert_eq!(
        query(&db, "SELECT count(*) AS n FROM t WHERE id = 9999", &[]),
        row(&[0])
    );
}

#[test]
fn deadlines_apply_to_each_call_and_do_not_outlive_it() {
    let file = tempfile::NamedTempFile::new().unwrap();
    let admin = seed(file.path(), 1);
    let db = config(file.path(), false);
    // Each call has the whole instruction budget and its own deadline.
    let short = within(Duration::from_millis(100));
    db.once(&short, SUM, &[], Kind::Query).unwrap();
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(query(&db, SUM, &[]), row(&[1]));
    assert_eq!(runs(&db, SUM), 2);
    assert!(db.once(&short, BUMP, &[], Kind::Execute).is_err());
    assert_eq!(query(&db, SUM, &[]), row(&[1]));

    // A warm connection waits for a lock until the deadline of its call.
    admin.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let start = Instant::now();
    let error = db
        .once(
            &within(Duration::from_millis(100)),
            BUMP,
            &[],
            Kind::Execute,
        )
        .unwrap_err();
    assert_eq!(error.to_string(), "conflict: SQLite database is busy");
    let waited = start.elapsed();
    assert!(
        waited >= Duration::from_millis(90) && waited < Duration::from_secs(5),
        "{waited:?}"
    );
    admin.execute_batch("COMMIT").unwrap();
    assert_eq!(execute(&db, BUMP, &[]), Ok(1));
    assert_eq!(query(&db, SUM, &[]), row(&[2]));
}

#[test]
fn concurrent_calls_have_a_connection_each_and_few_stay_open() {
    let file = tempfile::NamedTempFile::new().unwrap();
    drop(seed(file.path(), 0));
    let db = config(file.path(), false);
    let barrier = std::sync::Barrier::new(12);
    std::thread::scope(|scope| {
        for id in 0..12 {
            let (db, barrier) = (&db, &barrier);
            scope.spawn(move || {
                barrier.wait();
                for i in 0..25 {
                    let n = id * 100 + i;
                    assert_eq!(query(db, "SELECT ?1 AS n", &[n]), row(&[n]));
                    assert_eq!(execute(db, BUMP, &[]), Ok(1));
                }
            });
        }
    });
    assert_eq!(query(&db, SUM, &[]), row(&[300]));
    assert!((1..=4).contains(&idle(&db)));
}

#[test]
fn blocked_writers_do_not_keep_a_reader_waiting() {
    let file = tempfile::NamedTempFile::new().unwrap();
    let admin = seed(file.path(), 1);
    let mode: String = admin
        .query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
    let db = config(file.path(), false);
    let control = Control::default();
    let mut transaction = db.open(&control, true).unwrap();
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| assert_eq!(execute(&db, BUMP, &[]), Ok(1)));
        }
        std::thread::sleep(Duration::from_millis(50));
        // The task that holds the lock reads outside its transaction, although
        // more writers than idle connections wait for it.
        let start = Instant::now();
        assert_eq!(query(&db, SUM, &[]), row(&[1]));
        assert!(start.elapsed() < Duration::from_secs(2));
        transaction.finish(&control, true).unwrap();
    });
    assert_eq!(query(&db, SUM, &[]), row(&[9]));
}

#[test]
fn connections_close_after_the_idle_time_and_with_the_policy() {
    let file = tempfile::NamedTempFile::new().unwrap();
    let admin = seed(file.path(), 1);
    admin
        .query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()))
        .unwrap();
    drop(admin);
    let db = config(file.path(), false);
    execute(&db, BUMP, &[]).unwrap();
    execute(&db, BUMP, &[]).unwrap();
    assert_eq!(runs(&db, BUMP), 2);
    db.idle.lock().unwrap()[0].since -= Duration::from_secs(61);
    assert_eq!(runs(&db, BUMP), 0);
    // The last connection to close writes the log back and removes it.
    let wal = file.path().with_file_name(format!(
        "{}-wal",
        file.path().file_name().unwrap().to_str().unwrap()
    ));
    assert!(wal.exists());
    drop(db);
    assert!(!wal.exists());
}

#[test]
fn memory_is_an_ordinary_file_name() {
    let dir = tempfile::tempdir().unwrap();
    let mut db = config(Path::new(":memory:"), false);
    db.resolve(dir.path()).unwrap();
    // Never a private or shared database in memory.
    assert_eq!(
        query(&db, "SELECT 1 AS n", &[]),
        Err("connect: cannot open approved SQLite database".into())
    );
    drop(seed(&dir.path().join(":memory:"), 5));
    let mut other = config(Path::new(":memory:"), false);
    other.resolve(dir.path()).unwrap();
    assert_eq!(execute(&db, BUMP, &[]), Ok(1));
    assert_eq!(query(&other, SUM, &[]), row(&[6]));
}
