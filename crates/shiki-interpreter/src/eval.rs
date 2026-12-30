use crate::{
    Checked,
    operations::{Console, Operations},
    types::{Globals, tag},
    value::{Step, Value},
};
use shiki_syntax::*;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io::Write,
    sync::Arc,
};

#[cfg(target_family = "wasm")]
mod browser;
mod generator;
#[cfg(not(target_family = "wasm"))]
mod html;
#[cfg(not(target_family = "wasm"))]
mod loop_profile;
#[cfg(not(target_family = "wasm"))]
pub use loop_profile::{LoopProfile, LoopStats};
mod numeric;
mod owners;
mod parallel;
pub(crate) use numeric::core_ir::CoreVm;

type Scope = HashMap<String, Value>;
type Env = Vec<ScopeFrame>;
type Eval = Result<Value, Exit>;

fn debug_value(label: Value, value: Option<Value>) -> Value {
    if std::env::var("SHIKI_NO_DBG").as_deref() != Ok("1") {
        if let Some(v) = &value {
            eprintln!("{label}{v}");
        } else {
            eprintln!("{label}");
        }
    }
    value.unwrap_or(UNIT)
}
const UNIT: Value = Value::Lit(Literal::Unit);

const SMALL_SCOPE_LIMIT: usize = 8;
// Environments kept for closure calls; deeper recursion allocates as before.
const ENV_POOL: usize = 64;

pub(super) enum ScopeFrame {
    Small(Vec<(String, Value)>),
    Large(Scope),
    Shared(Arc<Scope>),
    /// Arguments by position. The names stay in the closure's or function's
    /// definition, so a call never copies parameter names (ADR 0090, 0155).
    Args(Names, Vec<Value>),
}

/// The parameter names of a frame of positional arguments.
pub(super) enum Names {
    Closure(Arc<Closure>),
    Function(Arc<[String]>),
}

/// Whether two names are equal. Most names that differ already differ in
/// their length or first byte, so those are compared before calling
/// `memcmp` (ADR 0225).
#[inline(always)]
fn same_name(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.as_bytes().first() == b.as_bytes().first() && a == b
}

impl Names {
    #[inline]
    fn get(&self, i: usize) -> Option<&str> {
        match self {
            Self::Closure(c) => c.params.get(i).map(|(n, _)| n.text.as_str()),
            Self::Function(names) => names.get(i).map(String::as_str),
        }
    }

    #[inline]
    fn len(&self) -> usize {
        match self {
            Self::Closure(c) => c.params.len(),
            Self::Function(names) => names.len(),
        }
    }

    fn clone_names(&self) -> Self {
        match self {
            Self::Closure(c) => Self::Closure(Arc::clone(c)),
            Self::Function(names) => Self::Function(Arc::clone(names)),
        }
    }
}

impl ScopeFrame {
    #[inline]
    pub(super) fn new() -> Self {
        Self::Small(Vec::new())
    }

    #[inline]
    pub(super) fn with_capacity(n: usize) -> Self {
        if n <= SMALL_SCOPE_LIMIT {
            Self::Small(Vec::with_capacity(n))
        } else {
            Self::Large(HashMap::with_capacity(n))
        }
    }

    #[inline]
    pub(super) fn shared(map: Arc<Scope>) -> Self {
        Self::Shared(map)
    }

    #[inline]
    pub(super) fn from_map(map: Scope) -> Self {
        Self::Large(map)
    }

    #[inline]
    pub(super) fn is_empty(&self) -> bool {
        match self {
            Self::Small(v) => v.is_empty(),
            Self::Large(m) => m.is_empty(),
            Self::Shared(m) => m.is_empty(),
            Self::Args(_, v) => v.is_empty(),
        }
    }

    /// The position of a parameter. A repeated name resolves to the last
    /// one, as inserting the arguments in order would.
    #[inline]
    fn arg(c: &Names, key: &str) -> Option<usize> {
        (0..c.len())
            .rev()
            .find(|&i| c.get(i).is_some_and(|n| same_name(n, key)))
    }

    #[inline]
    pub(super) fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Self::Small(v) => v
                .iter()
                .find_map(|(k, val)| same_name(k, key).then_some(val)),
            Self::Large(m) => m.get(key),
            Self::Shared(m) => m.get(key),
            Self::Args(c, v) => Self::arg(c, key).and_then(|i| v.get(i)),
        }
    }

    /// Move a binding's value out at its last use (ADR 0105), leaving Unit.
    /// A shared capture frame is immutable, so its value is copied.
    #[inline]
    pub(super) fn take(&mut self, key: &str) -> Option<Value> {
        match self {
            Self::Shared(m) => m.get(key).cloned(),
            other => other.get_mut(key).map(|slot| std::mem::replace(slot, UNIT)),
        }
    }

    #[inline]
    pub(super) fn get_mut(&mut self, key: &str) -> Option<&mut Value> {
        match self {
            Self::Small(v) => v
                .iter_mut()
                .find_map(|(k, val)| same_name(k, key).then_some(val)),
            Self::Large(m) => m.get_mut(key),
            Self::Shared(_) => None,
            Self::Args(c, v) => Self::arg(c, key).and_then(|i| v.get_mut(i)),
        }
    }

    /// Name each argument, for the rare frame that gains another binding.
    fn named(c: &Names, values: Vec<Value>) -> Self {
        let mut frame = Self::with_capacity(values.len());
        for (i, v) in values.into_iter().enumerate() {
            if let Some(n) = c.get(i) {
                frame.insert(n.to_string(), v);
            }
        }
        frame
    }

    #[inline]
    pub(super) fn insert(&mut self, key: String, value: Value) {
        match self {
            Self::Small(v) => {
                for (k, slot) in v.iter_mut() {
                    if same_name(k, &key) {
                        *slot = value;
                        return;
                    }
                }
                if v.len() < SMALL_SCOPE_LIMIT {
                    v.push((key, value));
                } else {
                    let mut map = HashMap::with_capacity(v.len() + 2);
                    for (k, val) in v.drain(..) {
                        map.insert(k, val);
                    }
                    map.insert(key, value);
                    *self = Self::Large(map);
                }
            }
            Self::Large(m) => {
                m.insert(key, value);
            }
            Self::Shared(_) => unreachable!("immutable shared capture frame"),
            Self::Args(c, v) => {
                if let Some(i) = Self::arg(c, &key) {
                    v[i] = value;
                } else {
                    let c = c.clone_names();
                    let values = std::mem::take(v);
                    *self = Self::named(&c, values);
                    self.insert(key, value);
                }
            }
        }
    }

    #[inline]
    pub(super) fn clear(&mut self) {
        match self {
            Self::Small(v) => v.clear(),
            Self::Large(m) => m.clear(),
            Self::Shared(_) | Self::Args(..) => *self = Self::Small(Vec::new()),
        }
    }

    pub(super) fn extend_from(&mut self, other: Self) {
        match other {
            Self::Small(v) => {
                for (k, val) in v {
                    self.insert(k, val);
                }
            }
            Self::Large(m) => {
                for (k, val) in m {
                    self.insert(k, val);
                }
            }
            Self::Shared(m) => {
                for (k, val) in m.iter() {
                    self.insert(k.clone(), val.clone());
                }
            }
            Self::Args(c, v) => self.extend_from(Self::named(&c, v)),
        }
    }

    pub(super) fn to_map(&self) -> Scope {
        match self {
            Self::Small(v) => v.iter().cloned().collect(),
            Self::Large(m) => m.clone(),
            Self::Shared(m) => (**m).clone(),
            Self::Args(c, v) => Self::named(c, v.clone()).into_map(),
        }
    }

    pub(super) fn into_map(self) -> Scope {
        match self {
            Self::Small(v) => v.into_iter().collect(),
            Self::Large(m) => m,
            Self::Shared(m) => (*m).clone(),
            Self::Args(c, v) => Self::named(&c, v).into_map(),
        }
    }

    pub(super) fn values_depth(&self, span: Span) -> Fallible<usize> {
        match self {
            Self::Small(v) => Value::depth(v.iter().map(|(_, val)| val), span),
            Self::Large(m) => Value::depth(m.values(), span),
            Self::Shared(m) => Value::depth(m.values(), span),
            Self::Args(_, v) => Value::depth(v.iter(), span),
        }
    }

    #[cfg(not(target_family = "wasm"))]
    pub(super) fn for_each(&self, mut f: impl FnMut(&str, &Value)) {
        match self {
            Self::Small(v) => {
                for (k, val) in v {
                    f(k, val);
                }
            }
            Self::Large(m) => {
                for (k, val) in m {
                    f(k, val);
                }
            }
            Self::Shared(m) => {
                for (k, val) in m.iter() {
                    f(k, val);
                }
            }
            Self::Args(c, v) => {
                for (i, val) in v.iter().enumerate() {
                    if let Some(n) = c.get(i) {
                        f(n, val);
                    }
                }
            }
        }
    }
}

enum Exit {
    /// `break` to the innermost loop, or `break 'label` (ADR 0099).
    Break(Option<String>, Value),
    Continue(Option<String>),
    Return(Value),
    Trap(Diagnostic),
}

/// Whether a `break` or `continue` with this label ends at the loop with
/// `own` label. A labeled exit passes through every loop with another label.
fn own_exit(target: &Option<String>, own: Option<&Name>) -> bool {
    match target {
        None => true,
        Some(label) => own.is_some_and(|n| n.text == *label),
    }
}

// All registered cleanups run. A trap already in flight has precedence,
// otherwise the first cleanup trap supersedes normal or early completion.
fn cleaned<T>(result: Result<T, Exit>, cleanup: Result<(), Exit>) -> Result<T, Exit> {
    match (result, cleanup) {
        (original @ Err(Exit::Trap(_)), _) | (original, Ok(())) => original,
        (_, Err(error)) => Err(error),
    }
}

fn deferred(stmt: &Statement) -> Option<(&Expr, bool)> {
    if let Statement::Discard(Expr {
        kind: ExprKind::Unary(op, body),
        ..
    }) = stmt
        && matches!(op.as_str(), "defer" | "errdefer")
    {
        return Some((body, op == "errdefer"));
    }
    None
}

fn is_err_value(v: &Value) -> bool {
    matches!(v, Value::Variant(tag, _, _) if tag == "Err")
}

fn should_run_errdefer(result: &Result<Value, Exit>) -> bool {
    match result {
        Ok(v) | Err(Exit::Return(v)) => is_err_value(v),
        Err(Exit::Trap(_)) => true,
        Err(Exit::Break(..) | Exit::Continue(_)) => false,
    }
}

impl From<Diagnostic> for Exit {
    fn from(error: Diagnostic) -> Self {
        Self::Trap(error)
    }
}

mod notebook;
#[cfg(not(target_family = "wasm"))]
mod tasks;
pub use notebook::{
    CacheStats, Cell, MAX_CELLS, Notebook, Options as NotebookOptions, Widget, WidgetInput,
};

#[cfg(not(target_family = "wasm"))]
#[derive(Default, Clone)]
pub struct FunctionStats {
    pub name: String,
    pub calls: u64,
    pub inclusive: std::time::Duration,
    pub allocations: u64,
    pub allocated_bytes: u64,
    /// The `calls` that ran inside a packed loop (#1160). Their time and
    /// allocations are part of the loop's function, not of this row.
    pub inlined_calls: u64,
}

#[cfg(not(target_family = "wasm"))]
impl Profile {
    /// Add the calls that a compiled loop inlined.
    fn inlined(&self, calls: Vec<(shiki_syntax::Name, u64)>) {
        if calls.is_empty() {
            return;
        }
        let mut rows = self.rows.lock().unwrap();
        for (name, calls) in calls {
            let row = rows.entry(name.span).or_insert_with(|| FunctionStats {
                name: name.text,
                ..Default::default()
            });
            row.calls += calls;
            row.inlined_calls += calls;
        }
    }
}

#[cfg(not(target_family = "wasm"))]
#[derive(Clone)]
pub(super) struct Profile {
    loops: Option<Box<loop_profile::Recorder>>,
    rows: Arc<std::sync::Mutex<BTreeMap<Span, FunctionStats>>>,
    totals: fn() -> (u64, u64),
}

