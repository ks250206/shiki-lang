//! One host operation at a time (ADR 0349): borrowed arguments, a reply and
//! the wait between them.
//!
//! An argument is borrowed only until the start function returns. Whatever
//! an operation needs later is copied before that, so a suspended task never
//! lends a buffer to a socket. An operation is a future that only the thread
//! of its task polls. Dropping it is the cancellation: the socket call and
//! its buffers are gone when `shiki_host_v2_op_drop` returns.
use crate::{
    ARGUMENT, BUSY, CLOSED, FAILED, INVALID, OK,
    exec::{Body, with},
    guard, lent,
    slab::Slab,
};
use std::{
    any::Any,
    pin::Pin,
    sync::{
        Arc, Mutex, OnceLock, PoisonError,
        atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::SeqCst},
    },
    task::{Context, Poll, Wake, Waker},
    thread::Thread,
};

pub type Error = Box<dyn std::error::Error + Send + Sync>;
pub type Result<T> = std::result::Result<T, Error>;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Text {
    pub data: *const u8,
    pub len: u64,
}

/// One argument. `text` is a String or the bytes of an Array[Int]; its data
/// is null when an element was outside 0..255. `items` is a flat list of
/// strings, such as header names and values in turn.
#[repr(C)]
pub struct Arg {
    pub handle: u64,
    pub number: i64,
    pub text: Text,
    pub items: *const Text,
    pub cells: *const Cell,
    pub count: u64,
}

/// A typed SQL value: a parameter, or one cell of a result row.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Cell {
    pub kind: u32,
    pub reserved: u32,
    pub number: i64,
    pub real: f64,
    pub text: Text,
}

impl Cell {
    pub const NULL: u32 = 0;
    pub const INT: u32 = 1;
    pub const REAL: u32 = 2;
    pub const BOOL: u32 = 3;
    pub const TEXT: u32 = 4;
    pub const BYTES: u32 = 5;
    /// Milliseconds since the Unix epoch.
    pub const TIME: u32 = 6;
    /// The end of one statement's parameters.
    pub const END: u32 = 7;
}

/// The arguments of one call, readable until the call returns.
pub struct Args<'a> {
    /// The calling task and its cancellation flag.
    pub task: u64,
    pub cancel: Flag,
    args: &'a [Arg],
}

impl<'a> Args<'a> {
    fn at(&self, i: usize) -> Result<&'a Arg> {
        self.args
            .get(i)
            .ok_or_else(|| "missing host argument".into())
    }
    pub fn has(&self, i: usize) -> bool {
        i < self.args.len()
    }
    pub fn number(&self, i: usize) -> Result<i64> {
        Ok(self.at(i)?.number)
    }
    /// The size of a text or byte argument, valid even when its elements
    /// are not: a limit is reported before an invalid element.
    pub fn size(&self, i: usize) -> Result<usize> {
        Ok(self.at(i)?.text.len as usize)
    }
    pub fn bytes(&self, i: usize) -> Result<&'a [u8]> {
        // SAFETY: the caller of the entry point lends every argument.
        unsafe { view(&self.at(i)?.text) }.ok_or_else(|| "expected bytes in 0..255".into())
    }
    pub fn text(&self, i: usize) -> Result<&'a str> {
        Ok(std::str::from_utf8(self.bytes(i)?)?)
    }
    pub fn real(&self, i: usize) -> Result<f64> {
        Ok(f64::from_bits(self.at(i)?.number as u64))
    }
    /// The entries of a flat list, of which `part` reads one.
    pub fn list(&self, i: usize) -> Result<&'a [Text]> {
        let arg = self.at(i)?;
        // SAFETY: as in `bytes`.
        Ok(unsafe { lent(arg.items, arg.count) }.ok_or("invalid host argument")?)
    }
    /// None when an element was outside 0..255.
    pub fn part(&self, text: &'a Text) -> Option<&'a [u8]> {
        // SAFETY: as in `bytes`.
        unsafe { view(text) }
    }
    pub fn texts(&self, i: usize) -> Result<Vec<&'a str>> {
        let items = self.items(i)?.into_iter();
        items.map(|t| Ok(std::str::from_utf8(t)?)).collect()
    }
    pub fn items(&self, i: usize) -> Result<Vec<&'a [u8]>> {
        self.list(i)?
            .iter()
            .map(|t| self.part(t).ok_or_else(|| "missing host argument".into()))
            .collect()
    }
    /// SQL parameters. Their texts are read with `text_of`.
    pub fn cells(&self, i: usize) -> Result<&'a [Cell]> {
        let arg = self.at(i)?;
        // SAFETY: as in `bytes`.
        Ok(unsafe { lent(arg.cells, arg.count) }.ok_or("invalid host argument")?)
    }
    pub fn text_of(&self, cell: &'a Cell) -> Result<&'a [u8]> {
        // SAFETY: as in `bytes`.
        unsafe { view(&cell.text) }.ok_or_else(|| "expected bytes in 0..255".into())
    }
    /// The live resource of a handle. The compiler checked its type.
    pub fn resource<T: Any + Send + Sync>(&self, i: usize) -> Result<Arc<T>> {
        get(self.at(i)?.handle).ok_or_else(|| "invalid resource handle".into())
    }
}

