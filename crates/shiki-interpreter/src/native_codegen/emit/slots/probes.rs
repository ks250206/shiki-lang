//! Map probes on verified Core. Calls still execute at their original sites,
//! with their original transfers, unwind edges and argument evaluation order.
use super::*;
use crate::ir::{opt::cse::pure, seq};
use std::collections::HashMap;

fn call<'a>(p: &'a Program<Function>, op: &'a Op) -> Option<(&'a str, &'a [ValueId])> {
    let Op::Call {
        target: Callee::Direct(id),
        args,
        ..
    } = op
    else {
        return None;
    };
    Some((p.functions[id.0].prelude_item()?.1, args))
}

// Only the library's pure UTF-8 decoders can supply a text key. Check
// both the argument layout and the exact niche Result before projecting
// the Bytes record. Invalid UTF-8 and unpacked Int lanes call the original
// function with unchanged arguments.
fn byte_key(p: &Program<Function>, op: &Op, repr: Repr) -> Option<i64> {
    let Op::Call {
        target: Callee::Direct(id),
        ..
    } = op
    else {
        return None;
    };
    let sig = &p.functions[id.0].signature;
    let [arg] = sig.params.as_slice() else {
        return None;
    };
    if repr != Repr::UnboxedResult
        || sig.effects != ir::Effects::default()
        || !matches!(&sig.result, IrTy::Adt(id, args)
            if abi::is_builtin_result_adt(&p.adts[id.0]) && args == &[IrTy::String, IrTy::String])
    {
        return None;
    }
    match (sig.item.name.as_str(), &arg.ty) {
        ("std.bytes::from_utf8" | "std.octets::array_text", IrTy::Array(t)) if **t == IrTy::Int => {
            Some(12)
        }
        ("std.octets::Bytes.to_utf8" | "std.octets::decode", IrTy::Adt(id, _))
            if p.adts[id.0].item.name == "std.octets::Bytes"
                && matches!(&p.adts[id.0].shape, Shape::Record(fields)
                    if matches!(fields.as_slice(), [field] if field.ty == IrTy::Octets)) =>
        {
            Some(13)
        }
        _ => None,
    }
}

// A trim whose result is only a key. Like kernel 10 it keeps a view of its
// operand, whatever the size of the buffer, and the insertion detaches it.
fn trim_key(name: &str) -> Option<i64> {
    Some(match name {
        "string_trim" => 57,
        "string_trim_start" => 58,
        "string_trim_end" => 59,
        _ => return None,
    })
}

#[derive(Default)]
pub(super) struct Probes {
    pub paired: BTreeSet<ValueId>,
    pub slices: BTreeMap<ValueId, i64>,
    /// Entire substring-to-key chains, excluding joins and back edges.
    pub chains: BTreeMap<ValueId, BTreeSet<ValueId>>,
}