#[cfg(not(target_family = "wasm"))]
pub type Debugger = Arc<dyn Fn(Span, usize, &crate::Locals<'_>) -> bool + Send + Sync>;

#[cfg(not(target_family = "wasm"))]
pub enum CliOutcome {
    Exit(u8),
    Usage(Diagnostic),
}

impl Checked<'_> {
    /// Stop before an expression. The callback receives an immutable view of
    /// the locals and returns false to stop evaluation.
    #[cfg(not(target_family = "wasm"))]
    pub fn debug(&self, out: &mut dyn Write, debugger: Debugger) -> Fallible<()> {
        self.run_main(
            out,
            &crate::Policy::default(),
            crate::host::Control {
                debugger: Some(debugger),
                ..Default::default()
            },
        )
    }

    pub fn run(&self, out: &mut dyn Write) -> Fallible<()> {
        self.run_with(out, &Default::default())
    }

    /// Run a CLI guest with an isolated exit status. An explicit exit
    /// unwinds pending defers and task scopes without exiting the embedding host.
    #[cfg(not(target_family = "wasm"))]
    pub fn run_cli(&self, out: &mut dyn Write, policy: &crate::Policy) -> Fallible<CliOutcome> {
        self.run_cli_with_sources(out, policy, &[])
    }

    /// Run with the loader's source table in file-ID order. A caller without
    /// the sources of this checked program should use run_cli instead.
    #[cfg(not(target_family = "wasm"))]
    pub fn run_cli_with_sources(
        &self,
        out: &mut dyn Write,
        policy: &crate::Policy,
        sources: &[(String, String)],
    ) -> Fallible<CliOutcome> {
        let control = crate::host::Control {
            html_render: html::bundled_render(&self.globals, sources),
            ..Default::default()
        };
        let status = control.cli_status.clone();
        match self.run_main(out, policy, control) {
            Ok(()) => Ok(CliOutcome::Exit(0)),
            Err(error) => {
                let recorded = status
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&error.span)
                    .copied();
                match recorded {
                    Some(true) if error.code == "SHK-R011" => {
                        match error
                            .message
                            .strip_prefix("CLI requested exit ")
                            .and_then(|s| s.parse::<u8>().ok())
                        {
                            Some(code) => Ok(CliOutcome::Exit(code)),
                            None => Err(error),
                        }
                    }
                    Some(false) if error.code == "SHK-R011" => Ok(CliOutcome::Usage(error)),
                    _ => Err(error),
                }
            }
        }
    }

    pub fn run_with(&self, out: &mut dyn Write, policy: &crate::Policy) -> Fallible<()> {
        self.run_main(
            out,
            policy,
            #[cfg(not(target_family = "wasm"))]
            Default::default(),
        )
    }

    #[cfg(not(target_family = "wasm"))]
    pub fn profile(
        &self,
        out: &mut dyn Write,
        policy: &crate::Policy,
    ) -> Fallible<BTreeMap<Span, FunctionStats>> {
        self.profile_with_allocations(out, policy, || (0, 0))
    }

    /// Sample cumulative (allocation count, requested bytes) at call
    /// boundaries. Concurrent calls may have overlapping intervals.
    #[cfg(not(target_family = "wasm"))]
    pub fn profile_with_allocations(
        &self,
        out: &mut dyn Write,
        policy: &crate::Policy,
        totals: fn() -> (u64, u64),
    ) -> Fallible<BTreeMap<Span, FunctionStats>> {
        let stats = Profile {
            loops: None,
            rows: Default::default(),
            totals,
        };
        let control = crate::host::Control {
            profile: Some(stats.clone()),
            ..Default::default()
        };
        self.run_main(out, policy, control)?;
        Ok(std::mem::take(&mut *stats.rows.lock().unwrap()))
    }

    fn run_main(
        &self,
        out: &mut dyn Write,
        policy: &crate::Policy,
        #[cfg(not(target_family = "wasm"))] control: crate::host::Control,
    ) -> Fallible<()> {
        #[cfg(target_family = "wasm")]
        let _ = policy;
        let sig = self
            .globals
            .functions
            .get("main")
            .or_else(|| self.globals.functions.get("@::main"))
            .ok_or_else(|| Diagnostic::new("SHK-N001", Span::default(), "missing main function"))?;
        if !sig.params.is_empty() {
            return Err(Diagnostic::new(
                "SHK-T002",
                sig.function.name.span,
                "main must take no arguments",
            ));
        }
        #[cfg(target_family = "wasm")]
        if sig.function.asynchronous {
            return crate::portable::run_with(self.run_playground(), out, sig.function.name.span);
        }
        // Dropping the last handle also cleans up when evaluation panics.
        #[cfg(not(target_family = "wasm"))]
        let (temporaries, jobs) = (control.temporaries.clone(), control.jobs.clone());
        // Channel, lock and Task.sleep waits follow the policy (ADR 0136).
        #[cfg(not(target_family = "wasm"))]
        let control = crate::host::Control {
            waits: std::sync::Arc::new(crate::host::Waits::new(policy.wait_limit())),
            ..control
        };
        let value = Vm {
            globals: &self.globals,
            types: &self.types,
            #[cfg(not(target_family = "wasm"))]
            control,
            cells: None,
            widgets: None,
            captures: &self.captures,
            out,
            #[cfg(not(target_family = "wasm"))]
            policy,
            depth: 0,
            expr_depth: 0,
            console: vec![],
            #[cfg(not(target_family = "wasm"))]
            capture_stderr: false,
            handlers: vec![],
            measures: vec![],
            numeric_cache: Default::default(),
            constants: Default::default(),
            resolved: Default::default(),
            owners: Default::default(),
            envs: Vec::new(),
            fuel: None,
            call_stack: Vec::new(),
        }
        .invoke(sig.function, vec![]);
        // Every task scope has joined. Children that still run end before the
        // temporary entries they may use. Those the program did not remove go now, whether main returned, failed or called Cli.exit.
        #[cfg(not(target_family = "wasm"))]
        jobs.release();
        #[cfg(not(target_family = "wasm"))]
        temporaries.release();
        check_main_result(sig.function, &sig.result, value?)
    }

    /// Run the tests in order and stop at the first failure.
    pub fn tests(&self, out: &mut dyn Write) -> Fallible<usize> {
        let plan = self.test_plan()?;
        for case in &plan {
            self.run_test_case(case, out, &TestOptions::default())?;
        }
        Ok(plan.len())
    }

    /// Run every test in order, continuing after a failure. Each result
    /// carries the test's reported name.
    pub fn run_tests(&self, out: &mut dyn Write) -> Vec<(String, Fallible<()>)> {
        match self.test_plan() {
            Ok(plan) => plan
                .iter()
                .map(|case| {
                    let result = self.run_test_case(case, out, &TestOptions::default());
                    (case.name.clone(), result.map(|_| ()))
                })
                .collect(),
            Err(d) => vec![(String::new(), Err(d))],
        }
    }

    /// Every test and parameterized case in declaration order (ADR 0087).
    pub fn test_plan(&self) -> Fallible<Vec<crate::TestCase>> {
        crate::testing::plan(&self.globals, self.program, shiki_syntax::TestRole::Test)
    }

    /// Benchmarks in declaration order, without test fixtures.
    pub fn bench_plan(&self) -> Fallible<Vec<crate::TestCase>> {
        crate::testing::plan(&self.globals, self.program, shiki_syntax::TestRole::Bench)
    }

    /// Run one test with the hooks of its scopes, like nested blocks with
    /// `defer`: a failing `@before_each` skips the inner hooks and the test,
    /// and the `@after_each` of every entered scope still runs, innermost
    /// first. The first failure wins. A snapshot test returns its text.
    pub fn run_test_case(
        &self,
        case: &crate::TestCase,
        out: &mut dyn Write,
        options: &TestOptions,
    ) -> Fallible<Option<String>> {
        let timeout = case.timeout_ms.or(options.timeout_ms);
        // A fixture may hold a temporary file or a child process of its hook,
        // so what the policy let the hooks and the test create lives for the
        // whole case, and ends with it however the case ends.
        #[cfg(not(target_family = "wasm"))]
        let control = crate::host::Control {
            coverage: options.coverage.clone(),
            ..Default::default()
        };
        #[cfg(target_family = "wasm")]
        let control = ();
        let result = self.run_test_levels(case, out, options, timeout, &control);
        #[cfg(not(target_family = "wasm"))]
        {
            control.jobs.release();
            control.temporaries.release();
        }
        result
    }

    fn run_test_levels(
        &self,
        case: &crate::TestCase,
        out: &mut dyn Write,
        options: &TestOptions,
        timeout: Option<u32>,
        control: &TestControl,
    ) -> Fallible<Option<String>> {
        let functions = &self.program.functions;
        let mut fixture: Option<Value> = None;
        let mut fixtures = vec![];
        let mut result = Ok(None);
        for &(before, _) in &case.levels {
            if let Some(b) = before {
                let f = &functions[b];
                let args = fixture.iter().cloned().collect();
                match self.invoke_test(f, args, out, timeout, options, control) {
                    Ok(value) if self.globals.functions[&f.name.text].result != crate::Ty::Unit => {
                        fixture = Some(value)
                    }
                    Ok(_) => {}
                    Err(d) => {
                        result = Err(d);
                        break;
                    }
                }
            }
            fixtures.push(fixture.clone());
        }
        if result.is_ok() {
            let mut args: Vec<Value> = fixture.into_iter().collect();
            args.extend(case.args.iter().cloned());
            let test = &functions[case.index];
            result = self
                .invoke_test(test, args, out, timeout, options, control)
                .and_then(|value| match value {
                    Value::Lit(Literal::String(text)) if case.snapshot => {
                        Ok(Some(text.into_string()))
                    }
                    // `Err(e)` and `None` fail a test that returns Result or
                    // Option (#253), like main (ADR 0114).
                    Value::Variant(ref tag, _, _) if matches!(tag.as_str(), "Err" | "None") => {
                        Err(Diagnostic::new(
                            "SHK-R011",
                            test.name.span,
                            format!("the test returned {value}"),
                        ))
                    }
                    _ => Ok(None),
                });
        }
        for (i, fixture) in fixtures.into_iter().enumerate().rev() {
            if let Some(a) = case.levels[i].1 {
                let cleanup = self.invoke_test(
                    &functions[a],
                    fixture.into_iter().collect(),
                    out,
                    timeout,
                    options,
                    control,
                );
                result = match (result, cleanup) {
                    (Err(d), _) => Err(d),
                    (ok, Ok(_)) => ok,
                    (_, Err(d)) => Err(d),
                };
            }
        }
        result
    }

    fn invoke_test(
        &self,
        f: &Function,
        args: Vec<Value>,
        out: &mut dyn Write,
        timeout: Option<u32>,
        options: &TestOptions,
        control: &TestControl,
    ) -> Fallible<Value> {
        #[cfg(target_family = "wasm")]
        if timeout.is_some() {
            return Err(Diagnostic::new(
                "SHK-B001",
                f.name.span,
                "test timeouts require the native CLI",
            ));
        }
        #[cfg(not(target_family = "wasm"))]
        let denied = crate::Policy::default();
        #[cfg(not(target_family = "wasm"))]
        let policy = options.policy.as_deref().unwrap_or(&denied);
        #[cfg(not(target_family = "wasm"))]
        let end = timeout
            .map(|ms| std::time::Instant::now() + std::time::Duration::from_millis(u64::from(ms)));
        let result = Vm {
            globals: &self.globals,
            types: &self.types,
            #[cfg(not(target_family = "wasm"))]
            control: crate::host::Control {
                deadlines: end.map(crate::host::Deadline::new).into_iter().collect(),
                coverage: control.coverage.clone(),
                temporaries: control.temporaries.clone(),
                jobs: control.jobs.clone(),
                waits: std::sync::Arc::new(crate::host::Waits::new(policy.wait_limit())),
                ..Default::default()
            },
            cells: None,
            widgets: None,
            captures: &self.captures,
            out,
            #[cfg(not(target_family = "wasm"))]
            policy,
            depth: 0,
            expr_depth: 0,
            console: vec![],
            #[cfg(not(target_family = "wasm"))]
            capture_stderr: false,
            handlers: vec![],
            measures: vec![],
            numeric_cache: Default::default(),
            constants: Default::default(),
            resolved: Default::default(),
            owners: Default::default(),
            envs: Vec::new(),
            fuel: None,
            call_stack: Vec::new(),
        }
        .invoke(f, args);
        #[cfg(target_family = "wasm")]
        let _ = (options, control);
        // Where cooperative cancellation was noticed depends on timing, so
        // report the timed-out function to keep the output deterministic. A
        // call that returns only after its deadline, for example because a
        // `defer` kept running during the cleanup grace period, also timed
        // out; an earlier unrelated failure keeps its own diagnostic.
        #[cfg(not(target_family = "wasm"))]
        if let (Some(end), Some(ms)) = (end, timeout)
            && result
                .as_ref()
                .map_or_else(|d| d.code == "SHK-R009", |_| true)
            && std::time::Instant::now() >= end
        {
            return Err(Diagnostic::new(
                "SHK-R009",
                f.name.span,
                format!("test timed out after {ms} ms"),
            ));
        }
        result
    }

    /// Run `f` at compile time with no output and the invariant step
    /// budget.
    pub(crate) fn quiet_invoke(&self, f: &Function, args: Vec<Value>) -> Fallible<Value> {
        let mut sink = std::io::sink();
        Vm {
            globals: &self.globals,
            types: &self.types,
            #[cfg(not(target_family = "wasm"))]
            control: crate::host::Control::default(),
            cells: None,
            widgets: None,
            captures: &self.captures,
            out: &mut sink,
            #[cfg(not(target_family = "wasm"))]
            policy: &crate::Policy::default(),
            depth: 0,
            expr_depth: 0,
            console: vec![],
            #[cfg(not(target_family = "wasm"))]
            capture_stderr: false,
            handlers: vec![],
            measures: vec![],
            numeric_cache: Default::default(),
            constants: Default::default(),
            resolved: Default::default(),
            owners: Default::default(),
            envs: Vec::new(),
            fuel: Some(std::cell::Cell::new(INVARIANT_STEP_BUDGET)),
            call_stack: Vec::new(),
        }
        .invoke(f, args)
    }

    /// A literal of a record with an invariant whose fields are all
    /// constants is checked at compile time; any other literal is checked
    /// when it builds the value (ADR 0166).
    pub(crate) fn verify_literal_invariants(&self) -> Fallible<()> {
        fn constant(globals: &crate::types::Globals, e: &Expr) -> Option<Value> {
            let literal = match &e.kind {
                ExprKind::Lit(l) => globals.literal(l, e.span),
                ExprKind::Unary(op, x) if op == "-" => match &x.kind {
                    ExprKind::Lit(Literal::Int(n))
                        if globals.literal(&Literal::Int(*n), x.span) == Literal::Int(*n) =>
                    {
                        Literal::Int(n.checked_neg()?)
                    }
                    ExprKind::Lit(Literal::Float(f)) => Literal::Float(-f),
                    _ => return None,
                },
                _ => return None,
            };
            Some(Value::Lit(literal))
        }
        let bodies = (self.program.functions.iter())
            .chain(self.program.impls.iter().flat_map(|i| &i.methods))
            .filter(|f| !self.globals.is_invariant_ctor(f));
        let mut found = None;
        for f in bodies {
            f.body.any(&mut |e| {
                let ExprKind::Struct(name, fields) = &e.kind else {
                    return false;
                };
                if !self.globals.guarded(&name.text) {
                    return false;
                }
                let Some(ctor) = self
                    .globals
                    .functions
                    .get(&format!("{}@try_from", name.text))
                else {
                    return false;
                };
                let ctor = ctor.function;
                if !ctor.generics.is_empty() {
                    return false;
                }
                let mut args = vec![];
                for (param, _) in &ctor.params {
                    match fields.iter().find(|(n, _)| n.text == param.text) {
                        Some((_, value)) => match constant(&self.globals, value) {
                            Some(value) => args.push(value),
                            None => return false,
                        },
                        None => return false,
                    }
                }
                match self.quiet_invoke(ctor, args) {
                    Ok(Value::Variant(tag, _, _)) if tag == "Err" => {
                        found = Some(Diagnostic::new(
                            "SHK-T012",
                            e.span,
                            format!(
                                "this literal violates the invariant of {}",
                                crate::types::display_name(&name.text)
                            ),
                        ));
                        true
                    }
                    _ => false,
                }
            });
            if let Some(d) = found.take() {
                return Err(d);
            }
        }
        Ok(())
    }

    /// Evaluate deferred `comptime { ... }` blocks that call pure user functions
    /// or produce rich compile-time values (#450), and record their materialized
    /// AST nodes in `self.globals.rewrites` so all backends share the exact
    /// precomputed constant values without executing them at runtime.
    pub(crate) fn evaluate_deferred_comptime(
        &mut self,
        sites: &[(usize, Span, crate::Ty)],
    ) -> Fallible<()> {
        if sites.is_empty() {
            return Ok(());
        }
        // Locate every deferred comptime expression pointer inside `self.program`.
        let wanted: std::collections::HashSet<usize> = sites.iter().map(|(ptr, ..)| *ptr).collect();
        let mut exprs: std::collections::HashMap<usize, &Expr> = std::collections::HashMap::new();
        fn collect<'a>(
            e: &'a Expr,
            wanted: &std::collections::HashSet<usize>,
            out: &mut std::collections::HashMap<usize, &'a Expr>,
        ) {
            let ptr = std::ptr::from_ref(e) as usize;
            if wanted.contains(&ptr) {
                out.insert(ptr, e);
            }
            use ExprKind::*;
            match &e.kind {
                Block(stmts, tail) => {
                    for s in stmts {
                        match s {
                            Statement::Let { value, .. }
                            | Statement::Bind(_, _, value)
                            | Statement::Assign(_, _, _, value)
                            | Statement::Discard(value)
                            | Statement::Assert(value) => {
                                if let Statement::Assign(_, path, _, _) = s {
                                    for step in path {
                                        if let Place::Index(idx) = step {
                                            collect(idx, wanted, out);
                                        }
                                    }
                                }
                                collect(value, wanted, out);
                            }
                        }
                    }
                    if let Some(t) = tail {
                        collect(t, wanted, out);
                    }
                }
                If(c, y, n) => {
                    collect(c, wanted, out);
                    collect(y, wanted, out);
                    if let Some(n) = n {
                        collect(n, wanted, out);
                    }
                }
                Match(v, arms) => {
                    collect(v, wanted, out);
                    for a in arms {
                        if let Some(g) = &a.guard {
                            collect(g, wanted, out);
                        }
                        collect(&a.body, wanted, out);
                    }
                }
                While(c, spec, b) => {
                    collect(c, wanted, out);
                    for inv in &spec.invariants {
                        collect(inv, wanted, out);
                    }
                    if let Some(dec) = &spec.decreases {
                        collect(dec, wanted, out);
                    }
                    collect(b, wanted, out);
                }
                For(_, it, spec, b) => {
                    collect(it, wanted, out);
                    for inv in &spec.invariants {
                        collect(inv, wanted, out);
                    }
                    if let Some(dec) = &spec.decreases {
                        collect(dec, wanted, out);
                    }
                    collect(b, wanted, out);
                }
                Binary(_, l, r) | Index(l, r) => {
                    collect(l, wanted, out);
                    collect(r, wanted, out);
                }
                Unary(_, x)
                | Field(x, _)
                | Try(x)
                | Return(Some(x))
                | Break(_, Some(x))
                | Construct(_, x, _)
                | Quantifier(_, _, _, x) => collect(x, wanted, out),
                Call(_, args) | Array(args) => {
                    for a in args {
                        collect(a, wanted, out);
                    }
                }
                Method(x, _, args) | Apply(x, args) => {
                    collect(x, wanted, out);
                    for a in args {
                        collect(a, wanted, out);
                    }
                }
                Closure(c) => collect(&c.body, wanted, out),
                Struct(_, fs) | Validated(_, fs) | DefaultStruct(_, fs) => {
                    for (_, v) in fs {
                        collect(v, wanted, out);
                    }
                }
                Update(_, fs, base) => {
                    for (_, v) in fs {
                        collect(v, wanted, out);
                    }
                    collect(base, wanted, out);
                }
                Lit(_) | Var(_) | Return(None) | Break(_, None) | Continue(_) => {}
            }
        }
        for f in self
            .program
            .functions
            .iter()
            .chain(self.program.impls.iter().flat_map(|i| &i.methods))
            .chain(self.program.traits.iter().flat_map(|t| &t.defaults))
        {
            for req in &f.requires {
                collect(req, &wanted, &mut exprs);
            }
            for ens in &f.ensures {
                collect(ens, &wanted, &mut exprs);
            }
            if let Some(dec) = &f.decreases {
                collect(dec, &wanted, &mut exprs);
            }
            collect(&f.body, &wanted, &mut exprs);
        }

        let mut next_offset = self
            .types
            .keys()
            .map(|s| s.end)
            .max()
            .unwrap_or(Span::SYNTHETIC)
            .max(Span::SYNTHETIC)
            .saturating_add(16);

        let mut new_rewrites: Vec<(usize, Expr)> = Vec::new();
        let mut new_types: Vec<(Span, crate::Ty)> = Vec::new();
        let mut new_constructors: Vec<(Span, String)> = Vec::new();

        for (site, span, ty) in sites {
            let Some(&expr) = exprs.get(site) else {
                return Err(Diagnostic::new(
                    "SHK-C001",
                    *span,
                    "internal error: deferred comptime expression not found in program",
                ));
            };
            let value = {
                let mut sink = std::io::sink();
                let mut vm = Vm {
                    #[cfg(not(target_family = "wasm"))]
                    control: crate::host::Control::default(),
                    globals: &self.globals,
                    types: &self.types,
                    cells: None,
                    widgets: None,
                    captures: &self.captures,
                    out: &mut sink,
                    #[cfg(not(target_family = "wasm"))]
                    policy: &crate::Policy::default(),
                    depth: 0,
                    expr_depth: 0,
                    console: vec![],
                    #[cfg(not(target_family = "wasm"))]
                    capture_stderr: false,
                    handlers: vec![],
                    measures: vec![],
                    numeric_cache: Default::default(),
                    constants: Default::default(),
                    resolved: Default::default(),
                    owners: Default::default(),
                    envs: Vec::new(),
                    fuel: Some(std::cell::Cell::new(COMPTIME_STEP_BUDGET)),
                    call_stack: Vec::new(),
                };
                let mut env = vec![ScopeFrame::new()];
                match vm.expr(expr, &mut env) {
                    Ok(v) => v,
                    Err(Exit::Trap(d)) => {
                        if d.code == "SHK-R009" {
                            return Err(Diagnostic::new(
                                "SHK-C002",
                                *span,
                                "compile-time size, depth or evaluation limit exceeded",
                            ));
                        }
                        return Err(Diagnostic::new("SHK-C003", d.span, d.message));
                    }
                    Err(_) => {
                        return Err(Diagnostic::new(
                            "SHK-C001",
                            *span,
                            "unexpected control transfer inside comptime block",
                        ));
                    }
                }
            };
            if check_comptime_size(&value, *span).is_err() {
                return Err(Diagnostic::new(
                    "SHK-C002",
                    *span,
                    "compile-time size, depth or evaluation limit exceeded",
                ));
            }
            let materialized = materialize_comptime_value(
                &value,
                Some(ty),
                *span,
                &self.globals,
                &mut new_types,
                &mut new_constructors,
                &mut next_offset,
            )?;
            new_rewrites.push((*site, materialized));
        }

        for (span, ty) in new_types {
            self.types.insert(span, ty);
        }
        for (span, tag) in new_constructors {
            self.globals.constructors.insert(span, tag.into());
        }
        for (site, expr) in new_rewrites {
            self.globals.rewrites.insert(site, expr);
        }
        Ok(())
    }
}

fn materialize_comptime_value(
    value: &Value,
    hint_ty: Option<&crate::Ty>,
    origin: Span,
    globals: &crate::types::Globals<'_>,
    new_types: &mut Vec<(Span, crate::Ty)>,
    new_constructors: &mut Vec<(Span, String)>,
    next_offset: &mut usize,
) -> Fallible<Expr> {
    fn alloc_span(file: usize, next_offset: &mut usize) -> Span {
        let start = *next_offset;
        *next_offset += 1;
        Span {
            file,
            start,
            end: start + 1,
        }
    }
    let span = alloc_span(origin.file, next_offset);
    match value {
        Value::Lit(lit) => {
            match lit {
                Literal::Float(f) | Literal::Narrow(_, f) if !f.is_finite() => {
                    return Err(Diagnostic::new(
                        "SHK-C003",
                        origin,
                        "comptime floating-point result must be finite",
                    ));
                }
                _ => {}
            }
            new_types.push((span, crate::Ty::of(lit)));
            Ok(Expr {
                span,
                kind: ExprKind::Lit(lit.clone()),
            })
        }
        Value::Array(buf, _) => {
            if buf.len() > INVARIANT_COLLECTION_LIMIT {
                return Err(Diagnostic::new(
                    "SHK-C002",
                    origin,
                    "compile-time array exceeds maximum length (1024)",
                ));
            }
            let elem_ty = match hint_ty {
                Some(crate::Ty::Array(t) | crate::Ty::Sized(t, _)) => Some(t.as_ref()),
                _ => None,
            };
            let mut items = Vec::with_capacity(buf.len());
            for i in 0..buf.len() {
                let item = buf.item(i);
                items.push(materialize_comptime_value(
                    &item,
                    elem_ty,
                    origin,
                    globals,
                    new_types,
                    new_constructors,
                    next_offset,
                )?);
            }
            if let Some(ty) = hint_ty {
                new_types.push((span, ty.clone()));
            }
            Ok(Expr {
                span,
                kind: ExprKind::Array(items),
            })
        }
        Value::Variant(tag, fields, _) => {
            let tag_str = tag.as_str();
            let field_tys: Vec<Option<&crate::Ty>> = match (tag_str, hint_ty) {
                (t, Some(crate::Ty::Named(n, args)))
                    if t == shiki_syntax::TUPLE && n == shiki_syntax::TUPLE =>
                {
                    args.iter().map(Some).collect()
                }
                ("Some", Some(crate::Ty::Option(inner))) => vec![Some(inner.as_ref())],
                ("Ok", Some(crate::Ty::Result(ok, _))) => vec![Some(ok.as_ref())],
                ("Err", Some(crate::Ty::Result(_, err))) => vec![Some(err.as_ref())],
                _ => vec![None; fields.len()],
            };
            if let Some(ty) = hint_ty {
                new_types.push((span, ty.clone()));
            }
            if tag_str == shiki_syntax::TUPLE {
                let mut args = Vec::with_capacity(fields.len());
                for (i, f) in fields.iter().enumerate() {
                    let fty = field_tys.get(i).copied().flatten();
                    args.push(materialize_comptime_value(
                        f,
                        fty,
                        origin,
                        globals,
                        new_types,
                        new_constructors,
                        next_offset,
                    )?);
                }
                let name_span = alloc_span(origin.file, next_offset);
                return Ok(Expr {
                    span,
                    kind: ExprKind::Call(
                        Name {
                            text: shiki_syntax::TUPLE.into(),
                            span: name_span,
                            public: false,
                        }
                        .into(),
                        args,
                    ),
                });
            }
            if fields.is_empty() {
                new_constructors.push((span, tag_str.to_owned()));
                return Ok(Expr {
                    span,
                    kind: ExprKind::Var(Name {
                        text: tag_str.to_owned(),
                        span,
                        public: false,
                    }),
                });
            }
            let mut args = Vec::with_capacity(fields.len());
            for (i, f) in fields.iter().enumerate() {
                let fty = field_tys.get(i).copied().flatten();
                args.push(materialize_comptime_value(
                    f,
                    fty,
                    origin,
                    globals,
                    new_types,
                    new_constructors,
                    next_offset,
                )?);
            }
            let name_span = alloc_span(origin.file, next_offset);
            new_constructors.push((name_span, tag_str.to_owned()));
            new_constructors.push((span, tag_str.to_owned()));
            Ok(Expr {
                span,
                kind: ExprKind::Call(
                    Name {
                        text: tag_str.to_owned(),
                        span: name_span,
                        public: false,
                    }
                    .into(),
                    args,
                ),
            })
        }
        Value::Record(name, fields, _) => {
            let name_str = name.as_str();
            let ordered: Vec<String> = globals
                .record_order
                .get(name_str)
                .cloned()
                .unwrap_or_else(|| fields.keys().cloned().collect());
            let mut out_fields = Vec::with_capacity(ordered.len());
            for key in ordered {
                let Some(val) = fields.get(&key) else {
                    continue;
                };
                let fspan = alloc_span(origin.file, next_offset);
                let fexpr = materialize_comptime_value(
                    val,
                    None,
                    origin,
                    globals,
                    new_types,
                    new_constructors,
                    next_offset,
                )?;
                out_fields.push((
                    Name {
                        text: key,
                        span: fspan,
                        public: false,
                    },
                    fexpr,
                ));
            }
            let ty = hint_ty
                .cloned()
                .unwrap_or_else(|| crate::Ty::Named(name_str.to_owned(), vec![]));
            new_types.push((span, ty));
            let name_span = alloc_span(origin.file, next_offset);
            Ok(Expr {
                span,
                kind: ExprKind::Validated(
                    Name {
                        text: name_str.to_owned(),
                        span: name_span,
                        public: false,
                    }
                    .into(),
                    out_fields,
                ),
            })
        }
        _ => Err(Diagnostic::new(
            "SHK-C001",
            origin,
            "comptime block produced a value that cannot be materialized at compile time",
        )),
    }
}

