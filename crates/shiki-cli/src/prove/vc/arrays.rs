//! Array values (ADR 0083). An array is a pair of SMT terms: its storage
//! `(Array Int E)` and its length, whose positions `0 <= i < len` hold the
//! elements. Construction never mutates: `push`, element assignment,
//! `concat` and `slice` build new storage terms, so a binding that is
//! changed never affects another binding with the same value (value
//! semantics) and parameters always denote their input (pre-state) values.
//!
//! When the program mentions `is_permutation_of`, each array also carries
//! its multiset `(Array E Int)` (element -> multiplicity). Multisets of
//! constructed arrays are computed exactly from the operations. The multiset
//! of an array known only by its storage (an input, a loop-carried value, a
//! call result) and of a slice is the uninterpreted function `ms.E` of a
//! storage and a prefix length: `ms.E(s, k)` is the multiset of
//! `s[0], ..., s[k - 1]`. Its only facts are ground one-step instances of
//! that recursive definition at each term of the query, so every assertion
//! is true of the real function and a proof never depends on an axiom.
use super::*;

#[derive(Clone, PartialEq)]
pub(super) struct ArrayTerm {
    pub storage: String,
    pub len: String,
    /// Element sort: Int or Bool.
    pub sort: Sort,
    /// The multiset of the elements, when the query tracks permutations.
    pub bag: Option<String>,
    /// For `a.concat(b)`: the length and multiset of `a`, the elements
    /// before the seam. Asserted only when the value is sliced.
    pub seam: Option<(String, String)>,
}

/// Array bindings by name: value and whether the binding is mutable.
pub(super) type Arrays = BTreeMap<String, (ArrayTerm, bool)>;

/// A value that may mention a local of a ghost definition, bound by an SMT
/// `let` around it.
pub(super) trait Bound {
    fn wrap(self, local: &str, term: &str) -> Self;
}

impl Bound for String {
    fn wrap(self, local: &str, term: &str) -> String {
        format!("(let (({local} {term})) {self})")
    }
}

impl Bound for ArrayTerm {
    fn wrap(self, local: &str, term: &str) -> ArrayTerm {
        ArrayTerm {
            storage: self.storage.wrap(local, term),
            len: self.len.wrap(local, term),
            sort: self.sort,
            bag: self.bag.map(|b| b.wrap(local, term)),
            seam: self
                .seam
                .map(|(n, b)| (n.wrap(local, term), b.wrap(local, term))),
        }
    }
}

/// A translated expression: a scalar term or an array value.
pub(super) enum Value {
    Scalar(String),
    Array(ArrayTerm),
}

pub(super) fn element_sort(ty: &Ty) -> Result<Sort> {
    match ty {
        Ty::Int => Ok(Sort::Int),
        Ty::Bool => Ok(Sort::Bool),
        _ => Err("only Int and Bool array elements are supported"),
    }
}

fn storage_sort(sort: Sort) -> String {
    format!("(Array Int {})", sort.name())
}

fn bag_sort(sort: Sort) -> String {
    format!("(Array {} Int)", sort.name())
}

fn empty_bag(sort: Sort) -> String {
    format!("((as const {}) 0)", bag_sort(sort))
}

// One more (or one fewer) occurrence of `x`. The bag is bound once, so a
// chain of updates stays linear in size even when it is inlined.
fn bump(bag: &str, x: &str, delta: &str) -> String {
    format!("(let ((ms.b {bag})) (store ms.b {x} ({delta} (select ms.b {x}) 1)))")
}

/// Whether the program mentions `is_permutation_of` anywhere, so that its
/// queries must track multisets.
pub(super) fn uses_permutations(program: &Program) -> bool {
    program
        .functions
        .iter()
        .chain(program.impls.iter().flat_map(|i| &i.methods))
        .any(|f| {
            f.requires
                .iter()
                .chain(&f.ensures)
                .chain(&f.decreases)
                .chain([&f.body])
                .any(|e| {
                    e.any(&mut |n| {
                        matches!(&n.kind, ExprKind::Method(_, m, _) if m.text == "is_permutation_of")
                    })
                })
        })
}

