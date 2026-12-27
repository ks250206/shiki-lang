use super::*;

/// Only emitted for modules containing dense.array. The copy helper
/// receives a fresh i64 destination and either representation as source.
pub(super) struct ByteViews {
    ints: u32,
    read: u32,
    copy: u32,
}

impl ByteViews {
    pub(super) fn emit(table: &TypeTable, extra: &mut Extra) -> Self {
        let ty = IrTy::Array(Box::new(IrTy::Int));
        let ints = table.index(&ty).unwrap();
        // local.tee of a new array has the nullable local type.
        let array = nullable(table.value(&ty).unwrap());
        let bytes = table.index(&IrTy::Octets).unwrap();
        let sig = extra.reserve();
        extra.types.ty().function([array, I32], [I64]);
        let mut getter = Function::new([]);
        for op in [
            LocalGet(0),
            RefTestNonNull(HeapType::Concrete(bytes)),
            If(Empty),
            LocalGet(0),
            cast(bytes),
            LocalGet(1),
            ArrayGetU(bytes),
            I64ExtendI32U,
            Return,
            End,
            LocalGet(0),
            cast(ints),
            LocalGet(1),
            ArrayGet(ints),
            End,
        ] {
            getter.instruction(&op);
        }
        let read = extra.helper(sig, getter);
        let sig = extra.reserve();
        extra.types.ty().function([array, I32, array, I32, I32], []);
        let mut copier = Function::new([(1, I32)]);
        for op in [
            LocalGet(2),
            RefTestNonNull(HeapType::Concrete(ints)),
            If(Empty),
            LocalGet(0),
            cast(ints),
            LocalGet(1),
            LocalGet(2),
            cast(ints),
            LocalGet(3),
            LocalGet(4),
            ArrayCopy {
                array_type_index_dst: ints,
                array_type_index_src: ints,
            },
            Return,
            End,
            Block(Empty),
            Loop(Empty),
            LocalGet(5),
            LocalGet(4),
            I32GeU,
            BrIf(1),
            LocalGet(0),
            cast(ints),
            LocalGet(1),
            LocalGet(5),
            I32Add,
            LocalGet(2),
            cast(bytes),
            LocalGet(3),
            LocalGet(5),
            I32Add,
            ArrayGetU(bytes),
            I64ExtendI32U,
            ArraySet(ints),
            LocalGet(5),
            I32Const(1),
            I32Add,
            LocalSet(5),
            Br(0),
            End,
            End,
            End,
        ] {
            copier.instruction(&op);
        }
        Self {
            ints,
            read,
            copy: extra.helper(sig, copier),
        }
    }
}

