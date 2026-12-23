//! Evaluation prototype for Issue #670. Not a product crate: #674 decides the
//! real protocol. What is meant to survive is the set of Wasmtime settings and
//! the order of the checks.
#[cfg(feature = "cabi")]
mod cabi;
mod check;
mod size;
pub mod wire;

use std::{
    collections::BTreeSet,
    fmt,
    sync::{Arc, Condvar, Mutex},
    thread::JoinHandle,
    time::{Duration, Instant},
};
pub use wasmtime;
use wasmtime::{
    Collector, Config, Engine, OptLevel, ResourceLimiter, Store, Trap,
    component::{
        Component, ComponentExportIndex, Func, Linker, Val,
        types::{self, ComponentItem, Type},
    },
};

pub const HANDSHAKE: &str = "shiki-component-helper/0 wasmtime/52.0.1";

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
        write!(f, "{}: {}", self.kind, self.message)
    }
}

pub(crate) fn fail<T>(kind: &'static str, message: impl Into<String>) -> Result<T, Failure> {
    Err(Failure::new(kind, message))
}

/// ADR 0364 section 7, plus the store-wide limits a composed component needs.
#[derive(Debug, Clone)]
pub struct Limits {
    pub fuel: u64,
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
        Self {
            fuel: 10_000_000,
            memory_bytes: 32 << 20,
            store_bytes: 64 << 20,
            table_elements: 4096,
            instances: 32,
            memories: 8,
            tables: 8,
            data_bytes: 64 << 10,
            module_bytes: 4 << 20,
            wasm_stack: 512 << 10,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Options {
    pub limits: Limits,
    pub collector: Collector,
    pub optimize: bool,
    pub parallel: bool,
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
            optimize: true,
            // Rayon would take every core, and the empty environment hides
            // RAYON_NUM_THREADS from it.
            parallel: false,
            gc_initial: 1 << 20,
        }
    }
}

struct Usage {
    limits: Limits,
    total: usize,
    refused: Option<usize>,
}

impl ResourceLimiter for Usage {
    fn memory_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        let total = self.total.saturating_add(desired.saturating_sub(current));
        let ok = desired <= self.limits.memory_bytes
            && total <= self.limits.store_bytes
            && maximum.is_none_or(|m| desired <= m);
        // An allowed growth that then fails in the OS stays counted. That errs
        // on the strict side and the store lives for one call.
        if ok {
            self.total = total
        } else {
            self.refused = Some(desired)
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

#[derive(Default)]
struct Current {
    call: Option<u64>,
    deadline: Option<Instant>,
    reason: Option<&'static str>,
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
                        self.stop(&mut s, "timeout");
                        s
                    } else {
                        wake.wait_timeout(s, at - now).unwrap().0
                    }
                }
            };
        }
    }

    fn stop(&self, s: &mut Current, reason: &'static str) {
        s.deadline = None;
        s.reason = Some(reason);
        self.engine.increment_epoch();
    }

    pub fn cancel(&self, call: u64) {
        let mut s = self.state.0.lock().unwrap();
        if s.call == Some(call) {
            if s.reason.is_none() {
                self.stop(&mut s, "cancelled");
            }
        } else if call > s.last {
            s.early.insert(call);
        }
    }

    /// Fails when the call was cancelled before it began.
    fn begin(&self, call: u64, timeout: Duration) -> Result<(), &'static str> {
        let mut s = self.state.0.lock().unwrap();
        s.last = s.last.max(call);
        let early = s.early.remove(&call);
        s.early.retain(|&c| c > call);
        if early {
            return Err("cancelled");
        }
        s.call = Some(call);
        s.deadline = Some(Instant::now() + timeout);
        s.reason = None;
        self.state.1.notify_one();
        Ok(())
    }

    /// Why the result must not be delivered. The watcher may not have run yet
    /// when the deadline has passed, so this looks at the clock itself.
    fn end(&self) -> Option<&'static str> {
        let mut s = self.state.0.lock().unwrap();
        s.call = None;
        let late = s.deadline.take().is_some_and(|at| at <= Instant::now());
        s.reason.take().or(late.then_some("timeout"))
    }

    fn close(&self) {
        self.state.0.lock().unwrap().closed = true;
        self.state.1.notify_one();
    }
}

pub struct Runtime {
    engine: Engine,
    pub options: Options,
    pub canceller: Canceller,
    watcher: Option<JoinHandle<()>>,
}

