//! Transfer is structural and sealed. Check the supplied arguments of every
//! nominal application (including recursive ones), but visit each definition
//! only once. This terminates even for Nest[T] containing Nest[Array[T]].
use super::*;

pub(super) const MARKERS: [&str; 2] = ["Send", "Sync"];
/// Built-in traits implemented only by host stream handles (ADR 0082).
pub(super) const STREAMS: [&str; 2] = ["Reader", "Writer"];

impl Globals<'_> {
    pub(super) fn intrinsic(&self, name: &str) -> bool {
        self.traits.get(name).is_some_and(|t| t.intrinsic)
    }

    /// The built-in `Reader` or `Writer`, unless a source trait shadows it.
    pub(crate) fn stream_bound(&self, name: &str) -> bool {
        STREAMS.contains(&name) && self.intrinsic(name)
    }

    pub(super) fn stream(&self, ty: &Ty, required: &str, bounds: &[(Name, Name)]) -> bool {
        match ty {
            Ty::Resource(handle) => {
                crate::check::streams::handle_effect(handle, required).is_some()
            }
            Ty::Param(p) => bounds
                .iter()
                .any(|(param, bound)| param.text == *p && bound.text == required),
            _ => false,
        }
    }

    pub(crate) fn transfer(&self, ty: &Ty, required: &str, bounds: &[(Name, Name)]) -> bool {
        self.transfer_with(ty, required, bounds, false)
    }

    pub(crate) fn transfer_task(&self, ty: &Ty, required: &str, bounds: &[(Name, Name)]) -> bool {
        self.transfer_with(ty, required, bounds, true)
    }

    fn transfer_with(
        &self,
        ty: &Ty,
        required: &str,
        bounds: &[(Name, Name)],
        allow_async_callback: bool,
    ) -> bool {
        let mut definitions = HashSet::new();
        // In a field template the formal parameters are covered by the
        // arguments checked at the application site. In the caller they
        // instead require an explicit bound, even for a parameter named T.
        let mut pending = vec![(ty, false, required)];
        while let Some((current, template, required)) = pending.pop() {
            match current {
                // An async callback is a named function, which captures
                // nothing, or an async closure, whose captures are checked
                // to be transferable where it is written (ADR 0199). Either
                // may be handed to a task (for example a server's handler),
                // but closures cannot be stored in Mutex/Channel/Cell (#316).
                Ty::Function(_, _, row) if allow_async_callback && row.async_callback => {}
                // A view (ADR 0252) borrows its base; a task takes an owned
                // copy (`to_array()`, `to_string()`).
                Ty::Var(_)
                | Ty::Deque(_)
                | Ty::BinaryHeap(_)
                | Ty::Projection(..)
                | Ty::Iterator(_)
                | Ty::Slice(_)
                | Ty::StrView
                | Ty::Function(..) => {
                    return false;
                }
                Ty::Param(p) if !template => {
                    if !self.intrinsic(required)
                        || !bounds
                            .iter()
                            .any(|(param, bound)| param.text == *p && bound.text == required)
                    {
                        return false;
                    }
                }
                Ty::Named(name, args) => {
                    if required == "Sync" && self.affine.contains(name) {
                        return false;
                    }
                    pending.extend(args.iter().map(|t| (t, template, required)));
                    if name != TUPLE && definitions.insert((name, required)) {
                        if let Some(fields) = self.records.get(name) {
                            pending.extend(fields.values().map(|t| (t, true, required)));
                        } else if let Some(tags) = self.enums.get(name) {
                            for tag in tags {
                                pending.extend(
                                    self.variants[tag].1.iter().map(|t| (t, true, required)),
                                );
                            }
                        } else {
                            return false;
                        }
                    }
                }
                Ty::Map(k, v) | Ty::EnumMap(k, v) | Ty::Result(k, v) => pending.extend([
                    (k.as_ref(), template, required),
                    (v.as_ref(), template, required),
                ]),
                // A struct of arrays is its columns, each an Array (ADR 0109).
                Ty::Option(t)
                | Ty::Set(t)
                | Ty::EnumSet(t)
                | Ty::Array(t)
                | Ty::Sized(t, _)
                | Ty::Soa(t) => pending.push((t, template, required)),
                // Workers only share the synchronized handle. Its contents
                // cross the lock by value, so even for Sync require only Send.
                // A cell is unsynchronized shared state (ADR 0148): it
                // stays with the task that created it.
                Ty::Shared("Cell", _) => return false,
                Ty::Shared(_, t) => pending.push((t, template, "Send")),
                // Each permitted resource has its own synchronization. Other
                // host handles stay local until audited for cross-thread use.
                Ty::Resource(
                    "Semaphore" | "Mutex" | "TcpStream" | "TcpChunks" | "FileLines" | "CsvRecords"
                    | "AiStream" | "HttpClient" | "HttpServer" | "HttpExchange" | "WebSocket"
                    | "WebSocketMessages" | "FileReader" | "FileWriter" | "Stdin" | "Stdout"
                    | "Stderr" | "ByteBuffer" | "UdpSocket",
                ) => {}
                Ty::Resource(_) => return false,
                // The concrete value is hidden. It was checked for each marker
                // the trait object promises when it entered it (ADR 0080).
                Ty::Dyn(_, markers) => {
                    let promised = match required {
                        "Send" => markers.send,
                        "Sync" => markers.sync,
                        _ => false,
                    };
                    if !promised {
                        return false;
                    }
                }
                Ty::Param(_)
                | Ty::Unit
                | Ty::Never
                | Ty::Bool
                | Ty::String
                | Ty::Char
                | Ty::Int
                | Ty::Fixed(_)
                | Ty::F64
                | Ty::Narrow(_)
                | Ty::Numeric(_)
                | Ty::Shape(..)
                | Ty::ConstParam(_)
                | Ty::Nat(_) => {}
            }
        }
        true
    }
}
