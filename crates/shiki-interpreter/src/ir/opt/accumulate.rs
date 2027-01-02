//! Self calls whose result only feeds an associative operation before the
//! function returns it (#1266, ADR 0281).
//!
//! `f(a) = x op f(b)` may fold `x` into an accumulator and continue with `b`
//! if `op` is associative and commutative on every input and cannot trap. This
//! holds for wrapping `+` and `*` and for `|`, `^` and `&` on `Int`, which are
//! the only operations here. Floats round, so they never qualify.
//!
//! Checked `+` qualifies in one form only: `(x + f(b)) & M` with `M = 2^k - 1`,
//! if [`Bounded`] proves that `x` and every result of `f` are in `0..=M`. Then
//! the sum is at most `2 * M`, no check can fail in either order, and `& M`
//! distributes over the sum. Any other checked operation keeps its call.
//!
//! The instructions behind the call have to be total, because they run before
//! the edge now. An inlined call on the way to the `return`, such as a helper
//! for the mask, needs no check of its own: the self call before it was just
//! as deep and has succeeded. This does not hold for a call nested in it.
//!
//! The loop gets the accumulator as one more parameter, which starts at the
//! identity. Every `return v` becomes `return acc op v`.
use super::*;
use crate::ir::{
    FnId, IrTy, Literal,
    core::{Behavior, Function},
    intrinsic::Intrinsic,
};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    /// The result is returned as it is.
    Plain,
    Add,
    Mul,
    Or,
    Xor,
    And,
    /// Addition modulo `mask + 1`, for values in `0..=mask`.
    Masked(i64),
}

impl Kind {
    pub(super) fn identity(self) -> i64 {
        match self {
            Self::Mul => 1,
            Self::And => -1,
            Self::Plain | Self::Add | Self::Or | Self::Xor | Self::Masked(_) => 0,
        }
    }