impl Body<'_> {
    fn byte_views(&self, t: u32) -> Option<&ByteViews> {
        self.extra.byte_views.as_ref().filter(|v| v.ints == t)
    }

    pub(super) fn array_read(&self, t: u32) -> Instruction<'static> {
        self.byte_views(t).map_or(ArrayGet(t), |v| Call(v.read))
    }

    fn array_copy(&self, t: u32) -> Instruction<'static> {
        self.byte_views(t).map_or(
            ArrayCopy {
                array_type_index_dst: t,
                array_type_index_src: t,
            },
            |v| Call(v.copy),
        )
    }

    fn writable(&mut self, t: u32) {
        if self.byte_views(t).is_some() {
            self.put([cast(t)]);
        }
    }

    fn view(&self, x: ValueId) -> bool {
        matches!(self.locals[&x].1, IrTy::Slice(_) | IrTy::StrView)
    }
    fn data(&mut self, x: ValueId) {
        self.put([self.get(x)]);
        if self.view(x) {
            self.put([read(self.idx(x), 0)]);
        }
    }
    fn start(&mut self, x: ValueId) {
        if self.view(x) {
            self.put([self.get(x), read(self.idx(x), 1)])
        } else {
            self.put([I32Const(0)])
        }
    }
    fn len(&mut self, x: ValueId) {
        self.put([self.get(x)]);
        if self.view(x) {
            self.put([read(self.idx(x), 2)])
        } else {
            self.put([ArrayLen])
        }
    }
    // Walk the byte span once. Both boundaries default to the end, so even
    // the empty view at char_len is represented without reading past the end.
    fn measure(&mut self, x: ValueId, range: Option<(ValueId, ValueId)>) {
        let [len, lo, hi, pos, end] = [2, 3, 4, 5, 6].map(|i| self.pc + i);
        self.len(x);
        if !matches!(self.locals[&x].1, IrTy::String | IrTy::StrView) {
            self.put([LocalSet(len)]);
            if let Some((a, b)) = range {
                for (v, d) in [(a, lo), (b, hi)] {
                    self.start(x);
                    self.put([self.get(v), I32WrapI64, I32Add, LocalSet(d)]);
                }
            }
            return;
        }
        self.start(x);
        self.put([
            LocalTee(pos),
            I32Add,
            LocalTee(end),
            LocalTee(lo),
            LocalSet(hi),
            I32Const(0),
            LocalSet(len),
            Block(Empty),
            Loop(Empty),
            LocalGet(pos),
            LocalGet(end),
            I32GeU,
            BrIf(1),
        ]);
        self.data(x);
        self.put([
            LocalGet(pos),
            ArrayGetU(self.table.index(&IrTy::String).unwrap()),
            I32Const(192),
            I32And,
            I32Const(128),
            I32Ne,
            If(Empty),
        ]);
        if let Some((a, b)) = range {
            for (v, d) in [(a, lo), (b, hi)] {
                self.put([
                    LocalGet(len),
                    I64ExtendI32U,
                    self.get(v),
                    I64Eq,
                    If(Empty),
                    LocalGet(pos),
                    LocalSet(d),
                    End,
                ]);
            }
        }
        self.put([
            LocalGet(len),
            I32Const(1),
            I32Add,
            LocalSet(len),
            End,
            LocalGet(pos),
            I32Const(1),
            I32Add,
            LocalSet(pos),
            Br(0),
            End,
            End,
        ]);
    }
    fn bounds(&mut self, x: ValueId, a: ValueId, b: Option<ValueId>, span: Span) {
        self.measure(x, b.map(|b| (a, b)));
        let len = self.pc + 2;
        let msg = if let Some(b) = b {
            self.put([
                self.get(a),
                self.get(b),
                I64GtU,
                self.get(b),
                LocalGet(len),
                I64ExtendI32U,
                I64GtU,
                I32Or,
            ]);
            "view"
        } else {
            self.put([self.get(a), LocalGet(len), I64ExtendI32U, I64GeU]);
            "index"
        };
        self.put([If(Empty)]);
        self.site(&self.f.signature.item.name, span, "SHK-R007", msg);
        self.put([
            self.get(a),
            b.map_or(I64Const(0), |v| self.get(v)),
            LocalGet(len),
            I64ExtendI32U,
            Call(TRAP),
            Throw(0),
            End,
        ]);
    }
    // The shared prelude uses push to collect items. A WasmGC push copies
    // the entire prefix. Allocate once instead and reuse the printer's
    // index selection. The new array cannot escape before the loop ends.
    pub(super) fn deque_items(&mut self, x: ValueId, d: &core::Definition) {
        let IrTy::Adt(id, args) = self.locals[&x].1 else {
            unreachable!()
        };
        let (node, size, at) = self.tree_access(*id, args);
        let array = self.table.index(&d.ty).unwrap();
        let dst = self.locals[&d.id].0;
        let i = self.pc + 2;
        let n = self.pc + 3;
        self.put([
            self.get(x),
            read(self.idx(x), 1),
            Call(size),
            LocalTee(n),
            ArrayNewDefault(array),
            LocalSet(dst),
            I32Const(0),
            LocalSet(i),
            Block(Empty),
            Loop(Empty),
            LocalGet(i),
            LocalGet(n),
            I32GeU,
            BrIf(1),
            LocalGet(dst),
        ]);
        self.writable(array);
        self.put([
            LocalGet(i),
            self.get(x),
            read(self.idx(x), 1),
            LocalGet(i),
            Call(at),
            cast(node),
            read(node, 2),
            ArraySet(array),
            LocalGet(i),
            I32Const(1),
            I32Add,
            LocalSet(i),
            Br(0),
            End,
            End,
            LocalGet(dst),
        ]);
    }

    pub(super) fn sequence(&mut self, op: &Op, d: &core::Definition) {
        let dst = self.locals[&d.id].0;
        let ty = || self.table.index(&d.ty).unwrap();
        let span = d.span;
        match *op {
            Op::Text(ref s) => {
                let array_data_index = self.extra.data.len();
                self.extra.data.passive(s.bytes());
                self.put([
                    I32Const(0),
                    I32Const(s.len() as i32),
                    ArrayNewData {
                        array_type_index: ty(),
                        array_data_index,
                    },
                ]);
            }
            Op::Array(ref xs) => {
                let t = ty();
                if xs.len() <= 256 {
                    for x in xs {
                        self.put([self.get(*x)])
                    }
                    self.put([ArrayNewFixed {
                        array_type_index: t,
                        array_size: xs.len() as u32,
                    }]);
                } else {
                    self.put([I32Const(xs.len() as i32), ArrayNewDefault(t), LocalSet(dst)]);
                    for (i, x) in xs.iter().enumerate() {
                        self.put([LocalGet(dst)]);
                        self.writable(t);
                        self.put([I32Const(i as i32), self.get(*x), ArraySet(t)]);
                    }
                    self.put([LocalGet(dst)]);
                }
            }
            Op::Length(x) => {
                self.measure(x, None);
                self.put([LocalGet(self.pc + 2), I64ExtendI32U]);
            }
            Op::ByteLength(x) => {
                self.len(x);
                self.put([I64ExtendI32U]);
            }
            Op::Index(x, i) => {
                self.bounds(x, i, None, span);
                self.data(x);
                self.start(x);
                let t = self
                    .table
                    .index(&IrTy::Array(Box::new(d.ty.clone())))
                    .unwrap();
                self.put([self.get(i), I32WrapI64, I32Add, self.array_read(t)]);
                if self.table.index(&d.ty).is_some() {
                    self.put([RefAsNonNull]);
                }
            }
            Op::View { source, start, end } => {
                let t = ty();
                self.bounds(source, start, Some(end), span);
                self.data(source);
                self.put([
                    LocalGet(self.pc + 3),
                    LocalGet(self.pc + 4),
                    LocalGet(self.pc + 3),
                    I32Sub,
                    StructNew(t),
                ]);
            }
            Op::Update { source: x, .. } | Op::Push(x, _) | Op::Concat(x, _) | Op::Own(x) => {
                let t = ty();
                if let Op::Update { index, .. } = *op {
                    self.bounds(x, index, None, span);
                }
                self.len(x);
                match *op {
                    Op::Push(..) => self.put([I32Const(1), I32Add]),
                    Op::Concat(_, y) => {
                        self.len(y);
                        self.put([I32Add]);
                    }
                    _ => {}
                }
                self.put([ArrayNewDefault(t), LocalTee(dst), I32Const(0)]);
                self.data(x);
                self.start(x);
                self.len(x);
                self.put([self.array_copy(t), LocalGet(dst)]);
                if matches!(op, Op::Update { .. } | Op::Push(..)) {
                    self.writable(t);
                }
                match *op {
                    Op::Update { index, value, .. } => self.put([
                        self.get(index),
                        I32WrapI64,
                        self.get(value),
                        ArraySet(t),
                        LocalGet(dst),
                    ]),
                    Op::Push(_, v) => {
                        self.len(x);
                        self.put([self.get(v), ArraySet(t), LocalGet(dst)]);
                    }
                    Op::Concat(_, y) => {
                        self.len(x);
                        self.data(y);
                        self.put([I32Const(0)]);
                        self.len(y);
                        self.put([self.array_copy(t), LocalGet(dst)]);
                    }
                    _ => {}
                }
            }
            _ => unreachable!(),
        }
        if !matches!(op, Op::Index(..))
            && let IrTy::Array(e) = &d.ty
            && self.has_depth(e)
            && !self.in_prelude()
        {
            let depth = self.depth_fn(&d.ty);
            self.put([LocalSet(dst), LocalGet(dst), Call(depth)]);
            self.check_depth(span);
            self.put([LocalGet(dst)]);
        }
    }
}
