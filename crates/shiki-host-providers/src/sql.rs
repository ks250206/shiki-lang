//! `Sql` on SQLite: pure queries on a private in-memory database and the
//! policy's approved transactions (ADR 0055). A call runs on the thread of
//! its task, borrows its arguments and copies each cell once.
use crate::{
    host::{Control, LIMIT, SqlPolicy, database},
    op::{Args, Cell, Reply, Result, Text, Work, document, entries},
    rows::Rows,
};
use rusqlite::types::{Value as Sql, ValueRef};
use std::{
    cell::RefCell,
    collections::VecDeque,
    sync::{Arc, OnceLock, RwLock},
};

static POLICY: OnceLock<SqlPolicy> = OnceLock::new();

fn policy() -> &'static SqlPolicy {
    POLICY.get_or_init(SqlPolicy::default)
}

/// The row type of a query as its call site declares it: a line with the
/// record's name, then one line per field in the order the program stores
/// them. A field is `?` when it accepts NULL, a type letter and its name.
pub struct Schema {
    pub name: String,
    pub fields: Vec<Field>,
    /// Field indices by name: columns are checked and read in this order.
    pub order: Vec<usize>,
}

pub struct Field {
    pub nullable: bool,
    /// `i`nt, `f`loat, `b`ool, `s`tring, `c`har, b`y`tes or `t`imestamp.
    pub kind: u8,
    pub name: String,
}

/// Parsed schemas by their text, the oldest first. Only an equal text is a hit.
struct Schemas {
    limit: usize,
    entries: VecDeque<(Box<str>, Arc<Schema>)>,
}

impl Schemas {
    const fn new(limit: usize) -> Self {
        Self {
            limit,
            entries: VecDeque::new(),
        }
    }

    fn get(&self, text: &str) -> Option<Arc<Schema>> {
        let mut entries = self.entries.iter();
        let (_, schema) = entries.find(|(key, _)| **key == *text)?;
        Some(Arc::clone(schema))
    }

    fn insert(&mut self, text: &str, schema: &Arc<Schema>) {
        if self.entries.len() == self.limit {
            self.entries.pop_front();
        }
        self.entries.push_back((text.into(), Arc::clone(schema)));
    }
}

/// The schemas of the process, and of each thread in front of them.
const SHARED: usize = 64;
const LOCAL: usize = 8;
/// A thread keeps no longer texts, so it holds a few KiB at most.
const LOCAL_TEXT: usize = 1024;

static SCHEMAS: RwLock<Schemas> = RwLock::new(Schemas::new(SHARED));
thread_local! {
    static RECENT: RefCell<Schemas> = const { RefCell::new(Schemas::new(LOCAL)) };
}

impl Schema {
    /// A call site passes the same text every time. Its thread finds the
    /// schema without a lock that other threads use.
    pub fn parse(text: &str) -> Result<Arc<Self>> {
        // The thread may be ending, and then has no cache of its own.
        if let Ok(Some(schema)) = RECENT.try_with(|recent| recent.borrow().get(text)) {
            return Ok(schema);
        }
        let schema = Self::shared(&SCHEMAS, text)?;
        if text.len() <= LOCAL_TEXT {
            let _ = RECENT.try_with(|recent| recent.borrow_mut().insert(text, &schema));
        }
        Ok(schema)
    }

    fn shared(schemas: &RwLock<Schemas>, text: &str) -> Result<Arc<Self>> {
        if let Some(schema) = schemas.read().unwrap().get(text) {
            return Ok(schema);
        }
        // Parse outside the lock. Oversized schemas retain the same diagnostics
        // and never occupy a slot in the process-wide FIFO.
        let schema = Arc::new(Self::decode(text)?);
        if text.len() <= LIMIT {
            let mut schemas = schemas.write().unwrap();
            if let Some(existing) = schemas.get(text) {
                return Ok(existing);
            }
            schemas.insert(text, &schema);
        }
        Ok(schema)
    }

