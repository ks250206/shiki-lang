//! Sessions of `Wit.call` (ADR 0364 section 6). Each has a helper process of
//! its own, which keeps the instance and its resources, so the end of one
//! session never reaches another.
use super::{
    Cancel, Contract, Result, Watch,
    helper::{GRACE, Helper, POLL, spawn, stopped},
};
use std::{
    sync::{Arc, Mutex, OnceLock, Weak},
    time::{Duration, Instant},
};

const CLOSED: &str = "WIT session is closed";
const INVALID: &str = "invalid WIT session";
const BUSY: &str = "WIT session is busy with another call";

/// The names of `Wit.call` that open and close a session. No WIT function can
/// have them.
pub const OPEN: &str = "[session-open]";
pub const CLOSE: &str = "[session-close]";

/// The guest did not run, and the session stays as it was.
#[derive(Debug)]
pub(super) struct Refused(pub String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}

pub(super) struct Live {
    pub world: String,
    /// The files as they were when the session began.
    pub contract: Arc<Contract>,
    pub component: Arc<crate::Schema>,
    fuel: u64,
    /// The policy gives every call this time.
    timeout: Duration,
    state: Mutex<State>,
}

enum State {
    Idle(Box<Helper>),
    /// A call runs, or the session still starts.
    Busy,
    Closed,
}

struct Slot {
    /// That of the session, or of the next one. 0 retires the slot.
    generation: u32,
    live: Option<Arc<Live>>,
}

/// The sessions of one program.
#[derive(Default)]
pub(super) struct Table(Mutex<Vec<Slot>>);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The generation is above the slot number, as in every handle of ADR 0349.
fn parts(handle: i64) -> (usize, u32) {
    let handle = handle.cast_unsigned();
    (handle as u32 as usize, (handle >> 32) as u32)
}

pub(super) struct Opening<'a> {
    pub world: &'a str,
    pub contract: Arc<Contract>,
    pub component: Arc<crate::Schema>,
    pub fuel: u64,
    pub max_sessions: usize,
}

impl Table {
    /// A busy session, which `start` or `end` has to follow.
    fn reserve(&self, live: Arc<Live>, max: usize) -> Result<i64> {
        let mut slots = lock(&self.0);
        let open = slots.iter().filter_map(|s| s.live.as_ref());
        if open.filter(|l| l.world == live.world).count() >= max {
            return Err(format!("too many WIT sessions are open (limit {max})").into());
        }
        let free = |s: &Slot| s.live.is_none() && s.generation > 0;
        let slot = slots.iter().position(free).unwrap_or_else(|| {
            slots.push(Slot {
                generation: 1,
                live: None,
            });
            slots.len() - 1
        });
        slots[slot].live = Some(live);
        Ok((u64::from(slots[slot].generation) << 32 | slot as u64).cast_signed())
    }

    pub fn find(&self, handle: i64) -> Result<Arc<Live>> {
        let (slot, generation) = parts(handle);
        let slots = lock(&self.0);
        let slot = slots.get(slot).filter(|_| generation > 0).ok_or(INVALID)?;
        match &slot.live {
            Some(live) if slot.generation == generation => Ok(live.clone()),
            _ if slot.generation == 0 || generation < slot.generation => Err(CLOSED.into()),
            _ => Err(INVALID.into()),
        }
    }

    /// Nothing finds the session after this.
    fn end(&self, handle: i64) {
        let (slot, generation) = parts(handle);
        let mut slots = lock(&self.0);
        let slot = &mut slots[slot];
        if slot.generation == generation
            && let Some(live) = slot.live.take()
        {
            slot.generation = generation.wrapping_add(1);
            *lock(&live.state) = State::Closed;
        }
    }

    pub fn open(
        self: &Arc<Self>,
        control: &dyn Cancel,
        deadline: Instant,
        opening: Opening<'_>,
        start: impl FnOnce() -> Result<Helper>,
    ) -> Result<i64> {
        let live = Arc::new(Live {
            world: opening.world.into(),
            contract: opening.contract,
            component: opening.component,
            fuel: opening.fuel,
            timeout: deadline.saturating_duration_since(Instant::now()),
            state: Mutex::new(State::Busy),
        });
        let handle = self.reserve(live.clone(), opening.max_sessions)?;
        let watched = start().and_then(|helper| {
            let watch = control.watch();
            *lock(&live.state) = State::Idle(Box::new(helper));
            if let Some(watch) = watch {
                let (table, live) = (Arc::downgrade(self), Arc::downgrade(&live));
                spawn(move || watching(&table, &live, handle, &watch))
                    .map_err(|e| format!("cannot start a thread for a WIT session: {e}"))?;
            }
            Ok(handle)
        });
        if watched.is_err() {
            self.end(handle);
        }
        watched
    }

    /// One call in a session, or [`BUSY`]. Every error ends the session, except
    /// one that comes before the guest runs.
    pub fn enter(
        &self,
        control: &dyn Cancel,
        deadline: Instant,
        (handle, live): (i64, &Live),
        export: &str,
        args: &[u8],
    ) -> Result<Vec<u8>> {
        let mut helper = live.take()?;
        let rest = [export.as_bytes(), args];
        let step = helper.step(b"enter", control, deadline, live.fuel, &rest);
        let kept = step.as_ref().map_or_else(|e| e.is::<Refused>(), |_| true);
        if kept && helper.usable() {
            live.give_back(helper);
        } else {
            self.end(handle);
        }
        match <[Vec<u8>; 1]>::try_from(step?) {
            Ok([value]) => Ok(value),
            Err(_) => {
                self.end(handle);
                Err("malformed reply from the WIT component helper".into())
            }
        }
    }

