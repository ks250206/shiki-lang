//! Typed WIT calls for the interpreter and for native programs. Both callers
//! describe their types with [`Type`] and pass values as the bytes of
//! data.rs, so every check and message here is the same for both.
#![cfg(not(target_family = "wasm"))]
mod component;
mod data;
mod decode;
mod helper;
mod interface;
mod runtime;
mod session;
pub mod spawning;
mod wire;
pub mod wit_schema;

pub use data::Type;
pub use helper::{Owner, Sessions};
pub use interface::Interface;
use serde::Deserialize;
pub use session::{CLOSE, OPEN};
use std::{
    path::{Component, Path, PathBuf},
    sync::{Arc, OnceLock},
    time::Instant,
};
use wit_schema::{Direction, Limits, Schema};

type Error = Box<dyn std::error::Error>;
pub type Result<T> = std::result::Result<T, Error>;

/// The tasks of one program that may call at the same time.
pub const MAX_CALLS: usize = 32;

/// The caller's request to stop a call.
pub trait Cancel {
    /// When the caller asked for it. The time that a helper has left to stop
    /// begins then, and not when a thread of this crate sees the request.
    fn cancelled(&self) -> Option<Instant>;

    /// The same for the task that opened a session, after the call that opened
    /// it. `None` means that nothing can cancel the task.
    fn watch(&self) -> Option<Watch> {
        None
    }
}

/// Asks again and again, from another thread.
pub type Watch = Box<dyn Fn() -> Option<Instant> + Send + Sync>;

impl Cancel for OnceLock<Instant> {
    fn cancelled(&self) -> Option<Instant> {
        self.get().copied()
    }
}

/// One entry of `wit_modules` in the policy.
#[derive(Deserialize)]
#[serde(try_from = "Entry")]
pub struct Grant {
    interface: PathBuf,
    module: PathBuf,
    exports: Vec<String>,
    engine: Engine,
    limits: wire::Limits,
    /// For each call.
    fuel: u64,
}

/// ADR 0364 section 7. Neither engine is a fallback for the other.
enum Engine {
    Wasmi,
    Wasmtime {
        helper: Option<PathBuf>,
        /// Both are 0 without an entry in the policy. A session needs both.
        max_sessions: usize,
        max_resources: u32,
    },
}

/// The policy as written.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    interface: PathBuf,
    module: PathBuf,
    exports: Vec<String>,
    #[serde(default)]
    engine: EngineName,
    helper: Option<PathBuf>,
    fuel: Option<u64>,
    memory_limit: Option<u64>,
    transfer_limit: Option<u64>,
    module_limit: Option<u64>,
    max_sessions: Option<u64>,
    max_resources: Option<u64>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum EngineName {
    #[default]
    Wasmi,
    Wasmtime,
}

/// The Wasmi path has accepted this since before the other engine.
const WASMI_MODULE: usize = 4 << 20;
/// Every session has a process.
const MAX_SESSIONS: u64 = 32;

impl TryFrom<Entry> for Grant {
    type Error = String;
    fn try_from(e: Entry) -> std::result::Result<Self, String> {
        let within = |name: &str, value: Option<u64>, default: u64, max: u64| {
            let value = value.unwrap_or(default);
            if !(1..=max).contains(&value) {
                return Err(format!("expected '{name}' of a WIT module in 1..={max}"));
            }
            Ok(value)
        };
        let bytes = |name, value, default: usize, max: usize| {
            within(name, value, default as u64, max as u64).map(|n| n as usize)
        };
        let (default, max) = (wire::Limits::DEFAULT, wire::Limits::MAX);
        let module = match e.engine {
            EngineName::Wasmi => WASMI_MODULE,
            EngineName::Wasmtime => default.module,
        };
        let limits = wire::Limits {
            memory: bytes("memory_limit", e.memory_limit, default.memory, max.memory)?,
            transfer: bytes(
                "transfer_limit",
                e.transfer_limit,
                default.transfer,
                max.transfer,
            )?,
            module: bytes("module_limit", e.module_limit, module, max.module)?,
        };
        let fuel = within("fuel", e.fuel, wire::FUEL, wire::MAX_FUEL)?;
        let engine = match e.engine {
            EngineName::Wasmi if e.helper.is_some() => {
                return Err("'helper' of a WIT module needs \"engine\": \"wasmtime\"".into());
            }
            EngineName::Wasmi if e.max_sessions.is_some() || e.max_resources.is_some() => {
                return Err("'max_sessions' and 'max_resources' of a WIT module need \"engine\": \"wasmtime\"".into());
            }
            EngineName::Wasmi => Engine::Wasmi,
            EngineName::Wasmtime => {
                if e.helper.as_ref().is_some_and(|p| !p.is_absolute()) {
                    return Err("'helper' of a WIT module must be an absolute path".into());
                }
                // The policy has to name the program itself. A symbolic link
                // is followed, because whoever wrote the policy chose it.
                if e.helper
                    .as_ref()
                    .is_some_and(|p| p.components().any(|c| c == Component::ParentDir))
                {
                    return Err("'helper' of a WIT module must not contain '..'".into());
                }
                let count = |name: &str, value: Option<u64>, max: u64| match value.unwrap_or(0) {
                    n if n <= max => Ok(n),
                    _ => Err(format!("expected '{name}' of a WIT module in 0..={max}")),
                };
                Engine::Wasmtime {
                    helper: e.helper,
                    max_sessions: count("max_sessions", e.max_sessions, MAX_SESSIONS)? as usize,
                    max_resources: count(
                        "max_resources",
                        e.max_resources,
                        wire::MAX_RESOURCES as u64,
                    )? as u32,
                }
            }
        };
        Ok(Self {
            interface: e.interface,
            module: e.module,
            exports: e.exports,
            engine,
            limits,
            fuel,
        })
    }
}

