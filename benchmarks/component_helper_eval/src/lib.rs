//! Evaluation prototype for Issue #670. Not a product crate: #674 decides the
//! real protocol. What is meant to survive is the set of Wasmtime settings and
//! the order of the checks.
#[cfg(feature = "cabi")]
mod cabi;
mod check;
pub mod wire;

use std::{
    fmt,
    sync::{Arc, Condvar, Mutex},
    time::{Duration, Instant},
};
pub use wasmtime;
use wasmtime::{
    Collector, Config, Engine, OptLevel, ResourceLimiter, Store, Trap,
    component::{Component, Func, Instance, Linker, Val},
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
    /// The heap doubles from here and a refused doubling is not retried with
    /// less, so only a power-of-two start reaches a power-of-two cap.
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
}

/// Ends the running call by an epoch tick. The call number stops a late
/// cancellation from hitting the next call.
#[derive(Clone)]
pub struct Canceller {
    engine: Engine,
    state: Arc<(Mutex<Current>, Condvar)>,
}

impl Canceller {
    fn new(engine: Engine) -> Self {
        let this = Self {
            engine,
            state: Arc::default(),
        };
        let timer = this.clone();
        std::thread::spawn(move || timer.watch());
        this
    }

    fn watch(&self) {
        let (lock, wake) = &*self.state;
        let mut s = lock.lock().unwrap();
        loop {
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
        if s.call == Some(call) && s.reason.is_none() {
            self.stop(&mut s, "cancelled");
        }
    }

    fn begin(&self, call: u64, timeout: Duration) {
        let mut s = self.state.0.lock().unwrap();
        *s = Current {
            call: Some(call),
            deadline: Some(Instant::now() + timeout),
            reason: None,
        };
        self.state.1.notify_one();
    }

    fn end(&self) -> Option<&'static str> {
        std::mem::take(&mut *self.state.0.lock().unwrap()).reason
    }
}

pub struct Runtime {
    engine: Engine,
    pub options: Options,
    pub canceller: Canceller,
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
        Ok(Self {
            engine,
            options,
            canceller,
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
        let data = limits.data_bytes;
        let fuel = limits.fuel;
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
        // The unit is host bytes: one list element costs a whole `Val`.
        store.set_hostcall_fuel(data.saturating_mul(size_of::<Val>()));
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
        self.canceller.begin(call, timeout);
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
        let start = Instant::now();
        // The linker is always empty.
        let instance = Linker::new(&self.engine).instantiate(&mut *store, component)?;
        stats.instantiate_us = start.elapsed().as_micros() as u64;
        let func = lookup(store, &instance, export).ok_or_else(|| {
            wasmtime::Error::from(Tagged(Failure::new(
                "export",
                format!("no function `{export}`"),
            )))
        })?;
        let start = Instant::now();
        let value = invoke(store, &func, args, self.options.limits.data_bytes);
        stats.call_us = start.elapsed().as_micros() as u64;
        value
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
        let func = lookup(&mut store, &instance, export).expect("export");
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

/// `name` is a world-level function, `interface#name` one in that interface.
/// A bare name never reaches into an interface.
fn lookup(store: &mut Store<Usage>, instance: &Instance, export: &str) -> Option<Func> {
    match export.split_once('#') {
        None => instance.get_func(&mut *store, export),
        Some((interface, name)) => {
            let interface = instance.get_export_index(&mut *store, None, interface)?;
            let index = instance.get_export_index(&mut *store, Some(&interface), name)?;
            instance.get_func(&mut *store, index)
        }
    }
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
        size += data_size(&v);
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
    let size: usize = results.iter().map(data_size).sum();
    if size > limit {
        return Err(Tagged(Failure::new(
            "output-size",
            format!("{size} bytes exceed {limit}"),
        ))
        .into());
    }
    results.first().map(Val::to_wave).transpose()
}

/// Payload bytes, close to the canonical layout without its padding.
fn data_size(v: &Val) -> usize {
    let payload = |p: &Option<Box<Val>>| p.as_deref().map_or(0, data_size);
    match v {
        Val::Bool(_) | Val::S8(_) | Val::U8(_) => 1,
        Val::S16(_) | Val::U16(_) => 2,
        Val::S32(_) | Val::U32(_) | Val::Float32(_) | Val::Char(_) => 4,
        Val::S64(_) | Val::U64(_) | Val::Float64(_) => 8,
        Val::String(s) => 8 + s.len(),
        Val::List(vs) => 8 + vs.iter().map(data_size).sum::<usize>(),
        Val::Tuple(vs) => vs.iter().map(data_size).sum(),
        Val::Record(fs) => fs.iter().map(|(_, v)| data_size(v)).sum(),
        Val::Variant(_, p) | Val::Option(p) => 1 + payload(p),
        Val::Result(Ok(p) | Err(p)) => 1 + payload(p),
        Val::Enum(_) => 1,
        Val::Flags(names) => 4 + names.len(),
        _ => usize::MAX / 4,
    }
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
