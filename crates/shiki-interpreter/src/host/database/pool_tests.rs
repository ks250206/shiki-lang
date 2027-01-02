use super::pool::{Lease, recheck, warm};
use super::*;
use rusqlite::StatementStatus;
use std::{fs, panic::AssertUnwindSafe};

fn seed(path: &Path, n: i64) {
    let db = Connection::open(path).unwrap();
    db.execute_batch("CREATE TABLE t(n INTEGER PRIMARY KEY)")
        .unwrap();
    db.execute("INSERT INTO t VALUES (?)", [n]).unwrap();
}

fn database(path: &Path) -> Database {
    Database {
        path: path.into(),
        transactions: BTreeMap::new(),
        idle: Mutex::default(),
    }
}

fn query(db: &Database, sql: &str) -> Result<(i64, i32)> {
    db.transact(
        &Control::default(),
        &[sql.into()],
        &[vec![]],
        |stmt, _, _| {
            let n = stmt.query_row([], |r| r.get(0))?;
            Ok((n, stmt.get_status(StatementStatus::Run)))
        },
    )
}

const SELECT: &str = "SELECT n FROM t";

#[test]
fn replacement_deletion_and_symlinks_retire_idle_handles() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let next = dir.path().join("next");
    seed(&path, 1);
    let db = database(&path);
    assert_eq!(query(&db, SELECT).unwrap(), (1, 1));
    assert_eq!(query(&db, SELECT).unwrap(), (1, 2));
    assert_eq!(query(&database(&path), SELECT).unwrap(), (1, 1));
    seed(&next, 2);
    fs::rename(&next, &path).unwrap();
    assert_eq!(query(&db, SELECT).unwrap(), (2, 1));
    fs::remove_file(&path).unwrap();
    assert!(query(&db, SELECT).is_err());
    assert!(db.idle.lock().unwrap().is_empty());
    seed(&path, 3);
    assert_eq!(query(&db, SELECT).unwrap(), (3, 1));
    fs::rename(&path, &next).unwrap();
    std::os::unix::fs::symlink(&next, &path).unwrap();
    assert!(query(&db, SELECT).is_err());
}

#[test]
fn panic_rolls_back_and_discards_only_the_writer() {
    let file = tempfile::NamedTempFile::new().unwrap();
    seed(file.path(), 1);
    let db = database(file.path());
    query(&db, SELECT).unwrap();
    let write = |panic| {
        db.transact(
            &Control::default(),
            &["UPDATE t SET n=n+1".into(), SELECT.into()],
            &[vec![], vec![]],
            |stmt, _, _| {
                let n: i64 = stmt.query_row([], |r| r.get(0))?;
                if panic {
                    panic!("decoder failed");
                }
                Ok(n)
            },
        )
    };
    assert_eq!(write(false).unwrap(), 2);
    assert_eq!(db.idle.lock().unwrap().len(), 2);
    assert!(std::panic::catch_unwind(AssertUnwindSafe(|| write(true))).is_err());
    assert_eq!(db.idle.lock().unwrap().len(), 1);
    assert_eq!(query(&db, SELECT).unwrap(), (2, 2));
    assert_eq!(write(false).unwrap(), 3);
}

#[test]
fn warm_sessions_enforce_authorizer_vtab_and_instruction_limits() {
    let file = tempfile::NamedTempFile::new().unwrap();
    seed(file.path(), 1);
    let db = database(file.path());
    let admin = Connection::open(file.path()).unwrap();
    for denied in [
        "PRAGMA schema_version",
        "DELETE FROM t RETURNING n",
        "SELECT cid FROM pragma_table_info('t')",
        "CREATE TEMP TABLE u(n)",
        "COMMIT",
    ] {
        query(&db, SELECT).unwrap();
        assert!(query(&db, denied).is_err(), "{denied}");
    }
    assert_eq!(query(&db, SELECT).unwrap(), (1, 1));
    assert_eq!(query(&db, SELECT).unwrap(), (1, 2));
    admin
        .execute_batch(
            "DROP TABLE t; CREATE VIRTUAL TABLE t USING fts5(n); INSERT INTO t VALUES (2)",
        )
        .unwrap();
    for _ in 0..2 {
        assert!(query(&db, SELECT).is_err());
    }
    admin.execute_batch("DROP TABLE t; CREATE TABLE t(n); WITH RECURSIVE a(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM a WHERE n<500) INSERT INTO t SELECT * FROM a").unwrap();
    for runs in 1..=4 {
        assert_eq!(
            query(&db, "SELECT count(*) FROM t a,t b").unwrap(),
            (250000, runs)
        );
    }
    assert!(query(&db, "SELECT count(*) FROM t a,t b,t c").is_err());
}

