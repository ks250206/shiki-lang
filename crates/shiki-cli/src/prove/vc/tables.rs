//! `Map[K, V]` and `Set[K]` values (ADR 0092). A map is a datatype of two
//! fields: its table `(Array K (Option V))` (`None` for an absent key) and
//! its length. A set is `(Array K Bool)` and its length. Both are values:
//! `insert` and `remove` build new terms. The length changes only when the
//! key's presence changes, so it always equals the number of keys of the
//! value at run time; the domain predicate adds the facts that hold for
//! every real map (`0 <= len <= Int.MAX`, and `len == 0` exactly for the
//! empty table). Structural `=` of two values is Shiki's `==`: equal real
//! tables have equal lengths. Keys are Int, fixed-width integers, Bool and
//! String (the key types of the runtime without Char).
use super::*;

/// The SMT sorts of a table: key, element (`Option V` or `Bool`) and the
/// constructor of an absent entry.
#[derive(Clone)]
pub(super) struct Table {
    key: Sort,
    /// The `Option V` datatype of a map; `None` for a set.
    value: Option<usize>,
}

impl Vc<'_> {
    /// Declare the datatype of a `Map[K, V]` or `Set[K]` type.
    pub(super) fn table_sort(&mut self, ty: &Ty, depth: usize) -> Result<Sort> {
        if self.terms {
            return Err("maps and sets are unsupported in proof terms");
        }
        let (key, value) = match ty {
            Ty::Map(k, v) => (k, Some(v)),
            Ty::Set(k) => (k, None),
            _ => return Err("expected a map or a set"),
        };
        if !matches!(**key, Ty::Int | Ty::Bool | Ty::String | Ty::Fixed(_)) {
            return Err("map and set keys must be Int, Bool, String or fixed-width integers");
        }
        let key = self.data_sort(key, depth + 1)?;
        let value = match value {
            Some(v) => match self.data_sort(&Ty::Option(v.clone()), depth + 1)? {
                Sort::Data(o) => Some(o),
                _ => return Err("expected an Option"),
            },
            None => None,
        };
        let id = self.data.len();
        let element = value.map_or("Bool".to_string(), |o| format!("D{o}"));
        let empty = format!(
            "((as const (Array {} {element})) {})",
            key.name(),
            self.absent(value)
        );
        let tag = if value.is_some() { "Map" } else { "Set" };
        self.query
            .constructors
            .insert(format!("c{id}_0"), tag.into());
        writeln!(
            self.query.smt,
            "(declare-datatype D{id} ((c{id}_0 (s{id}_0_0 (Array {} {element})) (s{id}_0_1 Int))))\n\
             (define-fun valid{id} ((x D{id})) Bool (and (<= 0 (s{id}_0_1 x)) (<= (s{id}_0_1 x) 9223372036854775807) (= (= (s{id}_0_1 x) 0) (= (s{id}_0_0 x) {empty}))))",
            key.name()
        )
        .unwrap();
        self.data
            .push(Data::table(ty.clone(), Table { key, value }));
        Ok(Sort::Data(id))
    }

    // The table entry of an absent key: `None` or `false`.
    fn absent(&self, value: Option<usize>) -> String {
        match value {
            Some(o) => format!("c{o}_{}", self.variant(o, "None").unwrap_or(0)),
            None => "false".into(),
        }
    }

    fn table_of(&self, span: Span) -> Option<(usize, Table)> {
        if !matches!(self.checked.type_at(span), Some(Ty::Map(..) | Ty::Set(_))) {
            return None;
        }
        let ty = self.checked.type_at(span)?;
        self.data
            .iter()
            .position(|d| &d.ty == ty)
            .and_then(|i| Some((i, self.data[i].table.clone()?)))
    }

    /// `Map.new()` and `Set.new()`.
    pub(super) fn empty_table(&mut self, span: Span) -> Result<String> {
        let Sort::Data(i) = self.sort(span)? else {
            return Err("expected a map or a set");
        };
        let table = self.data[i]
            .table
            .clone()
            .ok_or("expected a map or a set")?;
        let element = table.value.map_or("Bool".to_string(), |o| format!("D{o}"));
        Ok(format!(
            "(c{i}_0 ((as const (Array {} {element})) {}) 0)",
            table.key.name(),
            self.absent(table.value)
        ))
    }

    /// Whether `base` is a map or a set: its type is declared first.
    pub(super) fn is_table(&mut self, base: &Expr) -> bool {
        matches!(
            self.checked.type_at(base.span),
            Some(Ty::Map(..) | Ty::Set(_))
        ) && self.sort(base.span).is_ok()
    }

    /// A method of a map or a set receiver.
    pub(super) fn table_method(
        &mut self,
        base: &Expr,
        name: &str,
        args: &[Expr],
    ) -> Result<String> {
        let m = self.expr(base)?;
        let (i, table) = self.table_of(base.span).ok_or("expected a map or a set")?;
        let t = format!("(s{i}_0_0 {m})");
        let len = format!("(s{i}_0_1 {m})");
        // Whether the key is present: Some(..) or true.
        let present = |v: &Self, key: &str| match table.value {
            Some(o) => format!(
                "((_ is c{o}_{}) (select {t} {key}))",
                v.variant(o, "Some").unwrap_or(1)
            ),
            None => format!("(select {t} {key})"),
        };
        let map = table.value.is_some();
        match (name, args) {
            ("len", []) => Ok(self.define(len, Sort::Int)),
            ("is_empty", []) => Ok(self.define(format!("(= {len} 0)"), Sort::Bool)),
            ("contains_key", [key]) if map => {
                let key = self.expr(key)?;
                Ok(self.define(present(self, &key), Sort::Bool))
            }
            ("contains", [key]) if !map => {
                let key = self.expr(key)?;
                Ok(self.define(present(self, &key), Sort::Bool))
            }
            ("get", [key]) if map => {
                let key = self.expr(key)?;
                let o = table.value.expect("map");
                let value = self.define(format!("(select {t} {key})"), Sort::Data(o));
                // Stored values of a map the body built or received are
                // values of V. A contract may build a map from unexecuted
                // terms (`s + s`, a ghost result behind a binding), and a
                // ghost term is mathematical: neither gets that bound.
                if self.executed() {
                    self.assume(&format!("(valid{o} {value})"));
                }
                Ok(value)
            }
            ("insert", [key, value]) if map => {
                let key = self.expr(key)?;
                let value = self.expr(value)?;
                let o = table.value.expect("map");
                let some = self.variant(o, "Some")?;
                let has = present(self, &key);
                Ok(self.define(
                    format!(
                        "(c{i}_0 (store {t} {key} (c{o}_{some} {value})) (ite {has} {len} (+ {len} 1)))"
                    ),
                    Sort::Data(i),
                ))
            }
            ("insert", [key]) if !map => {
                let key = self.expr(key)?;
                let has = present(self, &key);
                Ok(self.define(
                    format!("(c{i}_0 (store {t} {key} true) (ite {has} {len} (+ {len} 1)))"),
                    Sort::Data(i),
                ))
            }
            ("remove", [key]) => {
                let key = self.expr(key)?;
                let has = present(self, &key);
                let absent = self.absent(table.value);
                Ok(self.define(
                    format!("(c{i}_0 (store {t} {key} {absent}) (ite {has} (- {len} 1) {len}))"),
                    Sort::Data(i),
                ))
            }
            _ => Err("unsupported Map or Set method"),
        }
    }

    /// Whether values of this datatype contain a map, a set or a value
    /// with an invariant: values whose solver terms can be unreal.
    pub(super) fn holds_table(&self, i: usize, seen: &mut BTreeSet<usize>) -> bool {
        if !seen.insert(i) {
            return false;
        }
        let data = &self.data[i];
        if data.table.is_some() || self.guard_of(i).is_some() {
            return true;
        }
        if let Some(enums::EnumColl::Map {
            value: Sort::Data(j),
            ..
        }) = data.enum_coll
        {
            return self.holds_table(j, seen);
        }
        let fields: Vec<usize> = data
            .variants
            .iter()
            .flat_map(|(_, fields)| fields.iter().copied())
            .filter_map(|s| match s {
                Sort::Data(j) => Some(j),
                _ => None,
            })
            .collect();
        fields.into_iter().any(|j| self.holds_table(j, seen))
    }

    /// Record an opaque value (an input, a loop-carried value, a result
    /// described by a contract) that is or holds a map, a set or a value
    /// with an invariant. `real`: the value exists at run time (not a
    /// formal parameter of a ghost fn), so its invariant can be assumed.
    pub(super) fn track_opaque(&mut self, term: &str, sort: Sort, real: bool) {
        let Sort::Data(i) = sort else {
            return;
        };
        if !self.holds_table(i, &mut BTreeSet::new()) {
            return;
        }
        // A formal parameter of a ghost fn ranges over mathematical maps
        // and records: a model of one is no value of the program.
        if !real {
            self.query.relaxed = true;
            return;
        }
        if self.guard_of(i).is_some() {
            // Fields of a guarded record that hold such values again stay
            // relaxed; the record itself satisfies its invariant.
            let nested = self.data[i]
                .variants
                .iter()
                .flat_map(|(_, f)| f.iter().copied())
                .any(
                    |s| matches!(s, Sort::Data(j) if self.holds_table(j, &mut BTreeSet::from([i]))),
                );
            // State the invariant even when a nested value stays relaxed.
            if !self.assume_invariant(term, i) || nested {
                self.query.relaxed = true;
            }
            return;
        }
        let Some(table) = self.data[i].table.clone() else {
            self.query.relaxed = true;
            return;
        };
        if table
            .value
            .is_some_and(|o| self.holds_table(o, &mut BTreeSet::new()))
        {
            self.query.relaxed = true;
            return;
        }
        let witness = self.witness(term, i, &table);
        self.query.witnesses.push(witness);
    }

    // `term` is a real map or set of at most WITNESS entries: distinct keys
    // k0, k1, ... (machine values), the first `len` of them present. Using a
    // chain of `store`s over `(as const ...)` keeps the witness quantifier-free
    // across Z3 versions (including string-keyed maps on Z3 4.13+).
    fn witness(&mut self, term: &str, i: usize, table: &Table) -> String {
        let bound = if table.key == Sort::Bool { 2 } else { WITNESS };
        let prefix = format!("w{}", self.id);
        self.id += 1;
        let (t, n) = (format!("(s{i}_0_0 {term})"), format!("(s{i}_0_1 {term})"));
        let mut out = format!("(assert (<= {n} {bound}))\n");
        let absent = self.absent(table.value);
        let value_sort = table
            .value
            .map_or_else(|| "Bool".into(), |o| format!("D{o}"));
        let mut entries = format!(
            "((as const (Array {} {value_sort})) {absent})",
            table.key.name()
        );
        let mut keys = vec![];
        for j in 0..bound {
            let key = format!("{prefix}.k{j}");
            writeln!(out, "(declare-const {key} {})", table.key.name()).unwrap();
            if let Some(test) = table.key.domain(&key) {
                writeln!(out, "(assert {test})").unwrap();
            }
            let stored = match table.value {
                Some(o) => {
                    let element = format!("{prefix}.e{j}");
                    let some = self.variant(o, "Some").unwrap_or(1);
                    writeln!(
                        out,
                        "(declare-const {element} D{o})\n(assert (and ((_ is c{o}_{some}) {element}) (valid{o} {element})))"
                    )
                    .unwrap();
                    format!("(ite (< {j} {n}) {element} {absent})")
                }
                None => format!("(< {j} {n})"),
            };
            entries = format!("(store {entries} {key} {stored})");
            keys.push(key);
        }
        if keys.len() > 1 {
            writeln!(out, "(assert (distinct {}))", keys.join(" ")).unwrap();
        }
        writeln!(out, "(assert (= {t} {entries}))").unwrap();
        out
    }
}