impl Probes {
    pub fn analyze(
        p: &Program<Function>,
        f: &Function,
        plan: &abi::Frame,
        kernels: &BTreeMap<ValueId, i64>,
        scratch_free: bool,
        order: &[usize],
    ) -> Self {
        let mut out = Self::default();
        if !f.blocks.iter().flat_map(|b| &b.instructions).any(|inst| {
            matches!(
                call(p, &inst.op),
                Some((
                    "map_get"
                        | "tree_get"
                        | "map_get_or"
                        | "map_contains_key"
                        | "set_contains"
                        | "map_insert"
                        | "map_put"
                        | "set_insert"
                        | "string_substring"
                        | "string_trim"
                        | "string_trim_start"
                        | "string_trim_end",
                    _
                ))
            )
        }) {
            return out;
        }
        let mut substrings = Vec::new();
        let mut trims = Vec::new();
        // In these prelude bodies the one entry probe dominates both arms
        // of the match, including the callback. A nested call has its own
        // frame. No user function can opt in by using the same short name.
        let update = matches!(
            f.prelude_item().map(|(_, name)| name),
            Some("map_update" | "map_upsert" | "map_update_or")
        );
        // Reverse postorder handles inlined continuations that branch to
        // lower-numbered blocks. Cut cycles and exceptional entries. The
        // same read must reach a join from every remaining predecessor.
        // Keep the stricter single-predecessor rule for substring loans.
        let mut rank = vec![usize::MAX; f.blocks.len()];
        for (i, &bi) in order.iter().enumerate() {
            rank[bi] = i;
        }
        let mut pred = vec![Vec::new(); f.blocks.len()];
        let mut barriers = BTreeSet::from([0]);
        for (bi, b) in f.blocks.iter().enumerate() {
            if let Some(handler) = b.unwind {
                barriers.insert(handler.0);
            }
            let exit = &b.terminator.as_ref().unwrap().kind;
            for e in ir::opt::cse::edges(exit) {
                if rank[e.target.0] <= rank[bi] || matches!(exit, Exit::TailJump(_)) {
                    barriers.insert(e.target.0);
                }
                pred[e.target.0].push((bi, e));
            }
        }
        let mut outgoing = vec![None; f.blocks.len()];
        let mut aliases = HashMap::new();
        // After fusion the read is tree_get(m.root, key). Track the
        // projection separately: m.root and m are not SSA aliases.
        let mut roots = HashMap::new();
        for &bi in order {
            let block = &f.blocks[bi];
            let incoming = &pred[bi];
            let mut read = None;
            if !barriers.contains(&bi)
                && let Some(&(first, _)) = incoming.first()
            {
                read = outgoing[first]
                    .filter(|r| incoming.iter().all(|&(i, _)| outgoing[i] == Some(*r)));
                // Switch payloads precede explicit arguments. A parameter
                // identifies an existing SSA value only on unanimous edges.
                for (n, param) in block.params.iter().rev().enumerate() {
                    let arg = |e: &ir::core::Edge| {
                        let v = e.args.get(e.args.len().checked_sub(n + 1)?)?;
                        Some(*aliases.get(v).unwrap_or(v))
                    };
                    if let Some(v) = arg(incoming[0].1)
                        && incoming.iter().all(|(_, e)| arg(e) == Some(v))
                    {
                        aliases.insert(param.id, v);
                    }
                }
            }
            let resolve = |v| aliases.get(&v).copied().unwrap_or(v);
            let mut writes = Vec::new();
            for inst in &block.instructions {
                let id = inst.result.id;
                match call(p, &inst.op) {
                    Some(("string_substring", [_, _, _]))
                        if plan.values[&id] == Repr::NicheOption =>
                    {
                        read = None;
                        substrings.push((id, 10));
                    }
                    Some((name, [_])) if let Some(kernel) = trim_key(name) => {
                        read = None;
                        trims.push((id, kernel));
                    }
                    None if let Some(kernel) = byte_key(p, &inst.op, plan.values[&id]) => {
                        read = None;
                        substrings.push((id, kernel));
                    }
                    None if let Op::Field(m, field) = inst.op
                        && field.0 == 0 =>
                    {
                        roots.insert(id, resolve(m));
                    }
                    Some(("tree_get", &[root, k])) if scratch_free && kernels.contains_key(&id) => {
                        read = roots.get(&resolve(root)).map(|&m| (m, resolve(k), id));
                    }
                    Some(("map_get" | "map_contains_key" | "set_contains", &[m, k]))
                        if scratch_free && kernels.contains_key(&id) =>
                    {
                        read = Some((resolve(m), resolve(k), id));
                    }
                    Some(("map_insert" | "map_put", &[m, k, _]) | ("set_insert", &[m, k]))
                        if scratch_free =>
                    {
                        if let Some((map, key, get)) = read
                            && map == resolve(m)
                            && kernels.contains_key(&id)
                        {
                            let k = resolve(k);
                            if key == k {
                                out.paired.extend([get, id]);
                            } else {
                                writes.push((key, k, get, id));
                            }
                        }
                        read = None;
                    }
                    // The prelude callback has its own frame. Option
                    // projection cannot edit the map or touch our scratch.
                    Some((
                        "option_unwrap" | "option_unwrap_or" | "option_unwrap_or_default",
                        _,
                    )) => {}
                    _ if update
                        && matches!(
                            inst.op,
                            Op::Call {
                                target: Callee::Closure(_),
                                ..
                            }
                        ) => {}
                    _ if matches!(inst.op, Op::Call { .. })
                        || inst.op.behavior() == ir::core::Behavior::Effectful =>
                    {
                        read = None;
                    }
                    _ => {}
                }
            }
            outgoing[bi] = read;
            if !writes.is_empty() {
                // Repeated scalar expressions such as i % 997 have distinct
                // IDs. Only deterministic operations share a class. Calls
                // (including two calls with identical arguments) never do.
                let mut known = HashMap::new();
                let mut classes = HashMap::new();
                for inst in &block.instructions {
                    if let Some(op) = pure(&inst.op) {
                        let id = inst.result.id;
                        let args: Vec<_> = seq::operands(&inst.op)
                            .into_iter()
                            .map(|v| classes.get(&v).copied().unwrap_or(v))
                            .collect();
                        classes.insert(id, *known.entry((op, args)).or_insert(id));
                    }
                }
                for (a, b, get, put) in writes {
                    if classes.get(&a).unwrap_or(&a) == classes.get(&b).unwrap_or(&b) {
                        out.paired.extend([get, put]);
                    }
                }
            }
        }
        // A trim inside the chain of a substring belongs to that chain.
        substrings.append(&mut trims);
        if !substrings.is_empty() {
            let mut blocked = barriers;
            blocked.extend((0..pred.len()).filter(|&i| pred[i].len() != 1 || pred[i][0].0 >= i));
            out.slice_keys(p, f, plan, substrings, &blocked);
        }
        out
    }

