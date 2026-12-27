//! ADR 0348. The Shiki tests read these same verified Core graphs, free
//! sets, staged action sequences and logical snapshot metrics.
use super::*;
use crate::ir::{core::Function, intrinsic::Intrinsic};
use crate::native_abi::{PointerWidth, verify_paths, verify_plan};
use shiki_syntax::Span;
use std::fmt::Write;
use std::path::Path;

const S: Span = Span {
    file: 0,
    start: 0,
    end: 1,
};
const ENTRY: BlockId = BlockId(0);
const CUT: BlockId = BlockId(1);

fn named(name: &str) -> Named {
    Named {
        name: name.into(),
        span: S,
    }
}

fn function(params: &[IrTy], result: IrTy) -> Function {
    let mut f = Function::new(Signature {
        item: named("test"),
        module: ModuleId(0),
        effects: Effects::default(),
        result,
        params: params
            .iter()
            .map(|ty| Param {
                item: named("arg"),
                ty: ty.clone(),
                local: false,
            })
            .collect(),
    });
    f.block(S, params.iter().map(|t| (S, t.clone())));
    f
}

fn edge(target: BlockId, args: &[usize]) -> core::Edge {
    core::Edge {
        target,
        args: args.iter().copied().map(ValueId).collect(),
    }
}

// Each observation point is a parameterless block. The entry -> cut
// boundary is also where the snapshot model may acquire ownership.
fn cut(f: &mut Function) {
    assert_eq!(f.block(S, []), CUT);
    f.finish(ENTRY, S, Exit::Jump(edge(CUT, &[])));
}

struct Case {
    name: &'static str,
    p: Program<Function>,
    point: BlockId,
    expected: &'static [usize],
    bytes: u64,
    unknown: bool,
    // (logical value, error only), in registration order.
    defers: Vec<(usize, bool)>,
}

fn case(name: &'static str, f: Function, expected: &'static [usize], bytes: u64) -> Case {
    Case {
        name,
        point: CUT,
        expected,
        bytes,
        unknown: false,
        defers: vec![],
        p: Program {
            source_file_count: 1,
            modules: vec![named("m")],
            traits: vec![],
            operations: vec![],
            adts: vec![],
            functions: vec![f],
            groups: vec![],
        },
    }
}

fn diamond() -> Case {
    use IrTy::*;
    let mut f = function(&[Bool, String, Int], Int);
    cut(&mut f);
    let left = f.block(S, []);
    let right = f.block(S, []);
    let join = f.block(S, [(S, Int)]);
    f.finish(
        CUT,
        S,
        Exit::Branch {
            condition: ValueId(0),
            then_: edge(left, &[]),
            else_: edge(right, &[]),
        },
    );
    let len = f.emit(left, S, Int, Op::Length(ValueId(1)));
    f.finish(left, S, Exit::Jump(edge(join, &[len.0])));
    f.finish(right, S, Exit::Jump(edge(join, &[2])));
    f.finish(join, S, Exit::Return(f.param(join, 0)));
    case("branch", f, &[0, 1, 2], 17)
}

fn tail(duplicate: bool) -> Case {
    use IrTy::*;
    let mut f = function(&[String, String], String);
    let header = f.block(S, [(S, String), (S, String)]);
    let back = f.block(S, []);
    f.finish(ENTRY, S, Exit::Jump(edge(header, &[0, 1])));
    f.finish(header, S, Exit::Jump(edge(back, &[])));
    let args = if duplicate { [3, 3] } else { [3, 2] };
    f.finish(back, S, Exit::TailJump(edge(header, &args)));
    let mut c = if duplicate {
        case("duplicate", f, &[3], 8)
    } else {
        case("swap", f, &[2, 3], 16)
    };
    c.point = back;
    c
}

fn views() -> Case {
    use IrTy::*;
    let mut f = function(&[String, Int, Int], Int);
    let view = || Op::View {
        source: ValueId(0),
        start: ValueId(1),
        end: ValueId(2),
    };
    let a = f.emit(ENTRY, S, StrView, view());
    let b = f.emit(ENTRY, S, StrView, view());
    cut(&mut f);
    let x = f.emit(CUT, S, Int, Op::Length(a));
    let y = f.emit(CUT, S, Int, Op::Length(b));
    let sum = f.emit(CUT, S, Int, Op::CheckedAdd(x, y));
    f.finish(CUT, S, Exit::Return(sum));
    case("views", f, &[3, 4], 48)
}

