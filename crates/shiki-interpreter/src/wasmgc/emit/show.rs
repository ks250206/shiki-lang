//! Generate one printer per reachable type. Reserve its index before
//! descending into fields so recursive values call the same printer.
use super::*;
fn text(out: &mut Vec<Instruction<'static>>, s: &str) {
    for b in s.bytes() {
        out.extend([I32Const(0), I32Const(3), I64Const(b.into()), Call(PRINT)])
    }
}
impl Body<'_> {
    /// A prelude collection (ADR 0288) with its printed name, or a
    /// quantity record (`"Quantity"`).
    pub(super) fn collection(&self, a: ir::AdtId) -> Option<(&'static str, &'static str)> {
        let name = &self.p.adts[a.0].item.name;
        if name.starts_with(ir::QUANTITY) || name.starts_with(ir::QUANTITY_F32) {
            return Some(("Quantity", ""));
        }
        Some(match name.strip_prefix(&ir::prelude::name(""))? {
            "Map" => ("Map", "Map"),
            "Set" => ("Set", "Set"),
            "Deque" => ("Deque", "Deque"),
            "Heap" => ("Heap", "BinaryHeap"),
            "Iter" => ("Iter", ""),
            _ => return None,
        })
    }

    /// The types of the values directly inside a value of `t`.
    fn contained(&self, t: &IrTy) -> Vec<IrTy> {
        match t {
            IrTy::Array(e) | IrTy::Slice(e) => vec![(**e).clone()],
            IrTy::Adt(id, args) => match &self.p.adts[id.0].shape {
                ir::Shape::Record(fs) => fs.iter().map(|f| ir::subst(&f.ty, args)).collect(),
                ir::Shape::Enum(vs) => vs
                    .iter()
                    .flat_map(|(_, fs)| fs)
                    .map(|f| ir::subst(&f.ty, args))
                    .collect(),
            },
            _ => vec![],
        }
    }

    /// Whether values of `t` can nest as deep as the value limit.
    fn is_cyclic(&self, t: &IrTy) -> bool {
        let mut seen = std::collections::BTreeSet::new();
        let mut todo = vec![t.clone()];
        while let Some(at) = todo.pop() {
            for part in self.contained(&at) {
                if &part == t {
                    return true;
                }
                if seen.insert(part.clone()) {
                    todo.push(part);
                }
            }
        }
        false
    }

    /// Whether a value of `t` is recursive or contains one, for example
    /// `Array[List]`. `path` holds the types around `t`, and `known` the types
    /// that are bounded.
    fn reaches_cycle(
        &self,
        t: &IrTy,
        path: &mut Vec<IrTy>,
        known: &mut std::collections::BTreeSet<IrTy>,
    ) -> bool {
        if path.contains(t) {
            return true;
        }
        if known.contains(t) {
            return false;
        }
        path.push(t.clone());
        for part in self.contained(t) {
            if self.reaches_cycle(&part, path, known) {
                return true;
            }
        }
        path.pop();
        known.insert(t.clone());
        false
    }

    pub(super) fn is_nested(&mut self, t: &IrTy) -> bool {
        if let Some(&nested) = self.extra.nested.get(t) {
            return nested;
        }
        let nested = self.reaches_cycle(t, &mut vec![], &mut Default::default());
        self.extra.nested.insert(t.clone(), nested);
        nested
    }

    /// Start a printer or comparison of `t`. A recursive one checks the
    /// stack budget that its recursive callers have already charged.
    pub(super) fn recursive_entry(&mut self, t: &IrTy) -> Vec<Instruction<'static>> {
        if !self.is_cyclic(t) {
            return vec![];
        }
        self.extra.cyclic.insert(t.clone());
        vec![
            GlobalGet(STACK),
            GlobalGet(FLOOR),
            I32LtS,
            If(Empty),
            GlobalGet(SITE),
            I64Const(0),
            I64Const(0),
            I64Const(0),
            Call(TRAP),
            Throw(0),
            End,
        ]
    }

    pub(super) fn nested_call(&self, t: &IrTy, helper: u32) -> Vec<Instruction<'static>> {
        if !self.extra.cyclic.contains(t) {
            return vec![Call(helper)];
        }
        vec![
            GlobalGet(STACK),
            I32Const(HELPER_FRAME),
            I32Sub,
            GlobalSet(STACK),
            Call(helper),
            GlobalGet(STACK),
            I32Const(HELPER_FRAME),
            I32Add,
            GlobalSet(STACK),
        ]
    }

    /// Name the expression that enters a recursive helper, directly or
    /// through the helper of a container.
    pub(super) fn recursive_site(&mut self, t: &IrTy, span: Span) {
        if self.is_nested(t) {
            let name = &self.f.signature.item.name;
            self.site(name, span, "SHK-R005", "call depth limit exceeded");
            self.put([GlobalSet(SITE)]);
        }
    }

    pub(super) fn console(&mut self, x: ValueId, kind: i32, span: Span) -> Result<(), Unsupported> {
        let show = self.printer(self.locals[&x].1, span)?;
        self.recursive_site(self.locals[&x].1, span);
        self.put([
            self.get(x),
            I32Const(0),
            Call(show),
            I32Const(kind),
            I32Const(5),
            I64Const(0),
            Call(PRINT),
            I32Const(0),
        ]);
        Ok(())
    }
    pub(super) fn printer(&mut self, t: &IrTy, span: Span) -> Result<u32, Unsupported> {
        if let Some(i) = self.extra.printers.get(t) {
            return Ok(*i);
        }
        let sig = self.extra.reserve();
        self.extra
            .types
            .ty()
            .function([self.table.value(t).unwrap(), I32], []);
        let slot = self.extra.helpers.len();
        let id = self.extra.helper(sig, Function::new([(2, I32)]));
        self.extra.printers.insert(t.clone(), id);
        let mut ops = self.recursive_entry(t);
        let o = &mut ops;
        let idx = || self.table.index(t).unwrap();
        match t {
            IrTy::Octets => {
                text(o, "[");
                o.extend([
                    Block(Empty),
                    Loop(Empty),
                    LocalGet(2),
                    LocalGet(0),
                    ArrayLen,
                    I32GeU,
                    BrIf(1),
                    LocalGet(2),
                    If(Empty),
                ]);
                text(o, ", ");
                o.extend([
                    End,
                    I32Const(0),
                    I32Const(0),
                    LocalGet(0),
                    LocalGet(2),
                    ArrayGetU(idx()),
                    I64ExtendI32U,
                    Call(PRINT),
                    LocalGet(2),
                    I32Const(1),
                    I32Add,
                    LocalSet(2),
                    Br(0),
                    End,
                    End,
                ]);
                text(o, "]");
            }
            IrTy::Int | IrTy::Bool | IrTy::Unit => {
                o.extend([
                    I32Const(0),
                    I32Const(match t {
                        IrTy::Int => 0,
                        IrTy::Bool => 1,
                        _ => 2,
                    }),
                    LocalGet(0),
                ]);
                if t != &IrTy::Int {
                    o.push(I64ExtendI32U)
                }
                o.push(Call(PRINT));
            }
            // ADR 0288: the host formats both, quoting a nested char.
            IrTy::F32 | IrTy::F64 => o.extend([
                I32Const(if *t == IrTy::F32 { -1 } else { 0 }),
                I32Const(intrinsic::KIND_F64),
                LocalGet(0),
                I64ReinterpretF64,
                Call(PRINT),
            ]),
            IrTy::Char => o.extend([
                LocalGet(1),
                I32Const(intrinsic::KIND_CHAR),
                LocalGet(0),
                I64ExtendI32U,
                Call(PRINT),
            ]),
            IrTy::String | IrTy::StrView if self.extra.options.js_string_builtins => {
                let view = matches!(t, IrTy::StrView);
                let print_str = self.extra.host.print_str.unwrap();
                let ops_str = if view {
                    let to_js = self.js_string_slice_helper();
                    vec![
                        LocalGet(1),
                        LocalGet(0),
                        read(idx(), 0),
                        LocalGet(0),
                        read(idx(), 1),
                        LocalGet(0),
                        read(idx(), 2),
                        Call(to_js),
                        Call(print_str),
                    ]
                } else {
                    let to_js = self.js_string_helper();
                    vec![LocalGet(1), LocalGet(0), Call(to_js), Call(print_str)]
                };
                o.extend(ops_str);
            }
            IrTy::Array(_) | IrTy::Slice(_) | IrTy::String | IrTy::StrView => {
                let view = matches!(t, IrTy::Slice(_) | IrTy::StrView);
                let elem = match t {
                    IrTy::Array(e) | IrTy::Slice(e) => Some(e),
                    _ => None,
                };
                if elem.is_some() {
                    text(o, "[")
                } else {
                    o.extend([I32Const(0), I32Const(6), I64Const(0), Call(PRINT)]);
                }
                o.extend([
                    I32Const(0),
                    LocalSet(2),
                    LocalGet(0),
                    if view { read(idx(), 2) } else { ArrayLen },
                    LocalSet(3),
                    Block(Empty),
                    Loop(Empty),
                    LocalGet(2),
                    LocalGet(3),
                    I32GeU,
                    BrIf(1),
                ]);
                if elem.is_some() {
                    o.extend([LocalGet(2), If(Empty)]);
                    text(o, ", ");
                    o.push(End);
                } else {
                    o.extend([I32Const(0), I32Const(3)]);
                }
                o.push(LocalGet(0));
                if view {
                    o.extend([
                        read(idx(), 0),
                        LocalGet(0),
                        read(idx(), 1),
                        LocalGet(2),
                        I32Add,
                    ]);
                } else {
                    o.push(LocalGet(2));
                }
                if let Some(e) = elem {
                    o.push(self.array_read(self.table.index(&IrTy::Array(e.clone())).unwrap()));
                    if self.table.index(e).is_some() {
                        o.push(RefAsNonNull)
                    }
                    o.push(I32Const(1));
                    let show = self.printer(e, span)?;
                    o.extend(self.nested_call(e, show));
                } else {
                    o.extend([
                        ArrayGetU(self.table.index(&IrTy::String).unwrap()),
                        I64ExtendI32U,
                        Call(PRINT),
                    ]);
                }
                o.extend([
                    LocalGet(2),
                    I32Const(1),
                    I32Add,
                    LocalSet(2),
                    Br(0),
                    End,
                    End,
                ]);
                if elem.is_some() {
                    text(o, "]")
                } else {
                    o.extend([LocalGet(1), I32Const(4), I64Const(0), Call(PRINT)]);
                }
            }
            IrTy::Adt(a, args) if self.collection(*a).is_some() => {
                let base = idx();
                let (kind, label) = self.collection(*a).unwrap();
                let name = &self.p.adts[a.0].item.name;
                let is_f32 = name.starts_with(ir::QUANTITY_F32);
                if let Some(unit) = name
                    .strip_prefix(ir::QUANTITY)
                    .or_else(|| name.strip_prefix(ir::QUANTITY_F32))
                {
                    o.extend([
                        I32Const(if is_f32 { -1 } else { intrinsic::F64_MAGNITUDE }),
                        I32Const(intrinsic::KIND_F64),
                        LocalGet(0),
                        read(base, 1),
                        I64ReinterpretF64,
                        Call(PRINT),
                    ]);
                    if !unit.is_empty() {
                        text(o, " ");
                        text(o, unit);
                    }
                } else if kind == "Iter" {
                    text(o, "<iterator>");
                } else if kind == "Heap" {
                    // The items in order; a heap prints them best first.
                    text(o, label);
                    let items = IrTy::Array(Box::new(args[0].clone()));
                    let show = self.printer(&items, span)?;
                    o.extend([LocalGet(0), read(base, 1), I32Const(1), Call(show)]);
                } else {
                    // Sorted keys for Map/Set, logical indices for Deque.
                    let deque = kind == "Deque";
                    let (node, size, at) = self.tree_access(*a, args);
                    text(o, label);
                    text(o, if deque { "[" } else { "{" });
                    o.extend([
                        LocalGet(0),
                        read(base, 1),
                        Call(size),
                        LocalSet(3),
                        Block(Empty),
                        Loop(Empty),
                        LocalGet(2),
                        LocalGet(3),
                        I32GeU,
                        BrIf(1),
                        LocalGet(2),
                        If(Empty),
                    ]);
                    text(o, ", ");
                    o.push(End);
                    for (j, part) in args.iter().enumerate() {
                        if j == 1 {
                            text(o, ": ");
                        }
                        o.extend([
                            LocalGet(0),
                            read(base, 1),
                            LocalGet(2),
                            Call(at),
                            cast(node),
                            read(node, if deque { 2 } else { 4 + j }),
                            I32Const(1),
                        ]);
                        let show = self.printer(part, span)?;
                        o.extend(self.nested_call(part, show));
                    }
                    o.extend([
                        LocalGet(2),
                        I32Const(1),
                        I32Add,
                        LocalSet(2),
                        Br(0),
                        End,
                        End,
                    ]);
                    text(o, if deque { "]" } else { "}" });
                }
            }
            IrTy::Adt(a, args) => {
                let adt = &self.p.adts[a.0];
                let base = idx();
                match &adt.shape {
                    ir::Shape::Record(fs) => {
                        let name = adt
                            .item
                            .name
                            .rsplit("::")
                            .next()
                            .unwrap()
                            .rsplit('@')
                            .next()
                            .unwrap();
                        let tuple = adt.item.name == shiki_syntax::TUPLE;
                        let positional = tuple
                            || fs
                                .first()
                                .is_some_and(|f| matches!(f.item.name.as_str(), "0" | "@inner"));
                        if !tuple {
                            text(o, name)
                        }
                        text(
                            o,
                            if positional {
                                "("
                            } else if fs.is_empty() {
                                " {"
                            } else {
                                " { "
                            },
                        );
                        let mut fields = fs.iter().enumerate().collect::<Vec<_>>();
                        if !positional {
                            fields.sort_by_key(|(_, f)| &f.item.name);
                        }
                        for (i, (k, f)) in fields.into_iter().enumerate() {
                            if i > 0 {
                                text(o, ", ")
                            }
                            if !positional {
                                text(o, &f.item.name);
                                text(o, ": ");
                            }
                            let part = ir::subst(&f.ty, args);
                            let show = self.printer(&part, span)?;
                            o.extend([LocalGet(0), read(base, k + 1), I32Const(1)]);
                            o.extend(self.nested_call(&part, show));
                        }
                        text(
                            o,
                            if positional {
                                ")"
                            } else if fs.is_empty() {
                                "}"
                            } else {
                                " }"
                            },
                        );
                    }
                    ir::Shape::Enum(vs) => {
                        for (k, (name, fs)) in vs.iter().enumerate() {
                            let variant = self.table.variant(t, k).unwrap();
                            o.extend([
                                LocalGet(0),
                                read(base, 0),
                                I32Const(k as i32),
                                I32Eq,
                                If(Empty),
                            ]);
                            let hidden = matches!(fs.as_slice(),[f] if matches!(&f.ty,IrTy::Adt(id,_) if self.p.adts[id.0].item.name.rsplit("::").next().unwrap().contains('@') && !self.p.adts[id.0].item.name.starts_with(ir::QUANTITY) && !self.p.adts[id.0].item.name.starts_with(ir::QUANTITY_F32)));
                            if !hidden {
                                text(o, shiki_syntax::variant_name(&name.name));
                                if !fs.is_empty() {
                                    text(o, "(")
                                }
                            }
                            for (j, f) in fs.iter().enumerate() {
                                if j > 0 {
                                    text(o, ", ")
                                }
                                let part = ir::subst(&f.ty, args);
                                let show = self.printer(&part, span)?;
                                o.extend([
                                    LocalGet(0),
                                    cast(variant),
                                    read(variant, j + 2),
                                    I32Const(1),
                                ]);
                                o.extend(self.nested_call(&part, show));
                            }
                            if !hidden && !fs.is_empty() {
                                text(o, ")")
                            }
                            o.push(End);
                        }
                    }
                }
            }
            IrTy::Function(..) => text(o, "<function>"),
            _ => return Err(unsupported(span, "Console value")),
        }
        ops.push(End);
        for op in ops {
            self.extra.helpers[slot].1.instruction(&op);
        }
        Ok(id)
    }
}
