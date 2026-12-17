// Struct of arrays (ADR 0109): a sequence of struct rows kept as one
// Array value per field. Columns share their storage (Arc) with the arrays
// a program reads from them, and every write copies only a shared column,
// so `xs.x = ...` leaves the other columns untouched and never changes an
// alias or snapshot of `xs`.
//
// The row struct is learned from the first row: an empty Soa built by
// `Soa.new()` has no columns yet. Reading a column of it yields an empty
// array, which is what any column of an empty Soa holds.
use crate::array::Buffer;
use crate::value::{Step, Value};
use shiki_syntax::{Diagnostic, Fallible, Span};
use std::{collections::BTreeMap, sync::Arc};

/// Capacity hints larger than this are clamped: the hint never reserves
/// more memory than pushing that many rows would.
const MAX_CAPACITY_HINT: usize = 1 << 16;

#[derive(Clone, Default)]
pub struct Soa {
    /// The row struct's runtime name, empty until the first row is known.
    name: String,
    len: usize,
    /// Reserved rows for the first push (`Soa.with_capacity`).
    capacity: usize,
    /// One `Value::Array` of `len` items per field of the row struct.
    columns: BTreeMap<String, Value>,
}

fn empty_column() -> Value {
    Value::Array(Buffer::from(Vec::new()), 1)
}

