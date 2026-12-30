//! One policy-owned SQLite file. Guests choose a complete approved plan and
//! supply only typed positional values. No path or SQL comes from the guest.
mod guard;
use super::{Control, LIMIT, Result, Shape, Value, array, array_buffer, structured};
pub(super) use guard::{
    Database, Idle, Owner, authorize, checkout, interruptible, memory, open, readable, single,
};
use rusqlite::types::Value as Sql;
use shiki_syntax::{Literal, TUPLE};

impl Database {
    pub(super) fn run(
        &self,
        control: &Control,
        name: &str,
        params: &Value,
        typed: bool,
        shape: &Shape,
    ) -> Result<Value> {
        let plan = self.plan(name)?;
        let statements = if !typed {
            array(params)
        } else if plan.len() == 1 {
            std::slice::from_ref(params)
        } else if let Value::Variant(tag, fields, _) = params
            && tag == TUPLE
        {
            fields
        } else {
            return Err("expected a parameter tuple for the transaction".into());
        };
        if !guard::valid(plan, statements.len())
            || !typed && statements.iter().any(|v| array_buffer(v).len() > 256)
        {
            return Err("invalid transaction plan or parameter count".into());
        }
        let params = statements
            .iter()
            .map(|args| parameters(args, typed))
            .collect::<Result<Vec<_>>>()?;
        self.transact(control, plan, &params, |stmt, args, control| {
            structured::rows(stmt, args, shape, control)
        })
    }
}

pub(super) fn parameters(input: &Value, typed: bool) -> Result<Vec<Sql>> {
    if !typed
        && let crate::array::Buffer::Packed(p) = array_buffer(input)
        && p.kind == crate::array::Kind::Int
    {
        return Ok(p
            .data
            .iter()
            .map(|&word| Sql::Integer(word as i64))
            .collect());
    }
    let values = match input {
        _ if !typed => array(input),
        Value::Lit(Literal::Unit) => &[],
        Value::Variant(tag, items, _) if tag == TUPLE => items.as_ref(),
        _ => std::slice::from_ref(input),
    };
    if typed && values.len() > 256 {
        return Err("too many SQL parameters".into());
    }
    let mut remaining = LIMIT;
    values
        .iter()
        .map(|v| {
            let v = match v {
                Value::Variant(tag, _, _) if tag == "None" => return Ok(Sql::Null),
                Value::Variant(tag, items, _) if tag == "Some" => &items[0],
                _ => v,
            };
            let charge = match v {
                Value::Lit(Literal::String(s)) => s.len(),
                Value::Array(items, _) => items.len(),
                _ => 8,
            };
            if typed {
                remaining = remaining
                    .checked_sub(charge)
                    .ok_or("SQL parameters exceed 64 KiB")?;
            }
            Ok(match v {
                Value::Lit(Literal::Int(i)) => Sql::Integer(*i),
                Value::Lit(Literal::Bool(b)) => Sql::Integer(i64::from(*b)),
                Value::Lit(Literal::Float(f)) if f.is_finite() => Sql::Real(*f),
                Value::Lit(Literal::String(s)) => Sql::Text(s.as_str().to_owned()),
                Value::Array(..) => Sql::Blob(crate::standard::bytes(v)?),
                _ => return Err("invalid SQL parameter, expected finite value".into()),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::{
        Connection,
        hooks::{AuthAction, AuthContext},
    };
    use std::{
        collections::BTreeMap,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };

    #[test]
    fn consecutive_writes_prepare_once_and_release_the_statement() {
        let mut db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE t (n INTEGER); INSERT INTO t VALUES (0)")
            .unwrap();
        // SQLite calls the authorizer at prepare time, not once per binding.
        let prepares = Arc::new(AtomicUsize::new(0));
        let count = prepares.clone();
        db.authorizer(Some(move |ctx: AuthContext<'_>| {
            if matches!(ctx.action, AuthAction::Update { .. }) {
                count.fetch_add(1, Ordering::Relaxed);
            }
            authorize(ctx, false)
        }))
        .unwrap();
        let update = "UPDATE t SET n = n + ?1";
        let plan = [update.into(), update.into(), "SELECT n FROM t".into()];
        let params = [vec![Sql::Integer(3)], vec![Sql::Integer(4)], vec![]];
        let shape = Shape::Array(Box::new(Shape::Record(
            "Row".into(),
            BTreeMap::from([("n".into(), Shape::Int)]),
            Box::default(),
        )));
        let rows = guard::execute(
            db,
            &plan,
            &params,
            &Control::default(),
            |stmt, args, control| structured::rows(stmt, args, &shape, control),
        )
        .unwrap();
        assert_eq!(rows.to_string(), "[Row { n: 7 }]");
        assert_eq!(prepares.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn idle_database_releases_every_task_hook() {
        let file = tempfile::NamedTempFile::new().unwrap();
        Connection::open(file.path())
            .unwrap()
            .execute_batch("CREATE TABLE t(n)")
            .unwrap();
        let db: Database = serde_json::from_value(serde_json::json!({
            "path": file.path(), "transactions": {"read": ["SELECT 1"]}
        }))
        .unwrap();
        for fail in [false, false, true] {
            let control = Control::default();
            let count = Arc::strong_count(&control.ready);
            let result = db.transact(
                &control,
                db.plan("read").unwrap(),
                &[vec![]],
                |stmt, _, _| {
                    if fail {
                        return Err("decode failed".into());
                    }
                    Ok(stmt.query_row([], |r| r.get::<_, i64>(0))?)
                },
            );
            assert_eq!(result.is_err(), fail);
            assert_eq!(Arc::strong_count(&control.ready), count);
        }
    }
}