impl Checked<'_> {
    /// Compile-time verification of default field values on guarded structs
    /// with `invariant` clauses (ADR 0111).
    pub(crate) fn verify_default_invariants(&self) -> Fallible<()> {
        // The first pass over the elaborated program outside the frozen
        // checker (ADR 0310), and before anything of it runs.
        self.verify_codec_privacy()?;
        for s in &self.program.structs {
            // A refined newtype (`newtype N = Int where ...`) checks its
            // predicate in the same `@try_from` constructor (#246).
            let refined = s.fields.len() == 1
                && s.fields[0].0.text == "@inner"
                && self.globals.has_invariant_ctor(&s.name.text);
            if !(self.globals.guarded(&s.name.text) || refined) || !s.generics.is_empty() {
                continue;
            }
            let all_defaulted = !s.fields.is_empty()
                && s.defaults.len() == s.fields.len()
                && s.fields
                    .iter()
                    .all(|(f, _)| s.defaults.contains_key(&f.text));
            let derived_default = self.program.impls.iter().any(|i| {
                i.derived
                    && i.target.text == s.name.text
                    && i.interface.as_ref().is_some_and(|n| n.text == "Default")
            });
            if !all_defaulted && !derived_default {
                continue;
            }
            let try_from = self
                .globals
                .functions
                .get(&format!("{}@try_from", s.name.text))
                .expect("guarded record has @try_from")
                .function;
            let eval_fn = |f: &Function, args: Vec<Value>| self.quiet_invoke(f, args);
            let field_values: Vec<Value> = if derived_default {
                let default_fn = self
                    .globals
                    .functions
                    .get(&format!("{}.@default", s.name.text))
                    .expect("derived Default has .@default")
                    .function;
                let value = eval_fn(default_fn, vec![]).map_err(|d| {
                    Diagnostic::new(
                        "SHK-T012",
                        s.name.span,
                        format!(
                            "could not evaluate default field values for {}: {}",
                            crate::types::display_name(&s.name.text),
                            d.message
                        ),
                    )
                })?;
                let Value::Record(_, map, _) = value else {
                    unreachable!("Default for record produces a record");
                };
                s.fields.iter().map(|(f, _)| map[&f.text].clone()).collect()
            } else {
                let mut vals = Vec::with_capacity(s.fields.len());
                for (f, _) in &s.fields {
                    let helper = self
                        .globals
                        .functions
                        .get(&format!("{}@default${}", s.name.text, f.text))
                        .expect("defaulted field has helper")
                        .function;
                    let v = eval_fn(helper, vec![]).map_err(|d| {
                        Diagnostic::new(
                            "SHK-T012",
                            s.name.span,
                            format!(
                                "could not evaluate default for '{}.{}': {}",
                                crate::types::display_name(&s.name.text),
                                f.text,
                                d.message
                            ),
                        )
                    })?;
                    vals.push(v);
                }
                vals
            };
            let checked = eval_fn(try_from, field_values).map_err(|d| {
                Diagnostic::new(
                    "SHK-T012",
                    s.name.span,
                    format!(
                        "could not verify invariant for default field values of {}: {}",
                        crate::types::display_name(&s.name.text),
                        d.message
                    ),
                )
            })?;
            match checked {
                Value::Variant(tag, _, _) if tag == "Ok" => {}
                Value::Variant(tag, _, _) if tag == "Err" => {
                    let name = crate::types::display_name(&s.name.text);
                    return Err(Diagnostic::new(
                        "SHK-T012",
                        s.name.span,
                        if refined {
                            format!(
                                "the derived default of newtype {name} (the default of its base type) does not satisfy its where predicate; implement Default by hand"
                            )
                        } else {
                            format!("default field values for {name} violate its invariant")
                        },
                    ));
                }
                _ => unreachable!("@try_from returns Result"),
            }
        }
        Ok(())
    }
}

/// What the hooks and the test of one case share.
#[cfg(not(target_family = "wasm"))]
type TestControl = crate::host::Control;
#[cfg(target_family = "wasm")]
type TestControl = ();

/// Options for running tests (ADR 0087).
#[derive(Clone, Default)]
pub struct TestOptions {
    /// The default timeout of each test and hook invocation. A test's own
    /// `@test(timeout_ms = N)` takes precedence.
    pub timeout_ms: Option<u32>,
    /// Count evaluations of these line probes.
    #[cfg(not(target_family = "wasm"))]
    pub coverage: Option<crate::testing::Probes>,
    /// What the tests and hooks may do on the host. None denies it all.
    #[cfg(not(target_family = "wasm"))]
    pub policy: Option<std::sync::Arc<crate::Policy>>,
}

/// Any `Err(e)` or `None` that main returns fails the run with SHK-R011 and
/// the error rendered as `println` would (ADR 0114).
fn check_main_result(f: &Function, result: &crate::Ty, value: Value) -> Fallible<()> {
    match (result, value) {
        (crate::Ty::Result(..), Value::Variant(tag, fields, _)) if tag == "Err" => Err(
            Diagnostic::new("SHK-R011", f.name.span, fields[0].to_string()),
        ),
        (crate::Ty::Option(_), Value::Variant(tag, _, _)) if tag == "None" => Err(Diagnostic::new(
            "SHK-R011",
            f.name.span,
            "main returned None",
        )),
        _ => Ok(()),
    }
}

const INVARIANT_STEP_BUDGET: u32 = 10_000;
const INVARIANT_COLLECTION_LIMIT: usize = 4_096;
const INVARIANT_STRING_LIMIT: usize = 65_536;
const INVARIANT_BYTES_LIMIT: usize = 262_144;
const COMPTIME_STEP_BUDGET: u32 = 200_000;
const COMPTIME_DEPTH_LIMIT: usize = 64;

fn comptime_oom(span: Span) -> Exit {
    Diagnostic::new(
        "SHK-R009",
        span,
        "compile-time invariant check exceeded allocation limit",
    )
    .into()
}

fn value_bytes(val: &Value, budget: &mut usize) -> bool {
    let charge = |b: &mut usize, n: usize| -> bool {
        *b = b.saturating_add(n);
        *b <= INVARIANT_BYTES_LIMIT
    };
    match val {
        Value::Lit(Literal::String(s)) => {
            s.len() <= INVARIANT_STRING_LIMIT && charge(budget, s.len().max(16))
        }
        Value::Array(b, _) => {
            if b.len() > INVARIANT_COLLECTION_LIMIT || !charge(budget, b.len().saturating_mul(8)) {
                return false;
            }
            match b {
                crate::array::Buffer::Values(xs) => xs.iter().all(|v| value_bytes(v, budget)),
                crate::array::Buffer::Dense(p) => charge(budget, p.len() * (p.charge() - 8)),
                crate::array::Buffer::Bytes(_) | crate::array::Buffer::Packed(_) => true,
                crate::array::Buffer::Nullable(n) => {
                    (0..n.len()).all(|i| value_bytes(&n.item(i), budget))
                }
            }
        }
        Value::Map(m, _) => {
            m.len() <= INVARIANT_COLLECTION_LIMIT
                && charge(budget, m.len().saturating_mul(16))
                && m.raw_values().all(|v| value_bytes(v, budget))
        }
        Value::Set(s) => {
            s.len() <= INVARIANT_COLLECTION_LIMIT && charge(budget, s.len().saturating_mul(16))
        }
        Value::Queue(q, _) => {
            q.len() <= INVARIANT_COLLECTION_LIMIT && charge(budget, q.len().saturating_mul(16))
        }
        Value::Record(_, fields, _) => {
            charge(budget, fields.len().saturating_mul(8))
                && fields.values().all(|v| value_bytes(v, budget))
        }
        Value::Variant(_, fields, _) => {
            charge(budget, fields.len().saturating_mul(8))
                && fields.iter().all(|v| value_bytes(v, budget))
        }
        _ => charge(budget, 8),
    }
}

fn check_comptime_size(val: &Value, span: Span) -> Result<(), Exit> {
    let mut used = 0usize;
    if !value_bytes(val, &mut used) {
        return Err(comptime_oom(span));
    }
    Ok(())
}

struct Vm<'a> {
    #[cfg(not(target_family = "wasm"))]
    control: crate::host::Control,
    cells: Option<&'a Scope>,
    /// `std.ui` bindings of the notebook cell being evaluated (ADR 0101).
    widgets: Option<&'a std::cell::RefCell<notebook::Widgets>>,
    #[cfg(not(target_family = "wasm"))]
    policy: &'a crate::Policy,
    globals: &'a Globals<'a>,
    types: &'a crate::types::SpanMap<crate::Ty>,
    captures: &'a HashMap<Span, HashSet<String>>,
    out: &'a mut dyn Write,
    depth: usize,
    expr_depth: usize,
    measures: Vec<(Span, i64)>,
    console: Vec<Console>,
    #[cfg(not(target_family = "wasm"))]
    capture_stderr: bool,
    handlers: Vec<(String, Value)>,
    numeric_cache: numeric::Cache,
    /// The array literal of each use of an array const, built once
    /// (ADR 0168).
    constants: crate::types::SpanMap<Value>,
    /// The value of each use of a name that no local binds (`Kind.Unit`,
    /// `F64.PI`, a function).
    resolved: crate::types::SpanMap<Value>,
    owners: owners::Owners,
    envs: Vec<Env>,
    /// Deterministic step & size budget used during compile-time invariant
    /// validation on both native and wasm targets (ADR 0111).
    fuel: Option<std::cell::Cell<u32>>,
    /// Active call frames `(function, call_site_span)` for runtime trap
    /// backtraces (`None` marks a closure frame).
    call_stack: Vec<(Option<&'a Function>, Span)>,
}

impl<'a> Vm<'a> {
    /// A use of an array const: its elements are literals, so every
    /// evaluation builds the same value, built once (ADR 0168). Kept out
    /// of `expr` so that its frame stays small for deep recursion.
    #[inline(never)]
    fn constant_array(&mut self, items: &[Expr], span: Span, env: &mut Env) -> Eval {
        if let Some(value) = self.constants.get(&span) {
            return Ok(value.clone());
        }
        let values = items
            .iter()
            .map(|e| self.expr(e, env))
            .collect::<Result<Vec<_>, _>>()?;
        let value = Value::array(values, span)?;
        self.constants.insert(span, value.clone());
        Ok(value)
    }

    /// A literal or `..` update of a record with an invariant runs its
    /// checked constructor (ADR 0166); a violation traps.
    fn checked_record(&mut self, value: Value, span: Span) -> Fallible<Value> {
        let Value::Record(name, fields, _) = &value else {
            unreachable!("checked record literal")
        };
        let ctor = self.globals.functions[&format!("{name}@try_from")].function;
        // The constructor's parameters are the fields in declaration order.
        let args = ctor
            .params
            .iter()
            .map(|(p, _)| {
                // Hash-derived BigInt slots carry a storage prefix, while
                // the invariant constructor uses the source parameter name.
                fields
                    .get(&p.text)
                    .or_else(|| fields.get(&format!("{}{}", crate::value::BIGINT_SLOT, p.text)))
                    .expect("checked constructor field")
                    .clone()
            })
            .collect();
        drop(value);
        let result = self.invoke_at(ctor, args, span)?;
        crate::operations::invariant_result(result, span)
    }

    fn checked_update(&mut self, value: Value, span: Span) -> Fallible<Value> {
        match &value {
            Value::Record(name, ..) if self.globals.guarded(name) => {
                self.checked_record(value, span)
            }
            _ => Ok(value),
        }
    }

    fn invoke(&mut self, f: &'a Function, args: Vec<Value>) -> Fallible<Value> {
        self.invoke_at(f, args, Span::default())
    }

    #[inline(never)]
    fn try_invoke_compiled(
        &mut self,
        f: &'a Function,
        args: &mut Vec<Value>,
    ) -> Option<Fallible<Value>> {
        if self.fuel.is_some()
            || self.cells.is_some()
            || self.widgets.is_some()
            || self.depth >= crate::CALL_DEPTH_LIMIT
        {
            return None;
        }
        let mut extra_frames = Vec::new();
        let fast = {
            #[cfg(not(target_family = "wasm"))]
            {
                let control = &self.control;
                if control.debugger.is_some()
                    || control.coverage.is_some()
                    || control.profile.is_some()
                {
                    return None;
                }
                if control.html_render == Some(f.name.span)
                    && f.name.text == html::RENDER
                    && self.depth + 2 <= crate::CALL_DEPTH_LIMIT
                {
                    return html::render(args, f.body.span, control);
                }
                let cancel = |s| {
                    if control.cancelled() {
                        Err(Diagnostic::new("SHK-R009", s, "task cancelled"))
                    } else {
                        Ok(())
                    }
                };
                let poll: numeric::Poll = (!control.deadlines.is_empty()
                    || !control.groups.is_empty())
                .then_some(&cancel);
                numeric::invoke_compiled(
                    f,
                    args,
                    self.globals,
                    &mut self.constants,
                    &mut self.numeric_cache,
                    self.depth,
                    poll,
                    &mut extra_frames,
                )
            }
            #[cfg(target_family = "wasm")]
            {
                numeric::invoke_compiled(
                    f,
                    args,
                    self.globals,
                    &mut self.constants,
                    &mut self.numeric_cache,
                    self.depth,
                    None,
                    &mut extra_frames,
                )
            }
        }?;
        Some(match fast {
            Ok(v) => Ok(v),
            Err(mut d) => {
                self.attach_inlined(&mut d, extra_frames);
                Err(d)
            }
        })
    }

    #[inline(never)]
    fn try_apply_compiled(&mut self, fun: &Value, args: &[Value]) -> Option<Fallible<Value>> {
        if self.fuel.is_some()
            || self.cells.is_some()
            || self.widgets.is_some()
            || self.depth >= crate::CALL_DEPTH_LIMIT
            || !matches!(fun, Value::Closure(..))
        {
            return None;
        }
        #[cfg(not(target_family = "wasm"))]
        {
            let control = &self.control;
            if control.debugger.is_some() || control.coverage.is_some() || control.profile.is_some()
            {
                return None;
            }
            let cancel = |s| {
                if control.cancelled() {
                    Err(Diagnostic::new("SHK-R009", s, "task cancelled"))
                } else {
                    Ok(())
                }
            };
            let poll: numeric::Poll =
                (!control.deadlines.is_empty() || !control.groups.is_empty()).then_some(&cancel);
            numeric::apply_compiled(
                fun,
                args,
                self.globals,
                &mut self.constants,
                &mut self.numeric_cache,
                self.depth,
                poll,
            )
        }
        #[cfg(target_family = "wasm")]
        {
            numeric::apply_compiled(
                fun,
                args,
                self.globals,
                &mut self.constants,
                &mut self.numeric_cache,
                self.depth,
                None,
            )
        }
    }

    fn invoke_at(
        &mut self,
        f: &'a Function,
        mut args: Vec<Value>,
        call_span: Span,
    ) -> Fallible<Value> {
        // A columnar kernel of std.data runs on the host (ADR 0329). Compile
        // time evaluation keeps the Shiki bodies, whose steps its fuel counts.
        if f.name.text.starts_with("std::data::")
            && self.fuel.is_none()
            && let Some(result) = crate::columnar::call(&f.name.text, &args, call_span)
        {
            return result;
        }
        #[cfg(not(target_family = "wasm"))]
        if self.control.held && !f.name.text.starts_with("std::ffi::") {
            self.control.held = false;
        }
        // A caller can still run deferred code after a callee traps.
        let depth = self.depth;
        // A built-in written in Shiki takes no frame (ADR 0291).
        if shiki_syntax::frameless(&f.name.text) {
            self.depth = depth.saturating_sub(1);
        }
        let measures = self.measures.len();
        self.call_stack.push((Some(f), call_span));
        let result = match self.try_invoke_compiled(f, &mut args) {
            Some(r) => r,
            None => self.invoke_body(f, args).map_err(|mut d| {
                self.attach_backtrace(&mut d);
                d
            }),
        };
        self.call_stack.pop();
        self.depth = depth;
        self.measures.truncate(measures);
        result
    }

    #[cold]
    fn frame_name(&self, func: Option<&'a Function>) -> String {
        let Some(f) = func else {
            return "<closure>".to_owned();
        };
        for (owner, methods) in &self.globals.methods {
            for (key, sig) in methods {
                if std::ptr::eq(sig.function, f) {
                    if owner == "*" {
                        let iface = key.split_once('#').map_or("*", |(_, i)| i);
                        return format!(
                            "{}.{}",
                            crate::types::display_name(iface),
                            crate::types::display_name(&f.name.text)
                        );
                    }
                    return format!(
                        "{}.{}",
                        crate::types::display_name(owner),
                        crate::types::display_name(&f.name.text)
                    );
                }
            }
        }
        let raw = self
            .globals
            .functions
            .iter()
            .find_map(|(k, sig)| std::ptr::eq(sig.function, f).then_some(k.as_str()))
            .unwrap_or(f.name.text.as_str());
        let raw = raw
            .strip_prefix("@host::")
            .or_else(|| raw.strip_prefix("@::"))
            .unwrap_or(raw);
        if let Some(t) = raw.strip_suffix("@try_from") {
            return format!("{} (invariant)", crate::types::display_name(t));
        }
        if let Some((owner, cname)) = raw.split_once(".@const#") {
            return format!("{}.{cname}", crate::types::display_name(owner));
        }
        if let Some((owner, cname)) = raw.split_once("@@const#") {
            return format!("{}.{cname}", crate::types::display_name(owner));
        }
        if let Some((owner, hook)) = raw.split_once(".@") {
            let member = hook.split_once('#').map_or(hook, |(m, _)| m);
            return format!("{}.{member}", crate::types::display_name(owner));
        }
        if let Some((owner, member)) = raw.split_once('@')
            && !owner.is_empty()
        {
            return format!("{}.{member}", crate::types::display_name(owner));
        }
        crate::types::display_name(raw)
    }

    #[cold]
    fn attach_backtrace(&self, d: &mut Diagnostic) {
        if d.backtrace.is_some() || !d.code.starts_with("SHK-R") || self.call_stack.is_empty() {
            return;
        }
        let mut loc = d.span;
        for &(func, call_span) in self.call_stack.iter().rev() {
            if !loc.is_synthetic() {
                d.push_frame(self.frame_name(func), loc);
            }
            loc = call_span;
        }
    }

    /// The backtrace of a trap in compiled code: the calls it inlined, from
    /// the outermost, are inside those of the evaluator.
    #[cold]
    fn attach_inlined(&self, d: &mut Diagnostic, inlined: Vec<(String, Span)>) {
        if inlined.is_empty() {
            return self.attach_backtrace(d);
        }
        if d.backtrace.is_some() || !d.code.starts_with("SHK-R") {
            return;
        }
        let mut loc = d.span;
        for (name, call_span) in inlined.into_iter().rev() {
            if !loc.is_synthetic() {
                d.push_frame(name, loc);
            }
            loc = call_span;
        }
        for &(func, call_span) in self.call_stack.iter().rev() {
            if !loc.is_synthetic() {
                d.push_frame(self.frame_name(func), loc);
            }
            loc = call_span;
        }
    }

