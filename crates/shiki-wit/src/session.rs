//! Sessions of `Wit.call` (ADR 0364 section 6). Each has a helper process of
//! its own, which keeps the instance and its resources, so the end of one
//! session never reaches another.
use super::{
    Cancel, Contract, Result, Watch,
    helper::{GRACE, Helper, POLL, spawn, stopped},
};
use std::{
    sync::{Arc, Condvar, Mutex, OnceLock, PoisonError, Weak},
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
    /// Tells that the task that opened the session was cancelled.
    watch: Option<Arc<Watch>>,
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
    /// The scope of the owner ended during a call, which closes the session.
    dropped: bool,
}

/// The sessions of one program. A session leaves its slot in one step together
/// with its helper, so only one side ever closes it.
#[derive(Default)]
pub(super) struct Table {
    slots: Mutex<Slots>,
    /// An entry of `ending` has gone.
    ended: Condvar,
}

#[derive(Default)]
struct Slots {
    list: Vec<Slot>,
    /// The worlds of the sessions whose helpers run their destructors now.
    ending: Vec<String>,
    /// When the last of them has to be done.
    until: Option<Instant>,
    /// The program ends.
    closed: bool,
}

/// A session that nothing finds any more. The helper ends with this value.
struct Ending {
    table: Arc<Table>,
    live: Arc<Live>,
    helper: Option<Box<Helper>>,
}

impl Ending {
    /// Lets the destructors run.
    fn close(mut self, control: &dyn Cancel, deadline: Instant) -> Result<()> {
        let helper = self.helper.as_mut().expect("a session that ends");
        helper.step(b"close", control, deadline, self.live.fuel, &[])?;
        Ok(())
    }

    /// The same without a caller that waits. No thread means no destructors.
    fn close_later(self, deadline: Instant) {
        let _ = spawn(move || {
            let _ = self.close(&OnceLock::new(), deadline);
        });
    }
}

