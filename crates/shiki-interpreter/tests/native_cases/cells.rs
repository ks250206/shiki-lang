//! Core of programs with containers and cells. The seed frontend links the
//! containers from the prelude, but has no cells. Stage 2 has.
use shiki_interpreter::{
    check, ir,
    ir::{
        EffectOpId, IrTy,
        core::{Callee, Function, Op},
    },
};
use shiki_syntax::{Program, load_package_with, parse};

pub fn load(src: &str) -> Program {
    let linked = ["Map[", "Set[", "BinaryHeap[", ".sort_by_key("];
    let ast = if linked.iter().any(|c| src.contains(c)) {
        let prelude = [ir::prelude::MODULE.into()];
        let name = |_, name: &str| (0, name.into());
        let load = |_, _: &str, _| Ok(ir::prelude::stage0().into());
        load_package_with(src, &prelude, name, load)
    } else {
        parse(src)
    };
    ast.unwrap_or_else(|e| panic!("{e:?}\n{src}"))
}

/// The text with a record in place of its cells. Every token keeps its place,
/// for the sake of the diagnostics.
fn stand_in(src: &str) -> String {
    let mut text = src.to_string();
    for (from, to) in [
        ("effects { State }", "                 "),
        (", State }", "        }"),
        ("Cell.new(", "slot_new("),
        ("Cell[Int]", "Slot     "),
    ] {
        assert_eq!(from.len(), to.len());
        text = text.replace(from, to);
    }
    text + "
struct Slot { value: Int }
fn slot_new(n: Int) -> Slot { Slot { value: n } }
impl Slot {
  fn get(self: Self) -> Int { 0 }
  fn set(self: Self, n: Int) {}
}
"
}

pub struct Seed {
    text: String,
    ast: Program,
    cells: bool,
}

impl Seed {
    pub fn new(src: &str) -> Self {
        let cells = src.contains("Cell[");
        let text = if cells {
            stand_in(src)
        } else {
            src.to_string()
        };
        Self {
            ast: load(&text),
            text,
            cells,
        }
    }

    pub fn core(&self) -> ir::Program<Function> {
        let fail = |e: &dyn std::fmt::Debug| -> ! { panic!("{e:?}\n{}", self.text) };
        let checked = check(&self.ast).unwrap_or_else(|e| fail(&e));
        let core = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE);
        let core = core.unwrap_or_else(|e| fail(&e));
        if self.cells { with_cells(&core) } else { core }
    }
}

/// Let the record of [`stand_in`] be a cell of an integer, as in Stage 2.
fn with_cells(p: &ir::Program<Function>) -> ir::Program<Function> {
    let cell = p.adts.iter().position(|a| a.item.name == "Slot").unwrap();
    let ty = |args| IrTy::Adt(ir::AdtId(cell), args);
    let [old, new] = [ty(vec![]), ty(vec![IrTy::Int])].map(|ty| {
        let text = serde_json::to_string(&ty).unwrap();
        assert!(text.starts_with("{\"Adt\""), "{text}");
        text
    });
    let text = serde_json::to_string(p).unwrap().replace(&old, &new);
    let mut p: ir::Program<Function> = serde_json::from_str(&text).unwrap();
    let adt = &mut p.adts[cell];
    adt.params = vec![ir::Named {
        name: "T".into(),
        ..adt.item.clone()
    }];
    adt.item.name = "$Cell".into();
    let ir::Shape::Record(fields) = &mut adt.shape else {
        unreachable!()
    };
    fields[0].ty = IrTy::Param(ir::TypeParamId(0));

    let first = p.operations.len();
    let names = ["get", "set"];
    for name in names {
        let item = ir::Named {
            name: format!("$cell.{name}"),
            span: Default::default(),
        };
        p.operations.push(ir::Operation {
            item,
            signature: None,
        });
    }
    let kind = |f: &Function| {
        let name = f.signature.item.name.strip_prefix("Slot.")?;
        names.iter().position(|n| *n == name)
    };
    let kinds: Vec<_> = p.functions.iter().map(kind).collect();
    // No closure of these programs touches a cell.
    let mut touch: Vec<_> = kinds.iter().map(Option::is_some).collect();
    loop {
        let calls = |f: &Function| {
            let mut code = f.blocks.iter().flat_map(|b| &b.instructions);
            code.any(|i| matches!(&i.op, Op::Call { target: Callee::Direct(g), .. } if touch[g.0]))
        };
        let next: Vec<_> = p.functions.iter().map(calls).collect();
        let next: Vec<_> = touch.iter().zip(next).map(|(a, b)| *a || b).collect();
        if next == touch {
            break;
        }
        touch = next;
    }
    let ops = [EffectOpId(first), EffectOpId(first + 1)];
    for (n, f) in p.functions.iter_mut().enumerate() {
        if touch[n] {
            f.signature.effects.operations.extend(ops);
        }
        for i in f.blocks.iter_mut().flat_map(|b| &mut b.instructions) {
            let Op::Call {
                target: Callee::Direct(g),
                args,
                effects,
                ..
            } = &mut i.op
            else {
                continue;
            };
            if let Some(kind) = kinds[g.0] {
                i.op = Op::Perform(ops[kind], std::mem::take(args));
            } else if touch[g.0] {
                effects.operations.extend(ops);
            }
        }
    }
    p
}