    /// A notebook cell's value, or a widget's, in place of running `f`.
    #[cold]
    #[inline(never)]
    fn notebook_binding(&self, f: &Function, args: &[Value]) -> Option<Value> {
        if let Some(v) = self.cells.and_then(|cells| cells.get(&f.name.text)) {
            return Some(v.clone());
        }
        let widgets = self.widgets?;
        let kind = f.name.text.strip_prefix("std::ui::")?;
        widgets.borrow_mut().bind(kind, args)
    }

    /// Out of line from `invoke_at`, so that a call compiled to registers
    /// does not pay for the frame of one that is not (#225).
    #[inline(never)]
    fn invoke_body(&mut self, f: &Function, args: Vec<Value>) -> Fallible<Value> {
        #[cfg(target_family = "wasm")]
        if f.asynchronous {
            return crate::portable::block_on(self.invoke_async(f, args));
        }
        #[cfg(not(target_family = "wasm"))]
        if crate::is_c_import(f) {
            return self.invoke_extern(f, &args);
        }
        if (self.cells.is_some() || self.widgets.is_some())
            && let Some(v) = self.notebook_binding(f, &args)
        {
            return Ok(v);
        }
        let depth_limit = if self.fuel.is_some() {
            COMPTIME_DEPTH_LIMIT
        } else {
            crate::CALL_DEPTH_LIMIT
        };
        if self.depth >= depth_limit {
            return Err(Diagnostic::new(
                if self.fuel.is_some() {
                    "SHK-R009"
                } else {
                    "SHK-R005"
                },
                f.name.span,
                "call depth limit exceeded",
            ));
        }
        #[cfg(not(target_family = "wasm"))]
        if self.control.profile.is_some() {
            return self.invoke_profiled(f, args);
        }
        self.run_body(f, args)
    }

    /// The parameters, contracts and body of a call.
    #[inline]
    fn run_body(&mut self, f: &Function, args: Vec<Value>) -> Fallible<Value> {
        let mut env = self.parameters(f, args)?;
        let value = if f.generator {
            Self::generator(f, &env)?
        } else {
            match self.expr(&f.body, &mut env) {
                Ok(v) | Err(Exit::Return(v)) => v,
                Err(Exit::Break(..) | Exit::Continue(_)) => unreachable!("checked loop control"),
                Err(Exit::Trap(e)) => return Err(e),
            }
        };
        self.postconditions(f, &mut env, &value)?;
        env.clear();
        if self.envs.len() < ENV_POOL {
            self.envs.push(env);
        }
        Ok(value)
    }

    /// The iterator a generator function returns, over its parameters.
    #[inline(never)]
    fn generator(f: &Function, env: &Env) -> Fallible<Value> {
        let depth = env[0].values_depth(f.name.span)?;
        let source =
            crate::value::Source::Generator(f.name.text.clone(), Arc::new(env[0].to_map()));
        Ok(Value::Iterator(source.pipeline(), depth))
    }

    #[cfg(not(target_family = "wasm"))]
    #[cold]
    #[inline(never)]
    fn invoke_extern(&mut self, f: &Function, args: &[Value]) -> Fallible<Value> {
        let signature = &self.globals.functions[&f.name.text];
        crate::host::outcome(self.policy.call_c(signature, args), f.name.span)
    }

    /// A call under `shiki profile`: its time and allocations are added to
    /// the function's row when it returns a value.
    #[cfg(not(target_family = "wasm"))]
    #[cold]
    #[inline(never)]
    fn invoke_profiled(&mut self, f: &Function, args: Vec<Value>) -> Fallible<Value> {
        let outer = self.enter_compiled(f, &args);
        let start = self
            .control
            .profile
            .as_ref()
            .map(|stats| (std::time::Instant::now(), (stats.totals)()));
        let value = self.run_body(f, args);
        if let Some(recorder) = self.loop_recorder() {
            recorder.compiled = outer;
        }
        let value = value?;
        if let (Some((start, (prev_count, prev_bytes))), Some(stats)) =
            (start, &self.control.profile)
        {
            let elapsed = start.elapsed();
            let (count, bytes) = (stats.totals)();
            let mut map = stats.rows.lock().unwrap();
            let row = map.entry(f.name.span).or_insert_with(|| FunctionStats {
                name: f.name.text.clone(),
                ..Default::default()
            });
            row.calls += 1;
            row.inclusive += elapsed;
            row.allocations = row
                .allocations
                .saturating_add(count.wrapping_sub(prev_count));
            row.allocated_bytes = row
                .allocated_bytes
                .saturating_add(bytes.wrapping_sub(prev_bytes));
        }
        Ok(value)
    }

    fn parameters(&mut self, f: &Function, args: Vec<Value>) -> Fallible<Env> {
        self.depth += 1;
        // Keep the arguments by position when the checker named them, and
        // reuse an environment vector (#225).
        let params = match self.globals.parameter_names.get(&f.name.span) {
            Some(names)
                if names.len() == args.len()
                    && names.iter().zip(&f.params).all(|(a, (n, _))| *a == n.text) =>
            {
                ScopeFrame::Args(Names::Function(Arc::clone(names)), args)
            }
            _ => {
                let mut params = ScopeFrame::with_capacity(f.params.len());
                for ((n, _), v) in f.params.iter().zip(args) {
                    params.insert(n.text.clone(), v);
                }
                params
            }
        };
        let mut env = self.envs.pop().unwrap_or_default();
        env.push(params);
        self.contract(&f.requires, &mut env, "precondition")?;
        // A structural measure is proven, never run (ADR 0089).
        if let Some(m) = &f.decreases
            && !self.globals.ghost_clause(m)
        {
            let previous = self
                .measures
                .iter()
                .rev()
                .find(|(s, _)| *s == f.name.span)
                .map(|(_, v)| *v);
            let value = self.measure(m, &mut env, previous)?;
            self.measures.push((f.name.span, value));
        }
        Ok(env)
    }
    fn postconditions(&mut self, f: &Function, env: &mut Env, value: &Value) -> Fallible<()> {
        // Postconditions see only parameters and result.
        if !f.ensures.is_empty() {
            env.truncate(1);
            env[0].insert("result".into(), value.clone());
            self.contract(&f.ensures, env, "postcondition")?;
        }
        Ok(())
    }

    fn measure(&mut self, expr: &Expr, env: &mut Env, previous: Option<i64>) -> Fallible<i64> {
        let value = match self.expr(expr, env) {
            Ok(v) => v.integer(),
            Err(Exit::Trap(d)) => return Err(d),
            Err(_) => unreachable!("checked contract"),
        };
        if value < 0 || previous.is_some_and(|n| value >= n) {
            return Err(Diagnostic::new("SHK-R004", expr.span, "decreases failed"));
        }
        Ok(value)
    }

    fn contract(&mut self, clauses: &[Expr], env: &mut Env, kind: &str) -> Fallible<()> {
        for clause in clauses {
            // A clause that calls a ghost fn is proven, never run (ADR 0074).
            if self.globals.ghost_clause(clause) {
                continue;
            }
            match self.expr(clause, env) {
                Ok(v) if v.truth() => {}
                Err(Exit::Trap(e)) => return Err(e),
                _ => {
                    return Err(Diagnostic::new(
                        "SHK-R004",
                        clause.span,
                        format!("{kind} failed"),
                    ));
                }
            }
        }
        Ok(())
    }
}

impl<'a> Operations for Vm<'a> {
    type Error = Exit;
    fn check_cancelled(&self, span: Span) -> Result<(), Exit> {
        self.consume_fuel(span)?;
        #[cfg(not(target_family = "wasm"))]
        if self.control.cancelled() {
            return Err(Diagnostic::new("SHK-R009", span, "task cancelled").into());
        }
        #[cfg(target_family = "wasm")]
        crate::portable::check(span)?;
        Ok(())
    }
    fn comptime_budget(&self) -> bool {
        self.fuel.is_some()
    }
    fn check_comptime_len(&self, len: usize, span: Span) -> Result<(), Exit> {
        if self.fuel.is_some() && len > INVARIANT_COLLECTION_LIMIT {
            return Err(comptime_oom(span));
        }
        Ok(())
    }
    type Producer = generator::Machine<'a>;

    fn on_stack<T>(f: impl FnOnce() -> T) -> T {
        crate::reserve_stack(f)
    }

    fn producer(&self, name: &str, args: &Arc<Scope>, _: Span) -> Self::Producer {
        generator::Machine::new(self.globals.functions[name].function, (**args).clone())
    }

    fn resume(&mut self, machine: &mut Self::Producer, span: Span) -> Result<Option<Value>, Exit> {
        if self.depth >= crate::CALL_DEPTH_LIMIT {
            return Err(Diagnostic::new("SHK-R005", span, "call depth limit exceeded").into());
        }
        self.depth += 1;
        let result = crate::reserve_stack(|| machine.resume(self));
        self.depth -= 1;
        result
    }

    fn close(&mut self, machine: Self::Producer) -> Result<(), Exit> {
        machine.close(self)
    }

    fn traverse(
        &mut self,
        pipeline: &crate::value::Pipeline,
        span: Span,
        consume: impl FnMut(&mut Self, Value) -> Result<bool, Exit>,
    ) -> Result<(), Exit> {
        generator::traverse(self, pipeline, span, consume)
    }

    fn call_method(&mut self, base: Value, name: &str, args: Vec<Value>, span: Span) -> Eval {
        let name = Name {
            public: false,
            text: name.into(),
            span,
        };
        self.method(base, &name, args, span)
    }

    fn arithmetic(&mut self, left: Value, op: &str, right: Value, span: Span) -> Eval {
        Ok(crate::standard::exact::binary(left, op, right, span)?)
    }

    fn sort_by_fast(
        &mut self,
        xs: &crate::array::Buffer,
        cmp: &Value,
        span: Span,
    ) -> Result<Option<Value>, Exit> {
        if self.fuel.is_some() || self.cells.is_some() || self.widgets.is_some() {
            return Ok(None);
        }
        #[cfg(not(target_family = "wasm"))]
        let outcome = {
            let control = &self.control;
            if control.debugger.is_some() || control.coverage.is_some() || control.profile.is_some()
            {
                return Ok(None);
            }
            let cancel = |s| {
                if control.cancelled() {
                    Err(Diagnostic::new("SHK-R009", s, "task cancelled"))
                } else {
                    Ok(())
                }
            };
            let poll: numeric::Poll =
                (!control.deadlines.is_empty() || !control.groups.is_empty()).then_some(&cancel);
            numeric::sort_by_compiled(
                xs,
                cmp,
                self.globals,
                &mut self.constants,
                &mut self.numeric_cache,
                self.depth,
                poll,
                span,
            )
        };
        #[cfg(target_family = "wasm")]
        let outcome = numeric::sort_by_compiled(
            xs,
            cmp,
            self.globals,
            &mut self.constants,
            &mut self.numeric_cache,
            self.depth,
            None,
            span,
        );
        match outcome {
            Some(Ok(v)) => Ok(Some(v)),
            Some(Err(mut d)) => {
                let callee = match cmp {
                    Value::NamedFn(name) => self.globals.functions.get(name).map(|s| s.function),
                    _ => None,
                };
                self.call_stack.push((callee, span));
                self.attach_backtrace(&mut d);
                self.call_stack.pop();
                Err(d.into())
            }
            None => Ok(None),
        }
    }

    fn apply(&mut self, fun: &Value, args: Vec<Value>, span: Span) -> Eval {
        if let Some(res) = self.try_apply_compiled(fun, &args) {
            return match res {
                Ok(v) => Ok(v),
                Err(mut d) => {
                    self.call_stack.push((None, span));
                    self.attach_backtrace(&mut d);
                    self.call_stack.pop();
                    Err(d.into())
                }
            };
        }
        match fun {
            Value::NamedFn(name) if let Some(tag) = name.strip_prefix("@ctor:") => {
                Ok(Value::variant(tag, args, span)?)
            }
            Value::NamedFn(name) if self.globals.operations.contains_key(name) => {
                self.perform(name, args, span)
            }
            Value::NamedFn(name) => {
                Ok(self.invoke_at(self.globals.functions[name].function, args, span)?)
            }
            Value::Closure(c, captures, _) => {
                if self.depth >= crate::CALL_DEPTH_LIMIT {
                    let mut d = Diagnostic::new("SHK-R005", span, "call depth limit exceeded");
                    self.attach_backtrace(&mut d);
                    return Err(d.into());
                }
                #[cfg(not(target_family = "wasm"))]
                {
                    self.control.held = false;
                }
                self.depth += 1;
                self.call_stack.push((None, span));
                // Reuse an environment vector and keep the arguments by
                // position: a call allocates neither frames nor names.
                let mut env = self.envs.pop().unwrap_or_default();
                if !captures.is_empty() {
                    env.push(ScopeFrame::shared(Arc::clone(captures)));
                }
                env.push(ScopeFrame::Args(Names::Closure(Arc::clone(c)), args));
                let mut result = self.expr(&c.body, &mut env);
                if let Err(Exit::Trap(ref mut d)) = result {
                    self.attach_backtrace(d);
                }
                self.call_stack.pop();
                env.clear();
                if self.envs.len() < ENV_POOL {
                    self.envs.push(env);
                }
                self.depth -= 1;
                match result {
                    Err(Exit::Return(v)) => Ok(v),
                    other => other,
                }
            }
            _ => unreachable!("checked function"),
        }
    }
}

impl<'a> Vm<'a> {
    /// The source method `op` of the runtime owner of `base`.
    fn user_method(&self, base: &Value, op: &str) -> Option<&'a Function> {
        let owner = match base {
            Value::Record(name, ..) => Some(name.as_str()),
            Value::Variant(tag, ..) => self.globals.variant_owner(tag),
            // Standard-trait impls for built-in targets (ADR 0104).
            Value::Lit(l) if crate::hooks::is_hook(op) => crate::hooks::literal_owner(l),
            _ => None,
        };
        // Source traits implemented for built-in types run under qualified
        // names (ADR 0174), which no built-in method has.
        let owner = match owner {
            None if crate::hooks::qualified(op) => crate::hooks::value_owner(base),
            owner => owner,
        };
        owner
            .and_then(|n| self.globals.methods.get(n))
            .and_then(|m| m.get(op))
            .or_else(|| self.globals.methods.get("*").and_then(|m| m.get(op)))
            .map(|sig| sig.function)
    }
}

