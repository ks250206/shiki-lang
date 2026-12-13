//! Built-in `Reader` and `Writer` (ADR 0082). Only host stream handles
//! implement them. An `Io` operation needs the effect of its handle's type;
//! through a generic parameter that effect moves to the instantiating caller.
use super::*;

/// The effect every operation on `handle` requires, when the handle is a
/// `kind` stream: "Reader", "Writer" or "Stream" (either). `Some(None)` means
/// no host effect beyond `Async`.
pub(crate) fn handle_effect(handle: &str, kind: &str) -> Option<Option<&'static str>> {
    let (reader, writer, effect) = match handle {
        "FileReader" => (true, false, Some("FileSystem")),
        "FileWriter" => (false, true, Some("FileSystem")),
        "TcpStream" => (true, true, Some("Network")),
        "Stdin" => (true, false, Some("Console")),
        "Stdout" | "Stderr" => (false, true, Some("Console")),
        "ByteBuffer" => (true, true, None),
        _ => return None,
    };
    let fits = match kind {
        "Reader" => reader,
        "Writer" => writer,
        _ => reader || writer,
    };
    fits.then_some(effect)
}

fn missing(handle: &str, effect: &str, span: Span) -> Diagnostic {
    Diagnostic::new(
        "SHK-E001",
        span,
        format!("{handle} stream operations require the {effect} effect"),
    )
}

/// A concrete handle chosen for a `Reader` / `Writer` type parameter.
pub(super) fn require_effect(ty: &Ty, bound: &str, row: &EffectRow, span: Span) -> Fallible<()> {
    if let Ty::Resource(handle) = ty
        && let Some(Some(effect)) = handle_effect(handle, bound)
        && !row.labels.contains(effect)
    {
        return Err(missing(handle, effect, span));
    }
    Ok(())
}

/// The handle argument of an `Io` operation, after inference. `row` is the
/// effect row active at the operation.
pub(super) fn check_handle(
    globals: &Globals<'_>,
    ty: &Ty,
    kind: &str,
    bounds: &[(Name, Name)],
    row: &EffectRow,
    span: Span,
) -> Fallible<()> {
    let accepted = match ty {
        Ty::Resource(handle) => match handle_effect(handle, kind) {
            Some(Some(effect)) if !row.labels.contains(effect) => {
                return Err(missing(handle, effect, span));
            }
            Some(_) => true,
            None => false,
        },
        // The bound must name the built-in trait, not a source trait that
        // shadows it.
        Ty::Param(p) => bounds.iter().any(|(param, bound)| {
            param.text == *p
                && globals.stream_bound(&bound.text)
                && (kind == "Stream" || bound.text == kind)
        }),
        _ => false,
    };
    if accepted {
        return Ok(());
    }
    let expected = match kind {
        "Stream" => "Reader or Writer",
        other => other,
    };
    Err(Diagnostic::new(
        "SHK-T007",
        span,
        format!("{ty} does not implement {expected}"),
    ))
}

impl Checker<'_> {
    /// The effects available here: none inside a contract.
    fn active_row(&self) -> EffectRow {
        if self.contract {
            EffectRow::default()
        } else {
            self.effects.clone()
        }
    }

    /// A fresh handle type, checked against `kind` once the body is inferred.
    pub(super) fn stream_arg(&mut self, n: &Name, kind: &'static str) -> Ty {
        let handle = self.inf.fresh();
        let row = self.active_row();
        self.streams.push((handle.clone(), kind, n.span, row));
        handle
    }

    /// Record the `Reader` / `Writer` obligations a direct generic call
    /// added from `start`, with the effects available at the call.
    pub(super) fn stream_obligations(&mut self, start: usize) {
        let row = self.active_row();
        for (ty, bound, span) in &self.inf.obligations[start..] {
            if self.globals.stream_bound(bound) {
                self.stream_calls
                    .push((ty.clone(), bound.clone(), *span, row.clone()));
            }
        }
    }

    /// A generic function whose effects depend on a `Reader` / `Writer`
    /// type argument cannot be a value: the value's effect row could not
    /// name the handle's effect.
    pub(super) fn reject_stream_value(&self, function: &Function, span: Span) -> Fallible<()> {
        if function
            .bounds
            .iter()
            .any(|(_, bound)| self.globals.stream_bound(&bound.text))
        {
            return Err(Diagnostic::new(
                "SHK-E001",
                span,
                "generic Reader and Writer functions require direct calls; wrap one in a function that names the handle type and its effect",
            ));
        }
        Ok(())
    }

    /// `Io.write(w, data)` and `Udp.send_to(s, address, data)` accept UTF-8
    /// text or bytes, like `Tcp.send`.
    pub(super) fn text_or_bytes(&mut self, data: &Expr) -> Fallible<()> {
        let ty = self.expr(data)?;
        if self.inf.resolve(&ty) != Ty::String {
            self.inf
                .unify(&Ty::Array(Box::new(Ty::Int)), &ty, data.span)?;
        }
        Ok(())
    }
}
