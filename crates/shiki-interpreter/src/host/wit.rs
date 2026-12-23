//! Typed WIT imports for the native interpreter.
mod component;
mod interface;
mod runtime;
use super::{Control, LIMIT, Result, Shape, Value, text};
use crate::wit_schema::{Limits, Schema};
use interface::Interface;
use serde::Deserialize;
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Grant {
    interface: PathBuf,
    module: PathBuf,
    exports: Vec<String>,
}

impl Grant {
    pub(super) fn resolve(&mut self, base: &Path) {
        self.interface = base.join(&self.interface);
        self.module = base.join(&self.module);
    }
    pub(super) fn call(
        &self,
        ctrl: &Control,
        op: &str,
        args: &[Value],
        schema: Option<&Shape>,
    ) -> Result<Value> {
        if !self.exports.iter().any(|f| f == text(&args[1])) {
            return Err(format!("permission denied: {op}").into());
        }
        // The policy key is a canonical world ID, so it also selects the
        // world. Only the command line accepts a short name.
        let interface = Interface::new(&Schema::load_exact(
            &self.interface,
            text(&args[0]),
            &Limits::CALL,
        )?)?;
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
        let bytes = read(&self.module, 4 * 1024 * 1024)?;
        runtime::run(ctrl, &bytes, &interface, f, &args[2..], types.get(n))
    }
}

fn read(path: &Path, max: usize) -> Result<Vec<u8>> {
    use std::io::Read;
    let file = std::fs::File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err("expected a regular WIT file".into());
    }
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