/// # Safety
/// `text` is readable for the lifetime the caller chooses.
unsafe fn view<'a>(text: &Text) -> Option<&'a [u8]> {
    // SAFETY: by this function's contract.
    unsafe { lent(text.data, text.len) }
}

// ---- resources -----------------------------------------------------------

type Any1 = Arc<dyn Any + Send + Sync>;
static TABLE: Mutex<Option<Slab<Any1>>> = Mutex::new(None);

fn table<R>(change: impl FnOnce(&mut Slab<Any1>) -> R) -> R {
    let mut table = TABLE.lock().unwrap_or_else(PoisonError::into_inner);
    change(table.get_or_insert_with(Default::default))
}

fn get<T: Any + Send + Sync>(handle: u64) -> Option<Arc<T>> {
    table(|t| t.get(handle).cloned())?.downcast().ok()
}

/// A handle that no program value owns yet.
pub struct Owned(u64);

impl Owned {
    pub fn new<T: Any + Send + Sync>(value: T) -> Self {
        Self::share(Arc::new(value))
    }
    pub fn share<T: Any + Send + Sync>(value: Arc<T>) -> Self {
        Self(table(|t| t.insert(value)))
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        discard(self.0);
    }
}

fn discard(handle: u64) -> bool {
    // The destructor of a resource may close sockets: never under the lock.
    table(|t| t.remove(handle)).is_some()
}

// ---- replies -------------------------------------------------------------

/// What an operation answers. The program reads the fields its operation
/// documents and copies the text it keeps.
#[derive(Default)]
pub struct Reply {
    /// `Some` of an optional result, or a Bool.
    pub some: bool,
    pub number: i64,
    pub handle: Option<Owned>,
    /// A second handle, which the program reads from `number`.
    pub second: Option<Owned>,
    text: Vec<u8>,
    ends: Vec<usize>,
    /// A payload that is not copied into `text`.
    pub body: Option<Box<dyn AsRef<[u8]> + Send>>,
    #[cfg(any(feature = "sql", feature = "ai"))]
    pub rows: Option<crate::rows::Rows>,
}

impl Reply {
    pub fn unit() -> Self {
        Self::default()
    }
    pub fn number(number: i64) -> Self {
        Self {
            number,
            ..Self::default()
        }
    }
    pub fn flag(some: bool) -> Self {
        Self {
            some,
            ..Self::default()
        }
    }
    pub fn handle<T: Any + Send + Sync>(value: T) -> Self {
        Self::share(Arc::new(value))
    }
    pub fn share<T: Any + Send + Sync>(value: Arc<T>) -> Self {
        Self {
            handle: Some(Owned::share(value)),
            ..Self::default()
        }
    }
    /// Read like any other body.
    pub fn text(text: &str) -> Self {
        Self::body(text.to_owned())
    }
    pub fn body(body: impl AsRef<[u8]> + Send + 'static) -> Self {
        Self {
            some: true,
            body: Some(Box::new(body)),
            ..Self::default()
        }
    }
    #[cfg(any(feature = "sql", feature = "ai"))]
    pub fn rows(rows: crate::rows::Rows) -> Self {
        Self {
            rows: Some(rows),
            ..Self::default()
        }
    }
    pub fn push(&mut self, part: &[u8]) {
        self.text.extend_from_slice(part);
        self.ends.push(self.text.len());
    }
}

#[repr(C)]
pub struct ReplyView {
    pub some: u32,
    pub reserved: u32,
    pub number: i64,
    pub handle: u64,
    pub parts: *const Text,
    pub count: u64,
    pub body: Text,
}

// ---- operations ----------------------------------------------------------

pub type Future = Pin<Box<dyn std::future::Future<Output = Result<Reply>> + Send>>;

pub enum Work {
    Ready(Reply),
    Later(Future),
}