    fn decode(text: &str) -> Result<Self> {
        let mut lines = text.lines();
        let name = lines.next().unwrap_or_default();
        let fields = lines
            .map(|line| {
                let (nullable, rest) = match line.strip_prefix('?') {
                    Some(rest) => (true, rest),
                    None => (false, line),
                };
                let kind = *rest.as_bytes().first().filter(|k| b"ifbscyt".contains(k))?;
                Some(Field {
                    nullable,
                    kind,
                    name: rest[1..].to_owned(),
                })
            })
            .collect::<Option<Vec<_>>>()
            .ok_or("invalid row schema")?;
        let mut order: Vec<_> = (0..fields.len()).collect();
        order.sort_by_key(|&i| fields[i].name.as_str());
        Ok(Self {
            name: name.to_owned(),
            fields,
            order,
        })
    }

    /// The column of each field, by field index.
    pub fn columns<'c>(
        &self,
        names: impl Iterator<Item = &'c str>,
        error: impl Fn(&str, &str) -> String,
    ) -> Result<Vec<usize>> {
        let mut columns = vec![usize::MAX; self.fields.len()];
        for (i, name) in names.enumerate() {
            let field = self.fields.iter().position(|f| f.name == name);
            let field = field.ok_or_else(|| error("unknown", name))?;
            if columns[field] != usize::MAX {
                return Err(error("duplicate", name).into());
            }
            columns[field] = i;
        }
        if columns.contains(&usize::MAX) {
            return Err(error("missing", "").into());
        }
        Ok(columns)
    }
}

pub fn character(text: &str) -> Option<Cell> {
    let mut chars = text.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) => Some(Rows::cell(Cell::INT, i64::from(u32::from(c)), 0.0)),
        _ => None,
    }
}

fn scalar(field: &Field, value: ValueRef<'_>, rows: &mut Rows) -> Result<Cell> {
    Ok(match (field.kind, value) {
        (_, ValueRef::Null) if field.nullable => Rows::cell(Cell::NULL, 0, 0.0),
        (b'y', ValueRef::Blob(bytes)) => rows.text(Cell::BYTES, bytes),
        (b'i', ValueRef::Integer(n)) => Rows::cell(Cell::INT, n, 0.0),
        (b'b', ValueRef::Integer(n @ (0 | 1))) => Rows::cell(Cell::BOOL, n, 0.0),
        (b'f', ValueRef::Real(n)) if n.is_finite() => Rows::cell(Cell::REAL, 0, n),
        (b's', ValueRef::Text(bytes)) => {
            rows.text(Cell::TEXT, std::str::from_utf8(bytes)?.as_bytes())
        }
        (b'c', ValueRef::Text(bytes)) => {
            character(std::str::from_utf8(bytes)?).ok_or("expected one character")?
        }
        _ => return Err("invalid SQL column type or value".into()),
    })
}

fn read(
    statement: &mut rusqlite::Statement<'_>,
    args: &[Sql],
    schema: &Schema,
    control: &Control,
) -> Result<Reply> {
    let columns = schema.columns(statement.column_names(), |what, _| {
        format!("{what} SQL column")
    })?;
    let mut found = statement.query(rusqlite::params_from_iter(args))?;
    let mut rows = Rows::with_width(columns.len());
    let mut budget = LIMIT;
    let mut line = vec![Rows::cell(Cell::NULL, 0, 0.0); columns.len()];
    let mut charge = |n: usize| -> Result<()> {
        let rest = budget.checked_sub(n);
        budget = rest.ok_or("SQL result exceeds 64 KiB")?;
        Ok(())
    };
    while let Some(row) = found.next()? {
        if control.cancelled() {
            return Err("SQL query cancelled".into());
        }
        charge(schema.name.len())?;
        for &i in &schema.order {
            let field = &schema.fields[i];
            let value = row.get_ref(columns[i])?;
            let size = match value {
                ValueRef::Text(s) | ValueRef::Blob(s) => s.len(),
                _ => 8,
            };
            charge(field.name.len() + size)?;
            line[i] = scalar(field, value, &mut rows)
                .map_err(|e| format!("column {}: {e}", field.name))?;
        }
        rows.push(line.iter().copied());
    }
    Ok(rows.seal())
}