/// The largest opaque map or set of a counterexample.
const WITNESS: usize = 8;

#[cfg(test)]
mod tests {
    use super::super::text::tests::{count, generated, query, strict};

    #[test]
    fn maps_and_sets_are_tables_with_a_length_that_follows_presence() {
        let q = query(
            "fn f(k:String)->Int\nensures result == 1\n{let m: Map[String, Int] = Map.new()\nm.insert(k, 1).insert(k, 2).len()}",
        );
        assert!(
            q.smt
                .contains("(declare-datatype D1 ((c1_0 (s1_0_0 (Array String D0)) (s1_0_1 Int))))"),
            "{}",
            q.smt
        );
        // Map.new(): every key absent and length 0; insert grows only for an
        // absent key.
        assert!(
            q.smt
                .contains("(c1_0 ((as const (Array String D0)) c0_0) 0)"),
            "{}",
            q.smt
        );
        assert!(
            q.smt.contains("(ite ((_ is c0_1) (select (s1_0_0 "),
            "{}",
            q.smt
        );
        // A constructed map needs no witness to read a counterexample.
        assert!(q.concrete(&q.smt).is_none());
        let q = query(
            "fn f(s:Set[Int],x:Int)->Set[Int]\nensures result.len() <= s.len()\n{s.remove(x)}",
        );
        assert!(q.smt.contains("(store (s0_0_0 v0) v2 false)"), "{}", q.smt);
        assert!(
            q.smt
                .contains("(ite (select (s0_0_0 v0) v2) (- (s0_0_1 v0) 1) (s0_0_1 v0))")
        );
        // The domain of an input: 0 <= len <= Int.MAX, len == 0 iff empty.
        assert!(q.smt.contains("(assert (valid0 v0))"), "{}", q.smt);
        assert!(
            q.smt.contains(
                "(= (= (s0_0_1 x) 0) (= (s0_0_0 x) ((as const (Array Int Bool)) false)))"
            )
        );
    }