impl Work {
    pub fn later(
        work: impl std::future::Future<Output = Result<Reply>> + Send + 'static,
    ) -> Result<Self> {
        Ok(Self::Later(Box::pin(work)))
    }
}

/// Wakes whoever waits for one operation: a parked task through its event,
/// a waiting thread directly. An event takes the scheduler's lock, so this
/// waker belongs to the I/O runtime only.
#[derive(Default)]
struct Signal {
    fired: AtomicBool,
    event: AtomicU64,
    thread: OnceLock<Thread>,
}

impl Signal {
    fn unpark(&self) {
        self.fired.store(true, SeqCst);
        if let Some(thread) = self.thread.get() {
            thread.unpark();
        }
    }
}

/// Interrupts the thread that waits for an operation. The scheduler calls it
/// while it holds its lock, so it never touches an event.
#[cfg(feature = "net")]
struct Interrupt(Arc<Signal>);

#[cfg(feature = "net")]
impl Wake for Interrupt {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

impl Wake for Signal {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }
    fn wake_by_ref(self: &Arc<Self>) {
        self.unpark();
        let event = self.event.load(SeqCst);
        if event != 0 {
            with(|state| state.notify(event));
        }
    }
}

/// Enters the I/O runtime. Set when it starts, so that a program without
/// network operations does not link one.
pub static ENTER: OnceLock<fn() -> Box<dyn Any>> = OnceLock::new();

pub struct Op {
    work: Option<Future>,
    result: std::result::Result<Reply, String>,
    parts: Vec<Text>,
    signal: Arc<Signal>,
    event: u64,
}
static LIVE: AtomicUsize = AtomicUsize::new(0);

impl Op {
    fn new(work: Result<Work>) -> Box<Self> {
        LIVE.fetch_add(1, SeqCst);
        let mut op = Box::new(Self {
            work: None,
            result: Ok(Reply::unit()),
            parts: vec![],
            signal: Arc::default(),
            event: 0,
        });
        match work {
            Ok(Work::Ready(reply)) => op.result = Ok(reply),
            Ok(Work::Later(work)) => op.work = Some(work),
            Err(error) => op.result = Err(error.to_string()),
        }
        op
    }

    /// Whether the operation has finished. A pending one called the waker's
    /// owner back at some later time.
    #[cfg(feature = "net")]
    fn poll(&mut self, waker: &Waker) -> bool {
        let Some(work) = &mut self.work else {
            return true;
        };
        self.signal.fired.store(false, SeqCst);
        match work.as_mut().poll(&mut Context::from_waker(waker)) {
            Poll::Pending => false,
            Poll::Ready(result) => {
                self.work = None;
                self.result = result.map_err(|e| e.to_string());
                true
            }
        }
    }

    /// Register `task` for the end of this operation, unless it cannot
    /// suspend. Only then is there an event.
    #[cfg(feature = "net")]
    fn park(&mut self, task: u64) -> bool {
        with(|state| {
            let event = match self.event {
                0 => state.insert(Body::Event {
                    signalled: false,
                    scopes: vec![],
                    io: true,
                }),
                event => event,
            };
            let parked = state.park(task, &[event]).is_ok();
            if parked {
                self.event = event;
                self.signal.event.store(event, SeqCst);
            } else if self.event == 0 {
                state.release(event);
            }
            parked
        })
    }

    /// Release the event. `task` then has nothing registered on it.
    fn forget(&mut self, task: Option<u64>) {
        let event = std::mem::take(&mut self.event);
        if event != 0 {
            self.signal.event.store(0, SeqCst);
            with(|state| {
                if let Some(task) = task {
                    state.unpark(task);
                }
                state.release(event)
            });
        }
    }

    #[cfg(feature = "net")]
    fn wait(&mut self, task: u64, suspend: bool) -> u32 {
        if self.work.is_none() {
            return OK;
        }
        let Ok(runtime) = crate::net::runtime() else {
            self.work = None;
            self.result = Err("cannot start the I/O runtime".into());
            return OK;
        };
        let _entered = runtime.enter();
        let waker = Waker::from(self.signal.clone());
        if self.poll(&waker) {
            return OK;
        }
        if suspend && self.park(task) {
            // A wake before the registration found no waiter.
            if self.signal.fired.load(SeqCst) {
                with(|state| state.notify(self.event));
            }
            return BUSY;
        }
        // A synchronous call, or the root task: this thread waits. The task
        // no longer listens to an event that an earlier wait left behind.
        self.forget(Some(task));
        let _ = self.signal.thread.set(std::thread::current());
        let _waiting = Waiting::new(task, Waker::from(Arc::new(Interrupt(self.signal.clone()))));
        loop {
            while !self.signal.fired.swap(false, SeqCst) {
                if with(|state| state.cancelled(task)) {
                    return CLOSED;
                }
                std::thread::park();
            }
            if with(|state| state.cancelled(task)) {
                return CLOSED;
            }
            if self.poll(&waker) {
                return OK;
            }
        }
    }
}