impl Vm<'_> {
    fn substitute(&mut self, operation: &str, args: Vec<Value>, span: Span) -> Fallible<Value> {
        let invalid = |message: String| {
            Value::variant(
                "Err",
                vec![Value::Lit(Literal::String(message.into()))],
                span,
            )
        };
        let sleep = (operation == "Task.sleep").then(|| args[0].integer());
        let count = (operation == "Random.bytes").then(|| args[0].integer());
        if count.is_some_and(|n| !(0..=65_536).contains(&n)) {
            return invalid("expected a random byte count of 0..65536".into());
        }
        let value = match self.perform(operation, args, span) {
            Ok(value) => value,
            Err(Exit::Trap(error)) => return Err(error),
            _ => unreachable!("checked host handler"),
        };
        if let Some(ms) = sleep
            && matches!(&value, Value::Variant(tag, _, _) if tag == "Ok")
        {
            #[cfg(not(target_family = "wasm"))]
            self.control.advance(ms);
            #[cfg(target_family = "wasm")]
            crate::portable::advance_clock(ms);
        }
        // Array[Int] alone cannot enforce the byte contract.
        if matches!(operation, "Random.bytes" | "Fs.read_bytes")
            && let Value::Variant(tag, fields, _) = &value
            && tag == "Ok"
        {
            let bytes = match crate::standard::bytes(&fields[0]) {
                Ok(bytes) => bytes,
                Err(message) => return invalid(message),
            };
            if count.is_some_and(|n| bytes.len() != n as usize) {
                return invalid("random byte count mismatch".into());
            }
        }
        Ok(value)
    }

    fn perform(&mut self, operation: &str, args: Vec<Value>, span: Span) -> Eval {
        let Some(index) = self
            .handlers
            .iter()
            .rposition(|(name, _)| name == operation)
        else {
            return Err(Diagnostic::new(
                "SHK-E001",
                span,
                format!("unhandled operation {operation}"),
            )
            .into());
        };
        // Re-performing this operation forwards to the next handler.
        // Leave bindings for every other operation in scope.
        let frame = self.handlers.remove(index);
        let result = self.apply(&frame.1, args, span);
        self.handlers.insert(index, frame);
        result
    }

    fn method(&mut self, base: Value, name: &Name, mut args: Vec<Value>, span: Span) -> Eval {
        self.method_slice(base, name, &mut args, span)
    }

    fn method_slice(&mut self, base: Value, name: &Name, args: &mut [Value], span: Span) -> Eval {
        let op = name.text.as_str();
        if matches!(base, Value::Array(..))
            && let Some(op) = crate::parallel::operation(op)
        {
            let mut inputs = vec![base];
            inputs.extend_from_slice(args);
            return Ok(self.array_job(op, &inputs, span)?);
        }
        if op == "handle"
            && let Value::NamedFn(operation) = &base
            && self.globals.operations.contains_key(operation)
        {
            let handler = std::mem::replace(&mut args[1], Value::Lit(Literal::Unit));
            self.handlers.push((operation.clone(), handler));
            let result = self.apply(&args[0], vec![], span);
            self.handlers.pop();
            return result;
        }
        if let Some(f) = self.user_method(&base, op) {
            let mut call_args = Vec::with_capacity(args.len() + 1);
            call_args.push(base);
            call_args.extend(
                args.iter_mut()
                    .map(|v| std::mem::replace(v, Value::Lit(Literal::Unit))),
            );
            return Ok(self.invoke_at(f, call_args, span)?);
        }
        // Library callers can evaluate checked ASTs without going through
        // CLI linking. Use exactly the same checked elementary functions.
        if matches!(&base, Value::Data(d) if d.spec == Numeric::Complex(None))
            && crate::prelude::COMPLEX_METHODS.contains(&op)
        {
            static SOURCE: std::sync::LazyLock<shiki_syntax::Program> =
                std::sync::LazyLock::new(|| {
                    shiki_syntax::parse_file(crate::ir::prelude::COMPLEX, 0)
                        .expect("numeric prelude")
                });
            thread_local! {
                static CHECKED: crate::Checked<'static> = crate::check(&SOURCE).expect("checked numeric prelude");
            }
            let name = format!("complex_{op}");
            let f = SOURCE
                .functions
                .iter()
                .find(|f| f.name.text == name)
                .expect("numeric method");
            let mut values = Vec::with_capacity(args.len() + 1);
            values.push(base);
            values.extend_from_slice(args);
            return Ok(CHECKED.with(|checked| checked.quiet_invoke(f, values))?);
        }
        if !self.globals.identities.is_empty()
            && let Some(identity) = self.globals.identities.get(&name.span)
        {
            let mut with_id: Vec<Value> = args
                .iter_mut()
                .map(|v| std::mem::replace(v, Value::Lit(Literal::Unit)))
                .collect();
            with_id.push(Value::Lit(identity.clone()));
            return self.builtin(base, op, with_id, span);
        }
        if self.fuel.is_some() {
            match (op, &base, &*args) {
                ("concat" | "extend", Value::Array(a, _), [Value::Array(b, _)]) => {
                    if a.len().saturating_add(b.len()) > INVARIANT_COLLECTION_LIMIT {
                        return Err(comptime_oom(span));
                    }
                    let mut used = 0usize;
                    if !value_bytes(&base, &mut used) || !value_bytes(&args[0], &mut used) {
                        return Err(comptime_oom(span));
                    }
                }
                ("repeat", Value::Lit(Literal::String(s)), [Value::Lit(Literal::Int(n))])
                    if *n > 0 && s.len().saturating_mul(*n as usize) > INVARIANT_STRING_LIMIT =>
                {
                    return Err(comptime_oom(span));
                }
                ("join", Value::Array(xs, _), [Value::Lit(Literal::String(sep))]) => {
                    let mut total = xs.len().saturating_sub(1).saturating_mul(sep.len());
                    if total > INVARIANT_STRING_LIMIT {
                        return Err(comptime_oom(span));
                    }
                    if let crate::array::Buffer::Values(items) = xs {
                        for item in items.iter() {
                            if let Value::Lit(Literal::String(s)) = item {
                                total = total.saturating_add(s.len());
                                if total > INVARIANT_STRING_LIMIT {
                                    return Err(comptime_oom(span));
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        self.builtin_slice(base, op, args, span)
    }

    fn block(&mut self, stmts: &[Statement], tail: Option<&Expr>, env: &mut Env) -> Eval {
        env.push(ScopeFrame::new());
        let result = self.region(stmts, tail, env, false);
        env.pop();
        result
    }

    fn region(
        &mut self,
        stmts: &[Statement],
        tail: Option<&Expr>,
        env: &mut Env,
        repl: bool,
    ) -> Eval {
        if stmts.iter().any(|stmt| deferred(stmt).is_some()) {
            return self.deferring_region(stmts, tail, env, repl);
        }
        let base = env.len();
        let result = (|| {
            for stmt in stmts {
                self.statement(stmt, env)?;
            }
            tail.map_or(Ok(UNIT), |t| self.expr(t, env))
        })();
        env.truncate(base);
        result
    }

    /// A region with `defer` cleanups, kept out of line so that blocks
    /// without one (nearly every function body) need a small frame (#225).
    #[inline(never)]
    fn deferring_region(
        &mut self,
        stmts: &[Statement],
        tail: Option<&Expr>,
        env: &mut Env,
        repl: bool,
    ) -> Eval {
        let base = env.len();
        let mut stack = Vec::new();
        let mut result = (|| {
            for stmt in stmts {
                if let Some((body, on_error_only)) = deferred(stmt) {
                    // Registering the cleanup runs the `defer`/`errdefer` statement.
                    #[cfg(not(target_family = "wasm"))]
                    if let (Some(probes), Statement::Discard(e)) = (&self.control.coverage, stmt) {
                        probes.hit(e.span);
                    }
                    stack.push((body, on_error_only));
                    // A later declaration may shadow a name used by cleanup.
                    // Assignments to the original binding remain visible.
                    env.push(ScopeFrame::new());
                } else {
                    self.statement(stmt, env)?;
                }
            }
            tail.map_or(Ok(UNIT), |t| self.expr(t, env))
        })();
        env.truncate(base + stack.len());
        let mut saved = Vec::new();
        for (body, on_error_only) in stack.into_iter().rev() {
            let newer = env.pop().unwrap();
            if repl {
                saved.push(newer);
            }
            if !on_error_only || should_run_errdefer(&result) {
                result = cleaned(result, self.cleanup(body, env));
            }
        }
        // A REPL submission commits all bindings, including those after defer.
        for scope in saved.into_iter().rev() {
            env.last_mut().unwrap().extend_from(scope);
        }
        result
    }

    fn cleanup(&mut self, body: &Expr, env: &mut Env) -> Result<(), Exit> {
        #[cfg(not(target_family = "wasm"))]
        let saved = self.control.begin_cleanup();
        #[cfg(target_family = "wasm")]
        let _grace = crate::portable::cleanup();
        let result = self.expr(body, env).map(|_| ());
        #[cfg(not(target_family = "wasm"))]
        self.control.end_cleanup(saved);
        result
    }

    fn statement(&mut self, stmt: &Statement, env: &mut Env) -> Result<(), Exit> {
        if self.owning() {
            return self.owning_statement(stmt, env);
        }
        self.plain_statement(stmt, env)
    }

    #[inline(never)]
    fn owning_statement(&mut self, stmt: &Statement, env: &mut Env) -> Result<(), Exit> {
        let kept = self.kept();
        let result = if matches!(stmt, Statement::Bind(..) | Statement::Let { .. }) {
            env.push(ScopeFrame::new());
            let result = self.plain_statement(stmt, env);
            let new = env.pop().unwrap();
            let frame = env.last_mut().unwrap();
            self.keep_shadowed(&new, frame);
            frame.extend_from(new);
            result
        } else {
            self.plain_statement(stmt, env)
        };
        self.keep_borrowed(kept, env.last_mut().unwrap());
        result
    }

    #[inline(always)]
    fn plain_statement(&mut self, stmt: &Statement, env: &mut Env) -> Result<(), Exit> {
        match stmt {
            Statement::Bind(p, _, value) => {
                let v = self.expr(value, env)?;
                bind_pattern(self.globals, p, v, env.last_mut().unwrap());
            }
            Statement::Let { name, value, .. } => {
                let v = self.expr(value, env)?;
                if name.text != "_" {
                    env.last_mut().unwrap().insert(name.text.clone(), v);
                }
            }
            Statement::Assign(name, path, op, value) => {
                return self.assign(name, path, op, value, env);
            }
            Statement::Assert(test) => return self.assertion(test, env),
            Statement::Discard(e) => {
                self.expr(e, env)?;
            }
        }
        Ok(())
    }

    /// `x = v`, `s += t` and the projected assignments, out of line from
    /// `statement`, whose frame every `let` pays for (#225).
    #[inline(never)]
    fn assign(
        &mut self,
        name: &Name,
        path: &[Place],
        op: &str,
        value: &Expr,
        env: &mut Env,
    ) -> Result<(), Exit> {
        // In-place updates skip evaluating the right-hand side as one
        // expression, so line coverage takes the general path.
        if op == "="
            && path.is_empty()
            && !self.records_coverage()
            && self.mutate_in_place(name, value, env)?
        {
            return Ok(());
        }
        // `s += t` appends to a uniquely owned string (ADR 0127).
        if op == "+="
            && path.is_empty()
            && self.globals.assignment_op(name, op) == "+="
            && matches!(lookup(env, name), Value::Lit(Literal::String(_)))
            && !self.records_coverage()
            && cannot_assign(value)
        {
            let rhs = self.expr(value, env)?;
            if self.fuel.is_some()
                && let (Value::Lit(Literal::String(lhs)), Value::Lit(Literal::String(added))) =
                    (lookup(env, name), &rhs)
                && lhs.len().saturating_add(added.len()) > INVARIANT_STRING_LIMIT
            {
                return Err(Diagnostic::new(
                    "SHK-R009",
                    value.span,
                    "compile-time invariant check exceeded allocation limit",
                )
                .into());
            }
            if matches!(rhs, Value::Lit(Literal::String(_))) {
                lookup(env, name).string_append_in_place(rhs);
            } else {
                let old = lookup(env, name).clone();
                let new = crate::standard::exact::binary(old, "+", rhs, name.span)?;
                *lookup(env, name) = new;
            }
            return Ok(());
        }
        if op == "="
            && !path.is_empty()
            && !self.records_coverage()
            && self.mutate_place(name, path, value, env)?
        {
            return Ok(());
        }
        if let Some(index) = Place::element(path) {
            let op = self.globals.assignment_op(name, op);
            let index = if let Some(i) = index {
                Some((self.expr(i, env)?, i.span))
            } else {
                None
            };
            // A plain `=` never reads the old value; cloning it would keep a
            // second reference alive and force copy-on-write in the RHS.
            let old = if op == "=" {
                if let Some((ref i, span)) = index {
                    // Validate bounds before evaluating RHS without cloning the old element.
                    lookup(env, name).check_index(i, span)?;
                }
                None
            } else {
                let slot = lookup(env, name);
                Some(if let Some((ref i, span)) = index {
                    slot.index(i, span)?
                } else {
                    slot.clone()
                })
            };
            let rhs = self.expr(value, env)?;
            let new = match old {
                Some(old) if op != "=" => {
                    crate::standard::exact::binary(old, &op[..1], rhs, name.span)?
                }
                _ => rhs,
            };
            let slot = lookup(env, name);
            if let Some((i, span)) = index {
                slot.replace_index(i, new, span)?;
            } else {
                *slot = new;
            }
            return Ok(());
        }
        let op = self.globals.assignment_op(name, op);
        let mut steps = Vec::with_capacity(path.len());
        for place in path {
            match place {
                Place::Field(field) => steps.push(Step::Field(&field.text)),
                Place::Index(i) => {
                    steps.push(Step::from_index(self.expr(i, env)?, i.span));
                    lookup(env, name).check_place(&steps)?;
                }
            }
        }
        let old = if op == "=" {
            None
        } else {
            Some(lookup(env, name).read_place(&steps)?)
        };
        let rhs = self.expr(value, env)?;
        let new = match old {
            Some(old) => crate::standard::exact::binary(old, &op[..1], rhs, name.span)?,
            None => rhs,
        };
        lookup(env, name).assign_place(&steps, new, name.span)?;
        Ok(())
    }

    #[inline(never)]
    fn assertion(&mut self, test: &Expr, env: &mut Env) -> Result<(), Exit> {
        if self.globals.ghost_clause(test) {
            return Ok(());
        }
        // Keep both operands of a comparison to show them on failure.
        if let Expr {
            kind: ExprKind::Binary(op, l, r),
            span,
        } = test
            && crate::value::is_comparison(op)
            && !self
                .globals
                .rewrites
                .contains_key(&(std::ptr::from_ref(test) as usize))
        {
            #[cfg(not(target_family = "wasm"))]
            self.visit(test, env)?;
            #[cfg(target_family = "wasm")]
            crate::portable::check(test.span)?;
            let left = self.expr(l, env)?;
            let right = self.expr(r, env)?;
            if !crate::standard::exact::compare(&left, op, &right, *span)? {
                let message = crate::value::assertion_failed(op, &left, &right);
                return Err(Diagnostic::new("SHK-R003", *span, message).into());
            }
            return Ok(());
        }
        if !self.expr(test, env)?.truth() {
            return Err(Diagnostic::new("SHK-R003", test.span, "assertion failed").into());
        }
        Ok(())
    }

    /// The per-expression hooks: cancellation, coverage and the debugger.
    /// Most runs have none, so that test stays inline in `expr`.
    #[cfg(not(target_family = "wasm"))]
    #[inline(always)]
    fn visit(&self, expr: &Expr, env: &Env) -> Result<(), Exit> {
        let control = &self.control;
        if control.deadlines.is_empty()
            && control.groups.is_empty()
            && control.coverage.is_none()
            && control.debugger.is_none()
        {
            return Ok(());
        }
        self.hooks(expr, env)
    }

    #[cfg(not(target_family = "wasm"))]
    #[cold]
    #[inline(never)]
    fn hooks(&self, expr: &Expr, env: &Env) -> Result<(), Exit> {
        if !self.control.held
            && (!self.control.deadlines.is_empty() || !self.control.groups.is_empty())
        {
            self.check_cancelled(expr.span)?;
        }
        if let Some(probes) = &self.control.coverage {
            probes.hit(expr.span);
        }
        if let Some(debugger) = &self.control.debugger
            && !debugger(expr.span, self.depth, &crate::Locals(env))
        {
            return Err(
                Diagnostic::new("SHK-D001", expr.span, "debugger stopped evaluation").into(),
            );
        }
        Ok(())
    }

    /// Whether this read is the last use of a local and moves its value
    /// (ADR 0105). The debugger shows every binding, so it keeps them.
    #[inline]
    fn moves(&self, n: &Name) -> bool {
        #[cfg(not(target_family = "wasm"))]
        if self.control.debugger.is_some() {
            return false;
        }
        !self.globals.moves.is_empty() && self.globals.moves.contains(&n.span)
    }

    /// Whether the arguments of the call at `call` are read in
    /// `uniqueness::argument_order`: plain variables after the others,
    /// where the analysis assumed so and one of them moves (ADR 0240).
    fn late_arguments(&self, call: Span, args: &[Expr]) -> bool {
        args.len() > 1
            && !self.globals.late_calls.is_empty()
            && self.globals.late_calls.contains(&call)
            && args
                .iter()
                .any(|a| matches!(&a.kind, ExprKind::Var(v) if self.moves(v)))
    }

    /// Whether this read of `n.f` is the last use of the field of a local
    /// that is used again, and moves the field (ADR 0228).
    #[inline]
    fn field_moves(&self, n: &Name) -> bool {
        !self.globals.field_moves.is_empty() && self.globals.field_moves.contains(&n.span)
    }

    /// Whether `shiki test --coverage-lcov` counts the evaluated expressions.
    fn records_coverage(&self) -> bool {
        #[cfg(not(target_family = "wasm"))]
        return self.control.coverage.is_some();
        #[cfg(target_family = "wasm")]
        false
    }

    /// Mutate `name` in place for `name = name.push/insert/remove(...)` and
    /// `name = name + rhs` when uniquely owned (see [`self_mutate`]).
    fn mutate_in_place(&mut self, name: &Name, value: &Expr, env: &mut Env) -> Result<bool, Exit> {
        let Some(kind) = self_mutate(name, value) else {
            return Ok(false);
        };
        match kind {
            SelfMut::StringAdd(rhs) => {
                if !matches!(lookup(env, name), Value::Lit(Literal::String(_))) {
                    return Ok(false);
                }
                let rhs = self.expr(rhs, env)?;
                if self.fuel.is_some()
                    && let (Value::Lit(Literal::String(lhs)), Value::Lit(Literal::String(added))) =
                        (lookup(env, name), &rhs)
                    && lhs.len().saturating_add(added.len()) > INVARIANT_STRING_LIMIT
                {
                    return Err(Diagnostic::new(
                        "SHK-R009",
                        value.span,
                        "compile-time invariant check exceeded allocation limit",
                    )
                    .into());
                }
                lookup(env, name).string_append_in_place(rhs);
                Ok(true)
            }
            SelfMut::Method(op, args) => match (lookup(env, name), op, args.len()) {
                (Value::Array(..), "push" | "concat" | "extend", 1) => {
                    let arg = self.expr(&args[0], env)?;
                    if self.fuel.is_some()
                        && let Value::Array(lhs, _) = lookup(env, name)
                    {
                        let added = match (op, &arg) {
                            ("push", _) => 1,
                            ("concat" | "extend", Value::Array(rhs, _)) => rhs.len(),
                            _ => 0,
                        };
                        if lhs.len().saturating_add(added) > INVARIANT_COLLECTION_LIMIT {
                            return Err(Diagnostic::new(
                                "SHK-R009",
                                value.span,
                                "compile-time invariant check exceeded allocation limit",
                            )
                            .into());
                        }
                    }
                    lookup(env, name).grow_in_place(op, arg, value.span)?;
                    Ok(true)
                }
                (Value::Array(..), "insert", 2) => {
                    let i = self.expr(&args[0], env)?;
                    let item = self.expr(&args[1], env)?;
                    if self.fuel.is_some()
                        && let Value::Array(lhs, _) = lookup(env, name)
                        && lhs.len() >= INVARIANT_COLLECTION_LIMIT
                    {
                        return Err(Diagnostic::new(
                            "SHK-R009",
                            value.span,
                            "compile-time invariant check exceeded allocation limit",
                        )
                        .into());
                    }
                    lookup(env, name).insert_in_place(&i, item, value.span)?;
                    Ok(true)
                }
                (Value::Map(..), "insert", 2) => {
                    let k = self.expr(&args[0], env)?;
                    let v = self.expr(&args[1], env)?;
                    lookup(env, name).map_insert_in_place(k, v, value.span)?;
                    Ok(true)
                }
                (Value::Map(..), "remove", 1) => {
                    let k = self.expr(&args[0], env)?;
                    lookup(env, name).map_remove_in_place(k, value.span)?;
                    Ok(true)
                }
                (Value::Set(_), "insert" | "remove", 1) => {
                    let k = self.expr(&args[0], env)?;
                    lookup(env, name).set_mutate_in_place(op, k);
                    Ok(true)
                }
                (Value::EnumSet(_), "insert" | "remove", 1) => {
                    let k = self.expr(&args[0], env)?;
                    lookup(env, name).enum_set_mutate_in_place(op, k);
                    Ok(true)
                }
                // `xs = xs.set(i, x)` writes the element (ADR 0143).
                (Value::Array(..), "set", 2) => {
                    let k = self.expr(&args[0], env)?;
                    let v = self.expr(&args[1], env)?;
                    lookup(env, name).replace_index(k, v, value.span)?;
                    Ok(true)
                }
                (Value::EnumMap(..), "set" | "with", 2) => {
                    let k = self.expr(&args[0], env)?;
                    let v = self.expr(&args[1], env)?;
                    lookup(env, name).enum_map_set_in_place(k, v, value.span)?;
                    Ok(true)
                }
                (Value::Soa(..), "push", 1) => {
                    let row = self.expr(&args[0], env)?;
                    lookup(env, name).soa_push_in_place(row, value.span)?;
                    Ok(true)
                }
                (Value::Queue(..), "push" | "push_front" | "push_back", 1) => {
                    let item = self.expr(&args[0], env)?;
                    let mut q = std::mem::replace(lookup(env, name), UNIT);
                    let res = q.queue_push_in_place(self, op, item, value.span);
                    *lookup(env, name) = q;
                    res?;
                    Ok(true)
                }
                _ => Ok(false),
            },
        }
    }

    /// `x.f[i] = x.f[i].push(v)` and the other updates of
    /// [`Self::mutate_in_place`] on a field or an element (ADR 0105). The
    /// containers on the path are copied only if shared, so the part is
    /// updated in place exactly when the variable owns it uniquely.
    fn mutate_place(
        &mut self,
        name: &Name,
        path: &[Place],
        value: &Expr,
        env: &mut Env,
    ) -> Result<bool, Exit> {
        let Some((op, args)) = place_mutate(name, path, value) else {
            return Ok(false);
        };
        #[cfg(not(target_family = "wasm"))]
        if self.control.debugger.is_some() {
            return Ok(false);
        }
        // The indices are variables or literals, so evaluating them again
        // on the general path is unobservable. An index out of bounds is
        // left to that path, which traps before the right-hand side runs.
        let mut steps = Vec::with_capacity(path.len());
        for place in path {
            match place {
                Place::Field(field) => steps.push(Step::Field(&field.text)),
                Place::Index(i) => steps.push(Step::from_index(self.expr(i, env)?, i.span)),
            }
        }
        let supported = lookup(env, name)
            .part(&steps)
            .is_some_and(|part| part.updates_in_place(op, args.len()));
        if !supported {
            return Ok(false);
        }
        let mut values = Vec::with_capacity(args.len());
        for arg in args {
            values.push(self.expr(arg, env)?);
        }
        let span = value.span;
        lookup(env, name).modify_place(&steps, span, |part| {
            part.update_in_place(self, op, values, span)
        })?;
        Ok(true)
    }

    #[inline]
    fn consume_fuel(&self, span: Span) -> Result<(), Exit> {
        if let Some(fuel) = &self.fuel {
            let remaining = fuel.get();
            if remaining == 0 {
                return Err(Diagnostic::new(
                    "SHK-R009",
                    span,
                    "compile-time invariant check exceeded step budget",
                )
                .into());
            }
            fuel.set(remaining - 1);
        }
        Ok(())
    }

    fn expr(&mut self, expr: &Expr, env: &mut Env) -> Eval {
        self.consume_fuel(expr.span)?;
        #[cfg(not(target_family = "wasm"))]
        self.visit(expr, env)?;
        #[cfg(target_family = "wasm")]
        crate::portable::check(expr.span)?;
        self.expr_depth += 1;
        let kept = self.kept();
        // Check on first entry (`expr_depth == 1`) and every 8 levels so
        // small-stack worker threads grow immediately without overflowing.
        let res = if (self.expr_depth & 7) == 1 {
            crate::reserve_stack(|| self.eval(expr, env))
        } else {
            self.eval(expr, env)
        };
        self.expr_depth -= 1;
        // A field may borrow from its base for the expression around it.
        if self.kept() > kept && !matches!(expr.kind, ExprKind::Field(..)) {
            self.settle(kept);
        }
        if self.fuel.is_some()
            && let Ok(ref value) = res
        {
            check_comptime_size(value, expr.span)?;
        }
        res
    }

    /// A name no local binds: a constant of a built-in type, a function or
    /// a unit variant. It names the same value at every evaluation, so it
    /// is resolved once per use.
    #[inline(never)]
    fn global(&mut self, n: &Name, span: Span) -> Fallible<Value> {
        if let Some(value) = self.resolved.get(&span) {
            return Ok(value.clone());
        }
        let value = match n.text.as_str() {
            "F64.PI" => Value::Lit(Literal::Float(std::f64::consts::PI)),
            "F64.E" => Value::Lit(Literal::Float(std::f64::consts::E)),
            "Int.MIN" | "I64.MIN" => Value::Lit(Literal::Int(i64::MIN)),
            "Int.MAX" | "I64.MAX" => Value::Lit(Literal::Int(i64::MAX)),
            id if let Some(limit) = shiki_syntax::float_limit(id) => Value::Lit(limit),
            id if let Some(x) = self.globals.fixed_limit(id) => {
                Value::Lit(Literal::Fixed(Box::new(x)))
            }
            name if self.globals.functions.contains_key(name)
                || self.globals.operations.contains_key(name) =>
            {
                Value::NamedFn(name.to_owned())
            }
            _ if self.globals.variant_ctor_values.contains(&n.span) => {
                Value::NamedFn(format!("@ctor:{}", tag(&n.text)))
            }
            _ => Value::variant(tag(&n.text), vec![], span)?,
        };
        self.resolved.insert(span, value.clone());
        Ok(value)
    }

    /// Run a loop nest as compiled numeric code, unless it is outside the
    /// subset or an observer (fuel, debugger, coverage) needs every step.
    /// Inside a task or under a deadline the code polls for cancellation
    /// (ADR 0226).
    #[inline(never)]
    fn compiled(&mut self, expr: &Expr, env: &mut Env) -> Option<Fallible<numeric::Outcome>> {
        if self.fuel.is_some() {
            return None;
        }
        let mut frames = vec![];
        #[cfg(not(target_family = "wasm"))]
        let result = {
            if self.control.debugger.is_some() || self.control.coverage.is_some() {
                return None;
            }
            // The cancellation callback borrows control while the packed VM
            // owns the same loop stack as the surrounding tree walk.
            let mut loops = self.control.profile.as_mut().and_then(|p| p.loops.take());
            let control = &self.control;
            let cancel = |span| {
                if control.cancelled() {
                    Err(Diagnostic::new("SHK-R009", span, "task cancelled"))
                } else {
                    Ok(())
                }
            };
            let poll: numeric::Poll =
                (!control.deadlines.is_empty() || !control.groups.is_empty()).then_some(&cancel);
            // A notebook can answer the calls of named functions from its
            // cells. A profile counts the ones a loop inlines (#1160).
            let functions = self.cells.is_none() && self.widgets.is_none();
            let mut calls = vec![];
            let result = numeric::run(
                expr,
                env,
                self.globals,
                &mut self.constants,
                &mut self.numeric_cache,
                self.depth,
                numeric::Options {
                    loops: loops.as_deref_mut(),
                    functions,
                    poll,
                    types: self.types,
                    counted: control.profile.is_some().then_some(&mut calls),
                    frames: &mut frames,
                },
            );
            if let Some(profile) = &mut self.control.profile {
                profile.loops = loops;
                profile.inlined(calls);
            }
            result
        };
        #[cfg(target_family = "wasm")]
        let result = numeric::run(
            expr,
            env,
            self.globals,
            &mut self.constants,
            &mut self.numeric_cache,
            self.depth,
            numeric::Options {
                types: self.types,
                functions: self.cells.is_none() && self.widgets.is_none(),
                poll: None,
                counted: None,
                frames: &mut frames,
            },
        );
        result.map(|r| {
            r.map_err(|mut d| {
                if !frames.is_empty() {
                    self.attach_inlined(&mut d, frames);
                }
                d
            })
        })
    }

    /// A compiled loop nest reached a `return`: evaluate its result with the
    /// locals the compiled code held at that point (ADR 0224).
    #[inline(never)]
    fn returned(
        &mut self,
        nest: &Expr,
        site: Span,
        locals: Vec<(String, Value)>,
        env: &mut Env,
    ) -> Eval {
        let Some(value) = compiled_return(nest, site).or_else(|| nested_return(nest, site)) else {
            unreachable!("compiled return site")
        };
        let result = match value {
            Some(value) => {
                let base = env.len();
                let mut frame = ScopeFrame::with_capacity(locals.len());
                for (name, v) in locals {
                    frame.insert(name, v);
                }
                env.push(frame);
                let result = self.expr(value, env);
                env.truncate(base);
                result?
            }
            None => UNIT,
        };
        Err(Exit::Return(result))
    }

    fn call(&mut self, n: &Name, local: Option<Value>, args: Vec<Value>, span: Span) -> Eval {
        if let Some(fun) = local {
            return self.apply(&fun, args, span);
        }
        if let Some(tag) = self.globals.constructors.get(&n.span) {
            return Ok(Value::tagged(tag.clone(), args, span)?);
        }
        if !self.globals.operations.is_empty() && self.globals.operations.contains_key(&n.text) {
            return self.perform(&n.text, args, span);
        }
        if !self.globals.codecs.is_empty() && self.globals.codecs.contains_key(&n.span) {
            return self.call_codec(n, args, span);
        }
        // A program function with a plain name: every arm below would call
        // it too, after comparing the name with each builtin (#225).
        if !n.text.contains('.')
            && !n.text.starts_with('@')
            && let Some(sig) = self.globals.functions.get(&n.text)
        {
            let function = sig.function;
            let mut args = args;
            if n.text == "std::bytes::checked_array" && self.fuel.is_none() {
                return Ok(crate::bytes::checked_array(&args[0], span)?);
            }
            if let Some(op) = crate::bytes::intrinsic(&n.text) {
                return Ok(crate::bytes::run(op.name(), &args, span)?);
            }
            if n.text == crate::ir::prelude::CHUNK_LEAF {
                return Ok(self.array_job("chunks", &args, span)?);
            }
            // A portable SIMD kernel (ADR 0328) on flat lanes.
            if n.text.starts_with(crate::simd::KERNEL_PREFIX)
                && self.fuel.is_none()
                && let Some(v) = crate::simd::evaluate(&n.text, &mut args)
            {
                return Ok(v);
            }
            return Ok(self.invoke_at(function, args, span)?);
        }
        self.call_builtin(n, args, span)
    }

    /// A conversion of a data shape (ADR 0204), out of `call`'s frame.
    #[inline(never)]
    fn call_codec(&mut self, n: &Name, args: Vec<Value>, span: Span) -> Eval {
        {
            let Some(schema) = self.globals.codecs.get(&n.span) else {
                unreachable!("checked data shape")
            };
            let globals = self.globals;
            let (schema, args) = match schema {
                // A generic conversion: its last argument names the type
                // (ADR 0204).
                crate::codec::Shape::Witnessed => {
                    let Some((Value::Lit(Literal::String(desc)), rest)) = args.split_last() else {
                        unreachable!("checked witness")
                    };
                    let Some(named) = globals.codec_named.get(desc.as_ref()) else {
                        return Err(Diagnostic::new(
                            "SHK-R008",
                            span,
                            format!("no data shape for {desc}"),
                        )
                        .into());
                    };
                    (named.get(), rest)
                }
                schema => (crate::codec::ShapeGuard::Borrowed(schema), &args[..]),
            };
            let schema: &crate::codec::Shape = &schema;
            if crate::standard::is_format(&n.text) {
                return crate::standard::convert(self, schema, &n.text, &args[0], span);
            }
            schema.run_args(self, &n.text, args, span)
        }
    }

    /// A call of a builtin, a standard function or a variant constructor,
    /// out of `call`'s frame (#225).
    #[inline(never)]
    fn call_builtin(&mut self, n: &Name, args: Vec<Value>, span: Span) -> Eval {
        if self.fuel.is_some()
            && let Some(member) = n.text.strip_prefix("Random.")
            && !member.starts_with("next_")
            && let Some(Value::Lit(Literal::Int(count))) = args.get(1)
            && *count > INVARIANT_COLLECTION_LIMIT as i64
        {
            return Err(comptime_oom(span));
        }
        if n.text.contains('.')
            && let Some(result) = crate::standard::call(&n.text, &args, span)
        {
            return Ok(result?);
        }
        if !self.globals.functions.contains_key(&n.text)
            && let Some(result) = crate::basics::static_builtin(self, &n.text, &args, span)
        {
            return result;
        }
        Ok(match n.text.as_str() {
            "@static" => crate::hooks::static_call(self, args, span)?,
            "@cell" => crate::hooks::cell(self, args, span)?,
            "@iterate" => crate::hooks::iterate(args, span)?,
            id if self.globals.complex_constructor(id) => crate::science::complex(&args),
            "Char.from_int" => crate::basics::char_from_int(args[0].integer(), span)?,
            "Map.new" | "SortedMap.new" => Value::Map(Default::default(), 1),
            "Set.new" | "SortedSet.new" => Value::Set(Default::default()),
            "EnumSet.empty" => {
                let layout = self.globals.enum_layouts[&n.span].clone();
                Value::EnumSet(Arc::new(crate::value::EnumSet::empty(layout)))
            }
            "EnumSet.all" => {
                let layout = self.globals.enum_layouts[&n.span].clone();
                Value::EnumSet(Arc::new(crate::value::EnumSet::all(layout)))
            }
            "EnumSet.single" => {
                let layout = self.globals.enum_layouts[&n.span].clone();
                let Value::Variant(tag, _, _) = &args[0] else {
                    unreachable!("checked enum key")
                };
                Value::EnumSet(Arc::new(crate::value::EnumSet::single(layout, tag)))
            }
            "EnumSet.from_array" => {
                let layout = self.globals.enum_layouts[&n.span].clone();
                let Value::Array(items, _) = &args[0] else {
                    unreachable!("checked enum array")
                };
                let mut set = crate::value::EnumSet::empty(layout);
                for item in items.iter() {
                    let Value::Variant(tag, _, _) = item else {
                        unreachable!("checked enum key")
                    };
                    let idx = set.layout.ordinal(tag);
                    set.set_bit(idx);
                }
                Value::EnumSet(Arc::new(set))
            }
            "EnumMap.filled" => {
                let layout = self.globals.enum_layouts[&n.span].clone();
                let values = vec![args[0].clone(); layout.variants.len()];
                Value::enum_map(layout, values, span)?
            }
            "EnumMap.from_fn" => {
                let layout = self.globals.enum_layouts[&n.span].clone();
                let f = &args[0];
                let mut values = Vec::with_capacity(layout.variants.len());
                for i in 0..layout.variants.len() {
                    let key = layout.variant_value(i);
                    values.push(self.apply(f, vec![key], span)?);
                }
                Value::enum_map(layout, values, span)?
            }
            "Deque.new"
            | "BinaryHeap.new"
            | "BinaryHeap.min"
            | "BinaryHeap.max"
            | "BinaryHeap.min_by_key"
            | "BinaryHeap.max_by_key" => crate::queue::Queue::empty(&n.text, &args, span)?.value(),
            "Soa.new" | "Soa.with_capacity" | "Soa.from_array" | "Soa.from_columns" => {
                crate::soa::Soa::construct(&n.text, &args, span)?
            }
            "Console.capture" | "Console.handle" => {
                self.console.push(Console::new(&args));
                let result = self.apply(&args[0], vec![], span);
                let frame = self.console.pop().unwrap();
                frame.finish(result?, span)?
            }
            "format" if !self.globals.functions.contains_key("format") => {
                crate::basics::format(&args, span)?
            }
            "print" | "println" | "eprintln" if !self.globals.functions.contains_key(&n.text) => {
                if let Some(mut frame) = self.console.pop() {
                    let result = frame.write(self, &args[0], n.text != "print", span);
                    self.console.push(frame);
                    return result;
                }
                let end = if n.text == "print" { "" } else { "\n" };
                let to_stderr = n.text == "eprintln" && {
                    #[cfg(not(target_family = "wasm"))]
                    {
                        !self.capture_stderr
                    }
                    #[cfg(target_family = "wasm")]
                    {
                        true
                    }
                };
                if to_stderr {
                    writeln!(std::io::stderr().lock(), "{}", args[0])
                } else {
                    let text = format!("{}{end}", args[0]);
                    self.out.write_all(text.as_bytes())
                }
                .map_err(|e| Diagnostic::new("SHK-R006", span, e.to_string()))?;
                UNIT
            }
            name => {
                if let Some(sig) = self.globals.functions.get(name) {
                    self.invoke_at(sig.function, args, span)?
                } else {
                    Value::variant(tag(name), args, span)?
                }
            }
        })
    }

    fn eval(&mut self, expr: &Expr, env: &mut Env) -> Eval {
        use ExprKind::*;
        // The checker's elaboration of a standard-trait use (ADR 0104).
        let globals = self.globals;
        if !globals.rewrites.is_empty()
            && let Some(replacement) = globals.rewrites.get(&(std::ptr::from_ref(expr) as usize))
        {
            return self.eval(replacement, env);
        }
        let span = expr.span;
        if matches!(expr.kind, For(..) | While(..)) {
            if let Some(result) = self.compiled(expr, env) {
                return match result? {
                    numeric::Outcome::Done => Ok(UNIT),
                    numeric::Outcome::Propagate(value) => Err(Exit::Return(value)),
                    numeric::Outcome::Return(site, locals) => {
                        self.returned(expr, site, locals, env)
                    }
                };
            }
            #[cfg(not(target_family = "wasm"))]
            if self.loop_recorder().is_some() {
                return self.profiled_tree_loop(expr, env);
            }
        }
        // Each arm hands back its own `Eval`, so no arm's result needs a
        // slot of its own in this frame, which every level of a recursion
        // pays for (#225).
        match &expr.kind {
            Construct(ty, v, csv) => self.construct_expr(ty, v, *csv, span, env),
            // Ghost: only the verifier reads a quantifier (ADR 0073).
            Quantifier(..) => Ok(Value::Lit(Literal::Bool(true))),
            Lit(l) => Ok(Value::Lit(self.globals.literal(l, span))),
            Var(n) => {
                if self.owning()
                    && let Some(v) = self.take_owner(env, n)
                {
                    Ok(v)
                } else if self.moves(n)
                    && let Some(v) = take(env, n)
                {
                    Ok(v)
                } else if let Some(v) = env.iter().rev().find_map(|s| s.get(&n.text)) {
                    Ok(v.clone())
                } else if let Some(tag) = self.globals.constructors.get(&n.span) {
                    Ok(if self.globals.variant_ctor_values.contains(&n.span) {
                        Value::NamedFn(format!("@ctor:{tag}"))
                    } else {
                        Value::Variant(tag.clone(), crate::value::no_fields(), 1)
                    })
                } else {
                    Ok(self.global(n, span)?)
                }
            }
            Array(items) => self.array_expr(items, span, env),
            Index(base, i) => self.index_expr(base, i, env),
            Method(base, name, args) => self.method_expr(base, name, args, span, env),
            Closure(c) => self.closure_expr(c, span, env),
            Apply(f, args) => self.apply_expr(f, args, span, env),
            // A lemma call is a proof step, never run (ADR 0089).
            Call(..) if self.globals.erased_call(expr) => Ok(UNIT),
            Call(n, args) => self.call_expr(n, args, span, env),
            Struct(name, fields) | Validated(name, fields) => {
                self.struct_expr(matches!(expr.kind, Struct(..)), name, fields, span, env)
            }
            DefaultStruct(..) => unreachable!("elaborated by checker"),
            Update(_, fields, base) => self.update_expr(fields, base, span, env),
            Field(base, n) => self.field_expr(base, n, span, env),
            #[cfg(not(target_family = "wasm"))]
            Unary(op, v) if op == "await" => self.await_task(v, env),
            Unary(op, v) => self.unary_expr(op, v, span, env),
            Binary(op, l, r) => self.binary_expr(op, l, r, span, env),
            Block(..) if let Some((label, arg)) = crate::debug_block(&expr.kind) => {
                let label = self.expr(label, env)?;
                let value = arg.map(|v| self.expr(v, env)).transpose()?;
                Ok(debug_value(label, value))
            }
            Block(stmts, tail) => self.block(stmts, tail.as_deref(), env),
            If(cond, yes, no) => {
                if self.expr(cond, env)?.truth() {
                    self.expr(yes, env)
                } else if let Some(no) = no {
                    self.expr(no, env)
                } else {
                    Ok(UNIT)
                }
            }
            Break(label, v) => {
                let result = if let Some(v) = v {
                    self.expr(v, env)?
                } else {
                    UNIT
                };
                #[cfg(not(target_family = "wasm"))]
                if let Some(loops) = self.loop_recorder() {
                    loops.break_at(span);
                }
                Err(Exit::Break(label.as_ref().map(|l| l.text.clone()), result))
            }
            Continue(label) => Err(Exit::Continue(label.as_ref().map(|l| l.text.clone()))),
            For(pattern, items, spec, body) => {
                self.for_expr(pattern, items, spec, body, span, env, |_| {})
            }
            While(cond, spec, body) => self.while_expr(cond, spec, body, env, |_| {}),
            Match(value, arms) => self.match_expr(value, arms, env),
            Try(value) => self.try_expr(value, env),
            Return(v) => {
                let result = if let Some(v) = v {
                    self.expr(v, env)?
                } else {
                    UNIT
                };
                Err(Exit::Return(result))
            }
        }
    }
}

/// The arms of `Vm::eval` that hold the most locals, each in a frame of its
/// own: every level of a recursion passes through `eval`, so its frame is
/// kept small (#225).
impl Vm<'_> {
    #[inline(never)]
    fn unary_expr(&mut self, op: &str, v: &Expr, span: Span, env: &mut Env) -> Eval {
        Ok(self.expr(v, env)?.unary(op, span)?)
    }

    #[inline(never)]
    fn try_expr(&mut self, value: &Expr, env: &mut Env) -> Eval {
        let v = self.expr(value, env)?;
        let Value::Variant(name, fields, _) = &v else {
            unreachable!("checked '?'")
        };
        if matches!(name.as_str(), "None" | "Err") {
            return Err(Exit::Return(v));
        }
        Ok(fields[0].clone())
    }

    #[inline(never)]
    fn construct_expr(
        &mut self,
        ty: &Numeric,
        v: &Expr,
        csv: bool,
        span: Span,
        env: &mut Env,
    ) -> Eval {
        let value = self.expr(v, env)?;
        Ok(crate::science::construct(ty.clone(), value, csv, span)?)
    }

    #[inline(never)]
    fn array_expr(&mut self, items: &[Expr], span: Span, env: &mut Env) -> Eval {
        if self.globals.constant_arrays.contains(&span) {
            return self.constant_array(items, span, env);
        }
        // Construct ordinary complex literals straight into the destination.
        // Keep step accounting, debugging and tracked/unit operands on the
        // general path. Evaluate each component exactly once, left to right.
        #[cfg(not(target_family = "wasm"))]
        let observing = self.control.debugger.is_some();
        #[cfg(target_family = "wasm")]
        let observing = false;
        if !observing && self.fuel.is_none() && !items.is_empty()
            && items.iter().all(|x|matches!(&x.kind, ExprKind::Call(c, a) if self.globals.complex_constructor(&c.text) && a.len()==2)) {
            let mut pairs = Vec::with_capacity(items.len());
            for (i, item) in items.iter().enumerate() {
                let ExprKind::Call(_, args) = &item.kind else { unreachable!() };
                let re = self.expr(&args[0],env)?;
                let im = self.expr(&args[1],env)?;
                if let (Value::Lit(Literal::Float(x)),Value::Lit(Literal::Float(y))) = (&re,&im) {
                    pairs.push([*x,*y]);
                } else {
                    let mut values: Vec<_> = pairs.into_iter().map(|[x,y]|crate::science::complex(&[Value::Lit(Literal::Float(x)), Value::Lit(Literal::Float(y))])).collect();
                    values.push(crate::science::complex(&[re,im]));
                    for rest in &items[i+1..] { values.push(self.expr(rest,env)?); }
                    return Ok(Value::array(values,span)?);
                }
            }
            return Ok(Value::Array(crate::array::Buffer::dense(crate::array::Lanes::Complex(pairs)),1));
        }
        let values = items
            .iter()
            .map(|e| self.expr(e, env))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Value::array(values, span)?)
    }

    #[inline(never)]
    fn index_expr(&mut self, base: &Expr, i: &Expr, env: &mut Env) -> Eval {
        use ExprKind::Var;
        Ok({
            #[cfg(not(target_family = "wasm"))]
            let no_dbg = self.control.debugger.is_none();
            #[cfg(target_family = "wasm")]
            let no_dbg = true;
            if no_dbg
                && let Var(n) = &base.kind
                && cannot_assign(i)
            {
                // The index cannot rebind the name, so the container is
                // looked up once, after it.
                let idx = self.expr(i, env)?;
                if self.moves(n)
                    && let Some(container) = take(env, n)
                {
                    container.into_index(&idx, i.span)?
                } else if let Some(container) = env.iter().rev().find_map(|s| s.get(&n.text)) {
                    container.index(&idx, i.span)?
                } else {
                    self.expr(base, env)?.into_index(&idx, i.span)?
                }
            } else {
                let container = self.expr(base, env)?;
                let idx = self.expr(i, env)?;
                container.into_index(&idx, i.span)?
            }
        })
    }

    /// `a.concat(b).concat(c)`: evaluate the operands from left to right, then
    /// allocate the result once. The host runs `[..a, ..b, c]` as this chain
    /// (ADR 0359). `None` when an observer needs each call.
    #[inline(never)]
    fn concat_chain(&mut self, base: &Expr, last: ConcatCall, env: &mut Env) -> Option<Eval> {
        if self.fuel.is_some() {
            return None;
        }
        #[cfg(not(target_family = "wasm"))]
        if self.control.debugger.is_some() || self.control.coverage.is_some() {
            return None;
        }
        let mut calls = vec![last];
        let mut root = base;
        // A call the checker rewrote is a trait's own `concat`. It ends the
        // chain, and `expr` runs its replacement.
        while !self
            .globals
            .rewrites
            .contains_key(&(std::ptr::from_ref(root) as usize))
            && let ExprKind::Method(inner, name, args) = &root.kind
            && name.text == "concat"
            && let [arg] = args.as_slice()
        {
            calls.push((name, arg, root.span));
            root = inner;
        }
        if calls.len() == 1 {
            return None;
        }
        calls.reverse();
        Some(self.concat_all(root, &calls, env))
    }

    fn concat_all(&mut self, root: &Expr, calls: &[ConcatCall], env: &mut Env) -> Eval {
        let (name, arg, span) = calls[0];
        // The receiver's last use follows the argument (ADR 0105).
        let late = matches!(&root.kind, ExprKind::Var(v) if self.moves(v))
            && crate::uniqueness::late_receiver(root, std::slice::from_ref(arg));
        let (base, first) = if late {
            let first = self.expr(arg, env)?;
            (self.expr(root, env)?, first)
        } else {
            (self.expr(root, env)?, self.expr(arg, env)?)
        };
        if !matches!((&base, &first), (Value::Array(..), Value::Array(..)))
            || self.user_method(&base, "concat").is_some()
        {
            let mut out = self.method_slice(base, name, &mut [first], span)?;
            for &(name, arg, span) in &calls[1..] {
                let mut args = [self.expr(arg, env)?];
                out = self.method_slice(out, name, &mut args, span)?;
            }
            return Ok(out);
        }
        let mut parts = Vec::with_capacity(calls.len() + 1);
        parts.extend([base, first]);
        for (_, arg, _) in &calls[1..] {
            parts.push(self.expr(arg, env)?);
        }
        Ok(Value::join_arrays(parts))
    }

    #[inline(never)]
    fn method_expr(
        &mut self,
        base: &Expr,
        name: &Name,
        args: &[Expr],
        span: Span,
        env: &mut Env,
    ) -> Eval {
        use ExprKind::Var;
        if name.text == "concat"
            && let [arg] = args
            && let Some(joined) = self.concat_chain(base, (name, arg, span), env)
        {
            return joined;
        }
        Ok({
            #[cfg(not(target_family = "wasm"))]
            let no_dbg = self.control.debugger.is_none();
            #[cfg(target_family = "wasm")]
            let no_dbg = true;
            if no_dbg
                && !name.text.starts_with('@')
                && !crate::hooks::qualified(&name.text)
                && let Var(v) = &base.kind
                && args.iter().all(cannot_assign)
                && match env.iter().rev().find_map(|s| s.get(&v.text)) {
                    Some(Value::Lit(Literal::String(_))) => true,
                    // A view's methods read it in place too (ADR 0252).
                    Some(view @ (Value::Slice(..) | Value::StrView(_))) => {
                        crate::views::handles(view, &name.text)
                    }
                    _ => false,
                }
            {
                let run_str = |env: &Env, eval_args: &[Value]| -> Eval {
                    match env.iter().rev().find_map(|s| s.get(&v.text)) {
                        Some(Value::Lit(Literal::String(s))) => Ok(
                            crate::operations::string_method(s, &name.text, eval_args, span)?,
                        ),
                        Some(view) => Ok(crate::views::method(view, &name.text, eval_args, span)?),
                        None => unreachable!(),
                    }
                };
                match args {
                    [] => run_str(env, &[])?,
                    [a0] => {
                        let v0 = self.expr(a0, env)?;
                        run_str(env, &[v0])?
                    }
                    [a0, a1] => {
                        let v0 = self.expr(a0, env)?;
                        let v1 = self.expr(a1, env)?;
                        run_str(env, &[v0, v1])?
                    }
                    [a0, a1, a2] => {
                        let v0 = self.expr(a0, env)?;
                        let v1 = self.expr(a1, env)?;
                        let v2 = self.expr(a2, env)?;
                        run_str(env, &[v0, v1, v2])?
                    }
                    _ => {
                        let eval_args = args
                            .iter()
                            .map(|arg| self.expr(arg, env))
                            .collect::<Result<Vec<_>, _>>()?;
                        run_str(env, &eval_args)?
                    }
                }
            } else if let Var(v) = &base.kind
                && self.moves(v)
                && crate::uniqueness::late_receiver(base, args)
            {
                // The receiver's last use follows the arguments (ADR 0105).
                match args {
                    [] => {
                        let receiver = self.expr(base, env)?;
                        self.method_slice(receiver, name, &mut [], span)?
                    }
                    [a0] => {
                        let mut eval_args = [self.expr(a0, env)?];
                        let receiver = self.expr(base, env)?;
                        self.method_slice(receiver, name, &mut eval_args, span)?
                    }
                    [a0, a1] => {
                        let mut eval_args = [self.expr(a0, env)?, self.expr(a1, env)?];
                        let receiver = self.expr(base, env)?;
                        self.method_slice(receiver, name, &mut eval_args, span)?
                    }
                    [a0, a1, a2] => {
                        let mut eval_args = [
                            self.expr(a0, env)?,
                            self.expr(a1, env)?,
                            self.expr(a2, env)?,
                        ];
                        let receiver = self.expr(base, env)?;
                        self.method_slice(receiver, name, &mut eval_args, span)?
                    }
                    _ => {
                        let args = args
                            .iter()
                            .map(|arg| self.expr(arg, env))
                            .collect::<Result<Vec<_>, _>>()?;
                        let receiver = self.expr(base, env)?;
                        self.method(receiver, name, args, span)?
                    }
                }
            } else {
                let receiver = self.expr(base, env)?;
                match args {
                    [] => self.method_slice(receiver, name, &mut [], span)?,
                    [a0] => {
                        let mut eval_args = [self.expr(a0, env)?];
                        self.method_slice(receiver, name, &mut eval_args, span)?
                    }
                    [a0, a1] => {
                        let mut eval_args = [self.expr(a0, env)?, self.expr(a1, env)?];
                        self.method_slice(receiver, name, &mut eval_args, span)?
                    }
                    [a0, a1, a2] => {
                        let mut eval_args = [
                            self.expr(a0, env)?,
                            self.expr(a1, env)?,
                            self.expr(a2, env)?,
                        ];
                        self.method_slice(receiver, name, &mut eval_args, span)?
                    }
                    _ => {
                        let args = args
                            .iter()
                            .map(|arg| self.expr(arg, env))
                            .collect::<Result<Vec<_>, _>>()?;
                        self.method(receiver, name, args, span)?
                    }
                }
            }
        })
    }

    #[inline(never)]
    fn closure_expr(&mut self, c: &Arc<Closure>, span: Span, env: &mut Env) -> Eval {
        Ok({
            let mut captured = Scope::new();
            for name in self.captures.get(&span).into_iter().flatten() {
                let v = env
                    .iter()
                    .rev()
                    .find_map(|scope| scope.get(name))
                    .expect("resolved capture");
                captured.insert(name.clone(), v.clone());
            }
            let depth = Value::depth(captured.values(), span)?;
            Value::Closure(c.clone(), captured.into(), depth)
        })
    }

    #[inline(never)]
    fn apply_expr(&mut self, f: &Expr, args: &[Expr], span: Span, env: &mut Env) -> Eval {
        Ok({
            let fun = self.expr(f, env)?;
            let args = args
                .iter()
                .map(|arg| self.expr(arg, env))
                .collect::<Result<Vec<_>, _>>()?;
            self.apply(&fun, args, span)?
        })
    }

    #[inline(never)]
    fn call_expr(&mut self, n: &Name, args: &[Expr], span: Span, env: &mut Env) -> Eval {
        Ok({
            let local = env
                .iter()
                .rev()
                .find_map(|scope| scope.get(&n.text))
                .cloned();
            // A moved variable argument is read after the others
            // (ADR 0240).
            let late = self.late_arguments(span, args);
            let args =
                crate::uniqueness::evaluate_arguments(args, late, |arg| self.expr(arg, env))?;
            self.call(n, local, args, span)?
        })
    }

    #[inline(never)]
    fn struct_expr(
        &mut self,
        checked: bool,
        name: &Name,
        fields: &[(Name, Expr)],
        span: Span,
        env: &mut Env,
    ) -> Eval {
        Ok({
            if let Some(slots) = self.globals.enum_map_slots.get(&name.span) {
                let layout = self.globals.enum_layouts[&name.span].clone();
                let mut values = vec![UNIT; layout.variants.len()];
                for ((_, e), &slot) in fields.iter().zip(slots) {
                    values[slot] = self.expr(e, env)?;
                }
                Value::enum_map(layout, values, span)?
            } else if let Some(layout) = self.globals.record_layouts.get(&name.span)
                && layout.slots.len() == fields.len()
            {
                let mut values = vec![UNIT; layout.slots.len()];
                for ((_, e), &slot) in fields.iter().zip(&layout.slots) {
                    values[slot] = self.expr(e, env)?;
                }
                let mut value = Value::record_from(layout, values, span)?;
                if self.owning() {
                    self.own(&mut value);
                }
                if checked && self.globals.guarded(&name.text) {
                    self.checked_record(value, span)?
                } else {
                    value
                }
            } else {
                let mut values = BTreeMap::new();
                for (n, e) in fields {
                    values.insert(n.text.clone(), self.expr(e, env)?);
                }
                let mut value = Value::record(&name.text, values, span)?;
                if self.owning() {
                    self.own(&mut value);
                }
                if checked && self.globals.guarded(&name.text) {
                    self.checked_record(value, span)?
                } else {
                    value
                }
            }
        })
    }

    #[inline(never)]
    fn update_expr(
        &mut self,
        fields: &[(Name, Expr)],
        base: &Expr,
        span: Span,
        env: &mut Env,
    ) -> Eval {
        Ok({
            let mut values = Vec::with_capacity(fields.len());
            for (n, e) in fields {
                values.push((n.text.as_str(), self.expr(e, env)?));
            }
            let value = self.expr(base, env)?.update_record(values, span)?;
            self.checked_update(value, span)?
        })
    }

    #[inline(never)]
    fn field_expr(&mut self, base: &Expr, n: &Name, span: Span, env: &mut Env) -> Eval {
        use ExprKind::Var;
        if self.owning()
            && let Some(value) = self.owned_field(base, n, span, env)?
        {
            return Ok(value);
        }
        Ok({
            #[cfg(not(target_family = "wasm"))]
            let no_dbg = self.control.debugger.is_none();
            #[cfg(target_family = "wasm")]
            let no_dbg = true;
            if no_dbg
                && let Var(v) = &base.kind
                && self.moves(v)
                && let Some(val) = take(env, v)
            {
                val.into_field(&n.text)
            } else if no_dbg
                && let Var(v) = &base.kind
                && self.field_moves(v)
                && let Some(val) = env
                    .iter_mut()
                    .rev()
                    .find(|s| s.get(&v.text).is_some())
                    .and_then(|s| s.get_mut(&v.text))
            {
                // The field's last use; the binding is used again (ADR 0228).
                val.take_field(&n.text)
            } else if no_dbg
                && let Var(v) = &base.kind
                && let Some(val) = env.iter().rev().find_map(|s| s.get(&v.text))
            {
                val.field(&n.text)
            } else {
                self.expr(base, env)?.into_field(&n.text)
            }
        })
    }

    #[inline(never)]
    fn binary_expr(&mut self, op: &str, l: &Expr, r: &Expr, span: Span, env: &mut Env) -> Eval {
        Ok({
            let left = self.expr(l, env)?;
            match op {
                "&&" if !left.truth() => left,
                "||" if left.truth() => left,
                "&&" | "||" => self.expr(r, env)?,
                _ => {
                    let right = self.expr(r, env)?;
                    if self.fuel.is_some()
                        && op == "+"
                        && let (Value::Lit(Literal::String(a)), Value::Lit(Literal::String(b))) =
                            (&left, &right)
                        && a.len().saturating_add(b.len()) > INVARIANT_STRING_LIMIT
                    {
                        return Err(Diagnostic::new(
                            "SHK-R009",
                            span,
                            "compile-time invariant check exceeded allocation limit",
                        )
                        .into());
                    }
                    crate::standard::exact::binary(left, op, right, span)?
                }
            }
        })
    }

    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn for_expr(
        &mut self,
        pattern: &Pattern,
        items: &Expr,
        spec: &LoopSpec,
        body: &Expr,
        span: Span,
        env: &mut Env,
        mut iteration: impl FnMut(&mut Self),
    ) -> Eval {
        Ok({
            let outer = env.len();
            let mut prev = None;
            let (pipeline, _) = self.expr(items, env)?.pipeline();
            let simple_bind = match &pattern.kind {
                PatKind::Bind(n) => Some(n.text.as_str()),
                _ => None,
            };
            let mut reusable = ScopeFrame::new();
            if let Some(name) = simple_bind {
                reusable.insert(name.to_owned(), UNIT);
            }
            self.traverse(&pipeline, span, |vm, item| {
                #[cfg(not(target_family = "wasm"))]
                {
                    vm.control.held = false;
                }
                if let Some(name) = simple_bind {
                    if let Some(slot) = reusable.get_mut(name) {
                        *slot = item;
                    } else {
                        reusable.insert(name.to_owned(), item);
                    }
                } else {
                    reusable.clear();
                    let matched = matches_pattern(self.globals, pattern, &item, &mut reusable);
                    debug_assert!(matched, "checked irrefutable pattern");
                    drop(item);
                }
                env.push(std::mem::replace(&mut reusable, ScopeFrame::new()));
                vm.contract(&spec.invariants, env, "invariant")?;
                if let Some(m) = &spec.decreases {
                    prev = Some(vm.measure(m, env, prev)?);
                }
                iteration(vm);
                let result = vm.expr(body, env);
                env.truncate(outer + 1);
                reusable = env.pop().unwrap();
                match result {
                    Ok(_) => Ok(false),
                    Err(Exit::Continue(l)) if own_exit(&l, spec.label.as_ref()) => Ok(false),
                    Err(Exit::Break(l, _)) if own_exit(&l, spec.label.as_ref()) => Ok(true),
                    Err(exit) => Err(exit),
                }
            })?;
            UNIT
        })
    }

    #[inline(never)]
    fn while_expr(
        &mut self,
        cond: &Expr,
        spec: &LoopSpec,
        body: &Expr,
        env: &mut Env,
        mut iteration: impl FnMut(&mut Self),
    ) -> Eval {
        Ok({
            self.contract(&spec.invariants, env, "invariant")?;
            loop {
                #[cfg(not(target_family = "wasm"))]
                {
                    self.control.held = false;
                }
                if !self.expr(cond, env)?.truth() {
                    break;
                }
                let before = if let Some(m) = &spec.decreases {
                    Some(self.measure(m, env, None)?)
                } else {
                    None
                };
                let outer = env.len();
                iteration(self);
                let result = self.expr(body, env);
                env.truncate(outer);
                match result {
                    Ok(_) => {}
                    Err(Exit::Continue(l)) if own_exit(&l, spec.label.as_ref()) => {}
                    Err(Exit::Break(l, v)) if own_exit(&l, spec.label.as_ref()) => {
                        return Ok(v);
                    }
                    Err(exit) => return Err(exit),
                }
                self.contract(&spec.invariants, env, "invariant")?;
                if let Some(m) = &spec.decreases {
                    self.measure(m, env, before)?;
                }
            }
            UNIT
        })
    }

    #[inline(never)]
    fn match_expr(&mut self, value: &Expr, arms: &[Arm], env: &mut Env) -> Eval {
        let v = self.expr(value, env)?;
        let mut bindings = ScopeFrame::new();
        let mut chosen = None;
        for arm in arms {
            bindings.clear();
            if !matches_pattern(self.globals, &arm.pattern, &v, &mut bindings) {
                continue;
            }
            let pushed = !bindings.is_empty();
            if pushed {
                env.push(std::mem::replace(&mut bindings, ScopeFrame::new()));
            }
            if let Some(guard) = &arm.guard
                && !self.expr(guard, env)?.truth()
            {
                if pushed {
                    bindings = env.pop().unwrap();
                }
                continue;
            }
            chosen = Some((arm, pushed));
            break;
        }
        let (arm, pushed) = chosen.expect("checked exhaustive match");
        // The bindings hold their own references: release the
        // scrutinee so that a bound payload can be updated in place.
        drop(v);
        let result = self.expr(&arm.body, env);
        if pushed {
            env.pop();
        }
        result
    }
}

/// The `return` with this span among the statements that a compiled loop
/// nest runs, and its value expression (ADR 0224).
fn compiled_return(e: &Expr, span: Span) -> Option<Option<&Expr>> {
    use ExprKind::*;
    match &e.kind {
        Return(value) if e.span == span => Some(value.as_deref()),
        Block(stmts, tail) => stmts
            .iter()
            .find_map(|s| match s {
                Statement::Discard(e) => compiled_return(e, span),
                _ => None,
            })
            .or_else(|| tail.as_deref().and_then(|t| compiled_return(t, span))),
        If(_, yes, no) => compiled_return(yes, span)
            .or_else(|| no.as_deref().and_then(|n| compiled_return(n, span))),
        For(_, _, _, body) | While(_, _, body) => compiled_return(body, span),
        Match(_, arms) => arms.iter().find_map(|a| compiled_return(&a.body, span)),
        _ => None,
    }
}

/// A `return` that is one branch of a conditional value, as in
/// `let x = if c { v } else { return e }`. It can be inside any expression,
/// so look there only after the statements.
fn nested_return(e: &Expr, span: Span) -> Option<Option<&Expr>> {
    let mut found = None;
    crate::testing::walk(e, &|_| false, &mut |e| {
        if let ExprKind::Return(value) = &e.kind
            && e.span == span
        {
            found = Some(value.as_deref());
        }
    });
    found
}

/// Move a local out of the innermost binding of its name (ADR 0105).
fn take(env: &mut Env, name: &Name) -> Option<Value> {
    env.iter_mut().rev().find_map(|s| s.take(&name.text))
}

fn lookup<'a>(env: &'a mut Env, name: &Name) -> &'a mut Value {
    env.iter_mut()
        .rev()
        .find_map(|s| s.get_mut(&name.text))
        .expect("resolved assignment")
}

fn matches_pattern(globals: &Globals, p: &Pattern, v: &Value, scope: &mut ScopeFrame) -> bool {
    let p = globals.pattern_rewrite(p).unwrap_or(p);
    match (&p.kind, v) {
        (PatKind::Wild, _) => true,
        (PatKind::Bind(n), _) => {
            scope.insert(n.text.clone(), v.clone());
            true
        }
        // An unsuffixed literal checked at the width of the value (#184).
        (PatKind::Lit(Literal::Int(n)), Value::Lit(Literal::Fixed(f))) => {
            f.width().from_int(*n).as_ref() == Some(&**f)
        }
        // Compared in place: cloning the literal would copy a string pattern.
        (PatKind::Lit(l), Value::Lit(x)) => l == x,
        (PatKind::Lit(l), _) => &Value::Lit(l.clone()) == v,
        (PatKind::Variant(n, patterns), Value::Variant(name, values, _)) => {
            tag(&n.text) == name
                && patterns
                    .iter()
                    .zip(values.iter())
                    .all(|(p, v)| matches_pattern(globals, p, v, scope))
        }
        // Every alternative binds the same names, so the one that matches
        // overwrites whatever a failed earlier alternative inserted.
        (PatKind::Or(alternatives), _) => alternatives
            .iter()
            .any(|p| matches_pattern(globals, p, v, scope)),
        (PatKind::Struct(_, fields, _), Value::Record(_, values, _)) => fields
            .iter()
            .all(|(name, p)| matches_pattern(globals, p, &values[&name.text], scope)),
        (PatKind::Range(..), Value::Lit(value)) => {
            let (lo, hi, inclusive) = p.kind.range().expect("checked range bounds");
            in_range(value, lo, hi, inclusive)
        }
        (PatKind::Slice(prefix, rest, suffix), Value::Array(items, depth)) => {
            let len = items.len();
            let fixed = prefix.len() + suffix.len();
            if len < fixed || (rest.is_none() && len != fixed) {
                return false;
            }
            let element = |i: usize, p: &Pattern, scope: &mut ScopeFrame| {
                matches_pattern(globals, p, &items.item(i), scope)
            };
            prefix.iter().enumerate().all(|(i, p)| element(i, p, scope))
                && suffix
                    .iter()
                    .enumerate()
                    .all(|(i, p)| element(len - suffix.len() + i, p, scope))
                && rest.as_ref().is_none_or(|r| {
                    let middle: Vec<Value> = (prefix.len()..len - suffix.len())
                        .map(|i| items.item(i))
                        .collect();
                    matches_pattern(globals, r, &Value::Array(middle.into(), *depth), scope)
                })
        }
        (PatKind::StrPrefix(prefix, rest), Value::Lit(Literal::String(s))) => {
            s.strip_prefix(prefix.as_str()).is_some_and(|tail| {
                matches_pattern(
                    globals,
                    rest,
                    &Value::Lit(Literal::String(tail.into())),
                    scope,
                )
            })
        }
        (PatKind::At(n, inner), _) => {
            matches_pattern(globals, inner, v, scope) && {
                scope.insert(n.text.clone(), v.clone());
                true
            }
        }
        _ => false,
    }
}

/// Bind an irrefutable pattern. Unlike [`matches_pattern`] it takes the
/// value, so a binding moves it and a record or tuple that no one else
/// holds gives up its parts instead of copying them (ADR 0225).
fn bind_pattern(globals: &Globals, p: &Pattern, v: Value, scope: &mut ScopeFrame) {
    let p = globals.pattern_rewrite(p).unwrap_or(p);
    match (&p.kind, v) {
        (PatKind::Wild, _) => {}
        (PatKind::Bind(n), v) => scope.insert(n.text.clone(), v),
        (PatKind::Struct(_, fields, _), Value::Record(name, mut values, depth)) => {
            let Some(parts) = Arc::get_mut(&mut values) else {
                let v = Value::Record(name, values, depth);
                assert!(matches_pattern(globals, p, &v, scope));
                return;
            };
            for (field, p) in fields {
                let part = parts.get_mut(&field.text).expect("checked field");
                bind_pattern(globals, p, std::mem::replace(part, UNIT), scope);
            }
        }
        (PatKind::Variant(n, patterns), Value::Variant(name, mut values, depth))
            if tag(&n.text) == name && patterns.len() == values.len() =>
        {
            let Some(parts) = Arc::get_mut(&mut values) else {
                let v = Value::Variant(name, values, depth);
                assert!(matches_pattern(globals, p, &v, scope));
                return;
            };
            for (p, part) in patterns.iter().zip(parts.iter_mut()) {
                bind_pattern(globals, p, std::mem::replace(part, UNIT), scope);
            }
        }
        (_, v) => assert!(matches_pattern(globals, p, &v, scope)),
    }
}

/// Whether a literal lies in a range pattern of the same type (ADR 0118).
pub(crate) fn in_range(value: &Literal, lo: &Literal, hi: &Literal, inclusive: bool) -> bool {
    use std::cmp::Ordering;
    let order = |a: &Literal, b: &Literal| match (a, b) {
        (Literal::Int(x), Literal::Int(y)) => x.cmp(y),
        (Literal::Char(x), Literal::Char(y)) => x.cmp(y),
        (Literal::Fixed(x), Literal::Fixed(y)) => x.cmp(y),
        // A range bound written without a suffix (#184); the checker
        // proved it fits the width of the value.
        (Literal::Int(x), Literal::Fixed(y)) => {
            y.width().from_int(*x).map_or(Ordering::Less, |x| x.cmp(y))
        }
        (Literal::Fixed(x), Literal::Int(y)) => x
            .width()
            .from_int(*y)
            .map_or(Ordering::Less, |y| (**x).cmp(&y)),
        _ => Ordering::Less,
    };
    order(lo, value) != Ordering::Greater
        && match order(value, hi) {
            Ordering::Less => true,
            Ordering::Equal => inclusive,
            Ordering::Greater => false,
        }
}

/// Turns the functions that hold the statements of a session into its body.
/// A loader applies it to the linked program before anything checks it.
pub type Assemble = Box<dyn Fn(&mut Program)>;

/// How a session reads its source. The CLI loads modules as `shiki run`
/// does; the default knows the bundled modules only.
pub trait SessionLoader {
    /// `input` as the frozen parser can read it, at the same offsets.
    fn syntax(&self, input: &str) -> String {
        input.to_owned()
    }

    /// Link `source`, the text of the whole session, and `assemble` it.
    fn load(&mut self, source: &str, assemble: Assemble) -> Fallible<Program>;
}

struct Bundled;

impl SessionLoader for Bundled {
    fn load(&mut self, source: &str, assemble: Assemble) -> Fallible<Program> {
        let mut program = shiki_syntax::load(source, |_, _| {
            Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "no such module",
            ))
        })?;
        assemble(&mut program);
        crate::c_import::prepare(&mut program);
        Ok(program)
    }
}

