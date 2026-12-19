use super::*;

impl Body<'_> {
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
                        self.put([LocalGet(dst), I32Const(i as i32), self.get(*x), ArraySet(t)]);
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
                self.put([self.get(i), I32WrapI64, I32Add, ArrayGet(t)]);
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
                let copy = || ArrayCopy {
                    array_type_index_dst: t,
                    array_type_index_src: t,
                };
                self.put([copy(), LocalGet(dst)]);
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
                        self.put([copy(), LocalGet(dst)]);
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
