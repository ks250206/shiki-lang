//! Only handles returned by an explicitly granted open can reach the device.
//! Short OS waits let Task.timeout and cancellation interrupt a long read.
use super::{Control, Policy, Result, Value, sync::handle, text};
use crate::standard;
use serial2::{CharSize, Parity, SerialPort, Settings, StopBits};
use shiki_syntax::Literal;
use std::{
    io::ErrorKind,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

struct Port {
    device: Mutex<Option<SerialPort>>,
    timeout: Duration,
}

fn transfer(
    ctrl: &Control,
    end: Instant,
    mut action: impl FnMut(Duration) -> std::io::Result<usize>,
) -> Result<usize> {
    loop {
        if ctrl.cancelled() {
            return Err("serial operation cancelled".into());
        }
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err("serial timeout".into());
        }
        match action(
            left.min(Duration::from_millis(10))
                .max(Duration::from_millis(1)),
        ) {
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            Err(e) => return Err(e.into()),
            Ok(0) => return Err("serial port disconnected".into()),
            Ok(n) => return Ok(n),
        }
    }
}

impl Policy {
    pub(super) fn serial_op(&self, ctrl: &Control, op: &str, a: &[Value]) -> Result<Value> {
        if matches!(op, "Serial.open" | "Serial.open_with") {
            let path = text(&a[0]);
            if !self.serial_ports.iter().any(|p| p == path) {
                return Err(format!("permission denied: {op}").into());
            }
            let baud = u32::try_from(a[1].integer())
                .ok()
                .filter(|n| *n > 0)
                .ok_or("invalid baud rate")?;
            let ms = a.last().unwrap().integer();
            if !(1..=600_000).contains(&ms) {
                return Err("expected a serial timeout of 1..600000 ms".into());
            }
            let (bits, parity, stops) = if op == "Serial.open_with" {
                let bits = match a[2].integer() {
                    5 => CharSize::Bits5,
                    6 => CharSize::Bits6,
                    7 => CharSize::Bits7,
                    8 => CharSize::Bits8,
                    _ => return Err("expected 5..8 data bits".into()),
                };
                let parity = match text(&a[3]) {
                    "none" => Parity::None,
                    "even" => Parity::Even,
                    "odd" => Parity::Odd,
                    _ => return Err("invalid serial parity".into()),
                };
                let stops = match a[4].integer() {
                    1 => StopBits::One,
                    2 => StopBits::Two,
                    _ => return Err("expected 1 or 2 stop bits".into()),
                };
                (bits, parity, stops)
            } else {
                (CharSize::Bits8, Parity::None, StopBits::One)
            };
            if ctrl.cancelled() {
                return Err("serial operation cancelled".into());
            }
            let device = SerialPort::open(path, |mut s: Settings| {
                s.set_raw();
                s.set_baud_rate(baud)?;
                s.set_char_size(bits);
                s.set_parity(parity);
                s.set_stop_bits(stops);
                Ok(s)
            })?;
            return Ok(Value::Handle(
                "SerialPort",
                Arc::new(Port {
                    device: Mutex::new(Some(device)),
                    timeout: self.timeout().min(Duration::from_millis(ms as u64)),
                }),
            ));
        }

        let port = handle::<Port>(&a[0]);
        let mut slot = port.device.try_lock().map_err(|_| "serial port busy")?;
        if op == "Serial.close" {
            slot.take();
            return Ok(Value::Lit(Literal::Unit));
        }
        let device = slot.as_mut().ok_or("serial port closed")?;
        let end = Instant::now() + port.timeout;
        match op {
            "Serial.read" => {
                let max = self.receive_limit.0.min(standard::BYTE_LIMIT);
                let size = usize::try_from(a[1].integer())
                    .ok()
                    .filter(|n| (1..=max).contains(n))
                    .ok_or("invalid serial read size")?;
                let mut data = vec![0; size];
                let n = transfer(ctrl, end, |timeout| {
                    device.set_read_timeout(timeout)?;
                    device.read(&mut data)
                })?;
                data.truncate(n);
                standard::array(data).map_err(Into::into)
            }
            "Serial.write" => {
                let bytes = standard::bytes(&a[1])?;
                let mut sent = 0;
                while sent < bytes.len() {
                    sent += transfer(ctrl, end, |timeout| {
                        device.set_write_timeout(timeout)?;
                        device.write(&bytes[sent..])
                    })?;
                }
                Ok(Value::Lit(Literal::Unit))
            }
            _ => unreachable!("checked serial operation"),
        }
    }
}
