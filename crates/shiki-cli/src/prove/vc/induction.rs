//! Structural induction and lemmas (ADR 0089). An enum-typed measure stands
//! for the size of its value: one for each constructor along fields of the
//! same type. `rank<i>` is an uninterpreted function on datatype `D<i>`, and
//! every fact asserted about it holds for that size, so a decrease proven
//! from these facts is a decrease of the size: a well-founded measure.
use super::*;

impl<'a> Vc<'a> {
    /// The Int term of a measure: the value itself, or the size of an enum.
    pub(super) fn measure_term(&mut self, m: &Expr) -> Result<String> {
        let term = self.expr(m)?;
        match self.sort(m.span)? {
            Sort::Int => Ok(term),
            Sort::Data(i) => Ok(self.rank(i, &term)),
            _ => Err("decreases requires an Int or an enum value"),
        }
    }

    /// Whether datatype `i` has a field of its own type.
    fn recursive(&self, i: usize) -> bool {
        self.data[i]
            .variants
            .iter()
            .any(|(_, fields)| fields.contains(&Sort::Data(i)))
    }

    /// `(rank<i> term)`. Every size is at least one.
    fn rank(&mut self, i: usize, term: &str) -> String {
        if self.ranks.insert(i) {
            writeln!(self.query.smt, "(declare-fun rank{i} (D{i}) Int)").unwrap();
        }
        let rank = format!("(rank{i} {term})");
        if !self.inline() {
            self.size_fact(format!("(>= {rank} 1)"));
        }
        rank
    }

    fn size_fact(&mut self, fact: String) {
        if self.facts.insert(fact.clone()) {
            writeln!(self.query.smt, "(assert {fact})").unwrap();
        }
    }

    /// The size of a value built with constructor `k` of datatype `i` from
    /// `fields`: one more than the sizes of its fields of the same type.
    /// Only queries of programs with an enum measure carry these facts, and
    /// never inside a quantifier or a ghost definition, where the terms
    /// mention bound variables.
    pub(super) fn size(&mut self, i: usize, k: usize, term: &str, fields: &[String]) {
        if !self.structural || self.inline() || !self.recursive(i) {
            return;
        }
        let parts: Vec<String> = self.data[i].variants[k]
            .1
            .clone()
            .into_iter()
            .zip(fields)
            .filter(|(sort, _)| *sort == Sort::Data(i))
            .map(|(_, field)| self.rank(i, field))
            .collect();
        let size = if parts.is_empty() {
            "1".to_string()
        } else {
            format!("(+ 1 {})", parts.join(" "))
        };
        let own = self.rank(i, term);
        self.size_fact(format!("(=> ((_ is c{i}_{k}) {term}) (= {own} {size}))"));
    }

    /// A lemma call is a proof step. Its preconditions are obligations at
    /// the call site and its postconditions are facts on the rest of the
    /// path. In the recursive component of the root it is an induction step
    /// whose measure must decrease. Any other lemma is proven on its own, and
    /// the caller is proven only together with it (a dependency).
    pub(super) fn lemma_call(
        &mut self,
        callee: &'a Function,
        args: &[Expr],
        site: Span,
    ) -> Result<String> {
        if self.terms {
            return Err("lemmas are unsupported in proof terms");
        }
        if self.defining {
            return Err("lemma calls are unsupported in ghost definitions");
        }
        if !self.frames.is_empty() {
            return Err("lemma calls inside quantifiers are unsupported");
        }
        if self.in_spec {
            return Err("lemma calls in specifications are unsupported");
        }
        let root = self.root.name.text.clone();
        let induction = self.root.ghost && self.reaches_name(&callee.name.text, &root);
        // Every other lemma — including a mutually recursive partner — must be
        // registered as a dependency so verify_group verifies the whole cycle.
        if callee.name.text != root {
            self.query.dependencies.insert(callee.name.text.clone());
        }
        // Lemma calls and their arguments are erased at run time, so translating
        // them must not introduce runtime-only facts (such as map/ADT/string
        // machine bounds) or mutate caller locals (ADR 0089, ADR 0092).
        let was_spec = std::mem::replace(&mut self.in_spec, true);
        let was_unexecuted = std::mem::replace(&mut self.unexecuted, true);
        let arg_result = (|| -> Result<(Env, Arrays)> {
            let mut next = Env::new();
            let mut arrays = Arrays::new();
            for ((param, _), arg) in callee.params.iter().zip(args) {
                if matches!(self.checked.type_at(param.span), Some(Ty::Array(_))) {
                    arrays.insert(param.text.clone(), (self.array(arg)?, false));
                } else {
                    let term = self.expr(arg)?;
                    next.insert(param.text.clone(), (term, self.sort(param.span)?, false));
                }
            }
            Ok((next, arrays))
        })();
        let (next, arrays) = match arg_result {
            Ok(pair) => pair,
            Err(e) => {
                self.in_spec = was_spec;
                self.unexecuted = was_unexecuted;
                return Err(e);
            }
        };
        self.steps = true;
        let outer = std::mem::replace(&mut self.env, next);
        let outer_arrays = std::mem::replace(&mut self.arrays, arrays);
        let caller = std::mem::replace(&mut self.f, callee);
        let checked = (|| -> Result<()> {
            for pre in &callee.requires {
                let term = self.expr(pre)?;
                let kind = if induction {
                    "recursive precondition"
                } else {
                    "lemma precondition"
                };
                self.require(term, site, kind);
            }
            if induction {
                let (Some(m), Some(prev)) = (&callee.decreases, self.measure.clone()) else {
                    return Err("recursive call requires decreases");
                };
                let next = self.measure_term(m)?;
                self.require(
                    format!("(and (>= {next} 0) (< {next} {prev}))"),
                    site,
                    "recursive decreases",
                );
            }
            // The lemma's own proof shows that its postconditions are
            // defined wherever its preconditions hold (ADR 0083).
            self.env
                .insert("result".into(), ("true".into(), Sort::Bool, false));
            for post in &callee.ensures {
                let summary = std::mem::replace(&mut self.summary, true);
                let term = self.expr(post);
                self.summary = summary;
                let term = term?;
                self.assume(&term);
            }
            Ok(())
        })();
        self.env = outer;
        self.arrays = outer_arrays;
        self.in_spec = was_spec;
        self.unexecuted = was_unexecuted;
        self.f = caller;
        checked?;
        Ok("true".into())
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Query, generate};