    /// The operation itself. [`Kind::Masked`] also needs its mask.
    pub(super) fn op(self) -> Intrinsic {
        match self {
            Self::Plain => unreachable!("no accumulator"),
            Self::Add | Self::Masked(_) => Intrinsic::IntWrappingAdd,
            Self::Mul => Intrinsic::IntWrappingMul,
            Self::Or => Intrinsic::IntBitOr,
            Self::Xor => Intrinsic::IntBitXor,
            Self::And => Intrinsic::IntBitAnd,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Operand {
    Value(ValueId),
    Int(i64),
}

/// A self call in tail position up to an accumulator.
#[derive(Clone, Debug)]
pub(super) struct Site {
    pub block: usize,
    /// The index of the call in its block.
    pub at: usize,
    pub kind: Kind,
    /// What the kind combines with the result of the call.
    pub operands: Vec<Operand>,
    /// The instructions behind the call in its block which do not depend on
    /// its result. All of them are total.
    pub kept: Vec<usize>,
}

/// The last self call of `f` that qualifies. The others stay calls, and each
/// one starts with the identity.
pub(super) fn site(f: &Function, id: FnId) -> Option<Site> {
    for (block, b) in f.blocks.iter().enumerate().rev() {
        for (at, i) in b.instructions.iter().enumerate().rev() {
            if let Op::Call {
                target: Callee::Direct(g),
                ..
            } = &i.op
                && *g == id
                && let Some(site) = follow(f, id, block, at)
            {
                return Some(site);
            }
        }
    }
    None
}

/// An addition whose mask has not come yet.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pending {
    Checked,
    Wrapping,
}

/// Follow the result of the call through its only path to a `return`. Every
/// use on the way has to be one more operand of the same kind. The path may
/// pass the joins of `if` expressions and the blocks of inlined calls. Such a
/// call is as deep as the self call before it, so its own entry cannot fail. A
/// call inside an inlined one is deeper and could fail, so it ends the search.
fn follow(f: &Function, id: FnId, block: usize, at: usize) -> Option<Site> {
    if !f.inline_path(block).is_empty() {
        return None;
    }
    let result = f.blocks[block].instructions[at].result.id;
    let ints = literals(f);
    let mut site = Site {
        block,
        at,
        kind: Kind::Plain,
        operands: vec![],
        kept: vec![],
    };
    let mut pending = None;
    let mut checked = vec![];
    let mut now = result;
    // All values that depend on the result, and those defined behind the call
    // in other blocks, which do not exist at the call.
    let mut derived = BTreeSet::from([result]);
    let mut later = BTreeSet::new();
    let mut env = BTreeMap::new();
    let mut visited = BTreeSet::new();
    let mut here = block;
    loop {
        if !visited.insert(here) || f.inline_path(here).len() > 1 {
            return None;
        }
        let b = &f.blocks[here];
        let skip = if here == block { at + 1 } else { 0 };
        for (k, i) in b.instructions.iter().enumerate().skip(skip) {
            let mut args = vec![];
            visit_op_values(&i.op, |v| args.push(*env.get(&v).unwrap_or(&v)));
            if !args.iter().any(|v| derived.contains(v)) {
                if i.op.behavior() != Behavior::Total {
                    return None;
                }
                if here == block {
                    site.kept.push(k);
                } else {
                    later.insert(i.result.id);
                }
                continue;
            }
            let &[a, b] = args.as_slice() else {
                return None;
            };
            let other = if a == now { b } else { a };
            if derived.contains(&other) || (a != now && b != now) {
                return None;
            }
            let int = ints.get(&other).copied();
            let operand = match int {
                Some(n) => Operand::Int(n),
                None if later.contains(&other) => return None,
                None => Operand::Value(other),
            };
            // One more operand of an operation that needs no mask.
            let mut kind = None;
            match &i.op {
                Op::CheckedAdd(..) => {
                    if pending.is_some() || !matches!(site.kind, Kind::Plain | Kind::Masked(_)) {
                        return None;
                    }
                    pending = Some(Pending::Checked);
                    checked.push(other);
                    site.operands.push(operand);
                }
                Op::Intrinsic(Intrinsic::IntWrappingAdd, _) => {
                    if matches!(site.kind, Kind::Masked(_)) && pending.is_none() {
                        pending = Some(Pending::Wrapping);
                        site.operands.push(operand);
                    } else {
                        kind = Some(Kind::Add);
                    }
                }
                Op::Intrinsic(Intrinsic::IntBitAnd, _) => match (pending, site.kind, int) {
                    (Some(_), Kind::Plain, Some(m)) | (None, Kind::Add, Some(m)) if mask(m) => {
                        site.kind = Kind::Masked(m);
                        pending = None;
                    }
                    (_, Kind::Masked(m), Some(n)) if m == n => pending = None,
                    _ => kind = Some(Kind::And),
                },
                Op::Intrinsic(Intrinsic::IntWrappingMul, _) => kind = Some(Kind::Mul),
                Op::Intrinsic(Intrinsic::IntBitOr, _) => kind = Some(Kind::Or),
                Op::Intrinsic(Intrinsic::IntBitXor, _) => kind = Some(Kind::Xor),
                _ => return None,
            }
            if let Some(kind) = kind {
                if pending.is_some() || (site.kind != Kind::Plain && site.kind != kind) {
                    return None;
                }
                site.kind = kind;
                site.operands.push(operand);
            }
            now = i.result.id;
            derived.insert(now);
        }
        match &b.terminator.as_ref()?.kind {
            Exit::Jump(e) => {
                let args: Vec<_> = e.args.iter().map(|v| *env.get(v).unwrap_or(v)).collect();
                let params = f.blocks[e.target.0].params.iter().map(|d| d.id);
                env.extend(params.zip(args));
                here = e.target.0;
            }
            Exit::Return(v) if *env.get(v).unwrap_or(v) == now && pending.is_none() => break,
            _ => return None,
        }
    }
    if let Kind::Masked(mask) = site.kind {
        let bounded = bounded(f, id, mask);
        let returns = f
            .blocks
            .iter()
            .filter_map(|b| match b.terminator.as_ref()?.kind {
                Exit::Return(v) => Some(v),
                _ => None,
            });
        if !returns.chain(checked).all(|v| bounded.contains(&v)) {
            return None;
        }
    }
    Some(site)
}

/// Whether `m` is `2^k - 1`, with room for the sum of two such values.
fn mask(m: i64) -> bool {
    m > 0 && m <= i64::MAX / 2 && m & (m + 1) == 0
}

fn literals(f: &Function) -> BTreeMap<ValueId, i64> {
    let code = f.blocks.iter().flat_map(|b| &b.instructions);
    code.filter_map(|i| match i.op {
        Op::Literal(Literal::Int(n)) => Some((i.result.id, n)),
        _ => None,
    })
    .collect()
}

/// The values of `f` that are always in `0..=mask`.
///
/// The greatest set in which every member follows from members that exist
/// before it: an argument of an edge before the parameter, an operand before
/// the result. A self call belongs to it as long as every `return` does. It
/// has returned before its result exists, so this is an induction over the
/// steps of the program.
fn bounded(f: &Function, id: FnId, mask: i64) -> BTreeSet<ValueId> {
    let mut incoming = BTreeMap::<ValueId, Vec<ValueId>>::new();
    // Arguments of callers and payloads of a `switch`.
    let mut unknown: BTreeSet<_> = f.blocks[0].params.iter().map(|d| d.id).collect();
    for e in f
        .blocks
        .iter()
        .flat_map(|b| cse::edges(&b.terminator.as_ref().unwrap().kind))
    {
        let params = &f.blocks[e.target.0].params;
        let (payload, explicit) = params.split_at(params.len() - e.args.len());
        unknown.extend(payload.iter().map(|d| d.id));
        for (d, &v) in explicit.iter().zip(&e.args) {
            incoming.entry(d.id).or_default().push(v);
        }
    }
    let params = f.blocks.iter().flat_map(|b| &b.params);
    let code = || f.blocks.iter().flat_map(|b| &b.instructions);
    let mut out: BTreeSet<_> = params
        .chain(code().map(|i| &i.result))
        .filter(|d| d.ty == IrTy::Int && !unknown.contains(&d.id))
        .map(|d| d.id)
        .collect();
    let returned: Vec<_> = f
        .blocks
        .iter()
        .filter_map(|b| match b.terminator.as_ref().unwrap().kind {
            Exit::Return(v) => Some(v),
            _ => None,
        })
        .collect();
    loop {
        let before = out.len();
        for (d, args) in &incoming {
            if !args.iter().all(|v| out.contains(v)) {
                out.remove(d);
            }
        }
        for i in code() {
            let holds = match &i.op {
                Op::Literal(Literal::Int(n)) => (0..=mask).contains(n),
                // At most the operand that is not negative.
                Op::Intrinsic(Intrinsic::IntBitAnd, args) => args.iter().any(|v| out.contains(v)),
                Op::Intrinsic(Intrinsic::IntBitOr | Intrinsic::IntBitXor, args) => {
                    args.iter().all(|v| out.contains(v))
                }
                Op::Call {
                    target: Callee::Direct(g),
                    ..
                } => *g == id && returned.iter().all(|v| out.contains(v)),
                _ => false,
            };
            if !holds {
                out.remove(&i.result.id);
            }
        }
        if out.len() == before {
            return out;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn function(src: &str) -> (Function, FnId) {
        let src = format!("{src}\nfn main() effects {{ Console }} {{ println(f(3, 1)) }}\n");
        let ast = shiki_syntax::parse(&src).unwrap();
        let checked = crate::check(&ast).unwrap();
        let mut p =
            crate::ir::lower_checked_to_core_with(&checked, crate::ir::Extensions::NATIVE).unwrap();
        let named = |f: &Function| f.signature.item.name == "f";
        let id = p.functions.iter().position(named).unwrap();
        (p.functions.swap_remove(id), FnId(id))
    }

    fn found(src: &str) -> Option<Site> {
        let (f, id) = function(src);
        site(&f, id)
    }

    /// `f` with this result behind a base case.
    fn kind(result: &str) -> Option<Kind> {
        let base = "if n <= 0 { return x & 1 }";
        let src = format!("fn f(n: Int, x: Int) -> Int {{ {base}\n {result} }}");
        found(&src).map(|site| site.kind)
    }

    #[test]
    fn only_associative_total_operations_accumulate() {
        for (result, expected) in [
            ("f(n - 1, x)", Some(Kind::Plain)),
            ("x | f(n - 1, x)", Some(Kind::Or)),
            ("f(n - 1, x) ^ x ^ n", Some(Kind::Xor)),
            ("x & f(n - 1, x)", Some(Kind::And)),
            ("((x & 7) + f(n - 1, x)) & 7", Some(Kind::Masked(7))),
            ("(f(n - 1, x) + 3) & 7", Some(Kind::Masked(7))),
            (
                "(((n & 1) + f(n - 1, x)) & 7) + (x & 3) & 7",
                Some(Kind::Masked(7)),
            ),
            // The operand can be 9, so its sum with 2^63 - 1 could trap.
            ("(9 + f(n - 1, x)) & 7", None),
            ("(x + f(n - 1, x)) & 7", None),
            ("((x & 7) + f(n - 1, x)) & 6", None),
            ("x + f(n - 1, x)", None),
            ("x * f(n - 1, x)", None),
            ("x - f(n - 1, x)", None),
            ("f(n - 1, x) ^ x | n", None),
            ("(1 / x) ^ f(n - 1, x)", Some(Kind::Xor)),
            ("f(n - 2, x) ^ f(n - 1, x)", Some(Kind::Xor)),
            // This trap comes after the one of any call.
            ("f(n - 1, x) ^ (1 / x)", None),
            ("{ let v = f(n - 1, x)\n v ^ v }", None),
            ("{ let v = f(n - 1, x)\n v ^ (1 / x) }", None),
        ] {
            assert_eq!(kind(result), expected, "{result}");
        }
    }

    #[test]
    fn the_last_site_wins_and_keeps_its_operands() {
        let site = found(
            "fn f(n: Int, x: Int) -> Int {
  if n <= 0 { return 1 }
  if x > 5 { return f(n - 1, 0) }
  let a = f(n - 2, x)
  let b = f(n - 1, x + 1)
  a | b | 8
}",
        )
        .unwrap();
        assert_eq!(site.kind, Kind::Or);
        assert!(matches!(
            site.operands[..],
            [Operand::Value(_), Operand::Int(8)]
        ));
        let (f, id) = function(
            "fn f(n: Int, x: Int) -> F64 { if n <= 0 { 0.5 } else { f(n - 1, x) + 0.5 } }",
        );
        assert!(super::site(&f, id).is_none());
    }

    #[test]
    fn bounds_survive_joins_and_reject_unknown_values() {
        let (f, id) = function(
            "fn f(n: Int, x: Int) -> Int {
  let mut t = n & 255
  for i in 0..<x { if i > 3 { t = (t | 16) ^ (x & 15) } }
  if n > 9 { t = f(n - 1, x) }
  t
}",
        );
        let returned = |f: &Function| {
            let exits = f
                .blocks
                .iter()
                .map(|b| &b.terminator.as_ref().unwrap().kind);
            exits
                .filter_map(|e| match e {
                    Exit::Return(v) => Some(*v),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let all = |mask| {
            let known = bounded(&f, id, mask);
            returned(&f).iter().all(|v| known.contains(v))
        };
        assert!(all(255) && all(1023));
        // 255 itself is too large here, and so is everything it reaches.
        assert!(!all(127));
        let params = f.blocks[0].params.iter().map(|d| d.id);
        let known = bounded(&f, id, 255);
        assert!(params.into_iter().all(|v| !known.contains(&v)));
    }

    #[test]
    fn the_largest_mask_leaves_room_for_a_sum() {
        let top = (1i64 << 62) - 1;
        assert!(mask(1) && mask(255) && mask(u32::MAX.into()) && mask(top));
        assert!(top.checked_add(top).is_some());
        for m in [i64::MAX, -1, 0, 6, i64::MIN, 1 << 62] {
            assert!(!mask(m), "{m}");
        }
    }
}