    #[test]
    fn counterexamples_use_real_finite_input_tables() {
        let q = query("fn f(m:Map[Int,Bool],k:Int)->Int\nensures result >= 1\n{m.len()}");
        let concrete = q.concrete(&q.smt).expect("witness for an input map");
        // At most 8 distinct machine keys, the first len of them present.
        assert!(
            concrete.contains("(assert (<= (s1_0_1 v0) 8))"),
            "{concrete}"
        );
        assert!(concrete.contains("(assert (distinct w1.k0 "), "{concrete}");
        assert!(concrete.contains("(assert (and ((_ is c0_1) w1.e0) (valid0 w1.e0)))"));
        assert!(concrete.contains("w1.k7 (ite (< 7 (s1_0_1 v0)) w1.e7 c0_0))"));
        assert!(concrete.contains("(store "), "{concrete}");
        assert!(concrete.ends_with("(check-sat)\n"));
        assert!(!q.relaxed);
        // A map inside another value is never read as a counterexample.
        let q = query("fn f(m:Option[Set[Int]])->Bool\nensures result\n{m.is_some()}");
        assert!(q.relaxed);
    }

    #[test]
    fn tables_outside_the_subset_are_unknown() {
        for (source, reason) in [
            (
                "fn f(m:Map[Char,Int])->Int\nensures true\n{m.len()}",
                "keys must be",
            ),
            (
                "fn f(m:Map[Int,F64])->Int\nensures true\n{m.len()}",
                "expected Int",
            ),
            (
                "fn f(m:Map[Int,Int])->Option[Int]\nensures true\n{m.min_key()}",
                "Map or Set method",
            ),
        ] {
            let found = generated(source, "f").err().unwrap_or("proved?");
            assert!(found.contains(reason), "{source}: {found}");
        }
    }