    // Follow only the explicit Option/WgOr projections and plain SSA
    // forwarding jumps. Any other consumer (including an escaping value,
    // a closure capture or the value argument of insert) requires text_part.
    fn slice_keys(
        &mut self,
        p: &Program<Function>,
        f: &Function,
        plan: &abi::Frame,
        substrings: Vec<(ValueId, i64)>,
        blocked: &BTreeSet<usize>,
    ) {
        #[derive(Clone, Copy)]
        enum Use {
            Key,
            Forward(ValueId),
            Kernel(ValueId, i64),
            Escape,
        }
        let mut uses: HashMap<ValueId, Vec<Use>> = HashMap::new();
        let joins: BTreeSet<_> = blocked
            .iter()
            .flat_map(|&n| f.blocks[n].params.iter().map(|p| p.id))
            .collect();
        for block in &f.blocks {
            for inst in &block.instructions {
                let callee = call(p, &inst.op);
                for (i, v) in seq::operands(&inst.op).into_iter().enumerate() {
                    let kind = match (callee, i) {
                        (Some(("option_unwrap", [_])), 0) => Use::Kernel(inst.result.id, 11),
                        (Some((name, [_])), 0) if let Some(kernel) = trim_key(name) => {
                            Use::Kernel(inst.result.id, kernel)
                        }
                        (Some(("result_unwrap", [_])), 0) => Use::Forward(inst.result.id),
                        (
                            Some((
                                "map_get" | "tree_get" | "map_get_or" | "map_contains_key"
                                | "map_insert" | "map_put" | "map_update" | "map_upsert"
                                | "map_update_or" | "map_remove" | "set_contains" | "set_insert"
                                | "set_remove",
                                _,
                            )),
                            1,
                        ) => Use::Key,
                        _ => Use::Escape,
                    };
                    uses.entry(v).or_default().push(kind);
                }
            }
            let exit = &block.terminator.as_ref().unwrap().kind;
            match exit {
                Exit::Jump(e) => {
                    for (&v, param) in e.args.iter().zip(&f.blocks[e.target.0].params) {
                        uses.entry(v).or_default().push(Use::Forward(param.id));
                    }
                }
                Exit::Switch { value, cases, .. } => {
                    // Only follow Some(String) or WgOk(String). The error
                    // payload has no reference to the source text.
                    let success = usize::from(plan.values[value] == Repr::NicheOption);
                    let next = cases
                        .iter()
                        .find(|c| c.variant.0 == success)
                        .and_then(|c| f.blocks[c.edge.target.0].params.first())
                        .filter(|d| d.ty == IrTy::String);
                    uses.entry(*value)
                        .or_default()
                        .push(next.map_or(Use::Escape, |d| Use::Forward(d.id)));
                    for v in seq::exit_uses(exit).into_iter().skip(1) {
                        uses.entry(v).or_default().push(Use::Escape);
                    }
                }
                _ => {
                    for v in seq::exit_uses(exit) {
                        uses.entry(v).or_default().push(Use::Escape);
                    }
                }
            }
        }
        'source: for (id, kernel) in substrings {
            if self.slices.contains_key(&id) {
                continue;
            }
            let mut todo = vec![id];
            let mut seen = BTreeSet::new();
            let mut parts = vec![];
            let mut key = false;
            while let Some(v) = todo.pop() {
                if !seen.insert(v) {
                    continue;
                }
                for u in uses.get(&v).into_iter().flatten() {
                    match *u {
                        Use::Key => key = true,
                        Use::Forward(w) => todo.push(w),
                        Use::Kernel(w, kernel) => {
                            parts.push((w, kernel));
                            todo.push(w);
                        }
                        Use::Escape => continue 'source,
                    }
                }
            }
            if key {
                if seen.is_disjoint(&joins) {
                    self.chains.insert(id, seen);
                }
                self.slices.insert(id, kernel);
                self.slices.extend(parts);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{check, ir::Extensions, native_abi::NativeOptConfig};
    use ir::prelude;

    #[test]
    fn map_defaults_keep_get_and_insert_paired_after_inlining() {
        let src = r#"
import std.wasmgc_prelude as wg
fn bump(m: Map[Int, Int], k: Int) -> Map[Int, Int] {
  m.insert(k, m.get(k).unwrap_or(0) + 1)
}
fn main() effects { Console } {
  let mut m: Map[Int, Int] = Map.new()
  for k in 0..<10 {
    m = m.insert(k, m.get(k).unwrap_or(0) + 1)
    m = m.insert(k, wg.option_unwrap_or_default(m.get(k)) + 1)
    m = bump(m, k)
  }
  println(m)
}
"#;
        // Stage 0 cannot lower .unwrap_or_default(). Link the same
        // monomorphic Int match that Stage 2 emits under its prelude name.
        let default = r#"
pub fn option_unwrap_or_default(o: Option[Int]) -> Int {
  match o { Some(x) => x, None => 0 }
}
"#;
        let ast = shiki_syntax::load_package_with(
            src,
            &[prelude::MODULE.into()],
            |_, name| (0, name.into()),
            |_, _, _| Ok(format!("{}{default}", prelude::stage0())),
        )
        .unwrap();
        let checked = crate::check(&ast).unwrap();
        let mut p = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
        let v = ir::opt::verify_aot(&mut p, &ir::opt::OptConfig::all()).unwrap();
        let plan = abi::lower(&v).unwrap();
        let n = p
            .functions
            .iter()
            .position(|f| f.signature.item.name == "@::main")
            .unwrap();
        let f = &p.functions[n];
        let paired = paired_sites(&p, f, &plan.functions[n]);
        // Both call sites of each pair must be present in main, including
        // the pair copied from bump when that helper is inlined.
        assert_eq!(paired, 6);
    }

    /// #1268: the closure of an update runs between the read and the write.
    #[test]
    fn an_expanded_update_shares_the_probe_of_its_read() {
        for (body, sites) in [
            ("m.upsert(k, 1, fn(c: Int) { c + 1 })", 3),
            (
                "m.upsert(k, t, fn(c: Int) { if c < t { c * t } else { c } })",
                3,
            ),
            ("m.update(k, fn(c: Int) { c + 1 })", 2),
        ] {
            let source = format!(
                "fn edit(m: Map[Int, Int], k: Int, t: Int) -> Map[Int, Int] {{ {body} }}
fn main() effects {{ Console }} {{
  let a: Map[Int, Int] = Map.new()
  println(edit(a, 2, 6))
}}"
            );
            let ast = shiki_syntax::load_package_with(
                &source,
                &[prelude::MODULE.into()],
                |_, name| (0, name.into()),
                |_, _, _| Ok(prelude::stage0().into()),
            )
            .unwrap();
            let checked = check(&ast).unwrap();
            let mut p = ir::lower_checked_to_core_with(&checked, Extensions::NATIVE).unwrap();
            let v = ir::opt::verify_aot(&mut p, &ir::opt::OptConfig::all()).unwrap();
            let plan = abi::lower(&v).unwrap();
            let edit = |f: &Function| f.signature.item.name == "edit";
            let n = p.functions.iter().position(edit).unwrap();
            let found = paired_sites(&p, &p.functions[n], &plan.functions[n]);
            assert_eq!(found, sites, "{body}");
        }
    }

    fn pairs(body: &str) -> usize {
        let source = format!(
            r#"
fn opaque(x: Int) -> Int {{ x }}
fn edit(mut m: Map[Int, Int], other: Map[Int, Int], k: Int, t: Int) -> Map[Int, Int] {{
  {body}
}}
fn main() effects {{ Console }} {{
  let a: Map[Int, Int] = Map.new()
  println(edit(a, a.insert(3, 4), 2, 6))
}}"#
        );
        let ast = shiki_syntax::load_package_with(
            &source,
            &[ir::prelude::MODULE.into()],
            |_, path| (0, path.into()),
            |_, _, _| Ok(ir::prelude::stage0().into()),
        )
        .unwrap();
        let checked = check(&ast).unwrap();
        let core = ir::lower_checked_to_core_with(&checked, Extensions::NATIVE).unwrap();
        let verified = ir::verify(&core).unwrap();
        let plan = crate::native_codegen::check_with(
            &verified,
            NativeOptConfig::all(),
            crate::native_codegen::Policy::of(&ir::opt::OptConfig::all()),
            false,
            false,
        )
        .unwrap();
        let p = verified.program();
        let n = p
            .functions
            .iter()
            .position(|f| f.signature.item.name == "edit")
            .unwrap();
        let f = &p.functions[n];
        paired_sites(p, f, &plan.functions[n])
    }

    fn paired_sites(p: &Program<Function>, f: &Function, frame: &abi::Frame) -> usize {
        let kernels = f
            .blocks
            .iter()
            .flat_map(|b| &b.instructions)
            .filter_map(|i| {
                let Op::Call {
                    target: Callee::Direct(id),
                    ..
                } = i.op
                else {
                    return None;
                };
                let dst = i.result.id;
                Some((
                    dst,
                    prelude_kernel(p, &p.functions[id.0], frame.values[&dst])?,
                ))
            })
            .collect();
        let (_, order) = control_flow(f);
        assert!(
            Probes::analyze(p, f, frame, &kernels, false, &order)
                .paired
                .is_empty()
        );
        assert!(
            Probes::analyze(p, f, frame, &BTreeMap::new(), true, &order)
                .paired
                .is_empty()
        );
        Probes::analyze(p, f, frame, &kernels, true, &order)
            .paired
            .len()
    }

    #[test]
    fn both_arms_share_the_read_across_two_diamonds() {
        assert_eq!(
            pairs(
                r#"
          match m.get(k) {
            Some(x) => {
              let lo = if t < x { t } else { x }
              let hi = if t > x { t } else { x }
              m = m.insert(k, lo + hi)
            },
            None => { m = m.insert(k, t) },
          }
          m"#
            ),
            3
        );
    }

    #[test]
    fn requires_identical_inputs_and_unclobbered_probe_on_every_path() {
        assert_eq!(pairs("let x = m.get(k).unwrap_or(t)\nm.insert(k, x)"), 2);
        for body in [
            "m.insert(t, x)",
            "other.insert(k, x)",
            "let old = m\nm = m.insert(t, x)\nold.insert(k, x)",
            "let y = other.get(k).unwrap_or(t)\nm.insert(k, x + y)",
            "if t < x { m = m.remove(k) }\nm.insert(k, x)",
            "if t < x { m = m.insert(t, x) }\nm.insert(k, x)",
            "if t < x { m = other }\nm.insert(k, x)",
            "let key = if t < x { k } else { t }\nm.insert(key, x)",
            "let y = if t < x { m.get(k).unwrap_or(t) } else { x }\nm.insert(k, y)",
            "errdefer { let ignored = m.insert(k, x) }\nlet z = t / x\nm",
            "let y = if t < x { opaque(t) } else { x }\nm.insert(k, y)",
        ] {
            assert_eq!(
                pairs(&format!("let x = m.get(k).unwrap_or(t)\n{body}")),
                0,
                "{body}"
            );
        }
    }
}
