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
    collections::VecDeque,
    sync::{Arc, Mutex, OnceLock},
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

#[derive(Default)]
struct Schemas(VecDeque<(String, Arc<Schema>)>);

impl Schema {
    pub fn parse(text: &str) -> Result<Arc<Self>> {
        static CACHE: Mutex<Schemas> = Mutex::new(Schemas(VecDeque::new()));
        let lookup = |cache: &Schemas| {
            cache
                .0
                .iter()
                .find(|(key, _)| key == text)
                .map(|(_, schema)| Arc::clone(schema))
        };
        if let Some(schema) = lookup(&CACHE.lock().unwrap()) {
            return Ok(schema);
        }
        // Parse outside the lock. Oversized schemas retain the same diagnostics
        // and never occupy a slot in the process-wide FIFO.
        let schema = Arc::new(Self::decode(text)?);
        if text.len() <= LIMIT {
            let mut cache = CACHE.lock().unwrap();
            if let Some(existing) = lookup(&cache) {
                return Ok(existing);
            }
            if cache.0.len() == 64 {
                cache.0.pop_front();
            }
            cache.0.push_back((text.to_owned(), schema.clone()));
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
    let mut rows = Rows::default();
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