/// The function that becomes `@session`, and with `_N` those that hold the
/// statements of each submission until the program is linked.
const SESSION: &str = "__shiki_session";
/// The room for imports. They come first in a file, but a later one must not
/// move the submissions before it.
const IMPORTS: usize = 16 * 1024;

/// One lexical scope across submissions. Their source only ever grows at its
/// end, so the spans that identify the capture sites of closures remain
/// stable when more code is appended.
#[derive(Default)]
pub struct Session {
    imports: Vec<String>,
    /// The effects that the session declares or imports, without modules.
    effects: std::collections::BTreeSet<String>,
    body: String,
    submissions: usize,
    scope: Scope,
}

impl Session {
    pub fn submit(
        &mut self,
        input: &str,
        type_only: bool,
        out: &mut dyn Write,
    ) -> Fallible<Option<String>> {
        self.submit_with(input, type_only, out, &mut Bundled)
    }

    /// The source of the session with one more import or submission.
    fn source(&self, import: Option<&str>, item: &str) -> Fallible<String> {
        // Linking qualifies the names of a file only if it has an import.
        // This one is always there, so that a value or closure keeps its
        // names when the first import arrives.
        let mut source = format!("import std.bench as {SESSION}_base\n");
        for line in self.imports.iter().map(String::as_str).chain(import) {
            source += line;
            source.push('\n');
        }
        if source.len() >= IMPORTS {
            return Err(Diagnostic::new(
                "SHK-C002",
                Span::default(),
                "too many imports in one session; :reset starts a new one",
            ));
        }
        source.extend(std::iter::repeat_n(' ', IMPORTS - source.len()));
        source += &format!("\nfn {SESSION}() effects {{ Console }} {{}}\n");
        source += &self.body;
        source += item;
        Ok(source)
    }