    fn query(source: &str, function: &str) -> Result<Query, &'static str> {
        let program = shiki_syntax::parse(source).unwrap();
        let checked = shiki_interpreter::check(&program).unwrap();
        let f = program
            .functions
            .iter()
            .find(|f| f.name.text == function)
            .unwrap();
        generate(f, &program, &checked, false, false).map_err(|e| e.reason)
    }

    const LIST: &str = "enum List { Nil, Cons(Int, List) }\nghost fn length(l: List) -> Int\ndecreases l\nensures result >= 0\n{match l {Nil => 0, Cons(_, rest) => 1 + length(rest)}}\nghost fn append(xs: List, ys: List) -> List\ndecreases xs\n{match xs {Nil => ys, Cons(h, t) => Cons(h, append(t, ys))}}\n";

    #[test]
    fn enum_measures_compare_ground_sizes() {
        let q = query(LIST, "length").unwrap();
        assert!(q.smt.contains("(declare-fun rank0 (D0) Int)"), "{}", q.smt);
        // The matched list is one constructor larger than its tail, and the
        // recursive call must pass a smaller size.
        assert!(
            q.smt
                .contains("(assert (=> ((_ is c0_1) v0) (= (rank0 v0) (+ 1 (rank0 "),
            "{}",
            q.smt
        );
        assert!(q.smt.contains("(< (rank0 v"), "{}", q.smt);
        assert!(
            q.obligations
                .iter()
                .any(|(kind, _)| *kind == "recursive decreases")
        );
        // Sizes are ground facts: no quantifier, and nothing about sizes in
        // a definition, whose terms mention formal parameters.
        for line in q.smt.lines().filter(|l| l.contains("rank0")) {
            assert!(!line.contains("forall") && !line.contains("g0_0"), "{line}");
        }
        // A constructor has the size of its fields plus one.
        let q = query(LIST, "append").unwrap();
        assert!(q.smt.contains("(declare-fun rank0 (D0) Int)"), "{}", q.smt);
        let built = q
            .smt
            .lines()
            .find(|l| l.starts_with("(define-fun v") && l.contains("(c0_1 "))
            .unwrap();
        let name = built.split_whitespace().nth(1).unwrap();
        assert!(
            q.smt.contains(&format!("(= (rank0 {name}) (+ 1 (rank0 ")),
            "{}",
            q.smt
        );
        // Programs without an enum measure keep their queries unchanged.
        let src = "enum List { Nil, Cons(Int, List) }\nfn head(l: List) -> Int\nensures true\n{match l {Nil => 0, Cons(h, _) => h}}";
        assert!(!query(src, "head").unwrap().smt.contains("rank"));
    }

    #[test]
    fn lemma_calls_prove_preconditions_and_depend_on_the_lemma() {
        let src = format!(
            "{LIST}lemma fn pos(l: List)\nrequires length(l) > 0\nensures l != Nil\n{{}}\nlemma fn app(xs: List, ys: List)\ndecreases xs\nensures length(append(xs, ys)) == length(xs) + length(ys)\n{{match xs {{Nil => {{}}, Cons(_, t) => app(t, ys)}}}}\nfn f(l: List) -> Bool\nensures true\n{{pos(l)\napp(l, l)\ntrue}}"
        );
        let q = query(&src, "f").unwrap();
        assert!(q.dependencies.contains("pos") && q.dependencies.contains("app"));
        assert!(
            q.obligations
                .iter()
                .any(|(kind, _)| *kind == "lemma precondition")
        );
        // A lemma is a proof step, never an SMT function.
        assert!(!q.smt.contains("declare-fun g3") && !q.smt.contains("(g4 "));
        // Inside the lemma, its own call is an induction step.
        let q = query(&src, "app").unwrap();
        assert!(!q.dependencies.contains("app"));
        assert!(
            q.obligations
                .iter()
                .any(|(kind, _)| *kind == "recursive decreases")
        );
        // A body with lemma calls and nothing else still has an obligation.
        let src = format!(
            "{LIST}lemma fn any(l: List)\nensures length(l) >= 0\n{{}}\nfn g(l: List) -> Int {{any(l)\n0}}"
        );
        let q = query(&src, "g").unwrap();
        assert_eq!(q.obligations, vec![("lemma call", q.obligations[0].1)]);
        assert!(q.dependencies.contains("any"));
    }

    #[test]
    fn unsupported_lemma_calls_and_mutual_dependencies_are_tracked() {
        // Mutually recursive lemmas MUST register each partner as a dependency
        // so verify_group never certifies one half of an unsound cycle.
        let cycle = "lemma fn a(n: Int)\nrequires n >= 0\ndecreases n + 1\nensures false\n{ b(n) }\nlemma fn b(n: Int)\nrequires n >= 0\ndecreases n\nensures false\n{ a(n) }\nfn exploit() -> Bool\nensures false\n{ a(0)\ntrue }";
        let qa = query(cycle, "a").unwrap();
        assert!(qa.dependencies.contains("b"), "{:?}", qa.dependencies);
        let qb = query(cycle, "b").unwrap();
        assert!(qb.dependencies.contains("a"), "{:?}", qb.dependencies);
        let qe = query(cycle, "exploit").unwrap();
        assert!(qe.dependencies.contains("a"), "{:?}", qe.dependencies);

        let src = format!("{LIST}lemma fn any(l: List)\nensures length(l) >= 0\n{{}}");
        let program = shiki_syntax::parse(&src).unwrap();
        let checked = shiki_interpreter::check(&program).unwrap();
        let f = program.functions.iter().find(|f| f.lemma).unwrap();
        assert_eq!(
            generate(f, &program, &checked, false, true)
                .err()
                .map(|e| e.reason),
            Some("ghost functions are unsupported in proof terms")
        );
    }

    #[test]
    fn refutation_and_admissible_drop_postcondition_axioms_over_datatypes() {
        let src = format!(
            "{LIST}fn f(l: List) -> Bool\nrequires length(l) >= 0\nensures length(l) >= 0\n{{true}}"
        );
        let program = shiki_syntax::parse(&src).unwrap();
        let checked = shiki_interpreter::check(&program).unwrap();
        let f = program
            .functions
            .iter()
            .find(|f| f.name.text == "f")
            .unwrap();
        let q = generate(f, &program, &checked, true, false)
            .map_err(|e| e.reason)
            .unwrap();
        let axiom =
            "(assert (forall ((g0_0 D0)) (! (=> true (>= (g0 g0_0) 0)) :pattern ((g0 g0_0)))))";
        assert!(q.smt.contains(axiom), "{}", q.smt);
        let admissible = q.admissible.as_ref().unwrap();
        assert!(!admissible.contains(axiom), "{admissible}");
        assert!(admissible.contains("(define-funs-rec "));
        let refutation = q.refutation_query().unwrap();
        assert!(!refutation.contains(axiom), "{refutation}");
        assert_eq!(refutation.len() + axiom.len() + 1, q.smt.len());
        assert!(refutation.contains("(define-funs-rec "));
        // Ghost fns over Int keep the existing single query.
        let src = "ghost fn sum_to(n: Int) -> Int\nrequires n >= 0\ndecreases n\nensures result >= 0\n{if n == 0 {0} else {sum_to(n - 1) + n}}\nfn f(n: Int) -> Bool\nrequires n >= 0\nensures sum_to(n) >= 0\n{true}";
        assert!(query(src, "f").unwrap().refutation_query().is_none());
    }
}
