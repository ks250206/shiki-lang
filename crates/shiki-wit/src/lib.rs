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
pub mod spawning;
mod wire;
pub mod wit_schema;

pub use data::{RAW_BYTES, Type};
pub use helper::Sessions;
pub use interface::Interface;
use serde::Deserialize;
pub use shiki_syntax::Width;
use std::{
    path::{Component, Path, PathBuf},
    sync::OnceLock,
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
}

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
}

/// ADR 0364 section 7. Neither engine is a fallback for the other.
enum Engine {
    Wasmi,
    Wasmtime { helper: Option<PathBuf>, fuel: u64 },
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
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum EngineName {
    #[default]
    Wasmi,
    Wasmtime,
}

const MAX_FUEL: u64 = 100_000_000_000;

impl TryFrom<Entry> for Grant {
    type Error = String;
    fn try_from(e: Entry) -> std::result::Result<Self, String> {
        let engine = match e.engine {
            EngineName::Wasmi if e.helper.is_some() || e.fuel.is_some() => {
                return Err(
                    "'helper' and 'fuel' of a WIT module need \"engine\": \"wasmtime\"".into(),
                );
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
                let fuel = e.fuel.unwrap_or(wire::FUEL);
                if !(1..=MAX_FUEL).contains(&fuel) {
                    return Err(format!("expected 'fuel' of a WIT module in 1..={MAX_FUEL}"));
                }
                Engine::Wasmtime {
                    helper: e.helper,
                    fuel,
                }
            }
        };
        Ok(Self {
            interface: e.interface,
            module: e.module,
            exports: e.exports,
            engine,
        })
    }
}

impl Grant {
    pub fn resolve(&mut self, base: &Path) {
        self.interface = base.join(&self.interface);
        self.module = base.join(&self.module);
    }

    /// The result as the bytes of data.rs, or nothing for `Wit.call_unit`.
    pub fn call(
        &self,
        control: &dyn Cancel,
        sessions: &Sessions,
        deadline: Instant,
        call: &Call<'_>,
    ) -> Result<Vec<u8>> {
        if !self.exports.iter().any(|f| f == call.function) {
            return Err(denied(call.result.is_some()).into());
        }
        // The policy key is a canonical world ID, so it also selects the
        // world. Only the command line accepts a short name.
        let (path, world) = (self.interface.clone(), call.world.to_owned());
        let load = move || {
            let schema = Schema::load_exact(&path, &world, &Limits::CALL)?;
            let interface = Interface::new(&schema)?;
            Ok((schema, interface))
        };
        let (schema_of_wit, interface) = match &self.engine {
            Engine::Wasmi => load()?,
            Engine::Wasmtime { .. } => helper::within(control, deadline, load)?,
        };
        let f = interface
            .functions
            .iter()
            .find(|f| f.name == call.function)
            .ok_or("missing WIT export")?;
        if f.params.len() != call.params.len()
            || !f
                .params
                .iter()
                .zip(call.params)
                .all(|(p, t)| p.ty.matches(t))
            || match (&f.output, call.result) {
                (Some(ty), Some(t)) => !ty.matches(t),
                (None, None) => false,
                _ => true,
            }
        {
            return Err("WIT type mismatch".into());
        }
        let Engine::Wasmtime { helper, fuel } = &self.engine else {
            let bytes = read(&self.module, 4 * 1024 * 1024)?;
            return runtime::run(control, &bytes, &interface, f, call);
        };
        let input = data::encode(f, call)?;
        let (path, name, types_of) = (self.module.clone(), f.name.clone(), sessions.types());
        let bytes = helper::within(control, deadline, move || {
            let bytes = read(&path, wire::MODULE_BYTES)?;
            // The names are literal here, versions included. Wasmtime by
            // itself would accept a compatible version (ADR 0365).
            let row = schema_of_wit
                .functions
                .iter()
                .find(|row| row.key.direction == Direction::Export && row.key.canonical() == name)
                .ok_or("missing WIT export")?;
            schema_of_wit
                .conform_function(&*types_of.get(&bytes)?, &row.key)
                .map_err(|e| format!("WIT component signature mismatch: {e}"))?;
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
                fuel: *fuel,
            },
        )?;
        data::decode(f, call.result, &output)
    }
}

/// `result` is `None` for `Wit.call_unit`.
pub struct Call<'a> {
    pub world: &'a str,
    pub function: &'a str,
    pub params: &'a [Type],
    pub result: Option<&'a Type>,
    /// At least the first [`RAW_BYTES`] of all arguments.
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
        return Err("WIT file too large".into());
    }
    Ok(data)
}
