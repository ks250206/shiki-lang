//! Only handles returned by an explicitly granted open can reach the device.
use super::{Control, Policy, Result, Value, sync::handle, text};
use crate::standard;
use port::{Frame, Port};
use shiki_syntax::Literal;
use std::sync::Arc;

mod port;

impl Policy {
    pub(super) fn serial_op(&self, ctrl: &Control, op: &str, a: &[Value]) -> Result<Value> {
        let cancelled = || ctrl.cancelled();
        let unit = Value::Lit(Literal::Unit);
        match op {
            "Serial.open" | "Serial.open_with" => {
                let frame = if op == "Serial.open_with" {
                    Frame(a[2].integer(), text(&a[3]), a[4].integer())
                } else {
                    Frame::default()
                };
                let ms = a.last().expect("checked serial timeout").integer();
                let port = Port::open(
                    &self.serial_ports,
                    op,
                    (text(&a[0]), a[1].integer()),
                    frame,
                    ms,
                    self.timeout(),
                    &cancelled,
                )?;
                Ok(Value::Handle("SerialPort", Arc::new(port)))
            }
            "Serial.close" => handle::<Port>(&a[0]).close().map(|()| unit),
            "Serial.read" => {
                let max = self.receive_limit.0.min(standard::BYTE_LIMIT);
                let data = handle::<Port>(&a[0]).read(a[1].integer(), max, &cancelled)?;
                standard::array(data).map_err(Into::into)
            }
            "Serial.write" => handle::<Port>(&a[0])
                .write(|| standard::bytes(&a[1]).map_err(Into::into), &cancelled)
                .map(|()| unit),
            _ => unreachable!("checked serial operation"),
        }
    }
}