/// The types of one world, from its files.
struct Contract {
    schema: Arc<Schema>,
    interface: Interface,
}

impl Contract {
    /// The names are literal here, versions included. Wasmtime by itself would
    /// accept a compatible version (ADR 0365).
    fn conform(&self, component: &Schema, name: &str) -> Result<()> {
        let row = self
            .schema
            .functions
            .iter()
            .find(|row| row.key.direction == Direction::Export && row.key.canonical() == name)
            .ok_or("missing WIT export")?;
        self.schema
            .conform_function(component, &row.key)
            .map_err(|e| format!("WIT component signature mismatch: {e}"))?;
        Ok(())
    }
}

fn check_types(f: &interface::Function, params: &[Type], result: Option<&Type>) -> Result<()> {
    let matches = f.params.len() == params.len()
        && f.params.iter().zip(params).all(|(p, t)| p.ty.matches(t))
        && match (&f.output, result) {
            (Some(ty), Some(t)) => ty.matches(t),
            (None, None) => true,
            _ => false,
        };
    if matches {
        Ok(())
    } else {
        Err(data::mismatch())
    }
}

impl Grant {
    pub fn resolve(&mut self, base: &Path) {
        self.interface = base.join(&self.interface);
        self.module = base.join(&self.module);
    }

    /// The caller may leave out what follows this many bytes of arguments.
    pub fn raw_bytes(&self) -> usize {
        data::raw_bytes(self.limits.transfer)
    }

    /// The result as the bytes of data.rs, or nothing for `Wit.call_unit`.
    pub fn call(
        &self,
        control: &dyn Cancel,
        sessions: &Sessions,
        deadline: Instant,
        call: &Call<'_>,
    ) -> Result<Vec<u8>> {
        match call.function {
            OPEN => return self.open(control, sessions, deadline, call),
            CLOSE => {
                let ([ty], None) = (call.params, call.result) else {
                    return Err(data::mismatch());
                };
                let handle = data::session(ty, call.args).ok_or_else(data::mismatch)?;
                let world = Some(call.world);
                sessions.table.close(control, deadline, world, handle)?;
                return Ok(Vec::new());
            }
            _ => {}
        }
        // Whoever owns a resource can always drop it.
        let function = call.function.rsplit('#').next().unwrap_or(call.function);
        if !function.starts_with(wire::DROP) && !self.exports.iter().any(|f| f == call.function) {
            return Err(denied(call.result.is_some()).into());
        }
        // A session comes before the arguments of the function.
        let session = call
            .params
            .first()
            .and_then(|ty| data::session(ty, call.args));
        let live = session.map(|handle| -> Result<_> {
            let live = sessions.table.find(handle)?;
            live.belongs(Some(call.world))?;
            Ok((handle, live))
        });
        let contract = match &live {
            Some(Ok((_, live))) => live.contract.clone(),
            _ => self.contract(control, deadline, call.world)?,
        };
        let f = contract
            .interface
            .function(call.function)
            .ok_or("missing WIT export")?;
        if let Some(live) = live
            && call.params.len() == f.params.len() + 1
        {
            let (handle, live) = live?;
            check_types(f, &call.params[1..], call.result)?;
            if !function.starts_with(wire::DROP) {
                contract.conform(&live.component, &f.name)?;
            }
            let rest = Call {
                params: &call.params[1..],
                args: &call.args[data::SESSION_BYTES..],
                ..*call
            };
            let limit = self.limits.transfer;
            let input = data::encode(f, &rest, Some(handle), limit)?;
            let output =
                sessions
                    .table
                    .enter(control, deadline, (handle, &live), &f.name, &input)?;
            return data::decode(f, call.result, &output, Some(handle), limit);
        }
        if f.uses_resources() {
            return Err(format!("WIT function '{}' needs a session", f.name).into());
        }
        check_types(f, call.params, call.result)?;
        let limits = self.limits;
        let Engine::Wasmtime { helper, .. } = &self.engine else {
            let bytes = read(&self.module, limits.module)?;
            let bounds = runtime::Bounds {
                control,
                deadline,
                limits,
                fuel: self.fuel,
            };
            return runtime::run(&bounds, &bytes, &contract.interface, f, call);
        };
        let input = data::encode(f, call, None, limits.transfer)?;
        let (path, name, types_of) = (self.module.clone(), f.name.clone(), sessions.types());
        let checked = contract.clone();
        let bytes = helper::within(control, deadline, move || {
            let bytes = read(&path, limits.module)?;
            checked.conform(&*types_of.get(&bytes)?, &name)?;
            Ok(bytes)
        })?;
        let output = sessions.call(
            control,
            deadline,
            &helper::Request {
                helper: helper.as_deref(),
                component: &bytes,
                exports: &self.exports,
                export: &f.name,
                args: &input,
                limits,
                fuel: self.fuel,
            },
        )?;
        data::decode(f, call.result, &output, None, limits.transfer)
    }

