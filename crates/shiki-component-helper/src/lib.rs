//! The engine behind `"engine": "wasmtime"` in a `wit_modules` policy entry
//! (ADR 0364 section 7, ADR 0365). `src/main.rs` is the process around it.
//! The parent's half is `helper.rs` of `shiki-wit`.
mod check;
pub mod process;
mod session;
mod value;
#[path = "../../shiki-wit/src/wire.rs"]
pub mod wire;

pub use session::Session;
use session::{Resources, refused};
use std::{
    collections::BTreeSet,
    fmt,
    sync::{Arc, Condvar, Mutex},
    thread::JoinHandle,
    time::{Duration, Instant},
};
use value::{Budget, Codec, Handles};
pub use wasmtime;
use wasmtime::{
    Collector, Config, Engine, OptLevel, ResourceLimiter, Store, Trap,
    component::{
        Component, ComponentExportIndex, Func, Linker, Type, Val,
        types::{self, ComponentItem},
    },
};

pub use wire::ENGINE;
use wire::Side;

#[derive(Debug, Clone)]
pub struct Failure {
    pub kind: &'static str,
    pub message: String,
}

impl Failure {
    pub fn new(kind: &'static str, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

pub(crate) fn fail<T>(kind: &'static str, message: impl Into<String>) -> Result<T, Failure> {
    Err(Failure::new(kind, message))
}

/// ADR 0364 section 7, plus the store-wide limits a composed component needs.
#[derive(Debug, Clone)]
pub struct Limits {
    /// Largest single linear memory, and largest GC heap. Wasmtime reports both
    /// through the same callback without saying which one is growing.
    pub memory_bytes: usize,
    /// All linear memories and the GC heap of one store together.
    pub store_bytes: usize,
    pub table_elements: usize,
    pub instances: usize,
    pub memories: usize,
    pub tables: usize,
    pub data_bytes: usize,
    pub module_bytes: usize,
    pub wasm_stack: usize,
}

impl Default for Limits {
    fn default() -> Self {
        wire::Limits::DEFAULT.into()
    }
}

/// The part of `store_bytes` above `memory_bytes` that no policy raises.
const MORE_STORE: usize = 32 << 20;

impl From<wire::Limits> for Limits {
    fn from(grant: wire::Limits) -> Self {
        Self {
            memory_bytes: grant.memory,
            store_bytes: grant.memory + grant.memory.min(MORE_STORE),
            table_elements: 4096,
            instances: 32,
            memories: 8,
            tables: 8,
            data_bytes: grant.transfer,
            module_bytes: grant.module,
            wasm_stack: 512 << 10,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Options {
    pub limits: Limits,
    pub collector: Collector,
    /// Wasmtime asks for `max(2 * current, current + required)` and does not
    /// retry with less when that is refused. While objects are small against
    /// the heap, this doubles, and then a power-of-two start reaches a
    /// power-of-two cap.
    pub gc_initial: u64,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            limits: Limits::default(),
            collector: Collector::Copying,
            gc_initial: 1 << 20,
        }
    }
}

struct Usage {
    limits: Limits,
    total: usize,
    /// Why this refused to give memory.
    refused: Option<String>,
}

impl ResourceLimiter for Usage {
    fn memory_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        let total = self.total.saturating_add(desired.saturating_sub(current));
        if desired > self.limits.memory_bytes {
            self.refused = Some(wire::refused_growth(desired));
            return Ok(false);
        }
        if total > self.limits.store_bytes {
            let all = self.limits.store_bytes;
            self.refused = Some(format!("all memories together may have {all} bytes"));
            return Ok(false);
        }
        // The guest chose `maximum` itself.
        let ok = maximum.is_none_or(|m| desired <= m);
        // An allowed growth that then fails in the OS stays counted. That errs
        // on the strict side and the store lives for one call.
        if ok {
            self.total = total
        }
        Ok(ok)
    }

    fn table_growing(
        &mut self,
        _: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        Ok(desired <= self.limits.table_elements && maximum.is_none_or(|m| desired <= m))
    }

    fn instances(&self) -> usize {
        self.limits.instances
    }
    fn memories(&self) -> usize {
        self.limits.memories
    }
    fn tables(&self) -> usize {
        self.limits.tables
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Stop {
    Timeout,
    Cancelled,
}

impl From<Stop> for Failure {
    fn from(stop: Stop) -> Self {
        match stop {
            Stop::Timeout => Self::new("timeout", wire::TIMEOUT),
            Stop::Cancelled => Self::new("cancelled", wire::CANCELLED),
        }
    }
}

#[derive(Default)]
struct Current {
    call: Option<u64>,
    deadline: Option<Instant>,
    reason: Option<Stop>,
    /// The highest call number that has begun.
    last: u64,
    /// Cancelled before they began.
    early: BTreeSet<u64>,
    closed: bool,
}

/// Ends the running call by an epoch tick. Call numbers increase. The number
/// stops a late cancellation from hitting the next call, and keeps one that
/// overtakes its call until that call begins.
#[derive(Clone)]
pub struct Canceller {
    engine: Engine,
    state: Arc<(Mutex<Current>, Condvar)>,
}

impl Canceller {
    fn new(engine: Engine) -> Self {
        Self {
            engine,
            state: Arc::default(),
        }
    }

    fn watch(&self) {
        let (lock, wake) = &*self.state;
        let mut s = lock.lock().unwrap();
        while !s.closed {
            s = match s.deadline {
                None => wake.wait(s).unwrap(),
                Some(at) => {
                    let now = Instant::now();
                    if at <= now {
                        self.stop(&mut s, Stop::Timeout);
                        s
                    } else {
                        wake.wait_timeout(s, at - now).unwrap().0
                    }
                }
            };
        }
    }

    fn stop(&self, s: &mut Current, reason: Stop) {
        s.deadline = None;
        s.reason = Some(reason);
        self.engine.increment_epoch();
    }

    pub fn cancel(&self, call: u64) {
        let mut s = self.state.0.lock().unwrap();
        if s.call == Some(call) {
            if s.reason.is_none() {
                self.stop(&mut s, Stop::Cancelled);
            }
        } else if call > s.last {
            s.early.insert(call);
        }
    }

    /// Fails when the call was cancelled before it began.
    fn begin(&self, call: u64, timeout: Duration) -> Result<(), Stop> {
        let mut s = self.state.0.lock().unwrap();
        s.last = s.last.max(call);
        let early = s.early.remove(&call);
        s.early.retain(|&c| c > call);
        if early {
            return Err(Stop::Cancelled);
        }
        s.call = Some(call);
        s.deadline = Some(Instant::now() + timeout);
        s.reason = None;
        self.state.1.notify_one();
        Ok(())
    }

    /// Why the result must not be delivered. The watcher may not have run yet
    /// when the deadline has passed, so this looks at the clock itself.
    fn end(&self) -> Option<Stop> {
        let mut s = self.state.0.lock().unwrap();
        s.call = None;
        let late = s.deadline.take().is_some_and(|at| at <= Instant::now());
        s.reason.take().or(late.then_some(Stop::Timeout))
    }

    fn close(&self) {
        self.state.0.lock().unwrap().closed = true;
        self.state.1.notify_one();
    }
}

/// The engine under the limits of one policy entry.
#[derive(Clone)]
pub struct Runtime {
    engine: Engine,
    pub options: Options,
    pub canceller: Canceller,
    _watcher: Arc<Watcher>,
}

/// Ends its thread with the last [`Runtime`] of the engine.
struct Watcher(Canceller, Option<JoinHandle<()>>);

impl Drop for Watcher {
    fn drop(&mut self) {
        self.0.close();
        let _ = self.1.take().map(JoinHandle::join);
    }
}

/// The most that a result may take while it is lifted, however high
/// `transfer_limit` is. The arguments take as much, and [`process::MEMORY`]
/// has to hold both and the guest.
const LIFTED: usize = 256 << 20;

/// One request.
pub struct Call<'a> {
    /// Increases with every call of a [`Runtime`].
    pub number: u64,
    pub export: &'a str,
    pub args: &'a [u8],
    pub fuel: u64,
    pub timeout: Duration,
}

/// The limits of one step of a session.
#[derive(Clone, Copy)]
pub struct Bounds {
    /// As in [`Call`].
    pub number: u64,
    pub fuel: u64,
    pub timeout: Duration,
}

/// What a call used. Only tests read this.
#[derive(Debug, Clone, Copy, Default)]
pub struct Stats {
    pub fuel: u64,
    pub gc_heap: u64,
    pub memory_total: u64,
}

#[derive(Debug)]
pub struct Outcome {
    pub stats: Stats,
    pub result: Result<Vec<u8>, Failure>,
}

impl Runtime {
    pub fn new(options: Options) -> wasmtime::Result<Self> {
        let mut c = Config::new();
        // What check.rs validates with, and nothing that is on by default.
        c.wasm_features(wasmparser::WasmFeatures::all(), false);
        c.wasm_features(check::FEATURES, true);
        // Wasmtime's own adapters between composed components use two memories.
        // Guests still cannot: check.rs rejects them first.
        c.wasm_multi_memory(true);
        c.consume_fuel(true)
            .epoch_interruption(true)
            .max_wasm_stack(options.limits.wasm_stack)
            .collector(options.collector)
            .cranelift_opt_level(OptLevel::Speed)
            // Fuel charged for data segments otherwise differs between hosts.
            .memory_init_cow(false)
            // Reserve what a policy can allow, not 4 GiB for each memory. A
            // larger memory would move, and need room for both copies.
            .memory_reservation(wire::Limits::MAX.memory as u64)
            .memory_reservation_for_growth(0)
            .gc_heap_initial_size(options.gc_initial)
            // Failure texts must not depend on code offsets.
            .wasm_backtrace_max_frames(None);
        let engine = Engine::new(&c)?;
        let canceller = Canceller::new(engine.clone());
        let timer = canceller.clone();
        let thread = std::thread::spawn(move || timer.watch());
        Ok(Self {
            engine,
            options,
            _watcher: Arc::new(Watcher(canceller.clone(), Some(thread))),
            canceller,
        })
    }

    /// The same engine and calls for a component with other limits.
    pub fn with_limits(&self, limits: wire::Limits) -> Self {
        let mut runtime = self.clone();
        runtime.options.limits = limits.into();
        runtime
    }

    pub fn check(&self, bytes: &[u8]) -> Result<(), Failure> {
        check::check(bytes, &self.options.limits)
    }

    pub fn compile(&self, bytes: &[u8]) -> Result<Component, Failure> {
        self.check(bytes)?;
        Component::from_binary(&self.engine, bytes)
            .map_err(|e| Failure::new("compile", format!("{e:#}")))
    }

    fn store(&self) -> Store<Usage> {
        let mut store = Store::new(
            &self.engine,
            Usage {
                limits: self.options.limits.clone(),
                total: 0,
                refused: None,
            },
        );
        store.limiter(|u| u);
        store
    }

    /// One step under the limits of a call.
    fn step<T>(
        &self,
        store: &mut Store<Usage>,
        bounds: Bounds,
        step: impl FnOnce(&mut Store<Usage>) -> wasmtime::Result<T>,
    ) -> Result<T, Failure> {
        store.set_epoch_deadline(1);
        store
            .set_fuel(bounds.fuel)
            .map_err(|e| Failure::new("internal", e.to_string()))?;
        // Bounds what the host allocates while lifting, before we can measure.
        // The unit is host bytes: a one-byte record field costs over 64.
        let limits = &self.options.limits;
        store.set_hostcall_fuel(limits.data_bytes.saturating_mul(256).min(LIFTED));
        store.data_mut().refused = None;
        self.canceller.begin(bounds.number, bounds.timeout)?;
        let result = step(store);
        let stop = self.canceller.end();
        let refused = store.data_mut().refused.take();
        match (stop, result) {
            // A result that arrives with the deadline is not delivered.
            (Some(stop), _) => Err(stop.into()),
            (None, Err(e)) => Err(classify(e, refused, bounds.fuel, limits)),
            (None, Ok(v)) => Ok(v),
        }
    }

    /// A fresh store and instance, one call, then everything is dropped. The
    /// arguments and the result are in the format of [`wire`].
    pub fn call(&self, component: &Component, call: Call<'_>) -> Outcome {
        let mut store = self.store();
        let bounds = Bounds {
            number: call.number,
            fuel: call.fuel,
            timeout: call.timeout,
        };
        let result = self.step(&mut store, bounds, |store| {
            self.run(store, component, &call)
        });
        let stats = Stats {
            fuel: call.fuel - store.get_fuel().unwrap_or(0),
            gc_heap: store.gc_heap_capacity() as u64,
            memory_total: store.data().total as u64,
        };
        Outcome { stats, result }
    }

    /// The instance of a session, which owns at most `limit` resources.
    pub fn open(
        &self,
        component: &Component,
        limit: usize,
        bounds: Bounds,
    ) -> Result<Session, Failure> {
        let mut store = self.store();
        let instance = self.step(&mut store, bounds, |store| {
            // The linker is always empty.
            Linker::new(&self.engine).instantiate(store, component)
        })?;
        Ok(Session {
            store,
            instance,
            component: component.clone(),
            resources: Resources::new(limit),
        })
    }

    /// One call in a session. After an error of another kind than
    /// [`wire::REFUSED`] the caller has to drop the session.
    pub fn enter(
        &self,
        session: &mut Session,
        export: &str,
        mut args: &[u8],
        bounds: Bounds,
    ) -> Result<Vec<u8>, Failure> {
        let Session {
            store,
            instance,
            component,
            resources,
        } = session;
        let limit = self.options.limits.data_bytes;
        let (parent, name) = match export.rsplit_once('#') {
            Some((interface, name)) => (Some(interface), name),
            None => (None, export),
        };
        let Some(resource) = name.strip_prefix(wire::DROP) else {
            let export = self
                .export(component, export)
                .map_err(|e| refused(e.message))?;
            return self.step(store, bounds, |store| {
                let func = instance.get_func(&mut *store, export).expect("checked");
                let handles = Handles {
                    table: Some(resources),
                    ..Handles::default()
                };
                invoke(store, &func, args, limit, handles)
            });
        };
        let missing = || refused(format!("WIT component has no resource '{resource}'"));
        let parent = parent
            .map(|name| component.get_export_index(None, name).ok_or_else(missing))
            .transpose()?;
        // The handle decides which resource ends. This is only its type.
        let found = instance.get_export(&mut *store, parent.as_ref(), resource);
        let Some((ComponentItem::Resource(ty), _)) = found else {
            return Err(missing());
        };
        let mut handles = Handles {
            table: Some(resources),
            ..Handles::default()
        };
        let own = Codec::new(Type::Own(ty));
        let value = own
            .decode(
                &mut args,
                &mut Budget::new(Side::Input, limit),
                &mut handles,
            )
            .map_err(|e| refused(e.message))?;
        session::transfer(&mut handles)?;
        let Val::Resource(resource) = value else {
            unreachable!("decoded a resource")
        };
        self.step(store, bounds, |store| resource.resource_drop(store))?;
        Ok(Vec::new())
    }

    /// Drops what the session still owns, the newest first. The first
    /// destructor that traps ends this, because the instance is lost then.
    pub fn close(&self, mut session: Session, bounds: Bounds) -> Result<(), Failure> {
        let left = session.resources.drain();
        self.step(&mut session.store, bounds, |store| {
            left.into_iter()
                .try_for_each(|resource| resource.resource_drop(&mut *store))
        })
    }

    fn run(
        &self,
        store: &mut Store<Usage>,
        component: &Component,
        call: &Call<'_>,
    ) -> wasmtime::Result<Vec<u8>> {
        let export = self.export(component, call.export).map_err(Tagged)?;
        // The linker is always empty.
        let instance = Linker::new(&self.engine).instantiate(&mut *store, component)?;
        let func = instance.get_func(&mut *store, export).expect("checked");
        let limit = self.options.limits.data_bytes;
        invoke(store, &func, call.args, limit, Handles::default())
    }

    /// `name` is a world-level function, `interface#name` one in that interface.
    ///
    /// Wasmtime's own lookup falls back to a semver-compatible version: asked
    /// for `a:b/c@1.0.0` it returns `a:b/c@1.2.0`. A grant names one version, so
    /// the literal names in the component's type decide first. A bare name
    /// never reaches into an interface.
    fn export(&self, component: &Component, export: &str) -> Result<ComponentExportIndex, Failure> {
        let missing = || {
            Failure::new(
                "export",
                format!("WIT component has no function '{export}'"),
            )
        };
        let (interface, name) = match export.split_once('#') {
            Some((interface, name)) => (Some(interface), name),
            None => (None, export),
        };
        let ty = component.component_type();
        let item = |e: types::ComponentExtern<'_>| e.ty;
        let (found, parent) = match interface {
            None => (ty.get_export(&self.engine, name).map(item), None),
            Some(interface) => {
                let Some(ComponentItem::ComponentInstance(i)) =
                    ty.get_export(&self.engine, interface).map(item)
                else {
                    return Err(missing());
                };
                let parent = component.get_export_index(None, interface);
                (
                    i.get_export(&self.engine, name).map(item),
                    Some(parent.ok_or_else(missing)?),
                )
            }
        };
        if !matches!(found, Some(ComponentItem::ComponentFunc(_))) {
            return Err(missing());
        }
        component
            .get_export_index(parent.as_ref(), name)
            .ok_or_else(missing)
    }
}

#[derive(Debug)]
struct Tagged(Failure);
impl fmt::Display for Tagged {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}
impl std::error::Error for Tagged {}

fn invoke(
    store: &mut Store<Usage>,
    func: &Func,
    mut args: &[u8],
    limit: usize,
    mut handles: Handles<'_>,
) -> wasmtime::Result<Vec<u8>> {
    let ty = func.ty(&*store);
    let mut budget = Budget::new(Side::Input, limit);
    let mut values = Vec::new();
    // Nothing has run in the session so far.
    let session = handles.table.is_some();
    let early = |e: Failure| Tagged(if session { refused(e.message) } else { e });
    for (_, ty) in ty.params() {
        let value = Codec::new(ty).decode(&mut args, &mut budget, &mut handles);
        values.push(value.map_err(early)?);
    }
    if !args.is_empty() {
        return Err(early(Failure::new("protocol", "too many WIT arguments")).into());
    }
    session::transfer(&mut handles).map_err(Tagged)?;
    let mut results = vec![Val::Bool(false); ty.results().len()];
    func.call(&mut *store, &values, &mut results)?;
    if let Some(table) = &handles.table {
        let mut new = Vec::new();
        results.iter().for_each(|v| value::results(v, &mut new));
        if new.len() > table.room() {
            let full = table.full();
            // Nobody else could drop them.
            for resource in new.into_iter().rev() {
                resource.resource_drop(&mut *store)?;
            }
            return Err(Tagged(full).into());
        }
    }
    let mut out = Vec::new();
    let mut budget = Budget::new(Side::Output, limit);
    for (ty, v) in ty.results().zip(&results) {
        Codec::new(ty)
            .encode(v, &mut out, &mut budget, &mut handles)
            .map_err(Tagged)?;
    }
    Ok(out)
}

/// A guest usually traps after a growth that was refused. The error then names
/// the limit and the trap, whichever kind of memory it was.
fn classify(e: wasmtime::Error, refused: Option<String>, fuel: u64, limits: &Limits) -> Failure {
    if let Some(Tagged(f)) = e.downcast_ref() {
        return f.clone();
    }
    let (kind, message) = match (e.downcast_ref::<Trap>(), refused) {
        (Some(Trap::OutOfFuel), _) => ("fuel", wire::out_of_fuel(fuel)),
        (Some(Trap::StackOverflow), _) => ("stack", "WIT guest used up its call stack".into()),
        (Some(Trap::HostcallFuelExhausted), _) => (
            "data",
            if limits.data_bytes.saturating_mul(256) > LIFTED {
                format!("WIT output needs more than {LIFTED} bytes in the component helper")
            } else {
                wire::too_much_data(Side::Output, limits.data_bytes)
            },
        ),
        (_, Some(refused)) => (
            "memory",
            wire::out_of_memory(limits.memory_bytes, &refused, &format!("{e:#}")),
        ),
        (Some(_), None) => ("trap", format!("WIT guest trapped: {e:#}")),
        (None, None) => ("guest", format!("WIT guest failed: {e:#}")),
    };
    Failure::new(kind, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No watcher runs here, so only `end` can notice the deadline.
    #[test]
    fn a_late_result_is_suppressed_without_the_watcher() {
        let c = Canceller::new(Engine::default());
        c.begin(1, Duration::ZERO).unwrap();
        assert_eq!(c.end(), Some(Stop::Timeout));
        c.begin(2, Duration::from_secs(60)).unwrap();
        assert_eq!(c.end(), None);
        c.begin(3, Duration::from_secs(60)).unwrap();
        c.cancel(3);
        assert_eq!(c.end(), Some(Stop::Cancelled), "finished before it noticed");
    }

    #[test]
    fn cancellations_are_kept_for_their_call_only() {
        let c = Canceller::new(Engine::default());
        let long = Duration::from_secs(60);
        c.cancel(2);
        c.begin(1, long).unwrap();
        assert_eq!(c.end(), None);
        assert_eq!(c.begin(2, long), Err(Stop::Cancelled));
        c.cancel(1);
        c.cancel(2);
        c.begin(3, long).unwrap();
        assert_eq!(c.end(), None);
        assert!(c.state.0.lock().unwrap().early.is_empty());
    }

    #[test]
    fn dropping_a_runtime_ends_its_watcher() {
        let r = Runtime::new(Options::default()).unwrap();
        let state = Arc::downgrade(&r.canceller.state);
        assert_eq!(
            state.strong_count(),
            3,
            "the runtime, its watcher, a thread"
        );
        let other = r.with_limits(wire::Limits::MAX);
        drop(r);
        assert_eq!(state.strong_count(), 3, "the engine is still in use");
        drop(other);
        assert_eq!(state.strong_count(), 0);
    }
}