#[test]
fn simultaneous_checkouts_are_exclusive_and_idle_count_is_bounded() {
    let file = tempfile::NamedTempFile::new().unwrap();
    seed(file.path(), 1);
    let db = database(file.path());
    let barrier = std::sync::Barrier::new(10);
    std::thread::scope(|scope| {
        for i in 0..10 {
            let (db, barrier) = (&db, &barrier);
            scope.spawn(move || {
                let control = Control::default();
                let lease = checkout(db.owner(), true, &control).unwrap();
                barrier.wait();
                lease
                    .run(
                        &["SELECT ?".into()],
                        &[vec![Sql::Integer(i)]],
                        &control,
                        |stmt, args, _| {
                            assert_eq!(
                                stmt.query_row(params_from_iter(args), |r| r.get::<_, i64>(0))?,
                                i
                            );
                            Ok(())
                        },
                    )
                    .unwrap();
            });
        }
    });
    assert_eq!(db.idle.lock().unwrap().len(), 4);
    // A full reader partition still leaves space for a reusable writer.
    for runs in 1..=2 {
        db.transact(
            &Control::default(),
            &["UPDATE t SET n=n+1".into(), SELECT.into()],
            &[vec![], vec![]],
            |stmt, _, _| {
                let _: i64 = stmt.query_row([], |row| row.get(0))?;
                assert_eq!(stmt.get_status(StatementStatus::Run), runs);
                Ok(())
            },
        )
        .unwrap();
    }
    assert_eq!(db.idle.lock().unwrap().len(), 5);
}

/// Another task may return its session while `warm` checks the one it took.
#[test]
fn a_session_that_fails_the_warm_check_never_exceeds_the_idle_limit() {
    let dir = tempfile::tempdir().unwrap();
    let [path, next, away] = ["db", "next", "away"].map(|name| dir.path().join(name));
    seed(&path, 1);
    seed(&next, 2);
    let db = database(&path);
    let control = Control::default();
    let read = |lease: Lease<'_>| {
        let run = |stmt: &mut Statement<'_>, _: &[Sql], _: &Control| {
            let n: i64 = stmt.query_row([], |r| r.get(0))?;
            Ok((n, stmt.get_status(StatementStatus::Run)))
        };
        lease
            .run(&[SELECT.into()], &[vec![]], &control, run)
            .unwrap()
    };
    let idle = || db.idle.lock().unwrap().len();
    for replaced in [false, true] {
        // Four idle sessions of the file, and a fifth that is still in use.
        let leases = [(); 5].map(|()| checkout(db.owner(), true, &control).unwrap());
        let [last, rest @ ..] = leases;
        for lease in rest {
            assert_eq!(read(lease).0, 1);
        }
        assert_eq!(idle(), 4);
        fs::rename(&path, &away).unwrap();
        let Some((held, false)) = warm(db.owner(), true) else {
            panic!("the file is not at its path");
        };
        assert_eq!(idle(), 3);
        fs::rename(if replaced { &next } else { &away }, &path).unwrap();
        // The fifth takes the free place before the check is over.
        assert_eq!(read(last).0, 1);
        assert_eq!(idle(), 4);
        let lease = recheck(db.owner(), Some(held), true, &control).unwrap();
        if replaced {
            // Every session had the old file open, also the one in hand.
            assert_eq!(idle(), 0);
            assert_eq!(read(lease), (2, 1));
            assert_eq!(idle(), 1);
        } else {
            // The file is back, so the one in hand serves the call.
            assert_eq!(idle(), 4);
            assert_eq!(read(lease), (1, 2));
            assert_eq!(idle(), 4);
        }
    }
}

fn increment(db: &Database, control: &Control) -> Result<i64> {
    db.transact(
        control,
        &["UPDATE t SET n=n+1".into(), SELECT.into()],
        &[vec![], vec![]],
        |stmt, _, _| Ok(stmt.query_row([], |r| r.get(0))?),
    )
}

