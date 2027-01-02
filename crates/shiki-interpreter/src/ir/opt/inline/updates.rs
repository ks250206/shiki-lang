//! `Map.update`, `Map.upsert` and `Map.update_or` with a small closure (#1268).
//!
//! The prelude reads the entry, calls the closure and writes the entry back.
//! Expanded into the caller, the body of the closure needs neither a frame nor
//! an environment, and the emitter pairs the read with the write
//! (`slots/probes.rs`), so both share one probe of the table. The ordinary
//! expansion leaves these functions alone: with a closure that stays a call,
//! the prelude function is the one that shares the probe.
use super::*;

/// The size of a closure that is worth a copy.
const BODY: usize = SITE / 2;

fn updates(f: &Function) -> bool {
    matches!(
        f.prelude_item(),
        Some((_, "map_update" | "map_upsert" | "map_update_or"))
    )
}

/// Whether the probe of the read still holds after `f`. A call, an effect, a
/// handler or a loop would end it in the caller, as `Probes::analyze` tells.
fn keeps_probe(f: &Function) -> bool {
    f.signature.effects == crate::ir::Effects::default()
        && !f.blocks.is_empty()
        && !f.signature.params.iter().any(|p| p.local)
        && weigh(f, BODY) <= BODY
        && f.blocks.iter().all(|b| {
            b.unwind.is_none()
                && !matches!(b.terminator.as_ref().unwrap().kind, Exit::TailJump(_))
                && b.instructions.iter().all(|i| {
                    !matches!(i.op, Op::Call { .. }) && i.op.behavior() != Behavior::Effectful
                })
        })
        && !cyclic_blocks(f).contains(&true)
}

/// In a function with a dynamic scope, the slot for a probe holds the handler
/// of an operation instead. The emitter decides this in the same way.
fn has_scope(p: &Program<Function>, f: &Function) -> bool {
    let mut code = f.blocks.iter().flat_map(|b| &b.instructions);
    code.any(|i| match i.op {
        Op::Handle(..) | Op::HandleGroup(..) => true,
        Op::Perform(id, _) => p.operations[id.0].handleable(),
        _ => false,
    })
}

/// The callee and the closure of an update that can expand at logical `depth`.
fn site(
    p: &Program<Function>,
    known: &Known,
    op: &Op,
    depth: usize,
) -> Option<(FnId, FnId, Option<ValueId>)> {
    let Op::Call {
        target: Callee::Direct(id),
        args,
        ..
    } = op
    else {
        return None;
    };
    let callee = &p.functions[id.0];
    if !updates(callee) || op.behavior() == Behavior::Effectful {
        return None;
    }
    let call = Op::Call {
        target: Callee::Closure(*args.last()?),
        args: vec![],
        effects: crate::ir::Effects::default(),
    };
    let (body, env) = known.resolve(p, &call)?;
    let f = &p.functions[body.0];
    let inner = (0..f.blocks.len()).map(|b| f.inline_path(b).len()).max()?;
    // The emitter knows some functions by their name, e.g. the optimization
    // barrier of `std.bench`. Like other calls, one through a closure keeps them.
    (!reserved(p, f) && keeps_probe(f) && depth + 2 + inner <= DEPTH).then_some((*id, body, env))
}

/// What the copies of `callee` and of `body` at each of its closure calls cost.
fn price(callee: &Function, body: &Function) -> usize {
    let code = callee.blocks.iter().flat_map(|b| &b.instructions);
    let copies = code.filter(|i| closure_call(i)).count();
    weigh(callee, usize::MAX) + copies * weigh(body, usize::MAX)
}

fn closure_call(i: &Instruction) -> bool {
    matches!(
        i.op,
        Op::Call {
            target: Callee::Closure(_),
            ..
        }
    )
}