impl Drop for Op {
    fn drop(&mut self) {
        // Cancel first: a late wake then finds no event and no waiter.
        if let Some(work) = self.work.take() {
            // Timers and sockets deregister inside the runtime.
            let _entered = ENTER.get().map(|enter| enter());
            drop(work);
        }
        self.forget(None);
        LIVE.fetch_sub(1, SeqCst);
    }
}

/// While it lives, another thread may run tasks instead of this one.
#[cfg(any(feature = "net", feature = "sql", feature = "serial"))]
pub struct Waiting(u64);

#[cfg(any(feature = "net", feature = "sql", feature = "serial"))]
impl Waiting {
    pub fn new(task: u64, waker: Waker) -> Self {
        with(|state| state.waiting(task, waker));
        Self(task)
    }
}

#[cfg(any(feature = "net", feature = "sql", feature = "serial"))]
impl Drop for Waiting {
    fn drop(&mut self) {
        with(|state| state.resumed(self.0));
    }
}

/// Start one operation. The body of every entry point.
///
/// # Safety
/// `args[0..count]` and everything they point to is readable until the call
/// returns. `out` is writable.
pub unsafe fn start(
    task: u64,
    cancel: *const AtomicU32,
    args: *const Arg,
    count: u64,
    out: *mut *mut Op,
    begin: impl FnOnce(&Args<'_>) -> Result<Work>,
) -> u32 {
    guard(|| {
        if out.is_null() {
            return ARGUMENT;
        }
        // SAFETY: by this function's contract.
        let Some(args) = (unsafe { lent(args, count) }) else {
            return ARGUMENT;
        };
        let op = Op::new(begin(&Args {
            task,
            cancel: Flag(cancel),
            args,
        }));
        // SAFETY: by this function's contract.
        unsafe { out.write(Box::into_raw(op)) };
        OK
    })
}

/// One `extern "C"` entry point per operation. A separate symbol, and so a
/// separate section, is what lets the linker drop the others.
macro_rules! entries {
    ($($name:ident => $begin:expr;)*) => { $(
        /// # Safety
        /// The arguments are readable until the call returns, `out` is
        /// writable and `cancel` is null or outlives the operation. The caller drops the operation exactly once.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(
            task: u64,
            cancel: *const std::sync::atomic::AtomicU32,
            args: *const $crate::op::Arg,
            count: u64,
            out: *mut *mut $crate::op::Op,
        ) -> u32 {
            // SAFETY: by this function's contract.
            unsafe { $crate::op::start(task, cancel, args, count, out, $begin) }
        }
    )* };
}
pub(crate) use entries;

/// OK: finished. BUSY: `task` is registered as a waiter and must suspend.
/// CLOSED: the task was cancelled while its thread waited.
///
/// # Safety
/// `op` is a live operation that no other thread uses.
#[cfg(feature = "net")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_op_wait(op: *mut Op, task: u64, suspend: u32) -> u32 {
    guard(|| {
        // SAFETY: by this function's contract.
        match unsafe { op.as_mut() } {
            Some(op) => op.wait(task, suspend != 0),
            None => ARGUMENT,
        }
    })
}

/// Read a finished operation. The views stay valid until it is dropped. The
/// caller owns the handle from here on. FAILED: `error` is the text.
///
/// # Safety
/// `op` is a live operation. `out` and `error` are writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_op_reply(
    op: *mut Op,
    out: *mut ReplyView,
    error: *mut Text,
) -> u32 {
    guard(|| {
        // Before the reply gives up its handle.
        if out.is_null() || error.is_null() {
            return ARGUMENT;
        }
        // SAFETY: by this function's contract.
        let Some(op) = (unsafe { op.as_mut() }).filter(|op| op.work.is_none()) else {
            return INVALID;
        };
        let raw = |s: &[u8]| Text {
            data: s.as_ptr(),
            len: s.len() as u64,
        };
        match &mut op.result {
            Err(text) => {
                // SAFETY: by this function's contract.
                unsafe { error.write(raw(text.as_bytes())) };
                FAILED
            }
            Ok(reply) => {
                let mut start = 0;
                op.parts.clear();
                for &end in &reply.ends {
                    op.parts.push(raw(&reply.text[start..end]));
                    start = end;
                }
                let give = |owned: Owned| {
                    let handle = owned.0;
                    std::mem::forget(owned);
                    handle
                };
                let handle = reply.handle.take().map_or(0, give);
                if let Some(second) = reply.second.take() {
                    reply.number = give(second) as i64;
                }
                let view = ReplyView {
                    some: reply.some.into(),
                    reserved: 0,
                    number: reply.number,
                    handle,
                    parts: op.parts.as_ptr(),
                    count: op.parts.len() as u64,
                    body: reply
                        .body
                        .as_ref()
                        .map_or(raw(&[]), |b| raw((**b).as_ref())),
                };
                // SAFETY: by this function's contract.
                unsafe { out.write(view) };
                OK
            }
        }
    })
}

