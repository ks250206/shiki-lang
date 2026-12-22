//! `Sql` on SQLite: pure queries on a private in-memory database and the
//! policy's approved transactions (ADR 0055). A call runs on the thread of
//! its task, borrows its arguments and copies each cell once.
use crate::{
    host::{Control, LIMIT, SqlPolicy, database},
    op::{Args, Cell, Reply, Result, Text, Work, document, entries},
};
use rusqlite::types::{Value as Sql, ValueRef};
use std::sync::OnceLock;

static POLICY: OnceLock<SqlPolicy> = OnceLock::new();

fn policy() -> &'static SqlPolicy {
    POLICY.get_or_init(SqlPolicy::default)
}

/// The row type of a query as its call site declares it: a line with the
/// record's name, then one line per field in the order the program stores
/// them. A field is `?` when it accepts NULL, a type letter and its name.
pub struct Schema<'a> {
    pub name: &'a str,
    pub fields: Vec<Field<'a>>,
    /// Field indices by name: columns are checked and read in this order.
    pub order: Vec<usize>,
}

pub struct Field<'a> {
    pub nullable: bool,
    /// `i`nt, `f`loat, `b`ool, `s`tring, `c`har, b`y`tes or `t`imestamp.
    pub kind: u8,
    pub name: &'a str,
}

impl<'a> Schema<'a> {
    pub fn parse(text: &'a str) -> Result<Self> {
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
                    name: &rest[1..],
                })
            })
            .collect::<Option<Vec<_>>>()
            .ok_or("invalid row schema")?;
        let mut order: Vec<_> = (0..fields.len()).collect();
        order.sort_by_key(|&i| fields[i].name);
        Ok(Self {
            name,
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

/// Decoded rows. Every text lies in one buffer.
#[derive(Default)]
pub struct Rows {
    pub cells: Vec<Cell>,
    pub count: usize,
    data: Vec<u8>,
}
// SAFETY: the texts of `cells` point into `data`, which moves with them.
unsafe impl Send for Rows {}

impl Rows {
    pub fn cell(kind: u32, number: i64, real: f64) -> Cell {
        Cell {
            kind,
            reserved: 0,
            number,
            real,
            text: Text {
                data: std::ptr::null(),
                len: 0,
            },
        }
    }
    /// The offset of the text, until `seal` turns it into an address.
    pub fn text(&mut self, kind: u32, text: &[u8]) -> Cell {
        let mut cell = Self::cell(kind, self.data.len() as i64, 0.0);
        cell.text.len = text.len() as u64;
        self.data.extend_from_slice(text);
        cell
    }
    pub fn push(&mut self, row: impl IntoIterator<Item = Cell>) {
        self.cells.extend(row);
        self.count += 1;
    }
    /// The buffer no longer grows.
    pub fn seal(mut self) -> Reply {
        for cell in &mut self.cells {
            if matches!(cell.kind, Cell::TEXT | Cell::BYTES) {
                cell.text.data = self.data[cell.number as usize..].as_ptr();
            }
        }
        Reply::rows(self)
    }
}

pub fn character(text: &str) -> Option<Cell> {
    let mut chars = text.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) => Some(Rows::cell(Cell::INT, i64::from(u32::from(c)), 0.0)),
        _ => None,
    }
}

fn scalar(field: &Field<'_>, value: ValueRef<'_>, rows: &mut Rows) -> Result<Cell> {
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
    schema: &Schema<'_>,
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
