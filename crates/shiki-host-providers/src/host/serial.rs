//! `Serial` devices of the policy. A call waits on the thread of its task
//! while another one runs the other tasks.
#[path = "../../../shiki-interpreter/src/host/serial/port.rs"]
mod port;

use super::{Bound, Control, LIMIT, Result};
use crate::op::{Args, Reply, Text, Work, document, entries};
use port::{Frame, Port};
use std::{sync::OnceLock, time::Duration};

#[derive(Default, serde::Deserialize)]
#[serde(default)]
struct Policy {
    serial_ports: Vec<String>,
    timeout_ms: Bound<10_000, 600_000>,
    receive_limit: Bound<LIMIT, 524_288>,
}
static POLICY: OnceLock<Policy> = OnceLock::new();

fn policy() -> &'static Policy {
    POLICY.get_or_init(Policy::default)
}

fn open(args: &Args<'_>, op: &str, frame: Frame<'_>, ms: i64) -> Result<Work> {
    let control = Control::new(args);
    let limit = Duration::from_millis(policy().timeout_ms.0 as u64);
    let device = (args.text(0)?, args.number(1)?);
    let cancelled = || control.cancelled();
    let ports = &policy().serial_ports;
    let port = control.blocking(|| Port::open(ports, op, device, frame, ms, limit, &cancelled))?;
    Ok(Work::Ready(Reply::handle(port)))
}

entries! {
    shiki_host_v2_serial_open => |args| {
        open(args, "Serial.open", Frame::default(), args.number(2)?)
    };
    shiki_host_v2_serial_open_with => |args| {
        let frame = Frame(args.number(2)?, args.text(3)?, args.number(4)?);
        open(args, "Serial.open_with", frame, args.number(5)?)
    };
    shiki_host_v2_serial_read => |args| {
        let port = args.resource::<Port>(0)?;
        let size = args.number(1)?;
        let control = Control::new(args);
        let max = policy().receive_limit.0;
        let data = control.blocking(|| port.read(size, max, &|| control.cancelled()))?;
        Ok(Work::Ready(Reply::body(data)))
    };
    shiki_host_v2_serial_write => |args| {
        let port = args.resource::<Port>(0)?;
        let control = Control::new(args);
        // As the interpreter names an element that is not a byte.
        let bytes = || args.bytes(1).map_err(|_| "byte outside 0..255".into());
        control.blocking(|| port.write(bytes, &|| control.cancelled()))?;
        Ok(Work::Ready(Reply::unit()))
    };
    shiki_host_v2_serial_close => |args| {
        args.resource::<Port>(0)?.close()?;
        Ok(Work::Ready(Reply::unit()))
    };
}

/// # Safety
/// Both texts are readable until the call returns. `error` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_serial_policy(
    json: Text,
    base: Text,
    error: *mut Text,
) -> u32 {
    // SAFETY: by this function's contract.
    unsafe {
        document(json, base, error, |policy, _| {
            POLICY.set(policy).map_err(|_| "policy already set".into())
        })
    }
}