// The receiver and the bounds of `base.slice(lo, hi)`.
fn slice_call(e: &Expr) -> Option<(&Expr, &Expr, &Expr)> {
    match &e.kind {
        ExprKind::Method(base, name, args) if name.text == "slice" && args.len() == 2 => {
            Some((base, &args[0], &args[1]))
        }
        _ => None,
    }
}

impl<'a> Vc<'a> {
    /// The element sort of an expression of array type, if it has one.
    pub(super) fn array_sort(&self, span: Span) -> Option<Result<Sort>> {
        match self.checked.type_at(span) {
            Some(Ty::Array(element)) => Some(element_sort(element)),
            _ => None,
        }
    }

    // A term of the given SMT sort: inline in quantifier bodies and ghost
    // definitions, otherwise a named definition.
    fn bind(&mut self, expr: String, sort: &str) -> String {
        if self.inline() {
            return expr;
        }
        let term = format!("v{}", self.id);
        self.id += 1;
        writeln!(self.query.smt, "(define-fun {term} () {sort} {expr})").unwrap();
        term
    }

    // Storage gets a declared name, so that `(select a i)` is always a
    // well-formed trigger, even for lambda and ite terms. The equation is a
    // definition of a fresh symbol.
    fn materialize(&mut self, expr: String, sort: Sort) -> String {
        if self.inline() {
            return expr;
        }
        let name = format!("a{}", self.id);
        self.id += 1;
        writeln!(
            self.query.smt,
            "(declare-const {name} {})\n(assert (= {name} {expr}))",
            storage_sort(sort)
        )
        .unwrap();
        if self.executed() {
            self.real_arrays.insert(name.clone());
        }
        name
    }

