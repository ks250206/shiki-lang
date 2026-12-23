//! Typed WIT imports for the native interpreter.
mod component;
mod decode;
mod helper;
mod interface;
mod runtime;
mod value;
mod wire;
use super::{Control, LIMIT, Result, Shape, Value, text};
use crate::wit_schema::{Direction, Limits, Schema};
pub(super) use helper::Sessions;
use interface::Interface;
use serde::Deserialize;
use std::{
    path::{Component, Path, PathBuf},
    time::Instant,
};

#[derive(Deserialize)]
#[serde(try_from = "Entry")]
pub(super) struct Grant {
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
    pub(super) fn resolve(&mut self, base: &Path) {
        self.interface = base.join(&self.interface);
        self.module = base.join(&self.module);
    }
    pub(super) fn call(
        &self,
        ctrl: &Control,
        sessions: &Sessions,
        deadline: Instant,
        op: &str,
        args: &[Value],
        schema: Option<&Shape>,
    ) -> Result<Value> {
        if !self.exports.iter().any(|f| f == text(&args[1])) {
            return Err(format!("permission denied: {op}").into());
        }
        // The policy key is a canonical world ID, so it also selects the
        // world. Only the command line accepts a short name.
        let (path, world) = (self.interface.clone(), text(&args[0]).to_owned());
        let load = move || {
            let schema = Schema::load_exact(&path, &world, &Limits::CALL)?;
            let interface = Interface::new(&schema)?;
            Ok((schema, interface))
        };
        let (schema_of_wit, interface) = match &self.engine {
            Engine::Wasmi => load()?,
            Engine::Wasmtime { .. } => helper::within(ctrl, deadline, load)?,
        };
        let f = interface
            .functions
            .iter()
            .find(|f| f.name == text(&args[1]))
            .ok_or("missing WIT export")?;
        let Some(Shape::Tuple(types)) = schema else {
            return Err("missing WIT call schema".into());
        };
        let n = f.params.len();
        if n != args.len() - 2
            || f.output.is_some() != (op == "Wit.call")
            || types.len() != n + usize::from(f.output.is_some())
            || !f.params.iter().zip(types).all(|(p, t)| p.ty.matches(t))
            || f.output.as_ref().is_some_and(|t| !t.matches(&types[n]))
        {
            return Err("WIT type mismatch".into());
        }
        let Engine::Wasmtime { helper, fuel } = &self.engine else {
            let bytes = read(&self.module, 4 * 1024 * 1024)?;
            return runtime::run(ctrl, &bytes, f, &args[2..], types.get(n));
        };
        let input = value::encode(f, &args[2..])?;
        let (path, name, types_of) = (self.module.clone(), f.name.clone(), sessions.types());
        let bytes = helper::within(ctrl, deadline, move || {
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
            ctrl,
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
        value::decode(f, types.get(n), &output)
    }
}

fn read(path: &Path, max: usize) -> Result<Vec<u8>> {
    use std::io::Read;
    let file = crate::wit_schema::open_regular(path)?.ok_or("expected a regular WIT file")?;
    let mut data = Vec::new();
    file.take(max as u64 + 1).read_to_end(&mut data)?;
    if data.len() > max {
        return Err("WIT file too large".into());
    }
    Ok(data)
}

/// Generate and type-check a Shiki module for one import-free WIT world.
pub fn wit_bindings(source: &str) -> std::result::Result<String, String> {
    generate(Interface::parse(source))
}

/// The same for a file or a directory with `deps`, and a selected world.
pub fn wit_bindings_from(path: &Path, world: Option<&str>) -> std::result::Result<String, String> {
    generate(
        Schema::load(path, world, &Limits::CALL)
            .map_err(Into::into)
            .and_then(|schema| Interface::new(&schema)),
    )
}

fn generate(world: Result<Interface>) -> std::result::Result<String, String> {
    let generated = world.and_then(|w| w.source()).map_err(|e| e.to_string())?;
    shiki_syntax::parse(&generated)
        .and_then(|p| crate::check(&p).map(|_| ()))
        .map_err(|e| format!("cannot represent WIT declaration in Shiki: {}", e.message))?;
    Ok(generated)
}