impl Soa {
    pub fn value(self, span: Span) -> Fallible<Value> {
        let depth = Value::depth(self.columns.values(), span)?;
        Ok(Value::Soa(Arc::new(self), depth))
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub(crate) fn columns(&self) -> impl Iterator<Item = &Value> {
        self.columns.values()
    }

    pub(crate) fn column_count(&self) -> usize {
        self.columns.len()
    }

    /// `Soa.new()`, `Soa.with_capacity(n)`, `Soa.from_array(rows)` and
    /// `Soa.from_columns(S { f: column, .. })`.
    pub fn construct(op: &str, args: &[Value], span: Span) -> Fallible<Value> {
        match op {
            "Soa.with_capacity" => {
                let n = args[0].integer();
                if n < 0 {
                    return Err(Diagnostic::new(
                        "SHK-R007",
                        span,
                        format!("invalid capacity {n}"),
                    ));
                }
                Self {
                    capacity: (n as u64).min(MAX_CAPACITY_HINT as u64) as usize,
                    ..Self::default()
                }
                .value(span)
            }
            "Soa.from_array" => {
                let Value::Array(rows, _) = &args[0] else {
                    unreachable!("checked rows")
                };
                Self::from_rows(rows.iter().cloned(), rows.len(), span)?.value(span)
            }
            "Soa.from_columns" => Self::from_columns(&args[0], span)?.value(span),
            _ => Self::default().value(span),
        }
    }

    pub fn from_rows(rows: impl Iterator<Item = Value>, hint: usize, span: Span) -> Fallible<Self> {
        let mut columns: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        let mut name = String::new();
        let mut len = 0;
        for row in rows {
            let Value::Record(row_name, fields, _) = row else {
                unreachable!("checked struct row")
            };
            if len == 0 {
                name = row_name.to_string();
                for key in fields.keys() {
                    columns.insert(key.clone(), Vec::with_capacity(hint));
                }
            }
            for (key, value) in fields.iter() {
                columns
                    .get_mut(key)
                    .expect("checked field")
                    .push(value.clone());
            }
            len += 1;
        }
        let columns = columns
            .into_iter()
            .map(|(key, items)| Ok((key, Value::array(items, span)?)))
            .collect::<Fallible<_>>()?;
        Ok(Self {
            name,
            len,
            capacity: 0,
            columns,
        })
    }

    /// The evaluated `S { f: column, .. }`: a record whose fields are the
    /// columns. Every column must have the same length.
    fn from_columns(record: &Value, span: Span) -> Fallible<Self> {
        let Value::Record(name, fields, _) = record else {
            unreachable!("checked struct of columns")
        };
        let mut len = None;
        for (key, column) in fields.iter() {
            let n = column_len(column);
            match len {
                None => len = Some((key, n)),
                Some((first, m)) if m != n => {
                    return Err(Diagnostic::new(
                        "SHK-R007",
                        span,
                        format!(
                            "column '{key}' has length {n}, but column '{first}' has length {m}"
                        ),
                    ));
                }
                Some(_) => {}
            }
        }
        Ok(Self {
            name: name.to_string(),
            len: len.map_or(0, |(_, n)| n),
            capacity: 0,
            columns: fields.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        })
    }

    /// The column of `field`, sharing its storage.
    pub fn column(&self, field: &str) -> Value {
        self.columns
            .get(field)
            .cloned()
            .unwrap_or_else(empty_column)
    }

    pub(crate) fn column_ref(&self, field: &str) -> Option<&Value> {
        self.columns.get(field)
    }

    /// The column of `field` itself, for the interpreter's numeric loops,
    /// which move a column out and put it back with the same length.
    pub(crate) fn column_slot(&mut self, field: &str) -> Option<&mut Value> {
        self.columns.get_mut(field)
    }

    /// Row `i`, reassembled from one item of every column.
    pub fn row(&self, i: usize, span: Span) -> Fallible<Value> {
        let fields = self
            .columns
            .iter()
            .map(|(key, column)| {
                let Value::Array(items, _) = column else {
                    unreachable!("column")
                };
                (key.clone(), items.item(i))
            })
            .collect();
        Value::record(&self.name, fields, span)
    }

    pub fn at(&self, i: i64, span: Span) -> Fallible<Value> {
        let i = crate::array::offset(i, self.len, span)?;
        self.row(i, span)
    }

    pub fn rows(&self, span: Span) -> Fallible<Vec<Value>> {
        (0..self.len).map(|i| self.row(i, span)).collect()
    }

    fn learn(&mut self, row: &Value) {
        if !self.name.is_empty() || self.len != 0 {
            return;
        }
        let Value::Record(name, fields, _) = row else {
            unreachable!("checked struct row")
        };
        self.name = name.to_string();
        self.columns = fields.keys().map(|k| (k.clone(), empty_column())).collect();
    }

    /// Append a row in place, copying only the columns another value shares.
    pub fn push(&mut self, row: Value, span: Span) -> Fallible<()> {
        self.learn(&row);
        let Value::Record(_, fields, _) = row else {
            unreachable!("checked struct row")
        };
        let capacity = std::mem::take(&mut self.capacity);
        for (key, value) in fields.iter() {
            let Some(Value::Array(items, depth)) = self.columns.get_mut(key) else {
                unreachable!("checked field")
            };
            let item_depth = Value::depth(std::iter::once(value), span)?;
            items.push_with_capacity(value.clone(), capacity);
            *depth = (*depth).max(item_depth);
        }
        self.len += 1;
        Ok(())
    }

    /// Remove the last row, which the caller has read.
    pub fn truncate_last(&mut self) {
        self.len -= 1;
        for column in self.columns.values_mut() {
            let Value::Array(items, _) = column else {
                unreachable!("column")
            };
            items.truncate(self.len);
        }
    }

    /// `xs[i] = row`: one write per column.
    pub fn set_row(&mut self, i: i64, row: Value, span: Span) -> Fallible<()> {
        crate::array::offset(i, self.len, span)?;
        let Value::Record(_, fields, _) = row else {
            unreachable!("checked struct row")
        };
        for (key, value) in fields.iter() {
            self.columns
                .get_mut(key)
                .expect("checked field")
                .replace_item(i, value.clone(), span)?;
        }
        Ok(())
    }

    /// `xs.f = column`: the new column must keep every row.
    pub fn set_column(&mut self, field: &str, column: Value, span: Span) -> Fallible<()> {
        let n = column_len(&column);
        if n != self.len {
            return Err(Diagnostic::new(
                "SHK-R007",
                span,
                format!(
                    "column '{field}' has length {n}, but the struct of arrays has {} rows",
                    self.len
                ),
            ));
        }
        // An empty Soa that has not seen a row has no columns to replace.
        if let Some(slot) = self.columns.get_mut(field) {
            *slot = column;
        }
        Ok(())
    }

    /// Write through `path`, which starts inside this Soa.
    pub fn write_place(&mut self, path: &[Step<'_>], item: Value, span: Span) -> Fallible<()> {
        match path {
            [Step::Field(field)] => self.set_column(field, item, span),
            // `xs.f[i] = v` and deeper: mutate the existing column slot in
            // place when uniquely owned, so element writes stay O(1).
            [Step::Field(field), rest @ ..] => match self.columns.get_mut(*field) {
                Some(column) => column.write_place(rest, item, span),
                None => empty_column().write_place(rest, item, span),
            },
            [Step::Index(i, at)] => self.set_row(*i, item, *at),
            // `xs[i].f ...` is `xs.f[i] ...`: only that column is written.
            [Step::Index(i, at), Step::Field(field), rest @ ..] => {
                crate::array::offset(*i, self.len, *at)?;
                let mut steps = vec![Step::Index(*i, *at)];
                steps.extend_from_slice(rest);
                match self.columns.get_mut(*field) {
                    Some(column) => column.write_place(&steps, item, span),
                    None => empty_column().write_place(&steps, item, span),
                }
            }
            _ => unreachable!("checked place"),
        }
    }

    /// A projection read by an assignment's bounds check or compound
    /// operator: a column, or a row.
    pub fn read_step(&self, step: &Step<'_>) -> Fallible<std::borrow::Cow<'_, Value>> {
        use std::borrow::Cow;
        match step {
            Step::Field(field) => Ok(match self.column_ref(field) {
                Some(column) => Cow::Borrowed(column),
                None => Cow::Owned(empty_column()),
            }),
            Step::Index(i, span) => Ok(Cow::Owned(self.at(*i, *span)?)),
            Step::EnumKey(_) => unreachable!("checked place"),
        }
    }

    /// Equal rows in the same order. Columns are compared one at a time.
    pub fn same(&self, other: &Self) -> bool {
        self.len == other.len
            && (self.len == 0
                || self
                    .columns
                    .iter()
                    .all(|(key, column)| other.columns.get(key) == Some(column)))
    }

    pub fn depth(&self, span: Span) -> Fallible<usize> {
        Value::depth(self.columns.values(), span)
    }

    /// Receiver methods other than `iter` (ADR 0109).
    pub fn method(
        mut this: Arc<Self>,
        op: &str,
        mut args: Vec<Value>,
        span: Span,
    ) -> Fallible<Value> {
        use shiki_syntax::Literal;
        Ok(match op {
            "len" => Value::Lit(Literal::Int(this.len as i64)),
            "is_empty" => Value::Lit(Literal::Bool(this.is_empty())),
            "get" => {
                let row = usize::try_from(args[0].integer())
                    .ok()
                    .filter(|&i| i < this.len)
                    .map(|i| this.row(i, span))
                    .transpose()?;
                crate::operations::optional(row, span)?
            }
            "push" => {
                Arc::make_mut(&mut this).push(args.pop().unwrap(), span)?;
                let depth = this.depth(span)?;
                Value::Soa(this, depth)
            }
            "pop" => {
                if this.len == 0 {
                    return crate::operations::optional(None, span);
                }
                let last = this.row(this.len - 1, span)?;
                Arc::make_mut(&mut this).truncate_last();
                let depth = this.depth(span)?;
                let pair = Value::variant(
                    shiki_syntax::TUPLE,
                    vec![last, Value::Soa(this, depth)],
                    span,
                )?;
                crate::operations::optional(Some(pair), span)?
            }
            "to_array" => Value::array(this.rows(span)?, span)?,
            _ => unreachable!("checked Soa method {op}"),
        })
    }
}

fn column_len(column: &Value) -> usize {
    let Value::Array(items, _) = column else {
        unreachable!("checked column")
    };
    items.len()
}