fn handler() -> Case {
    let closure = IrTy::Function(vec![], Box::new(IrTy::Int), Effects::default());
    let body = IrTy::Function(
        vec![],
        Box::new(IrTy::Int),
        Effects {
            operations: [EffectOpId(0)].into(),
            tail: None,
        },
    );
    let mut f = function(&[body, IrTy::String], IrTy::Int);
    cut(&mut f);
    // Only the handler captures v1, shared between two environment fields.
    let env_ty = IrTy::Environment(FnId(1));
    let env = f.emit(
        CUT,
        S,
        env_ty.clone(),
        Op::Environment(FnId(1), vec![ValueId(1); 2]),
    );
    let h = f.emit(CUT, S, closure, Op::Closure(FnId(1), env));
    let v = f.emit(CUT, S, IrTy::Int, Op::Handle(EffectOpId(0), ValueId(0), h));
    f.finish(CUT, S, Exit::Return(v));
    let mut handler = function(&[env_ty], IrTy::Int);
    handler.captures = vec![IrTy::String; 2];
    let s = handler.emit(ENTRY, S, IrTy::String, Op::Capture(ValueId(0), FieldId(1)));
    let len = handler.emit(ENTRY, S, IrTy::Int, Op::Length(s));
    handler.finish(ENTRY, S, Exit::Return(len));
    let mut c = case("handler", f, &[0, 1], 24);
    c.p.functions.push(handler);
    c.p.operations.push(Operation {
        item: named("Ask.get"),
        signature: Some((vec![], IrTy::Int)),
    });
    c
}

// A caller-pinned view is needed after resumption and during cleanup.
// The operation borrows a different owner. Its result does not exist at cut.
fn perform_unwind() -> Case {
    use IrTy::*;
    let mut f = function(&[StrView, String, String], Int);
    f.signature.params[0].local = true;
    let op = EffectOpId(0);
    f.signature.effects.operations.insert(op);
    cut(&mut f);
    let fail = f.block(S, []);
    f.set_unwind(CUT, Some(fail));
    let result = f.emit(CUT, S, Int, Op::Perform(op, vec![ValueId(1)]));
    let n = f.emit(CUT, S, Int, Op::Length(ValueId(0)));
    let sum = f.emit(CUT, S, Int, Op::CheckedAdd(n, result));
    f.finish(CUT, S, Exit::Return(sum));
    for id in [2, 0] {
        f.emit(fail, S, Int, Op::Length(ValueId(id)));
    }
    f.finish(fail, S, Exit::Resume);
    let mut c = case("perform_unwind", f, &[0, 1, 2], 40);
    c.p.operations.push(Operation {
        item: named("Ask"),
        signature: Some((vec![String], Int)),
    });
    c.defers = vec![(0, false), (2, true)];
    c
}

fn cleanup_only() -> Case {
    use IrTy::*;
    let mut f = function(&[String, String, String], Int);
    cut(&mut f);
    let ok = f.block(S, []);
    let fail = f.block(S, []);
    f.set_unwind(CUT, Some(fail));
    // The caller needs v0 again only if the consuming call fails.
    let n = f.emit(
        CUT,
        S,
        Int,
        Op::Call {
            target: Callee::Direct(FnId(1)),
            args: vec![ValueId(0)],
            effects: Effects::default(),
        },
    );
    f.finish(CUT, S, Exit::Jump(edge(ok, &[])));
    f.emit(ok, S, Int, Op::Length(ValueId(1)));
    f.finish(ok, S, Exit::Return(n));
    for v in [2, 1, 0] {
        f.emit(fail, S, Int, Op::Length(ValueId(v)));
    }
    f.finish(fail, S, Exit::Resume);
    let mut callee = function(&[String], Int);
    let n = callee.emit(ENTRY, S, Int, Op::Length(ValueId(0)));
    callee.finish(ENTRY, S, Exit::Return(n));
    let mut c = case("call_unwind", f, &[0, 1, 2], 24);
    c.p.functions.push(callee);
    c.defers = vec![(0, true), (1, false), (2, true)];
    c
}