    #[test]
    fn try_from_returns_ok_exactly_when_the_invariant_holds() {
        let source = "struct Account {\n  owner: String,\n  balance: Int,\n  invariant balance >= 0\n}\nfn f(b:Int)->Account\nensures result.balance == b\n{Account.try_from(\"a\", b).unwrap()}";
        let q = query(source);
        assert!(q.smt.contains("\"Account invariant failed\""), "{}", q.smt);
        assert!(
            q.smt
                .contains("(ite v1 (c1_0 (c0_0 \"a\" v0)) (c1_1 \"Account invariant failed\"))"),
            "{}",
            q.smt
        );
        assert_eq!(count(&q, "unwrap"), 1);
        // An input with an invariant satisfies it: try_from built it.
        let q = query(
            "struct Account {\n  owner: String,\n  balance: Int,\n  invariant balance >= 0\n}\nfn f(a:Account)->Int\nensures result >= 0\n{a.balance}",
        );
        assert!(q.smt.contains("(>= (s0_0_1 v0) 0)"), "{}", q.smt);
        assert!(!q.relaxed);
        // Newtypes too, and value() reads the wrapped value.
        let q = query(
            "newtype Percent = Int where self >= 0 && self <= 100\nfn f(p:Percent)->Int\nensures result <= 100\n{p.value()}",
        );
        assert!(q.smt.contains("(<= (s0_0_0 v0) 100)"), "{}", q.smt);
    }

