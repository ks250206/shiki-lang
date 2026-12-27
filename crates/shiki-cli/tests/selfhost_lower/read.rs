//! Independent reader for the differential suite's Core subset. Every
//! successful read must reprint byte-for-byte, including behavior tags.
use shiki_interpreter::ir::{core::*, intrinsic::Intrinsic, *};
use shiki_syntax::Span;

fn idx(s: &str) -> usize {
    s[1..].parse().unwrap()
}
fn val(s: &str) -> ValueId {
    ValueId(idx(s))
}
fn span(s: &str) -> Span {
    if s == "@synthetic" {
        return Span {
            file: 0,
            start: 1 << 31,
            end: 1 << 31,
        };
    }
    let (file, range) = s.split_once(':').unwrap();
    let (start, end) = range.split_once("..").unwrap();
    Span {
        file: idx(file),
        start: start.parse().unwrap(),
        end: end.parse().unwrap(),
    }
}
fn named(s: &str) -> Named {
    let (name, at) = s.rsplit_once(' ').unwrap();
    Named {
        name: serde_json::from_str(name).unwrap(),
        span: span(at),
    }
}
// A tuple or function parameter can itself contain a comma.
fn types(s: &str) -> Vec<IrTy> {
    let mut depth = 0;
    s.split(|c| {
        match c {
            '[' | '(' => depth += 1,
            ']' | ')' => depth -= 1,
            _ => {}
        }
        c == ',' && depth == 0
    })
    .filter(|t| !t.is_empty())
    .map(|t| ty(t.trim()))
    .collect()
}
fn ty(s: &str) -> IrTy {
    match s {
        "Unit" => IrTy::Unit,
        "Int" => IrTy::Int,
        "Bool" => IrTy::Bool,
        "Char" => IrTy::Char,
        "F64" => IrTy::F64,
        "String" => IrTy::String,
        "StrView" => IrTy::StrView,
        _ if s.starts_with("env f") => IrTy::Environment(FnId(idx(&s[4..]))),
        _ if s.starts_with("dyn tr") => IrTy::Dyn(TraitId(s[6..].parse().unwrap()), vec![]),
        _ if s.starts_with("fn(") => {
            let (ps, rest) = s[3..].split_once(") -> ").unwrap();
            let (r, e) = rest.rsplit_once(" !").unwrap();
            IrTy::Function(types(ps), Box::new(ty(r)), row(&format!("!{e}")))
        }
        _ if s.starts_with("Tensor[") => {
            let mut parts = s[7..s.len() - 1].split(", ");
            IrTy::Tensor(
                parts.next().unwrap().into(),
                parts.map(|n| n.parse().unwrap()).collect(),
            )
        }
        _ if s.starts_with("Array[") => IrTy::Array(Box::new(ty(&s[6..s.len() - 1]))),
        _ if s.starts_with("Slice[") => IrTy::Slice(Box::new(ty(&s[6..s.len() - 1]))),
        _ if s.starts_with('T') => IrTy::Param(TypeParamId(idx(s))),
        _ if s.starts_with('a') => {
            let (name, args) = s.split_once('[').map_or((s, vec![]), |(n, ts)| {
                (n, types(ts.strip_suffix(']').unwrap()))
            });
            IrTy::Adt(AdtId(idx(name)), args)
        }
        _ => panic!("type {s}"),
    }
}
fn row(s: &str) -> Effects {
    Effects {
        operations: s[2..s.len() - 1]
            .split(", ")
            .filter(|x| !x.is_empty())
            .map(|x| EffectOpId(idx(x)))
            .collect(),
        tail: None,
    }
}
fn values(s: &str) -> Vec<ValueId> {
    s.split(", ").filter(|x| !x.is_empty()).map(val).collect()
}
fn args(s: &str) -> (&str, Vec<ValueId>) {
    let (name, vs) = s.strip_suffix(')').unwrap().split_once('(').unwrap();
    (name, values(vs))
}
fn edge(s: &str) -> Edge {
    let (b, args) = args(s);
    Edge {
        target: BlockId(idx(b)),
        args,
    }
}
fn op(s: &str) -> Op {
    let (k, x) = s.split_once(' ').unwrap();
    match k {
        "const" => Op::Literal(match x {
            "()" => Literal::Unit,
            "true" | "false" => Literal::Bool(x.parse().unwrap()),
            _ if x.starts_with("f64 ") => Literal::F64(x[4..].parse::<i64>().unwrap() as u64),
            _ if x.starts_with("char ") => {
                Literal::Char(char::from_u32(x[5..].parse().unwrap()).unwrap())
            }
            _ => Literal::Int(x.parse().unwrap()),
        }),
        "is_variant" => {
            let (v, t) = x.split_once(' ').unwrap();
            Op::IsVariant(val(v), VariantId(idx(t)))
        }
        "variant" => {
            let (tag, vs) = args(x);
            Op::Variant(VariantId(idx(tag)), vs)
        }
        "field" => {
            let (v, i) = x.split_once('.').unwrap();
            Op::Field(val(v), FieldId(i.parse().unwrap()))
        }
        "record" => Op::Record(
            x[1..x.len() - 1]
                .split(", ")
                .filter(|s| !s.is_empty())
                .map(|f| {
                    let (i, v) = f.split_once(' ').unwrap();
                    (FieldId(idx(i)), val(v))
                })
                .collect(),
        ),
        "text" => Op::Text(serde_json::from_str(x).unwrap()),
        "array" => Op::Array(values(&x[1..x.len() - 1])),
        "environment" => {
            let (f, vs) = args(x);
            Op::Environment(FnId(idx(f)), vs)
        }
        "closure" => {
            let (f, v) = x.split_once(", ").unwrap();
            Op::Closure(FnId(idx(f)), val(v))
        }
        "capture" => {
            let (v, f) = x.split_once('.').unwrap();
            Op::Capture(val(v), FieldId(f.parse().unwrap()))
        }
        "make_dyn" => {
            let (v, fs) = x.split_once(" [").unwrap();
            Op::MakeDyn {
                value: val(v),
                methods: fs
                    .strip_suffix(']')
                    .unwrap()
                    .split(", ")
                    .map(|s| FnId(idx(s)))
                    .collect(),
            }
        }
        "call" => {
            let (call, effects) = x.split_once(" !").unwrap();
            let (f, args) = args(call);
            Op::Call {
                target: if let Some(v) = f.strip_prefix("closure ") {
                    Callee::Closure(val(v))
                } else if let Some(d) = f.strip_prefix("dyn ") {
                    let (v, m) = d.split_once('.').unwrap();
                    Callee::Dyn {
                        receiver: val(v),
                        method: FnId(idx(m)),
                    }
                } else {
                    Callee::Direct(FnId(idx(f)))
                },
                args,
                effects: row(&format!("!{effects}")),
            }
        }
        "handle" => {
            let (e, vs) = args(x);
            Op::Handle(EffectOpId(idx(e)), vs[0], vs[1])
        }
        "handle_group" => {
            let (g, x) = x.strip_suffix(')').unwrap().split_once('(').unwrap();
            let mut parts = x.split(", ");
            let body = val(parts.next().unwrap());
            let clauses = parts.map(|c| c.split_once(' ').unwrap());
            Op::HandleGroup(
                GroupId(idx(g)),
                body,
                clauses.map(|(e, v)| (EffectOpId(idx(e)), val(v))).collect(),
            )
        }
        "perform" => {
            let (e, vs) = args(x);
            Op::Perform(EffectOpId(idx(e)), vs)
        }
        "intrinsic" => {
            let (name, vs) = args(x);
            Op::Intrinsic(Intrinsic::from_name(name).unwrap(), vs)
        }
        _ => {
            let vs = values(x);
            let a = vs[0];
            let b = || vs[1];
            match k {
                "checked_add" => Op::CheckedAdd(a, b()),
                "checked_sub" => Op::CheckedSub(a, b()),
                "checked_mul" => Op::CheckedMul(a, b()),
                "checked_div" => Op::CheckedDiv(a, b()),
                "checked_rem" => Op::CheckedRem(a, b()),
                "checked_neg" => Op::CheckedNeg(a),
                "not" => Op::Not(a),
                "length" => Op::Length(a),
                "byte_length" => Op::ByteLength(a),
                "index" => Op::Index(a, b()),
                "push" => Op::Push(a, b()),
                "concat" => Op::Concat(a, b()),
                "own" => Op::Own(a),
                "update" => Op::Update {
                    source: a,
                    index: b(),
                    value: vs[2],
                },
                "view" => Op::View {
                    source: a,
                    start: b(),
                    end: vs[2],
                },
                _ => Op::Compare(
                    match k {
                        "lt" => Compare::Lt,
                        "le" => Compare::Le,
                        "gt" => Compare::Gt,
                        "ge" => Compare::Ge,
                        "eq" => Compare::Eq,
                        "ne" => Compare::Ne,
                        _ => panic!("op {s}"),
                    },
                    a,
                    b(),
                ),
            }
        }
    }
}
fn exit(s: &str) -> Exit {
    match s {
        "resume" => return Exit::Resume,
        "unreachable" => return Exit::Unreachable,
        _ => {}
    }
    let (k, x) = s.split_once(' ').unwrap();
    match k {
        "switch" => Exit::Switch {
            value: val(x),
            cases: vec![],
            default: None,
        },
        "jump" => Exit::Jump(edge(x)),
        "return" => Exit::Return(val(x)),
        "branch" => {
            let (v, edges) = x.split_once(' ').unwrap();
            let (a, b) = edges.split_once(") ").unwrap();
            Exit::Branch {
                condition: val(v),
                then_: edge(&format!("{a})")),
                else_: edge(b),
            }
        }
        "trap" => {
            let (code, msg) = x.split_once(' ').unwrap();
            Exit::Trap {
                code: serde_json::from_str(code).unwrap(),
                message: serde_json::from_str(msg).unwrap(),
            }
        }
        _ => panic!("exit {s}"),
    }
}
pub fn read(text: &str) -> Program<Function> {
    let mut lines = text.lines();
    let mut p = Program {
        source_file_count: lines
            .next()
            .unwrap()
            .split_whitespace()
            .last()
            .unwrap()
            .parse()
            .unwrap(),
        modules: vec![],
        operations: vec![],
        adts: vec![],
        traits: vec![],
        functions: vec![],
        groups: vec![],
    };
    for line in lines {
        let (k, x) = line.trim().split_once(' ').unwrap();
        match k {
            "trait" => p.traits.push(named(x.split_once(' ').unwrap().1)),
            "module" => p.modules.push(named(x.split_once(' ').unwrap().1)),
            "effect" => {
                let (decl, at) = x.split_once(' ').unwrap().1.rsplit_once(' ').unwrap();
                let (name, signature) = if let Some((name, sig)) = decl.split_once('(') {
                    let (params, ret) = sig.split_once(") -> ").unwrap();
                    (
                        name,
                        Some((
                            params
                                .split(", ")
                                .filter(|s| !s.is_empty())
                                .map(ty)
                                .collect(),
                            ty(ret),
                        )),
                    )
                } else {
                    (decl, None)
                };
                p.operations.push(Operation {
                    item: Named {
                        name: serde_json::from_str(name).unwrap(),
                        span: span(at),
                    },
                    signature,
                });
            }
            "group" => {
                let (x, at) = x.split_once(' ').unwrap().1.rsplit_once(' ').unwrap();
                let (x, count) = x.rsplit_once(' ').unwrap();
                let (name, first) = x.rsplit_once(' ').unwrap();
                p.groups.push(Group {
                    item: Named {
                        name: serde_json::from_str(name).unwrap(),
                        span: span(at),
                    },
                    first: EffectOpId(idx(first)),
                    count: count.parse().unwrap(),
                });
            }
            "enum" | "record" => {
                let (_, x) = x.split_once(' ').unwrap();
                let (module, x) = x.split_once(' ').unwrap();
                let (params, item) = if let Some(ps) = x.strip_prefix('[') {
                    let (ns, item) = ps.split_once("] ").unwrap();
                    (
                        ns.split(", ")
                            .map(|n| named(n.split_once(' ').unwrap().1))
                            .collect(),
                        item,
                    )
                } else {
                    (vec![], x)
                };
                let (item, affine) = item
                    .strip_suffix(" affine")
                    .map_or((item, false), |rest| (rest, true));
                p.adts.push(Adt {
                    named_variants: Vec::new(),
                    module: ModuleId(idx(module)),
                    item: named(item),
                    params,
                    shape: if k == "enum" {
                        Shape::Enum(vec![])
                    } else {
                        Shape::Record(vec![])
                    },
                    affine,
                });
            }
            "variant" => {
                let adt = p.adts.last_mut().unwrap();
                let Shape::Enum(vs) = &mut adt.shape else {
                    panic!()
                };
                let item = x.split_once(' ').unwrap().1;
                let item = if let Some(item) = item.strip_suffix(" named") {
                    adt.named_variants.push(vs.len());
                    item
                } else {
                    item
                };
                vs.push((named(item), vec![]));
            }
            "field" => {
                let (name, t) = x.split_once(' ').unwrap().1.split_once(": ").unwrap();
                let fs = match &mut p.adts.last_mut().unwrap().shape {
                    Shape::Enum(vs) => &mut vs.last_mut().unwrap().1,
                    Shape::Record(fs) => fs,
                };
                fs.push(Field {
                    item: named(name),
                    ty: ty(t),
                });
            }
            "fn" => {
                let (_, x) = x.split_once(' ').unwrap();
                let (m, x) = x.split_once(' ').unwrap();
                let (item, x) = x.split_once(" -> ").unwrap();
                let (t, r) = x.rsplit_once(" !").unwrap();
                p.functions.push(Function::new(Signature {
                    module: ModuleId(idx(m)),
                    item: named(item),
                    params: vec![],
                    result: ty(t),
                    effects: row(&format!("!{r}")),
                }));
            }
            "end" => (),
            _ => {
                let f = p.functions.last_mut().unwrap();
                match k {
                    "case" | "default" => {
                        let Exit::Switch { cases, default, .. } = &mut f
                            .blocks
                            .last_mut()
                            .unwrap()
                            .terminator
                            .as_mut()
                            .unwrap()
                            .kind
                        else {
                            panic!()
                        };
                        if k == "case" {
                            let (v, e) = x.split_once(' ').unwrap();
                            cases.push(SwitchCase {
                                variant: VariantId(idx(v)),
                                edge: edge(e),
                            })
                        } else {
                            *default = Some(edge(x))
                        }
                    }
                    "lifted" => {
                        f.lifted = Some(if x == "lambda" {
                            LiftedKind::Lambda
                        } else {
                            LiftedKind::FunctionItem
                        })
                    }
                    "capture" => f.captures.push(ty(x.split_once(": ").unwrap().1)),
                    "declares" => {
                        let (tr, i) = x[2..].split_once('.').unwrap();
                        f.declaration = Some((TraitId(tr.parse().unwrap()), i.parse().unwrap()))
                    }
                    "instance" => {
                        let (h, ts) = x.split_once(' ').unwrap();
                        f.instance = Some(Instance {
                            source: FnId(idx(h)),
                            types: types(&ts[1..ts.len() - 1]),
                        })
                    }
                    "param" => {
                        let (item, t) = x.split_once(' ').unwrap().1.split_once(": ").unwrap();
                        f.signature.params.push(Param {
                            item: named(item),
                            ty: ty(t.trim_end_matches(" local")),
                            local: t.ends_with(" local"),
                        })
                    }
                    _ if k.starts_with('b') && k != "branch" => {
                        let mut it = x.split(" unwind ");
                        f.blocks.push(BasicBlock {
                            span: span(it.next().unwrap()),
                            params: vec![],
                            instructions: vec![],
                            terminator: None,
                            unwind: it.next().map(|b| BlockId(idx(b))),
                        })
                    }
                    _ => {
                        let block = f.blocks.last_mut().unwrap();
                        let (body, at) = line.trim().rsplit_once(' ').unwrap();
                        if k.starts_with('v') {
                            let (lhs, rhs) = body.split_once(" = ").unwrap();
                            let (v, t) = lhs.split_once(": ").unwrap();
                            let result = Definition {
                                id: val(v),
                                ty: ty(t),
                                span: span(at),
                            };
                            if rhs == "param" {
                                block.params.push(result)
                            } else {
                                block.instructions.push(Instruction {
                                    result,
                                    op: op(rhs.rsplit_once(" [").unwrap().0),
                                })
                            }
                        } else {
                            block.terminator = Some(Terminator {
                                span: span(at),
                                kind: exit(body),
                            })
                        }
                    }
                }
            }
        }
    }
    assert_eq!(dump_core(&p), text);
    p
}
