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