impl Drop for Runtime {
    fn drop(&mut self) {
        self.canceller.close();
        let _ = self.watcher.take().map(JoinHandle::join);
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Stats {
    pub instantiate_us: u64,
    pub call_us: u64,
    pub fuel: u64,
    pub gc_heap: u64,
    pub memory_total: u64,
}

#[derive(Debug)]
pub struct Outcome {
    pub stats: Stats,
    pub result: Result<Option<String>, Failure>,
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
            .cranelift_opt_level(if options.optimize {
                OptLevel::Speed
            } else {
                OptLevel::None
            })
            .parallel_compilation(options.parallel)
            // Fuel charged for data segments otherwise differs between hosts.
            .memory_init_cow(false)
            // Reserve what the limits allow, not 4 GiB for each memory.
            .memory_reservation(options.limits.memory_bytes as u64)
            .memory_reservation_for_growth(0)
            .gc_heap_initial_size(options.gc_initial)
            // Failure texts must not depend on code offsets.
            .wasm_backtrace_max_frames(None);
        let engine = Engine::new(&c)?;
        let canceller = Canceller::new(engine.clone());
        let timer = canceller.clone();
        let watcher = Some(std::thread::spawn(move || timer.watch()));
        Ok(Self {
            engine,
            options,
            canceller,
            watcher,
        })
    }

    pub fn check(&self, bytes: &[u8]) -> Result<(), Failure> {
        check::check(bytes, &self.options.limits)
    }

    pub fn compile(&self, bytes: &[u8]) -> Result<Component, Failure> {
        self.check(bytes)?;
        Component::from_binary(&self.engine, bytes)
            .map_err(|e| Failure::new("compile", format!("{e:#}")))
    }

    fn store(&self) -> Result<Store<Usage>, Failure> {
        let limits = self.options.limits.clone();
        let fuel = limits.fuel;
        let limits_host = limits.data_bytes.saturating_mul(256);
        let mut store = Store::new(
            &self.engine,
            Usage {
                limits,
                total: 0,
                refused: None,
            },
        );
        store.limiter(|u| u);
        store.set_epoch_deadline(1);
        store
            .set_fuel(fuel)
            .map_err(|e| Failure::new("internal", e.to_string()))?;
        // Bounds what the host allocates while lifting, before we can measure.
        // The unit is host bytes: a one-byte record field costs over 64.
        store.set_hostcall_fuel(limits_host);
        Ok(store)
    }

    /// A fresh store and instance, one call, then everything is dropped.
    pub fn call(
        &self,
        component: &Component,
        call: u64,
        export: &str,
        args: &[String],
        timeout: Duration,
    ) -> Outcome {
        let mut stats = Stats::default();
        let mut store = match self.store() {
            Ok(s) => s,
            Err(e) => {
                return Outcome {
                    stats,
                    result: Err(e),
                };
            }
        };
        if let Err(kind) = self.canceller.begin(call, timeout) {
            return Outcome {
                stats,
                result: fail(kind, "the call was interrupted"),
            };
        }
        let result = self.run(&mut store, component, export, args, &mut stats);
        let reason = self.canceller.end();
        stats.fuel = self.options.limits.fuel - store.get_fuel().unwrap_or(0);
        stats.gc_heap = store.gc_heap_capacity() as u64;
        stats.memory_total = store.data().total as u64;
        let refused = store.data().refused;
        let result = match (reason, result) {
            // A result that arrives with the deadline is not delivered.
            (Some(kind), _) => fail(kind, "the call was interrupted"),
            (None, Err(e)) => Err(classify(e, refused)),
            (None, Ok(v)) => Ok(v),
        };
        Outcome { stats, result }
    }

    fn run(
        &self,
        store: &mut Store<Usage>,
        component: &Component,
        export: &str,
        args: &[String],
        stats: &mut Stats,
    ) -> wasmtime::Result<Option<String>> {
        let export = self.export(component, export).map_err(Tagged)?;
        let start = Instant::now();
        // The linker is always empty.
        let instance = Linker::new(&self.engine).instantiate(&mut *store, component)?;
        stats.instantiate_us = start.elapsed().as_micros() as u64;
        let func = instance.get_func(&mut *store, export).expect("checked");
        let start = Instant::now();
        let value = invoke(store, &func, args, self.options.limits.data_bytes);
        stats.call_us = start.elapsed().as_micros() as u64;
        value
    }

    /// `name` is a world-level function, `interface#name` one in that interface.
    ///
    /// Wasmtime's own lookup falls back to a semver-compatible version: asked
    /// for `a:b/c@1.0.0` it returns `a:b/c@1.2.0`. A grant names one version, so
    /// the literal names in the component's type decide first. A bare name
    /// never reaches into an interface.
    fn export(&self, component: &Component, export: &str) -> Result<ComponentExportIndex, Failure> {
        let missing = || Failure::new("export", format!("no function `{export}`"));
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

    /// Latency of an instance that stays alive. Only for the measurements.
    pub fn reuse(
        &self,
        component: &Component,
        export: &str,
        args: &[String],
        calls: u32,
    ) -> wasmtime::Result<Duration> {
        let mut store = self.store().map_err(Tagged)?;
        let instance = Linker::new(&self.engine).instantiate(&mut store, component)?;
        let export = self.export(component, export).map_err(Tagged)?;
        let func = instance.get_func(&mut store, export).expect("checked");
        let start = Instant::now();
        for _ in 0..calls {
            store.set_fuel(self.options.limits.fuel)?;
            invoke(&mut store, &func, args, self.options.limits.data_bytes)?;
        }
        Ok(start.elapsed() / calls)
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

fn measure(ty: &Type, v: &Val) -> wasmtime::Result<usize> {
    let size = size::Sizer::new(ty.clone()).size(v);
    size.ok_or_else(|| Tagged(Failure::new("value", "unsupported value")).into())
}

fn invoke(
    store: &mut Store<Usage>,
    func: &Func,
    args: &[String],
    limit: usize,
) -> wasmtime::Result<Option<String>> {
    let bad = |m: String| wasmtime::Error::from(Tagged(Failure::new("argument", m)));
    let ty = func.ty(&*store);
    let params: Vec<_> = ty.params().map(|(_, t)| t).collect();
    if params.len() != args.len() {
        return Err(bad(format!(
            "expected {} arguments, got {}",
            params.len(),
            args.len()
        )));
    }
    let mut size = 0;
    let mut values = Vec::with_capacity(args.len());
    for (ty, text) in params.iter().zip(args) {
        let v = Val::from_wave(ty, text).map_err(|e| bad(format!("{e:#}")))?;
        size += measure(ty, &v)?;
        values.push(v);
    }
    if size > limit {
        return Err(Tagged(Failure::new(
            "input-size",
            format!("{size} bytes exceed {limit}"),
        ))
        .into());
    }
    let mut results = vec![Val::Bool(false); ty.results().len()];
    func.call(&mut *store, &values, &mut results)?;
    let size = match (ty.results().next(), results.first()) {
        (Some(ty), Some(v)) => measure(&ty, v)?,
        _ => 0,
    };
    if size > limit {
        return Err(Tagged(Failure::new(
            "output-size",
            format!("{size} bytes exceed {limit}"),
        ))
        .into());
    }
    results.first().map(Val::to_wave).transpose()
}

fn classify(e: wasmtime::Error, refused: Option<usize>) -> Failure {
    if let Some(Tagged(f)) = e.downcast_ref() {
        return f.clone();
    }
    let kind = match e.downcast_ref::<Trap>() {
        Some(Trap::OutOfFuel) => "fuel",
        Some(Trap::StackOverflow) => "stack",
        Some(Trap::Interrupt) => "interrupt",
        Some(Trap::HostcallFuelExhausted) => "output-size",
        Some(_) => "trap",
        None if refused.is_some() => "memory",
        None => "guest",
    };
    let note = refused
        .map(|n| format!(" (refused growth to {n} bytes)"))
        .unwrap_or_default();
    Failure::new(kind, format!("{e:#}{note}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No watcher runs here, so only `end` can notice the deadline.
    #[test]
    fn a_late_result_is_suppressed_without_the_watcher() {
        let c = Canceller::new(Engine::default());
        c.begin(1, Duration::ZERO).unwrap();
        assert_eq!(c.end(), Some("timeout"));
        c.begin(2, Duration::from_secs(60)).unwrap();
        assert_eq!(c.end(), None);
        c.begin(3, Duration::from_secs(60)).unwrap();
        c.cancel(3);
        assert_eq!(c.end(), Some("cancelled"), "finished before it noticed");
    }

    #[test]
    fn cancellations_are_kept_for_their_call_only() {
        let c = Canceller::new(Engine::default());
        let long = Duration::from_secs(60);
        c.cancel(2);
        c.begin(1, long).unwrap();
        assert_eq!(c.end(), None);
        assert_eq!(c.begin(2, long), Err("cancelled"));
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
        assert_eq!(state.strong_count(), 2, "the runtime and its watcher");
        drop(r);
        assert_eq!(state.strong_count(), 0);
    }
}