    /// Whether `syntax` consists of imports. They are read before anything
    /// else in a file, so they cannot share a submission with other code.
    fn imports(syntax: &str) -> Fallible<bool> {
        let count = |text: &str| parse_imports(text).map_or(0, |found| found.len());
        let error = |code, message: &str| Err(Diagnostic::new(code, Span::default(), message));
        let found = count(syntax);
        if found == 0 {
            let (tokens, _) = lex_recovering(syntax);
            let mut words = tokens
                .iter()
                .filter(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline))
                .map(|t| (t.kind, t.text(syntax)));
            if words.next().is_some_and(|(_, word)| word == "module")
                && words.next().is_some_and(|(kind, _)| kind == Kind::Ident)
            {
                return error("SHK-I002", "a REPL session is not a module; omit `module`");
            }
            return Ok(false);
        }
        // Another import can follow only if nothing else came before it.
        if count(&format!("{syntax}\nimport {SESSION}\n")) == found {
            return error(
                "SHK-P001",
                "enter an import on its own, and the code that uses it after that",
            );
        }
        Ok(true)
    }

    /// Whether `syntax` holds declarations only, which stay at the top level.
    /// The parser must know the modules and effects of the session: it
    /// rejects an effect row that names any other, and a `fn` taken for a
    /// statement would be local to its submission.
    fn declares(&self, syntax: &str) -> bool {
        let mut source = self.imports.join("\n");
        source.push('\n');
        source += syntax;
        parse_syntax(&(source + &self.effects())).is_ok()
    }

    /// Declarations that tell `parse_syntax` the effects of the session. An
    /// `import a.{E}` alone does not say that `E` is one.
    pub fn effects(&self) -> String {
        (self.effects.iter())
            .map(|effect| format!("\neffect {effect}() -> Int"))
            .collect()
    }

    pub fn submit_with(
        &mut self,
        input: &str,
        type_only: bool,
        out: &mut dyn Write,
        loader: &mut dyn SessionLoader,
    ) -> Fallible<Option<String>> {
        let syntax = loader.syntax(input);
        let import = Self::imports(&syntax)?;
        if import && !type_only && self.imports.iter().any(|line| line == input) {
            return Ok(None);
        }
        let submission = self.submissions + 1;
        let item = if import {
            String::new()
        } else if self.declares(&syntax) {
            format!("{input}\n")
        } else {
            // A binding of an earlier submission shadows any declaration of
            // the same name, also one that arrives later. Only the linker
            // sees these parameters.
            let (tokens, _) = lex_recovering(&syntax);
            let used: std::collections::BTreeSet<_> = tokens
                .iter()
                .filter(|t| t.kind == Kind::Ident)
                .map(|t| t.text(&syntax))
                .filter(|word| self.scope.contains_key(*word))
                .collect();
            let bound: Vec<_> = used.iter().map(|name| format!("{name}: Int")).collect();
            format!(
                "fn {SESSION}_{submission}({}) {{\n{input}\n}}\n",
                bound.join(", ")
            )
        };
        let source = self.source(import.then_some(input), &item)?;
        // How many statements the submission has, and whether the last one
        // is its value.
        let added = std::rc::Rc::new(std::cell::Cell::new((0, false)));
        let counted = added.clone();
        let program = loader.load(
            &source,
            Box::new(move |program| counted.set(assemble(program, submission))),
        )?;
        let (added, has_value) = added.get();
        let layout = crate::types::ModuleLayout::Repl;
        let checked = if self.imports.is_empty() && !import {
            // Everything but the bundled modules is one module here.
            let checked = crate::check::check_with_layout(&program, layout);
            let mut checked = crate::c_import::verify(&program, layout, checked)?;
            crate::comptime_closures::evaluate(&mut checked)?;
            checked
        } else {
            crate::check(&program)?
        };
        let session = program.functions.iter().find(|f| f.name.text == "@session");
        let Some(ExprKind::Block(stmts, _)) = session.map(|f| &f.body.kind) else {
            unreachable!("every session source declares its function")
        };
        let new = &stmts[stmts.len() - added..];
        let tail_span = match new.last() {
            Some(Statement::Discard(value)) if has_value => Some(value.span),
            _ => None,
        };
        if type_only {
            let ty = tail_span.and_then(|s| checked.type_at(s)).ok_or_else(|| {
                Diagnostic::new("SHK-P001", Span::default(), ":type expects an expression")
            })?;
            return Ok(Some(ty.to_string()));
        }
        let mut env = vec![ScopeFrame::from_map(self.scope.clone())];
        let mut vm = Vm {
            globals: &checked.globals,
            types: &checked.types,
            #[cfg(not(target_family = "wasm"))]
            control: Default::default(),
            cells: None,
            widgets: None,
            #[cfg(not(target_family = "wasm"))]
            policy: &crate::Policy::default(),
            captures: &checked.captures,
            out,
            depth: 0,
            expr_depth: 0,
            console: vec![],
            #[cfg(not(target_family = "wasm"))]
            capture_stderr: false,
            handlers: vec![],
            measures: vec![],
            numeric_cache: Default::default(),
            constants: Default::default(),
            resolved: Default::default(),
            owners: Default::default(),
            envs: Vec::new(),
            fuel: None,
            call_stack: Vec::new(),
        };
        let eval = if let (Some(_), Some((Statement::Discard(last), rest))) =
            (tail_span, new.split_last())
        {
            vm.region(rest, Some(last), &mut env, true)
        } else {
            vm.region(new, None, &mut env, true)
        };
        let result = match eval {
            Ok(v) => v,
            Err(Exit::Trap(d)) => return Err(d),
            Err(Exit::Return(_) | Exit::Break(..) | Exit::Continue(_)) => {
                return Err(Diagnostic::new(
                    "SHK-T005",
                    Span::default(),
                    "return outside a function",
                ));
            }
        };
        // Commit bindings only after all the new statements succeed. Never
        // execute earlier statements again, even when a new definition arrives.
        self.scope = env.remove(0).into_map();
        self.effects = (program.operations.iter())
            .filter_map(|operation| operation.name.text.rsplit("::").next())
            .map(str::to_owned)
            .collect();
        if import {
            self.imports.push(input.to_owned());
        } else {
            self.body += &item;
            self.submissions = submission;
        }
        Ok((result != UNIT).then(|| result.to_string()))
    }
}