impl Drop for Ending {
    fn drop(&mut self) {
        // The process has gone before another session may take its place.
        self.helper = None;
        let mut slots = lock(&self.table.slots);
        let ending = slots.ending.iter().position(|w| *w == self.live.world);
        if let Some(ending) = ending {
            slots.ending.swap_remove(ending);
        }
        drop(slots);
        self.table.ended.notify_all();
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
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

impl Slots {
    fn get(&mut self, handle: i64) -> Result<(&mut Slot, Arc<Live>)> {
        let (slot, generation) = parts(handle);
        let slot = self.list.get_mut(slot).filter(|_| generation > 0);
        // `close_all` empties the list.
        let Some(slot) = slot else {
            return Err(if self.closed { CLOSED } else { INVALID }.into());
        };
        match &slot.live {
            Some(live) if slot.generation == generation => {
                let live = live.clone();
                Ok((slot, live))
            }
            _ if slot.generation == 0 || generation < slot.generation => Err(CLOSED.into()),
            _ => Err(INVALID.into()),
        }
    }
}

impl Slot {
    /// Nothing finds the session after this.
    fn clear(&mut self) {
        if let Some(live) = self.live.take() {
            self.generation = self.generation.wrapping_add(1);
            self.dropped = false;
            *lock(&live.state) = State::Closed;
        }
    }
}

impl Table {
    /// A busy session, which `start` or `end` has to follow. It waits for the
    /// sessions that still end, so there are never more processes than `max`.
    /// One that lost its owner during a call, or its task, ends soon as well.
    fn reserve(
        &self,
        control: &dyn Cancel,
        deadline: Instant,
        live: Arc<Live>,
        max: usize,
    ) -> Result<i64> {
        let mut slots = lock(&self.slots);
        loop {
            if slots.closed {
                return Err(CLOSED.into());
            }
            let (mut open, mut left) = (0, 0);
            for slot in &slots.list {
                if let Some(other) = slot.live.as_ref().filter(|l| l.world == live.world) {
                    let leaves = slot.dropped || other.cancelled();
                    *(if leaves { &mut left } else { &mut open }) += 1;
                }
            }
            if open >= max {
                return Err(format!("too many WIT sessions are open (limit {max})").into());
            }
            left += slots.ending.iter().filter(|w| **w == live.world).count();
            if open + left < max {
                break;
            }
            stopped(control, deadline)?;
            slots = self
                .ended
                .wait_timeout(slots, POLL)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        let free = |s: &Slot| s.live.is_none() && s.generation > 0;
        let slot = slots.list.iter().position(free).unwrap_or_else(|| {
            slots.list.push(Slot {
                generation: 1,
                live: None,
                dropped: false,
            });
            slots.list.len() - 1
        });
        slots.list[slot].live = Some(live);
        Ok((u64::from(slots.list[slot].generation) << 32 | slot as u64).cast_signed())
    }

    pub fn find(&self, handle: i64) -> Result<Arc<Live>> {
        Ok(lock(&self.slots).get(handle)?.1)
    }

    /// Nothing finds the session after this. It may have ended already.
    fn end(&self, handle: i64) {
        if let Ok((slot, _)) = lock(&self.slots).get(handle) {
            slot.clear();
        }
    }

    /// Takes an idle session out of the table, or says [`BUSY`] or [`CLOSED`].
    /// `close_all` waits for it until the deadline.
    fn take_out(self: &Arc<Self>, handle: i64, deadline: Instant) -> Result<Ending> {
        let mut slots = lock(&self.slots);
        let (slot, live) = slots.get(handle)?;
        let helper = live.take()?;
        slot.clear();
        Ok(self.ending(&mut slots, live, helper, deadline))
    }

    fn ending(
        self: &Arc<Self>,
        slots: &mut Slots,
        live: Arc<Live>,
        helper: Box<Helper>,
        deadline: Instant,
    ) -> Ending {
        slots.ending.push(live.world.clone());
        slots.until = slots.until.max(Some(deadline + GRACE));
        Ending {
            table: self.clone(),
            live,
            helper: Some(helper),
        }
    }

    /// After a call. The session may have ended during it.
    fn give_back(self: &Arc<Self>, handle: i64, helper: Box<Helper>) {
        let mut slots = lock(&self.slots);
        let Ok((slot, live)) = slots.get(handle) else {
            return;
        };
        if slot.dropped {
            slot.clear();
            let deadline = Instant::now() + live.timeout;
            let ending = self.ending(&mut slots, live, helper, deadline);
            drop(slots);
            ending.close_later(deadline);
        } else {
            *lock(&live.state) = State::Idle(helper);
        }
    }

    /// The scope of the owner ends. A session that is closed already stays so.
    /// Nobody waits for the destructors, which have the limits of one call.
    pub fn release(self: &Arc<Self>, handle: i64) {
        let mut slots = lock(&self.slots);
        let Ok((slot, live)) = slots.get(handle) else {
            return;
        };
        let Ok(helper) = live.take() else {
            slot.dropped = true;
            return;
        };
        slot.clear();
        let deadline = Instant::now() + live.timeout;
        let ending = self.ending(&mut slots, live, helper, deadline);
        drop(slots);
        ending.close_later(deadline);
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
            watch: control.watch().map(Arc::new),
            state: Mutex::new(State::Busy),
        });
        let handle = self.reserve(control, deadline, live.clone(), opening.max_sessions)?;
        let watched = start().and_then(|helper| {
            *lock(&live.state) = State::Idle(Box::new(helper));
            if let Some(watch) = live.watch.clone() {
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
        self: &Arc<Self>,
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
            self.give_back(handle, helper);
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
        self: &Arc<Self>,
        control: &dyn Cancel,
        deadline: Instant,
        world: Option<&str>,
        handle: i64,
    ) -> Result<()> {
        let taken = self
            .find(handle)
            .and_then(|live| live.belongs(world))
            .and_then(|()| self.take_out(handle, deadline));
        let ending = match taken {
            Err(e) if e.to_string() == CLOSED => return Ok(()),
            taken => taken?,
        };
        // The owner has gone, so the session ends even if the caller has to
        // stop. The destructors get the rest of the time after a cancellation.
        let stop = stopped(control, deadline);
        match control.cancelled() {
            Some(at) => ending.close_later(at + GRACE),
            None if stop.is_ok() => return ending.close(control, deadline),
            None => {}
        }
        stop
    }

    /// The program ends. All sessions close at the same time, each under the
    /// limits of one call. Those that somebody else closes now can finish too.
    pub fn close_all(&self) {
        let mut closing = Vec::new();
        let mut slots = lock(&self.slots);
        slots.closed = true;
        for mut slot in std::mem::take(&mut slots.list) {
            if let Some(live) = slot.live.clone()
                && let Ok(helper) = live.take()
            {
                closing.push((live, helper));
            }
            slot.clear();
        }
        drop(slots);
        let closing = closing.into_iter().map(|(live, mut helper)| {
            let deadline = Instant::now() + live.timeout;
            helper.begin(b"close", deadline, live.fuel, &[]);
            (helper, deadline)
        });
        for (mut helper, deadline) in closing.collect::<Vec<_>>() {
            // Nobody is left to hear about an error.
            let _ = helper.finish(&OnceLock::new(), deadline);
        }
        let mut slots = lock(&self.slots);
        while !slots.ending.is_empty() {
            let now = Instant::now();
            let Some(left) = slots.until.and_then(|t| t.checked_duration_since(now)) else {
                return;
            };
            slots = self
                .ended
                .wait_timeout(slots, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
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

    fn cancelled(&self) -> bool {
        self.watch.as_ref().is_some_and(|watch| watch().is_some())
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
}

/// Closes a session after a cancellation that no call sees. A call that runs
/// at that time ends the session itself. The session always ends, and its
/// helper with it, even if no time is left for the destructors.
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
            match table.take_out(handle, at + GRACE) {
                Ok(ending) => {
                    let _ = ending.close(&OnceLock::new(), at + GRACE);
                    return;
                }
                Err(e) if e.to_string() == BUSY => {}
                Err(_) => return,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        super::helper::tests::{connected, gone, pid, running},
        *,
    };

    fn soon() -> Instant {
        Instant::now() + Duration::from_secs(60)
    }

    impl Table {
        fn room(&self, live: Arc<Live>, max: usize) -> Result<i64> {
            self.reserve(&OnceLock::new(), Instant::now(), live, max)
        }

        /// An idle session with a process that never says `ok`.
        fn idle(&self) -> (i64, Arc<Live>, u32) {
            let (live, helper) = (live("a"), connected());
            let pid = pid(&helper);
            let handle = self.room(live.clone(), 9).unwrap();
            *lock(&live.state) = State::Idle(Box::new(helper));
            assert!(running(pid));
            (handle, live, pid)
        }

        fn why(&self, handle: i64) -> String {
            self.find(handle).err().unwrap().to_string()
        }
    }

    fn live(world: &str) -> Arc<Live> {
        watched(world, None)
    }

    fn watched(world: &str, watch: Option<Watch>) -> Arc<Live> {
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
            watch: watch.map(Arc::new),
            state: Mutex::new(State::Busy),
        })
    }

    #[test]
    fn a_session_handle_is_never_used_again() {
        let table = Table::default();
        let why = |handle| table.why(handle);
        let a = table.room(live("a"), 1).unwrap();
        assert_eq!(a, 1 << 32);
        let e = table.room(live("a"), 1).unwrap_err().to_string();
        assert_eq!(e, "too many WIT sessions are open (limit 1)");
        // The limit belongs to one world.
        let b = table.room(live("b"), 1).unwrap();
        assert_eq!(b, 1 << 32 | 1);
        table.end(a);
        assert_eq!(why(a), CLOSED);
        let c = table.room(live("a"), 1).unwrap();
        assert_eq!(c, 2 << 32);
        table.end(a);
        assert_eq!(why(a), CLOSED);
        assert_eq!(table.find(c).unwrap().world, "a");
        for forged in [0, 1, 3 << 32, 1 << 32 | 2, -1] {
            assert_eq!(why(forged), INVALID, "{forged:x}");
        }
        // The last generation retires the slot.
        lock(&table.slots).list[0].generation = u32::MAX;
        let last = (u64::from(u32::MAX) << 32).cast_signed();
        assert_eq!(table.find(last).unwrap().world, "a");
        table.end(last);
        assert_eq!(why(last), CLOSED);
        assert_eq!(table.room(live("a"), 1).unwrap(), 1 << 32 | 2);
    }

    #[test]
    fn a_busy_session_refuses_a_second_call() {
        let table = Arc::new(Table::default());
        let session = live("a");
        let handle = table.room(session.clone(), 1).unwrap();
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

    /// The watcher first looks when the time to stop is over. No destructor
    /// can run then, but the session and its process still end.
    #[test]
    fn a_late_look_at_a_cancellation_still_ends_the_session() {
        for ago in [1000, 251, 200, 0] {
            let table = Arc::new(Table::default());
            let (handle, live, pid) = table.idle();
            let at = Instant::now().checked_sub(Duration::from_millis(ago));
            let watch: Watch = Box::new(move || at);
            watching(
                &Arc::downgrade(&table),
                &Arc::downgrade(&live),
                handle,
                &watch,
            );
            assert_eq!(table.why(handle), CLOSED, "{ago}");
            assert!(lock(&table.slots).ending.is_empty());
            gone(pid);
            table.room(super::tests::live("a"), 1).unwrap();
        }
    }

    /// A watcher took the helper and has not sent `close` yet. The end of the
    /// program waits for it, and nothing looks for the empty slot.
    #[test]
    fn the_end_of_the_program_waits_for_a_watcher() {
        let table = Arc::new(Table::default());
        let (handle, _, pid) = table.idle();
        let (other, _, second) = table.idle();
        let ending = table.take_out(handle, soon()).unwrap();
        let (done, end) = std::sync::mpsc::channel();
        let shared = table.clone();
        std::thread::spawn(move || {
            shared.close_all();
            done.send(()).unwrap();
        });
        gone(second);
        let early = end.recv_timeout(Duration::from_millis(100));
        assert!(early.is_err(), "{early:?}");
        assert!(running(pid));
        for handle in [handle, other] {
            table.end(handle);
            table.release(handle);
            assert_eq!(table.why(handle), CLOSED);
        }
        // `cat` sends the request back, so this shows that one was sent.
        let e = ending.close(&OnceLock::new(), soon()).unwrap_err();
        assert!(e.to_string().starts_with("malformed reply"), "{e}");
        end.recv_timeout(Duration::from_secs(10)).unwrap();
        gone(pid);
        let e = table.room(live("a"), 1).unwrap_err().to_string();
        assert_eq!(e, CLOSED);
    }

    /// The other order: a watcher that looks after the end of the program.
    #[test]
    fn a_watcher_after_the_end_of_the_program_finds_nothing() {
        let table = Arc::new(Table::default());
        let (handle, live, pid) = table.idle();
        table.close_all();
        gone(pid);
        let e = table.take_out(handle, soon()).err().unwrap();
        assert_eq!(e.to_string(), CLOSED);
        let watch: Watch = Box::new(|| Some(Instant::now()));
        // Also if the state had not shown the end yet.
        *lock(&live.state) = State::Idle(Box::new(connected()));
        watching(
            &Arc::downgrade(&table),
            &Arc::downgrade(&live),
            handle,
            &watch,
        );
    }

    /// Many watchers and the end of the program at the same time.
    #[test]
    fn watchers_and_the_end_of_the_program_race() {
        for _ in 0..20 {
            let table = Arc::new(Table::default());
            let sessions: Vec<_> = (0..4).map(|_| table.idle()).collect();
            let start = Arc::new(std::sync::Barrier::new(5));
            std::thread::scope(|scope| {
                for (handle, live, _) in &sessions {
                    let (table, start) = (table.clone(), start.clone());
                    scope.spawn(move || {
                        let watch: Watch = Box::new(|| Some(Instant::now()));
                        start.wait();
                        let (table, live) = (Arc::downgrade(&table), Arc::downgrade(live));
                        watching(&table, &live, *handle, &watch);
                    });
                }
                start.wait();
                std::thread::sleep(POLL);
                table.close_all();
            });
            assert!(lock(&table.slots).ending.is_empty());
            for (handle, _, pid) in sessions {
                assert_eq!(table.why(handle), CLOSED);
                gone(pid);
            }
        }
    }

    /// The owner of a session goes out of scope.
    #[test]
    fn a_release_frees_the_slot_at_once() {
        let table = Arc::new(Table::default());
        let (handle, _, first) = table.idle();
        table.release(handle);
        assert_eq!(table.why(handle), CLOSED);
        // The next one waits until the process has gone.
        let next = live("a");
        let next = table.reserve(&OnceLock::new(), soon(), next, 1).unwrap();
        gone(first);
        // A second release finds nothing, and so does a forged handle.
        for stale in [handle, 0, -1, 9 << 32] {
            table.release(stale);
        }
        assert_eq!(table.find(next).unwrap().world, "a");
        // During a call the session stays until the end of the call.
        table.release(next);
        table.find(next).unwrap();
        let helper = connected();
        let last = pid(&helper);
        table.give_back(next, Box::new(helper));
        assert_eq!(table.why(next), CLOSED);
        gone(last);
    }

    /// Its helper may still start or run, but nobody can use the session. So
    /// the next one waits for its end, and does not count it as open.
    #[test]
    fn a_session_that_nobody_can_use_is_not_open() {
        let stop = Arc::new(OnceLock::new());
        for cancelled in [true, false] {
            let table = Arc::new(Table::default());
            let session = if cancelled {
                let stop = stop.clone();
                watched("a", Some(Box::new(move || stop.get().copied())))
            } else {
                live("a")
            };
            let handle = table.room(session, 1).unwrap();
            let e = table.room(live("a"), 1).unwrap_err().to_string();
            assert_eq!(e, "too many WIT sessions are open (limit 1)");
            if cancelled {
                stop.set(Instant::now()).unwrap();
            } else {
                table.release(handle);
            }
            let (table, other) = (table.clone(), table.clone());
            let next = std::thread::spawn(move || {
                let next = other.reserve(&OnceLock::new(), soon(), live("a"), 1);
                next.map_err(|e| e.to_string())
            });
            std::thread::sleep(POLL * 6);
            assert!(!next.is_finished());
            table.find(handle).unwrap();
            table.end(handle);
            next.join().unwrap().unwrap();
        }
    }

    #[test]
    fn an_owner_ends_its_session_unless_it_moved() {
        let table = Arc::new(Table::default());
        let owner = |session| crate::Owner {
            table: Arc::downgrade(&table),
            session,
        };
        let (handle, _, process) = table.idle();
        owner(handle).forget();
        table.find(handle).unwrap();
        drop(owner(handle));
        assert_eq!(table.why(handle), CLOSED);
        gone(process);
        let late = owner(handle);
        drop(table);
        drop(late);
    }

    /// A caller that is out of time cannot keep the session.
    #[test]
    fn a_close_without_time_still_ends_the_session() {
        let cancelled = OnceLock::new();
        cancelled.set(Instant::now()).unwrap();
        for (control, deadline) in [(cancelled, soon()), (OnceLock::new(), Instant::now())] {
            let table = Arc::new(Table::default());
            let (handle, _, pid) = table.idle();
            table.close(&control, deadline, None, handle).unwrap_err();
            assert_eq!(table.why(handle), CLOSED);
            gone(pid);
        }
    }
}