    /// A session that is closed already stays so.
    pub fn close(
        &self,
        control: &dyn Cancel,
        deadline: Instant,
        world: Option<&str>,
        handle: i64,
    ) -> Result<()> {
        let live = match self.find(handle) {
            Ok(live) => live,
            Err(e) if e.to_string() == CLOSED => return Ok(()),
            Err(e) => return Err(e),
        };
        live.belongs(world)?;
        // The destructors could not run. Whatever stops the caller closes the
        // session, or the end of the program does.
        stopped(control, deadline)?;
        let mut helper = match live.take() {
            Ok(helper) => helper,
            Err(e) if e.to_string() == CLOSED => return Ok(()),
            Err(e) => return Err(e),
        };
        self.end(handle);
        helper.step(b"close", control, deadline, live.fuel, &[])?;
        Ok(())
    }

    /// The program ends. All sessions close at the same time, each under the
    /// limits of one call.
    pub fn close_all(&self) {
        let slots = std::mem::take(&mut *lock(&self.0));
        let mut closing = Vec::new();
        for live in slots.into_iter().filter_map(|s| s.live) {
            if let Ok(mut helper) = live.take() {
                *lock(&live.state) = State::Closed;
                let deadline = Instant::now() + live.timeout;
                helper.begin(b"close", deadline, live.fuel, &[]);
                closing.push((helper, deadline));
            }
        }
        for (mut helper, deadline) in closing {
            // Nobody is left to hear about an error.
            let _ = helper.finish(&OnceLock::new(), deadline);
        }
    }
}

impl Live {
    /// The grant of one world gives no access to a session of another.
    pub fn belongs(&self, world: Option<&str>) -> Result<()> {
        if world.is_some_and(|world| world != self.world) {
            return Err("WIT session belongs to another world".into());
        }
        Ok(())
    }

    fn take(&self) -> Result<Box<Helper>> {
        let mut state = lock(&self.state);
        match std::mem::replace(&mut *state, State::Busy) {
            State::Idle(helper) => Ok(helper),
            State::Busy => Err(BUSY.into()),
            State::Closed => {
                *state = State::Closed;
                Err(CLOSED.into())
            }
        }
    }

    fn give_back(&self, helper: Box<Helper>) {
        *lock(&self.state) = State::Idle(helper);
    }
}

/// Closes a session after a cancellation that no call sees. A call that runs
/// at that time ends the session itself.
fn watching(table: &Weak<Table>, live: &Weak<Live>, handle: i64, watch: &Watch) {
    loop {
        std::thread::sleep(POLL);
        let (Some(table), Some(live)) = (table.upgrade(), live.upgrade()) else {
            return;
        };
        match &*lock(&live.state) {
            State::Closed => return,
            State::Busy => continue,
            State::Idle(_) => {}
        }
        if let Some(at) = watch() {
            match table.close(&OnceLock::new(), at + GRACE, None, handle) {
                Err(e) if e.to_string() == BUSY => {}
                _ => return,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn live(world: &str) -> Arc<Live> {
        let schema = "package a:b; world w { export f: func(); }";
        let schema = crate::Schema::parse("w.wit", schema, None, &crate::Limits::CALL).unwrap();
        let interface = crate::Interface::new(&schema).unwrap();
        let schema = Arc::new(schema);
        Arc::new(Live {
            world: world.into(),
            contract: Arc::new(Contract {
                schema: schema.clone(),
                interface,
            }),
            component: schema,
            fuel: 1,
            timeout: Duration::ZERO,
            state: Mutex::new(State::Busy),
        })
    }

    #[test]
    fn a_session_handle_is_never_used_again() {
        let table = Table::default();
        let why = |handle| table.find(handle).err().unwrap().to_string();
        let a = table.reserve(live("a"), 1).unwrap();
        assert_eq!(a, 1 << 32);
        let e = table.reserve(live("a"), 1).unwrap_err().to_string();
        assert_eq!(e, "too many WIT sessions are open (limit 1)");
        // The limit belongs to one world.
        let b = table.reserve(live("b"), 1).unwrap();
        assert_eq!(b, 1 << 32 | 1);
        table.end(a);
        assert_eq!(why(a), CLOSED);
        let c = table.reserve(live("a"), 1).unwrap();
        assert_eq!(c, 2 << 32);
        table.end(a);
        assert_eq!(why(a), CLOSED);
        assert_eq!(table.find(c).unwrap().world, "a");
        for forged in [0, 1, 3 << 32, 1 << 32 | 2, -1] {
            assert_eq!(why(forged), INVALID, "{forged:x}");
        }
        // The last generation retires the slot.
        lock(&table.0)[0].generation = u32::MAX;
        let last = (u64::from(u32::MAX) << 32).cast_signed();
        assert_eq!(table.find(last).unwrap().world, "a");
        table.end(last);
        assert_eq!(why(last), CLOSED);
        assert_eq!(table.reserve(live("a"), 1).unwrap(), 1 << 32 | 2);
    }

    #[test]
    fn a_busy_session_refuses_a_second_call() {
        let table = Table::default();
        let session = live("a");
        let handle = table.reserve(session.clone(), 1).unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        let control = OnceLock::new();
        let e = table.enter(&control, deadline, (handle, &session), "f", &[]);
        assert_eq!(e.unwrap_err().to_string(), BUSY);
        let e = table.close(&control, deadline, None, handle);
        assert_eq!(e.unwrap_err().to_string(), BUSY);
        table.end(handle);
        table.close(&control, deadline, None, handle).unwrap();
        let e = table.close(&control, deadline, None, 5 << 32);
        assert_eq!(e.unwrap_err().to_string(), INVALID);
    }
}