/// Report every update of `caller` again. Its last ordinary copy may never
/// return, and so end a loop that the refusals still name.
fn resurvey(p: &Program<Function>, caller: usize, loops: &[usize]) {
    let f = &p.functions[caller];
    refusal::retract(Pass::Inline, caller, |name| {
        let mut all = p.functions.iter();
        all.any(|g| updates(g) && g.signature.item.name == name)
    });
    let mut known = Known::default();
    known.record(p, &f.blocks);
    let live = dce::reachable_blocks(f);
    for (b, block) in f.blocks.iter().enumerate().filter(|(b, _)| live[*b]) {
        for i in &block.instructions {
            let Some((id, _)) = known.resolve(p, &i.op) else {
                continue;
            };
            let callee = &p.functions[id.0];
            if updates(callee) {
                let reason = if loops[b] == 0 && library(f) {
                    unvisited(f)
                } else {
                    "callee-reserved"
                };
                let site = || (loops[b] > 0, callee.signature.item.name.clone());
                refusal::refuse(Pass::Inline, reason, site);
            }
        }
    }
}

impl Expansion<'_> {
    /// Expand updates with what the ordinary calls left of every budget, which
    /// also made the closures as large as they get. As there, the deepest loops
    /// of the module come first, and a library call that runs once stays.
    pub(super) fn updates(
        &mut self,
        p: &mut Program<Function>,
        post: &[usize],
        closed: &[bool],
    ) -> bool {
        let mut visits = Vec::new();
        for &caller in post.iter().filter(|&&caller| !closed[caller]) {
            // As in `grow`. The report of such a caller blames its budget.
            if self.rooms[caller].budget == 0 {
                continue;
            }
            let f = &p.functions[caller];
            let called = |op: &Op| matches!(op, Op::Call { target: Callee::Direct(id), .. } if updates(&p.functions[id.0]));
            if blocks_with(f, called).next().is_none() || has_scope(p, f) {
                continue;
            }
            let loops = self.loops(p, caller);
            if refusal::enabled() {
                resurvey(p, caller, &loops);
            }
            let mut depths: BTreeSet<_> = blocks_with(f, called).map(|b| loops[b]).collect();
            if library(f) {
                depths.remove(&0);
            }
            visits.extend(depths.into_iter().map(|depth| Visit { caller, depth }));
        }
        visits.sort_by_key(|visit| std::cmp::Reverse(visit.depth));
        let mut changed = false;
        for visit in &visits {
            changed |= self.update(p, visit);
        }
        changed
    }

    /// Expand the updates of a visit that fit into the budgets.
    fn update(&mut self, p: &mut Program<Function>, &Visit { caller, depth }: &Visit) -> bool {
        let loops = self.loops(p, caller);
        let original = &p.functions[caller];
        let shared = usize::from(shared(original));
        let mut f = clone_function(original);
        let mut known = Known::default();
        known.record(p, &f.blocks);
        let live = dce::reachable_blocks(&f).into_iter().zip(loops.iter());
        let mut chosen: Vec<_> = live.map(|(live, &own)| live && own == depth).collect();
        let definitions = f
            .blocks
            .iter()
            .map(|b| b.params.len() + b.instructions.len());
        let mut next = definitions.sum();
        let mut bi = 0;
        while bi < f.blocks.len() {
            let path = f.inline_path(bi).len();
            for at in 0..f.blocks[bi].instructions.len() {
                if !chosen[bi] {
                    break;
                }
                let op = &f.blocks[bi].instructions[at].op;
                let Some((callee, body, env)) = site(p, &known, op, path) else {
                    continue;
                };
                let (function, body_function) = (&p.functions[callee.0], &p.functions[body.0]);
                let price = price(function, body_function);
                let name = &function.signature.item.name;
                // `resurvey` refused exactly this call.
                refusal::overturn(Pass::Inline, caller, "callee-reserved", depth > 0, name);
                if let Err(reason) = self.charge(caller, shared, depth > 0, price) {
                    refusal::refuse(Pass::Inline, reason, || (depth > 0, name.clone()));
                    continue;
                }
                refusal::accept(Pass::Inline);
                let base = f.blocks.len();
                splice(&mut f, bi, at, Some(callee), function, None, &mut next);
                // Every closure call of the copy is a call of this closure.
                for b in base..base + function.blocks.len() {
                    if let Some(at) = f.blocks[b].instructions.iter().position(closure_call) {
                        splice(&mut f, b, at, Some(body), body_function, env, &mut next);
                    }
                }
                chosen.resize(f.blocks.len(), true);
                break;
            }
            bi += 1;
        }
        if f.blocks.len() == original.blocks.len() {
            return false;
        }
        known.record(p, &f.blocks);
        simplify_closures(&mut f, &known, p);
        if !dce::eliminate_function_unreachable_blocks(&mut f) {
            compact_function(&mut f);
        }
        self.loops[caller] = None;
        p.functions[caller] = f;
        true
    }

    /// Take `price` from the growth of the caller and from the module, or from
    /// neither. The reserve of the module is for calls in loops here: no update
    /// is tiny. The work of the caller pays for ordinary calls alone: a loop that
    /// they fill, as in Distance::NGram, still has to share its probes.
    fn charge(
        &mut self,
        caller: usize,
        shared: usize,
        looped: bool,
        price: usize,
    ) -> Result<(), Reason> {
        let room = &mut self.rooms[caller];
        let remaining = &mut self.budgets[shared];
        let reserve = if shared == 1 || looped {
            0
        } else {
            self.limits[shared] / RESERVE
        };
        if price > room.growth {
            return Err("caller-growth");
        }
        if price > *remaining {
            return Err("module-budget");
        }
        if price > remaining.saturating_sub(reserve) {
            return Err("module-reserve");
        }
        room.growth -= price;
        *remaining -= price;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use crate::{check, ir::prelude};

    use super::*;

    /// The optimized program and the report of its passes. `barrier` takes the
    /// name of the optimization barrier.
    fn reported(src: &str) -> (Program<Function>, Value) {
        let ast = shiki_syntax::load_package_with(
            src,
            &[prelude::MODULE.into()],
            |_, name| (0, name.into()),
            |_, _, _| Ok(prelude::stage0().into()),
        )
        .unwrap();
        let checked = check(&ast).unwrap();
        let mut p =
            crate::ir::lower_checked_to_core_with(&checked, crate::ir::Extensions::NATIVE).unwrap();
        for f in &mut p.functions {
            if f.signature.item.name == "barrier" {
                f.signature.item.name = "std.bench::black_box".into();
            }
        }
        let (_, text) = refusal::capture(|| {
            let report = verify_aot(&mut p, &OptConfig::all()).unwrap().report();
            refusal::scope(report).finish();
        });
        (p, serde_json::from_str(&text).unwrap())
    }

    /// The refused updates of a function: reason, whether in a loop, and count.
    fn refused(r: &Value, name: &str) -> Vec<(String, bool, u64)> {
        let mut all = r["functions"].as_array().unwrap().iter();
        let f = all.find(|f| f["pass"] == "inline" && f["function"] == name);
        let sites = f.map(|f| f["refusals"].as_array().unwrap().iter());
        let sites = sites.into_iter().flatten();
        sites
            .filter(|x| x["subject"].as_str().unwrap().ends_with("::map_upsert"))
            .map(|x| {
                let reason = x["reason"].as_str().unwrap().to_owned();
                let looped = x["loop"].as_bool().unwrap();
                (reason, looped, x["count"].as_u64().unwrap())
            })
            .collect()
    }

    /// The calls left in `run`: of closures, and of each prelude function.
    fn calls(body: &str) -> (usize, Vec<String>) {
        let src = format!(
            "fn opaque(n: Int) -> Int {{ if n < 2 {{ n }} else {{ opaque(n - 2) }} }}
fn run(mut m: Map[Int, Int], n: Int, f: fn(Int) -> Int) -> Map[Int, Int] {{
  for i in 0..<n {{ {body} }}
  m
}}
fn main() effects {{ Console }} {{
  let m: Map[Int, Int] = Map.new()
  println(run(run(m, 3, opaque), 3, fn(x: Int) {{ x }}))
}}"
        );
        let (p, _) = reported(&src);
        let f = p.functions.iter().find(|f| f.signature.item.name == "run");
        let (mut closures, mut names) = (0, vec![]);
        for i in f.unwrap().blocks.iter().flat_map(|b| &b.instructions) {
            match &i.op {
                Op::Closure(..)
                | Op::Environment(..)
                | Op::Call {
                    target: Callee::Closure(_),
                    ..
                } => closures += 1,
                Op::Call {
                    target: Callee::Direct(id),
                    ..
                } => names.extend(p.functions[id.0].prelude_item().map(|(_, n)| n.to_owned())),
                _ => {}
            }
        }
        names.sort();
        (closures, names)
    }

    #[test]
    fn a_small_closure_leaves_one_read_and_its_writes() {
        for (body, writes) in [
            ("m = m.upsert(i, 1, fn(c: Int) { c + 1 })", 2),
            ("m = m.upsert(i, 1, fn(c: Int) { c * n + i })", 2),
            (
                "m = m.update(i, fn(c: Int) { if c > i { c } else { i } })",
                1,
            ),
        ] {
            let (closures, names) = calls(body);
            assert_eq!(closures, 0, "{body}");
            let count = |name| names.iter().filter(|n| *n == name).count();
            assert_eq!(count("map_insert"), writes, "{body}: {names:?}");
            assert_eq!(count("map_get") + count("tree_get"), 1, "{body}: {names:?}");
            assert_eq!(names.len(), writes + 1, "{body}: {names:?}");
        }
    }

    #[test]
    fn a_closure_that_ends_the_probe_stays_a_call() {
        for body in [
            "m = m.upsert(i, 1, f)",
            "m = m.upsert(i, 1, fn(c: Int) { opaque(c) })",
            "m = m.upsert(i, 1, fn(c: Int) { let mut s = c\nfor k in 0..<n { s = s + k }\ns })",
        ] {
            let (_, names) = calls(body);
            assert_eq!(names, ["map_upsert"], "{body}");
        }
    }

    #[test]
    fn the_optimization_barrier_stays_a_call() {
        for (name, kept) in [("plain", vec![]), ("barrier", vec![(true, 1)])] {
            let (p, r) = reported(&format!(
                "fn {name}(n: Int) -> Int {{ n }}
fn run(mut m: Map[Int, Int], n: Int) -> Map[Int, Int] {{
  for i in 0..<n {{ m = m.upsert(i, 1, {name}) }}
  m
}}
fn main() effects {{ Console }} {{ println(run(Map.new(), 3)) }}"
            ));
            let sites: Vec<_> = refused(&r, "run");
            let expected = kept.into_iter();
            let expected = expected.map(|(looped, n)| ("callee-reserved".to_owned(), looped, n));
            assert_eq!(sites, expected.collect::<Vec<_>>(), "{name}");
            assert_eq!(left(&p, "run"), sites.len(), "{name}");
        }
    }

    /// The updates that are still calls.
    fn left(p: &Program<Function>, name: &str) -> usize {
        let named = p.functions.iter().filter(|f| f.signature.item.name == name);
        let code = named.flat_map(|f| &f.blocks).flat_map(|b| &b.instructions);
        code.filter(|i| matches!(i.op, Op::Call { target: Callee::Direct(id), .. } if updates(&p.functions[id.0])))
            .count()
    }

    #[test]
    fn an_expanded_update_leaves_the_refusals_of_the_others() {
        let small = "fn(c: Int) { c + 1 }";
        let large = "fn(c: Int) { opaque(c) }";
        for (hot, cold) in [(large, small), (small, large)] {
            let (p, r) = reported(&format!(
                "fn opaque(n: Int) -> Int {{ if n < 2 {{ n }} else {{ opaque(n - 2) }} }}
fn run(mut m: Map[Int, Int], n: Int) -> Map[Int, Int] {{
  for i in 0..<n {{ m = m.upsert(i, 1, {hot}) }}
  m.upsert(n, 1, {cold})
}}
fn main() effects {{ Console }} {{ println(run(Map.new(), 3)) }}"
            ));
            let kept = ("callee-reserved".to_owned(), hot == large, 1);
            assert_eq!(refused(&r, "run"), [kept]);
            assert_eq!(left(&p, "run"), 1);
        }
    }

    /// The copy of `stop` ends the loop around the first update.
    #[test]
    fn a_loop_that_ends_leaves_no_refusal_behind() {
        let (p, r) = reported(
            "fn opaque(n: Int) -> Int { if n < 2 { n } else { opaque(n - 2) } }
fn stop(x: Int) -> Int { panic(\"stop\") }
fn run(mut m: Map[Int, Int], n: Int) -> Map[Int, Int] {
  let mut s = 0
  for i in 0..<n {
    m = m.upsert(i, s, fn(c: Int) { c + 1 })
    s = s + stop(i)
  }
  m.upsert(n, 1, fn(c: Int) { opaque(c) })
}
fn main() effects { Console } { println(run(Map.new(), 3)) }",
        );
        assert_eq!(
            refused(&r, "run"),
            [("callee-reserved".to_owned(), false, 1)]
        );
        assert_eq!(left(&p, "run"), 1);
    }

    /// `hot` functions with an update in a loop, after `cold` ones that update
    /// once. The budget of the program and its updates that are still calls.
    fn spent(cold: usize, hot: usize) -> ([usize; 2], [usize; 2], Value) {
        let update = "m = m.upsert(n, 1, fn(c: Int) { c + 1 })";
        let mut src = "fn main() {}\n".to_owned();
        for (count, name, body) in [
            (cold, "cold", update.to_owned()),
            (hot, "hot", format!("for _ in 0..<n {{ {update} }}")),
        ] {
            for k in 0..count {
                src += &format!(
                    "fn {name}{k}(mut m: Map[Int, Int], n: Int) -> Map[Int, Int] {{\n  {body}\n  m\n}}\n"
                );
            }
        }
        let (p, r) = reported(&src);
        let budget = &r["budgets"]["inline-program"];
        let budget = ["spent", "limit"].map(|k| budget[k].as_u64().unwrap() as usize);
        let calls = [("cold", cold), ("hot", hot)]
            .map(|(name, n)| (0..n).map(|k| left(&p, &format!("{name}{k}"))).sum());
        (budget, calls, r)
    }

    #[test]
    fn updates_share_the_budget_of_the_module() {
        let ([price, _], calls, _) = spent(0, 1);
        assert_eq!(calls, [0, 0]);
        assert!(price > 0);

        // Updates in loops may take everything.
        let ([all, limit], [_, hot], r) = spent(0, 256);
        assert_eq!(all, (256 - hot) * price);
        assert!(all <= limit && limit - all < price, "{all} of {limit}");
        let kept = refused(&r, "hot255");
        assert_eq!(kept, [("module-budget".to_owned(), true, 1)]);

        // The others leave the reserve, and come last in any order.
        let ([all, limit], [cold, hot], r) = spent(224, 32);
        assert_eq!(hot, 0);
        assert_eq!(all, (256 - cold) * price);
        let open = limit - limit / RESERVE;
        assert!(all <= open && open - all < price, "{all} of {limit}");
        let kept = refused(&r, "cold223");
        assert_eq!(kept, [("module-reserve".to_owned(), false, 1)]);
    }

    #[test]
    fn updates_share_the_growth_of_their_caller() {
        let ([price, _], ..) = spent(0, 1);
        let run = |calls: usize| {
            let step = "  s = mix(s)\n".repeat(calls);
            let sites = "  m = m.upsert(s, 1, fn(c: Int) { c + 1 })\n".repeat(40);
            let (p, r) = reported(&format!(
                "fn mix(x: Int) -> Int {{ if x > 9 {{ x * 3 - 9 }} else {{ x * 5 + 1 }} }}
fn run(mut m: Map[Int, Int], mut s: Int) -> Map[Int, Int] {{
{step}{sites}  m
}}
fn main() {{}}"
            ));
            let spent = r["budgets"]["inline-program"]["spent"].as_u64().unwrap() as usize;
            (spent, 40 - left(&p, "run"), refused(&r, "run"))
        };
        let (alone, most, _) = run(0);
        assert_eq!(alone, most * price);
        assert!(0 < most && alone <= GROWTH && GROWTH - alone < price);
        // What other calls of the function cost is gone.
        let (both, fewer, kept) = run(5);
        assert!(
            0 < fewer && fewer < most && both <= GROWTH,
            "{fewer} of {most}"
        );
        assert_eq!(
            kept,
            [("caller-growth".to_owned(), false, 40 - fewer as u64)]
        );
    }
}
