//! Short OS waits let Task.timeout and cancellation interrupt a long read.
//! The native host provider compiles this file too (ADR 0349).
use crate::host::Result;
use serial2::{CharSize, Parity, SerialPort, Settings, StopBits};
use std::{
    io::ErrorKind,
    sync::{Mutex, MutexGuard},
    time::{Duration, Instant},
};

pub(in crate::host) struct Port {
    device: Mutex<Option<SerialPort>>,
    timeout: Duration,
}

/// The line settings after the baud rate: data bits, parity and stop bits.
pub(in crate::host) struct Frame<'a>(pub i64, pub &'a str, pub i64);

impl Default for Frame<'_> {
    fn default() -> Self {
        Self(8, "none", 1)
    }
}

fn transfer(
    cancelled: &dyn Fn() -> bool,
    end: Instant,
    mut action: impl FnMut(Duration) -> std::io::Result<usize>,
) -> Result<usize> {
    loop {
        if cancelled() {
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

impl Port {
    /// Open a device of the policy's `serial_ports`, given by its path and
    /// baud rate. `limit` is the policy's I/O deadline and `ms` the one the
    /// program asks for.
    pub(in crate::host) fn open(
        ports: &[String],
        op: &str,
        (path, baud): (&str, i64),
        Frame(bits, parity, stops): Frame<'_>,
        ms: i64,
        limit: Duration,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self> {
        if !ports.iter().any(|p| p == path) {
            return Err(format!("permission denied: {op}").into());
        }
        let baud = u32::try_from(baud)
            .ok()
            .filter(|n| *n > 0)
            .ok_or("invalid baud rate")?;
        if !(1..=600_000).contains(&ms) {
            return Err("expected a serial timeout of 1..600000 ms".into());
        }
        let bits = match bits {
            5 => CharSize::Bits5,
            6 => CharSize::Bits6,
            7 => CharSize::Bits7,
            8 => CharSize::Bits8,
            _ => return Err("expected 5..8 data bits".into()),
        };
        let parity = match parity {
            "none" => Parity::None,
            "even" => Parity::Even,
            "odd" => Parity::Odd,
            _ => return Err("invalid serial parity".into()),
        };
        let stops = match stops {
            1 => StopBits::One,
            2 => StopBits::Two,
            _ => return Err("expected 1 or 2 stop bits".into()),
        };
        if cancelled() {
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
        Ok(Self {
            device: Mutex::new(Some(device)),
            timeout: limit.min(Duration::from_millis(ms as u64)),
        })
    }

    fn slot(&self) -> Result<MutexGuard<'_, Option<SerialPort>>> {
        Ok(self.device.try_lock().map_err(|_| "serial port busy")?)
    }

    pub(in crate::host) fn close(&self) -> Result<()> {
        self.slot()?.take();
        Ok(())
    }

    /// At least one byte and at most `size`, which must not exceed `max`.
    pub(in crate::host) fn read(
        &self,
        size: i64,
        max: usize,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Vec<u8>> {
        let mut slot = self.slot()?;
        let device = slot.as_mut().ok_or("serial port closed")?;
        let size = usize::try_from(size)
            .ok()
            .filter(|n| (1..=max).contains(n))
            .ok_or("invalid serial read size")?;
        let mut data = vec![0; size];
        let n = transfer(cancelled, Instant::now() + self.timeout, |timeout| {
            device.set_read_timeout(timeout)?;
            device.read(&mut data)
        })?;
        data.truncate(n);
        Ok(data)
    }

    /// `bytes` are taken after the port, whose state is reported first.
    pub(in crate::host) fn write<B: AsRef<[u8]>>(
        &self,
        bytes: impl FnOnce() -> Result<B>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<()> {
        let mut slot = self.slot()?;
        let device = slot.as_mut().ok_or("serial port closed")?;
        let end = Instant::now() + self.timeout;
        let bytes = bytes()?;
        let bytes = bytes.as_ref();
        let mut sent = 0;
        while sent < bytes.len() {
            sent += transfer(cancelled, end, |timeout| {
                device.set_write_timeout(timeout)?;
                device.write(&bytes[sent..])
            })?;
        }
        Ok(())
    }
}