#[test]
fn transaction_control_is_prepared_once_and_keeps_no_lock() {
    let file = tempfile::NamedTempFile::new().unwrap();
    seed(file.path(), 1);
    let db = database(file.path());
    let admin = Connection::open(file.path()).unwrap();
    admin.busy_timeout(Duration::ZERO).unwrap();
    for n in 1..=5 {
        assert_eq!(query(&db, SELECT).unwrap().0, 2 * n - 1);
        assert_eq!(increment(&db, &Control::default()).unwrap(), 2 * n);
        // A cached statement that stayed active would hold a lock here.
        admin.execute("UPDATE t SET n=n+1", []).unwrap();
    }
    let idle = db.idle.lock().unwrap();
    assert_eq!(idle.len(), 2);
    for session in idle.iter() {
        let prepared = session.prepared();
        let (begin, texts) = if prepared.contains_key("BEGIN DEFERRED") {
            ("BEGIN DEFERRED", 4)
        } else {
            ("BEGIN IMMEDIATE", 5)
        };
        assert_eq!(prepared.len(), texts, "{prepared:?}");
        for sql in [begin, "PRAGMA main.schema_version", SELECT, "COMMIT"] {
            // SQLite prepares `BEGIN` again once, when it has read the schema.
            let (runs, again) = prepared[sql];
            assert!(runs == 5 && again <= 1, "{sql}: {runs} {again}");
        }
    }
}

#[test]
fn a_plan_cannot_borrow_the_statements_of_the_runtime() {
    let file = tempfile::NamedTempFile::new().unwrap();
    seed(file.path(), 1);
    let db = database(file.path());
    for control in ["BEGIN DEFERRED", "PRAGMA main.schema_version", "COMMIT"] {
        query(&db, SELECT).unwrap();
        // The session has just run the same text for itself.
        assert_eq!(
            query(&db, control).unwrap_err().to_string(),
            "invalid or disallowed transaction statement"
        );
        assert!(db.idle.lock().unwrap().is_empty());
    }
}

#[test]
fn a_warm_writer_waits_for_a_lock_only_until_its_deadline() {
    let file = tempfile::NamedTempFile::new().unwrap();
    seed(file.path(), 1);
    let db = database(file.path());
    assert_eq!(increment(&db, &Control::default()).unwrap(), 2);
    let admin = Connection::open(file.path()).unwrap();
    admin.execute_batch("BEGIN IMMEDIATE").unwrap();
    let mut control = Control::default();
    let start = Instant::now();
    let limit = Duration::from_millis(50);
    control.deadlines.push(Deadline::new(start + limit));
    assert_eq!(
        increment(&db, &control).unwrap_err().to_string(),
        "cannot start SQLite transaction"
    );
    assert!((limit..Duration::from_secs(5)).contains(&start.elapsed()));
    admin.execute_batch("COMMIT").unwrap();
    assert_eq!(increment(&db, &Control::default()).unwrap(), 3);
    assert_eq!(increment(&db, &Control::default()).unwrap(), 4);
}

#[test]
fn a_changed_schema_retires_every_cached_statement() {
    let file = tempfile::NamedTempFile::new().unwrap();
    seed(file.path(), 1);
    let db = database(file.path());
    for runs in 1..=3 {
        assert_eq!(query(&db, SELECT).unwrap(), (1, runs));
    }
    Connection::open(file.path())
        .unwrap()
        .execute_batch("DROP TABLE t; CREATE TABLE t(other, n); INSERT INTO t VALUES (8, 9)")
        .unwrap();
    for runs in 1..=3 {
        assert_eq!(query(&db, SELECT).unwrap(), (9, runs));
    }
    let idle = db.idle.lock().unwrap();
    assert_eq!(idle.len(), 1);
    assert!(idle[0].prepared().values().all(|counts| counts.0 == 3));
}

/// One inode under two names has two logs. The same file is not enough.
#[test]
fn another_directory_retires_a_session_even_for_the_same_inode() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let [one, two, link] = ["one", "two", "link"].map(|name| root.join(name));
    for dir in [&one, &two] {
        fs::create_dir(dir).unwrap();
    }
    seed(&one.join("db"), 1);
    fs::hard_link(one.join("db"), two.join("db")).unwrap();
    std::os::unix::fs::symlink(&one, &link).unwrap();
    let linked = database(&link.join("db"));
    let direct = database(&one.join("db"));
    for runs in 1..=2 {
        assert_eq!(query(&linked, SELECT).unwrap(), (1, runs));
        assert_eq!(query(&direct, SELECT).unwrap(), (1, runs));
    }
    // The policy's link leads to the other directory.
    fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink(&two, &link).unwrap();
    for runs in 1..=2 {
        assert_eq!(query(&linked, SELECT).unwrap(), (1, runs));
    }
    // The name that SQLite opened becomes a link.
    fs::rename(&one, root.join("old")).unwrap();
    std::os::unix::fs::symlink(&two, &one).unwrap();
    for runs in 1..=2 {
        assert_eq!(query(&direct, SELECT).unwrap(), (1, runs));
    }
}