    /// The policy key is a canonical world ID, so it also selects the world.
    /// Only the command line accepts a short name.
    fn contract(
        &self,
        control: &dyn Cancel,
        deadline: Instant,
        world: &str,
    ) -> Result<Arc<Contract>> {
        let (path, world) = (self.interface.clone(), world.to_owned());
        let load = move || {
            let schema = Schema::load_exact(&path, &world, &Limits::CALL)?;
            let interface = Interface::new(&schema)?;
            let schema = Arc::new(schema);
            Ok(Arc::new(Contract { schema, interface }))
        };
        match &self.engine {
            Engine::Wasmi => load(),
            Engine::Wasmtime { .. } => helper::within(control, deadline, load),
        }
    }

    fn open(
        &self,
        control: &dyn Cancel,
        sessions: &Sessions,
        deadline: Instant,
        call: &Call<'_>,
    ) -> Result<Vec<u8>> {
        let Engine::Wasmtime {
            helper,
            max_sessions: max_sessions @ 1..,
            max_resources: max_resources @ 1..,
        } = &self.engine
        else {
            return Err("permission denied: Wit.call session".into());
        };
        let ([], Some(true)) = (call.params, call.result.map(data::is_session)) else {
            return Err(data::mismatch());
        };
        let contract = self.contract(control, deadline, call.world)?;
        let (path, types_of, limits) = (self.module.clone(), sessions.types(), self.limits);
        let (bytes, component) = helper::within(control, deadline, move || {
            let bytes = read(&path, limits.module)?;
            let types = types_of.get(&bytes)?;
            Ok((bytes, types))
        })?;
        let opening = session::Opening {
            world: call.world,
            contract,
            component,
            fuel: self.fuel,
            max_sessions: *max_sessions,
        };
        let start = helper::Start {
            helper: helper.as_deref(),
            component: &bytes,
            exports: &self.exports,
            limits,
            fuel: self.fuel,
            max_resources: *max_resources,
        };
        let handle = sessions.table.open(control, deadline, opening, || {
            sessions.open(control, deadline, &start)
        })?;
        Ok(handle.to_le_bytes().into())
    }
}

/// `result` is `None` for `Wit.call_unit`.
#[derive(Clone, Copy)]
pub struct Call<'a> {
    pub world: &'a str,
    pub function: &'a str,
    pub params: &'a [Type],
    pub result: Option<&'a Type>,
    /// At least the first [`Grant::raw_bytes`] of all arguments.
    pub args: &'a [u8],
}

/// The refusal of a call without a grant.
pub fn denied(returns: bool) -> &'static str {
    if returns {
        "permission denied: Wit.call"
    } else {
        "permission denied: Wit.call_unit"
    }
}

fn read(path: &Path, max: usize) -> Result<Vec<u8>> {
    use std::io::Read;
    let file = wit_schema::open_regular(path)?.ok_or("expected a regular WIT file")?;
    let mut data = Vec::new();
    file.take(max as u64 + 1).read_to_end(&mut data)?;
    if data.len() > max {
        return Err(wire::module_too_large(max).into());
    }
    Ok(data)
}
