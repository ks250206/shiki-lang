//! `EventStore` on the SQLite file of the policy. A call runs on the thread
//! of its task, like `Sql`.
#[path = "../../../shiki-interpreter/src/host/eventstore/store.rs"]
mod store;

use super::{Bound, Control, Result};
use crate::{
    op::{Args, Cell, Reply, Text, Work, document, entries},
    rows::Rows,
};
use std::{path::PathBuf, sync::OnceLock, time::Duration};
use store::{Answer, Command, transact};

#[derive(Default, serde::Deserialize)]
#[serde(default)]
struct Policy {
    event_store: Option<PathBuf>,
    timeout_ms: Bound<10_000, 600_000>,
}
static POLICY: OnceLock<Policy> = OnceLock::new();

fn run(args: &Args<'_>, op: &str, command: Command<'_>) -> Result<Work> {
    let policy = POLICY.get_or_init(Policy::default);
    let timeout = Duration::from_millis(policy.timeout_ms.0 as u64);
    let store = policy.event_store.as_deref();
    let answer = transact(store, timeout, &Control::new(args), op, command)?;
    let int = |n| Rows::cell(Cell::INT, n, 0.0);
    let mut rows = Rows::default();
    Ok(Work::Ready(match answer {
        Answer::Unit => Reply::unit(),
        Answer::Flag(found) => Reply::flag(found),
        Answer::Document(None) => Reply::unit(),
        Answer::Document(Some(text)) => Reply::body(text),
        Answer::Added(version, position) => {
            rows.push([int(version), int(position)]);
            rows.seal()
        }
        Answer::Snapshot(row) => {
            if let Some((version, body)) = row {
                let body = rows.text(Cell::TEXT, body.as_bytes());
                rows.push([int(version), body]);
            }
            rows.seal()
        }
        Answer::Events(page) => {
            for (position, stream, version, body) in page {
                let stream = rows.text(Cell::TEXT, stream.as_bytes());
                let body = rows.text(Cell::TEXT, body.as_bytes());
                rows.push([int(position), stream, int(version), body]);
            }
            rows.seal()
        }
        Answer::Keys(keys) => {
            let mut reply = Reply::unit();
            keys.iter().for_each(|key| reply.push(key.as_bytes()));
            reply
        }
    }))
}

entries! {
    shiki_host_v2_event_append => |a| {
        run(a, "EventStore.append", Command::Append(a.text(0)?, a.number(1)?, a.text(2)?))
    };
    shiki_host_v2_event_read => |a| {
        run(a, "EventStore.read", Command::Read(Some(a.text(0)?), a.number(1)?, a.number(2)?))
    };
    shiki_host_v2_event_subscribe => |a| {
        run(a, "EventStore.subscribe", Command::Read(None, a.number(0)?, a.number(1)?))
    };
    shiki_host_v2_event_save => |a| {
        run(a, "EventStore.save", Command::Save(a.text(0)?, a.number(1)?, a.text(2)?))
    };
    shiki_host_v2_event_load => |a| run(a, "EventStore.load", Command::Load(a.text(0)?));
    shiki_host_v2_event_put => |a| {
        run(a, "EventStore.put", Command::Put(a.text(0)?, a.text(1)?, a.text(2)?))
    };
    shiki_host_v2_event_get => |a| {
        run(a, "EventStore.get", Command::Get(a.text(0)?, a.text(1)?))
    };
    shiki_host_v2_event_remove => |a| {
        run(a, "EventStore.remove", Command::Remove(a.text(0)?, a.text(1)?))
    };
    shiki_host_v2_event_keys => |a| {
        run(a, "EventStore.keys", Command::Keys(a.text(0)?, a.text(1)?, a.number(2)?))
    };
}

/// # Safety
/// Both texts are readable until the call returns. `error` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_event_policy(
    json: Text,
    base: Text,
    error: *mut Text,
) -> u32 {
    // SAFETY: by this function's contract.
    unsafe {
        document(json, base, error, |mut policy: Policy, base| {
            if let Some(path) = &mut policy.event_store {
                *path = std::path::absolute(base.join(&*path))?;
            }
            POLICY.set(policy).map_err(|_| "policy already set".into())
        })
    }
}