    fn multiset_function(&mut self, sort: Sort) -> &'static str {
        let (name, declared) = match sort {
            Sort::Bool => ("ms.Bool", &mut self.multisets.1),
            _ => ("ms.Int", &mut self.multisets.0),
        };
        if !*declared {
            *declared = true;
            writeln!(
                self.query.smt,
                "(declare-fun {name} ({} Int) {})",
                storage_sort(sort),
                bag_sort(sort)
            )
            .unwrap();
        }
        name
    }

    /// The multiset of `storage[0..k)`. A ground term later receives its
    /// one-step definitional equation.
    fn prefix(&mut self, sort: Sort, storage: &str, k: &str) -> String {
        let ground = !self.inline();
        self.prefix_term(sort, storage, k, ground)
    }

    fn prefix_term(&mut self, sort: Sort, storage: &str, k: &str, ground: bool) -> String {
        let f = self.multiset_function(sort);
        if ground {
            self.prefixes
                .insert((sort == Sort::Bool, storage.to_owned(), k.to_owned()));
        }
        format!("({f} {storage} {k})")
    }

    /// One unfolding of `ms.E(s, k)` per ground term in the query:
    /// empty for `k <= 0`, otherwise `ms.E(s, k - 1)` plus `s[k - 1]`.
    /// Two guarded equations rather than one `ite` keep Z3's search for a
    /// counterexample from case splitting on array equalities.
    pub(super) fn prefix_equations(&self) -> String {
        let mut out = String::new();
        for (boolean, s, k) in &self.prefixes {
            let sort = if *boolean { Sort::Bool } else { Sort::Int };
            let f = if *boolean { "ms.Bool" } else { "ms.Int" };
            let last = format!("(select {s} (- {k} 1))");
            let step = bump(&format!("({f} {s} (- {k} 1))"), &last, "+");
            writeln!(
                out,
                "(assert (=> (<= {k} 0) (= ({f} {s} {k}) {})))\n(assert (=> (> {k} 0) (= ({f} {s} {k}) {step})))",
                empty_bag(sort)
            )
            .unwrap();
        }
        out
    }

    /// An array with unknown contents: an input, a value carried around a
    /// loop or the result of a call described by its contract.
    pub(super) fn opaque(&mut self, sort: Sort) -> ArrayTerm {
        let storage = format!("a{}", self.id);
        self.id += 1;
        writeln!(
            self.query.smt,
            "(declare-const {storage} {})",
            storage_sort(sort)
        )
        .unwrap();
        // Loop-carried arrays and call results of the executed body exist.
        if !self.unexecuted && !self.mathematical() {
            self.real_arrays.insert(storage.clone());
        }
        let len = self.fresh(Sort::Int);
        writeln!(self.query.smt, "(assert (>= {len} 0))").unwrap();
        let bag = self.bags.then(|| self.prefix(sort, &storage, &len));
        ArrayTerm {
            storage,
            len,
            sort,
            bag,
            seam: None,
        }
    }

    /// Like `opaque`, for a parameter of the function being verified
    /// (`ground`) or a formal parameter of a ghost definition.
    pub(super) fn parameter_array(
        &mut self,
        sort: Sort,
        len: String,
        storage: String,
        ground: bool,
    ) -> ArrayTerm {
        let bag = self
            .bags
            .then(|| self.prefix_term(sort, &storage, &len, ground));
        ArrayTerm {
            storage,
            len,
            sort,
            bag,
            seam: None,
        }
    }

    /// Translate any expression: an array value or a scalar term.
    pub(super) fn value(&mut self, e: &Expr) -> Result<Value> {
        if self.array_sort(e.span).is_some() {
            Ok(Value::Array(self.array(e)?))
        } else {
            Ok(Value::Scalar(self.expr(e)?))
        }
    }

    pub(super) fn array(&mut self, e: &Expr) -> Result<ArrayTerm> {
        self.array_term(e).inspect_err(|_| {
            self.failure.get_or_insert(e.span);
        })
    }

    fn array_term(&mut self, e: &Expr) -> Result<ArrayTerm> {
        use ExprKind::*;
        let sort = self
            .array_sort(e.span)
            .ok_or("expected an array expression")??;
        if self.terms && !matches!(e.kind, Var(_)) {
            return Err("array construction is unsupported in proof terms");
        }
        match &e.kind {
            Var(name) => {
                if self.env.contains_key(&name.text) {
                    return Err("expected an unshadowed array");
                }
                self.arrays
                    .get(&name.text)
                    .map(|(a, _)| a.clone())
                    .ok_or("unsupported array reference")
            }
            Array(items) => self.literal(sort, items),
            Method(base, name, args) if name.text == "push" && args.len() == 1 => {
                let a = self.array(base)?;
                let item = self.expr(&args[0])?;
                self.push(a, &item)
            }
            Method(base, name, args)
                if matches!(name.text.as_str(), "concat" | "extend") && args.len() == 1 =>
            {
                let a = self.array(base)?;
                let b = self.array(&args[0])?;
                self.concat(a, b)
            }
            Method(inner, name, args)
                if matches!(name.text.as_str(), "unwrap" | "expect" | "unwrap_or") =>
            {
                let (base, lo, hi) = slice_call(inner).ok_or("unsupported array expression")?;
                let (range, slice) = self.slice(base, lo, hi)?;
                if name.text == "unwrap_or" {
                    // unwrap_or evaluates its argument even for Some.
                    let fallback = self.array(args.first().ok_or("missing argument")?)?;
                    Ok(self.choose(&range, slice, fallback))
                } else {
                    // expect evaluates its message first; a message cannot
                    // change the state the verifier tracks.
                    if let Some(message) = args.first() {
                        self.expr(message)?;
                    }
                    self.require(range, e.span, "slice bounds");
                    Ok(slice)
                }
            }
            If(test, yes, no) => {
                let no = no.as_deref().ok_or("an array-valued if requires else")?;
                let test = self.expr(test)?;
                let a = self.branch_with(yes, &test, Self::array_or_never)?;
                let b = self.branch_with(no, &format!("(not {test})"), Self::array_or_never)?;
                match (a, b) {
                    (Some(a), Some(b)) => Ok(self.choose(&test, a, b)),
                    (Some(a), None) => Ok(a),
                    (None, Some(b)) => Ok(b),
                    (None, None) => Err("unreachable array value"),
                }
            }
            Block(stmts, tail) => {
                let tail = tail.as_deref().ok_or("an array block requires a value")?;
                self.block_with(stmts, tail, |v, e| v.array(e))
            }
            Call(name, args)
                if self
                    .program
                    .functions
                    .iter()
                    .any(|f| f.name.text == name.text) =>
            {
                match self.invoke(name, args, e.span)? {
                    Value::Array(a) => Ok(a),
                    Value::Scalar(_) => Err("expected an array result"),
                }
            }
            _ => Err("unsupported array expression"),
        }
    }

    // The value of a branch, or None when it never completes (return, break).
    fn array_or_never(&mut self, e: &Expr) -> Result<Option<ArrayTerm>> {
        if self.checked.type_at(e.span) == Some(&Ty::Never) {
            self.expr(e)?;
            Ok(None)
        } else {
            self.array(e).map(Some)
        }
    }

    /// `if test {a} else {b}` on every component.
    pub(super) fn choose(&mut self, test: &str, a: ArrayTerm, b: ArrayTerm) -> ArrayTerm {
        if a == b {
            return a;
        }
        let sort = a.sort;
        let storage = if a.storage == b.storage {
            a.storage
        } else {
            self.materialize(format!("(ite {test} {} {})", a.storage, b.storage), sort)
        };
        let len = if a.len == b.len {
            a.len
        } else {
            self.define(format!("(ite {test} {} {})", a.len, b.len), Sort::Int)
        };
        let seam = if a.seam == b.seam { a.seam } else { None };
        let bag = match (a.bag, b.bag) {
            (Some(x), Some(y)) if x == y => Some(x),
            (Some(x), Some(y)) => Some(self.bind(format!("(ite {test} {x} {y})"), &bag_sort(sort))),
            _ => None,
        };
        ArrayTerm {
            storage,
            len,
            sort,
            bag,
            seam,
        }
    }

    fn literal(&mut self, sort: Sort, items: &[Expr]) -> Result<ArrayTerm> {
        let default = if sort == Sort::Bool { "false" } else { "0" };
        let mut storage = format!("((as const {}) {default})", storage_sort(sort));
        let mut bag = self.bags.then(|| empty_bag(sort));
        for (k, item) in items.iter().enumerate() {
            let term = self.expr(item)?;
            storage = format!("(store {storage} {k} {term})");
            if let Some(b) = &mut bag {
                *b = bump(b, &term, "+");
            }
        }
        let storage = self.materialize(storage, sort);
        let bag = bag.map(|b| self.bind(b, &bag_sort(sort)));
        Ok(ArrayTerm {
            storage,
            len: items.len().to_string(),
            sort,
            bag,
            seam: None,
        })
    }

    // No array value has more than Int.MAX elements: every element occupies
    // at least one byte and an allocation larger than the address space
    // fails at run time (out of memory, outside the verified properties).
    fn grown(&mut self, len: String) -> String {
        let len = self.define(len, Sort::Int);
        // Only an array that is built exists (ADR 0092).
        if self.executed() {
            self.assume(&bounded(&len));
        }
        len
    }

    fn push(&mut self, a: ArrayTerm, item: &str) -> Result<ArrayTerm> {
        let len = self.grown(format!("(+ {} 1)", a.len));
        let storage = self.materialize(format!("(store {} {} {item})", a.storage, a.len), a.sort);
        let bag = a
            .bag
            .map(|b| self.bind(bump(&b, item, "+"), &bag_sort(a.sort)));
        Ok(ArrayTerm {
            storage,
            len,
            sort: a.sort,
            bag,
            seam: None,
        })
    }

    fn concat(&mut self, a: ArrayTerm, b: ArrayTerm) -> Result<ArrayTerm> {
        // Models do not evaluate lambda storage or multiset equality, so
        // obligations become constants that imply their violation.
        self.quantified = true;
        let len = self.grown(format!("(+ {} {})", a.len, b.len));
        let storage = self.materialize(
            format!(
                "(lambda ((ai Int)) (ite (< ai {}) (select {} ai) (select {} (- ai {}))))",
                a.len, a.storage, b.storage, a.len
            ),
            a.sort,
        );
        let (bag, seam) = match (a.bag, b.bag) {
            (Some(x), Some(y)) => (
                Some(self.bind(
                    format!("((_ map (+ (Int Int) Int)) {x} {y})"),
                    &bag_sort(a.sort),
                )),
                Some((a.len, x)),
            ),
            _ => (None, None),
        };
        Ok(ArrayTerm {
            storage,
            len,
            sort: a.sort,
            bag,
            seam,
        })
    }

    /// `base.slice(lo, hi)`: whether it is Some, and its value in that case.
    fn slice(&mut self, base: &Expr, lo: &Expr, hi: &Expr) -> Result<(String, ArrayTerm)> {
        let a = self.array(base)?;
        let lo = self.expr(lo)?;
        let hi = self.expr(hi)?;
        self.quantified = true;
        let range = self.define(
            format!("(and (<= 0 {lo}) (<= {lo} {hi}) (<= {hi} {}))", a.len),
            Sort::Bool,
        );
        let storage = self.materialize(
            format!("(lambda ((ai Int)) (select {} (+ ai {lo})))", a.storage),
            a.sort,
        );
        let len = self.define(format!("(- {hi} {lo})"), Sort::Int);
        let bag = if let Some(whole) = &a.bag {
            // A constructed array's multiset is that of its storage prefix.
            // This holds on every execution that reaches the slice.
            let all = self.prefix(a.sort, &a.storage, &a.len);
            if *whole != all {
                self.assume(&format!("(= {whole} {all})"));
            }
            // The first positions of a concatenation are its left operand.
            if let Some((n, front)) = &a.seam {
                let prefix = self.prefix(a.sort, &a.storage, n);
                self.assume(&format!("(= {prefix} {front})"));
            }
            let upper = self.prefix(a.sort, &a.storage, &hi);
            let lower = self.prefix(a.sort, &a.storage, &lo);
            Some(self.bind(
                format!("((_ map (- (Int Int) Int)) {upper} {lower})"),
                &bag_sort(a.sort),
            ))
        } else {
            None
        };
        Ok((
            range,
            ArrayTerm {
                storage,
                len,
                sort: a.sort,
                bag,
                seam: None,
            },
        ))
    }

    /// Whether `e` is `array.slice(lo, hi)`.
    pub(super) fn is_slice(&self, e: &Expr) -> bool {
        slice_call(e).is_some_and(|(array, _, _)| self.array_sort(array.span).is_some())
    }

    /// `slice(lo, hi).is_some()` and `.is_none()` without a datatype.
    pub(super) fn slice_test(&mut self, e: &Expr, method: &str) -> Result<String> {
        let (array, lo, hi) = slice_call(e).ok_or("expected a slice")?;
        let (range, _) = self.slice(array, lo, hi)?;
        Ok(if method == "is_some" {
            range
        } else {
            self.define(format!("(not {range})"), Sort::Bool)
        })
    }

    /// `a.is_permutation_of(b)`: equal lengths and equal multisets.
    pub(super) fn permutation(&mut self, base: &Expr, other: &Expr) -> Result<String> {
        if self.terms {
            return Err("permutations are unsupported in proof terms");
        }
        let a = self.array(base)?;
        let b = self.array(other)?;
        let (Some(x), Some(y)) = (&a.bag, &b.bag) else {
            return Err("untracked multiset");
        };
        self.quantified = true;
        Ok(self.define(
            format!("(and (= {} {}) (= {x} {y}))", a.len, b.len),
            Sort::Bool,
        ))
    }

    /// `name = value`, `name[index] = value` and compound element updates
    /// of a mutable array binding, in run-time order: index, bounds, old
    /// element, right-hand side, bounds of the (possibly reassigned) array.
    pub(super) fn assign_array(
        &mut self,
        name: &Name,
        index: Option<&Expr>,
        op: &str,
        rhs: &Expr,
    ) -> Result<()> {
        if self.terms {
            return Err("array assignment is unsupported in proof terms");
        }
        let mutable = self
            .arrays
            .get(&name.text)
            .map(|(_, mutable)| *mutable)
            .ok_or("unbound assignment")?;
        if !mutable {
            return Err("assignment to an immutable array");
        }
        let Some(index) = index else {
            if op != "=" {
                return Err("compound assignment to an array");
            }
            let value = self.array(rhs)?;
            self.arrays.insert(name.text.clone(), (value, true));
            return Ok(());
        };
        let i = self.expr(index)?;
        // Reload after evaluating the index: the index expression itself may
        // have mutated or replaced `name` before bounds checking and reading
        // the old element (matches eval.rs and backend.rs).
        let (current, _) = self.arrays[&name.text].clone();
        let inside = |a: &ArrayTerm| format!("(and (<= 0 {i}) (< {i} {}))", a.len);
        self.require(inside(&current), index.span, "array bounds");
        let old = if op == "=" {
            None
        } else {
            let value = self.define(format!("(select {} {i})", current.storage), current.sort);
            if self.machine_elements(&current) {
                self.assume(&bounded(&value));
            }
            Some(value)
        };
        let mut item = self.expr(rhs)?;
        if let Some(old) = old {
            if current.sort != Sort::Int {
                return Err("compound assignments require Int or F64");
            }
            item = self.arithmetic(op.strip_suffix('=').unwrap_or(op), &old, &item, name.span)?;
        }
        let (target, _) = self.arrays[&name.text].clone();
        if target != current {
            self.require(inside(&target), index.span, "array bounds");
        }
        let storage = self.materialize(
            format!("(store {} {i} {item})", target.storage),
            target.sort,
        );
        let bag = target.bag.as_ref().map(|b| {
            let previous = format!("(select {} {i})", target.storage);
            let removed = bump(b, &previous, "-");
            self.bind(bump(&removed, &item, "+"), &bag_sort(target.sort))
        });
        self.arrays.insert(
            name.text.clone(),
            (
                ArrayTerm {
                    storage,
                    len: target.len,
                    sort: target.sort,
                    bag,
                    seam: None,
                },
                true,
            ),
        );
        Ok(())
    }

    /// Merge mutable arrays that were visible before a guarded region:
    /// the new value where `guard` held, the old one otherwise.
    pub(super) fn join_arrays(&mut self, before: &Arrays, guard: &str) {
        for (name, (old, mutable)) in before {
            if !mutable {
                continue;
            }
            let Some((now, _)) = self.arrays.get(name).cloned() else {
                continue;
            };
            if now != *old {
                let joined = self.choose(guard, now, old.clone());
                self.arrays.insert(name.clone(), (joined, true));
            }
        }
    }

    /// Forget the value of every mutable array (loop head).
    pub(super) fn havoc_arrays(&mut self) {
        for (name, (a, mutable)) in self.arrays.clone() {
            if mutable {
                let fresh = self.opaque(a.sort);
                self.arrays.insert(name, (fresh, true));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Query, generate};

    fn generated(source: &str, terms: bool) -> Result<Query, &'static str> {
        let program = shiki_syntax::parse(source).unwrap();
        let checked = shiki_interpreter::check(&program).unwrap();
        let f = program
            .functions
            .iter()
            .find(|f| f.name.text == "f")
            .unwrap();
        generate(f, &program, &checked, false, terms).map_err(|e| e.reason)
    }

    fn query(source: &str) -> Query {
        generated(source, false).unwrap_or_else(|e| panic!("{source}: {e}"))
    }

    fn count(q: &Query, kind: &str) -> usize {
        q.obligations.iter().filter(|(k, _)| *k == kind).count()
    }

    // The trigger terms of every quantifier in a query.
    fn patterns(smt: &str) -> Vec<&str> {
        smt.match_indices(":pattern (")
            .map(|(at, prefix)| {
                let rest = &smt[at + prefix.len()..];
                let mut depth = 0;
                let end = rest
                    .char_indices()
                    .find_map(|(i, c)| {
                        depth += match c {
                            '(' => 1,
                            ')' => -1,
                            _ => 0,
                        };
                        (depth == 0).then_some(i + 1)
                    })
                    .unwrap();
                &rest[..end]
            })
            .collect()
    }

    #[test]
    fn element_writes_check_bounds_against_the_array_they_store_into() {
        let q = query(
            "fn f(xs:Array[Int],i:Int)->Array[Int]\nensures result.len()==xs.len()\n{let mut ys=xs\nys[i]=0\nys}",
        );
        assert_eq!(count(&q, "array bounds"), 1);
        assert!(q.smt.contains("(store a"), "{}", q.smt);
        // The right-hand side reassigns the array: the index is checked
        // against the old value first and the new value before the store.
        let q = query(
            "fn f(xs:Array[Int],v:Int)->Array[Int]\nrequires xs.len()>0\n{let mut ys=xs\nys[0]={ys=[]\nv}\nys}",
        );
        assert_eq!(count(&q, "array bounds"), 2);
        // A compound update reads the old element and checks the arithmetic.
        let q = query(
            "fn f(xs:Array[Int])->Array[Int]\nrequires xs.len()>0\n{let mut ys=xs\nys[0]+=1\nys}",
        );
        assert_eq!(count(&q, "array bounds"), 1);
        assert_eq!(count(&q, "overflow"), 1);
        // An index expression that mutates the array must be reflected before
        // bounds checking and reading the old element in a compound update.
        let q = query("fn f()->Int\nensures result==3\n{let mut a=[1]\na[{a[0]=2\n0}]+=1\na[0]}");
        assert!(
            !q.smt.contains("(select a0 0)") && q.smt.contains("(select a2 0)"),
            "{}",
            q.smt
        );
        // An index expression that replaces the array with an empty one checks
        // bounds against the reloaded array length (0), not the pre-index length.
        let q = query("fn f()->Array[Int]\n{let mut a=[1]\na[{a=[]\n0}]=2\na}");
        assert!(q.smt.contains("(< 0 0)"), "{}", q.smt);
    }

    #[test]
    fn slices_check_their_range_only_when_unwrapped() {
        let src =
            |body: &str| format!("fn f(a:Array[Int],i:Int)->Int\nensures result>=0\n{{{body}}}");
        assert_eq!(
            count(
                &query(&src("a.slice(i,a.len()).unwrap().len()")),
                "slice bounds"
            ),
            1
        );
        assert_eq!(
            count(
                &query(&src("a.slice(i,a.len()).expect(\"range\").len()")),
                "slice bounds"
            ),
            1
        );
        for body in [
            "a.slice(i,a.len()).unwrap_or(a).len()",
            "if a.slice(0,i).is_some() {1} else {0}",
            "if a.slice(0,i).is_none() {0} else {1}",
        ] {
            assert_eq!(count(&query(&src(body)), "slice bounds"), 0, "{body}");
        }
    }

    #[test]
    fn unsupported_array_programs_fail_closed_with_a_reason() {
        for (src, reason) in [
            (
                "fn f(a:Array[String])->Int\nensures result>=0\n{a.len()}",
                "only Int and Bool array elements are supported",
            ),
            (
                "fn f(a:Array[F64])->Array[F64]\nensures result.len()==a.len()+1\n{a.push(1.0)}",
                "only Int and Bool array elements are supported",
            ),
            (
                "fn f(a:Array[Int],b:Array[Int])->Bool\nensures result\n{a==b}",
                "array equality is unsupported; compare len() and elements, or use is_permutation_of",
            ),
            (
                "fn f(a:Array[Int])->Int\nensures result>=0\n{match a.slice(0,1) {Some(s)=>s.len(), None=>0}}",
                "a slice must be unwrapped with unwrap, expect or unwrap_or, or tested with is_some or is_none",
            ),
        ] {
            assert_eq!(generated(src, false).err(), Some(reason), "{src}");
        }
        for (src, reason) in [
            (
                "fn f(a:Array[Int])->Array[Int]\nensures result.len()==a.len()+1\n{a.push(0)}",
                "array construction is unsupported in proof terms",
            ),
            (
                "fn f(a:Array[Int])->Int\nrequires a.len()>0\nensures result==1\n{let mut b=a\nb[0]=1\nb[0]}",
                "array assignment is unsupported in proof terms",
            ),
            (
                "fn f(a:Array[Int])->Bool\nensures result\n{a.is_permutation_of(a)}",
                "permutations are unsupported in proof terms",
            ),
        ] {
            assert_eq!(generated(src, true).err(), Some(reason), "{src}");
        }
    }

    #[test]
    fn multisets_appear_only_with_permutations_and_never_as_axioms() {
        let plain = query(
            "fn f(xs:Array[Int])->Array[Int]\nensures result.len()==xs.len()+1\nensures result[xs.len()]==0\n{xs.push(0)}",
        );
        assert!(!plain.smt.contains("ms."), "{}", plain.smt);
        assert!(plain.split_queries().is_empty());

        let q = query(
            "fn f(xs:Array[Int])->Array[Int]\nensures result.len()==xs.len()+1\nensures result.is_permutation_of(xs.push(0))\n{xs.push(0)}",
        );
        assert!(
            q.smt
                .contains("(declare-fun ms.Int ((Array Int Int) Int) (Array Int Int))")
        );
        assert!(!q.smt.contains("ms.Bool"));
        // One guarded step of the prefix definition per ground term: no
        // quantified or recursive definition, no ite over multisets.
        let unfoldings = q
            .smt
            .lines()
            .filter(|l| l.starts_with("(assert (=> (") && l.contains("(ms.Int "))
            .collect::<Vec<_>>();
        assert!(!unfoldings.is_empty(), "{}", q.smt);
        for line in q.smt.lines().filter(|l| l.contains("ms.Int")) {
            assert!(
                !line.contains("forall")
                    && !line.contains("define-fun-rec")
                    && !line.contains("define-funs-rec")
                    && !line.contains("(ite (<="),
                "{line}"
            );
        }
        assert!(
            q.smt.contains(
                "(assert (=> (<= v0 0) (= (ms.Int a2 v0) ((as const (Array Int Int)) 0))))"
            ),
            "{}",
            q.smt
        );

        let q = query("fn f(xs:Array[Bool])->Bool\nensures result\n{xs.is_permutation_of(xs)}");
        assert!(
            q.smt
                .contains("(declare-fun ms.Bool ((Array Int Bool) Int) (Array Bool Int))")
        );
        assert!(!q.smt.contains("ms.Int"));
    }

    #[test]
    fn each_split_query_asserts_one_obligation_of_the_same_problem() {
        let q = query(
            "fn f(xs:Array[Int],i:Int,j:Int)->Array[Int]\nrequires 0<=i && i<xs.len() && 0<=j && j<xs.len()\nensures result.is_permutation_of(xs)\n{let mut ys=xs\nlet t=ys[i]\nys[i]=ys[j]\nys[j]=t\nys}",
        );
        let split = q.split_queries();
        assert_eq!(split.len(), q.obligations.len());
        let common = &q.smt[..q.smt.rfind("(assert (or").unwrap()];
        for (k, script) in split.iter().enumerate() {
            assert_eq!(
                script.strip_prefix(common),
                Some(format!("(assert bad{k})\n(check-sat)\n").as_str())
            );
        }
    }

    #[test]
    fn constructed_arrays_are_named_so_quantifiers_have_triggers() {
        let q = query(
            "fn f(xs:Array[Int])->Array[Int]\nensures forall k: Int :: 0<=k && k<xs.len() ==> result[k]==xs[k]\n{let mut ys=xs.push(1)\nys[0]=ys[0]\nys}",
        );
        let patterns = patterns(&q.smt);
        assert!(!patterns.is_empty(), "{}", q.smt);
        for p in patterns {
            assert!(
                p.starts_with("(select a") && !p[1..].contains('('),
                "{p} in {}",
                q.smt
            );
        }
    }

    #[test]
    fn loops_forget_the_arrays_they_may_change() {
        let src = |body: &str| {
            format!(
                "fn f(xs:Array[Int])->Array[Int]\nensures result.len()==xs.len()\n{{let mut ys=xs\nlet mut i=0\nwhile i<ys.len()\ninvariant 0<=i && ys.len()==xs.len()\ndecreases ys.len()-i\n{{{body}\ni+=1}}\nys}}"
            )
        };
        let declared = |q: &Query| q.smt.matches("(declare-const a").count();
        // The parameter, a fresh value at the loop head and the stored one.
        assert_eq!(declared(&query(&src("ys[i]=0"))), 3);
        // An immutable array keeps its value across the loop.
        let q = query(
            "fn f(xs:Array[Int])->Int\nensures result==xs.len()\n{let mut i=0\nwhile i<xs.len()\ninvariant 0<=i && i<=xs.len()\ndecreases xs.len()-i\n{i+=1}\ni}",
        );
        assert_eq!(declared(&q), 1);
    }
}
