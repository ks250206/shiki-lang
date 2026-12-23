//! Typed WIT imports for the native interpreter. `shiki-wit` makes the calls,
//! for native programs as well.
mod value;
use super::{Control, Result, Shape, Value, text};
use shiki_wit::{
    Call, Cancel, Interface,
    wit_schema::{Limits, Schema},
};
pub(super) use shiki_wit::{Grant, Sessions};
use std::{path::Path, time::Instant};

impl Cancel for Control {
    fn cancelled(&self) -> Option<Instant> {
        self.cancelled_at()
    }

    fn watch(&self) -> Option<shiki_wit::Watch> {
        Self::watch(self)
    }
}

pub(super) fn call(
    grant: &Grant,
    ctrl: &Control,
    sessions: &Sessions,
    deadline: Instant,
    op: &str,
    args: &[Value],
    schema: Option<&Shape>,
) -> Result<Value> {
    let Some(Shape::Tuple(shapes)) = schema else {
        return Err("missing WIT call schema".into());
    };
    let (params, output) = if op == "Wit.call" {
        let (output, params) = shapes.split_last().ok_or("missing WIT call schema")?;
        (params, Some(output))
    } else {
        (&shapes[..], None)
    };
    let types: Vec<_> = params.iter().map(value::describe).collect();
    let result = output.map(value::describe);
    let bytes = grant.call(
        ctrl,
        sessions,
        deadline,
        &Call {
            world: text(&args[0]),
            function: text(&args[1]),
            params: &types,
            result: result.as_ref(),
            args: &value::encode(params, &args[2..], grant.raw_bytes())?,
        },
    )?;
    value::decode(output, &bytes)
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

/// `shiki-wit` cannot use the list of the interpreter.
#[test]
fn both_crates_know_the_same_prelude() {
    assert_eq!(
        shiki_wit::wit_schema::PRELUDE_TYPES,
        crate::types::PRELUDE_TYPES
    );
}