fn suspension(used: bool, unknown: bool) -> Case {
    use IrTy::*;
    let mut f = function(&[Int], Int);
    let size = f.emit(ENTRY, S, Int, Op::Literal(Literal::Int(1 << 20)));
    let zero = f.emit(ENTRY, S, Int, Op::Literal(Literal::Int(0)));
    let data = f.emit(
        ENTRY,
        S,
        Octets,
        Op::Intrinsic(Intrinsic::DenseFilled, vec![size, zero]),
    );
    cut(&mut f);
    let result = if used {
        let n = f.emit(CUT, S, Int, Op::Intrinsic(Intrinsic::DenseLen, vec![data]));
        f.emit(CUT, S, Int, Op::CheckedAdd(n, ValueId(0)))
    } else {
        ValueId(0)
    };
    f.finish(CUT, S, Exit::Return(result));
    if unknown {
        Case {
            unknown,
            ..case("unknown", f, &[0, 1, 2, 3], 32)
        }
    } else if used {
        case("async_live", f, &[0, 3], 16)
    } else {
        case("async_dead", f, &[0], 8)
    }
}

fn projected() -> Case {
    use IrTy::*;
    let mut f = function(&[Adt(AdtId(0), vec![]), Int], Int);
    cut(&mut f);
    let s = f.emit(CUT, S, String, Op::Field(ValueId(0), FieldId(0)));
    let byte = f.emit(
        CUT,
        S,
        Int,
        Op::Intrinsic(Intrinsic::StrByte, vec![s, ValueId(1)]),
    );
    f.finish(CUT, S, Exit::Return(byte));
    let mut c = case("field_intrinsic", f, &[0, 1], 16);
    c.p.adts.push(crate::ir::Adt {
        named_variants: Vec::new(),
        module: ModuleId(0),
        item: named("R"),
        params: vec![],
        shape: Shape::Record(vec![Field {
            item: named("text"),
            ty: String,
        }]),
        affine: false,
    });
    c
}

fn borrowed() -> Case {
    let mut f = function(&[IrTy::StrView], IrTy::Int);
    f.signature.params[0].local = true;
    cut(&mut f);
    let n = f.emit(CUT, S, IrTy::Int, Op::Length(ValueId(0)));
    f.finish(CUT, S, Exit::Return(n));
    case("borrowed_view", f, &[0], 24)
}

fn actions(list: &[Action]) -> String {
    list.iter()
        .map(|a| {
            let (op, v) = match a {
                Action::Borrow(v) => ("Borrow", v),
                Action::Retain(v) => ("Retain", v),
                Action::Move(v) => ("Move", v),
                Action::Release(v) => ("Release", v),
                Action::EnsureUnique(_) => unreachable!(),
            };
            format!(" {op}(v{})", v.0)
        })
        .collect()
}