    #[test]
    fn ghost_maps_are_mathematical_and_never_concretized() {
        // A ghost fn's own proof: stored values are unbounded integers.
        let peek = "ghost fn f(m: Map[Int, Int], k: Int) -> Option[Int]\nensures match result { Some(v) => v <= Int.MAX, None => true }\n{ m.get(k) }";
        let q = generated(peek, "f").unwrap();
        assert!(!q.smt.contains("(and true (valid"), "{}", q.smt);
        assert!(!q.smt.contains("(assert (valid"), "{}", q.smt);
        // Its map parameter is no real map: a model is no counterexample.
        assert!(q.relaxed);
        // A real map's stored values are machine values.
        let q =
            query("fn f(m: Map[Int, Int], k: Int) -> Int\nensures true\n{ m.get(k).unwrap_or(0) }");
        assert!(q.smt.contains("(and true (valid0 "), "{}", q.smt);
        assert!(!q.relaxed);
        // An induction hypothesis describes a map only by its contract.
        let build = "ghost fn f(n: Int) -> Map[Int, Int]\nrequires n >= 0\nensures result.len() == n\ndecreases n\n{ if n == 0 { Map.new() } else { f(n - 1).insert(n, n) } }";
        assert!(generated(build, "f").unwrap().relaxed);
    }

    #[test]
    fn invariants_assume_only_runtime_trap_checks() {
        // A callee contract with a ghost clause is erased at run time: the
        // invariant is never assumed and a model is no counterexample.
        let exploit = "ghost fn bad() -> Bool { false }\nfn helper(x: Int) -> Bool\nrequires bad()\n{ true }\nstruct S { x: Int, invariant helper(x) }\nfn f(s: S) -> Bool\nensures false\n{ true }";
        let q = query(exploit);
        assert!(q.relaxed);
        // Trap checks (here a division) passed when the value was built.
        let q = query(
            "struct S { x: Int, y: Int, invariant y != 0 && x / y > 0 }\nfn f(s: S) -> Bool\nensures s.x != 0\n{ true }",
        );
        assert!(!q.relaxed);
        assert_eq!(count(&q, "zero divisor"), 0);
        // An outer invariant holds also when a nested value stays relaxed.
        let q = query(
            "struct Bag { items: Set[Int], n: Int, invariant n >= 0 }\nfn f(b: Bag) -> Int\nensures result >= 0\n{ b.n }",
        );
        assert!(q.smt.contains("(>= (s1_0_1 v0) 0)"), "{}", q.smt);
        assert!(q.relaxed);
    }

