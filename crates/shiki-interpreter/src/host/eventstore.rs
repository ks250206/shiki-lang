//! The database name is supplied exclusively by the host. Commands share
//! parameterized statements and never accept SQL text from the application.
use super::{Control, Policy, Result, Value, files, int, string, text, web};
use shiki_syntax::{Literal, Span};
use store::{Answer, Command, transact};

mod store;

fn optional(v: Option<Value>) -> Result<Value> {
    Ok(Value::variant(
        if v.is_some() { "Some" } else { "None" },
        v.into_iter().collect(),
        Span::default(),
    )
    .map_err(|d| d.message)?)
}

impl Policy {
    pub(super) fn events(&self, ctrl: &Control, op: &str, a: &[Value]) -> Result<Value> {
        let command = match op {
            "EventStore.append" => Command::Append(text(&a[0]), a[1].integer(), text(&a[2])),
            "EventStore.read" => Command::Read(Some(text(&a[0])), a[1].integer(), a[2].integer()),
            "EventStore.subscribe" => Command::Read(None, a[0].integer(), a[1].integer()),
            "EventStore.save" => Command::Save(text(&a[0]), a[1].integer(), text(&a[2])),
            "EventStore.load" => Command::Load(text(&a[0])),
            "EventStore.put" => Command::Put(text(&a[0]), text(&a[1]), text(&a[2])),
            "EventStore.get" => Command::Get(text(&a[0]), text(&a[1])),
            "EventStore.remove" => Command::Remove(text(&a[0]), text(&a[1])),
            "EventStore.keys" => Command::Keys(text(&a[0]), text(&a[1]), a[2].integer()),
            _ => unreachable!("checked event store operation"),
        };
        let store = self.event_store.as_deref();
        match transact(store, self.timeout(), ctrl, op, command)? {
            Answer::Unit => Ok(Value::Lit(Literal::Unit)),
            Answer::Flag(found) => Ok(Value::Lit(Literal::Bool(found))),
            Answer::Added(version, position) => web::tuple(vec![int(version), int(position)]),
            Answer::Events(page) => web::list(
                page.into_iter()
                    .map(|(position, stream, version, body)| {
                        web::tuple(vec![
                            int(position),
                            string(stream),
                            int(version),
                            string(body),
                        ])
                    })
                    .collect::<Result<_>>()?,
            ),
            Answer::Snapshot(row) => optional(
                row.map(|(n, v)| web::tuple(vec![int(n), string(v)]))
                    .transpose()?,
            ),
            Answer::Document(data) => optional(data.map(string)),
            Answer::Keys(keys) => files::strings(keys),
        }
    }
}