// Model one-shot frame ownership, independently of physical slots. The
// predecessor in each fixture defines all initialized values at the cut.
fn events(c: &Case, saved: &Set, heap: &Set) -> Vec<String> {
    let f = &c.p.functions[0];
    let src = &f.blocks[c.point.0 - 1];
    let borrowed =
        |v: ValueId| c.point == CUT && f.signature.params.get(v.0).is_some_and(|p| p.local);
    let mut owned: Vec<_> = src
        .params
        .iter()
        .chain(src.instructions.iter().map(|i| &i.result))
        .map(|d| d.id)
        .filter(|v| heap.contains(v) && !borrowed(*v))
        .collect();
    let captured: Vec<_> = saved.intersection(heap).copied().collect();
    let args: Vec<_> = captured.iter().map(|&v| (v, PassMode::Own)).collect();
    let take = transfer(&mut owned, &args, &Set::new());
    for (&v, &action) in captured.iter().zip(&take) {
        assert_eq!(
            action,
            if borrowed(v) {
                Action::Retain(v)
            } else {
                Action::Move(v)
            }
        );
    }
    let mut events = vec![format!(
        "capture{} discard{}",
        actions(&take),
        actions(&cleanup(&owned))
    )];
    for outcome in ["return", "trap", "drop", "cancel"] {
        let mut frame = Some(captured.clone());
        let mut log = String::new();
        // A stale second completion must see no owners or registrations.
        for _ in 0..2 {
            let Some(mut owners) = frame.take() else {
                continue;
            };
            if matches!(outcome, "return" | "trap") {
                let resumed = transfer(&mut owners, &args, &Set::new());
                assert!(owners.is_empty());
                write!(log, "resume{} ", actions(&resumed)).unwrap();
                owners = captured.clone();
            }
            log += outcome;
            for &(v, err) in c.defers.iter().rev() {
                if !err || outcome != "return" {
                    assert!(owners.contains(&ValueId(v)));
                    write!(log, " {}(v{v})", if err { "errdefer" } else { "defer" }).unwrap();
                }
            }
            let drops = cleanup(&owners);
            assert_eq!(drops.len(), captured.len());
            for v in &captured {
                assert!(drops.contains(&Action::Release(*v)));
            }
            log += &actions(&drops);
        }
        events.push(log);
    }
    events
}

fn staged(c: &Case, verified: &Verified<'_>) -> Vec<String> {
    if matches!(c.name, "handler" | "perform_unwind") {
        // Effects are outside the pinned-read contract (ADR 0287), although
        // the native subset now lowers them.
        assert!(read_only_params(&c.p.functions[0]).is_empty());
    }
    let mut plan = lower_staged(verified).unwrap();
    verify_plan(&plan).unwrap();
    let mut rows = vec![];
    for (i, b) in plan.functions[0].blocks.iter().enumerate() {
        let inputs: Vec<_> = b.inputs.iter().map(|v| v.0).collect();
        rows.push(format!(
            "; block{i} inputs {}",
            serde_json::to_string(&inputs).unwrap()
        ));
        for s in &b.steps {
            rows.push(format!(
                "{} failure{}",
                actions(&s.args),
                actions(&s.failure)
            ));
        }
        for e in &b.exits {
            let target = match e.target {
                Destination::Block(b) => b.0 as isize,
                _ => -1,
            };
            rows.push(format!(
                "; edge {target}{} cleanup{}",
                actions(&e.args),
                actions(&e.cleanup)
            ));
        }
    }
    elide_rc(&mut plan);
    verify_plan(&plan).unwrap();
    match c.name {
        "duplicate" => {
            let edge = &mut plan.functions[0].blocks[2].exits[0];
            assert_eq!(edge.args, [Action::Retain(ValueId(3)); 2]);
            // A TailJump uses the same source-wide mask as an ordinary edge.
            edge.args[1] = Action::Move(ValueId(3));
            edge.cleanup.clear();
            assert_eq!(verify_plan(&plan), Err("repeated edge move"));
        }
        "swap" => assert_eq!(
            plan.functions[0].blocks[2].exits[0].args,
            [Action::Move(ValueId(3)), Action::Move(ValueId(2))]
        ),
        _ => {
            let paths = verify_paths(&plan, FnId(0), 128).unwrap();
            assert!(paths.iter().any(|t| !t.trapped));
            assert!(
                paths
                    .iter()
                    .all(|t| t.allocations + t.retains == t.releases)
            );
            if c.name == "branch" {
                // A free read keeps its slot. Inventing a scratch copy and a
                // matching decrement balances on paper but has no emitter.
                let edge = &mut plan.functions[0].blocks[ENTRY.0].exits[0];
                assert_eq!(edge.explicit, 0);
                edge.args[0] = Action::Retain(ValueId(1));
                edge.cleanup.push(Action::Release(ValueId(1)));
                assert_eq!(verify_plan(&plan), Err("changed implicit slot"));
            }
            if c.name == "call_unwind" {
                // A normal-only last-use pass would move v0 into the call.
                let last = seq::last_uses(&c.p.functions[0]);
                assert!(!last[CUT.0][0].contains(&ValueId(0)));
                assert_eq!(
                    plan.functions[0].blocks[1].steps[0].args,
                    [Action::Borrow(ValueId(0))]
                );
                assert!(
                    paths
                        .iter()
                        .any(|t| t.trapped && t.executed.contains(&(FnId(0), ValueId(7))))
                );
                plan.functions[0].blocks[CUT.0].steps[0].args[0] = Action::Move(ValueId(0));
                assert!(verify_paths(&plan, FnId(0), 128).is_err());
            }
            if c.name == "views" {
                let last = seq::last_uses(&c.p.functions[0]);
                assert!(!last[0][0].contains(&ValueId(0)));
                assert!(last[0][1].contains(&ValueId(0)));
                assert!(
                    paths
                        .iter()
                        .any(|t| !t.trapped && t.allocations == 1 && t.retains == 2)
                );
            }
        }
    }
    rows
}