#[test]
fn a_file_replaced_during_a_read_is_not_read_again() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let next = dir.path().join("next");
    seed(&path, 1);
    seed(&next, 2);
    let db = database(&path);
    let read = db.transact(
        &Control::default(),
        &[SELECT.into()],
        &[vec![]],
        |stmt, _, _| {
            fs::rename(&next, &path)?;
            Ok(stmt.query_row([], |r| r.get::<_, i64>(0))?)
        },
    );
    assert_eq!(read.unwrap(), 1);
    assert_eq!(query(&db, SELECT).unwrap(), (2, 1));
    assert_eq!(db.idle.lock().unwrap().len(), 1);
}

#[test]
#[ignore = "local SQLite throughput comparison"]
fn transaction_throughput() {
    let file = tempfile::NamedTempFile::new().unwrap();
    let db = database(file.path());
    Connection::open(file.path())
        .unwrap()
        .execute_batch(
            "CREATE TABLE fortunes(id INTEGER PRIMARY KEY, message TEXT);
         WITH RECURSIVE a(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM a WHERE n<12)
         INSERT INTO fortunes SELECT n, 'Fortune number ' || n FROM a",
        )
        .unwrap();
    let control = Control::default();
    for (name, sql, args, expected) in [
        (
            "point",
            "SELECT id,message FROM fortunes WHERE id=?1",
            vec![Sql::Integer(7)],
            1,
        ),
        ("fortunes", "SELECT id,message FROM fortunes", vec![], 12),
    ] {
        let plan = [sql.to_owned()];
        let params = [args];
        let run = |pooled: bool| {
            let start = Instant::now();
            for _ in 0..1000 {
                let rows = db
                    .transact(&control, &plan, &params, |stmt, args, _| {
                        let rows = stmt.query_map(params_from_iter(args), |row| {
                            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
                        })?;
                        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
                    })
                    .unwrap();
                assert_eq!(std::hint::black_box(rows).len(), expected);
                if !pooled {
                    db.idle.lock().unwrap().clear();
                }
            }
            start.elapsed().as_secs_f64()
        };
        let mut cold = Vec::new();
        let mut warm = Vec::new();
        for i in 0..5 {
            for pooled in [i % 2 == 0, i % 2 != 0] {
                db.idle.lock().unwrap().clear();
                let time = run(pooled);
                if pooled {
                    warm.push(time);
                } else {
                    cold.push(time);
                }
            }
        }
        cold.sort_by(f64::total_cmp);
        warm.sort_by(f64::total_cmp);
        eprintln!(
            "{name}: {:.0} vs {:.0} tx/s, {:.2}x",
            1000.0 / cold[2],
            1000.0 / warm[2],
            cold[2] / warm[2]
        );
    }
}

#[test]
fn bindings_are_cleared_and_fifo_eviction_finalizes_old_statements() {
    let file = tempfile::NamedTempFile::new().unwrap();
    seed(file.path(), 1);
    let db = database(file.path());
    let bound = |n| {
        db.transact(
            &Control::default(),
            &["SELECT ?1".into()],
            &[vec![Sql::Integer(n)]],
            |stmt, args, _| {
                assert_eq!(stmt.expanded_sql().as_deref(), Some("SELECT NULL"));
                let value = stmt.query_row(params_from_iter(args), |r| r.get::<_, i64>(0))?;
                Ok((value, stmt.get_status(StatementStatus::Run)))
            },
        )
    };
    assert_eq!(bound(7).unwrap(), (7, 1));
    assert_eq!(bound(9).unwrap(), (9, 2));
    for i in 0..32 {
        assert_eq!(query(&db, &format!("SELECT {i}")).unwrap(), (i, 1));
    }
    assert_eq!(bound(11).unwrap(), (11, 1));
}