    #[test]
    fn contract_and_ghost_values_get_no_stored_value_or_child_bounds() {
        // A contract may build a map or a list from an unexecuted `s + s`.
        for source in [
            "fn f(s: String) -> Int\nensures match Map.new().insert(0, (s + s).len()).get(0) { Some(v) => v <= Int.MAX, None => true }\n{ 0 }",
            "enum SList { Nil, Cons(String, SList) }\nfn f(s: String) -> Int\nensures match SList.Cons(\"\", SList.Cons(s + s, SList.Nil)) { SList.Cons(_, tail) => false, SList.Nil => false } || result == 0\n{ 0 }",
        ] {
            let q = query(source);
            assert!(
                !q.smt.contains("(valid1 v") && !q.smt.contains("(valid0 v1"),
                "{}",
                q.smt
            );
        }
        // A recursive ghost call in its own contract is known only by that
        // contract.
        let q = generated(
            "ghost fn f(n: Int) -> Map[Int, Int]\nrequires n >= 0\nensures n == 0 || f(n - 1).len() >= 0\ndecreases n\n{ Map.new() }",
            "f",
        )
        .unwrap();
        assert!(q.relaxed);
        // An invariant calling an early-return helper cannot be stated.
        let q = query(
            "fn pos(x: Int) -> Bool {\n  if x > 0 { return true }\n  false\n}\nstruct P { x: Int, invariant pos(x) }\nfn f(p: P) -> Int\nensures result > 0\n{ p.x }",
        );
        assert!(q.relaxed);
    }

    /// Facts that hold only for values that exist at run time: stored
    /// values and children of real datatypes, and lengths of built strings.
    fn real_value_facts(q: &super::super::Query) -> usize {
        q.smt
            .lines()
            .filter(|line| !line.starts_with("(define-fun valid") && !line.starts_with("(assert "))
            .map(|line| line.matches("(valid").count() + line.matches("(<= (str.len ").count())
            .sum()
    }

    const HELPERS: &str = "enum SList { Nil, Cons(String, SList) }\nghost fn gm() -> Map[Int, Int] { Map.new().insert(0, Int.MAX + 1) }\nghost fn gl(s: String) -> SList { SList.Cons(\"\", SList.Cons(s + s, SList.Nil)) }\nghost fn ok() -> Bool { true }\nfn peek(m: Map[Int, Int]) -> Option[Int] { m.get(0) }\nfn unwrap_tail(xs: SList) -> Bool { match xs { SList.Cons(_, tail) => false, SList.Nil => false } }\nfn dbl(s: String) -> String { s + s }\n";

    #[test]
    fn helpers_in_contracts_and_ghost_asserts_never_run() {
        for f in [
            "fn f() -> Int\nensures match peek(gm()) { Some(_) => false, None => false }\n{ 0 }",
            "fn f(s: String) -> Int\nrequires s.len() > 5000000000000000000\nensures match peek(Map.new().insert(0, (s + s).len())) { Some(_) => false, None => false }\n{ 0 }",
            "fn f(s: String) -> Int\nrequires s.len() > 5000000000000000000\nensures unwrap_tail(SList.Cons(\"\", SList.Cons(s + s, SList.Nil)))\n{ 0 }",
            "fn f(s: String) -> Int\nrequires s.len() > 5000000000000000000\nensures dbl(s).len() < 0\n{ 0 }",
            "fn f() -> Int\nensures false\n{ assert match gm().get(0) { Some(_) => false, None => false }\n  0 }",
            "fn f(s: String) -> Int\nrequires s.len() > 5000000000000000000\nensures false\n{ assert match gl(s) { SList.Cons(_, tail) => false, SList.Nil => false }\n  0 }",
            "fn f(s: String) -> Int\nrequires s.len() > 5000000000000000000\nensures false\n{ assert ok() && (s + s).len() < 0\n  0 }",
        ] {
            let q = query(&format!("{HELPERS}{f}"));
            assert_eq!(real_value_facts(&q), 0, "{f}\n{}", q.smt);
        }
        // The same helpers and asserts in the executed body keep the facts.
        for f in [
            "fn f(m: Map[Int, Int]) -> Int\nensures result >= 0\n{ match peek(m) { Some(v) => 0, None => 0 } }",
            "fn f(s: String) -> Int\nrequires s.len() < 10\nensures result == 2 * s.len()\n{ assert (s + s).len() == 2 * s.len()\n  dbl(s).len() }",
        ] {
            let q = query(&format!("{HELPERS}{f}"));
            assert!(real_value_facts(&q) > 0, "{f}\n{}", q.smt);
        }
        // An early-return helper's contract covers real arguments only.
        let found = generated(
            "fn id(x: Int) -> Int\nensures result == x\n{ if x > 0 { return x }\n  x }\nfn f(x: Int) -> Int\nrequires x > 0 && x < 10\nensures id(x) == x\n{ 0 }",
            "f",
        )
        .err();
        assert_eq!(
            found,
            Some("early-return calls in contracts are unsupported")
        );
    }