/// Move the statements of every submission into the body of the session.
/// The checker allows a value without a use only at the end, where the REPL
/// prints it. It has printed the earlier ones, so they become `let _ = ...`.
/// Returns how many `last` has and whether it ends with a value.
fn assemble(program: &mut Program, last: usize) -> (usize, bool) {
    let mut parts = BTreeMap::new();
    let mut session = None;
    for (i, function) in program.functions.iter_mut().enumerate() {
        let Some(rest) = function
            .name
            .text
            .strip_prefix("@::")
            .and_then(|name| name.strip_prefix(SESSION))
        else {
            continue;
        };
        if rest.is_empty() {
            function.name.text = "@session".into();
            session = Some(i);
        } else if let Some(n) = rest.strip_prefix('_').and_then(|n| n.parse::<usize>().ok())
            && let ExprKind::Block(body, tail) =
                std::mem::replace(&mut function.body.kind, ExprKind::Block(vec![], None))
        {
            parts.insert(n, (body, tail));
        }
    }
    let added = parts.get(&last).map_or((0, false), |(body, tail)| {
        (body.len() + usize::from(tail.is_some()), tail.is_some())
    });
    let statements = parts
        .into_iter()
        .flat_map(|(n, (body, tail))| {
            let value = tail.map(|e| match n == last {
                true => Statement::Discard(*e),
                false => {
                    let (span, kind) = (e.span, PatKind::Wild);
                    Statement::Bind(Pattern { span, kind }, None, *e)
                }
            });
            body.into_iter().chain(value)
        })
        .collect();
    if let Some(i) = session {
        program.functions[i].body.kind = ExprKind::Block(statements, None);
    }
    let holder = format!("@::{SESSION}_");
    program
        .functions
        .retain(|f| !f.name.text.starts_with(&holder));
    added
}

/// The name, argument and span of one `.concat(argument)`.
type ConcatCall<'a> = (&'a Name, &'a Expr, Span);

pub(crate) enum SelfMut<'a> {
    Method(&'static str, &'a [Expr]),
    StringAdd(&'a Expr),
}

/// Recognize `name = name.push/insert/remove(...)` or `name = name + rhs`.
/// Arguments are then evaluated before the receiver, which is unobservable
/// because only expressions that cannot assign to a local are accepted.
pub(crate) fn self_mutate<'a>(name: &Name, value: &'a Expr) -> Option<SelfMut<'a>> {
    match &value.kind {
        ExprKind::Method(base, method, args)
            if matches!(&base.kind, ExprKind::Var(v) if v.text == name.text)
                && args.iter().all(cannot_assign) =>
        {
            Some(SelfMut::Method(consuming(&method.text, args.len())?, args))
        }
        ExprKind::Binary(op, lhs, rhs)
            if op == "+"
                && matches!(&lhs.kind, ExprKind::Var(v) if v.text == name.text)
                && cannot_assign(rhs) =>
        {
            Some(SelfMut::StringAdd(rhs))
        }
        _ => None,
    }
}

/// The builtin updates that consume their receiver and can reuse its storage.
fn consuming(method: &str, args: usize) -> Option<&'static str> {
    Some(match (method, args) {
        ("push", 1) => "push",
        ("concat", 1) => "concat",
        ("extend", 1) => "extend",
        ("push_front", 1) => "push_front",
        ("push_back", 1) => "push_back",
        ("insert", 1 | 2) => "insert",
        ("remove", 1) => "remove",
        ("set", 2) => "set",
        ("with", 2) => "with",
        _ => return None,
    })
}

/// Recognize `x.f[i] = x.f[i].push(...)` and the other updates of
/// [`self_mutate`] on a field or an element of `x` (ADR 0105). Both sides
/// must spell the same place, with variable or literal indices, so reading
/// it twice is unobservable; the arguments cannot assign to a local.
pub(crate) fn place_mutate<'a>(
    name: &Name,
    path: &[Place],
    value: &'a Expr,
) -> Option<(&'static str, &'a [Expr])> {
    let ExprKind::Method(base, method, args) = &value.kind else {
        return None;
    };
    if !args.iter().all(cannot_assign) || !same_place(name, path, base) {
        return None;
    }
    Some((consuming(&method.text, args.len())?, args))
}

fn same_place(name: &Name, path: &[Place], e: &Expr) -> bool {
    match (path.split_last(), &e.kind) {
        (None, ExprKind::Var(v)) => v.text == name.text,
        (Some((Place::Field(f), rest)), ExprKind::Field(inner, g)) => {
            f.text == g.text && same_place(name, rest, inner)
        }
        (Some((Place::Index(i), rest)), ExprKind::Index(inner, j)) => {
            let same = match (&i.kind, &j.kind) {
                (ExprKind::Var(a), ExprKind::Var(b)) => a.text == b.text,
                (ExprKind::Lit(Literal::Int(a)), ExprKind::Lit(Literal::Int(b))) => a == b,
                _ => false,
            };
            same && same_place(name, rest, inner)
        }
        _ => false,
    }
}

/// Expressions that cannot change a local variable while they are evaluated:
/// no statements, loops or assignments (closures cannot capture mutable locals;
/// pure single-tail blocks, `if` and `match` are allowed).
pub(crate) fn cannot_assign(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Lit(_) | ExprKind::Var(_) | ExprKind::Closure(_) | ExprKind::Continue(_) => true,
        ExprKind::Call(_, args) | ExprKind::Array(args) => args.iter().all(cannot_assign),
        ExprKind::Apply(f, args) | ExprKind::Method(f, _, args) => {
            cannot_assign(f) && args.iter().all(cannot_assign)
        }
        ExprKind::Struct(_, fields)
        | ExprKind::Validated(_, fields)
        | ExprKind::DefaultStruct(_, fields) => fields.iter().all(|(_, v)| cannot_assign(v)),
        ExprKind::Index(a, b) | ExprKind::Binary(_, a, b) => cannot_assign(a) && cannot_assign(b),
        ExprKind::Field(a, _)
        | ExprKind::Unary(_, a)
        | ExprKind::Construct(_, a, _)
        | ExprKind::Try(a) => cannot_assign(a),
        ExprKind::Block(stmts, tail) => {
            stmts.is_empty() && tail.as_deref().is_none_or(cannot_assign)
        }
        ExprKind::If(c, yes, no) => {
            cannot_assign(c) && cannot_assign(yes) && no.as_deref().is_none_or(cannot_assign)
        }
        ExprKind::Match(v, arms) => {
            cannot_assign(v)
                && arms
                    .iter()
                    .all(|a| a.guard.as_ref().is_none_or(cannot_assign) && cannot_assign(&a.body))
        }
        _ => false,
    }
}