/// The parameters of one statement. `typed` ones share a budget of 64 KiB.
fn parameters(args: &Args<'_>, cells: &[Cell], typed: bool) -> Result<Vec<Sql>> {
    if typed && cells.len() > 256 {
        return Err("too many SQL parameters".into());
    }
    let mut budget = LIMIT;
    cells
        .iter()
        .map(|cell| {
            let size = match cell.kind {
                Cell::NULL => 0,
                Cell::TEXT | Cell::BYTES => cell.text.len as usize,
                _ => 8,
            };
            if typed {
                let rest = budget.checked_sub(size);
                budget = rest.ok_or("SQL parameters exceed 64 KiB")?;
            }
            Ok(match cell.kind {
                Cell::NULL => Sql::Null,
                Cell::INT | Cell::BOOL => Sql::Integer(cell.number),
                Cell::REAL if cell.real.is_finite() => Sql::Real(cell.real),
                Cell::TEXT => Sql::Text(std::str::from_utf8(args.text_of(cell)?)?.to_owned()),
                Cell::BYTES => Sql::Blob(args.text_of(cell)?.to_vec()),
                _ => return Err("invalid SQL parameter, expected finite value".into()),
            })
        })
        .collect()
}

fn query(args: &Args<'_>, op: &str, typed: bool) -> Result<Work> {
    if !policy().sqlite {
        return Err(format!("permission denied: {op}").into());
    }
    let params = parameters(args, args.cells(1)?, typed)?;
    let control = Control::new(args);
    let db = database::memory(&control)?;
    let sql = args.text(0)?;
    if !args.has(2) {
        return database::single(&db, sql, &params).map(|n| Work::Ready(Reply::number(n)));
    }
    let mut statement = database::readable(&db, sql)?;
    let schema = Schema::parse(args.text(2)?)?;
    read(&mut statement, &params, &schema, &control).map(Work::Ready)
}

fn transaction(args: &Args<'_>, typed: bool) -> Result<Work> {
    let schema = Schema::parse(args.text(2)?)?;
    let cells = args.cells(1)?;
    // Each list ends with a sentinel, which is cut off below.
    if cells.last().is_some_and(|c| c.kind != Cell::END) {
        return Err("invalid SQL parameter list".into());
    }
    let params = |statements: usize| -> Result<Vec<Vec<Sql>>> {
        let parts = cells.split_inclusive(|c| c.kind == Cell::END);
        let parts = parts.map(|part| &part[..part.len() - 1]);
        if typed && statements == 1 {
            // The tuple is the parameter list of the only statement.
            if args.number(1)? == 0 {
                return Err("invalid SQL parameter, expected finite value".into());
            }
            return Ok(vec![parameters(
                args,
                &parts.collect::<Vec<_>>().concat(),
                true,
            )?]);
        }
        if typed && parts.clone().count() == 1 {
            return Err("expected a parameter tuple for the transaction".into());
        }
        parts.map(|part| parameters(args, part, typed)).collect()
    };
    policy()
        .run(
            &Control::new(args),
            args.text(0)?,
            typed,
            params,
            |statement, params, control| read(statement, params, &schema, control),
        )
        .map(Work::Ready)
}

entries! {
    shiki_host_v2_sql_query_int => |args| query(args, "Sql.query_int", false);
    shiki_host_v2_sql_query => |args| query(args, "Sql.query", false);
    shiki_host_v2_sql_query_params => |args| query(args, "Sql.query_params", true);
    shiki_host_v2_sql_transaction => |args| transaction(args, false);
    shiki_host_v2_sql_transaction_params => |args| transaction(args, true);
}

