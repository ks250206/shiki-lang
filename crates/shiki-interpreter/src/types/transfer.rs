//! Transfer is structural and sealed. Check the supplied arguments of every
//! nominal application (including recursive ones), but visit each definition
//! only once. This terminates even for Nest[T] containing Nest[Array[T]].
use super::*;

pub(super) const MARKERS: [&str; 2] = ["Send", "Sync"];

impl Globals<'_> {
    pub(super) fn intrinsic(&self, name: &str) -> bool {
        self.traits.get(name).is_some_and(|t| t.intrinsic)
    }

    pub(crate) fn transfer(&self, ty: &Ty, required: &str, bounds: &[(Name, Name)]) -> bool {
        let mut definitions = HashSet::new();
        // In a field template the formal parameters are covered by the
        // arguments checked at the application site. In the caller they
        // instead require an explicit bound, even for a parameter named T.
        let mut pending = vec![(ty, false)];
        while let Some((current, template)) = pending.pop() {
            match current {
                Ty::Var(_) | Ty::Projection(..) | Ty::Iterator(_) | Ty::Function(..) => {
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
                    pending.extend(args.iter().map(|t| (t, template)));
                    if name != TUPLE && definitions.insert(name) {
                        if let Some(fields) = self.records.get(name) {
                            pending.extend(fields.values().map(|t| (t, true)));
                        } else if let Some(tags) = self.enums.get(name) {
                            for tag in tags {
                                pending.extend(self.variants[tag].1.iter().map(|t| (t, true)));
                            }
                        } else {
                            return false;
                        }
                    }
                }
                Ty::Map(k, v) | Ty::Result(k, v) => {
                    pending.extend([(k.as_ref(), template), (v.as_ref(), template)])
                }
                Ty::Option(t) | Ty::Set(t) | Ty::Array(t) => pending.push((t, template)),
                // Each permitted resource has its own synchronization. Other
                // host handles stay local until audited for cross-thread use.
                Ty::Resource(
                    "Channel" | "Atomic" | "Semaphore" | "Mutex" | "TcpStream" | "TcpChunks"
                    | "AiStream" | "HttpClient" | "HttpServer" | "HttpExchange" | "WebSocket"
                    | "WebSocketMessages",
                ) => {}
                Ty::Resource(_) => return false,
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