#[test]
fn shared_liveness_contract() {
    let mut out = String::from(
        "module liveness_corpus\n\n// Generated by SHIKI_BLESS=1 cargo test -p shiki-interpreter --lib shared_liveness_contract -- --test-threads=1\nimport liveness_contract as contract\n",
    );
    for c in [
        diamond(),
        tail(false),
        tail(true),
        views(),
        handler(),
        perform_unwind(),
        cleanup_only(),
        suspension(true, false),
        suspension(false, false),
        suspension(false, true),
        projected(),
        borrowed(),
    ] {
        let verified = crate::ir::verify(&c.p).unwrap();
        let f = &c.p.functions[0];
        let live = seq::live_in(f, |_| true);
        let saved = if c.unknown {
            let src = &f.blocks[c.point.0 - 1];
            src.params
                .iter()
                .chain(src.instructions.iter().map(|i| &i.result))
                .map(|d| d.id)
                .collect()
        } else {
            live[c.point.0].clone()
        };
        assert_eq!(
            saved.iter().map(|v| v.0).collect::<Vec<_>>(),
            c.expected,
            "{}",
            c.name
        );
        let mut bytes = 0;
        let mut heap = Set::new();
        for b in &f.blocks {
            for d in b
                .params
                .iter()
                .chain(b.instructions.iter().map(|i| &i.result))
            {
                let repr = Repr::of(&verified, &d.ty).unwrap();
                if repr.mode(false) == PassMode::Own {
                    heap.insert(d.id);
                }
                if saved.contains(&d.id) {
                    bytes += PointerWidth::Bits64.value(repr).size;
                }
            }
        }
        assert_eq!(bytes, c.bytes);
        println!(
            "{} live={} saved_bytes={bytes} ids={:?}",
            c.name,
            saved.len(),
            c.expected
        );
        let live: Vec<Vec<_>> = live
            .iter()
            .map(|row| row.iter().map(|v| v.0).collect())
            .collect();
        let plan = staged(&c, &verified);
        let events = events(&c, &saved, &heap);
        writeln!(
            out,
            "\n@test fn {}() {{\n  contract.check(contract.Case {{",
            c.name
        )
        .unwrap();
        out += "    core: [\n";
        for line in crate::ir::dump_core(&c.p).lines() {
            writeln!(out, "      {line:?},").unwrap();
        }
        out += "    ].join(\"\\n\") + \"\\n\",\n";
        writeln!(
            out,
            "    point: {}, unknown: {}, defers: {:?},",
            c.point.0, c.unknown, c.defers
        )
        .unwrap();
        writeln!(
            out,
            "    live: {live:?}, saved: {:?}, bytes: {bytes},",
            c.expected
        )
        .unwrap();
        for (key, values) in [("plan", plan), ("events", events)] {
            writeln!(out, "    {key}: [").unwrap();
            for value in values {
                writeln!(out, "      {value:?},").unwrap();
            }
            out += "    ],\n";
        }
        out += "  })\n}\n";
    }
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../compiler/liveness_corpus.shiki");
    if std::env::var("SHIKI_BLESS").as_deref() == Ok("1") {
        std::fs::write(&path, &out).unwrap();
    }
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        out,
        "stale liveness corpus"
    );
}
