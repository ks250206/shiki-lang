//! `EnumSet[E]` and `EnumMap[E, T]` in `shiki prove` (ADR 0110).
//!
//! Because `E` is a closed finite unit-only enum with `N` variants:
//! - `EnumSet[E]` is encoded exactly as a 1-field datatype wrapping `(_ BitVec N)`.
//!   Every `N`-bit value corresponds 1-to-1 with a real `EnumSet[E]`, so equality,
//!   bit operations, membership, subset, and popcount (`len`) are exact with no
//!   over-approximation or witness bounds.
//! - `EnumMap[E, T]` is encoded as a 1-field datatype wrapping `(Array D_e V)`
//!   whose finite `valid` predicate states the value domain for all `N` variants.
//!   Indexing `m[e]` and `m.get(e)` never trap.
use super::*;

#[derive(Clone)]
pub(super) enum EnumColl {
    Set {
        width: usize,
    },
    Map {
        enum_id: usize,
        width: usize,
        value: Sort,
    },
}

fn bit_literal(width: usize, bit: usize) -> String {
    let mut s = String::with_capacity(width + 2);
    s.push_str("#b");
    for i in (0..width).rev() {
        s.push(if i == bit { '1' } else { '0' });
    }
    s
}

impl Vc<'_> {
    /// Declare the SMT datatype for `EnumSet[E]` or `EnumMap[E, T]`.
    pub(super) fn enum_coll_sort(&mut self, ty: &Ty, depth: usize) -> Result<Sort> {
        if self.terms {
            return Err("enum sets and enum maps are unsupported in proof terms");
        }
        match ty {
            Ty::EnumSet(e) => {
                let Sort::Data(enum_id) = self.data_sort(e, depth + 1)? else {
                    return Err("expected a unit enum for EnumSet");
                };
                let n = self.data[enum_id].variants.len();
                if n == 0 || n > 256 {
                    return Err("enum set size outside verification subset");
                }
                let id = self.data.len();
                self.query
                    .constructors
                    .insert(format!("c{id}_0"), "EnumSet".into());
                let mut mask_body = bit_literal(n, n - 1);
                for j in (0..n - 1).rev() {
                    mask_body = format!(
                        "(ite (= k c{enum_id}_{j}) {} {mask_body})",
                        bit_literal(n, j)
                    );
                }
                let pop_body = if n == 1 {
                    "(ite (= ((_ extract 0 0) b) #b1) 1 0)".to_string()
                } else {
                    let terms: Vec<String> = (0..n)
                        .map(|j| format!("(ite (= ((_ extract {j} {j}) b) #b1) 1 0)"))
                        .collect();
                    format!("(+ {})", terms.join(" "))
                };
                writeln!(
                    self.query.smt,
                    "(declare-datatype D{id} ((c{id}_0 (s{id}_0_0 (_ BitVec {n})))))\n\
                     (define-fun valid{id} ((x D{id})) Bool true)\n\
                     (define-fun emask{id} ((k D{enum_id})) (_ BitVec {n}) {mask_body})\n\
                     (define-fun elen{id} ((b (_ BitVec {n}))) Int {pop_body})"
                )
                .unwrap();
                self.data
                    .push(Data::enum_coll(ty.clone(), EnumColl::Set { width: n }));
                Ok(Sort::Data(id))
            }
            Ty::EnumMap(e, v) => {
                let Sort::Data(enum_id) = self.data_sort(e, depth + 1)? else {
                    return Err("expected a unit enum for EnumMap");
                };
                let val_sort = self.data_sort(v, depth + 1)?;
                let n = self.data[enum_id].variants.len();
                if n == 0 || n > 256 {
                    return Err("enum map size outside verification subset");
                }
                let id = self.data.len();
                self.query
                    .constructors
                    .insert(format!("c{id}_0"), "EnumMap".into());
                let mut checks = Vec::new();
                for j in 0..n {
                    let cell = format!("(select (s{id}_0_0 x) c{enum_id}_{j})");
                    if let Some(dom) = val_sort.domain(&cell) {
                        checks.push(dom);
                    }
                }
                let valid_body = match checks.as_slice() {
                    [] => "true".to_string(),
                    [only] => only.clone(),
                    many => format!("(and {})", many.join(" ")),
                };
                writeln!(
                    self.query.smt,
                    "(declare-datatype D{id} ((c{id}_0 (s{id}_0_0 (Array D{enum_id} {})))))\n\
                     (define-fun valid{id} ((x D{id})) Bool {valid_body})",
                    val_sort.name()
                )
                .unwrap();
                self.data.push(Data::enum_coll(
                    ty.clone(),
                    EnumColl::Map {
                        enum_id,
                        width: n,
                        value: val_sort,
                    },
                ));
                Ok(Sort::Data(id))
            }
            _ => Err("expected EnumSet or EnumMap"),
        }
    }

    fn enum_coll_of(&self, span: Span) -> Option<(usize, EnumColl)> {
        if !matches!(
            self.checked.type_at(span),
            Some(Ty::EnumSet(_) | Ty::EnumMap(..))
        ) {
            return None;
        }
        let ty = self.checked.type_at(span)?;
        self.data
            .iter()
            .position(|d| &d.ty == ty)
            .and_then(|i| Some((i, self.data[i].enum_coll.clone()?)))
    }

    pub(super) fn is_enum_coll(&mut self, base: &Expr) -> bool {
        matches!(
            self.checked.type_at(base.span),
            Some(Ty::EnumSet(_) | Ty::EnumMap(..))
        ) && self.sort(base.span).is_ok()
    }

    pub(super) fn is_enum_map(&mut self, base: &Expr) -> bool {
        matches!(self.checked.type_at(base.span), Some(Ty::EnumMap(..)))
            && self.sort(base.span).is_ok()
    }

    pub(super) fn is_enum_map_local(&self, name: &str) -> bool {
        matches!(
            self.env.get(name),
            Some((_, Sort::Data(i), _)) if matches!(self.data[*i].enum_coll, Some(EnumColl::Map { .. }))
        )
    }

    /// `EnumSet.empty/all/single/from_array` and `EnumMap.filled/from_fn`.
    pub(super) fn enum_coll_call(
        &mut self,
        span: Span,
        name: &str,
        args: &[Expr],
    ) -> Result<String> {
        let Sort::Data(i) = self.sort(span)? else {
            return Err("expected EnumSet or EnumMap");
        };
        let coll = self.data[i]
            .enum_coll
            .clone()
            .ok_or("expected EnumSet or EnumMap")?;
        match (coll, name, args) {
            (EnumColl::Set { width: n, .. }, "EnumSet.empty", []) => {
                Ok(format!("(c{i}_0 (_ bv0 {n}))"))
            }
            (EnumColl::Set { width: n, .. }, "EnumSet.all", []) => {
                Ok(format!("(c{i}_0 (bvnot (_ bv0 {n})))"))
            }
            (EnumColl::Set { .. }, "EnumSet.single", [elem]) => {
                let k = self.expr(elem)?;
                Ok(self.define(format!("(c{i}_0 (emask{i} {k}))"), Sort::Data(i)))
            }
            (EnumColl::Set { width: n, .. }, "EnumSet.from_array", [arr]) => {
                let ExprKind::Array(items) = &arr.kind else {
                    return Err("EnumSet.from_array requires an array literal in verification");
                };
                let mut acc = format!("(_ bv0 {n})");
                for item in items {
                    let k = self.expr(item)?;
                    acc = format!("(bvor {acc} (emask{i} {k}))");
                }
                Ok(self.define(format!("(c{i}_0 {acc})"), Sort::Data(i)))
            }
            (EnumColl::Map { enum_id, value, .. }, "EnumMap.filled", [val]) => {
                let v = self.expr(val)?;
                Ok(self.define(
                    format!(
                        "(c{i}_0 ((as const (Array D{enum_id} {})) {v}))",
                        value.name()
                    ),
                    Sort::Data(i),
                ))
            }
            (
                EnumColl::Map {
                    enum_id,
                    width: n,
                    value,
                },
                "EnumMap.from_fn",
                [fun],
            ) => {
                let ExprKind::Closure(c) = &fun.kind else {
                    return Err("EnumMap.from_fn requires an inline closure in verification");
                };
                if c.params.len() != 1 {
                    return Err("expected single-parameter closure in EnumMap.from_fn");
                }
                if c.body.any(&mut |n| matches!(n.kind, ExprKind::Return(_))) {
                    return Err("early return in EnumMap.from_fn closure is unsupported");
                }
                let param = &c.params[0].0.text;
                let mut vals = Vec::with_capacity(n);
                for j in 0..n {
                    let saved = self.env.clone();
                    let saved_arrays = self.arrays.clone();
                    self.arrays.remove(param);
                    self.env.insert(
                        param.clone(),
                        (format!("c{enum_id}_{j}"), Sort::Data(enum_id), false),
                    );
                    let res = self.expr(&c.body);
                    self.env = saved;
                    self.arrays = saved_arrays;
                    vals.push(res?);
                }
                let mut arr = format!(
                    "((as const (Array D{enum_id} {})) {})",
                    value.name(),
                    vals[0]
                );
                for (j, v) in vals.into_iter().enumerate().skip(1) {
                    arr = format!("(store {arr} c{enum_id}_{j} {v})");
                }
                Ok(self.define(format!("(c{i}_0 {arr})"), Sort::Data(i)))
            }
            _ => Err("unsupported EnumSet or EnumMap constructor"),
        }
    }

    /// `EnumMap { Red: 1, Green: 2, Blue: 3 }`.
    pub(super) fn enum_map_literal_vc(
        &mut self,
        span: Span,
        name_span: Span,
        fields: &[(Name, Expr)],
    ) -> Result<String> {
        let slots = self
            .checked
            .enum_map_slots(name_span)
            .ok_or("missing EnumMap slots")?
            .to_vec();
        let Sort::Data(i) = self.sort(span)? else {
            return Err("expected EnumMap");
        };
        let Some(EnumColl::Map {
            enum_id,
            width: n,
            value,
        }) = self.data[i].enum_coll.clone()
        else {
            return Err("expected EnumMap");
        };
        let mut ordered = vec![String::new(); n];
        for ((_, expr), slot) in fields.iter().zip(slots) {
            ordered[slot] = self.expr(expr)?;
        }
        let mut arr = format!(
            "((as const (Array D{enum_id} {})) {})",
            value.name(),
            ordered[0]
        );
        for (j, v) in ordered.into_iter().enumerate().skip(1) {
            arr = format!("(store {arr} c{enum_id}_{j} {v})");
        }
        Ok(self.define(format!("(c{i}_0 {arr})"), Sort::Data(i)))
    }

    /// Indexing `m[e]` on an `EnumMap[E, T]` (total, no trap).
    pub(super) fn enum_map_index(&mut self, base: &Expr, index: &Expr) -> Result<String> {
        let m = self.expr(base)?;
        let (i, coll) = self.enum_coll_of(base.span).ok_or("expected EnumMap")?;
        let EnumColl::Map { value, .. } = coll else {
            return Err("expected EnumMap");
        };
        let k = self.expr(index)?;
        let res = self.define(format!("(select (s{i}_0_0 {m}) {k})"), value);
        if self.executed()
            && let Some(dom) = value.domain(&res)
        {
            self.assume(&dom);
        }
        Ok(res)
    }

    /// Element assignment `m[e] = v` or `m[e] += v` on a mutable `EnumMap[E, T]`.
    pub(super) fn assign_enum_map(
        &mut self,
        name: &Name,
        index: &Expr,
        op: &str,
        rhs: &Expr,
    ) -> Result<()> {
        let (old_map, Sort::Data(i), mutable) = self
            .env
            .get(&name.text)
            .cloned()
            .ok_or("unbound assignment")?
        else {
            return Err("expected EnumMap");
        };
        let Some(EnumColl::Map { value, .. }) = self.data[i].enum_coll.clone() else {
            return Err("expected EnumMap");
        };
        let k = self.expr(index)?;
        let old_val = if op == "=" {
            None
        } else {
            let v = self.define(format!("(select (s{i}_0_0 {old_map}) {k})"), value);
            if self.executed()
                && let Some(dom) = value.domain(&v)
            {
                self.assume(&dom);
            }
            Some(v)
        };
        let mut new_val = self.expr(rhs)?;
        if let Some(old_val) = old_val {
            new_val = self.compound(op, &old_val, &new_val, value, name.span)?;
        }
        let updated = self.define(
            format!("(c{i}_0 (store (s{i}_0_0 {old_map}) {k} {new_val}))"),
            Sort::Data(i),
        );
        self.env
            .insert(name.text.clone(), (updated, Sort::Data(i), mutable));
        Ok(())
    }

    /// Methods on `EnumSet[E]` and `EnumMap[E, T]`.
    pub(super) fn enum_coll_method(
        &mut self,
        base: &Expr,
        name: &str,
        args: &[Expr],
    ) -> Result<String> {
        let m = self.expr(base)?;
        let (i, coll) = self
            .enum_coll_of(base.span)
            .ok_or("expected EnumSet or EnumMap")?;
        let raw = format!("(s{i}_0_0 {m})");
        match (coll, name, args) {
            (EnumColl::Set { width: n, .. }, "len", []) => {
                let _ = n;
                Ok(self.define(format!("(elen{i} {raw})"), Sort::Int))
            }
            (EnumColl::Set { width: n, .. }, "is_empty", []) => {
                Ok(self.define(format!("(= {raw} (_ bv0 {n}))"), Sort::Bool))
            }
            (EnumColl::Set { width: n, .. }, "contains", [key]) => {
                let k = self.expr(key)?;
                Ok(self.define(
                    format!("(not (= (bvand {raw} (emask{i} {k})) (_ bv0 {n})))"),
                    Sort::Bool,
                ))
            }
            (EnumColl::Set { .. }, "insert", [key]) => {
                let k = self.expr(key)?;
                Ok(self.define(
                    format!("(c{i}_0 (bvor {raw} (emask{i} {k})))"),
                    Sort::Data(i),
                ))
            }
            (EnumColl::Set { .. }, "remove", [key]) => {
                let k = self.expr(key)?;
                Ok(self.define(
                    format!("(c{i}_0 (bvand {raw} (bvnot (emask{i} {k}))))"),
                    Sort::Data(i),
                ))
            }
            (EnumColl::Set { .. }, "union", [other]) => {
                let o = self.expr(other)?;
                Ok(self.define(
                    format!("(c{i}_0 (bvor {raw} (s{i}_0_0 {o})))"),
                    Sort::Data(i),
                ))
            }
            (EnumColl::Set { .. }, "intersection", [other]) => {
                let o = self.expr(other)?;
                Ok(self.define(
                    format!("(c{i}_0 (bvand {raw} (s{i}_0_0 {o})))"),
                    Sort::Data(i),
                ))
            }
            (EnumColl::Set { .. }, "difference", [other]) => {
                let o = self.expr(other)?;
                Ok(self.define(
                    format!("(c{i}_0 (bvand {raw} (bvnot (s{i}_0_0 {o}))))"),
                    Sort::Data(i),
                ))
            }
            (EnumColl::Set { .. }, "symmetric_difference", [other]) => {
                let o = self.expr(other)?;
                Ok(self.define(
                    format!("(c{i}_0 (bvxor {raw} (s{i}_0_0 {o})))"),
                    Sort::Data(i),
                ))
            }
            (EnumColl::Set { width: n, .. }, "is_subset", [other]) => {
                let o = self.expr(other)?;
                Ok(self.define(
                    format!("(= (bvand {raw} (bvnot (s{i}_0_0 {o}))) (_ bv0 {n}))"),
                    Sort::Bool,
                ))
            }
            (EnumColl::Set { width: n, .. }, "is_superset", [other]) => {
                let o = self.expr(other)?;
                Ok(self.define(
                    format!("(= (bvand (s{i}_0_0 {o}) (bvnot {raw})) (_ bv0 {n}))"),
                    Sort::Bool,
                ))
            }
            (EnumColl::Map { width: n, .. }, "len", []) => Ok(format!("{n}")),
            (EnumColl::Map { width: n, .. }, "is_empty", []) => {
                Ok(if n == 0 { "true" } else { "false" }.into())
            }
            (EnumColl::Map { value, .. }, "get", [key]) => {
                let k = self.expr(key)?;
                let res = self.define(format!("(select {raw} {k})"), value);
                if self.executed()
                    && let Some(dom) = value.domain(&res)
                {
                    self.assume(&dom);
                }
                Ok(res)
            }
            (EnumColl::Map { .. }, "set" | "with", [key, val]) => {
                let k = self.expr(key)?;
                let v = self.expr(val)?;
                Ok(self.define(format!("(c{i}_0 (store {raw} {k} {v}))"), Sort::Data(i)))
            }
            _ => Err("unsupported EnumSet or EnumMap method"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::text::tests::{generated, query};

    #[test]
    fn enum_set_generates_exact_bitvector_smt() {
        let q = query(
            "enum Perm { Read, Write, Exec }\n\
             fn f(a: EnumSet[Perm], b: EnumSet[Perm]) -> Bool\n\
             ensures result\n\
             { a.union(b).contains(Perm.Read) == (a.contains(Perm.Read) || b.contains(Perm.Read)) }",
        );
        assert!(
            q.smt
                .contains("(declare-datatype D1 ((c1_0 (s1_0_0 (_ BitVec 3)))))"),
            "{}",
            q.smt
        );
        assert!(
            q.smt.contains("(define-fun emask1 ((k D0)) (_ BitVec 3)"),
            "{}",
            q.smt
        );
        assert!(
            q.smt.contains("(bvor (s1_0_0 v0) (s1_0_0 v1))"),
            "{}",
            q.smt
        );
        // Exact encoding: no witness approximation needed.
        assert!(q.concrete(&q.smt).is_none());
        assert!(!q.relaxed);
    }

    #[test]
    fn enum_set_empty_all_insert_remove_difference_subset_smt() {
        let q = query(
            "enum Color { Red, Green, Blue }\n\
             fn f(s: EnumSet[Color], c: Color) -> Bool\n\
             ensures result\n\
             { let e: EnumSet[Color] = EnumSet.empty()\n\
               let a: EnumSet[Color] = EnumSet.all()\n\
               e.is_subset(s) && s.is_subset(a) && s.insert(c).remove(c).difference(s).is_empty() }",
        );
        assert!(q.smt.contains("(c1_0 (_ bv0 3))"), "{}", q.smt);
        assert!(q.smt.contains("(c1_0 (bvnot (_ bv0 3)))"), "{}", q.smt);
        assert!(q.smt.contains("(bvand "), "{}", q.smt);
        assert!(q.smt.contains("(bvor "), "{}", q.smt);
    }

    #[test]
    fn enum_map_generates_total_array_smt_with_no_bounds_trap() {
        let q = query(
            "enum Color { Red, Green, Blue }\n\
             fn f(m: EnumMap[Color, Int], c: Color, v: Int) -> Int\n\
             ensures result == v\n\
             { let m2 = m.set(c, v)\n\
               m2[c] }",
        );
        assert!(
            q.smt
                .contains("(declare-datatype D1 ((c1_0 (s1_0_0 (Array D0 Int)))))"),
            "{}",
            q.smt
        );
        assert!(q.smt.contains("(store (s1_0_0 v0) v1 v2)"), "{}", q.smt);
        assert!(q.smt.contains("(select (s1_0_0 "), "{}", q.smt);
        assert!(!q.smt.contains("array bounds"), "{}", q.smt);
        assert!(q.concrete(&q.smt).is_none());
    }

    #[test]
    fn enum_map_literal_and_index_assign_smt() {
        let q = query(
            "enum Color { Red, Green, Blue }\n\
             fn f() -> Int\n\
             ensures result == 42\n\
             { let mut m: EnumMap[Color, Int] = EnumMap { Red: 1, Green: 2, Blue: 3 }\n\
               m[Color.Green] = 42\n\
               m.get(Color.Green) }",
        );
        assert!(q.smt.contains("((as const (Array D0 Int)) 1)"), "{}", q.smt);
        assert!(q.smt.contains("(store "), "{}", q.smt);
    }

    #[test]
    fn enum_set_from_array_single_len_and_enum_map_from_fn_filled_smt() {
        let q = query(
            "enum Dir { North, East, South, West }\n\
             fn f() -> Bool\n\
             ensures result\n\
             { let s = EnumSet.from_array([Dir.North, Dir.South])\n\
               let one = EnumSet.single(Dir.North)\n\
               let m = EnumMap.from_fn(fn(d: Dir) {\n\
                 match d { Dir.North => 1, Dir.East => 2, Dir.South => 3, Dir.West => 4 }\n\
               })\n\
               let z: EnumMap[Dir, Int] = EnumMap.filled(0)\n\
               one.is_subset(s) && s.is_superset(one) && s.len() == 2 && m[Dir.South] == 3 && z[Dir.West] == 0 }",
        );
        assert!(q.smt.contains("(elen1 "), "{}", q.smt);
        assert!(q.smt.contains("(emask1 c0_0)"), "{}", q.smt);
        assert!(q.smt.contains("((as const (Array D0 Int)) 0)"), "{}", q.smt);
    }

    #[test]
    fn enum_map_from_fn_rejects_early_return_inside_closure() {
        let err = generated(
            "enum Color { Red, Green }\n\
             fn bogus() -> Bool\n\
             ensures result\n\
             { let _ = EnumMap.from_fn(fn(_c: Color) -> Bool { return true })\n\
               false }",
            "bogus",
        )
        .err()
        .expect("early return inside EnumMap.from_fn closure must be rejected");
        assert!(err.contains("early return"), "{err}");
    }

    #[test]
    fn enum_map_from_fn_shadows_outer_array_parameter_cleanly() {
        let q = query(
            "enum Color { Red, Green }\n\
             fn f(xs: Array[Int]) -> Int\n\
             requires xs.len() == 2\n\
             ensures result == xs[0] + 1\n\
             { let m: EnumMap[Color, Int] = EnumMap.from_fn(fn(xs: Color) {\n\
                 match xs { Color.Red => 1, Color.Green => 2 }\n\
               })\n\
               xs[0] + m[Color.Red] }",
        );
        assert!(q.smt.contains("((as const (Array D0 Int)) "), "{}", q.smt);
        assert!(q.smt.contains("(store "), "{}", q.smt);
        assert!(q.smt.contains("(select a2 0)"), "{}", q.smt);
        assert!(q.smt.contains("((_ is c0_0) c0_0)"), "{}", q.smt);
        assert!(q.smt.contains("((_ is c0_1) c0_1)"), "{}", q.smt);
    }
}