/// The rows of a finished operation: `width` cells per row, in the order of
/// the schema or of the tuple. Valid until the operation is dropped.
///
/// # Safety
/// `op` is a live operation. `cells` and `rows` are writable.
#[cfg(any(feature = "sql", feature = "ai"))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_op_rows(
    op: *const Op,
    cells: *mut *const Cell,
    rows: *mut u64,
) -> u32 {
    guard(|| {
        if cells.is_null() || rows.is_null() {
            return ARGUMENT;
        }
        // SAFETY: by this function's contract.
        let reply = unsafe { op.as_ref() }.and_then(|op| op.result.as_ref().ok());
        let Some(found) = reply.and_then(|r| r.rows.as_ref()) else {
            return INVALID;
        };
        // SAFETY: by this function's contract.
        unsafe {
            cells.write(found.cells.as_ptr());
            rows.write(found.count as u64);
        }
        OK
    })
}

/// Cancels a pending operation. Null is ignored.
///
/// # Safety
/// `op` is null or a live operation, which ends here.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_op_drop(op: *mut Op) {
    if !op.is_null() {
        // SAFETY: by this function's contract.
        guard(|| {
            drop(unsafe { Box::from_raw(op) });
            OK
        });
    }
}

/// The last program value of a resource is gone.
#[unsafe(no_mangle)]
pub extern "C" fn shiki_host_v2_resource_release(handle: u64) -> u32 {
    guard(|| {
        let _entered = ENTER.get().map(|enter| enter());
        if discard(handle) { OK } else { INVALID }
    })
}

/// # Safety
/// `resources` and `operations` are writable or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_resource_counters(
    resources: *mut u64,
    operations: *mut u64,
) -> u32 {
    guard(|| {
        // SAFETY: by this function's contract.
        unsafe {
            crate::put(resources, table(|t| t.len()) as u64);
            crate::put(operations, LIVE.load(SeqCst) as u64);
        }
        OK
    })
}

/// A policy document as text and the directory that its paths refer to.
///
/// # Safety
/// Both texts are readable until the call returns. `error` is writable.
#[cfg(any(feature = "net", feature = "sql", feature = "serial"))]
pub unsafe fn document<T: serde::de::DeserializeOwned>(
    json: Text,
    base: Text,
    error: *mut Text,
    accept: impl FnOnce(T, &std::path::Path) -> Result<()>,
) -> u32 {
    guard(|| {
        if error.is_null() {
            return ARGUMENT;
        }
        // SAFETY: by this function's contract.
        let texts = unsafe { (view(&json), view(&base)) };
        let (Some(json), Some(base)) = texts else {
            return ARGUMENT;
        };
        let Ok(base) = std::str::from_utf8(base) else {
            return ARGUMENT;
        };
        match serde_json::from_slice(json)
            .map_err(Into::into)
            .and_then(|policy| accept(policy, std::path::Path::new(base)))
        {
            Ok(()) => OK,
            Err(e) => {
                // The program reports it and ends: once per process.
                let text: &'static str = e.to_string().leak();
                // SAFETY: by this function's contract.
                unsafe {
                    error.write(Text {
                        data: text.as_ptr(),
                        len: text.len() as u64,
                    })
                };
                FAILED
            }
        }
    })
}

/// The cancellation flag of a running task, read by calls that stay on its
/// thread, such as SQLite's progress handler.
#[derive(Clone, Copy)]
pub struct Flag(pub *const AtomicU32);
// SAFETY: the flag outlives the task, and the call that reads it is part of
// that task. It is only read atomically.
unsafe impl Send for Flag {}
unsafe impl Sync for Flag {}

impl Flag {
    pub fn raised(&self) -> bool {
        // SAFETY: as above.
        !self.0.is_null() && unsafe { (*self.0).load(SeqCst) } != 0
    }
}