    /// Assumed 64-bit bounds outside the input domain.
    fn assumed_bounds(q: &super::super::Query) -> usize {
        q.smt
            .lines()
            .filter(|line| line.starts_with("(define-fun v"))
            .map(|line| line.matches("(<= (- 9223372036854775808) ").count())
            .sum()
    }

    #[test]
    fn arrays_loops_and_recursion_in_code_that_never_runs_are_mathematical() {
        const BIG: &str = "ghost fn big() -> Int { Int.MAX + 1 }\n";
        for f in [
            // An array built in a contract holds a ghost value.
            "fn f() -> Int\nensures [big()][0] >= 0 && false\n{ 0 }",
            // A doubled input array in a contract is never built.
            "fn f(a: Array[Int]) -> Int\nrequires a.len() > 5000000000000000000\nensures a.concat(a).len() < 0\n{ 0 }",
            // A quantifier is true at run time: the rest never runs.
            "fn f(s: String) -> Int\nrequires s.len() > 5000000000000000000\nensures false\n{ assert (forall k: Int :: false) || (s + s).len() < 0\n  0 }",
        ] {
            let q = query(&format!("{BIG}{f}"));
            assert_eq!(assumed_bounds(&q), 0, "{f}\n{}", q.smt);
            assert_eq!(real_value_facts(&q), 0, "{f}\n{}", q.smt);
        }
        // A loop of a helper inlined into a contract: its elements are
        // mathematical and a model is no execution.
        let q = query(&format!(
            "{BIG}fn boom(xs: Array[Int]) -> Bool {{\n  for (i, x) in xs.iter().enumerate()\n  invariant i >= 0\n  {{}}\n  false\n}}\nfn f() -> Int\nensures boom([big()])\n{{ 0 }}"
        ));
        assert_eq!(assumed_bounds(&q), 0, "{}", q.smt);
        assert!(q.relaxed);
        // A recursive call there would assume a contract proven only for
        // machine arguments.
        let found = generated(
            &format!("{BIG}fn h(n: Int, x: Int) -> Int\nrequires n >= 0\nensures x <= Int.MAX\ndecreases n\n{{ if n <= 0 {{ 0 }} else {{ h(n - 1, x) }} }}\nfn f() -> Int\nensures true\n{{ assert h(1, big()) == 0 && (forall k: Int :: true)\n  0 }}"),
            "f",
        )
        .err();
        assert_eq!(found, Some("recursive calls in contracts are unsupported"));
        // A bitwise operand in a helper of a contract may exceed 64 bits.
        let q = query(
            "ghost fn huge(x: Int) -> Int { x * 4 }\nfn bor(x: Int) -> Int { x | 0 }\nfn f(x: Int) -> Int\nensures bor(huge(x)) == huge(x)\n{ 0 }",
        );
        assert!(q.concrete(&q.smt).is_some());
        // Parameter arrays read in a contract, and arrays the body builds,
        // keep their machine bounds.
        let q = query(
            "fn f(a: Array[Int]) -> Int\nrequires a.len() > 0\nensures a[0] + 0 == a[0]\n{ 0 }",
        );
        assert!(assumed_bounds(&q) > 0, "{}", q.smt);
        let q = query(
            "fn f(a: Array[Int]) -> Int\nrequires a.len() < 10\nensures true\n{ a.push(1).len() }",
        );
        assert!(assumed_bounds(&q) > 0, "{}", q.smt);
        // A ghost fn's pushed array is mathematical.
        let q = generated(
            "ghost fn f(a: Array[Int]) -> Int\nensures a.len() <= Int.MAX - 1\n{ a.push(0).len() }",
            "f",
        )
        .unwrap();
        assert_eq!(assumed_bounds(&q), 0, "{}", q.smt);
        // Quantified asserts cannot mutate locals or smuggle unexecuted values
        // into executed code.
        for source in [
            "fn f(s: String) -> Int\nrequires s.len() > 5000000000000000000\nensures false\n{ let mut a = [0]\nassert (forall k: Int :: false) || { a = [(s + s).len()]; true }\nlet _ = a[0]\n0 }",
            "fn f() -> Int\nensures result == 1\n{ let mut x = 0\nassert (forall k: Int :: false) || { x = 1; true }\nx }",
        ] {
            let err = generated(source, "f").err().unwrap_or("proved?");
            assert!(err.contains("unsupported"), "{source}: {err}");
        }
        // A mutable Array[Int] updated in a `for` loop remains real after the
        // loop joins, so reading it in `ensures` keeps its machine element bound.
        let q = query(
            "fn f(n: Int) -> Array[Int]\nrequires n >= 0 && n <= 3\nensures result.len() > 0 && result[0] + 0 == result[0]\n{ let mut a = [1]\nfor i in 0..<n\n  invariant a.len() > 0\n{ a = a.push(i) }\na }",
        );
        assert!(assumed_bounds(&q) > 0, "{}", q.smt);
        // Erased lemma arguments never run, so reads and helpers inside them
        // must not assume runtime machine bounds on ghost/mathematical values.
        for source in [
            "ghost fn gm() -> Map[Int, Int] { Map.new().insert(0, Int.MAX + 1) }\nlemma fn ignore(x: Option[Int]) {}\nfn f() -> Int\nensures false\n{ ignore(gm().get(0))\n0 }",
            "ghost fn gm() -> Map[Int, Int] { Map.new().insert(0, Int.MAX + 1) }\nfn read(m: Map[Int, Int]) -> Option[Int] { m.get(0) }\nlemma fn ignore(x: Option[Int]) {}\nfn f() -> Int\nensures false\n{ ignore(read(gm()))\n0 }",
        ] {
            let q = query(source);
            assert_eq!(real_value_facts(&q), 0, "{source}\n{}", q.smt);
            assert!(!q.smt.contains("(assert (valid"), "{source}\n{}", q.smt);
        }
    }