/// # Safety
/// Both texts are readable until the call returns. `error` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_sql_policy(json: Text, base: Text, error: *mut Text) -> u32 {
    // SAFETY: by this function's contract.
    unsafe {
        document(json, base, error, |mut policy: SqlPolicy, base| {
            policy.resolve(base)?;
            POLICY.set(policy).map_err(|_| "policy already set".into())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_owns_names_and_shares_only_exact_successes() {
        let mut source = String::from("Result\n?svalue\niid");
        let schema = Schema::parse(&source).unwrap();
        source.clear();
        assert_eq!(schema.name, "Result");
        assert_eq!(schema.fields[0].name, "value");
        assert!(schema.fields[0].nullable);
        assert_eq!(schema.order, [1, 0]);
        let other = std::thread::spawn(|| Schema::parse("Result\n?svalue\niid").unwrap())
            .join()
            .unwrap();
        assert!(Arc::ptr_eq(&schema, &other));
        assert!(!Arc::ptr_eq(
            &schema,
            &Schema::parse("Result\nsvalue\niid").unwrap()
        ));
        for bad in ["R\n?", "R\n\n", "R\nxx", "R\n?λ", "R\niok\n!bad"] {
            for _ in 0..2 {
                assert_eq!(
                    Schema::parse(bad).err().unwrap().to_string(),
                    "invalid row schema"
                );
            }
        }
    }

    #[test]
    fn schema_caches_stay_bounded_under_concurrent_lookups() {
        let cache = RwLock::new(Schemas::new(SHARED));
        let text = |n: usize| format!("Row{n}\niid\n?sname{n}");
        let barrier = std::sync::Barrier::new(8);
        std::thread::scope(|scope| {
            for thread in 0..8 {
                let (cache, barrier) = (&cache, &barrier);
                scope.spawn(move || {
                    barrier.wait();
                    // More texts than slots, in a different order per thread,
                    // between lookups of one that every thread wants.
                    for i in 0..1000 {
                        let n = (i * (2 * thread + 1)) % (3 * SHARED);
                        for n in [n, 0] {
                            let schema = Schema::shared(cache, &text(n)).unwrap();
                            assert_eq!(schema.name, format!("Row{n}"));
                            assert_eq!(schema.fields[1].name, format!("name{n}"));
                        }
                        assert!(Schema::shared(cache, "Row\n!bad").is_err());
                        assert!(cache.read().unwrap().entries.len() <= SHARED);
                    }
                });
            }
        });
        let cache = cache.into_inner().unwrap();
        assert_eq!(cache.entries.len(), SHARED);
        let keys: std::collections::BTreeSet<_> = cache.entries.iter().map(|e| &e.0).collect();
        assert_eq!(keys.len(), SHARED);
    }

    #[test]
    fn a_thread_keeps_few_and_short_schemas() {
        let recent = || RECENT.with(|recent| recent.borrow().entries.len());
        // A thread of its own starts with an empty cache.
        let check = move || {
            for n in 0..2 * LOCAL {
                let text = format!("Local{n}\niid");
                let first = Schema::parse(&text).unwrap();
                assert!(Arc::ptr_eq(&first, &Schema::parse(&text).unwrap()));
                assert_eq!(recent(), LOCAL.min(n + 1));
            }
            let long = format!("Long\ni{}", "x".repeat(LOCAL_TEXT));
            let first = Schema::parse(&long).unwrap();
            assert!(RECENT.with(|recent| recent.borrow().get(&long).is_none()));
            assert!(Arc::ptr_eq(&first, &Schema::parse(&long).unwrap()));
            // Too long for either cache, and still parsed.
            let huge = format!("Huge\ni{}", "x".repeat(LIMIT));
            let first = Schema::parse(&huge).unwrap();
            let second = Schema::parse(&huge).unwrap();
            assert!(!Arc::ptr_eq(&first, &second));
            assert!(Schema::parse("Local\n!bad").is_err());
            assert_eq!(recent(), LOCAL);
        };
        std::thread::spawn(check).join().unwrap();
    }

    #[test]
    fn a_warm_transaction_still_checks_names_parameters_and_columns() {
        let file = tempfile::NamedTempFile::new().unwrap();
        rusqlite::Connection::open(file.path())
            .unwrap()
            .execute_batch("CREATE TABLE t(id INTEGER, body TEXT); INSERT INTO t VALUES (1, 'a')")
            .unwrap();
        let policy: SqlPolicy = serde_json::from_value(serde_json::json!({
            "database": {"path": file.path(), "transactions": {
                "read": ["SELECT id, body FROM t WHERE id=?1"],
            }}
        }))
        .unwrap();
        let run = |name: &str, params: Vec<Sql>, schema: &str| {
            let schema = Schema::parse(schema)?;
            let params = |_| Ok(vec![params]);
            policy
                .run(&Control::default(), name, false, params, |stmt, a, c| {
                    read(stmt, a, &schema, c)
                })
                .map(|reply| reply.rows.unwrap().count)
        };
        let row = "Row\niid\nsbody";
        let one = || vec![Sql::Integer(1)];
        for (name, params, schema, error) in [
            ("other", one(), row, "permission denied: Sql.transaction"),
            (
                "read",
                vec![],
                row,
                "expected positional SQL parameters matching the statement",
            ),
            (
                "read",
                vec![Sql::Integer(1); 257],
                row,
                "invalid transaction plan or parameter count",
            ),
            ("read", one(), "Row\niid", "unknown SQL column"),
            (
                "read",
                one(),
                "Row\niid\nibody",
                "column body: invalid SQL column type or value",
            ),
            ("read", one(), "Row\n!bad", "invalid row schema"),
        ] {
            assert_eq!(run("read", one(), row).unwrap(), 1);
            assert_eq!(run("read", vec![Sql::Integer(2)], row).unwrap(), 0);
            let found = run(name, params, schema).err().map(|e| e.to_string());
            assert_eq!(found.as_deref(), Some(error));
        }
    }

    #[test]
    fn cached_query_checks_the_result_budget_on_every_call() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let admin = rusqlite::Connection::open(file.path()).unwrap();
        admin
            .execute_batch("CREATE TABLE t(body TEXT); INSERT INTO t VALUES ('small')")
            .unwrap();
        let policy: SqlPolicy = serde_json::from_value(serde_json::json!({
            "database": {"path": file.path(), "transactions": {"read": ["SELECT body FROM t"]}}
        }))
        .unwrap();
        let schema = Schema::parse("Row\nsbody").unwrap();
        let run = || {
            policy.run(
                &Control::default(),
                "read",
                false,
                |_| Ok(vec![vec![]]),
                |stmt, args, control| read(stmt, args, &schema, control),
            )
        };
        run().unwrap();
        run().unwrap();
        admin
            .execute_batch("INSERT INTO t VALUES (printf('%040000d', 1)), (printf('%040000d', 2))")
            .unwrap();
        assert_eq!(
            run().err().unwrap().to_string(),
            "SQL result exceeds 64 KiB"
        );
    }

    fn check_external_ddl(populated: bool) {
        let file = tempfile::NamedTempFile::new().unwrap();
        let admin = rusqlite::Connection::open(file.path()).unwrap();
        admin
            .execute_batch("CREATE TABLE u(id INTEGER, email TEXT)")
            .unwrap();
        if populated {
            admin
                .execute_batch("INSERT INTO u VALUES (1, 'mail')")
                .unwrap();
        }
        let policy: SqlPolicy = serde_json::from_value(serde_json::json!({
            "database": {"path": file.path(), "transactions": {"read": ["SELECT * FROM u"]}}
        }))
        .unwrap();
        let schema = Schema::parse("User\niid\nsemail").unwrap();
        let run = || {
            policy.run(
                &Control::default(),
                "read",
                false,
                |_| Ok(vec![vec![]]),
                |stmt, args, control| read(stmt, args, &schema, control),
            )
        };
        run().unwrap();
        run().unwrap();
        admin
            .execute_batch(
                "BEGIN;
            ALTER TABLE u RENAME TO old_u;
            CREATE TABLE u(id INTEGER, hash TEXT, email TEXT);
            INSERT INTO u SELECT id, 'private', email FROM old_u;
            DROP TABLE old_u;
            COMMIT",
            )
            .unwrap();
        // The first call must validate names before decoding any new rows.
        assert_eq!(
            run().err().map(|e| e.to_string()).as_deref(),
            Some("unknown SQL column")
        );
    }

    #[test]
    fn external_ddl_cannot_return_hash_as_email() {
        check_external_ddl(true);
    }

    #[test]
    fn external_ddl_revalidates_even_empty_results() {
        check_external_ddl(false);
    }
}