    #[test]
    fn strict_checks_that_assumed_invariants_admit_an_input() {
        let q = strict(
            "struct Bad { x: Int, invariant x > 0 && x < 0 }\nfn f(b: Bad) -> Bool\nensures false\n{ true }",
            "f",
        );
        let pre = q.admissible.as_deref().expect("admissibility query");
        assert!(pre.contains("(< (s0_0_0 v0) 0)"), "{pre}");
        assert!(q.admissible_concrete.is_none() && !q.admissible_relaxed);
        // Input maps must be real finite ones, and nested ones are unknown.
        let q = strict(
            "fn f(m: Map[Int, Int]) -> Int\nrequires m.len() == 1 && m.contains_key(1) && m.contains_key(2)\nensures false\n{ 0 }",
            "f",
        );
        let concrete = q.admissible_concrete.as_deref().expect("witness");
        assert!(concrete.contains("(store "), "{concrete}");
        let q = strict(
            "fn f(o: Option[Set[Int]]) -> Int\nrequires o.is_some()\nensures false\n{ 0 }",
            "f",
        );
        assert!(q.admissible_relaxed);
        // Without requires or invariants there is nothing to check.
        assert!(
            strict("fn f(m: Map[Int, Int]) -> Int\n{ m.len() }", "f")
                .admissible
                .is_none()
        );
    }

    #[test]
    fn nonlinear_queries_are_marked_for_timeout_guidance() {
        for (body, nonlinear) in [
            ("x * y", true),
            ("x / y", true),
            ("x % y", true),
            ("x * 3", false),
            ("x / 2", false),
            ("x + y", false),
        ] {
            let q = query(&format!(
                "fn f(x:Int,y:Int)->Int\nrequires y > 0 && y < 10 && x >= 0 && x < 10\nensures true\n{{{body}}}"
            ));
            assert_eq!(q.nonlinear, nonlinear, "{body}");
        }
    }
}
