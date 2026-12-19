mod cell;
mod csv;
mod discard;
pub(crate) mod effects;
mod elementwise;
mod ergonomics;
mod ghost;
mod gradient;
mod local;
mod no_alloc;
mod shared;
pub(crate) mod streams;
mod traits;
use crate::{coverage, types::*};
use shiki_syntax::*;
use std::collections::{HashMap, HashSet};

pub struct Checked<'a> {
    #[cfg(not(target_family = "wasm"))]
    pub(crate) runtime: std::collections::BTreeSet<&'static str>,
    pub proofs: Vec<crate::kernel::Judgment>,
    pub(crate) globals: Globals<'a>,
    pub(crate) captures: HashMap<Span, HashSet<String>>,
    pub(crate) program: &'a Program,
    pub(crate) types: HashMap<Span, Ty, SpanState>,
    definitions: HashMap<Span, Span, SpanState>,
    trait_objects: HashSet<Span>,
    /// Indexes of `types` and `definitions` for editor queries, built on
    /// first use (ADR 0213).
    sites: std::sync::OnceLock<Sites>,
    referrers: std::sync::OnceLock<HashMap<Span, Vec<Span>>>,
}

/// The spans of `types` and of the sites of `definitions`, by file, so the
/// narrowest one at an offset is found without visiting every span.
struct Sites {
    definitions: HashMap<usize, SortedSpans>,
    types: HashMap<usize, SortedSpans>,
}

/// Spans of one file sorted by start, with the furthest end reached by
/// each prefix of them.
#[derive(Default)]
struct SortedSpans {
    spans: Vec<Span>,
    reach: Vec<usize>,
}

impl SortedSpans {
    fn by_file<'s>(spans: impl Iterator<Item = &'s Span>) -> HashMap<usize, SortedSpans> {
        let mut files = HashMap::<usize, SortedSpans>::new();
        for s in spans {
            files.entry(s.file).or_default().spans.push(*s);
        }
        for sorted in files.values_mut() {
            sorted.spans.sort_unstable_by_key(|s| (s.start, s.end));
            let mut reach = 0;
            sorted.reach = sorted
                .spans
                .iter()
                .map(|s| {
                    reach = reach.max(s.end);
                    reach
                })
                .collect();
        }
        files
    }

    /// The narrowest span that contains `offset`. Of spans of equal width,
    /// the one that starts last.
    fn narrowest(&self, offset: usize) -> Option<Span> {
        let mut i = self.spans.partition_point(|s| s.start <= offset);
        let mut best: Option<Span> = None;
        while i > 0 {
            i -= 1;
            // No span from here back reaches the offset.
            if self.reach[i] <= offset {
                break;
            }
            let s = self.spans[i];
            // Every span from here back is at least as wide as the best.
            if best.is_some_and(|b| offset - s.start >= b.end - b.start) {
                break;
            }
            if offset < s.end && best.is_none_or(|b| s.end - s.start < b.end - b.start) {
                best = Some(s);
            }
        }
        best
    }
}

impl Checked<'_> {
    /// Whether the function declared at this name span mentions a trait
    /// object anywhere: its signature, an annotation (also on a discarded
    /// binding), a coercion or an inferred type. Verification treats such
    /// functions as outside its subset (ADR 0080), independently of the
    /// concrete types recorded before each coercion.
    pub fn uses_trait_objects(&self, function: Span) -> bool {
        self.trait_objects.contains(&function)
    }

    /// The first executable expression of each source line, for line
    /// coverage (ADR 0087). `line` maps a span to its line, or skips its file.
    pub fn coverage_probes(&self, line: impl FnMut(Span) -> Option<usize>) -> Vec<(Span, usize)> {
        crate::testing::probes(self.program, &|e| self.globals.ghost_clause(e), line)
    }

    /// A `requires`, `ensures`, loop `invariant` or `assert` clause that
    /// calls a ghost fn (ADR 0074), or a structural measure (ADR 0089).
    /// Execution and code generation skip it.
    pub fn ghost_clause(&self, clause: &Expr) -> bool {
        self.globals.ghost_clause(clause)
    }

    /// A call of a lemma fn in a runtime body: proven by `shiki prove`,
    /// evaluated to Unit without evaluating its arguments (ADR 0089).
    pub fn erased_call(&self, call: &Expr) -> bool {
        self.globals.erased_call(call)
    }

    /// True if `record` is a struct guarded by a compiler-generated invariant constructor.
    pub fn guarded(&self, record: &str) -> bool {
        self.globals.guarded(record)
    }

    /// True if `f` is the compiler-generated `@try_from` constructor of a
    /// guarded struct or refined newtype.
    pub fn is_invariant_ctor(&self, f: &Function) -> bool {
        self.globals.is_invariant_ctor(f)
    }

    /// True if `name` has a compiler-generated `@try_from` invariant or
    /// refinement constructor.
    pub fn has_invariant_ctor(&self, name: &str) -> bool {
        self.globals.has_invariant_ctor(name)
    }

    /// Resolved enum metadata at an `EnumSet` / `EnumMap` construction site (ADR 0110).
    pub fn enum_layout(&self, span: Span) -> Option<(&str, &[String])> {
        self.globals
            .enum_layouts
            .get(&span)
            .map(|l| (l.name.as_str(), l.variants.as_slice()))
    }

    /// Source-order variant ordinal indices for an `EnumMap { ... }` literal (ADR 0110).
    pub fn enum_map_slots(&self, span: Span) -> Option<&[usize]> {
        self.globals.enum_map_slots.get(&span).map(Vec::as_slice)
    }

    /// Find the tightest typed expression or resolved reference at a UTF-8 byte position.
    pub fn symbol_at(
        &self,
        file: usize,
        offset: usize,
    ) -> Option<(Span, Option<Span>, Option<&Ty>)> {
        let sites = self.sites.get_or_init(|| Sites {
            definitions: SortedSpans::by_file(self.definitions.keys()),
            types: SortedSpans::by_file(self.types.keys()),
        });
        let narrowest = |spans: &HashMap<usize, SortedSpans>| spans.get(&file)?.narrowest(offset);
        let reference = narrowest(&sites.definitions);
        let expr = narrowest(&sites.types);
        let span = reference.or(expr)?;
        let definition = self.definitions.get(&span).copied();
        let ty = definition
            .and_then(|d| self.type_at(d))
            .or_else(|| expr.and_then(|s| self.type_at(s)));
        Some((span, definition, ty))
    }

    /// Declaration and use sites, including shadowed locals. Editors can
    /// compare these pairs after an edit to detect accidental capture.
    pub fn resolved_bindings(&self) -> impl Iterator<Item = (Span, Span)> + '_ {
        self.definitions
            .iter()
            .map(|(&site, &target)| (site, target))
    }

    /// Every typed expression and resolved name with its type.
    pub fn typed_spans(&self) -> impl Iterator<Item = (Span, &Ty)> {
        self.types.iter().map(|(&span, ty)| (span, ty))
    }

    /// Editor completion after `value.` (ADR 0130): the fields and the
    /// receiver methods of a value of `ty`, by name, each with whether it
    /// is a field and its type as text. `None` when `ty` is not known well
    /// enough to list its members.
    pub fn members(&self, ty: &Ty) -> Option<Vec<(String, bool, String)>> {
        let mut out = vec![];
        match ty {
            Ty::Var(_) | Ty::Param(_) | Ty::Never | Ty::ConstParam(_) | Ty::Nat(_) => return None,
            Ty::Named(name, _)
                if self.globals.records.contains_key(name)
                    || self.globals.enums.contains_key(name)
                    || self.globals.methods.contains_key(name) =>
            {
                for (field, field_ty) in self.display_fields(ty).unwrap_or_default() {
                    out.push((field.to_owned(), true, field_ty.to_string()));
                }
                for (method, sig) in self.globals.methods.get(name).into_iter().flatten() {
                    let receiver = sig
                        .function
                        .params
                        .first()
                        .is_some_and(|(p, _)| p.text == "self");
                    if receiver && !method.contains('@') {
                        let params = sig.params.iter().skip(1).map(ToString::to_string);
                        let detail = format!(
                            "fn({}) -> {}",
                            params.collect::<Vec<_>>().join(", "),
                            sig.result
                        );
                        // A trait method qualified by its trait (ADR 0160)
                        // is still written by its plain name.
                        let plain = method.split('#').next().unwrap_or(method);
                        out.push((plain.to_owned(), false, detail));
                    }
                }
                for (owner, method, _) in self.globals.inherited.iter() {
                    if owner == name {
                        let plain = method.split('#').next().unwrap_or(method);
                        out.push((plain.to_owned(), false, String::new()));
                    }
                }
                let mut seen = HashSet::new();
                out.retain(|(n, field, _)| seen.insert((n.clone(), *field)));
            }
            Ty::Dyn(name, _) => {
                for (method, req) in &self.globals.traits.get(name)?.methods {
                    if req.receiver {
                        out.push((method.clone(), false, String::new()));
                    }
                }
            }
            _ => {
                // The view methods (ADR 0252) are outside Edition 2026's table.
                for name in crate::prelude::METHODS
                    .iter()
                    .chain(crate::prelude::VIEW_METHODS)
                {
                    if let Some(sig) = crate::prelude::signature(ty, name, |n| Ty::Param(n.into()))
                    {
                        out.push(((*name).to_owned(), false, sig.to_string()));
                    }
                }
            }
        }
        out.sort();
        out.dedup_by(|a, b| a.0 == b.0);
        Some(out)
    }

    /// The declaration that the name at exactly `site` resolves to.
    pub fn definition(&self, site: Span) -> Option<Span> {
        self.definitions.get(&site).copied()
    }

    pub fn references(&self, decl: Span) -> Vec<Span> {
        let referrers = self.referrers.get_or_init(|| {
            let mut referrers = HashMap::<Span, Vec<Span>>::new();
            for (site, target) in &self.definitions {
                if site != target && !site.is_synthetic() {
                    referrers.entry(*target).or_default().push(*site);
                }
            }
            for sites in referrers.values_mut() {
                sites.sort_unstable();
            }
            referrers
        });
        referrers.get(&decl).cloned().unwrap_or_default()
    }

    /// Match arms that earlier integer ranges and literals already cover
    /// (`_` after `0..=255` on a U8). They are valid, but `shiki lint`
    /// reports them as SHK-W009 (ADR 0138).
    pub fn redundant_arms(&self) -> &[Span] {
        &self.globals.redundant_arms
    }

    /// See [`crate::types::Globals::assignment_op`].
    pub fn assignment_op<'o>(&self, target: &Name, op: &'o str) -> &'o str {
        self.globals.assignment_op(target, op)
    }

    pub fn type_at(&self, span: Span) -> Option<&Ty> {
        self.types.get(&span)
    }

    pub fn is_variant_ctor_value(&self, span: Span) -> bool {
        self.globals.variant_ctor_values.contains(&span)
    }

    pub fn constructor_tag(&self, span: Span) -> Option<&str> {
        self.globals.constructors.get(&span).map(|t| t.as_str())
    }

    pub fn is_complex_constructor(&self, name: &str) -> bool {
        self.globals.complex_constructor(name)
    }

    /// The fields of a source record type, with its type arguments
    /// substituted, in name order, as `println` shows them (ADR 0121).
    pub fn display_fields(&self, ty: &Ty) -> Option<Vec<(&str, Ty)>> {
        let Ty::Named(name, _) = ty else {
            return None;
        };
        let fields = self.globals.records.get(name)?;
        let mut fields: Vec<_> = fields
            .iter()
            .map(|(f, t)| (f.as_str(), self.globals.specialize(ty, t)))
            .collect();
        fields.sort_by_key(|(f, _)| *f);
        Some(fields)
    }

    /// The variants of a source enum type with their payload types, with
    /// its type arguments substituted, in declaration order (ADR 0121).
    pub fn display_variants(&self, ty: &Ty) -> Option<Vec<(&str, Vec<Ty>)>> {
        let Ty::Named(name, _) = ty else {
            return None;
        };
        let tags = self.globals.enums.get(name)?;
        Some(
            tags.iter()
                .filter_map(|tag| {
                    let (_, payload) = self.globals.variants.get(tag)?;
                    let payload = payload
                        .iter()
                        .map(|t| self.globals.specialize(ty, t))
                        .collect();
                    Some((tag.as_str(), payload))
                })
                .collect(),
        )
    }

    /// Updates of collections and structs that copy their operand, with
    /// the reason, in the functions of files accepted by `include`
    /// (`shiki build --explain`, ADR 0105).
    pub fn copy_report(&self, include: &dyn Fn(usize) -> bool) -> Vec<crate::CopyNote> {
        crate::uniqueness::report(self, &self.definitions, include)
    }

    /// The checker's elaboration of a standard-trait use (ADR 0104): every
    /// backend lowers this replacement instead of `e`.
    pub fn rewrite(&self, e: &Expr) -> Option<&Expr> {
        if self.globals.rewrites.is_empty() {
            return None;
        }
        self.globals.rewrites.get(&(std::ptr::from_ref(e) as usize))
    }

    /// The checker's elaboration of an implicit dot pattern (#447).
    pub fn pattern_rewrite(&self, p: &Pattern) -> Option<&Pattern> {
        self.globals.pattern_rewrite(p)
    }

    /// The runtime owner and hook name of a standard-trait impl method, and
    /// whether it takes `self` (ADR 0104).
    pub fn hook(&self, f: &Function) -> Option<(&str, &str, bool)> {
        self.globals
            .hooks
            .get(&(std::ptr::from_ref(f) as usize))
            .map(|h| (h.owner.as_str(), h.name.as_str(), h.receiver))
    }

    /// Trait default methods inherited by an impl: owner, method name and
    /// the shared default body.
    pub fn inherited(&self) -> impl Iterator<Item = (&str, &str, &Function)> {
        self.globals
            .inherited
            .iter()
            .map(|(owner, name, f)| (owner.as_str(), name.as_str(), *f))
    }

    /// The runtime owner of a type for standard-trait hooks: a nominal
    /// type's name or a built-in target such as `F64`.
    pub fn hook_owner(&self, ty: &Ty) -> Option<String> {
        self.globals.owner_of(ty)
    }

    /// The runtime owner of a type for source-trait methods: a nominal
    /// type's name, or a built-in type's owner such as `Array` or `@tuple2`
    /// (ADR 0174).
    pub fn trait_owner(&self, ty: &Ty) -> Option<String> {
        match ty {
            Ty::Named(n, _) if n != TUPLE => Some(n.clone()),
            other => trait_owner(other).map(|(owner, _)| owner),
        }
    }

    /// The key of an impl's target among the runtime owners (ADR 0174).
    pub fn impl_owner(&self, i: &Impl) -> String {
        self.globals.impl_owner(i)
    }

    /// Free variables captured at this closure, including values forwarded
    /// to nested closures. The iteration order is unspecified.
    pub fn closure_captures(&self, span: Span) -> impl Iterator<Item = &str> {
        self.captures
            .get(&span)
            .into_iter()
            .flatten()
            .map(String::as_str)
    }
}

pub fn check(program: &Program) -> Fallible<Checked<'_>> {
    check_with_layout(program, ModuleLayout::ByFile)
}

pub(crate) fn check_with_layout(program: &Program, layout: ModuleLayout) -> Fallible<Checked<'_>> {
    let mut holes = vec![];
    let result =
        infer_program(program, layout, &mut holes, None).map_err(|d| located(program, d))?;
    if let Some(hole) = holes.first() {
        return Err(hole_error(hole));
    }
    Ok(result)
}

#[derive(Debug)]
pub struct Hole {
    pub name: String,
    pub span: Span,
    pub ty: Ty,
}

/// Incomplete programs never escape this API as executable Checked values.
pub fn inspect(program: &Program) -> Fallible<Vec<Hole>> {
    let mut holes = vec![];
    infer_program(program, ModuleLayout::ByFile, &mut holes, None)
        .map_err(|d| located(program, d))?;
    Ok(holes)
}

/// Report an error in generated layout code at the record that produced it
/// (ADR 0108), never at a synthetic span without source text.
fn located(program: &Program, mut d: Diagnostic) -> Diagnostic {
    d.span = program.origin(d.span);
    d
}

/// Whether a built-in type has a method of this name of its own, which a
/// source trait's method of the same name does not hide (ADR 0174).
fn builtin_inherent(ty: &Ty, method: &str) -> bool {
    crate::prelude::signature(ty, method, |_| Ty::Unit).is_some()
        || matches!(method, "to_string" | "into" | "try_into")
        || builtin_special(ty, method)
}

/// Built-in methods the checker types outside the prelude's table, on the
/// receivers that have them. On any other built-in type the name is free
/// for a source trait's method (ADR 0174).
pub(crate) fn builtin_special(ty: &Ty, method: &str) -> bool {
    match method {
        "slice" => matches!(ty, Ty::Array(_) | Ty::Sized(..) | Ty::String),
        "collect" | "flat_map" => matches!(ty, Ty::Iterator(_)),
        "pad_start" | "pad_end" => *ty == Ty::String,
        "matmul" => matches!(ty, Ty::Sized(..)) || ty.shape().is_some(),
        _ => false,
    }
}

fn hole_error(hole: &Hole) -> Diagnostic {
    Diagnostic::new(
        "SHK-H001",
        hole.span,
        format!("unfilled hole ?{} expects {}", hole.name, hole.ty),
    )
}

/// Collect errors without exposing a partially checked program. Signature,
/// linkage and proof failures block the dependent phase.
pub fn diagnostics(program: &Program) -> Vec<Diagnostic> {
    let mut errors = vec![];
    let mut holes = vec![];
    if let Err(d) = infer_program(program, ModuleLayout::ByFile, &mut holes, Some(&mut errors)) {
        errors.push(d);
    }
    errors.extend(holes.iter().map(hole_error));
    let mut errors: Vec<_> = errors.into_iter().map(|d| located(program, d)).collect();
    errors.sort_by_key(|d| d.span);
    errors
}

// A failed statement may have changed inference variables, moved handles or
// entered a nested scope. Recheck its function with a fresh checker instead
// of attempting to continue using any of that state.
#[derive(Default)]
struct Recovery {
    skipped: HashSet<Span>,
    omitted: HashSet<String>,
}

impl Recovery {
    fn span(stmt: &Statement) -> Span {
        let (first, value) = match stmt {
            Statement::Bind(p, _, value) => (p.span, value),
            Statement::Let { name, value, .. } | Statement::Assign(name, _, _, value) => {
                (name.span, value)
            }
            Statement::Discard(e) | Statement::Assert(e) => (e.span, e),
        };
        Span {
            end: value.span.end,
            ..first
        }
    }

    fn skip(&mut self, body: &Expr, error: Span) -> bool {
        let ExprKind::Block(statements, _) = &body.kind else {
            return false;
        };
        // Bound repeated work for an editor buffer with many errors.
        if self.skipped.len() >= 16 {
            return false;
        }
        for stmt in statements {
            let span = Self::span(stmt);
            if span.file == error.file && error.start >= span.start && error.end <= span.end {
                if let Statement::Let { name, .. } = stmt {
                    self.omitted.insert(unknown(name).message);
                }
                if let Statement::Bind(p, ..) = stmt {
                    self.omit_pattern(p);
                }
                return self.skipped.insert(span);
            }
        }
        false
    }

    fn omit_pattern(&mut self, pattern: &Pattern) {
        match &pattern.kind {
            PatKind::Bind(n) => {
                self.omitted.insert(unknown(n).message);
            }
            _ => {
                for p in pattern.bindings() {
                    self.omitted.insert(unknown(p).message);
                }
            }
        }
    }
}

fn infer_program<'a>(
    program: &'a Program,
    layout: ModuleLayout,
    holes: &mut Vec<Hole>,
    mut recover: Option<&mut Vec<Diagnostic>>,
) -> Fallible<Checked<'a>> {
    let proofs = crate::kernel::verify(program, None)?;
    let mut globals = Globals::collect(program, layout)?;
    let mut runtime = std::collections::BTreeSet::new();
    let mut imported_plot = HashSet::new();
    let mut cli_commands = HashMap::new();
    let mut codecs = HashMap::new();
    let mut codec_named = std::collections::BTreeMap::new();
    let mut enum_layouts = HashMap::new();
    let mut enum_map_slots = HashMap::new();
    let mut record_layouts = RecordLayouts::default();
    let mut identities = HashMap::new();
    let mut literals = HashMap::new();
    let mut types =
        HashMap::with_capacity_and_hasher(program.functions.len() * 24 + 64, SpanState::default());
    let mut trait_objects = HashSet::new();
    let mut dyn_coercions = HashMap::new();
    let mut captures = HashMap::new();
    let mut definitions = HashMap::default();
    for (span, ty) in globals.operations.values() {
        types.insert(*span, ty.clone());
        definitions.insert(*span, *span);
    }
    // Field declarations resolve to themselves, like functions, so editors
    // can list their reads, writes and literal uses.
    for span in globals.field_declarations() {
        definitions.insert(span, span);
    }
    let functions = program
        .functions
        .iter()
        .map(|f| (&globals.functions[&f.name.text], f.name.span.file != 0));
    let methods = program.impls.iter().flat_map(|i| {
        i.methods.iter().map(|m| {
            let sig = match globals.hooks.get(&(std::ptr::from_ref(m) as usize)) {
                Some(hook) if hook.receiver => &globals.methods[&hook.owner][&hook.name],
                Some(hook) => &globals.functions[&hook.function()],
                None => &globals.methods[&i.target.text][&m.name.text],
            };
            (sig, false)
        })
    });
    // A default method of a source trait is checked once, generically.
    let defaults = globals.defaults.iter().map(|sig| (sig, false));
    let mut rewrites = HashMap::new();
    let mut pattern_rewrites = HashMap::new();
    let mut deferred_comptimes = Vec::new();
    let mut plain_assignments = HashSet::new();
    let mut source_calls = HashMap::new();
    let mut redundant_arms = vec![];
    for (sig, imported) in functions.chain(methods).chain(defaults) {
        let f = sig.function;
        let mut required = std::collections::BTreeSet::new();
        for ty in sig.params.iter().chain([&sig.result]) {
            globals.shared_types(ty, f.name.span, &f.bounds)?;
        }
        types.insert(
            f.name.span,
            Ty::Function(
                sig.params.clone(),
                Box::new(sig.result.clone()),
                f.effects.clone(),
            ),
        );
        definitions.insert(f.name.span, f.name.span);
        let mut body = |recovery: &Recovery, holes: &mut Vec<Hole>| -> Fallible<()> {
            let mut checker = Checker {
                recovery,
                definitions: &mut definitions,
                globals: &globals,
                result: sig.result.clone(),
                scope: TypeScope::signature(sig),
                bounds: &sig.bounds,
                closures: vec![],
                captures: &mut captures,
                comparisons: vec![],
                numeric_operands: vec![],
                transfers: vec![],
                cli_requests: vec![],
                runtime: &mut required,
                codecs: vec![],
                encodes: HashSet::new(),
                wit_calls: HashSet::new(),
                generic_codecs: vec![],
                identities: &mut identities,
                literals: &mut literals,
                hint: None,
                method_type_args: None,
                builtin_type_args: None,
                collect_targets: HashMap::new(),
                conversion_targets: HashMap::new(),
                tool_args: HashSet::new(),
                streams: vec![],
                stream_calls: vec![],
                sql_inputs: HashMap::new(),
                db_inputs: vec![],
                db_tables: HashSet::new(),
                keys: vec![],
                heap_keys: vec![],
                ordered_keys: vec![],
                enum_sites: vec![],
                enum_map_slots: &mut enum_map_slots,
                record_layouts: &mut record_layouts,
                holes: vec![],
                effects: f.effects.clone(),
                function: &f.name.text,
                asynchronous: f.asynchronous,
                deferred: false,
                task_closure: false,
                async_method: None,
                async_method_called: false,
                contract: true,
                asserting: false,
                record_invariant: globals.is_invariant_ctor(f),
                ghost: f.ghost,
                proof: false,
                measure: false,
                loops: vec![],
                inferred_params: HashSet::new(),
                in_spec_closure: false,
                moved: HashSet::new(),
                pending: HashSet::new(),
                repeat_base: 0,
                guard_base: 0,
                peek: None,
                locals: Vec::with_capacity(16),
                inf: Inference::with_equations(sig.equations.clone()),
                types: Vec::with_capacity(32),
                dyn_markers: vec![],
                dyn_coercions: vec![],
                erased: false,
                rewrites: HashMap::new(),
                pattern_rewrites: HashMap::new(),
                deferred_comptime: &program.deferred_comptime,
                deferred_comptime_sites: vec![],
                in_comptime: false,
                in_optional_chain: false,
                plain_assignments: vec![],
                source_calls: vec![],
                redundant_arms: vec![],
                site: None,
                witnesses: vec![],
                performed: std::cell::Cell::new(0),
                // The REPL prints the value of each submission (`xs.push(2)`):
                // the last statement of each input, which has its own file.
                trailing: match &f.body.kind {
                    ExprKind::Block(statements, _) if f.name.text == "@session" => {
                        let mut last = HashMap::new();
                        for s in statements {
                            let span = Recovery::span(s);
                            let value = matches!(s, Statement::Discard(_)).then_some(span);
                            last.insert(span.file, value);
                        }
                        last.into_values().flatten().collect()
                    }
                    _ => HashSet::new(),
                },
                discards: vec![],
            };
            let kind = if f.lemma { "lemma" } else { "ghost function" };
            if f.ghost && !f.effects.is_empty() {
                return Err(Diagnostic::new(
                    "SHK-E001",
                    f.name.span,
                    format!("{kind}s must be pure"),
                ));
            }
            if f.ghost && matches!(f.name.text.as_str(), "main" | "@::main") {
                return Err(Diagnostic::new(
                    "SHK-T005",
                    f.name.span,
                    format!("main cannot be a {kind}"),
                ));
            }
            for ((name, _), ty) in f.params.iter().zip(&sig.params) {
                checker.bind(name, ty.clone(), false);
            }
            for pre in &f.requires {
                checker.expect(pre, &Ty::Bool)?;
            }
            if let Some(m) = &f.decreases {
                checker.measure = !f.ghost;
                // An Int, or an enum value that every recursive call
                // replaces by one with fewer constructors (ADR 0089).
                checker.set_hint(&Ty::Int);
                let ty = checker.expr(m)?;
                let structural = matches!(
                    checker.inf.resolve(&ty),
                    Ty::Named(name, _) if checker.globals.enums.contains_key(&name)
                );
                if !structural && ty != Ty::Never {
                    checker.inf.unify(&Ty::Int, &ty, m.span)?;
                }
                checker.measure = false;
            }
            let ensures_base = checker.locals.len();
            checker
                .locals
                .push(("result".into(), sig.result.clone(), false, f.name.span));
            for post in &f.ensures {
                checker.expect(post, &Ty::Bool)?;
            }
            checker.locals.truncate(ensures_base);
            // A ghost body is a specification expression (ADR 0074).
            checker.contract = f.ghost || globals.is_invariant_ctor(f);
            checker.proof = f.lemma;
            if f.extern_c {
                check_c_import(sig)?;
            } else if f.generator {
                let Ty::Iterator(item) = &sig.result else {
                    return Err(Diagnostic::new(
                        "SHK-T001",
                        f.name.span,
                        "generator fn must declare an Iterator[T] result",
                    ));
                };
                if !f.effects.is_empty() {
                    return Err(Diagnostic::new(
                        "SHK-E001",
                        f.name.span,
                        "reusable generators must be pure",
                    ));
                }
                if f.decreases.is_some() || matches!(f.name.text.as_str(), "main" | "@::main") {
                    return Err(Diagnostic::new(
                        "SHK-T005",
                        f.name.span,
                        "generators cannot be main or declare function decreases",
                    ));
                }
                for ((n, _), ty) in f.params.iter().zip(&sig.params) {
                    globals.copyable(ty, n.span, "generator arguments must be reusable")?;
                }
                checker.result = Ty::Unit;
                checker.expect_flow(&f.body, &Ty::Unit, Some(item))?;
            } else {
                checker.expect(&f.body, &sig.result)?;
            }
            checker.inf.solve_items(&globals)?;
            for (param, span) in &checker.inf.constants {
                if !matches!(checker.inf.resolve(param), Ty::Nat(_) | Ty::ConstParam(_)) {
                    return Err(Diagnostic::new(
                        "SHK-T003",
                        *span,
                        "cannot infer const argument",
                    ));
                }
            }
            // Function values can be constrained by a later call or annotation.
            for (ty, bound, span) in &checker.inf.obligations {
                let ty = checker.inf.resolve(ty);
                if !globals.implements(&ty, bound, &sig.bounds) {
                    return Err(unsatisfied(&ty, bound, *span));
                }
                if let Some((value, interface, other)) = globals.indistinct(&ty, bound) {
                    return Err(indistinct(&value, &interface, &other, *span));
                }
            }
            let witnessed = checker.witness_codecs()?;
            rewrites.extend(checker.finish_rewrites()?);
            pattern_rewrites.extend(checker.pattern_rewrites.drain());
            for (site, span, ty) in checker.deferred_comptime_sites.drain(..) {
                let resolved = checker.inf.resolve(&ty);
                if ty_has_param(&resolved) {
                    return Err(Diagnostic::new(
                        "SHK-C001",
                        span,
                        "comptime expression cannot depend on generic type parameters",
                    ));
                }
                deferred_comptimes.push((site, span, resolved));
            }
            plain_assignments.extend(checker.plain_assignments.drain(..));
            source_calls.extend(checker.source_calls.drain(..));
            redundant_arms.append(&mut checker.redundant_arms);
            // A generic stream function's I/O is attributed to the caller
            // that chose the concrete handle (ADR 0082).
            for (ty, bound, span, row) in &checker.stream_calls {
                let ty = checker.inf.resolve(ty);
                streams::require_effect(&ty, bound, row, *span)?;
            }
            for (ty, kind, span, row) in &checker.streams {
                let ty = checker.inf.resolve(ty);
                streams::check_handle(&globals, &ty, kind, &f.bounds, row, *span)?;
            }
            // Worker safety is intrinsic even if a source trait shadows Send or Sync.
            for (span, raw, argument) in checker.transfers {
                let ty = checker.inf.resolve(&raw);
                let shared = argument && !globals.is_affine(&ty);
                for marker in ["Send", "Sync"]
                    .into_iter()
                    .take(if shared { 2 } else { 1 })
                {
                    if !globals.transfer_task(&ty, marker, &f.bounds) {
                        return Err(Diagnostic::new(
                            "SHK-T007",
                            span,
                            format!("{ty} does not implement {marker}"),
                        ));
                    }
                }
            }
            // A trait object hides its value, so check its markers on entry.
            for (span, raw, marker) in checker.dyn_markers {
                let ty = checker.inf.resolve(&raw);
                if !globals.transfer(&ty, marker, &f.bounds) {
                    return Err(Diagnostic::new(
                        "SHK-T007",
                        span,
                        format!("{ty} does not implement {marker}"),
                    ));
                }
            }
            for (span, raw, target) in checker.dyn_coercions {
                let source = checker.inf.resolve(&raw);
                let target = checker.inf.resolve(&target);
                dyn_coercions.insert(span, (source, target));
            }
            for (span, operand) in checker.numeric_operands {
                let ty = checker.inf.resolve(&operand);
                if !ty.ambiguous() && !ty.negatable() {
                    return Err(invalid(span, "-", &ty));
                }
            }
            for mut hole in checker.holes {
                hole.ty = checker.inf.resolve(&hole.ty);
                holes.push(hole);
            }
            for (span, key) in checker.heap_keys {
                let key = checker.inf.resolve(&key);
                if !key.ambiguous() && !globals.ordered(&key, &sig.bounds) {
                    return Err(unordered(span, "a binary heap", &key));
                }
            }
            for (span, op, key) in checker.ordered_keys {
                let key = checker.inf.resolve(&key);
                if !key.ambiguous() && !globals.ordered(&key, &sig.bounds) {
                    return Err(unordered(span, &format!("'{op}'"), &key));
                }
            }
            for (span, key, sorted) in checker.keys {
                let key = checker.inf.resolve(&key);
                if key.ambiguous() {
                    continue;
                }
                // A sorted collection orders built-in keys only (ADR 0104).
                if sorted {
                    key.check_key(span)?;
                } else {
                    globals.check_key(&key, &sig.bounds, span)?;
                }
            }
            for (span, key, container) in checker.enum_sites {
                let key = checker.inf.resolve(&key);
                if key.ambiguous() {
                    return Err(Diagnostic::new(
                        "SHK-T003",
                        span,
                        format!("cannot infer enum type for {container}; add a type annotation"),
                    ));
                }
                let (enum_name, variants) = globals.check_unit_enum(&key, container, span)?;
                enum_layouts.insert(
                    span,
                    crate::value::EnumLayout::new(enum_name, variants.to_vec()),
                );
            }
            for (span, ty) in checker.comparisons {
                let ty = checker.inf.resolve(&ty);
                if ty.mentions_dyn() {
                    return Err(Diagnostic::new(
                        "SHK-T001",
                        span,
                        format!(
                            "equality is not defined for {ty}: a trait object promises no equality, so compare values returned by a trait method"
                        ),
                    ));
                }
                if !globals.equatable(&ty, &mut HashSet::new())
                    && !(globals.standard("Eq") && globals.implements(&ty, "Eq", &sig.bounds))
                {
                    return Err(invalid(span, "equality", &ty));
                }
            }
            checker.inf.check_moves(&globals)?;
            let mut erased =
                checker.erased || sig.params.iter().chain([&sig.result]).any(Ty::mentions_dyn);
            let mut first_err: Option<(Span, Diagnostic)> = None;
            let mut record_err = |span: Span, err: Diagnostic| {
                if first_err.as_ref().is_none_or(|(best, _)| span < *best) {
                    first_err = Some((span, err));
                }
            };
            for (span, ty) in checker.types {
                let is_simple_scalar = matches!(
                    ty,
                    Ty::Int
                        | Ty::F64
                        | Ty::Bool
                        | Ty::Char
                        | Ty::String
                        | Ty::Unit
                        | Ty::Never
                        | Ty::Fixed(_)
                        | Ty::Narrow(_)
                );
                if is_simple_scalar {
                    types.insert(span, ty);
                    continue;
                }
                let ty = if ty.ambiguous() {
                    checker.inf.resolve(&ty)
                } else {
                    ty
                };
                erased |= ty.mentions_dyn();
                if ty.ambiguous() {
                    let message = if checker.inferred_params.contains(&span) {
                        format!(
                            "cannot infer the type of this closure parameter from its context ({ty}); annotate it, as in fn(x: Int) {{ ... }}"
                        )
                    } else {
                        format!("cannot infer {ty}; add a type annotation")
                    };
                    record_err(span, Diagnostic::new("SHK-T003", span, message));
                    continue;
                }
                if let Err(d) = ty.check_shapes(span) {
                    record_err(span, d);
                    continue;
                }
                if let Err(d) = globals.shared_types(&ty, span, &f.bounds) {
                    record_err(span, d);
                    continue;
                }
                if let Err(d) = globals.storage(&ty, span) {
                    record_err(span, d);
                    continue;
                }
                if let Err(d) = globals.soa_rows(&ty, span) {
                    record_err(span, d);
                    continue;
                }
                types.insert(span, ty);
            }
            if let Some((_, err)) = first_err {
                return Err(err);
            }
            if erased {
                trait_objects.insert(f.name.span);
            }
            for (span, ty) in checker.cli_requests {
                let command = crate::cli::Command::derive(
                    program,
                    &globals,
                    &checker.inf.resolve(&ty),
                    span,
                )?;
                if command.needs_env && !f.effects.labels.contains("Environment") {
                    return Err(Diagnostic::new(
                        "SHK-E001",
                        span,
                        "CLI env fallback requires the Environment effect",
                    ));
                }
                cli_commands.insert(span, command);
            }
            for (span, input) in &checker.db_inputs {
                if !db_input(&checker.inf.resolve(input)) {
                    return Err(Diagnostic::new(
                        "SHK-T011",
                        *span,
                        "Db parameters are (), one value or a tuple of Int, F64, Bool, String, Array[Int] bytes, time.Timestamp or Option of these",
                    ));
                }
            }
            for (span, ty, csv) in checker.codecs {
                let ty = checker.inf.resolve(&ty);
                let encode = checker.encodes.contains(&span);
                let wit = checker.wit_calls.contains(&span);
                if witnessed.contains(&span) {
                    // Valid for every type the bounded parameters stand for;
                    // each instantiation gets its own shape (ADR 0204).
                    let mut cx = if wit {
                        crate::schema::Schema::for_wit(&f.bounds)
                    } else {
                        crate::schema::Schema::new(&f.bounds, encode)
                    };
                    globals
                        .codec(&ty, csv, span, &mut cx)
                        .map_err(|d| encoding_advice(d, encode))?;
                    codecs.insert(span, crate::codec::Shape::Witnessed);
                    continue;
                }
                let mut cx = if wit {
                    crate::schema::Schema::for_wit(&[])
                } else {
                    crate::schema::Schema::new(&[], encode)
                };
                let shape = globals
                    .codec(&ty, csv, span, &mut cx)
                    .map_err(|d| encoding_advice(d, encode))?;
                if !wit {
                    for (name, named) in cx.named {
                        codec_named.entry(name).or_insert(named);
                    }
                }
                if let Some((input, transaction)) = checker.sql_inputs.get(&span) {
                    let input = checker.inf.resolve(input);
                    if !sql_input(&input, *transaction) || !shape.is_table(true) {
                        return Err(Diagnostic::new(
                            "SHK-T011",
                            span,
                            "SQL expects typed positional parameters and Array[Row] with scalar, byte array or optional fields",
                        ));
                    }
                }
                if checker.db_tables.contains(&span) && !shape.is_db_table() {
                    return Err(Diagnostic::new(
                        "SHK-T011",
                        span,
                        "Db.query expects Array[Row] with scalar, byte array, time.Timestamp or optional fields",
                    ));
                }
                if checker.tool_args.contains(&span) && !shape.tool_arguments() {
                    return Err(Diagnostic::new(
                        "SHK-T011",
                        span,
                        "Ai.tool expects a plain record with at most 64 scalar argument fields",
                    ));
                }
                codecs.insert(span, shape);
            }
            if !checker.discards.is_empty() {
                return Err(checker.discards.swap_remove(0));
            }
            Ok(())
        };
        let mut recovery = Recovery::default();
        let previous = holes.len();
        while let Err(d) = body(&recovery, holes) {
            let Some(errors) = recover.as_deref_mut() else {
                return Err(d);
            };
            holes.truncate(previous);
            let span = d.span;
            // Ignore a close-name hint: the name itself was omitted.
            let name = d.message.split(';').next().unwrap_or_default();
            if d.code != "SHK-N001" || !recovery.omitted.contains(name) {
                errors.push(d);
            }
            if !recovery.skip(&f.body, span) {
                break;
            }
        }
        // The existing show/svg API is dependency-free. Lowering never emits
        // unreferenced imported functions. Only add serde for publication
        // helpers if a call or function value refers to their declaration.
        if imported && required.remove("plot") {
            imported_plot.insert(f.name.span);
        }
        runtime.extend(required);
    }
    if !imported_plot.is_empty()
        && definitions
            .iter()
            .any(|(site, decl)| site != decl && imported_plot.contains(decl))
    {
        runtime.insert("plot");
    }
    if let Some(d) = recover.as_deref_mut().and_then(Vec::pop) {
        return Err(d);
    }
    ghost::recursion(program, &definitions)?;
    globals.ghost_clauses = ghost::clauses(program, &definitions, &types, &globals.enums)
        .into_iter()
        .collect();
    globals.lemma_calls = ghost::lemma_calls(program, &definitions)
        .into_iter()
        .collect();
    // Allocation-free functions (ADR 0106). An editor sees every violation.
    let mut allocations = no_alloc::check(
        program,
        &globals,
        &types,
        &definitions,
        &captures,
        &dyn_coercions,
        &rewrites,
        &source_calls,
    )
    .into_iter();
    if let Some(first) = allocations.next() {
        if let Some(errors) = recover {
            errors.extend(allocations);
        }
        return Err(first);
    }
    // Non-escaping `local` bindings (ADR 0252). An editor sees every escape.
    let mut escapes = local::check(
        program,
        &globals,
        &types,
        &definitions,
        &rewrites,
        &source_calls,
    )
    .into_iter();
    if let Some(first) = escapes.next() {
        if let Some(errors) = recover {
            errors.extend(escapes);
        }
        return Err(first);
    }
    // Only plain data moves: releasing a resource, closure or iterator at
    // its last use instead of at scope exit would be observable.
    // A move that renames its binding releases nothing early (ADR 0164).
    let crate::uniqueness::Moves {
        mut moves,
        fields: field_moves,
        late_calls,
    } = crate::uniqueness::all_moves(program, &definitions);
    let renames = crate::uniqueness::renames(program, &definitions);
    // A type parameter that only plain data can stand for counts as plain
    // data in its definition (ADR 0247).
    let plain_params = plain_parameters(program, &globals);
    let params_at = |span: &Span| {
        plain_params
            .iter()
            .find(|(body, _)| {
                body.file == span.file && body.start <= span.start && span.end <= body.end
            })
            .map(|(_, names)| names)
    };
    let no_params = HashSet::new();
    let plain = |span: &Span| {
        types.get(span).is_some_and(|ty| {
            let params = params_at(span).unwrap_or(&no_params);
            globals.plain_data_in(ty, &mut HashSet::new(), params)
        })
    };
    // `let mut y = x` can overwrite `y` before the block ends, so it moves
    // only data whose release is unobservable; a type parameter counts as
    // data there, as in a definition (`let mut items = items` in a generic
    // impl).
    moves.retain(|span| match renames.get(span) {
        Some(false) => true,
        Some(true) => types.get(span).is_some_and(|ty| {
            globals.plain_data(ty, &mut HashSet::from(["@parameters".to_string()]))
        }),
        None => plain(span),
    });
    // A moved field is released by its consumer instead of when the field
    // is replaced, which only plain data allows (ADR 0228).
    let field_moves: Vec<Span> = field_moves
        .into_iter()
        .filter(|(_, read)| plain(read))
        .map(|(var, _)| var)
        .collect();
    globals.moves = moves.into_iter().collect();
    globals.field_moves = field_moves.into_iter().collect();
    globals.late_calls = late_calls.into_iter().collect();
    globals.parameter_names = crate::uniqueness::parameter_names(program);
    globals.cli_commands = cli_commands;
    globals.rewrites = rewrites.into_iter().collect();
    globals.pattern_rewrites = pattern_rewrites.into_iter().collect();
    let named = witnessed_codecs(&globals, &codecs, codec_named)?;
    globals.codec_named = tie_codecs(&mut codecs, named);
    globals.codecs = codecs;
    globals.enum_layouts = enum_layouts;
    globals.enum_map_slots = enum_map_slots;
    globals.record_layouts = record_layouts.sites;
    globals.constructors = record_layouts.constructors;
    globals.variant_ctor_values = record_layouts.ctor_values;
    globals.identities = identities.into_iter().collect();
    globals.literals = literals
        .into_iter()
        .filter_map(|(span, width)| Some((span, width?)))
        .collect();
    globals.plain_assignments = plain_assignments.into_iter().collect();
    redundant_arms.sort_by_key(|s: &Span| (s.file, s.start));
    redundant_arms.dedup();
    globals.redundant_arms = redundant_arms;
    check_default_cycles(program, &globals, &types)?;
    let mut checked = Checked {
        #[cfg(not(target_family = "wasm"))]
        runtime,
        proofs,
        globals,
        program,
        captures,
        types,
        definitions,
        trait_objects,
        sites: std::sync::OnceLock::new(),
        referrers: std::sync::OnceLock::new(),
    };
    checked.verify_default_invariants()?;
    checked.verify_literal_invariants()?;
    if recover.as_deref().is_none_or(|e| e.is_empty()) {
        checked.evaluate_deferred_comptime(&deferred_comptimes)?;
    }
    Ok(checked)
}

fn ty_has_param(ty: &Ty) -> bool {
    match ty {
        Ty::Param(_) | Ty::ConstParam(_) | Ty::Projection(..) => true,
        Ty::Named(_, args) => args.iter().any(ty_has_param),
        Ty::Array(t)
        | Ty::Set(t)
        | Ty::EnumSet(t)
        | Ty::Option(t)
        | Ty::Iterator(t)
        | Ty::Shared(_, t) => ty_has_param(t),
        Ty::Sized(t, dims) => ty_has_param(t) || dims.iter().any(ty_has_param),
        Ty::Map(k, v) | Ty::EnumMap(k, v) | Ty::Result(k, v) => ty_has_param(k) || ty_has_param(v),
        Ty::Function(ps, r, _) => ps.iter().any(ty_has_param) || ty_has_param(r),
        Ty::Shape(_, dims) => dims.iter().any(ty_has_param),
        _ => false,
    }
}

/// The type a witness descriptor names: the inverse of `descriptor` for the
/// types a conversion can name.
/// The body of each function and method with the type parameters that only
/// plain data can stand for there (ADR 0247): those bounded by a trait
/// whose every implementation is plain data. A method's own parameter
/// hides its impl's parameter of the same name.
fn plain_parameters<'p>(
    program: &'p Program,
    globals: &Globals<'_>,
) -> Vec<(Span, HashSet<&'p str>)> {
    let mut out = Vec::new();
    let mut add = |f: &'p shiki_syntax::Function, outer: &'p [(Name, Name)]| {
        let names: HashSet<&str> = f
            .bounds
            .iter()
            .chain(
                outer
                    .iter()
                    .filter(|(p, _)| !f.generics.iter().any(|g| g.text == p.text)),
            )
            .filter(|(_, bound)| globals.plain_implementations(&bound.text))
            .map(|(p, _)| p.text.as_str())
            .collect();
        if !names.is_empty() {
            out.push((f.body.span, names));
        }
    };
    for f in &program.functions {
        add(f, &[]);
    }
    for i in &program.impls {
        for f in &i.methods {
            add(f, &i.bounds);
        }
    }
    out
}

fn descriptor_type(globals: &Globals<'_>, desc: &str) -> Option<Ty> {
    let (head, args) = split_descriptor(desc);
    let args = args
        .iter()
        .map(|a| descriptor_type(globals, a))
        .collect::<Option<Vec<_>>>()?;
    let one = |args: &[Ty]| match args {
        [t] => Some(Box::new(t.clone())),
        _ => None,
    };
    Some(match head {
        "Int" if args.is_empty() => Ty::Int,
        "F64" if args.is_empty() => Ty::F64,
        "Bool" if args.is_empty() => Ty::Bool,
        "Char" if args.is_empty() => Ty::Char,
        "String" if args.is_empty() => Ty::String,
        "Unit" if args.is_empty() => Ty::Unit,
        "Array" => Ty::Array(one(&args)?),
        "Option" => Ty::Option(one(&args)?),
        "Set" => Ty::Set(one(&args)?),
        "Deque" => Ty::Deque(one(&args)?),
        "Slice" => Ty::Slice(one(&args)?),
        "StrView" if args.is_empty() => Ty::StrView,
        "EnumSet" => Ty::EnumSet(one(&args)?),
        "Map" | "Result" | "EnumMap" => {
            let [a, b] = args.as_slice() else {
                return None;
            };
            let (a, b) = (Box::new(a.clone()), Box::new(b.clone()));
            match head {
                "Map" => Ty::Map(a, b),
                "EnumMap" => Ty::EnumMap(a, b),
                _ => Ty::Result(a, b),
            }
        }
        "@tuple" => Ty::Named(TUPLE.into(), args),
        _ if !head.is_empty() && head.bytes().all(|b| b.is_ascii_digit()) => {
            Ty::Nat(head.parse().ok()?)
        }
        _ if globals.records.contains_key(head) || globals.enums.contains_key(head) => {
            Ty::Named(head.into(), args)
        }
        _ => return None,
    })
}

/// The shape of every type that a generic conversion converts (ADR 0204):
/// follow the witnesses from each function that takes none through the
/// generic functions it calls, and build the shape each witnessed call names.
fn witnessed_codecs(
    globals: &Globals<'_>,
    codecs: &HashMap<Span, crate::codec::Shape>,
    mut named: std::collections::BTreeMap<String, crate::codec::Shape>,
) -> Fallible<std::collections::BTreeMap<String, crate::codec::Shape>> {
    use crate::codec::Shape;
    struct Walk<'g, 'a> {
        globals: &'g Globals<'a>,
        codecs: &'g HashMap<Span, Shape>,
        named: std::collections::BTreeMap<String, Shape>,
        visited: HashSet<(String, String)>,
        depth: usize,
    }
    const LIMIT: usize = 20_000;
    impl<'g, 'a> Walk<'g, 'a> {
        fn function(
            &mut self,
            key: &str,
            witnesses: HashMap<String, String>,
            span: Span,
        ) -> Fallible<()> {
            let Some(sig) = self.globals.functions.get(key) else {
                return Ok(());
            };
            if self.depth >= 64 || self.visited.len() >= LIMIT {
                return Err(Diagnostic::new(
                    "SHK-T011",
                    span,
                    "generic conversions here instantiate too many types: a generic function that calls itself with a growing type argument cannot convert data (ADR 0204)",
                ));
            }
            if self
                .visited
                .insert((key.to_owned(), witness_cache_key(&witnesses)))
            {
                self.depth += 1;
                let result = executable(sig.function).try_for_each(|e| self.expr(e, &witnesses));
                self.depth -= 1;
                result?;
            }
            Ok(())
        }

        fn expr(&mut self, e: &Expr, witnesses: &HashMap<String, String>) -> Fallible<()> {
            let e = self
                .globals
                .rewrites
                .get(&(std::ptr::from_ref(e) as usize))
                .unwrap_or(e);
            if let ExprKind::Call(callee, args) = &e.kind {
                if let Some(Shape::Witnessed) = self.codecs.get(&callee.span)
                    && let Some(desc) = args.last().and_then(|a| resolve_witness(a, witnesses))
                    && !self.named.contains_key(&desc)
                {
                    let Some(ty) = descriptor_type(self.globals, &desc) else {
                        return Err(Diagnostic::new(
                            "SHK-T011",
                            callee.span,
                            format!("cannot convert {desc} here"),
                        ));
                    };
                    let mut cx = crate::schema::Schema::new(&[], false);
                    let shape = self.globals.codec(&ty, false, callee.span, &mut cx)?;
                    for (name, inner) in cx.named {
                        self.named.entry(name).or_insert(inner);
                    }
                    self.named.entry(desc).or_insert(shape);
                }
                if callee.text == "@static"
                    && let [ty_arg, hook, ..] = args.as_slice()
                    && let ExprKind::Lit(Literal::String(hook)) = &hook.kind
                    && let Some(desc) = resolve_witness(ty_arg, witnesses)
                {
                    let (head, type_args) = split_descriptor(&desc);
                    let key = format!("{head}.{hook}");
                    if let Some(sig) = self.globals.functions.get(&key) {
                        let hidden = sig
                            .function
                            .params
                            .iter()
                            .filter(|(n, _)| n.text.starts_with('@'))
                            .map(|(n, _)| n.text.clone());
                        let child = hidden
                            .zip(type_args)
                            .map(|(p, a)| (p, a.to_owned()))
                            .collect();
                        self.function(&key, child, callee.span)?;
                    }
                } else if let Some(sig) = self.globals.functions.get(&callee.text)
                    && sig
                        .function
                        .params
                        .iter()
                        .any(|(n, _)| n.text.starts_with('@'))
                {
                    let mut child = HashMap::new();
                    for ((param, _), arg) in sig.function.params.iter().zip(args) {
                        if param.text.starts_with('@')
                            && let Some(desc) = resolve_witness(arg, witnesses)
                        {
                            child.insert(param.text.clone(), desc);
                        }
                    }
                    self.function(&callee.text, child, callee.span)?;
                }
            }
            for child in expr_children(e) {
                self.expr(child, witnesses)?;
            }
            Ok(())
        }
    }
    if !codecs.values().any(|s| matches!(s, Shape::Witnessed)) {
        return Ok(named);
    }
    let mut walk = Walk {
        globals,
        codecs,
        named: std::mem::take(&mut named),
        visited: HashSet::new(),
        depth: 0,
    };
    let mut roots: Vec<&Expr> = globals
        .functions
        .values()
        .filter(|sig| {
            !sig.function
                .params
                .iter()
                .any(|(n, _)| n.text.starts_with('@'))
        })
        .flat_map(|sig| executable(sig.function))
        .collect();
    roots.extend(
        globals
            .methods
            .values()
            .flat_map(|m| m.values())
            .flat_map(|sig| executable(sig.function)),
    );
    let empty = HashMap::new();
    for body in roots {
        walk.expr(body, &empty)?;
    }
    Ok(walk.named)
}

/// The parts of a function that run: its contracts as well as its body.
fn executable(f: &shiki_syntax::Function) -> impl Iterator<Item = &Expr> {
    f.requires
        .iter()
        .chain(&f.ensures)
        .chain(std::iter::once(&f.body))
}

/// The direct subexpressions of `e`, in evaluation order.
pub(crate) fn expr_children(e: &Expr) -> Vec<&Expr> {
    use ExprKind::*;
    let mut out = vec![];
    match &e.kind {
        Call(_, args) => out.extend(args),
        Method(base, _, args) | Apply(base, args) => {
            out.push(&**base);
            out.extend(args);
        }
        Array(xs) => out.extend(xs),
        Struct(_, fields) | Validated(_, fields) | DefaultStruct(_, fields) => {
            out.extend(fields.iter().map(|(_, v)| v));
        }
        Update(_, fields, base) => {
            out.extend(fields.iter().map(|(_, v)| v));
            out.push(base);
        }
        Index(a, b) | Binary(_, a, b) => {
            out.push(a);
            out.push(b);
        }
        If(c, y, n) => {
            out.push(c);
            out.push(y);
            out.extend(n.as_deref());
        }
        While(c, _, body) | For(_, c, _, body) => {
            out.push(c);
            out.push(body);
        }
        Match(v, arms) => {
            out.push(v);
            for arm in arms {
                out.extend(arm.guard.as_ref());
                out.push(&arm.body);
            }
        }
        Block(stmts, tail) => {
            for stmt in stmts {
                match stmt {
                    Statement::Assert(v)
                    | Statement::Bind(_, _, v)
                    | Statement::Let { value: v, .. }
                    | Statement::Discard(v) => out.push(v),
                    Statement::Assign(_, path, _, v) => {
                        for step in path {
                            if let Place::Index(i) = step {
                                out.push(i);
                            }
                        }
                        out.push(v);
                    }
                }
            }
            out.extend(tail.as_deref());
        }
        Closure(c) => out.push(&c.body),
        Construct(_, x, _)
        | Unary(_, x)
        | Field(x, _)
        | Try(x)
        | Return(Some(x))
        | Break(_, Some(x)) => out.push(x),
        Quantifier(..) | Break(_, None) | Continue(_) | Lit(_) | Var(_) | Return(None) => {}
    }
    out
}

/// Share one cell per named shape among all its references, then fill it.
fn tie_codecs(
    codecs: &mut HashMap<Span, crate::codec::Shape>,
    named: std::collections::BTreeMap<String, crate::codec::Shape>,
) -> HashMap<String, crate::codec::ShapeRef> {
    use crate::codec::{Shape, ShapeRef};
    type Cells = HashMap<String, std::sync::Arc<std::sync::OnceLock<Shape>>>;
    fn share(shape: &mut Shape, cells: &Cells) {
        match shape {
            Shape::Ref(r) => r.share_weak(&cells[&r.name]),
            Shape::Maybe(t) | Shape::Array(t) | Shape::Map(t) | Shape::EnumMap(_, _, t) => {
                share(t, cells);
            }
            Shape::Custom { wire, .. } => share(wire, cells),
            Shape::Tuple(ts) => ts.iter_mut().for_each(|t| share(t, cells)),
            Shape::Record(_, fields, _) => fields.values_mut().for_each(|t| share(t, cells)),
            Shape::Variants(_, variants, _) => variants
                .values_mut()
                .flatten()
                .for_each(|t| share(t, cells)),
            _ => {}
        }
    }
    if named.is_empty() {
        return HashMap::new();
    }
    let cells: Cells = named
        .keys()
        .map(|k| (k.clone(), Default::default()))
        .collect();
    for shape in codecs.values_mut() {
        share(shape, &cells);
    }
    let mut out = HashMap::new();
    for (name, mut shape) in named {
        share(&mut shape, &cells);
        let cell = std::sync::Arc::clone(&cells[&name]);
        let _ = cell.set(shape);
        out.insert(name.clone(), ShapeRef::strong(&name, cell));
    }
    out
}

/// Split a witness descriptor like `Wrap[A,B]` into `("Wrap", ["A", "B"])`.
fn split_descriptor(desc: &str) -> (&str, Vec<&str>) {
    let Some(open) = desc.find('[') else {
        return (desc, vec![]);
    };
    let head = &desc[..open];
    let inner = desc[open + 1..].strip_suffix(']').unwrap_or("");
    let mut args = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (i, ch) in inner.char_indices() {
        match ch {
            '[' => depth += 1,
            ']' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                args.push(&inner[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    if start < inner.len() {
        args.push(&inner[start..]);
    }
    (head, args)
}

/// Evaluate a witness descriptor expression (string literal, witness `@T`, or `+`).
fn resolve_witness(e: &Expr, witnesses: &HashMap<String, String>) -> Option<String> {
    match &e.kind {
        ExprKind::Lit(Literal::String(s)) => Some(s.as_str().to_owned()),
        ExprKind::Var(n) => witnesses.get(&n.text).cloned(),
        ExprKind::Binary(op, l, r) if op == "+" => Some(format!(
            "{}{}",
            resolve_witness(l, witnesses)?,
            resolve_witness(r, witnesses)?
        )),
        _ => None,
    }
}

fn witness_cache_key(witnesses: &HashMap<String, String>) -> String {
    if witnesses.is_empty() {
        return String::new();
    }
    let mut pairs: Vec<_> = witnesses.iter().collect();
    pairs.sort_by_key(|(k, _)| *k);
    pairs
        .into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join(",")
}

/// Reject cyclic struct default field values at compile time (ADR 0111),
/// including cycles through closures, method calls, and generic `Default` wrappers.
fn check_default_cycles(
    program: &Program,
    globals: &Globals<'_>,
    types: &HashMap<Span, Ty, SpanState>,
) -> Fallible<()> {
    let mut nodes: Vec<(&str, Span)> = Vec::new();
    for s in &program.structs {
        for (f, _) in &s.fields {
            if let Some(&span) = s.defaults.get(&f.text) {
                let helper = format!("{}@default${}", s.name.text, f.text);
                if let Some((key, _)) = globals.functions.get_key_value(&helper) {
                    nodes.push((key.as_str(), span));
                }
            }
        }
    }
    if nodes.is_empty() {
        return Ok(());
    }
    let node_set: HashSet<&str> = nodes.iter().map(|(k, _)| *k).collect();
    let display_node = |key: &str| -> String {
        if let Some((s, f)) = key.split_once("@default$") {
            format!("{}.{f}", display_name(s))
        } else {
            display_name(key)
        }
    };

    fn walk_static_default<'a>(
        desc: &str,
        globals: &'a Globals<'a>,
        types: &HashMap<Span, Ty, SpanState>,
        node_set: &HashSet<&'a str>,
        visited_fns: &mut HashSet<(String, String)>,
        deps: &mut Vec<&'a str>,
    ) {
        if visited_fns.len() >= 256 {
            return;
        }
        let (head, type_args) = split_descriptor(desc);
        if head == "@tuple" {
            for arg in type_args {
                walk_static_default(arg, globals, types, node_set, visited_fns, deps);
            }
            return;
        }
        let default_name = format!("{head}.@default");
        if let Some((key, sig)) = globals.functions.get_key_value(&default_name) {
            let mut child_witnesses = HashMap::new();
            let hidden: Vec<&str> = sig
                .function
                .params
                .iter()
                .filter_map(|(n, _)| n.text.starts_with('@').then_some(n.text.as_str()))
                .collect();
            for (param, arg) in hidden.into_iter().zip(type_args) {
                child_witnesses.insert(param.to_owned(), arg.to_owned());
            }
            let visit_key = (key.clone(), witness_cache_key(&child_witnesses));
            if visited_fns.insert(visit_key) {
                collect_deps(
                    &sig.function.body,
                    globals,
                    types,
                    node_set,
                    &child_witnesses,
                    visited_fns,
                    deps,
                );
            }
        }
    }

    fn collect_deps<'a>(
        e: &'a Expr,
        globals: &'a Globals<'a>,
        types: &HashMap<Span, Ty, SpanState>,
        node_set: &HashSet<&'a str>,
        witnesses: &HashMap<String, String>,
        visited_fns: &mut HashSet<(String, String)>,
        deps: &mut Vec<&'a str>,
    ) {
        let e = globals
            .rewrites
            .get(&(std::ptr::from_ref(e) as usize))
            .unwrap_or(e);
        use ExprKind::*;
        let mut go = |child: &'a Expr| {
            collect_deps(
                child,
                globals,
                types,
                node_set,
                witnesses,
                visited_fns,
                deps,
            )
        };
        match &e.kind {
            Call(callee, args) => {
                for a in args {
                    go(a);
                }
                let name = callee.text.as_str();
                if let Some(&node) = node_set.get(name) {
                    deps.push(node);
                } else if name == "@static"
                    && let [
                        ty_arg,
                        Expr {
                            kind: Lit(Literal::String(hook)),
                            ..
                        },
                        ..,
                    ] = args.as_slice()
                    && hook == "@default"
                    && let Some(desc) = resolve_witness(ty_arg, witnesses)
                {
                    walk_static_default(&desc, globals, types, node_set, visited_fns, deps);
                } else if visited_fns.len() < 256
                    && let Some((key, sig)) = globals.functions.get_key_value(name)
                {
                    let mut child_witnesses = HashMap::new();
                    for ((param, _), arg) in sig.function.params.iter().zip(args) {
                        if param.text.starts_with('@')
                            && let Some(val) = resolve_witness(arg, witnesses)
                        {
                            child_witnesses.insert(param.text.clone(), val);
                        }
                    }
                    let visit_key = (key.clone(), witness_cache_key(&child_witnesses));
                    if visited_fns.insert(visit_key) {
                        collect_deps(
                            &sig.function.body,
                            globals,
                            types,
                            node_set,
                            &child_witnesses,
                            visited_fns,
                            deps,
                        );
                    }
                }
            }
            Method(base, method_name, args) => {
                go(base);
                for a in args {
                    go(a);
                }
                if visited_fns.len() < 256
                    && let Some(Ty::Named(owner, _)) = types.get(&base.span)
                    && let Some(sig) = globals
                        .methods
                        .get(owner)
                        .and_then(|m| m.get(&method_name.text))
                {
                    let visit_key = (format!("{owner}.{}", method_name.text), String::new());
                    if visited_fns.insert(visit_key) {
                        collect_deps(
                            &sig.function.body,
                            globals,
                            types,
                            node_set,
                            &HashMap::new(),
                            visited_fns,
                            deps,
                        );
                    }
                }
            }
            Apply(f, args) => {
                go(f);
                for a in args {
                    go(a);
                }
            }
            Array(xs) => {
                for x in xs {
                    go(x);
                }
            }
            Struct(_, fields) | Validated(_, fields) | DefaultStruct(_, fields) => {
                for (_, v) in fields {
                    go(v);
                }
            }
            Update(_, fields, base) => {
                for (_, v) in fields {
                    go(v);
                }
                go(base);
            }
            Index(a, b) | Binary(_, a, b) => {
                go(a);
                go(b);
            }
            If(c, y, n) => {
                go(c);
                go(y);
                if let Some(n) = n {
                    go(n);
                }
            }
            While(c, _, body) | For(_, c, _, body) => {
                go(c);
                go(body);
            }
            Match(v, arms) => {
                go(v);
                for arm in arms {
                    if let Some(g) = &arm.guard {
                        go(g);
                    }
                    go(&arm.body);
                }
            }
            Block(stmts, tail) => {
                for stmt in stmts {
                    match stmt {
                        Statement::Assert(v)
                        | Statement::Bind(_, _, v)
                        | Statement::Let { value: v, .. }
                        | Statement::Discard(v) => go(v),
                        Statement::Assign(_, path, _, v) => {
                            for step in path {
                                if let Place::Index(i) = step {
                                    go(i);
                                }
                            }
                            go(v);
                        }
                    }
                }
                if let Some(t) = tail {
                    go(t);
                }
            }
            Closure(c) => go(&c.body),
            Construct(_, x, _)
            | Unary(_, x)
            | Field(x, _)
            | Try(x)
            | Return(Some(x))
            | Break(_, Some(x)) => go(x),
            Quantifier(..) | Break(_, None) | Continue(_) | Lit(_) | Var(_) | Return(None) => {}
        }
    }
    let mut edges: HashMap<&str, Vec<&str>> = HashMap::new();
    let empty_witnesses = HashMap::new();
    for &(node, _) in &nodes {
        let sig = &globals.functions[node];
        let mut visited_fns = HashSet::new();
        let mut deps = Vec::new();
        collect_deps(
            &sig.function.body,
            globals,
            types,
            &node_set,
            &empty_witnesses,
            &mut visited_fns,
            &mut deps,
        );
        edges.insert(node, deps);
    }
    let mut state: HashMap<&str, u8> = HashMap::new();
    let mut stack: Vec<&str> = Vec::new();
    fn dfs<'a>(
        u: &'a str,
        span: Span,
        edges: &HashMap<&'a str, Vec<&'a str>>,
        state: &mut HashMap<&'a str, u8>,
        stack: &mut Vec<&'a str>,
        display_node: &dyn Fn(&str) -> String,
    ) -> Fallible<()> {
        state.insert(u, 1);
        stack.push(u);
        if let Some(nexts) = edges.get(u) {
            for &v in nexts {
                match state.get(v).copied().unwrap_or(0) {
                    1 => {
                        let start = stack.iter().position(|&n| n == v).unwrap();
                        let cycle: Vec<String> = stack[start..]
                            .iter()
                            .chain([&v])
                            .map(|n| display_node(n))
                            .collect();
                        return Err(Diagnostic::new(
                            "SHK-C004",
                            span,
                            format!("cyclic default field value: {}", cycle.join(" -> ")),
                        ));
                    }
                    0 => dfs(v, span, edges, state, stack, display_node)?,
                    _ => {}
                }
            }
        }
        stack.pop();
        state.insert(u, 2);
        Ok(())
    }
    for &(node, span) in &nodes {
        if state.get(node).copied().unwrap_or(0) == 0 {
            dfs(node, span, &edges, &mut state, &mut stack, &display_node)?;
        }
    }
    Ok(())
}

pub(crate) const MAX_TASKS: usize = 32;

#[derive(Clone)]
enum LoopTarget {
    Unit,
    Value(Ty),
}

/// An enclosing loop: its label, if any, what a `break` to it carries and
/// the moves of its iterations.
type LoopFrame = (Option<String>, LoopTarget, LoopFlow);

/// How a loop moves the mutable variables declared outside it (#255). An
/// iteration may move one if it assigns it again before the next iteration
/// starts, so every iteration starts with the moves of the first.
#[derive(Clone, Default)]
struct LoopFlow {
    /// The number of locals declared outside the loop.
    base: usize,
    /// The moved bindings when the loop starts.
    entry: HashSet<Span>,
    /// The moved bindings at each `break` that leaves the loop.
    exits: HashSet<Span>,
    /// Whether any `break` leaves the loop.
    breaks: bool,
}

/// How a use of a local reads it (#255).
#[derive(Clone, Copy, PartialEq)]
enum Access {
    /// Move the value: an affine value then counts as used.
    Consume,
    /// Read a copyable part of the value without moving it.
    Peek,
    /// Replace the whole value by assignment, without reading it.
    Replace,
}

struct Checker<'a> {
    recovery: &'a Recovery,
    globals: &'a Globals<'a>,
    result: Ty,
    scope: TypeScope<'a>,
    bounds: &'a [(Name, Name)],
    closures: Vec<(Span, usize)>,
    captures: &'a mut HashMap<Span, HashSet<String>>,
    comparisons: Vec<(Span, Ty)>,
    numeric_operands: Vec<(Span, Ty)>,
    transfers: Vec<(Span, Ty, bool)>,
    runtime: &'a mut std::collections::BTreeSet<&'static str>,
    cli_requests: Vec<(Span, Ty)>,
    codecs: Vec<(Span, Ty, bool)>,
    /// Conversions that only encode: they accept a record with an
    /// invariant (ADR 0205), and their schema errors give encoding
    /// advice (#250).
    encodes: HashSet<Span>,
    wit_calls: HashSet<Span>,
    /// Json, Toml and Yaml calls in a function with a `Codec` bound, as
    /// (call, data type): each passes the witness of its data type as a
    /// last argument (ADR 0204).
    generic_codecs: Vec<(Name, Ty, Vec<Span>)>,
    identities: &'a mut HashMap<Span, Literal>,
    // The width of every unsuffixed integer literal: None keeps Int, a
    // fixed width comes from the expected type (`let b: U8 = 200`).
    literals: &'a mut HashMap<Span, Option<Width>>,
    // The expected type of the next inferred expression, if it can make an
    // integer literal fixed-width. infer() always takes it first.
    hint: Option<Ty>,
    /// The explicit type arguments of the next method call,
    /// `b.map[String](f)` (ADR 0150, ADR 0169).
    method_type_args: Option<Vec<Type>>,
    /// The explicit type arguments of a standard method, by the span of
    /// its name, for its signature to take as its own type parameters
    /// (`xs.map[String](f)`, ADR 0169).
    builtin_type_args: Option<(Span, Vec<Ty>, Ty)>,
    /// The expected Result or Option type of a `collect()` call, by the
    /// span of its name (#215).
    collect_targets: HashMap<Span, Ty>,
    /// The expected type of a conversion or generic-trait method call that
    /// is the value of a block, a branch or an arm, by the call's span.
    conversion_targets: HashMap<Span, Ty>,
    tool_args: HashSet<Span>,
    // Handles passed to `Io` operations, the stream kind each needs and
    // the effect row active at the call.
    streams: Vec<(Ty, &'static str, Span, EffectRow)>,
    // Type arguments chosen for `Reader` / `Writer` parameters of direct
    // generic calls, with the effect row active at the call.
    stream_calls: Vec<(Ty, String, Span, EffectRow)>,
    sql_inputs: HashMap<Span, (Ty, bool)>,
    // Parameter types of `Db.*` calls and the spans whose rows are decoded (ADR 0102).
    db_inputs: Vec<(Span, Ty)>,
    db_tables: HashSet<Span>,
    keys: Vec<(Span, Ty, bool)>,
    heap_keys: Vec<(Span, Ty)>,
    ordered_keys: Vec<(Span, String, Ty)>,
    enum_sites: Vec<(Span, Ty, &'static str)>,
    enum_map_slots: &'a mut HashMap<Span, Vec<usize>>,
    record_layouts: &'a mut RecordLayouts,
    holes: Vec<Hole>,
    effects: EffectRow,
    // The function or method whose body this is, as written in source.
    function: &'a str,
    asynchronous: bool,
    deferred: bool,
    // The body of a `Task.all` worker closure (ADR 0170): it is the task
    // for one item, so it cannot return, propagate or await.
    task_closure: bool,
    /// The handlers around a task that is a method call, while the method
    /// is resolved: an async method (ADR 0200) consumes them, and marks
    /// `async_method_called`.
    async_method: Option<Vec<String>>,
    async_method_called: bool,
    contract: bool,
    // Quantifiers are ghost: allowed in contracts, loop invariants and
    // assertions, never in record invariants, which validate at run time.
    asserting: bool,
    record_invariant: bool,
    // Inside a ghost fn: its contracts, measure and body (ADR 0074).
    ghost: bool,
    // Inside the body of a lemma fn, where lemma calls are proof steps
    // (ADR 0089). Its contracts and measure are specifications.
    proof: bool,
    // A runtime measure, evaluated to enforce termination.
    measure: bool,
    // Enclosing loops of this body, innermost last. A closure or defer
    // body starts a new, empty stack: no break leaves it (ADR 0099).
    loops: Vec<LoopFrame>,
    // Closure parameters whose type comes from the expected function type.
    inferred_params: HashSet<Span>,
    // Inside a closure nested within a contract, assertion, measure or invariant.
    in_spec_closure: bool,
    // Declaration spans, not names: shadowing creates a new binding.
    moved: HashSet<Span>,
    // Bindings a deferred body consumes at block exit: assigning them again
    // does not make them usable, since the cleanup still takes the value.
    pending: HashSet<Span>,
    repeat_base: usize,
    // Locals declared before the innermost match guard, which a guard
    // cannot consume: a failed guard leaves the value to the next arm.
    guard_base: usize,
    // The variable `Var` whose next lookup only reads a copyable field
    // of it (#255).
    peek: Option<Span>,
    definitions: &'a mut HashMap<Span, Span, SpanState>,
    locals: Vec<(String, Ty, bool, Span)>,
    inf: Inference,
    types: Vec<(Span, Ty)>,
    // Send and Sync promised by trait objects, checked after inference.
    dyn_markers: Vec<(Span, Ty, &'static str)>,
    // Concrete-to-`dyn Trait` coercions recorded for `@no_alloc` (ADR 0106).
    dyn_coercions: Vec<(Span, Ty, Ty)>,
    // Some expected type or coercion in this function mentioned a trait
    // object, even where no binding keeps it (`let _: dyn S = ...`).
    erased: bool,
    // Standard-trait elaborations of this body (ADR 0104), by expression
    // address; the expression being inferred; deferred witnesses.
    rewrites: HashMap<usize, Expr>,
    pattern_rewrites: HashMap<usize, Pattern>,
    /// Deferred `comptime { ... }` block spans (#450).
    deferred_comptime: &'a HashSet<Span>,
    /// Checked deferred `comptime` blocks to evaluate after type checking (#450).
    deferred_comptime_sites: Vec<(usize, Span, Ty)>,
    /// True while checking inside a deferred `comptime { ... }` block (#450).
    in_comptime: bool,
    /// True while checking the left operand of `??` or an outer `?.` chain
    /// so `opt?.member` stays optional chaining inside `Option`-returning functions (#447).
    in_optional_chain: bool,
    /// Compound assignments whose elaborated right-hand side is the whole
    /// new value (`v += w` through a source operator trait, #215).
    plain_assignments: Vec<Span>,
    /// Rewrites that only rename a call of a source method, such as a
    /// trait-qualified call or a method under its qualified runtime name
    /// (ADR 0160): the allocation analysis follows the method itself,
    /// through the named trait when the receiver is a type parameter.
    source_calls: Vec<(usize, Option<String>)>,
    /// Match arms that only the integer interval analysis finds
    /// unreachable (ADR 0138), reported by `shiki lint` as SHK-W009.
    redundant_arms: Vec<Span>,
    site: Option<(usize, Span)>,
    witnesses: Vec<(String, Ty, Span, bool)>,
    // Effectful operations checked so far, handled ones included. A
    // discarded statement that adds none has no effect (ADR 0122).
    performed: std::cell::Cell<usize>,
    // Last statements of tail-less blocks that must produce a value: the
    // mismatch with the expected type reports them (`{ 42; }`).
    trailing: HashSet<Span>,
    // Discarded values, reported once the rest of the body type-checks.
    discards: Vec<Diagnostic>,
}

// Builder methods that return their receiver's collection type.
fn builds(expected: &Ty, method: &str) -> bool {
    matches!(
        (expected, method),
        (Ty::Array(_), "push" | "concat" | "extend")
            | (Ty::Map(..) | Ty::Set(_), "insert")
            | (
                Ty::EnumSet(_),
                "insert"
                    | "remove"
                    | "union"
                    | "intersection"
                    | "difference"
                    | "symmetric_difference"
            )
            | (Ty::EnumMap(..), "set" | "with")
            | (Ty::Deque(_), "push_back" | "push_front")
            | (Ty::Soa(_), "push")
    )
}

// Checker state a speculative call may change (see `adopted`).
struct Snapshot {
    inf: Inference,
    locals: Vec<(String, Ty, bool, Span)>,
    moved: HashSet<Span>,
    result: Ty,
    effects: EffectRow,
    loops: Vec<LoopFrame>,
    flags: [bool; 10],
    repeat_base: usize,
    guard_base: usize,
    lengths: [usize; 14],
}

// A single value binds one parameter, Unit binds none. Each statement
// in a named transaction can use a distinct tuple of positional parameters.
// `Db.*` parameters (ADR 0102): the SQL scalars plus `time.Timestamp`,
// each optionally wrapped in Option, as one value, a tuple or `()`.
fn db_input(ty: &Ty) -> bool {
    fn scalar(t: &Ty) -> bool {
        let t = if let Ty::Option(item) = t {
            item.as_ref()
        } else {
            t
        };
        matches!(t, Ty::Int | Ty::F64 | Ty::Bool | Ty::String)
            || matches!(t, Ty::Array(item) if **item == Ty::Int)
            || matches!(t, Ty::Named(name, args) if name == crate::schema::TIMESTAMP && args.is_empty())
    }
    match ty {
        Ty::Named(tag, items) if tag == TUPLE => items.iter().all(scalar),
        _ => matches!(ty, Ty::Unit) || scalar(ty),
    }
}

fn sql_input(ty: &Ty, transaction: bool) -> bool {
    fn scalar(t: &Ty) -> bool {
        let t = if let Ty::Option(item) = t {
            item.as_ref()
        } else {
            t
        };
        matches!(t, Ty::Int | Ty::F64 | Ty::Bool | Ty::String)
            || matches!(t, Ty::Array(item) if **item == Ty::Int)
    }
    match ty {
        Ty::Named(tag, items) if tag == TUPLE => {
            if transaction {
                items.iter().all(|item| sql_input(item, false))
            } else {
                items.iter().all(scalar)
            }
        }
        _ => matches!(ty, Ty::Unit) || scalar(ty),
    }
}

fn arity(name: &Name, expected: usize, found: usize) -> Fallible<()> {
    if expected != found {
        return Err(Diagnostic::new(
            "SHK-T002",
            name.span,
            format!(
                "'{}' expects {expected} argument(s), found {found}",
                display_name(&name.text)
            ),
        ));
    }
    Ok(())
}

/// An element of a vector, or a row of a matrix (ADR 0107).
fn sized_item(item: Ty, mut dims: Vec<Ty>) -> Ty {
    if dims.len() > 1 {
        dims.remove(0);
        Ty::Sized(Box::new(item), dims)
    } else {
        item
    }
}

/// A literal `format` template must parse, use every argument, and give
/// each field a value it can render: the runtime would report SHK-R007.
fn check_template(
    template: &str,
    args: &[Expr],
    classes: &[Option<crate::basics::FormatClass>],
) -> Fallible<()> {
    use crate::basics::{Piece, parse_template, uses_all};
    let Some(pieces) = parse_template(template) else {
        return Err(Diagnostic::new(
            "SHK-T001",
            args[0].span,
            "invalid format template; a field is {}, {0}, {name} or {:spec}, and braces are written {{ and }}",
        ));
    };
    let fields = pieces
        .iter()
        .filter(|p| matches!(p, Piece::Field(..)))
        .count();
    if !uses_all(&pieces, classes.len()) {
        let highest = pieces
            .iter()
            .filter_map(|p| match p {
                Piece::Field(i, _) => Some(*i + 1),
                Piece::Text(_) => None,
            })
            .max()
            .unwrap_or(0);
        let message = if highest > classes.len() {
            format!(
                "format template needs {highest} argument(s), found {}",
                classes.len()
            )
        } else {
            format!(
                "format template has {fields} field(s) but not every one of the {} argument(s) is used",
                classes.len()
            )
        };
        return Err(Diagnostic::new("SHK-T002", args[0].span, message));
    }
    for piece in &pieces {
        let Piece::Field(_, spec) = piece else {
            continue;
        };
        // `{:1$}` and `{:.2$}` take the width or precision from an integer.
        for i in [spec.width_arg, spec.precision_arg].into_iter().flatten() {
            if classes[i].is_some_and(|c| c != crate::basics::FormatClass::Integer) {
                return Err(Diagnostic::new(
                    "SHK-T001",
                    args[i + 1].span,
                    "a width or precision argument (`N$`) must be an integer",
                ));
            }
        }
    }
    for piece in &pieces {
        if let Piece::Field(i, spec) = piece
            && let Some(class) = classes[*i]
            && !spec.accepts(class)
        {
            let wanted = match spec.kind {
                crate::basics::FormatKind::Fixed
                | crate::basics::FormatKind::Exponent(_)
                | crate::basics::FormatKind::General(_) => "a floating-point value",
                crate::basics::FormatKind::Display if !spec.alternate => "a number",
                _ => "an integer",
            };
            return Err(Diagnostic::new(
                "SHK-T001",
                args[*i + 1].span,
                format!("this format field expects {wanted}"),
            ));
        }
    }
    Ok(())
}

/// A sort, heap or search over values that have no order.
fn unordered(span: Span, user: &str, key: &Ty) -> Diagnostic {
    Diagnostic::new(
        "SHK-T001",
        span,
        format!("{key} does not implement Ord, which {user} needs to compare its elements"),
    )
}

fn invalid(span: Span, op: &str, t: &Ty) -> Diagnostic {
    // A user type gains an arithmetic operator through its trait (ADR 0104).
    let hint = match t {
        Ty::Named(n, _) if n != TUPLE && crate::value::exact_kind(n).is_none() => {
            crate::types::OPERATOR_TRAITS
                .iter()
                .find(|(o, ..)| *o == op)
                .map(|(_, interface, _)| format!("; implement {interface} for {t}"))
        }
        _ => None,
    };
    Diagnostic::new(
        "SHK-T001",
        span,
        format!(
            "operator '{op}' is not defined for {t}{}",
            hint.unwrap_or_default()
        ),
    )
}

/// Builtin methods that run their callback before returning (ADR 0115).
/// They are effect-polymorphic: the call requires the callback's effects.
/// Lazy adapters (`map`, `filter`, `scan`, ...) run callbacks later, when
/// the iterator is consumed, so their callbacks stay pure.
fn eager_callbacks(ty: &Ty, method: &str) -> bool {
    match ty {
        Ty::Iterator(_) => matches!(
            method,
            "all"
                | "any"
                | "find"
                | "position"
                | "rfind"
                | "rposition"
                | "find_map"
                | "fold"
                | "try_fold"
                | "try_for_each"
                | "reduce"
                | "for_each"
                | "min_by_key"
                | "max_by_key"
                | "min_by"
                | "max_by"
                | "partition"
                | "group_by_key"
                | "top_k_by_key"
                | "bottom_k_by_key"
        ),
        Ty::Array(_) => matches!(
            method,
            "sort_by"
                | "retain"
                | "dedup_by_key"
                | "unique_by_key"
                | "sort_by_key"
                | "binary_search_by_key"
                | "partition"
                | "group_by_key"
                | "top_k_by_key"
                | "bottom_k_by_key"
        ),
        Ty::Option(_) | Ty::Result(..) => matches!(
            method,
            "map"
                | "and_then"
                | "filter"
                | "or_else"
                | "unwrap_or_else"
                | "map_err"
                | "map_or"
                | "map_or_else"
                | "is_some_and"
                | "is_ok_and"
                | "is_err_and"
                | "ok_or_else"
        ),
        Ty::Map(..) => matches!(method, "update" | "upsert" | "filter" | "map_values"),
        _ => false,
    }
}

/// The signature with one row variable on every callback and on the call,
/// as `fn(fn(T) -> U effects { | e }) -> V effects { | e }` (ADR 0115).
fn effect_polymorphic(signature: Ty) -> Ty {
    let Ty::Function(params, result, mut row) = signature else {
        return signature;
    };
    let tail = Some("e".to_owned());
    let params = params
        .into_iter()
        .map(|param| match param {
            Ty::Function(inputs, output, mut callback) => {
                callback.tail.clone_from(&tail);
                Ty::Function(inputs, output, callback)
            }
            other => other,
        })
        .collect();
    row.tail = tail;
    Ty::Function(params, result, row)
}

/// An unknown method. Array and Iterator split eager, sized operations from
/// lazy, single-pass ones; a call on the wrong side names the explicit
/// conversion (`.iter()` or `.collect()`) or the existing equivalent.
fn missing_method(name: &Name, ty: &Ty) -> Option<Diagnostic> {
    let method = name.text.as_str();
    // The other side's signature for the same element type, if any.
    let other =
        |receiver: Ty| crate::prelude::signature(&receiver, method, |p| Ty::Param(p.into()));
    let hint = match ty {
        Ty::Iterator(t) => match method {
            "iter" => Some("the receiver is already an Iterator; remove .iter()".to_owned()),
            "len" => Some(
                "an Iterator has no stored length; use .count() to traverse it, \
                 or .collect() to materialize an Array"
                    .to_owned(),
            ),
            "is_empty" => {
                Some("use .first().is_none(), or .collect() to materialize an Array".to_owned())
            }
            "get" => Some("use .nth(i), or .collect() to materialize an Array".to_owned()),
            "reverse" => Some("use .rev() to reverse an Iterator lazily".to_owned()),
            "contains" | "index_of" => Some(format!(
                "use .{}(fn(x: {t}) {{ x == item }}), or .collect() to materialize an Array",
                if method == "contains" {
                    "any"
                } else {
                    "position"
                }
            )),
            "concat" | "extend" => Some(
                "use .chain(other) to stay lazy, or .collect() to materialize an Array".to_owned(),
            ),
            "sorted" | "sort_by" | "sort_by_key" | "dedup" | "unique"
                if other(Ty::Array(t.clone())).is_some() =>
            {
                Some(format!(
                    "{method} needs every element at once; call .collect() first to \
                     materialize a finite Array explicitly"
                ))
            }
            "binary_search" | "binary_search_by_key" => Some(format!(
                "{method} needs random access to a sorted Array; call .collect() first, \
                 then sort it"
            )),
            _ if other(Ty::Array(t.clone())).is_some() => Some(format!(
                "{method} is an Array method; call .collect() first to materialize an Array"
            )),
            _ => None,
        },
        Ty::Array(t) => match method {
            "collect" => Some("the receiver is already an Array; remove .collect()".to_owned()),
            "count" => Some("use .len() for the length of an Array".to_owned()),
            "nth" => Some("use .get(i) for an Array element".to_owned()),
            "rev" => Some(
                "use .reverse() for a reversed Array, or .iter().rev() to stay lazy".to_owned(),
            ),
            _ => match other(Ty::Iterator(t.clone())) {
                Some(Ty::Function(_, result, _)) if matches!(*result, Ty::Iterator(_)) => {
                    Some(format!(
                        "{method} is a lazy Iterator method; call .iter() first, \
                         then .collect() for an Array"
                    ))
                }
                Some(_) => Some(format!(
                    "{method} is an Iterator method; call .iter() first"
                )),
                None => None,
            },
        },
        _ => None,
    };
    hint.map(|hint| {
        Diagnostic::new(
            "SHK-T001",
            name.span,
            format!("no method '{method}' on {ty}; {hint}"),
        )
    })
}

/// SHK-T010 for scaling a temperature written in Celsius or Fahrenheit (#190).
fn shifted_temperature(unit: &str, span: Span) -> Diagnostic {
    Diagnostic::new(
        "SHK-T010",
        span,
        format!(
            "a {unit} temperature cannot be multiplied, divided or raised to a power, because 0 {unit} is not absolute zero; convert it to Kelvin first (let t: Quantity[F64, Kelvin] = ...), or use Delta{unit} for a temperature difference"
        ),
    )
}

fn quantity_power(dim: Dimension, exponent: &Expr) -> Fallible<Ty> {
    if let Some(unit) = dim.origin {
        return Err(shifted_temperature(unit, exponent.span));
    }
    let fail = || {
        Diagnostic::new(
            "SHK-T010",
            exponent.span,
            "quantity power requires a literal integer and dimensions within the signed 16-bit range",
        )
    };
    let ExprKind::Lit(Literal::Int(n)) = exponent.kind else {
        return Err(fail());
    };
    let n = i16::try_from(n).map_err(|_| fail())?;
    Ok(Ty::Numeric(Numeric::Quantity(dim.pow(n).ok_or_else(fail)?)))
}

/// `Op.handle(task, handler)` around a task, as opposed to a call of an
/// async method (ADR 0200), which is any other method call in a task
/// position.
/// Effect operations have uppercase names; a local value does not
/// normally, and a method named `handle` on one is an ordinary call.
pub fn handler_shape(base: &Expr, method: &Name) -> bool {
    method.text == "handle"
        && matches!(
            &base.kind,
            ExprKind::Var(op)
                if op
                    .text
                    .rsplit("::")
                    .next()
                    .is_some_and(|s| s.starts_with(char::is_uppercase))
        )
}

/// The body of a `Task.all` worker closure: the statements that destructure
/// a pattern parameter (`fn((a, b)) { work(a, b) }`, ADR 0223) and the one
/// expression that names the task. The parser writes a pattern parameter as
/// `let pattern = param$i` (plus `let mut x = x` for each `mut x`) in front
/// of the written body, which a program cannot spell itself.
pub fn worker_body(c: &Closure) -> Option<(&[Statement], &Expr)> {
    let ExprKind::Block(statements, Some(tail)) = &c.body.kind else {
        return None;
    };
    if statements.is_empty() {
        return Some((statements, tail));
    }
    let destructures = statements.iter().all(|s| match s {
        Statement::Bind(_, None, value) => {
            matches!(&value.kind, ExprKind::Var(n) if n.text.starts_with("param$"))
        }
        Statement::Let {
            mutable: true,
            name,
            annotation: None,
            value,
            ..
        } => matches!(&value.kind, ExprKind::Var(n) if n.text == name.text),
        _ => false,
    });
    match &tail.kind {
        ExprKind::Block(inner, Some(task)) if destructures && inner.is_empty() => {
            Some((statements, task))
        }
        _ => None,
    }
}

impl Checker<'_> {
    /// Append a close-name suggestion to an unknown-name diagnostic for `n`.
    /// Other diagnostics pass through unchanged.
    fn suggest_name(&self, d: Diagnostic, n: &Name) -> Diagnostic {
        if d.code != "SHK-N001" || d.span != n.span || d.message.contains(';') {
            return d;
        }
        let hint = match self.outer_local(&n.text) {
            Some(outer) => format!(
                "; a nested fn does not capture the local variables of {outer}: pass {} as a parameter, or use a closure",
                n.text
            ),
            None => self.name_hint(&display_name(&n.text)),
        };
        Diagnostic {
            message: d.message + &hint,
            ..d
        }
    }

    /// The enclosing function of this nested fn (ADR 0120) when it binds
    /// `name` as a parameter or local.
    fn outer_local(&self, name: &str) -> Option<String> {
        let (mut outer, last) = self.function.rsplit_once('$')?;
        if last.bytes().all(|b| b.is_ascii_digit()) {
            outer = outer.rsplit_once('$')?.0;
        }
        let f = self.globals.functions.get(outer)?.function;
        let binds = |e: &Expr| match &e.kind {
            ExprKind::Block(statements, _) => statements.iter().any(|s| match s {
                Statement::Let { name: n, .. } => n.text == name,
                Statement::Bind(pattern, ..) => pattern.bindings().iter().any(|n| n.text == name),
                _ => false,
            }),
            ExprKind::For(pattern, ..) => pattern.bindings().iter().any(|n| n.text == name),
            _ => false,
        };
        (f.params.iter().any(|(p, _)| p.text == name) || f.body.any(&mut |e| binds(e)))
            .then(|| display_name(outer))
    }

    fn name_hint(&self, target: &str) -> String {
        let hints = self.globals.hints();
        if let Some((owner, member)) = target.rsplit_once('.') {
            // `C.inc(c)`: a method is called on a value.
            if hints
                .method_owners
                .get(owner)
                .into_iter()
                .flatten()
                .any(|ty| self.globals.methods[ty].contains_key(member))
            {
                return format!(
                    "; {member} is a method of {owner}: call it on a value, as value.{member}(...)"
                );
            }
            // The variants of a source enum, in declaration order.
            let variants: Vec<String> = hints
                .enums
                .get(owner)
                .map(|name| {
                    self.globals.enums[name]
                        .iter()
                        .map(|t| {
                            // `Light@Red` is the scoped tag of `Light.Red` (#183).
                            let t = t.rsplit("::").next().unwrap_or(t);
                            t.rsplit('@').next().unwrap_or(t).to_owned()
                        })
                        .collect()
                })
                .unwrap_or_default();
            // A user's own type replaces a built-in namespace of the same
            // name, such as `Soa` (ADR 0109) or an enum `C`.
            let builtin =
                if !variants.is_empty() || (owner == "Soa" && self.globals.declares(owner)) {
                    &[]
                } else {
                    crate::prelude::namespace_members(owner)
                };
            let members = builtin.iter().copied().chain(
                [hints.members.get(owner), hints.variants.get(owner)]
                    .into_iter()
                    .flatten()
                    .flatten()
                    .map(String::as_str),
            );
            if let Some(c) = shiki_syntax::suggest::closest(member, members) {
                return format!("; did you mean '{owner}.{c}'?");
            }
            if !variants.is_empty() && variants.len() <= 8 {
                let all: Vec<String> = variants.iter().map(|v| format!("{owner}.{v}")).collect();
                let all: Vec<&str> = all.iter().map(String::as_str).collect();
                return format!("; {}", shiki_syntax::suggest::one_of(&all));
            }
            // A host task such as `Clock.monotonic_nanos` named outside
            // `await` is not a value.
            if builtin.contains(&member) && !self.globals.functions.contains_key(target) {
                return Self::await_hint(target).unwrap_or_default();
            }
            // A small built-in namespace is listed in full.
            if !builtin.is_empty() && builtin.len() <= 8 && !builtin.contains(&member) {
                let all: Vec<String> = builtin.iter().map(|m| format!("{owner}.{m}")).collect();
                let all: Vec<&str> = all.iter().map(String::as_str).collect();
                return format!("; {}", shiki_syntax::suggest::one_of(&all));
            }
            return String::new();
        }
        if target == "std" {
            return "; import a standard module first, as in 'import std.stats as stats'".into();
        }
        // A type is not a value: `Pair[String].default()` needs the type
        // arguments on the binding instead.
        if self.globals.records.contains_key(target) || self.globals.enums.contains_key(target) {
            return format!(
                "; {target} is a type, not a value; write its type arguments on the binding, as in 'let x: {target}[...] = {target}.default()'"
            );
        }
        // Internal bindings are never spelled in source.
        let locals = self
            .locals
            .iter()
            .map(|(n, ..)| n.as_str())
            .filter(|n| n.starts_with(|c: char| c.is_alphabetic() || c == '_'));
        let builtins = ["print", "println", "eprintln", "format"];
        hints
            .plain
            .closest(target, locals.chain(builtins))
            .map(|c| format!("; did you mean '{c}'?"))
            .unwrap_or_default()
    }

    /// True when `target` names an async host operation that must be called
    /// with `await` (or inside `Task.*`) rather than as a synchronous function (#277).
    fn is_async_host_op(target: &str) -> bool {
        if effects::substitutions(target).is_some()
            && !matches!(target, "Console.capture" | "Console.handle")
        {
            return true;
        }
        matches!(
            target,
            "Ai.cancel"
                | "Ai.chat"
                | "Ai.embed"
                | "Ai.embed_batch"
                | "Ai.generate"
                | "Ai.generate_int"
                | "Ai.next"
                | "Ai.rerank"
                | "Ai.stream"
                | "Ai.tool"
                | "Atomic.compare_exchange"
                | "Atomic.fetch_add"
                | "Atomic.load"
                | "Atomic.new"
                | "Atomic.store"
                | "C.abs"
                | "Channel.close"
                | "Channel.new"
                | "Channel.recv"
                | "Channel.select"
                | "Channel.send"
                | "Cli.args"
                | "Cli.color"
                | "Cli.exit"
                | "Cli.is_terminal"
                | "Cli.parse"
                | "Cli.progress"
                | "Cli.read_frame"
                | "Cli.read_line"
                | "Cli.stderr"
                | "Cli.stdin"
                | "Clock.monotonic_nanos"
                | "Clock.now_millis"
                | "Db.begin"
                | "Db.commit"
                | "Db.execute"
                | "Db.execute_in"
                | "Db.query"
                | "Db.query_in"
                | "Db.rollback"
                | "Dns.resolve"
                | "Env.get"
                | "Env.list"
                | "EventStore.append"
                | "EventStore.get"
                | "EventStore.keys"
                | "EventStore.load"
                | "EventStore.put"
                | "EventStore.read"
                | "EventStore.remove"
                | "EventStore.save"
                | "EventStore.subscribe"
                | "Fs.append_text"
                | "Fs.append_writer"
                | "Fs.close"
                | "Fs.close_records"
                | "Fs.create_dir"
                | "Fs.create_temp_dir"
                | "Fs.create_temp_file"
                | "Fs.create_writer"
                | "Fs.csv"
                | "Fs.exists"
                | "Fs.lines"
                | "Fs.list"
                | "Fs.metadata"
                | "Fs.next"
                | "Fs.next_record"
                | "Fs.open_reader"
                | "Fs.read_bytes"
                | "Fs.read_text"
                | "Fs.remove"
                | "Fs.remove_temp"
                | "Fs.rename"
                | "Fs.replace_bytes"
                | "Fs.replace_text"
                | "Fs.write_bytes"
                | "Fs.write_text"
                | "Gc.alloc"
                | "Gc.child"
                | "Gc.collect"
                | "Gc.get"
                | "Gc.heap"
                | "Gc.id"
                | "Gc.link"
                | "Gc.stats"
                | "Gc.unlink"
                | "Gc.upgrade"
                | "Gc.weak"
                | "Http.accept"
                | "Http.close"
                | "Http.connect"
                | "Http.disconnect"
                | "Http.drain"
                | "Http.get"
                | "Http.listen"
                | "Http.protocol"
                | "Http.request"
                | "Http.respond"
                | "Http.send"
                | "Http.serve_once"
                | "Http.shutdown"
                | "Http.while_open"
                | "Http.worker_limit"
                | "Http2.connect"
                | "Http3.request"
                | "Https.connect"
                | "Https.get"
                | "Https.listen"
                | "Https.request"
                | "Io.buffer"
                | "Io.close"
                | "Io.contents"
                | "Io.flush"
                | "Io.read"
                | "Io.read_line"
                | "Io.read_until"
                | "Io.stderr"
                | "Io.stdin"
                | "Io.stdout"
                | "Io.write"
                | "Mutex.new"
                | "Mutex.with"
                | "Process.run"
                | "Process.spawn"
                | "Random.bytes"
                | "Rpc.call"
                | "Rpc.call_int"
                | "Rpc.call_json"
                | "Semaphore.new"
                | "Semaphore.with"
                | "Serial.close"
                | "Serial.open"
                | "Serial.open_with"
                | "Serial.read"
                | "Serial.write"
                | "Signal.listen"
                | "Signal.next"
                | "Smtp.send"
                | "Sql.query"
                | "Sql.query_int"
                | "Sql.query_params"
                | "Sql.transaction"
                | "Sql.transaction_params"
                | "Sys.cwd"
                | "Sys.home_dir"
                | "Sys.hostname"
                | "Sys.pid"
                | "Sys.platform"
                | "Sys.temp_dir"
                | "Task.all"
                | "Task.join"
                | "Task.select"
                | "Task.sleep"
                | "Task.timeout"
                | "Task.zip"
                | "Tcp.chunks"
                | "Tcp.close"
                | "Tcp.connect"
                | "Tcp.connect_tls"
                | "Tcp.exchange"
                | "Tcp.next"
                | "Tcp.read"
                | "Tcp.recv"
                | "Tcp.recv_binary"
                | "Tcp.recv_text"
                | "Tcp.send"
                | "Tcp.send_binary"
                | "Tcp.send_text"
                | "Tcp.write"
                | "Udp.bind"
                | "Udp.close"
                | "Udp.local_address"
                | "Udp.recv_from"
                | "Udp.send_to"
                | "Uuid.v4"
                | "WebRtc.loopback"
                | "WebRtc.loopback_bytes"
                | "WebSocket.accept"
                | "WebSocket.accept_tls"
                | "WebSocket.close"
                | "WebSocket.connect"
                | "WebSocket.connect_tls"
                | "WebSocket.exchange"
                | "WebSocket.messages"
                | "WebSocket.next"
                | "WebSocket.recv"
                | "WebSocket.recv_binary"
                | "WebSocket.recv_text"
                | "WebSocket.send"
                | "WebSocket.send_binary"
                | "WebSocket.send_text"
                | "Wit.apply"
                | "Wit.call"
                | "Wit.call_unit"
        )
    }

    /// The fix for a host task used without `await`.
    fn await_hint(target: &str) -> Option<String> {
        Self::is_async_host_op(target).then(|| {
            format!(
                "; {target} is an async host operation: call it as `await {target}(...)` inside an async fn that declares the Async effect"
            )
        })
    }

    /// `std.stats.mean(...)` without an import fails on the root `std`.
    /// Name the module to import when the path starts with one.
    fn module_hint(&self, d: Diagnostic, expr: &Expr) -> Diagnostic {
        // `path.join(a, b)` where a parameter `path` shadows the module
        // alias `path` (#252).
        if let ExprKind::Field(base, member) | ExprKind::Method(base, member, _) = &expr.kind
            && let ExprKind::Var(n) = &base.kind
            && let Some(note) = self.globals.shadowed.get(&n.span)
            && [member.span, n.span, expr.span].contains(&d.span)
        {
            let separator = if d.message.ends_with('?') { " " } else { "; " };
            return Diagnostic {
                message: format!("{}{separator}{note}", d.message),
                ..d
            };
        }
        let mut path = vec![];
        let mut root = expr;
        while let ExprKind::Field(base, n) | ExprKind::Method(base, n, _) = &root.kind {
            path.push(n.text.as_str());
            root = base;
        }
        let ExprKind::Var(n) = &root.kind else {
            return d;
        };
        if d.code != "SHK-N001" || d.span != n.span || path.is_empty() {
            return d;
        }
        // `F64.pi` or `Map.neww()` on a built-in namespace.
        if n.text != "std" {
            let Some(member) = path.last() else {
                return d;
            };
            if crate::prelude::namespace_members(&n.text).is_empty() {
                return d;
            }
            let target = format!("{}.{member}", n.text);
            let hint = self.name_hint(&target);
            return Diagnostic {
                message: format!("unknown name '{target}'{hint}"),
                ..d
            };
        }
        path.push("std");
        path.reverse();
        let modules = shiki_syntax::STANDARD_MODULES.iter().map(|(m, _)| *m);
        let found = (2..=path.len())
            .rev()
            .map(|len| path[..len].join("."))
            .find(|p| shiki_syntax::standard_module(p).is_some())
            .or_else(|| {
                let guess = path[..2].join(".");
                shiki_syntax::suggest::closest(&guess, modules).map(str::to_owned)
            });
        let Some(module) = found else {
            return d;
        };
        let alias = module.rsplit('.').next().unwrap_or("std");
        Diagnostic {
            message: format!(
                "unknown name 'std'; import the module first: 'import {module} as {alias}'"
            ),
            ..d
        }
    }

    /// A trait method's own type parameters (ADR 0162), as fresh
    /// variables for one call through a bound or a trait object.
    /// The requirement at a call on `receiver` through a bound or a trait
    /// object, with fresh variables for the method's own type parameters.
    pub(super) fn fresh_method_generics(
        &mut self,
        req: &Requirement,
        receiver: &Ty,
        span: Span,
    ) -> Ty {
        if req.generics.is_empty() {
            return req.for_receiver(receiver, None);
        }
        let vars: HashMap<String, Ty> = req
            .generics
            .iter()
            .map(|g| (g.clone(), self.inf.fresh()))
            .collect();
        for v in vars.values() {
            self.inf.copy_required.push((
                v.clone(),
                span,
                "generic function arguments must be copyable",
            ));
        }
        req.with_own(receiver, None, &vars)
    }

    /// The runtime name of a receiver method of a nominal type that only
    /// traits provide, each under its qualified name (ADR 0160). Several
    /// traits make the call ambiguous unless they are instances of one
    /// generic trait and the expected type picks one (ADR 0161).
    /// A method of a source trait implemented for a built-in receiver such
    /// as `5.show()` (ADR 0174), with the name it runs under. A method that
    /// the built-in type already has wins, as an inherent method does on a
    /// struct (ADR 0160); the trait's is reached as `Show.len(x)`.
    fn builtin_trait_method(
        &mut self,
        ty: &Ty,
        name: &Name,
        hint: Option<&Ty>,
        explicit: Option<&[Ty]>,
    ) -> Fallible<Option<(Ty, String)>> {
        let Some((owner, _)) = trait_owner(ty) else {
            return Ok(None);
        };
        if self
            .globals
            .qualified_members_for(ty, &owner, &name.text, self.bounds)
            .is_empty()
            || builtin_inherent(ty, &name.text)
        {
            return Ok(None);
        }
        let Some(q) = self.qualified_choice(ty, name, hint)? else {
            return Ok(None);
        };
        let globals = self.globals;
        let Some(sig) = globals
            .methods
            .get(&owner)
            .and_then(|m| m.get(&q))
            .or_else(|| globals.methods.get("*").and_then(|m| m.get(&q)))
        else {
            return Ok(None);
        };
        self.ghost_reference(name, sig.function, false)?;
        let visible = match q.split_once('#') {
            Some((_, interface)) => globals.trait_visible(interface, name.span),
            None => globals.item_visible(sig.exported, sig.function.name.span, name.span),
        };
        if !visible {
            return Err(Diagnostic::new(
                "SHK-N004",
                name.span,
                format!("method '{}' is private", name.text),
            ));
        }
        self.definitions.insert(name.span, sig.function.name.span);
        let Ty::Function(mut params, result, row) =
            sig.instantiate(&mut self.inf, name.span, explicit.unwrap_or_default())
        else {
            unreachable!()
        };
        self.inf.unify(&params.remove(0), ty, name.span)?;
        // A trait's default body calls the other methods through `Self`,
        // by the value (ADR 0174).
        if globals.inherits(&owner, &q)
            && let Some((_, interface)) = q.split_once('#')
        {
            self.inf
                .obligations
                .push((ty.clone(), interface.to_owned(), name.span));
        }
        Ok(Some((Ty::Function(params, result, row), q)))
    }

    fn qualified_choice(
        &self,
        receiver: &Ty,
        name: &Name,
        hint: Option<&Ty>,
    ) -> Fallible<Option<String>> {
        // A built-in receiver's methods belong to its runtime owner, such
        // as `Array` or `@tuple2` (ADR 0174).
        let (record, arguments): (String, Vec<Ty>) = match receiver {
            Ty::Named(record, arguments) if record != TUPLE => (record.clone(), arguments.clone()),
            other => match trait_owner(other) {
                Some((owner, arguments)) => (owner, arguments.into_iter().cloned().collect()),
                None => return Ok(None),
            },
        };
        let record = record.as_str();
        let arguments = arguments.as_slice();
        let candidates =
            self.globals
                .qualified_members_for(receiver, record, &name.text, self.bounds);
        match candidates.as_slice() {
            [] => return Ok(None),
            [(_, q)] => return Ok(Some(q.clone())),
            _ => {}
        }
        if let Some(expected) = hint.map(|h| self.inf.resolve(h))
            && !expected.ambiguous()
            && one_template(candidates.iter().map(|(t, _)| t.as_str()))
        {
            let fitting: Vec<&(String, String)> = candidates
                .iter()
                .filter(|(_, q)| {
                    // The impl's parameters take the receiver's arguments
                    // (`(Int, Box[X])` is `(Int, Box[Bool])` on a Box[Bool]).
                    self.globals
                        .methods
                        .get(record)
                        .and_then(|m| m.get(q))
                        .or_else(|| self.globals.methods.get("*").and_then(|m| m.get(q)))
                        .is_some_and(|sig| {
                            let impl_args: HashMap<&str, &Ty> = sig
                                .generics
                                .iter()
                                .map(|g| g.text.as_str())
                                .zip(arguments)
                                .collect();
                            let result = sig.result.substitute(&mut |leaf| match leaf {
                                Ty::Param(n) | Ty::ConstParam(n) => {
                                    impl_args.get(n.as_str()).map(|t| self.inf.resolve(t))
                                }
                                _ => None,
                            });
                            // The method's own type parameters (`fn conv[U]`)
                            // take whatever the expected type has there.
                            let own: Vec<&str> = sig
                                .generics
                                .iter()
                                .skip(arguments.len())
                                .map(|g| g.text.as_str())
                                .chain(sig.own.iter().map(String::as_str))
                                .collect();
                            self.result_fits(&result, &expected, &own)
                        })
                })
                .collect();
            if let [(_, q)] = fitting.as_slice() {
                return Ok(Some(q.clone()));
            }
        }
        let traits: Vec<String> = candidates.iter().map(|(t, _)| display_name(t)).collect();
        let calls = traits
            .iter()
            .map(|t| format!("{t}.{}(x)", name.text))
            .collect::<Vec<_>>()
            .join(" or ");
        let results: HashSet<String> = candidates
            .iter()
            .filter_map(|(_, q)| Some(self.globals.methods[record].get(q)?.result.to_string()))
            .collect();
        let annotate = if results.len() == candidates.len()
            && one_template(candidates.iter().map(|(t, _)| t.as_str()))
        {
            " or annotate the expected result type"
        } else {
            ""
        };
        Err(Diagnostic::new(
            "SHK-T007",
            name.span,
            format!(
                "ambiguous method '{}' on {}: {} each declare it; call it as {calls}{annotate} (ADR 0160)",
                name.text,
                match receiver {
                    Ty::Named(n, _) if n != TUPLE => display_name(record),
                    other => other.to_string(),
                },
                traits.join(" and ")
            ),
        ))
    }

    /// An undefined method, with the closest method the receiver has.
    fn unknown_method(&self, name: &Name, ty: &Ty) -> Diagnostic {
        // An ordering method exists for ordered elements only.
        if let Ty::Array(t) | Ty::Iterator(t) = ty
            && matches!(
                name.text.as_str(),
                "sorted" | "min" | "max" | "top_k" | "bottom_k" | "binary_search"
            )
            && !t.ambiguous()
            && crate::prelude::signature(&Ty::Array(Box::new(Ty::Int)), &name.text, |_| Ty::Unit)
                .is_some()
        {
            return unordered(name.span, &format!("'{}'", name.text), t);
        }
        let d = Diagnostic::new(
            "SHK-T001",
            name.span,
            format!("no method '{}' on {ty}", name.text),
        );
        if ty.ambiguous() {
            return d;
        }
        let mut methods: Vec<&str> = crate::prelude::METHODS
            .iter()
            .chain(crate::prelude::SOA_METHODS)
            .chain(crate::prelude::VIEW_METHODS)
            .copied()
            .filter(|m| crate::prelude::signature(ty, m, |_| Ty::Unit).is_some())
            .collect();
        if let Ty::Named(record, _) = ty {
            methods.extend(
                self.globals
                    .methods
                    .get(record)
                    .into_iter()
                    .flat_map(|m| m.keys().map(String::as_str)),
            );
        }
        if let Ty::Dyn(interface, _) = ty {
            methods.extend(
                self.globals.traits[interface]
                    .methods
                    .keys()
                    .map(String::as_str),
            );
        }
        let hint = shiki_syntax::suggest::did_you_mean(&name.text, methods);
        Diagnostic {
            message: d.message + &hint,
            ..d
        }
    }

    fn bind(&mut self, name: &Name, ty: Ty, mutable: bool) {
        // A mutable binding may hold an affine value (#255): assigning it
        // again makes a moved variable usable, and a loop iteration that
        // moves it must assign it before the next iteration.
        if name.text != "_" {
            // A binding is a fresh variable. A desugared let chain binds a
            // name again at its declaration after moving it (#252).
            self.moved.remove(&name.span);
            self.types.push((name.span, ty.clone()));
            self.definitions.insert(name.span, name.span);
            self.locals
                .push((name.text.clone(), ty, mutable, name.span));
        }
    }
    fn expr_type(&self, span: Span) -> &Ty {
        &self
            .types
            .iter()
            .rev()
            .find(|(s, _)| *s == span)
            .expect("checked expression type")
            .1
    }
    fn lookup(&mut self, name: &Name) -> Fallible<Option<(Ty, bool)>> {
        let access = if self.peek == Some(name.span) {
            self.peek = None;
            Access::Peek
        } else {
            Access::Consume
        };
        self.lookup_with(name, access)
    }

    fn lookup_with(&mut self, name: &Name, access: Access) -> Fallible<Option<(Ty, bool)>> {
        let Some((level, (_, ty, mutable, decl))) = self
            .locals
            .iter()
            .enumerate()
            .rev()
            .find(|(_, (n, ..))| n == &name.text)
        else {
            return Ok(None);
        };
        if name.text != "result" || !self.contract {
            self.definitions.insert(name.span, *decl);
        }
        if !self.globals.affine.is_empty()
            && access != Access::Replace
            && (ty.ambiguous() || self.globals.is_affine(ty))
        {
            let reason = if self.contract {
                Some("contracts cannot consume handles")
            } else if self.closures.last().is_some_and(|(_, base)| level < *base) {
                Some("closures cannot capture handles")
            } else if access == Access::Peek {
                self.moved.contains(decl).then_some("value already moved")
            } else if level < self.guard_base {
                Some("a loop or guard cannot consume an outer handle")
            } else if level < self.repeat_base && !*mutable {
                Some(
                    "a loop cannot consume an outer handle; declare it with `let mut` and assign it again in each iteration",
                )
            } else if !self.moved.insert(*decl) {
                Some("value already moved")
            } else {
                // A deferred body consumes at block exit, even if it assigns
                // the binding again afterwards.
                if self.deferred {
                    self.pending.insert(*decl);
                }
                None
            };
            if let Some(reason) = reason {
                self.inf.copy_required.push((ty.clone(), name.span, reason));
            }
        }
        // Forward a free variable through every intervening closure. A
        // closure captures a `let mut` variable by value when it is created
        // (#217): later assignments outside do not change the copy, and
        // the closure cannot assign to it.
        let mut captured = false;
        for &(span, base) in &self.closures {
            if level < base {
                captured = true;
                self.captures
                    .entry(span)
                    .or_default()
                    .insert(name.text.clone());
            }
        }
        Ok(Some((self.inf.resolve(ty), *mutable && !captured)))
    }

    fn expect(&mut self, expr: &Expr, expected: &Ty) -> Fallible<Ty> {
        self.expect_flow(expr, expected, None)
    }

    /// The moves of a loop that starts now, with `base` locals outside it.
    fn loop_flow(&self, base: usize) -> LoopFlow {
        LoopFlow {
            base,
            entry: self.moved.clone(),
            exits: HashSet::new(),
            breaks: false,
        }
    }

    /// At the end of an iteration of loop `target` (the end of its body or
    /// a `continue`): every variable declared outside the loop that this
    /// iteration moved must have been assigned again, so that the next
    /// iteration finds it as the first did (#255).
    fn iteration_moves(&mut self, target: usize, span: Span) -> Fallible<()> {
        let flow = &self.loops[target].2;
        let stale: Vec<(String, Ty, Span)> = self.locals[..flow.base]
            .iter()
            .filter(|(.., decl)| self.moved.contains(decl) && !flow.entry.contains(decl))
            .map(|(n, ty, _, decl)| (n.clone(), ty.clone(), *decl))
            .collect();
        for (name, ty, _) in stale {
            let ty = self.inf.resolve(&ty);
            if self.globals.is_affine(&ty) {
                return Err(Diagnostic::new(
                    "SHK-T013",
                    span,
                    format!(
                        "'{name}' is moved in an iteration of this loop but not assigned again before the next one; assign it a new value (`{name} = ...`) after the move, or leave the loop with break"
                    ),
                ));
            }
            self.inf.copy_required.push((
                ty,
                span,
                "a loop iteration must assign a moved variable again before the next one",
            ));
        }
        Ok(())
    }

    /// Whether `n.field` reads a copyable field of an affine struct held by
    /// the local `n`, which leaves the struct in place (#255).
    fn copyable_field(&mut self, n: &Name, field: &Name) -> bool {
        if self.globals.affine.is_empty() || self.contract {
            return false;
        }
        let Some((_, ty, ..)) = self.locals.iter().rev().find(|(l, ..)| *l == n.text) else {
            return false;
        };
        let ty = self.inf.resolve(ty);
        if !matches!(ty, Ty::Named(..)) || !self.globals.is_affine(&ty) {
            return false;
        }
        match self.field_type(&ty, field) {
            Ok(field_ty) => {
                let field_ty = self.inf.resolve(&field_ty);
                !field_ty.ambiguous() && !self.globals.is_affine(&field_ty)
            }
            Err(_) => false,
        }
    }

    fn expect_flow(&mut self, expr: &Expr, expected: &Ty, item: Option<&Ty>) -> Fallible<Ty> {
        if let ExprKind::Block(statements, None) = &expr.kind
            && let Some(Statement::Discard(last)) = statements.last()
            && !matches!(self.inf.resolve(expected), Ty::Unit | Ty::Var(_))
        {
            self.trailing.insert(last.span);
        }
        self.set_hint(expected);
        self.collect_hint(expr, expected);
        self.conversion_hint(expr, expected);
        let actual = self.flow_expr(expr, item)?;
        if actual != Ty::Never {
            self.inf.unify(expected, &actual, expr.span)?;
        }
        Ok(actual)
    }

    /// Infer an argument, letting a fixed-width or trait-object parameter
    /// steer literals and coercions. Unification stays with the caller.
    pub(super) fn hinted(&mut self, expr: &Expr, expected: &Ty) -> Fallible<Ty> {
        self.set_hint(expected);
        self.collect_hint(expr, expected);
        self.conversion_hint(expr, expected);
        self.expr(expr)
    }

    /// `collect()` builds a Result or an Option of an Array when one is
    /// expected (#215), also as a block's value, in both branches of an
    /// `if`, in match arms, and before `?` in a function that returns a
    /// Result or an Option.
    fn collect_hint(&mut self, expr: &Expr, expected: &Ty) {
        let expected = self.inf.resolve(expected);
        match &expr.kind {
            ExprKind::Block(_, Some(tail)) => self.collect_hint(tail, &expected),
            ExprKind::If(_, yes, no) => {
                self.collect_hint(yes, &expected);
                if let Some(no) = no {
                    self.collect_hint(no, &expected);
                }
            }
            ExprKind::Match(_, arms) => {
                for arm in arms {
                    self.collect_hint(&arm.body, &expected);
                }
            }
            ExprKind::Try(inner) if matches!(expected, Ty::Array(_)) => {
                let wrapped = match self.inf.resolve(&self.result) {
                    Ty::Result(_, error) => Ty::Result(Box::new(expected), error),
                    Ty::Option(_) => Ty::Option(Box::new(expected)),
                    _ => return,
                };
                self.collect_hint(inner, &wrapped);
            }
            ExprKind::Method(_, name, args)
                if matches!(name.text.as_str(), "collect" | "try_collect") && args.is_empty() =>
            {
                if let Ty::Result(inner, _) | Ty::Option(inner) = &expected
                    && matches!(**inner, Ty::Array(_))
                {
                    self.collect_targets.insert(name.span, expected);
                }
            }
            _ => {}
        }
    }

    /// `value.into()` and `value.try_into()` take their target from the
    /// expected type (ADR 0104), and so does a method that several
    /// instances of a generic trait declare (ADR 0161).
    /// The expectation also reaches such a call that is the value of a
    /// block, of both branches of an `if` or of match arms, as for
    /// `collect()`.
    fn conversion_hint(&mut self, expr: &Expr, expected: &Ty) {
        match &expr.kind {
            ExprKind::Method(_, name, args)
                if args.is_empty()
                    && matches!(
                        name.text.as_str(),
                        "into" | "try_into" | "unwrap_or_default" | "transpose"
                    )
                    || self.globals.qualified.iter().any(|(_, m)| *m == name.text) =>
            {
                if self.hint.is_none() {
                    self.hint = Some(self.inf.resolve(expected));
                }
            }
            // `p.conv[Bool](true)` with explicit type arguments (ADR 0150).
            ExprKind::Apply(f, _)
                if let ExprKind::Index(callee, _) = &f.kind
                    && let ExprKind::Field(_, name) = &callee.kind
                    && self.globals.qualified.iter().any(|(_, m)| *m == name.text) =>
            {
                if self.hint.is_none() {
                    self.hint = Some(self.inf.resolve(expected));
                }
            }
            ExprKind::Block(_, Some(tail)) => self.conversion_target(tail, expected),
            ExprKind::If(_, yes, no) => {
                self.conversion_target(yes, expected);
                if let Some(no) = no {
                    self.conversion_target(no, expected);
                }
            }
            ExprKind::Match(_, arms) => {
                for arm in arms {
                    self.conversion_target(&arm.body, expected);
                }
            }
            _ => {}
        }
    }

    fn conversion_target(&mut self, expr: &Expr, expected: &Ty) {
        if let ExprKind::Method(..) | ExprKind::Apply(..) = &expr.kind {
            let saved = self.hint.take();
            self.conversion_hint(expr, expected);
            if let Some(hint) = self.hint.take() {
                self.conversion_targets.insert(expr.span, hint);
            }
            self.hint = saved;
        } else {
            self.conversion_hint(expr, expected);
        }
    }

    fn set_hint(&mut self, expected: &Ty) {
        let erased = self.inf.mentions_dyn_ref(expected);
        self.erased |= erased;
        // A function type lets a closure omit its parameter types (ADR 0099).
        let callback = self.callback_target(expected);
        let enum_coll = matches!(self.inf.follow(expected), Ty::EnumSet(_) | Ty::EnumMap(..));
        let enum_target = self.enum_target(expected);
        self.hint = (erased
            || callback
            || enum_coll
            || enum_target
            || self.inf.literal_target_ref(expected))
        .then(|| self.inf.resolve(expected));
    }

    /// An enum, Option, Result, or array of them, as expected by implicit dot
    /// variants (`.Variant`) and optional chaining (`?.`) (#447).
    fn enum_target(&self, t: &Ty) -> bool {
        match self.inf.follow(t) {
            Ty::Option(_) | Ty::Result(..) => true,
            Ty::Named(n, args) if n == TUPLE => args.iter().any(|a| self.enum_target(a)),
            Ty::Named(n, _) => self.globals.enums.contains_key(n),
            Ty::Array(item) => self.enum_target(item),
            _ => false,
        }
    }

    /// A function type, or an array of them, as expected by a closure or
    /// an array literal of closures.
    fn callback_target(&self, t: &Ty) -> bool {
        match self.inf.follow(t) {
            Ty::Function(..) => true,
            Ty::Array(item) => self.callback_target(item),
            _ => false,
        }
    }

    // An in-range literal takes the expected width; any other is SHK-T001.
    fn integer_literal(&mut self, n: i64, span: Span, hint: Option<&Ty>) -> Fallible<Ty> {
        let width = match hint {
            Some(Ty::Fixed(w)) => {
                if w.from_int(n).is_none() {
                    return Err(Diagnostic::new(
                        "SHK-T001",
                        span,
                        format!(
                            "integer literal {n} is out of range for {w:?} ({}..={})",
                            w.limit("MIN").unwrap(),
                            w.limit("MAX").unwrap()
                        ),
                    ));
                }
                Some(*w)
            }
            _ => None,
        };
        // Expansions can repeat a literal's span; all must agree on its width.
        if *self.literals.entry(span).or_insert(width) != width {
            return Err(Diagnostic::new(
                "SHK-T001",
                span,
                "this integer literal is expanded at different integer types; add a type suffix",
            ));
        }
        Ok(width.map_or(Ty::Int, Ty::Fixed))
    }

    // ADR 0080: a value enters a `dyn Trait` slot only where the slot is
    // expected. Its concrete type must implement the trait (checked after
    // inference, since constrained impls may depend on later arguments),
    // provide each promised marker, and be copyable: an affine value must
    // remain visible to the move checker. Nothing happens at run time.
    fn coerce(&mut self, target: &Ty, actual: Ty, span: Span) -> Fallible<Ty> {
        let target = self.inf.resolve(target);
        let Ty::Dyn(name, markers) = &target else {
            return Ok(actual);
        };
        self.erased = true;
        let source = self.inf.resolve(&actual);
        match &source {
            // Unification fixes the variable or reports the mismatch.
            Ty::Never | Ty::Var(_) => Ok(actual),
            // The only conversion between trait objects drops markers.
            Ty::Dyn(other, has) => Ok(
                if other == name && (has.send || !markers.send) && (has.sync || !markers.sync) {
                    target.clone()
                } else {
                    actual
                },
            ),
            // A built-in type enters a trait object of a source trait that
            // its module implements for it (ADR 0174).
            _ if matches!(source, Ty::Named(..) | Ty::Param(_))
                || !self.globals.standard(name)
                    && (self.globals.blankets.contains_key(name)
                        || trait_owner(&source).is_some_and(|(owner, _)| {
                            self.globals.implementations(&owner).any(|t| t == name)
                        })) =>
            {
                self.inf
                    .obligations
                    .push((source.clone(), name.clone(), span));
                self.dyn_coercions
                    .push((span, source.clone(), target.clone()));
                for (marker, promised) in [("Send", markers.send), ("Sync", markers.sync)] {
                    if promised {
                        self.dyn_markers.push((span, source.clone(), marker));
                    }
                }
                self.inf.copy_required.push((
                    source,
                    span,
                    "a trait object cannot hold an affine value",
                ));
                Ok(target.clone())
            }
            _ if self.globals.standard(name)
                && self.globals.implements(&source, name, self.bounds) =>
            {
                for (marker, promised) in [("Send", markers.send), ("Sync", markers.sync)] {
                    if promised {
                        self.dyn_markers.push((span, source.clone(), marker));
                    }
                }
                self.inf.copy_required.push((
                    source,
                    span,
                    "a trait object cannot hold an affine value",
                ));
                Ok(target.clone())
            }
            _ => Err(Diagnostic::new(
                "SHK-T007",
                span,
                format!("{source} does not implement {}", display_name(name)),
            )),
        }
    }

    // Apply a call whose result should fill an expected type that mentions
    // a trait object. Adopting it first lets each argument enter it
    // (`Some(Circle {..})` for an Option[dyn Shape], or
    // `choose(c, Circle {..}, Rect {..})` for a dyn Shape). When the
    // arguments already fix the type parameters differently
    // (`first(circles)`), undo the attempt and use the types the arguments
    // give; the result is then coerced as a whole. Programs without a
    // trait object never speculate.
    /// Apply the declared signature of a method. An async method (ADR
    /// 0200) is applied only as a task, whose request is `task`. Kept out
    /// of `method` so that its frame stays small on deep expressions.
    #[inline(never)]
    fn declared_method(
        &mut self,
        name: &Name,
        signature: Ty,
        hint: Option<&Ty>,
        args: &[Expr],
        task: Option<Vec<String>>,
    ) -> Fallible<Ty> {
        if task.is_none() && matches!(&signature, Ty::Function(_, _, row) if row.async_callback) {
            return Err(Diagnostic::new(
                "SHK-E002",
                name.span,
                format!(
                    "async method '{0}' runs as a task: call it with await, as in await x.{0}(...), or pass the call to Task.join (ADR 0200)",
                    name.text
                ),
            ));
        }
        self.async_method = task;
        let result = self.adopted(signature, hint, |c, ty| c.apply_declared(name, ty, args));
        self.async_method = None;
        result
    }

    fn adopted(
        &mut self,
        signature: Ty,
        hint: Option<&Ty>,
        apply: impl Fn(&mut Self, Ty) -> Fallible<Ty>,
    ) -> Fallible<Ty> {
        // A fixed-width payload (`Some(3)` expected as `Option[U8]`, #184)
        // types the constructor's result first, so its literal arguments
        // are checked at that width.
        if let Some(expected) = hint
            && !expected.mentions_dyn()
            && (self.inf.fixed_payload(expected) || self.enum_target(expected))
            && let Ty::Function(_, result, _) = &signature
            && self.inf.try_unify(expected, result)
        {
            return apply(self, signature);
        }
        if let Some(expected) = hint
            && expected.mentions_dyn()
            && let Ty::Function(_, result, _) = &signature
        {
            let snapshot = self.snapshot();
            if self.inf.try_unify(expected, result) {
                let adopted = match apply(self, signature.clone()) {
                    Ok(ty) => {
                        let unsatisfied =
                            self.inf.obligations.iter().find_map(|(t, bound, span)| {
                                let resolved = self.inf.resolve(t);
                                if matches!(resolved, Ty::Dyn(..))
                                    && !self.globals.implements(&resolved, bound, self.bounds)
                                {
                                    Some(unsatisfied(&resolved, bound, *span))
                                } else {
                                    None
                                }
                            });
                        match unsatisfied {
                            None => return Ok(ty),
                            Some(d) => d,
                        }
                    }
                    Err(d) => d,
                };
                self.restore(snapshot);
                // If both fail, the diagnostic against the expected type
                // explains more ("Plain does not implement Shape").
                return apply(self, signature).map_err(|_| adopted);
            }
        }
        apply(self, signature)
    }

    /// Whether a candidate's result, with the method's own type parameters
    /// open, can be the expected type (ADR 0161). Nothing is recorded.
    fn result_fits(&self, result: &Ty, expected: &Ty, own: &[&str]) -> bool {
        if own.is_empty() {
            return result == expected;
        }
        let mut inf = self.inf.clone();
        let mut open: HashMap<String, Ty> = HashMap::new();
        let result = result.substitute(&mut |leaf| match leaf {
            Ty::Param(n) if own.contains(&n.as_str()) => {
                Some(open.entry(n.clone()).or_insert_with(|| inf.fresh()).clone())
            }
            _ => None,
        });
        inf.try_unify(expected, &result)
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            inf: self.inf.clone(),
            locals: self.locals.clone(),
            moved: self.moved.clone(),
            result: self.result.clone(),
            effects: self.effects.clone(),
            loops: self.loops.clone(),
            flags: [
                self.asynchronous,
                self.deferred,
                self.task_closure,
                self.contract,
                self.asserting,
                self.record_invariant,
                self.ghost,
                self.proof,
                self.measure,
                self.in_spec_closure,
            ],
            repeat_base: self.repeat_base,
            guard_base: self.guard_base,
            lengths: [
                self.closures.len(),
                self.comparisons.len(),
                self.numeric_operands.len(),
                self.transfers.len(),
                self.cli_requests.len(),
                self.codecs.len(),
                self.keys.len(),
                self.heap_keys.len(),
                self.ordered_keys.len(),
                self.enum_sites.len(),
                self.holes.len(),
                self.dyn_markers.len(),
                self.dyn_coercions.len(),
                self.types.len(),
            ],
        }
    }

    // Span-keyed tables (definitions, captures) are overwritten when
    // the same expressions are checked again; `types` is truncated cleanly.
    fn restore(&mut self, s: Snapshot) {
        self.inf = s.inf;
        self.locals = s.locals;
        self.moved = s.moved;
        self.result = s.result;
        self.effects = s.effects;
        self.loops = s.loops;
        [
            self.asynchronous,
            self.deferred,
            self.task_closure,
            self.contract,
            self.asserting,
            self.record_invariant,
            self.ghost,
            self.proof,
            self.measure,
            self.in_spec_closure,
        ] = s.flags;
        self.repeat_base = s.repeat_base;
        self.guard_base = s.guard_base;
        self.peek = None;
        let [
            closures,
            comparisons,
            numeric,
            transfers,
            cli,
            codecs,
            keys,
            heap,
            ordered,
            enum_sites,
            holes,
            markers,
            coercions,
            types_len,
        ] = s.lengths;
        self.closures.truncate(closures);
        self.comparisons.truncate(comparisons);
        self.numeric_operands.truncate(numeric);
        self.transfers.truncate(transfers);
        self.cli_requests.truncate(cli);
        self.codecs.truncate(codecs);
        self.keys.truncate(keys);
        self.heap_keys.truncate(heap);
        self.ordered_keys.truncate(ordered);
        self.enum_sites.truncate(enum_sites);
        self.holes.truncate(holes);
        self.dyn_markers.truncate(markers);
        self.dyn_coercions.truncate(coercions);
        self.types.truncate(types_len);
        self.hint = None;
    }

    fn join(&mut self, a: Ty, b: Ty, span: Span) -> Fallible<Ty> {
        if a == b && !matches!(a, Ty::Var(_) | Ty::Dyn(..)) {
            return Ok(a);
        }
        if a == Ty::Never {
            return Ok(b);
        }
        if b == Ty::Never {
            return Ok(a);
        }
        let ra = self.inf.follow(&a);
        let rb = self.inf.follow(&b);
        if matches!(ra, Ty::Dyn(..)) || matches!(rb, Ty::Dyn(..)) {
            return self.join_all(vec![(a, span), (b, span)]);
        }
        self.inf.unify(&a, &b, span)?;
        Ok(self.inf.resolve(&a))
    }

    // The common type of several branches, in order. A branch that already
    // is a trait object draws every other branch into it, as an expected
    // type would, whatever their order (ADR 0080). Branches of one trait
    // with different markers meet at the promises all of them keep.
    fn join_all(&mut self, branches: Vec<(Ty, Span)>) -> Fallible<Ty> {
        let mut object: Option<(String, Markers)> = None;
        let mut mixed = false;
        for (ty, _) in &branches {
            if let Ty::Dyn(name, has) = self.inf.resolve(ty) {
                match &mut object {
                    None => object = Some((name, has)),
                    Some((first, markers)) if *first == name => {
                        markers.send &= has.send;
                        markers.sync &= has.sync;
                    }
                    Some(_) => mixed = true,
                }
            }
        }
        if let Some((name, markers)) = object.filter(|_| !mixed) {
            let target = Ty::Dyn(name, markers);
            let mut result = Ty::Never;
            for (ty, span) in branches {
                if ty != Ty::Never {
                    let ty = self.coerce(&target, ty, span)?;
                    self.inf.unify(&target, &ty, span)?;
                    result = target.clone();
                }
            }
            return Ok(result);
        }
        let mut result = Ty::Never;
        for (ty, span) in branches {
            if result == Ty::Never {
                result = ty;
            } else if ty != Ty::Never {
                self.inf.unify(&result, &ty, span)?;
                result = self.inf.resolve(&result);
            }
        }
        Ok(result)
    }

    fn block(
        &mut self,
        statements: &[Statement],
        tail: Option<&Expr>,
        item: Option<&Ty>,
        hint: Option<Ty>,
    ) -> Fallible<Ty> {
        let base = self.locals.len();
        let mut diverges = false;
        for stmt in statements {
            if !self.recovery.skipped.is_empty()
                && self.recovery.skipped.contains(&Recovery::span(stmt))
            {
                continue;
            }
            let ty = match stmt {
                Statement::Bind(pattern, annotation, value) => {
                    let ty = if let Some(t) = annotation {
                        let expected = self.globals.ty(t, self.scope)?;
                        self.expect(value, &expected)?
                    } else {
                        self.expr(value)?
                    };
                    self.bind_pattern(pattern, &ty)?;
                    coverage::irrefutable(
                        self.globals,
                        self.literals,
                        pattern,
                        "let pattern must match every value; handle the other cases with let-else (`let pattern = value else { return }`) or match",
                    )?;
                    ty
                }
                Statement::Let {
                    mutable,
                    name,
                    annotation,
                    value,
                    ..
                } => {
                    // `let None = 5` would hide the constructor from every
                    // later use (ADR 0124).
                    if matches!(name.text.as_str(), "Some" | "None" | "Ok" | "Err")
                        || self.globals.variants.contains_key(&name.text)
                    {
                        return Err(Diagnostic::new(
                            "SHK-N002",
                            name.span,
                            format!(
                                "'{}' is an enum variant; a let binding cannot reuse its name. To match a value against it, use `if let {0} = value` or match",
                                name.text
                            ),
                        ));
                    }
                    if let Some(t) = annotation {
                        let expected = self.globals.ty(t, self.scope)?;
                        let actual = self.expect(value, &expected)?;
                        self.bind(name, expected, *mutable);
                        actual
                    } else {
                        let actual = self.expr(value)?;
                        self.bind(name, actual.clone(), *mutable);
                        actual
                    }
                }
                Statement::Assign(name, path, op, value) => {
                    if self.contract {
                        return Err(Diagnostic::new(
                            "SHK-T005",
                            name.span,
                            "assignment in contract",
                        ));
                    }
                    // `x = v` replaces the whole value without reading it; a
                    // projection or compound assignment reads it in place.
                    let whole = path.is_empty() && op == "=";
                    let access = if whole { Access::Replace } else { Access::Peek };
                    let found = self.lookup_with(name, access)?;
                    if found.is_none() && self.globals.consts.contains(&name.text) {
                        return Err(Diagnostic::new(
                            "SHK-T004",
                            name.span,
                            format!(
                                "'{0}' is a const, which cannot be assigned or updated; copy it into a variable to change the copy: `let mut copy = {0}`",
                                name.text
                            ),
                        ));
                    }
                    let (ty, mutable) = found.ok_or_else(|| unknown(name))?;
                    if !mutable {
                        let outer = self.closures.last().is_some_and(|&(_, base)| {
                            self.locals[..base]
                                .iter()
                                .rev()
                                .find(|(n, ..)| n == &name.text)
                                .is_some_and(|(_, _, m, _)| *m)
                        }) && !self.locals[self.closures.last().map_or(0, |c| c.1)..]
                            .iter()
                            .any(|(n, ..)| n == &name.text);
                        let message = if outer {
                            format!(
                                "a closure captures '{0}' by value when it is created, so it cannot assign to it; return the new value from the closure and assign it outside (`{0} = f({0})`), use a for loop, or share the value through a Cell (`let {0} = Cell.new(...)`, effect State)",
                                name.text
                            )
                        } else {
                            format!(
                                "'{0}' is immutable; declare it with `let mut {0} = ...` to assign to it (for a parameter, shadow it with `let mut {0} = {0}`)",
                                name.text
                            )
                        };
                        return Err(Diagnostic::new("SHK-T004", name.span, message));
                    }
                    // Code generators choose a place's lowering by its type.
                    if !path.is_empty() {
                        self.types.push((name.span, ty.clone()));
                    }
                    // Projections are checked left to right, matching the
                    // order in which their indices are evaluated.
                    let mut diverges = false;
                    let mut ty = ty;
                    for (k, step) in path.iter().enumerate() {
                        ty = self.inf.resolve(&ty);
                        ty = match step {
                            // `m["a"] = 1` on a Map or Set names the method
                            // that makes the updated collection (#250).
                            Place::Index(_) if matches!(ty, Ty::Map(..) | Ty::Set(_)) => {
                                return Err(collection_index_assignment(name, &path[..k], &ty));
                            }
                            Place::Index(i) => match ty {
                                // `xs[i] = row` writes one element per column.
                                Ty::Array(elem) | Ty::Soa(elem) => {
                                    diverges |= self.expect(i, &Ty::Int)? == Ty::Never;
                                    *elem
                                }
                                Ty::Sized(elem, dims) => {
                                    diverges |= self.expect(i, &Ty::Int)? == Ty::Never;
                                    sized_item(*elem, dims)
                                }
                                Ty::EnumMap(key, elem) => {
                                    diverges |= self.expect(i, &key)? == Ty::Never;
                                    *elem
                                }
                                _ => {
                                    self.expect(i, &Ty::Int)?;
                                    return Err(invalid(name.span, "[]", &ty));
                                }
                            },
                            Place::Field(field) => self.assigned_field(&ty, field)?,
                        };
                    }
                    let resolved = self.inf.resolve(&ty);
                    // `v += w` on a type with a source operator trait (#215)
                    // assigns `v + w`: the right-hand side is elaborated to
                    // the whole new value and code generators store it.
                    if op != "="
                        && traits::user(&resolved)
                        && !path.iter().all(|p| matches!(p, Place::Field(_)))
                    {
                        return Err(Diagnostic::new(
                            "SHK-T001",
                            name.span,
                            format!(
                                "a compound assignment through an operator trait reads its target once; write the element out (`{0} = {0} {1} value`)",
                                written_place(name, path),
                                &op[..op.len() - 1]
                            ),
                        ));
                    }
                    if op != "="
                        && traits::user(&resolved)
                        && path.iter().all(|p| matches!(p, Place::Field(_)))
                    {
                        let rhs = self.expr(value)?;
                        let mut target = Expr {
                            span: name.span,
                            kind: ExprKind::Var(name.clone()),
                        };
                        for place in path {
                            let Place::Field(field) = place else {
                                unreachable!()
                            };
                            target = Expr {
                                span: Span {
                                    end: field.span.end,
                                    ..name.span
                                },
                                kind: ExprKind::Field(Box::new(target), field.clone()),
                            };
                        }
                        let operator = &op[..op.len() - 1];
                        let here = Some((traits::site(value), value.span));
                        let Some(result) =
                            self.trait_binary(operator, &target, value, &resolved, &rhs, here)?
                        else {
                            return Err(invalid(name.span, op, &ty));
                        };
                        self.inf.unify(&resolved, &result, value.span)?;
                        self.plain_assignments.push(name.span);
                        if diverges || rhs == Ty::Never {
                            Ty::Never
                        } else {
                            rhs
                        }
                    } else
                    // `xs += ys` and `xs *= k` combine element by element
                    // and must keep the target's type (ADR 0107).
                    if op != "=" && elementwise::container(&resolved) {
                        // Code generators read the target's type here.
                        self.types.push((name.span, resolved.clone()));
                        let operator = &op[..op.len() - 1];
                        if !matches!(operator, "+" | "-" | "*" | "/") {
                            return Err(invalid(name.span, op, &ty));
                        }
                        let rhs = self.shaped_operand(value, &resolved)?;
                        if rhs != Ty::Never {
                            let result = self.lift(operator, &resolved, &rhs, value.span)?;
                            self.inf.unify(&resolved, &result, value.span)?;
                        }
                        if diverges || rhs == Ty::Never {
                            Ty::Never
                        } else {
                            rhs
                        }
                    } else {
                        let actual = self.expect(value, &ty)?;
                        // `s += t` appends to a String, and quantities of one
                        // unit add and subtract in place (ADR 0115).
                        let compound = match (op.as_str(), &resolved) {
                            ("+=", Ty::String) => true,
                            ("+=" | "-=", Ty::Numeric(Numeric::Quantity(_))) => true,
                            _ => resolved.numeric(),
                        };
                        if op != "=" && !compound {
                            match exact_operator(&op[..1], &resolved, name.span) {
                                Some(result) => _ = result?,
                                None => return Err(invalid(name.span, op, &ty)),
                            }
                        }
                        // The variable holds a new value, even if the old one
                        // was moved (#255).
                        if whole
                            && let Some(decl) = self.definitions.get(&name.span)
                            && !self.pending.contains(decl)
                        {
                            let decl = *decl;
                            self.moved.remove(&decl);
                        }
                        if diverges { Ty::Never } else { actual }
                    }
                }
                Statement::Assert(e) => {
                    // An assert that calls a ghost fn is a specification
                    // (ADR 0074): effects are rejected as in contracts.
                    let ghost = self.ghost_assert(e)?;
                    let before = std::mem::replace(&mut self.asserting, true);
                    let contract = self.contract;
                    self.contract |= ghost;
                    let checked = self.expect(e, &Ty::Bool).map_err(|mut d| {
                        if ghost && d.code == "SHK-E001" {
                            d.message = format!(
                                "an assert that calls a ghost function is skipped at run time, so it cannot perform effects: {}",
                                d.message
                            );
                        }
                        d
                    });
                    self.asserting = before;
                    self.contract = contract;
                    checked?
                }
                Statement::Discard(e) => {
                    let before = self.performed.get();
                    let moved = (self.moved.len(), self.inf.copy_required.len());
                    let ty = self.flow_expr(e, item)?;
                    // Consuming an affine value (`close(handle)`) is the point
                    // of such a statement, like an effect.
                    if self.performed.get() == before
                        && (self.moved.len(), self.inf.copy_required.len()) <= moved
                        && !self.trailing.contains(&e.span)
                    {
                        self.discarded(e, &ty);
                    }
                    ty
                }
            };
            diverges |= ty == Ty::Never;
        }
        let result = if let Some(t) = tail {
            self.hint = hint;
            self.flow_expr(t, item)?
        } else {
            Ty::Unit
        };
        self.locals.truncate(base);
        Ok(if diverges { Ty::Never } else { result })
    }

    fn loop_spec(&mut self, spec: &LoopSpec) -> Fallible<()> {
        let before = std::mem::replace(&mut self.contract, true);
        for inv in &spec.invariants {
            self.expect(inv, &Ty::Bool)?;
        }
        if let Some(m) = &spec.decreases {
            let measure = std::mem::replace(&mut self.measure, true);
            self.expect(m, &Ty::Int)?;
            self.measure = measure;
        }
        self.contract = before;
        Ok(())
    }

    fn require(&self, effect: &str, span: Span) -> Fallible<()> {
        self.performs();
        if self.contract || !self.effects.labels.contains(effect) {
            let effect = display_name(effect);
            let fix = if self.contract {
                "; contracts cannot perform effects".to_owned()
            } else if !self.closures.is_empty() && !self.task_closure {
                // An async closure keeps Async in its clause (ADR 0199).
                let (keyword, other) = if self.effects.async_callback {
                    ("async fn", "Async, ")
                } else {
                    ("fn", "")
                };
                format!(
                    "; declare it on the closure: {keyword}(...) effects {{ {other}{effect} }} {{ ... }}"
                )
            } else if self.function.starts_with("@const#") || self.function.contains("@@const#") {
                format!(
                    "; associated constant {} cannot perform effects",
                    display_name(self.function)
                )
            } else if let Some((owner, field)) = self.function.split_once("@default$") {
                format!(
                    "; default value for field '{field}' of {} cannot perform effects",
                    display_name(owner)
                )
            } else {
                let name = display_name(self.function);
                let name = name.rsplit("::").next().unwrap_or(&name).to_owned();
                format!("; add effects {{ {effect} }} to the signature of fn {name}")
            };
            return Err(Diagnostic::new(
                "SHK-E001",
                span,
                format!("call requires the {effect} effect{fix}"),
            ));
        }
        Ok(())
    }

    // Classify the task through any number of handlers. This runs before
    // scoped_task checks arity, so malformed wrappers must stay diagnostic.
    pub(crate) fn task_target(mut expr: &Expr) -> &Expr {
        loop {
            let args = match &expr.kind {
                ExprKind::Method(base, name, args) if handler_shape(base, name) => args,
                ExprKind::Call(name, args)
                    if effects::substitutions(&name.text).is_some()
                        || matches!(name.text.as_str(), "Console.capture" | "Console.handle") =>
                {
                    args
                }
                _ => return expr,
            };
            let Some(inner) = args.first() else {
                return expr;
            };
            expr = inner;
        }
    }

    // Only join/select hand prepared arguments to worker threads. A direct
    // await, timeout or permit alone runs in the calling VM.
    fn worker(&mut self, expr: &Expr, handlers: &[&str]) -> Fallible<Ty> {
        let target = Self::task_target(expr);
        let guarded = matches!(&target.kind, ExprKind::Call(op, _) if matches!(op.text.as_str(), "Mutex.with" | "Semaphore.with"));
        let result = self.scoped_task(expr, guarded, handlers)?;
        // scoped_task checks handler captures and the gate. Inspect the
        // arguments of the actual job, including handlers inside a gate.
        let job = match &target.kind {
            ExprKind::Call(_, args)
                if guarded
                    && matches!(
                        self.inf.resolve(self.expr_type(args[0].span)),
                        Ty::Shared("Mutex", _)
                    ) =>
            {
                self.transfer_handler(&args[1])?;
                self.transfers.push((expr.span, result.clone(), false));
                return Ok(result);
            }
            ExprKind::Call(_, args) if guarded => Self::task_target(&args[1]),
            _ => target,
        };
        // An async method (ADR 0200) receives its receiver like an argument.
        let args: Vec<&Expr> = match &job.kind {
            ExprKind::Call(_, args) => args.iter().collect(),
            ExprKind::Method(base, _, args) => std::iter::once(&**base).chain(args).collect(),
            _ => unreachable!("checked task"),
        };
        for arg in args {
            // Named async callbacks have no captures. Ordinary function
            // values may close over non-transferable resources.
            let arg_ty = self.expr_type(arg.span);
            if matches!(arg_ty, Ty::Function(_,_,row) if row.async_callback)
                && let ExprKind::Var(n) = &arg.kind
                && self.globals.functions.get(&n.text).is_some_and(|sig| {
                    self.definitions.get(&n.span) == Some(&sig.function.name.span)
                })
            {
                continue;
            }
            self.transfers.push((arg.span, arg_ty.clone(), true));
        }
        self.transfers.push((expr.span, result.clone(), false));
        Ok(result)
    }

    fn task(&mut self, expr: &Expr, group: bool) -> Fallible<Ty> {
        self.scoped_task(expr, group, &[])
    }

    fn scoped_task(&mut self, expr: &Expr, group: bool, handlers: &[&str]) -> Fallible<Ty> {
        use Ty::{Int, String as Str};
        let expected = || Diagnostic::new("SHK-E002", expr.span, "expected a direct async call");
        if let ExprKind::Method(base, method, args) = &expr.kind {
            if !handler_shape(base, method) {
                // A call of an async method (ADR 0200): resolved like any
                // method call, whose signature then consumes the request.
                let request = handlers.iter().map(|h| (*h).to_owned()).collect();
                let outer = std::mem::replace(&mut self.async_method_called, false);
                self.async_method = Some(request);
                let result = self.expr(expr);
                self.async_method = None;
                let called = std::mem::replace(&mut self.async_method_called, outer);
                let result = result?;
                if !called {
                    return Err(expected());
                }
                return Ok(result);
            }
            let ty = self.expr(base)?;
            let Some(op) = self.handler_operation(base, method) else {
                return Err(expected());
            };
            arity(method, 2, args.len())?;
            let mut nested = handlers.to_vec();
            nested.push(&op.text);
            let result = self.scoped_task(&args[0], group, &nested)?;
            self.task_operation_handler(op, ty, &args[1], handlers)?;
            return Ok(result);
        }
        let ExprKind::Call(n, args) = &expr.kind else {
            return Err(expected());
        };
        if let Some((ty, _)) = self.lookup(n)? {
            if n.type_args.is_empty()
                && matches!(&ty, Ty::Function(_, _, row) if row.async_callback)
            {
                return self.apply_callback_task(n, ty, args, handlers);
            }
            return Err(expected());
        }
        let fallible = |ty| Ty::Result(Box::new(ty), Box::new(Str));
        // Native programs link file access only when they use it (ADR 0183).
        if n.text.starts_with("Fs.")
            && effects::substitutions(&n.text).is_none()
            && !self.globals.functions.contains_key(&n.text)
        {
            self.runtime.insert("files");
        }
        if let Some(sig) = self.globals.functions.get(&n.text) {
            if !sig.function.asynchronous {
                return Err(expected());
            }
            self.definitions.insert(n.span, sig.function.name.span);
            if traits::has_witness(sig.function) {
                return self.witnessed_task_call(
                    n,
                    sig,
                    args,
                    handlers,
                    Some((traits::site(expr), expr.span)),
                );
            }
            let ty = self.instantiate_call(n, sig)?;
            return self.apply_task(n, ty, args, handlers);
        }
        if n.text == "Cli.parse" {
            self.require("Console", n.span)?;
            arity(n, 0, args.len())?;
            let ty = match n.type_args.as_slice() {
                [] => self.inf.fresh(),
                [ty] => self.globals.argument(ty, false, self.scope)?,
                _ => {
                    return Err(Diagnostic::new(
                        "SHK-T002",
                        n.span,
                        "Cli.parse expects one result type",
                    ));
                }
            };
            self.cli_requests.push((n.span, ty.clone()));
            return Ok(fallible(ty));
        }
        if n.text.starts_with("Channel.") || n.text.starts_with("Atomic.") || n.text == "Mutex.new"
        {
            return self.shared_task(n, args);
        }
        if !n.type_args.is_empty() {
            return Err(Diagnostic::new(
                "SHK-T002",
                n.span,
                "host tasks have no explicit type parameters",
            ));
        }
        if matches!(n.text.as_str(), "Console.capture" | "Console.handle") {
            let expected_arity = if n.text == "Console.capture" { 1 } else { 2 };
            arity(n, expected_arity, args.len())?;
            let mut nested = handlers.to_vec();
            nested.push("Console");
            let result = self.scoped_task(&args[0], group, &nested)?;
            if n.text == "Console.handle" {
                let row = EffectRow {
                    async_callback: false,
                    labels: Effects::new(),
                    tail: Some("e".into()),
                };
                let callback = Ty::Function(vec![Str], Box::new(Ty::Unit), row.clone());
                let signature = Ty::Function(vec![callback], Box::new(Ty::Unit), row);
                self.apply_task(n, signature, &args[1..2], handlers)?;
                self.transfer_handler(&args[1])?;
            }
            return Ok(if n.text == "Console.capture" {
                Ty::Named(TUPLE.into(), vec![result, Str])
            } else {
                result
            });
        }
        if let Some(operations) = effects::substitutions(&n.text) {
            arity(n, 1 + operations.len(), args.len())?;
            let mut nested = handlers.to_vec();
            nested.push(&n.text);
            let result = self.scoped_task(&args[0], group, &nested)?;
            for (operation, arg) in operations.iter().zip(&args[1..]) {
                self.check_substitution(operation, arg)?;
            }
            return Ok(result);
        }
        let ints = || Ty::Array(Box::new(Int));
        let headers = || Ty::Array(Box::new(Ty::Named(TUPLE.into(), vec![Str, Str])));
        let response = || Ty::Named(TUPLE.into(), vec![Int, headers(), ints()]);
        let (effect, params, result) = match n.text.as_str() {
            "Task.all" if group => {
                arity(n, 3, args.len())?;
                if let ExprKind::Closure(c) = &args[2].kind
                    && !c.effects.async_callback
                {
                    // A closure literal whose body names the task for one
                    // item (ADR 0170). Its task performs in this row.
                    let item = self.inf.fresh();
                    self.expect(&args[0], &Ty::Array(Box::new(item.clone())))?;
                    self.expect(&args[1], &Int)?;
                    let result = self.worker_closure(&args[2], c, &item, handlers)?;
                    self.transfers.push((args[0].span, item, true));
                    self.transfers.push((args[2].span, result.clone(), false));
                    self.inf.copy_required.push((
                        result.clone(),
                        n.span,
                        "Task.all collects reusable results",
                    ));
                    return Ok(Ty::Array(Box::new(result)));
                }
                // An async closure (ADR 0199) is a worker like a named one.
                let slot = Ty::Function(
                    vec![self.inf.fresh()],
                    Box::new(self.inf.fresh()),
                    EffectRow {
                        async_callback: true,
                        ..EffectRow::default()
                    },
                );
                let worker = self.async_argument(&args[2], &slot).map_err(|e| {
                    if e.code == "SHK-E002" && e.span == args[2].span {
                        Diagnostic::new("SHK-E002", e.span, effects::TASK_ALL_WORKER)
                    } else {
                        e
                    }
                })?;
                let Ty::Function(params, result, row) = worker else {
                    unreachable!()
                };
                let [item] = params.as_slice() else {
                    return Err(Diagnostic::new(
                        "SHK-T002",
                        args[2].span,
                        "Task.all expects a unary async worker",
                    ));
                };
                // The worker receives each input exactly once. Reuse the callback
                // check for effect rows, handlers and generic instantiation.
                let call = Ty::Function(vec![Ty::Array(Box::new(item.clone())), Int], result, row);
                let result = self.apply_callback_task(n, call, &args[..2], handlers)?;
                self.transfers.push((args[0].span, item.clone(), true));
                self.transfers.push((args[2].span, result.clone(), false));
                self.inf.copy_required.push((
                    result.clone(),
                    n.span,
                    "Task.all collects reusable results",
                ));
                return Ok(Ty::Array(Box::new(result)));
            }
            "Task.join" | "Task.select" | "Task.zip" if group => {
                if !(2..=MAX_TASKS).contains(&args.len()) {
                    return Err(Diagnostic::new(
                        "SHK-T002",
                        n.span,
                        format!("{} expects 2 to {MAX_TASKS} tasks", n.text),
                    ));
                }
                if n.text == "Task.zip" {
                    // One result per task, each of its own type (ADR 0166).
                    let mut items = Vec::with_capacity(args.len());
                    for arg in args {
                        let t = self.worker(arg, handlers)?;
                        self.inf.copy_required.push((
                            t.clone(),
                            n.span,
                            "Task.zip collects reusable results",
                        ));
                        items.push(t);
                    }
                    return Ok(Ty::Named(TUPLE.into(), items));
                }
                let mut t = self.worker(&args[0], handlers)?;
                for arg in &args[1..] {
                    let next = self.worker(arg, handlers)?;
                    t = self.join(t, next, arg.span)?;
                }
                return Ok(if n.text == "Task.select" {
                    Ty::Named(TUPLE.into(), vec![Int, t])
                } else {
                    self.inf.copy_required.push((
                        t.clone(),
                        n.span,
                        "Task.join collects reusable results",
                    ));
                    Ty::Array(Box::new(t))
                });
            }
            "Mutex.with" | "Semaphore.with" if group => {
                return self.guarded_task(n, args, handlers);
            }
            "Http.worker_limit" => ("Network", vec![Ty::Resource("HttpServer")], Int),
            "Http.while_open" if group && handlers.is_empty() => {
                arity(n, 2, args.len())?;
                self.require("Network", n.span)?;
                self.expect(&args[0], &Ty::Resource("HttpServer"))?;
                return Ok(fallible(self.task(&args[1], false)?));
            }
            "Task.timeout" if group && handlers.is_empty() => {
                arity(n, 2, args.len())?;
                self.expect(&args[0], &Int)?;
                let join = matches!(&Self::task_target(&args[1]).kind, ExprKind::Call(name, _) if matches!(name.text.as_str(),"Task.join" | "Task.select" | "Task.zip" | "Task.all" | "Mutex.with" | "Semaphore.with"));
                return Ok(fallible(self.task(&args[1], join)?));
            }
            "Sql.query_params" | "Sql.transaction_params" => {
                let data = self.inf.fresh();
                let input = self.inf.fresh();
                self.sql_inputs
                    .insert(n.span, (input.clone(), n.text == "Sql.transaction_params"));
                self.codecs.push((n.span, data.clone(), false));
                ("Database", vec![Str, input], data)
            }
            "Db.query" | "Db.query_in" | "Db.execute" | "Db.execute_in" => {
                let input = self.inf.fresh();
                self.db_inputs.push((n.span, input.clone()));
                let target = if n.text.ends_with("_in") {
                    Ty::Resource("DbTransaction")
                } else {
                    Str
                };
                let output = if n.text.starts_with("Db.query") {
                    let data = self.inf.fresh();
                    self.codecs.push((n.span, data.clone(), false));
                    self.db_tables.insert(n.span);
                    data
                } else {
                    Int
                };
                ("Database", vec![target, Str, input], output)
            }
            "Db.begin" => ("Database", vec![Str], Ty::Resource("DbTransaction")),
            "Db.commit" | "Db.rollback" => {
                ("Database", vec![Ty::Resource("DbTransaction")], Ty::Unit)
            }
            "Rpc.call_json" => {
                let input = self.inf.fresh();
                let data = self.inf.fresh();
                // Keep input and response schemas together at the call site.
                let pair = Ty::Named(TUPLE.into(), vec![input.clone(), data.clone()]);
                self.codecs.push((n.span, pair, false));
                ("Network", vec![Str, Str, input], data)
            }
            "Ai.generate" | "Ai.chat" | "Ai.tool" | "Rpc.call" | "Sql.query"
            | "Sql.transaction" => {
                let data = self.inf.fresh();
                let table = matches!(n.text.as_str(), "Sql.query" | "Sql.transaction");
                self.codecs.push((n.span, data.clone(), table));
                match n.text.as_str() {
                    "Ai.generate" | "Ai.chat" | "Ai.tool" => {
                        self.require("LLM", n.span)?;
                        if n.text == "Ai.chat" {
                            let messages =
                                Ty::Array(Box::new(Ty::Named(TUPLE.into(), vec![Str, Str])));
                            (
                                "Network",
                                vec![
                                    Str,
                                    messages,
                                    Str,
                                    Ty::Array(Box::new(ints())),
                                    Ty::F64,
                                    Int,
                                    Ty::Array(Box::new(Str)),
                                ],
                                data,
                            )
                        } else if n.text == "Ai.tool" {
                            self.tool_args.insert(n.span);
                            ("Network", vec![Str, Str], data)
                        } else {
                            ("Network", vec![Str], data)
                        }
                    }
                    "Rpc.call" => ("Network", vec![Str, Str, ints()], data),
                    "Sql.transaction" => ("Database", vec![Str, Ty::Array(Box::new(ints()))], data),
                    _ => ("Database", vec![Str, ints()], data),
                }
            }
            op @ ("Ai.generate_int" | "Ai.embed" | "Ai.embed_batch" | "Ai.rerank" | "Ai.stream"
            | "Ai.next" | "Ai.cancel") => {
                self.require("LLM", n.span)?;
                let stream = Ty::Resource("AiStream");
                let (args, result) = match op {
                    "Ai.embed" => (vec![Str], Ty::Array(Box::new(Ty::F64))),
                    "Ai.embed_batch" => (
                        vec![Ty::Array(Box::new(Str))],
                        Ty::Array(Box::new(Ty::Array(Box::new(Ty::F64)))),
                    ),
                    "Ai.rerank" => (
                        vec![Str, Ty::Array(Box::new(Str))],
                        Ty::Array(Box::new(Ty::Named(TUPLE.into(), vec![Int, Ty::F64]))),
                    ),
                    "Ai.stream" => (vec![Str], stream),
                    "Ai.next" => (vec![stream], Ty::Option(Box::new(Str))),
                    "Ai.cancel" => (vec![stream], Ty::Unit),
                    _ => (vec![Str], Int),
                };
                ("Network", args, result)
            }
            "Clock.now_millis" | "Clock.monotonic_nanos" => ("Clock", vec![], Int),
            "Task.sleep" => ("Clock", vec![Int], Ty::Unit),
            "Gc.heap" => ("Async", vec![], Ty::Resource("GcHeap")),
            "Gc.alloc" => (
                "Async",
                vec![Ty::Resource("GcHeap"), Str],
                Ty::Resource("GcRoot"),
            ),
            "Gc.get" => ("Async", vec![Ty::Resource("GcRoot")], Str),
            "Gc.id" => ("Async", vec![Ty::Resource("GcRoot")], Int),
            "Gc.link" | "Gc.unlink" => (
                "Async",
                vec![Ty::Resource("GcRoot"), Ty::Resource("GcRoot")],
                Ty::Bool,
            ),
            "Gc.child" => (
                "Async",
                vec![Ty::Resource("GcRoot"), Int],
                Ty::Option(Box::new(Ty::Resource("GcRoot"))),
            ),
            "Gc.weak" => (
                "Async",
                vec![Ty::Resource("GcRoot")],
                Ty::Resource("GcWeak"),
            ),
            "Gc.upgrade" => (
                "Async",
                vec![Ty::Resource("GcWeak")],
                Ty::Option(Box::new(Ty::Resource("GcRoot"))),
            ),
            "Gc.collect" => ("Async", vec![Ty::Resource("GcHeap")], Int),
            "Gc.stats" => (
                "Async",
                vec![Ty::Resource("GcHeap")],
                Ty::Named(TUPLE.into(), vec![Int; 4]),
            ),
            "Semaphore.new" => ("Async", vec![Int], Ty::Resource("Semaphore")),
            "Http.request" => (
                "Network",
                vec![Str, Str, Str, headers(), ints()],
                response(),
            ),
            "Https.request" | "Http3.request" => (
                "Network",
                vec![Str, Str, Str, Str, headers(), ints()],
                response(),
            ),
            "Http.connect" => ("Network", vec![Str], Ty::Resource("HttpClient")),
            "Https.connect" | "Http2.connect" => {
                ("Network", vec![Str, Str], Ty::Resource("HttpClient"))
            }
            "Http.protocol" => ("Network", vec![Ty::Resource("HttpClient")], Str),
            "Http.disconnect" => ("Network", vec![Ty::Resource("HttpClient")], Ty::Unit),
            "Http.send" => (
                "Network",
                vec![Ty::Resource("HttpClient"), Str, Str, headers(), ints()],
                response(),
            ),
            "Http.listen" | "Https.listen" => ("Network", vec![Str], Ty::Resource("HttpServer")),
            "Http.accept" => (
                "Network",
                vec![Ty::Resource("HttpServer")],
                Ty::Option(Box::new(Ty::Named(
                    TUPLE.into(),
                    vec![Ty::Resource("HttpExchange"), Str, Str, headers(), ints()],
                ))),
            ),
            "Http.respond" => (
                "Network",
                vec![Ty::Resource("HttpExchange"), Int, headers(), ints()],
                Ty::Unit,
            ),
            "Http.close" | "Http.shutdown" => {
                ("Network", vec![Ty::Resource("HttpServer")], Ty::Unit)
            }
            "Http.drain" => ("Network", vec![Ty::Resource("HttpServer"), Int], Ty::Bool),
            "Dns.resolve" => ("Network", vec![Str, Int], Ty::Array(Box::new(Str))),
            "Https.get" => ("Network", vec![Str, Str, Str], Str),
            "Smtp.send" => (
                "Network",
                vec![Str, Str, Str, Ty::Array(Box::new(Str)), Str],
                Str,
            ),
            "Http.serve_once" => (
                "Network",
                vec![Str, Ty::pure_fn(vec![Str, Str, Str], Box::new(Str))],
                Ty::Unit,
            ),
            "Serial.open" => ("Serial", vec![Str, Int, Int], Ty::Resource("SerialPort")),
            "Serial.open_with" => (
                "Serial",
                vec![Str, Int, Int, Str, Int, Int],
                Ty::Resource("SerialPort"),
            ),
            "Serial.read" => ("Serial", vec![Ty::Resource("SerialPort"), Int], ints()),
            "Serial.write" => ("Serial", vec![Ty::Resource("SerialPort"), ints()], Ty::Unit),
            "Serial.close" => ("Serial", vec![Ty::Resource("SerialPort")], Ty::Unit),
            "Tcp.connect" => ("Network", vec![Str], Ty::Resource("TcpStream")),
            "Tcp.connect_tls" => ("Network", vec![Str, Str], Ty::Resource("TcpStream")),
            "Tcp.read" => ("Network", vec![Ty::Resource("TcpStream"), Int], ints()),
            "Tcp.send" | "WebSocket.send" => {
                arity(n, 2, args.len())?;
                self.require("Network", n.span)?;
                let socket = if n.text == "Tcp.send" {
                    "TcpStream"
                } else {
                    "WebSocket"
                };
                self.expect(&args[0], &Ty::Resource(socket))?;
                let data = self.expr(&args[1])?;
                if self.inf.resolve(&data) != Str {
                    self.inf.unify(&ints(), &data, args[1].span)?;
                }
                return Ok(fallible(Ty::Unit));
            }
            "Io.write" | "Udp.send_to" => {
                let udp = n.text == "Udp.send_to";
                arity(n, if udp { 3 } else { 2 }, args.len())?;
                self.require(if udp { "Network" } else { "Async" }, n.span)?;
                let handle = if udp {
                    Ty::Resource("UdpSocket")
                } else {
                    self.stream_arg(n, "Writer")
                };
                self.expect(&args[0], &handle)?;
                if udp {
                    self.expect(&args[1], &Str)?;
                }
                self.text_or_bytes(&args[args.len() - 1])?;
                return Ok(fallible(Ty::Unit));
            }
            "Io.read" | "Io.read_until" => {
                let mut params = vec![self.stream_arg(n, "Reader"), Int];
                if n.text == "Io.read_until" {
                    params.push(Int);
                }
                ("Async", params, Ty::Option(Box::new(ints())))
            }
            "Io.read_line" => (
                "Async",
                vec![self.stream_arg(n, "Reader")],
                Ty::Option(Box::new(Str)),
            ),
            "Io.flush" => ("Async", vec![self.stream_arg(n, "Writer")], Ty::Unit),
            "Io.close" => ("Async", vec![self.stream_arg(n, "Stream")], Ty::Unit),
            "Io.stdin" => ("Console", vec![], Ty::Resource("Stdin")),
            "Io.stdout" => ("Console", vec![], Ty::Resource("Stdout")),
            "Io.stderr" => ("Console", vec![], Ty::Resource("Stderr")),
            "Io.buffer" => ("Async", vec![], Ty::Resource("ByteBuffer")),
            "Io.contents" => ("Async", vec![Ty::Resource("ByteBuffer")], ints()),
            "Udp.bind" => ("Network", vec![Str], Ty::Resource("UdpSocket")),
            "Udp.recv_from" => {
                let mut params = vec![Ty::Resource("UdpSocket")];
                if args.len() != 1 {
                    params.push(Int);
                }
                (
                    "Network",
                    params,
                    Ty::Named(TUPLE.into(), vec![Str, ints()]),
                )
            }
            "Udp.local_address" => ("Network", vec![Ty::Resource("UdpSocket")], Str),
            "Udp.close" => ("Network", vec![Ty::Resource("UdpSocket")], Ty::Unit),
            "Tcp.send_text" => ("Network", vec![Ty::Resource("TcpStream"), Str], Ty::Unit),
            "Tcp.chunks" => (
                "Network",
                vec![Ty::Resource("TcpStream"), Int],
                Ty::Resource("TcpChunks"),
            ),
            "Tcp.next" => (
                "Network",
                vec![Ty::Resource("TcpChunks")],
                Ty::Option(Box::new(ints())),
            ),
            "Tcp.recv" | "Tcp.recv_binary" | "Tcp.recv_text" => {
                let mut params = vec![Ty::Resource("TcpStream")];
                if args.len() != 1 {
                    params.push(Int);
                }
                let data = if n.text == "Tcp.recv_text" {
                    Str
                } else {
                    ints()
                };
                ("Network", params, Ty::Option(Box::new(data)))
            }
            "Tcp.write" | "Tcp.send_binary" => {
                ("Network", vec![Ty::Resource("TcpStream"), ints()], Ty::Unit)
            }
            "Tcp.close" => ("Network", vec![Ty::Resource("TcpStream")], Ty::Unit),
            "Http.get" => ("Network", vec![Str, Str], Str),
            "Tcp.exchange" => ("Network", vec![Str, Str], Str),
            "WebSocket.exchange" => ("Network", vec![Str, Str, Str], Str),
            "WebSocket.connect" | "WebSocket.accept" | "WebSocket.accept_tls" => {
                ("Network", vec![Str, Str], Ty::Resource("WebSocket"))
            }
            "WebSocket.connect_tls" => ("Network", vec![Str, Str, Str], Ty::Resource("WebSocket")),
            "WebSocket.send_text" => ("Network", vec![Ty::Resource("WebSocket"), Str], Ty::Unit),
            "WebSocket.send_binary" => {
                ("Network", vec![Ty::Resource("WebSocket"), ints()], Ty::Unit)
            }
            "WebSocket.messages" => (
                "Network",
                vec![Ty::Resource("WebSocket")],
                Ty::Resource("WebSocketMessages"),
            ),
            op @ ("WebSocket.recv"
            | "WebSocket.recv_text"
            | "WebSocket.recv_binary"
            | "WebSocket.next") => {
                let payload = match op {
                    "WebSocket.recv_text" => Str,
                    "WebSocket.recv_binary" => ints(),
                    _ => Ty::Named(TUPLE.into(), vec![Str, ints()]),
                };
                (
                    "Network",
                    vec![Ty::Resource(if op == "WebSocket.next" {
                        "WebSocketMessages"
                    } else {
                        "WebSocket"
                    })],
                    Ty::Option(Box::new(payload)),
                )
            }
            "WebSocket.close" => ("Network", vec![Ty::Resource("WebSocket")], Ty::Unit),
            "WebRtc.loopback" | "WebRtc.loopback_bytes" => {
                let frame = if n.text == "WebRtc.loopback" {
                    Str
                } else {
                    ints()
                };
                let batch = Ty::Array(Box::new(frame));
                ("Network", vec![Str, Str, batch.clone()], batch)
            }
            "Rpc.call_int" => ("Network", vec![Str, Str, ints()], Int),
            "EventStore.append" => (
                "Database",
                vec![Str, Int, Str],
                Ty::Named(TUPLE.into(), vec![Int, Int]),
            ),
            "EventStore.subscribe" | "EventStore.read" => {
                let params = if n.text == "EventStore.read" {
                    vec![Str, Int, Int]
                } else {
                    vec![Int, Int]
                };
                (
                    "Database",
                    params,
                    Ty::Array(Box::new(Ty::Named(TUPLE.into(), vec![Int, Str, Int, Str]))),
                )
            }
            "EventStore.load" => (
                "Database",
                vec![Str],
                Ty::Option(Box::new(Ty::Named(TUPLE.into(), vec![Int, Str]))),
            ),
            "EventStore.save" => ("Database", vec![Str, Int, Str], Ty::Unit),
            "EventStore.put" => ("Database", vec![Str, Str, Str], Ty::Unit),
            "EventStore.get" => ("Database", vec![Str, Str], Ty::Option(Box::new(Str))),
            "EventStore.keys" => ("Database", vec![Str, Str, Int], Ty::Array(Box::new(Str))),
            "EventStore.remove" => ("Database", vec![Str, Str], Ty::Bool),
            "Sql.query_int" => ("Database", vec![Str, ints()], Int),
            "Fs.read_bytes" => ("FileSystem", vec![Str], ints()),
            "Fs.write_bytes" | "Fs.replace_bytes" => ("FileSystem", vec![Str, ints()], Ty::Unit),
            "Fs.remove" => ("FileSystem", vec![Str], Ty::Unit),
            "Fs.rename" | "Fs.append_text" => ("FileSystem", vec![Str, Str], Ty::Unit),
            "Fs.exists" => ("FileSystem", vec![Str], Ty::Bool),
            "Fs.metadata" => (
                "FileSystem",
                vec![Str],
                Ty::Named(FILE_METADATA.into(), vec![]),
            ),
            "Fs.read_text" => ("FileSystem", vec![Str], Str),
            "Fs.open_reader" => ("FileSystem", vec![Str], Ty::Resource("FileReader")),
            "Fs.create_writer" | "Fs.append_writer" => {
                ("FileSystem", vec![Str], Ty::Resource("FileWriter"))
            }
            "Fs.lines" => (
                "FileSystem",
                if args.len() == 1 {
                    vec![Str]
                } else {
                    vec![Str, Str]
                },
                Ty::Resource("FileLines"),
            ),
            "Fs.next" => (
                "FileSystem",
                vec![Ty::Resource("FileLines")],
                Ty::Option(Box::new(Str)),
            ),
            "Fs.close" => ("FileSystem", vec![Ty::Resource("FileLines")], Ty::Unit),
            "Fs.csv" => (
                "FileSystem",
                vec![Str, Ty::Char, Ty::Char],
                Ty::Resource("CsvRecords"),
            ),
            "Fs.next_record" => (
                "FileSystem",
                vec![Ty::Resource("CsvRecords")],
                Ty::Option(Box::new(Ty::Array(Box::new(Ty::Option(Box::new(Str)))))),
            ),
            "Fs.close_records" => ("FileSystem", vec![Ty::Resource("CsvRecords")], Ty::Unit),
            "Fs.write_text" | "Fs.replace_text" => ("FileSystem", vec![Str, Str], Ty::Unit),
            "Fs.list" => ("FileSystem", vec![Str], Ty::Array(Box::new(Str))),
            "Fs.create_dir" => ("FileSystem", vec![Str], Ty::Unit),
            // ADR 0081: temporary entries inside files.temp, and the host facts.
            "Fs.create_temp_dir" => ("FileSystem", vec![Str], Str),
            "Fs.create_temp_file" => ("FileSystem", vec![Str, Str], Str),
            "Fs.remove_temp" => ("FileSystem", vec![Str], Ty::Unit),
            "Sys.platform" => ("Environment", vec![], Ty::Named(PLATFORM.into(), vec![])),
            "Sys.hostname" | "Sys.cwd" | "Sys.temp_dir" => ("Environment", vec![], Str),
            "Sys.pid" => ("Environment", vec![], Int),
            "Sys.home_dir" => ("Environment", vec![], Ty::Option(Box::new(Str))),
            "Signal.listen" => ("Process", vec![], Ty::Unit),
            "Signal.next" => ("Process", vec![], Str),
            "Env.get" => ("Environment", vec![Str], Ty::Option(Box::new(Str))),
            "Env.list" => (
                "Environment",
                vec![],
                Ty::Array(Box::new(Ty::Named(
                    shiki_syntax::TUPLE.into(),
                    vec![Str, Str],
                ))),
            ),
            "Random.bytes" => ("Random", vec![Int], ints()),
            "Uuid.v4" => ("Random", vec![], Str),
            "Cli.args" => ("Console", vec![], Ty::Array(Box::new(Str))),
            "Cli.read_line" => ("Console", vec![], Ty::Option(Box::new(Str))),
            "Cli.is_terminal" => ("Console", vec![Str], Ty::Bool),
            "Cli.color" => ("Console", vec![Str, Str], Str),
            "Cli.progress" => ("Console", vec![Int, Int, Str], Ty::Unit),
            "Cli.exit" => {
                self.require("Console", n.span)?;
                arity(n, 1, args.len())?;
                self.expect(&args[0], &Int)?;
                return Ok(Ty::Unit);
            }
            "Cli.read_frame" | "Cli.stdin" => ("Console", vec![], Str),
            "Cli.stderr" => ("Console", vec![Str], Ty::Unit),
            "Process.spawn" => (
                "Process",
                vec![Str, Ty::Array(Box::new(Str)), Str, headers(), Str],
                Ty::Named(PROCESS_OUTPUT.into(), vec![]),
            ),
            "Process.run" => ("Process", vec![Str, Ty::Array(Box::new(Str))], Str),
            "Wit.call" | "Wit.call_unit" => {
                if !(2..=66).contains(&args.len()) {
                    return Err(Diagnostic::new(
                        "SHK-T002",
                        n.span,
                        "expected WIT world, function and up to 64 arguments",
                    ));
                }
                let mut params = vec![Str, Str];
                let mut fields = (2..args.len())
                    .map(|_| self.inf.fresh())
                    .collect::<Vec<_>>();
                params.extend(fields.iter().cloned());
                let result = if n.text == "Wit.call_unit" {
                    Ty::Unit
                } else {
                    let result = self.inf.fresh();
                    fields.push(result.clone());
                    result
                };
                self.wit_calls.insert(n.span);
                self.codecs
                    .push((n.span, Ty::Named(TUPLE.into(), fields), false));
                ("Unsafe", params, result)
            }
            "C.abs" | "Wit.apply" => ("Unsafe", vec![Int], Int),
            // A misspelled host operation is an unknown name, not a
            // misplaced synchronous call.
            _ => {
                return Err(match n.text.split_once('.') {
                    Some((owner, member))
                        if !crate::prelude::namespace_members(owner).contains(&member)
                            && !crate::prelude::namespace_members(owner).is_empty()
                            && crate::standard::signature(&n.text).is_none() =>
                    {
                        self.suggest_name(unknown(n), n)
                    }
                    _ => expected(),
                });
            }
        };
        self.performs();
        if !handlers.iter().any(|name| {
            effects::substitutions(name)
                .is_some_and(|operations| effects::handles(operations, &n.text))
        }) {
            self.require(effect, n.span)?;
            // Native and WASI programs draw OS entropy only when an
            // operation can reach the host (ADR 0188).
            if matches!(n.text.as_str(), "Random.bytes" | "Uuid.v4") {
                self.runtime.insert("entropy");
            }
            // And read the policy's environment variables (ADR 0209).
            if matches!(n.text.as_str(), "Env.get" | "Env.list") {
                self.runtime.insert("environment");
            }
        }
        self.apply(n, Ty::pure_fn(params, Box::new(fallible(result))), args)
    }

    fn instantiate_call(&mut self, name: &Callee, sig: &Signature<'_>) -> Fallible<Ty> {
        let count = sig.function.generics.len();
        if !name.type_args.is_empty() && name.type_args.len() != count {
            return Err(type_argument_count(
                &display_name(&name.text),
                count,
                name.type_args.len(),
                name.span,
            ));
        }
        let explicit = name
            .type_args
            .iter()
            .zip(&sig.function.generics)
            .map(|(t, param)| {
                placeholder(&display_name(&name.text).replace('@', "."), t)?;
                self.globals.argument(t, param.constant, self.scope)
            })
            .collect::<Fallible<Vec<_>>>()?;
        let start = self.inf.obligations.len();
        let ty = sig.instantiate(&mut self.inf, name.span, &explicit);
        self.stream_obligations(start);
        Ok(ty)
    }

    fn call(&mut self, name: &Callee, args: &[Expr], hint: Option<&Ty>) -> Fallible<Ty> {
        let here = self.site.take();
        if name.name.text.starts_with('.') {
            return self.implicit_dot_call(name, args, hint, here);
        }
        let local = self.lookup(name)?;
        let enum_builtin = matches!(
            name.text.as_str(),
            "EnumSet.empty"
                | "EnumSet.all"
                | "EnumSet.single"
                | "EnumSet.from_array"
                | "EnumMap.from_fn"
                | "EnumMap.filled"
        );
        if local.is_none()
            && let Some(result) = self.static_call(name, args, here)?
        {
            return Ok(result);
        }
        if name.text == "Cell.new"
            && local.is_none()
            && !self.globals.functions.contains_key(&name.text)
        {
            return self.cell_new(name, args, hint, here);
        }
        if !name.type_args.is_empty()
            && (local.is_some()
                || (!self.globals.functions.contains_key(&name.text) && !enum_builtin))
        {
            let hint = Self::await_hint(&name.text).filter(|_| local.is_none());
            return Err(Diagnostic::new(
                "SHK-T002",
                name.span,
                format!(
                    "type arguments require a declared generic function{}",
                    hint.unwrap_or_default()
                ),
            ));
        }
        if let Some((ty, _)) = local {
            return self.apply(name, ty, args);
        }
        if let Some((span, ty)) = self.globals.operations.get(&name.text) {
            self.definitions.insert(name.span, *span);
            return self.apply(name, ty.clone(), args);
        }
        if matches!(name.text.as_str(), "Console.capture" | "Console.handle") {
            return self.console_handler(name, args);
        }
        if let Some((params, output)) = crate::standard::signature(&name.text) {
            // Its result is a type of std.serde (ADR 0221).
            if name.text == "Json.parse_value"
                && !self.globals.enums.contains_key(crate::standard::JSON_VALUE)
            {
                return Err(Diagnostic::new(
                    "SHK-N001",
                    name.span,
                    "Json.parse_value returns std.serde.Value; import std.serde and call serde.parse_json",
                ));
            }
            self.runtime
                .insert(crate::standard::runtime(&name.text).unwrap());
            let result = Ty::Result(Box::new(output), Box::new(Ty::String));
            return self.apply(name, Ty::pure_fn(params, Box::new(result)), args);
        }
        if name.text == "Csv.columns" {
            let cells = Ty::Array(Box::new(Ty::Option(Box::new(Ty::String))));
            let data = Ty::Array(Box::new(Ty::Named(TUPLE.into(), vec![Ty::String, cells])));
            self.codecs.push((name.span, data.clone(), false));
            let result = Ty::Result(Box::new(data), Box::new(Ty::String));
            return self.apply(
                name,
                Ty::pure_fn(vec![Ty::String, Ty::Char], Box::new(result)),
                args,
            );
        }
        if matches!(
            name.text.as_str(),
            "Csv.decode_options"
                | "Csv.encode_options"
                | "Csv.decode_record"
                | "Csv.records"
                | "Csv.record_at"
        ) {
            return self.csv_options(name, args);
        }
        let structured = crate::standard::is_format(&name.text);
        if structured
            || matches!(
                name.text.as_str(),
                "Json.encode"
                    | "Json.decode"
                    | "Json.encode_declared"
                    | "Json.encode_pretty"
                    | "Json.decode_lenient"
                    | "Csv.encode"
                    | "Csv.decode"
                    | "Csv.encode_sorted"
                    | "Csv.encode_with"
                    | "Csv.decode_with"
            )
        {
            if structured {
                self.runtime.insert("formats");
            }
            let dialect = matches!(name.text.as_str(), "Csv.encode_with" | "Csv.decode_with");
            arity(name, if dialect { 3 } else { 1 }, args.len())?;
            let data = self.inf.fresh();
            let encode = name.text.ends_with(".encode")
                || matches!(
                    name.text.as_str(),
                    "Csv.encode_with"
                        | "Csv.encode_sorted"
                        | "Json.encode_declared"
                        | "Json.encode_pretty"
                );
            if encode {
                self.encodes.insert(name.span);
            }
            let input = if encode { &data } else { &Ty::String };
            if self.expect(&args[0], input)? == Ty::Never {
                return Ok(Ty::Never);
            }
            for arg in &args[1..] {
                if self.expect(arg, &Ty::Char)? == Ty::Never {
                    return Ok(Ty::Never);
                }
            }
            self.codecs
                .push((name.span, data.clone(), name.text.starts_with("Csv.")));
            if !name.text.starts_with("Csv.")
                && let Some((site, span)) = here
                && self.globals.standard("Codec")
                && self.bounds.iter().any(|(_, b)| b.text == "Codec")
            {
                let mut values = self.elaborated_all(args);
                values.push(self.codec_witness(&name.name, &data));
                let call = Expr {
                    span,
                    kind: ExprKind::Call(name.clone(), values),
                };
                self.rewrites.insert(site, call);
            }
            let result = if encode { Ty::String } else { data };
            return Ok(Ty::Result(Box::new(result), Box::new(Ty::String)));
        }
        if name.text == "Char.from_int" {
            let sig = Ty::pure_fn(vec![Ty::Int], Box::new(Ty::Option(Box::new(Ty::Char))));
            return self.apply(name, sig, args);
        }
        // `Array.filled`, `Array.from_fn` and the other static builtins
        // (ADR 0115). The callback of `from_fn` runs before the call returns.
        let statics = crate::prelude::statics(|_| self.inf.fresh());
        if let Some((_, signature)) = statics.into_iter().find(|(n, _)| *n == name.text) {
            return self.apply_declared(name, effect_polymorphic(signature), args);
        }
        if name.text.starts_with("Soa.") && !self.globals.declares("Soa") {
            return self.soa_constructor(name, args, hint);
        }
        if name.text == "Deque.new" {
            arity(name, 0, args.len())?;
            return Ok(Ty::Deque(Box::new(self.inf.fresh())));
        }
        if name.text.starts_with("BinaryHeap.") {
            let element = self.inf.fresh();
            let heap = Ty::BinaryHeap(Box::new(element.clone()));
            if name.text.ends_with("_by_key") {
                let key = self.inf.fresh();
                self.heap_keys.push((name.span, key.clone()));
                let selector = Ty::pure_fn(vec![element], Box::new(key));
                return self.apply(name, Ty::pure_fn(vec![selector], Box::new(heap)), args);
            }
            arity(name, 0, args.len())?;
            self.heap_keys.push((name.span, element));
            return Ok(heap);
        }
        if matches!(
            name.text.as_str(),
            "Map.new" | "Set.new" | "SortedMap.new" | "SortedSet.new"
        ) {
            arity(name, 0, args.len())?;
            let key = self.inf.fresh();
            self.keys
                .push((name.span, key.clone(), name.text.starts_with("Sorted")));
            return Ok(if name.text.ends_with("Map.new") {
                Ty::Map(Box::new(key), Box::new(self.inf.fresh()))
            } else {
                Ty::Set(Box::new(key))
            });
        }
        // `Map.from([(k, v), ...])` and `Set.from([x, ...])`: the later of
        // two equal keys wins (ADR 0208).
        if matches!(
            name.text.as_str(),
            "Map.from" | "Set.from" | "SortedMap.from" | "SortedSet.from"
        ) {
            arity(name, 1, args.len())?;
            let key = self.inf.fresh();
            self.keys
                .push((name.span, key.clone(), name.text.starts_with("Sorted")));
            let (item, result) = if name.text.ends_with("Map.from") {
                let value = self.inf.fresh();
                (
                    Ty::Named(TUPLE.into(), vec![key.clone(), value.clone()]),
                    Ty::Map(Box::new(key), Box::new(value)),
                )
            } else {
                (key.clone(), Ty::Set(Box::new(key)))
            };
            if self.expect(&args[0], &Ty::Array(Box::new(item)))? == Ty::Never {
                return Ok(Ty::Never);
            }
            return Ok(result);
        }
        if matches!(
            name.text.as_str(),
            "EnumSet.empty" | "EnumSet.all" | "EnumSet.single" | "EnumSet.from_array"
        ) {
            let key = match name.type_args.as_slice() {
                [] => match hint {
                    Some(Ty::EnumSet(e)) => *e.clone(),
                    _ => self.inf.fresh(),
                },
                [e] => self.globals.ty(e, self.scope)?,
                _ => {
                    return Err(Diagnostic::new(
                        "SHK-T002",
                        name.span,
                        "EnumSet expects one enum type argument",
                    ));
                }
            };
            let result = Ty::EnumSet(Box::new(key.clone()));
            self.enum_sites.push((name.span, key.clone(), "EnumSet"));
            return match name.text.as_str() {
                "EnumSet.empty" | "EnumSet.all" => {
                    arity(name, 0, args.len())?;
                    Ok(result)
                }
                "EnumSet.single" => {
                    arity(name, 1, args.len())?;
                    if self.expect(&args[0], &key)? == Ty::Never {
                        return Ok(Ty::Never);
                    }
                    Ok(self.inf.resolve(&result))
                }
                "EnumSet.from_array" => {
                    arity(name, 1, args.len())?;
                    let arr = Ty::Array(Box::new(key));
                    if self.expect(&args[0], &arr)? == Ty::Never {
                        return Ok(Ty::Never);
                    }
                    Ok(self.inf.resolve(&result))
                }
                _ => unreachable!(),
            };
        }
        if matches!(name.text.as_str(), "EnumMap.from_fn" | "EnumMap.filled") {
            let (key, val) = match name.type_args.as_slice() {
                [] => match hint {
                    Some(Ty::EnumMap(e, v)) => (*e.clone(), *v.clone()),
                    _ => (self.inf.fresh(), self.inf.fresh()),
                },
                [e] => (
                    self.globals.ty(e, self.scope)?,
                    match hint {
                        Some(Ty::EnumMap(_, v)) => *v.clone(),
                        _ => self.inf.fresh(),
                    },
                ),
                [e, v] => (
                    self.globals.ty(e, self.scope)?,
                    self.globals.ty(v, self.scope)?,
                ),
                _ => {
                    return Err(Diagnostic::new(
                        "SHK-T002",
                        name.span,
                        "EnumMap expects at most two type arguments",
                    ));
                }
            };
            let result = Ty::EnumMap(Box::new(key.clone()), Box::new(val.clone()));
            self.enum_sites.push((name.span, key.clone(), "EnumMap"));
            return match name.text.as_str() {
                "EnumMap.from_fn" => {
                    arity(name, 1, args.len())?;
                    let callback = Ty::pure_fn(vec![key], Box::new(val));
                    if self.expect(&args[0], &callback)? == Ty::Never {
                        return Ok(Ty::Never);
                    }
                    Ok(self.inf.resolve(&result))
                }
                "EnumMap.filled" => {
                    arity(name, 1, args.len())?;
                    if self.expect(&args[0], &val)? == Ty::Never {
                        return Ok(Ty::Never);
                    }
                    Ok(self.inf.resolve(&result))
                }
                _ => unreachable!(),
            };
        }
        if self.globals.complex_constructor(&name.text) {
            arity(name, 2, args.len())?;
            let real = self.expr(&args[0])?;
            let imag = self.expr(&args[1])?;
            if real == Ty::Never || imag == Ty::Never {
                return Ok(Ty::Never);
            }
            if matches!((&real, &imag), (Ty::Numeric(_), Ty::Numeric(_))) && real != imag {
                return Err(Diagnostic::new(
                    "SHK-T010",
                    name.span,
                    "Complex components require identical dimensions",
                ));
            }
            let part = self.join(real, imag, name.span)?;
            return part.complex(name.span);
        }
        let sig = self.globals.functions.get(&name.text);
        // Additive builtins do not reserve names used by existing libraries.
        if sig.is_none() && name.text == "format" {
            if args.is_empty() {
                arity(name, 1, 0)?;
            }
            let mut diverges = self.expect(&args[0], &Ty::String)? == Ty::Never;
            let template = match &args[0].kind {
                ExprKind::Lit(Literal::String(text)) => crate::basics::parse_template(text),
                _ => None,
            };
            let mut classes = vec![];
            for (i, arg) in args[1..].iter().enumerate() {
                let ty = self.expr(arg)?;
                let ty = self.inf.resolve(&ty);
                classes.push(match ty {
                    Ty::Int | Ty::Fixed(_) => Some(crate::basics::FormatClass::Integer),
                    Ty::F64 | Ty::Narrow(_) => Some(crate::basics::FormatClass::Float),
                    Ty::Never => None,
                    _ => Some(crate::basics::FormatClass::Other),
                });
                if matches!(ty, Ty::Var(_)) {
                    return Err(Diagnostic::new(
                        "SHK-T003",
                        arg.span,
                        "cannot infer the type of this format argument; annotate it",
                    ));
                }
                // Every value println shows formats as println shows it
                // (ADR 0123): a Display implementation renders it, except
                // for a value that only `{:?}` fields show.
                let only_debug = template.as_ref().is_some_and(|pieces| {
                    pieces.iter().all(|p| match p {
                        crate::basics::Piece::Field(j, spec) => {
                            *j != i || spec.kind == crate::basics::FormatKind::Debug
                        }
                        crate::basics::Piece::Text(_) => true,
                    })
                });
                if !only_debug && self.globals.standard("Display") {
                    self.display_argument(arg, &ty, false);
                }
                diverges |= ty == Ty::Never;
            }
            if let ExprKind::Lit(Literal::String(template)) = &args[0].kind {
                check_template(template, args, &classes)?;
            }
            return Ok(if diverges { Ty::Never } else { Ty::String });
        }
        // Diverging builtins (ADR 0115) fit any expression position. A
        // declared function of the same name keeps the name.
        if sig.is_none() && matches!(name.text.as_str(), "panic" | "todo" | "unreachable") {
            let params = if name.text == "panic" {
                vec![Ty::String]
            } else {
                vec![]
            };
            self.apply(name, Ty::pure_fn(params, Box::new(Ty::Never)), args)?;
            return Ok(Ty::Never);
        }
        let print = matches!(name.text.as_str(), "print" | "println")
            || (name.text == "eprintln" && sig.is_none());
        if print {
            self.require("Console", name.span)?;
        }
        if sig.is_some_and(|sig| sig.function.asynchronous) {
            return Err(Diagnostic::new(
                "SHK-E002",
                name.span,
                "consume async calls directly with await or a scoped task operation",
            ));
        }
        if print {
            arity(name, 1, args.len())?;
            let ty = self.expr(&args[0])?;
            if self.globals.standard("Display") {
                self.display_argument(&args[0], &ty, false);
            }
            return Ok(if ty == Ty::Never { Ty::Never } else { Ty::Unit });
        }
        if let Some(sig) = sig
            && traits::has_witness(sig.function)
        {
            self.ghost_reference(name, sig.function, false)?;
            self.definitions.insert(name.span, sig.function.name.span);
            return self.witnessed_call(name, sig, args, hint, here);
        }
        let ty = if let Some(sig) = sig {
            self.ghost_reference(name, sig.function, false)?;
            self.definitions.insert(name.span, sig.function.name.span);
            self.instantiate_call(name, sig)?
        } else if name.text == "@dyn" {
            return Err(Diagnostic::new(
                "SHK-T001",
                name.span,
                "dyn trait object is a type, not a value",
            ));
        } else {
            let (result, params) = self
                .globals
                .constructor(name, &mut self.inf, args.len())
                .map_err(|d| {
                    if d.code == "SHK-N001"
                        && Self::is_async_host_op(&name.text)
                        && name.text.split_once('.').is_none_or(|(owner, _)| {
                            !self.globals.records.contains_key(owner)
                                && !self.globals.enums.contains_key(owner)
                        })
                    {
                        Diagnostic::new(
                            "SHK-E002",
                            name.span,
                            format!(
                                "{0} is an async host operation: call it as `await {0}(...)` inside an async fn that declares the Async effect",
                                name.text
                            ),
                        )
                    } else {
                        self.suggest_name(d, name)
                    }
                })?;
            self.record_layouts.constructor(name);
            // A record variant (ADR 0120) is built with its field names.
            if let [Ty::Named(record, _)] = params.as_slice()
                && record.rfind('@').is_some_and(|i| i > 0)
                && !matches!(
                    args,
                    [Expr { kind: ExprKind::Struct(n, _) | ExprKind::DefaultStruct(n, _) | ExprKind::Update(n, ..), .. }]
                        if n.text == *record
                )
            {
                let mut fields: Vec<_> = (self.globals.records.get(record).into_iter())
                    .flatten()
                    .map(|(field, _)| format!("{field}: ..."))
                    .collect();
                fields.sort();
                let variant = display_name(&name.text);
                return Err(Diagnostic::new(
                    "SHK-T002",
                    name.span,
                    format!(
                        "{variant} has named fields; write {variant} {{ {} }}",
                        fields.join(", ")
                    ),
                ));
            }
            self.globals.check_constructor(&result, name.span)?;
            Ty::pure_fn(params, Box::new(result))
        };
        if sig.is_some_and(|sig| sig.function.lemma) {
            return self.lemma_arguments(name, ty, args);
        }
        self.adopted(ty, hint, |c, ty| c.apply_declared(name, ty, args))
    }

    fn field_type(&self, owner: &Ty, field: &Name) -> Fallible<Ty> {
        // A field of a struct of arrays is its column (ADR 0109).
        if let Ty::Soa(row) = owner {
            return Ok(Ty::Array(Box::new(self.field_type(row, field)?)));
        }
        let Ty::Named(record, args) = owner else {
            return Err(invalid(field.span, ".", owner));
        };
        if record == TUPLE {
            return field
                .text
                .parse::<usize>()
                .ok()
                .and_then(|i| args.get(i))
                .cloned()
                .ok_or_else(|| {
                    Diagnostic::new(
                        "SHK-N001",
                        field.span,
                        format!(
                            "tuple {owner} has no element {}; its elements are .0 to .{}",
                            field.text,
                            args.len().saturating_sub(1)
                        ),
                    )
                });
        }
        let ty = self.globals.field(record, field).map_err(|d| {
            let mut accessible: Vec<&str> = self
                .globals
                .records
                .get(record)
                .into_iter()
                .flatten()
                .map(|(name, _)| name.as_str())
                .filter(|name| !self.globals.private_field(record, name, field.span))
                .collect();
            accessible.sort_unstable();
            let mut hint =
                shiki_syntax::suggest::did_you_mean(&field.text, accessible.iter().copied());
            let newtype = (self.globals.records.get(record))
                .is_some_and(|fields| fields.len() == 1 && fields.contains_key("@inner"));
            if d.code == "SHK-N001" && newtype {
                return Diagnostic {
                    message: format!(
                        "newtype {} has no field '{}'; read the wrapped value with .value()",
                        display_name(record),
                        field.text
                    ),
                    ..d
                };
            }
            if d.code == "SHK-N001" {
                if hint.is_empty() && !accessible.is_empty() {
                    let shown: Vec<&str> = accessible.iter().copied().take(10).collect();
                    let more = if accessible.len() > 10 { ", ..." } else { "" };
                    hint = format!("; available fields: {}{more}", shown.join(", "));
                }
                let kind = if self.globals.records.contains_key(record) {
                    "struct"
                } else {
                    "type"
                };
                Diagnostic {
                    message: format!(
                        "{kind} {} has no field '{}'{hint}",
                        display_name(record),
                        field.text
                    ),
                    ..d
                }
            } else {
                d
            }
        })?;
        Ok(self.globals.specialize(owner, ty))
    }

    /// The type of `field` when a statement writes it. `p.f = v` means
    /// `p = S { f: v, ..p }`, so it obeys the rules of that update: checked
    /// records only change through `try_from`, affine records and records
    /// with private fields only in their module. Tuples are rebuilt whole.
    fn assigned_field(&mut self, owner: &Ty, field: &Name) -> Fallible<Ty> {
        // Replacing a column writes that field of every row, so it obeys the
        // rules of a field assignment of the row (ADR 0109).
        if let Ty::Soa(row) = owner {
            if let Ty::Named(record, _) = row.as_ref()
                && self.globals.guarded(record)
            {
                return Err(Diagnostic::new(
                    "SHK-T012",
                    field.span,
                    format!(
                        "a column write skips the invariant of {}; assign whole rows validated by try_from",
                        display_name(record)
                    ),
                ));
            }
            return Ok(Ty::Array(Box::new(self.assigned_field(row, field)?)));
        }
        let Ty::Named(record, _) = owner else {
            return Err(invalid(field.span, ".", owner));
        };
        // `t.0 = v` replaces one element of a mutable tuple (#216).
        if record == TUPLE {
            return self.field_type(owner, field);
        }
        self.record_literal(record, field.span)?;
        let ty = self.field_type(owner, field)?;
        if let Some(hidden) = self.globals.records[record]
            .keys()
            .filter(|k| self.globals.private_field(record, k, field.span))
            .min()
        {
            return Err(Diagnostic::new(
                "SHK-N004",
                field.span,
                format!(
                    "only the module of {} can assign its fields, because '{hidden}' is private",
                    display_name(record)
                ),
            ));
        }
        self.field_reference(owner, field, &ty);
        Ok(ty)
    }

    /// `Soa.new()`, `Soa.with_capacity(n)`, `Soa.from_array(rows)` and
    /// `Soa.from_columns(S { f: column, .. })` (ADR 0109). The row type is
    /// checked to be a struct once inference resolves it.
    fn soa_constructor(&mut self, name: &Callee, args: &[Expr], hint: Option<&Ty>) -> Fallible<Ty> {
        let row = self.inf.fresh();
        if let Some(Ty::Soa(expected)) = hint.map(|t| self.inf.resolve(t)) {
            self.inf.try_unify(&expected, &row);
        }
        let soa = Ty::Soa(Box::new(row.clone()));
        match name.text.as_str() {
            "Soa.new" => {
                arity(name, 0, args.len())?;
                Ok(soa)
            }
            "Soa.with_capacity" => {
                self.apply(name, Ty::pure_fn(vec![Ty::Int], Box::new(soa)), args)
            }
            "Soa.from_array" => {
                let rows = Ty::Array(Box::new(row));
                self.apply(name, Ty::pure_fn(vec![rows], Box::new(soa)), args)
            }
            "Soa.from_columns" => {
                arity(name, 1, args.len())?;
                let arg = &args[0];
                let ExprKind::Struct(n, fields) = &arg.kind else {
                    return Err(Diagnostic::new(
                        "SHK-T001",
                        arg.span,
                        "Soa.from_columns expects a struct literal whose fields are columns, as in Soa.from_columns(P { x: xs, y: ys })",
                    ));
                };
                let Some(record) = self.globals.records.get(&n.text) else {
                    return Err(unknown(n));
                };
                // Columns skip the invariant of every row, as column writes do.
                if self.globals.guarded(&n.text) {
                    return Err(Diagnostic::new(
                        "SHK-T012",
                        n.span,
                        format!(
                            "columns cannot be checked by the invariant of {0}; use Soa.from_array with rows built by {0}.try_from",
                            display_name(&n.text)
                        ),
                    ));
                }
                self.record_literal(&n.text, n.span)?;
                let missing = record.keys().cloned().collect::<Vec<_>>();
                let owner = if n.type_args.is_empty() {
                    self.globals.instantiate(&n.text, &mut self.inf)
                } else {
                    self.globals.ty(
                        &Type::Named(n.name.clone(), n.type_args.clone()),
                        self.scope,
                    )?
                };
                self.inf.unify(&row, &owner, n.span)?;
                let mut seen = HashSet::new();
                let mut diverges = false;
                for (field, value) in fields {
                    unique(&mut seen, field)?;
                    let column = Ty::Array(Box::new(self.field_type(&owner, field)?));
                    self.field_reference(&owner, field, &column);
                    diverges |= self.expect(value, &column)? == Ty::Never;
                }
                if let Some(missing) = missing.iter().filter(|k| !seen.contains(*k)).min() {
                    return Err(Diagnostic::new(
                        "SHK-T002",
                        arg.span,
                        format!("missing column '{missing}'"),
                    ));
                }
                let soa = self.inf.resolve(&soa);
                self.types.push((arg.span, soa.clone()));
                Ok(if diverges { Ty::Never } else { soa })
            }
            _ => Err(unknown(name)),
        }
    }

    /// Literals, updates and field writes construct a value of `record`.
    /// A literal of `struct S[T: Ord]` requires `T: Ord` (ADR 0119).
    fn record_obligations(&mut self, record: &str, owner: &Ty, span: Span) {
        let Some(bounds) = self.globals.record_bounds.get(record) else {
            return;
        };
        let Ty::Named(_, args) = owner else {
            return;
        };
        for (i, bound) in bounds {
            if let Some(arg) = args.get(*i) {
                self.inf
                    .obligations
                    .push((arg.clone(), bound.clone(), span));
            }
        }
    }
    /// A field write: it would skip the invariant of a checked record.
    fn record_literal(&self, record: &str, site: Span) -> Fallible<()> {
        self.record_construction(record, site)?;
        if self.globals.guarded(record) {
            return Err(Diagnostic::new(
                "SHK-T012",
                site,
                format!(
                    "a field write skips the invariant of {0}; build a new value with a literal or `..` update, which checks it, or use {0}.try_from to validate the fields",
                    display_name(record)
                ),
            ));
        }
        Ok(())
    }

    /// A literal or `..` update. Wherever its fields are visible it may
    /// build a record with an invariant: the invariant is checked when the
    /// value is built (ADR 0166).
    fn record_construction(&self, record: &str, site: Span) -> Fallible<()> {
        if self.globals.affine.contains(record) && !self.globals.owns(record, site) {
            return Err(Diagnostic::new(
                "SHK-N004",
                site,
                "only the defining module can construct an affine record",
            ));
        }
        Ok(())
    }

    /// Resolve a field name to its declaration and type for editors. A
    /// field written by a statement has no enclosing expression of its own.
    fn field_reference(&mut self, owner: &Ty, field: &Name, ty: &Ty) {
        let owner = match owner {
            Ty::Soa(row) => row.as_ref(),
            _ => owner,
        };
        if let Ty::Named(record, _) = owner
            && let Some(decl) = self.globals.field_declaration(record, &field.text)
        {
            self.definitions.insert(field.span, decl);
            self.types.push((field.span, ty.clone()));
        }
    }

    fn handler_operation<'e>(&self, base: &'e Expr, name: &Name) -> Option<&'e Name> {
        if name.text == "handle"
            && let ExprKind::Var(op) = &base.kind
            && let Some((decl, _)) = self.globals.operations.get(&op.text)
            && self.definitions.get(&op.span) == Some(decl)
        {
            Some(op)
        } else {
            None
        }
    }

    /// `id[String]` without a call: the instance of a generic function as
    /// a value (ADR 0150). Kept out of `infer` to keep its frame small.
    #[inline(never)]
    fn generic_value(&mut self, expr: &Expr, base: &Expr, index: &Expr) -> Fallible<Option<Ty>> {
        use ExprKind::Var;
        if let Var(f) = &base.kind
            && !self.locals.iter().any(|(n, ..)| *n == f.text)
            && let Some(sig) = self.globals.functions.get(&f.text)
            && !sig.function.generics.is_empty()
            && (type_list(index).is_some()
                || written_type(index).is_some()
                || matches!(&index.kind, Var(t) if t.text == "_"))
        {
            let owner = display_name(&f.text);
            let Some(args) = written_types(index) else {
                return Err(not_written_types(&owner, index));
            };
            let count = sig.function.generics.len();
            if count != args.len() {
                return Err(type_argument_count(&owner, count, args.len(), index.span));
            }
            if traits::has_witness(sig.function) {
                if sig.function.asynchronous || sig.function.effects.tail.is_some() {
                    return Err(Diagnostic::new(
                        "SHK-E001",
                        f.span,
                        "async and effect-polymorphic functions require direct calls",
                    ));
                }
                self.ghost_reference(f, sig.function, true)?;
                self.definitions.insert(f.span, sig.function.name.span);
                let explicit = args
                    .iter()
                    .zip(sig.generics)
                    .map(|(t, param)| self.globals.argument(t, param.constant, self.scope))
                    .collect::<Fallible<Vec<_>>>()?;
                return Ok(Some(self.witnessed_value(
                    f,
                    traits::site(expr),
                    Some(explicit),
                )?));
            }
            let value = Expr {
                span: f.span,
                kind: Var(f.clone()),
            };
            let generic = self.expr(&value)?;
            let callee = Callee {
                name: f.clone(),
                type_args: args,
            };
            let instance = self.instantiate_call(&callee, sig)?;
            self.inf.unify(&instance, &generic, index.span)?;
            self.rewrites.insert(traits::site(expr), value);
            return Ok(Some(self.inf.resolve(&generic)));
        }
        Ok(None)
    }

    /// `b.map[String](f)` (ADR 0150), or `None` for any other call of an
    /// indexed value. Kept out of `infer` to keep its frame small.
    #[inline(never)]
    fn explicit_method(
        &mut self,
        expr: &Expr,
        f: &Expr,
        args: &[Expr],
        hint: Option<&Ty>,
    ) -> Fallible<Option<Ty>> {
        use ExprKind::{Field, Index, Method};
        let span = expr.span;
        if let Index(callee, index) = &f.kind
            && let Field(_, name) = &callee.kind
            && (type_list(index).is_some() && written_types(index).is_none()
                || matches!(&index.kind, ExprKind::Var(n) if n.text == "_"))
        {
            return Err(not_written_types(&format!("method '{}'", name.text), index));
        }
        if let Index(callee, index) = &f.kind
            && let Field(receiver, name) = &callee.kind
            && let Some(written) = written_types(index)
            && !self.locals.iter().any(|(n, ..)| {
                written
                    .iter()
                    .any(|arg| matches!(arg, Type::Named(t, _) if *n == t.text))
            })
            // `m.table[Red](x)` indexes an EnumMap by a variant.
            && (type_list(index).is_some() || self.globals.ty(&written[0], self.scope).is_ok())
        {
            self.method_type_args = Some(written);
            let site = traits::site(expr);
            self.site = Some((site, span));
            let result = self
                .method(receiver, name, args, hint)
                .map_err(|d| self.module_hint(d, expr))?;
            // A method whose signature took no type parameters from them.
            if let Some((_, written, receiver)) = self.builtin_type_args.take() {
                let receiver = self.inf.resolve(&receiver);
                return Err(Diagnostic::new(
                    "SHK-T002",
                    index.span,
                    format!(
                        "method '{}' on {receiver} takes no explicit type arguments ({} written); remove them and annotate the expected type instead",
                        name.text,
                        written.len()
                    ),
                ));
            }
            if !self.rewrites.contains_key(&site) {
                let replacement = Expr {
                    span,
                    kind: Method(
                        Box::new(self.elaborated(receiver)),
                        name.clone(),
                        self.elaborated_all(args),
                    ),
                };
                self.rewrites.insert(site, replacement);
            }
            Ok(Some(result))
        } else {
            Ok(None)
        }
    }

    /// The type parameters of a user method instantiated with the explicit
    /// argument of `b.map[String](f)` (ADR 0150): the method's own
    /// parameter takes it, the impl's are inferred from the receiver.
    fn method_type_arguments(
        &mut self,
        receiver: &Ty,
        name: &Name,
        written: &[Type],
        hint: Option<&Ty>,
    ) -> Fallible<Option<Vec<Ty>>> {
        let resolved = self.inf.resolve(receiver);
        let sig = match &resolved {
            Ty::Named(record, _) if record != TUPLE => {
                let methods = self.globals.methods.get(record);
                // A trait method may run under its qualified name (ADR 0160).
                let key = match methods.is_some_and(|m| m.contains_key(&name.text)) {
                    true => Some(name.text.clone()),
                    false => self.qualified_choice(&resolved, name, hint)?,
                };
                key.and_then(|k| {
                    methods
                        .and_then(|m| m.get(&k))
                        .or_else(|| self.globals.methods.get("*").and_then(|m| m.get(&k)))
                })
            }
            // A source trait's method on a built-in type (ADR 0174).
            other if !builtin_inherent(other, &name.text) => {
                match (
                    trait_owner(other),
                    self.qualified_choice(other, name, hint)?,
                ) {
                    (Some((owner, _)), Some(key)) => self
                        .globals
                        .methods
                        .get(&owner)
                        .and_then(|m| m.get(&key))
                        .or_else(|| self.globals.methods.get("*").and_then(|m| m.get(&key))),
                    _ => None,
                }
            }
            _ => None,
        };
        let Some(sig) = sig else {
            // A standard method takes them as its own type parameters when
            // its signature is made (ADR 0169).
            let explicit = written
                .iter()
                .map(|t| {
                    placeholder(&name.text, t)?;
                    self.globals.argument(t, false, self.scope)
                })
                .collect::<Fallible<Vec<_>>>()?;
            self.builtin_type_args = Some((name.span, explicit, resolved));
            return Ok(None);
        };
        let count = |own: usize| {
            Diagnostic::new(
                "SHK-T002",
                name.span,
                if own == 0 {
                    format!(
                        "method '{}' has no type parameters of its own; remove the type arguments",
                        name.text
                    )
                } else {
                    let plural = if own == 1 { "" } else { "s" };
                    format!(
                        "method '{}' takes {own} type argument{plural} of its own, found {}; write all of them, or none to infer them (the impl's come from the receiver)",
                        name.text,
                        written.len()
                    )
                },
            )
        };
        // An inherited default (ADR 0162) lists the trait method's own
        // parameters apart from the impl's.
        if !sig.own.is_empty() {
            if sig.own.len() != written.len() {
                return Err(count(sig.own.len()));
            }
            let mut all: Vec<Ty> = sig.generics.iter().map(|_| self.inf.fresh()).collect();
            for (own, arg) in sig.own.iter().zip(written) {
                placeholder(&name.text, arg)?;
                let declared = own.trim_end_matches('\'');
                let constant = sig
                    .function
                    .generics
                    .iter()
                    .any(|g| g.constant && g.text == declared);
                all.push(self.globals.argument(arg, constant, self.scope)?);
            }
            return Ok(Some(all));
        }
        let mut seen = vec![];
        if let Some(first) = sig.params.first() {
            first.substitute(&mut |leaf| {
                if let Ty::Param(n) | Ty::ConstParam(n) = leaf {
                    seen.push(n.clone());
                }
                None
            });
        }
        let own: Vec<&TypeParam> = sig
            .function
            .generics
            .iter()
            .filter(|g| !seen.contains(&g.text))
            .collect();
        if own.len() != written.len() {
            return Err(count(own.len()));
        }
        let mut explicit = HashMap::new();
        for (param, arg) in own.iter().zip(written) {
            placeholder(&name.text, arg)?;
            let ty = self.globals.argument(arg, param.constant, self.scope)?;
            explicit.insert(param.text.clone(), ty);
        }
        Ok(Some(
            sig.function
                .generics
                .iter()
                .map(|g| {
                    explicit
                        .get(&g.text)
                        .cloned()
                        .unwrap_or_else(|| self.inf.fresh())
                })
                .collect(),
        ))
    }

    fn method(
        &mut self,
        base: &Expr,
        name: &Name,
        args: &[Expr],
        hint: Option<&Ty>,
    ) -> Fallible<Ty> {
        use Ty::{Array, Int};
        // A collection built by a chain of builders on a fresh value
        // (`Map.new().insert(1, Circle {..}).insert(2, Rect {..})`) takes
        // the expected type from its start, so every element can enter a
        // trait object (ADR 0080). An existing container keeps its own type:
        // there is no covariance.
        let builder = hint.filter(|expected| {
            builds(expected, &name.text)
                && matches!(
                    base.kind,
                    ExprKind::Call(..) | ExprKind::Method(..) | ExprKind::Array(_)
                )
        });
        if let Some(expected) = builder {
            self.hint = Some(expected.clone());
        }
        let explicit = self.method_type_args.take();
        let here = self.site.take();
        // Only the signature of this very method may answer a task request.
        let task = self.async_method.take();
        if explicit.is_none()
            && let Some(result) = self.trait_static(base, name, args, hint, here)?
        {
            return Ok(result);
        }
        let (ty, explicit) = if let ExprKind::Try(inner) = &base.kind {
            self.method_type_args = explicit;
            match self.optional_method(base, inner, name, args, here)? {
                Ok(result) => return Ok(result),
                Err(unwrapped) => (unwrapped, self.method_type_args.take()),
            }
        } else {
            (self.expr(base)?, explicit)
        };
        // `let m: Map[U8, String] = Map.new().insert(1, "a")`: the fresh
        // receiver takes the expected type before the arguments are
        // checked, so their literals are read at its widths.
        if let Some(expected) = builder {
            // A mismatch is reported where the result meets the expected type.
            self.inf.try_unify(expected, &ty);
        }
        let explicit = match explicit {
            Some(written) => self.method_type_arguments(&ty, name, &written, hint)?,
            None => None,
        };
        if let Some(op) = self.handler_operation(base, name) {
            return self.operation_handler(op, ty, args);
        }
        // `x[lo..<hi]` is a call of `slice` whose expression starts at the
        // bracket, after the receiver; an explicit `x.slice(lo, hi)` starts
        // at the receiver. Range indexing is built in for Array and String
        // only: a user type's `slice` method is not used by it (ADR 0140).
        if name.text == "slice" && here.is_some_and(|(_, span)| span.start >= base.span.end) {
            let resolved = self.inf.resolve(&ty);
            if !matches!(
                resolved,
                Ty::Array(_)
                    | Ty::Sized(..)
                    | Ty::String
                    | Ty::Slice(_)
                    | Ty::StrView
                    | Ty::Var(_)
                    | Ty::Never
            ) {
                return Err(Diagnostic::new(
                    "SHK-T001",
                    name.span,
                    format!(
                        "cannot slice {resolved} with a range; `x[lo..<hi]` works on Array, String, Slice and StrView only"
                    ),
                ));
            }
        }
        if let Ty::Shared("Cell", payload) = self.inf.resolve(&ty)
            && name.text != "to_string"
        {
            return self.cell_method(base, *payload, name, args, here);
        }
        let ty = match self.trait_method(base, &ty, name, args, hint, here)? {
            traits::Resolved::Done(result) => return Ok(result),
            traits::Resolved::Receiver(receiver) => receiver,
            traits::Resolved::No => ty,
        };
        // `collect()` into `Result[Array[T], E]` or `Option[Array[T]]`
        // (#215) stops at the first `Err` or `None`.
        if name.text == "collect"
            && args.is_empty()
            && let Ty::Iterator(item) = self.inf.resolve(&ty)
            && let Some(expected) = self
                .collect_targets
                .remove(&name.span)
                .or_else(|| hint.map(|h| self.inf.resolve(h)))
            && let Some((tag, collected)) = match (&expected, self.inf.resolve(&item)) {
                (Ty::Result(array, error), Ty::Result(..) | Ty::Var(_))
                    if matches!(**array, Ty::Array(_)) =>
                {
                    let Ty::Array(t) = &**array else {
                        unreachable!()
                    };
                    Some(("Ok", Ty::Result(t.clone(), error.clone())))
                }
                (Ty::Option(array), Ty::Option(_) | Ty::Var(_))
                    if matches!(**array, Ty::Array(_)) =>
                {
                    let Ty::Array(t) = &**array else {
                        unreachable!()
                    };
                    Some(("Some", Ty::Option(t.clone())))
                }
                _ => None,
            }
        {
            self.inf.unify(&item, &collected, name.span)?;
            let span = here.map_or(name.span, |(_, s)| s);
            // `@sequence` consumes the iterator lazily and stops at the
            // first `Err` or `None`.
            let replacement = traits::method(
                self.elaborated(base),
                "@sequence",
                span,
                vec![Expr {
                    span: traits::at_end(span),
                    kind: ExprKind::Lit(Literal::String(tag.into())),
                }],
            );
            if let Some((site, _)) = here {
                self.rewrites.insert(site, replacement);
            }
            return Ok(expected);
        }
        // `Iterator[Result[T, E]].try_collect()` and
        // `Iterator[Option[T]].try_collect()` (#446): reuse `@sequence` with
        // the wrapper's success tag so empty iterators produce `Ok([])` or
        // `Some([])`.
        if name.text == "try_collect"
            && args.is_empty()
            && let Ty::Iterator(item) = self.inf.resolve(&ty)
        {
            let hinted_collect = self.collect_targets.remove(&name.span);
            let resolved_item = self.inf.resolve(&item);
            let target = match resolved_item {
                Ty::Result(ok, err) => Some(("Ok", Ty::Result(Box::new(Ty::Array(ok)), err))),
                Ty::Option(ok) => Some(("Some", Ty::Option(Box::new(Ty::Array(ok))))),
                Ty::Var(_) => match hinted_collect.or_else(|| hint.map(|h| self.inf.resolve(h))) {
                    Some(Ty::Result(arr, err)) => {
                        let t = match *arr {
                            Ty::Array(t) => *t,
                            other => {
                                let t = self.inf.fresh();
                                self.inf.unify(
                                    &other,
                                    &Ty::Array(Box::new(t.clone())),
                                    name.span,
                                )?;
                                t
                            }
                        };
                        let expected_item = Ty::Result(Box::new(t.clone()), err.clone());
                        self.inf.unify(&item, &expected_item, name.span)?;
                        Some(("Ok", Ty::Result(Box::new(Ty::Array(Box::new(t))), err)))
                    }
                    Some(Ty::Option(arr)) => {
                        let t = match *arr {
                            Ty::Array(t) => *t,
                            other => {
                                let t = self.inf.fresh();
                                self.inf.unify(
                                    &other,
                                    &Ty::Array(Box::new(t.clone())),
                                    name.span,
                                )?;
                                t
                            }
                        };
                        let expected_item = Ty::Option(Box::new(t.clone()));
                        self.inf.unify(&item, &expected_item, name.span)?;
                        Some(("Some", Ty::Option(Box::new(Ty::Array(Box::new(t))))))
                    }
                    _ => {
                        return Err(Diagnostic::new(
                            "SHK-T003",
                            name.span,
                            "cannot infer element type for 'try_collect'; add a type annotation",
                        ));
                    }
                },
                _ => None,
            };
            if let Some((tag, result)) = target {
                if let Some((_, written, _)) = self
                    .builtin_type_args
                    .take_if(|(span, ..)| *span == name.span)
                    && !written.is_empty()
                {
                    let owner = format!("method 'try_collect' on {}", self.inf.resolve(&ty));
                    return Err(type_argument_count(&owner, 0, written.len(), name.span));
                }
                let span = here.map_or(name.span, |(_, s)| s);
                let replacement = traits::method(
                    self.elaborated(base),
                    "@sequence",
                    span,
                    vec![Expr {
                        span: traits::at_end(span),
                        kind: ExprKind::Lit(Literal::String(tag.into())),
                    }],
                );
                if let Some((site, _)) = here {
                    self.rewrites.insert(site, replacement);
                }
                return Ok(result);
            }
        }
        // `Option[T].unwrap_or_default()` and `Result[T, E].unwrap_or_default()`
        // (#446): require `T: Default` and evaluate `T.default()` lazily.
        if name.text == "unwrap_or_default"
            && let Some(result) = self.unwrap_or_default(base, &ty, name, args, hint, here)?
        {
            return Ok(result);
        }
        // `None.transpose()` / `Err(e).transpose()` (#446): unify an unresolved
        // inner type variable from the expected `Result[Option[T], E]` or
        // `Option[Result[T, E]]` target before prelude lookup.
        let ty = if name.text == "transpose"
            && args.is_empty()
            && let Some(expected) = hint.map(|h| self.inf.resolve(h))
        {
            match (self.inf.resolve(&ty), &expected) {
                (Ty::Option(inner), Ty::Result(opt_t, err))
                    if matches!(self.inf.resolve(&inner), Ty::Var(_)) =>
                {
                    let t = match self.inf.resolve(opt_t) {
                        Ty::Option(t) => *t,
                        other => {
                            let t = self.inf.fresh();
                            self.inf.try_unify(&other, &Ty::Option(Box::new(t.clone())));
                            t
                        }
                    };
                    self.inf
                        .try_unify(&inner, &Ty::Result(Box::new(t), err.clone()));
                    self.inf.resolve(&ty)
                }
                (Ty::Result(inner, err), Ty::Option(res_t))
                    if matches!(self.inf.resolve(&inner), Ty::Var(_)) =>
                {
                    let t = match self.inf.resolve(res_t) {
                        Ty::Result(t, res_err) => {
                            self.inf.try_unify(&err, &res_err);
                            *t
                        }
                        other => {
                            let t = self.inf.fresh();
                            self.inf
                                .try_unify(&other, &Ty::Result(Box::new(t.clone()), err.clone()));
                            t
                        }
                    };
                    self.inf.try_unify(&inner, &Ty::Option(Box::new(t)));
                    self.inf.resolve(&ty)
                }
                _ => ty,
            }
        } else {
            ty
        };
        // `s[lo..<hi]` (#216) and `s.slice(lo, hi)` on a String take
        // characters like `substring`, the method every backend lowers.
        if name.text == "slice" && self.inf.resolve(&ty) == Ty::String {
            if args.len() != 2 {
                return Err(Diagnostic::new(
                    "SHK-T002",
                    name.span,
                    format!("'slice' expects 2 argument(s), found {}", args.len()),
                ));
            }
            for arg in args {
                self.expect(arg, &Int)?;
            }
            let replacement = traits::method(
                self.elaborated(base),
                "substring",
                here.map_or(name.span, |(_, s)| s),
                self.elaborated_all(args),
            );
            if let Some((site, _)) = here {
                self.rewrites.insert(site, replacement);
            }
            return Ok(Ty::Option(Box::new(Ty::String)));
        }
        // A trait method that runs under a qualified name (ADR 0160), and
        // the bound that provides it when the receiver is a type parameter.
        let mut runtime: Option<String> = None;
        let mut through: Option<String> = None;
        let method = match &ty {
            Ty::Named(record, _) if record != TUPLE => {
                let key = match self
                    .globals
                    .methods
                    .get(record)
                    .is_some_and(|m| m.contains_key(&name.text))
                {
                    true => name.text.clone(),
                    false => match self.qualified_choice(&ty, name, hint)? {
                        Some(q) => {
                            runtime = Some(q.clone());
                            q
                        }
                        None => name.text.clone(),
                    },
                };
                if let Some(sig) = self
                    .globals
                    .methods
                    .get(record)
                    .and_then(|m| m.get(&key))
                    .or_else(|| self.globals.methods.get("*").and_then(|m| m.get(&key)))
                {
                    self.ghost_reference(name, sig.function, false)?;
                    // A private method is visible in the module of its type
                    // and in the module of the impl that declares it (a
                    // private trait implemented for another module's type,
                    // ADR 0174). A trait method inherits its trait's
                    // visibility (including `pub(pkg)`).
                    let visible = match key.split_once('#') {
                        Some((_, interface)) => {
                            self.globals.trait_visible(interface, name.span)
                                || self.globals.owns(record, name.span)
                        }
                        None => {
                            self.globals.item_visible(
                                sig.exported,
                                sig.function.name.span,
                                name.span,
                            ) || self.globals.owns(record, name.span)
                        }
                    };
                    if !visible {
                        return Err(Diagnostic::new(
                            "SHK-N004",
                            name.span,
                            format!("method '{}' is private", name.text),
                        ));
                    }
                    self.definitions.insert(name.span, sig.function.name.span);
                    if traits::has_witness(sig.function) {
                        return self.witnessed_method(
                            base,
                            &ty,
                            name,
                            sig,
                            explicit,
                            args,
                            hint,
                            task,
                            runtime.as_deref(),
                            here,
                        );
                    }
                    // Instantiate the impl once per call and constrain all of
                    // its parameters by the receiver, including phantom types.
                    let Ty::Function(mut params, result, row) = sig.instantiate(
                        &mut self.inf,
                        name.span,
                        explicit.as_deref().unwrap_or_default(),
                    ) else {
                        unreachable!()
                    };
                    self.inf.unify(&params.remove(0), &ty, base.span)?;
                    Some(Ty::Function(params, result, row))
                } else {
                    None
                }
            }
            Ty::Param(param) => {
                let mut candidates: Vec<(&str, &Requirement)> = self
                    .bounds
                    .iter()
                    .filter(|(p, _)| p.text == *param)
                    .filter_map(|(_, t)| {
                        let req = self.globals.traits[&t.text].methods.get(&name.text)?;
                        Some((t.text.as_str(), req))
                    })
                    .filter(|(_, req)| req.receiver)
                    .collect();
                // Also resolve methods from blanket impls whose bounds this
                // type parameter already satisfies (e.g., `fn f[T: Show](x: T)`
                // calling a blanket `impl[U: Show] Banner for U` method).
                let mut blanket_names: Vec<&str> =
                    self.globals.blankets.keys().map(String::as_str).collect();
                blanket_names.sort_unstable();
                for trait_name in blanket_names {
                    if candidates.iter().any(|(t, _)| *t == trait_name) {
                        continue;
                    }
                    if let Some(req) = self
                        .globals
                        .traits
                        .get(trait_name)
                        .and_then(|t| t.methods.get(&name.text))
                        && req.receiver
                        && self.globals.trait_visible(trait_name, name.span)
                        && self.globals.implements(&ty, trait_name, self.bounds)
                    {
                        candidates.push((trait_name, req));
                    }
                }
                let chosen = match candidates.as_slice() {
                    [] => None,
                    [one] => Some(*one),
                    _ => {
                        // Instances of one generic trait (ADR 0161) are told
                        // apart by the expected result.
                        let expected = hint
                            .filter(|_| one_template(candidates.iter().map(|(t, _)| *t)))
                            .map(|h| self.inf.resolve(h));
                        let fitting: Vec<_> = candidates
                            .iter()
                            .filter(|(_, req)| {
                                let Ty::Function(_, result, _) = req.for_receiver(&ty, None) else {
                                    return false;
                                };
                                // A bound's equality fixes its projection
                                // (`Swap[Int, Out = Int]`).
                                let own: Vec<&str> =
                                    req.generics.iter().map(String::as_str).collect();
                                expected.as_ref().is_some_and(|e| {
                                    self.result_fits(&self.inf.resolve(&result), e, &own)
                                })
                            })
                            .collect();
                        match fitting.as_slice() {
                            [one] => Some(**one),
                            _ => {
                                let mut traits: Vec<String> =
                                    candidates.iter().map(|(t, _)| display_name(t)).collect();
                                traits.sort();
                                let calls = traits
                                    .iter()
                                    .map(|t| format!("{t}.{}(x)", name.text))
                                    .collect::<Vec<_>>()
                                    .join(" or ");
                                return Err(Diagnostic::new(
                                    "SHK-T007",
                                    name.span,
                                    format!(
                                        "ambiguous method '{}' in trait bounds: {} each declare it; call it as {calls} (ADR 0160)",
                                        name.text,
                                        traits.join(" and ")
                                    ),
                                ));
                            }
                        }
                    }
                };
                if let Some((t, _)) = chosen {
                    let q = self.globals.trait_method_name(t, &name.text);
                    if q != name.text {
                        runtime = Some(q);
                        through = Some(t.to_string());
                    }
                }
                chosen.map(|(_, req)| self.fresh_method_generics(req, &ty, name.span))
            }
            // The methods of the trait and of its source supertraits are
            // visible through a trait object (#215). Object safety leaves
            // Self only as the receiver.
            Ty::Dyn(interface, _) => {
                // The trait's own methods, then those of its supertraits
                // (plus `Display.to_string` when `Display` is a supertrait, #293).
                let Some((owner, req)) = self
                    .globals
                    .trait_family(interface)
                    .into_iter()
                    .find_map(|t| {
                        let req = self.globals.traits.get(&t)?.methods.get(&name.text)?;
                        Some((t, req))
                    })
                    .or_else(|| {
                        (name.text == "to_string" && self.globals.has_display_supertrait(interface))
                            .then(|| {
                                self.globals
                                    .traits
                                    .get("Display")
                                    .and_then(|t| t.methods.get("to_string"))
                                    .map(|req| ("Display".to_owned(), req))
                            })
                            .flatten()
                    })
                else {
                    return Err(self.unknown_method(name, &ty));
                };
                // A private trait can leak through an inferred or aliased
                // type; its methods stay callable only in its own module.
                if !self.globals.trait_visible(interface, name.span)
                    || !self.globals.trait_visible(&owner, name.span)
                {
                    return Err(Diagnostic::new(
                        "SHK-N004",
                        name.span,
                        format!("method '{}' is private", name.text),
                    ));
                }
                let sig = self.fresh_method_generics(req, &ty, name.span);
                let q = self.globals.trait_method_name(&owner, &name.text);
                if q != name.text {
                    runtime = Some(q);
                }
                if self.globals.standard(&owner) {
                    let result =
                        self.adopted(sig, hint, |c, ty| c.apply_declared(name, ty, args))?;
                    let span = here.map_or(name.span, |(_, s)| s);
                    let replacement = traits::method(
                        self.elaborated(base),
                        &crate::types::hook(&name.text, None),
                        span,
                        self.elaborated_all(args),
                    );
                    if let Some((site, _)) = here {
                        self.rewrites.insert(site, replacement);
                    }
                    return Ok(result);
                }
                Some(sig)
            }
            _ => match self.builtin_trait_method(&ty, name, hint, explicit.as_deref())? {
                Some((sig, q)) => {
                    runtime = Some(q);
                    Some(sig)
                }
                None => None,
            },
        };
        if let Some(signature) = method {
            let result = self.declared_method(name, signature, hint, args, task)?;
            if let Some(q) = runtime
                && let Some((site, span)) = here
            {
                let replacement =
                    traits::method(self.elaborated(base), &q, span, self.elaborated_all(args));
                self.rewrites.insert(site, replacement);
                self.source_calls.push((site, through));
            }
            return Ok(result);
        }
        // filter both passes the payload to the predicate and can return
        // it unchanged. A moving callback would duplicate an affine handle.
        if let Ty::Option(t) = &ty
            && name.text == "filter"
        {
            self.inf.copy_required.push((
                *t.clone(),
                name.span,
                "Option.filter requires a reusable payload",
            ));
        }
        if let Some(signature) = self.parameter_gradient(&ty, name)? {
            return self.adopted(signature, hint, |c, ty| c.apply_declared(name, ty, args));
        }
        // A dotted call on a record applies the value stored in the field.
        if let Ty::Named(record, _) = &ty
            && record != TUPLE
        {
            let field = self.field_type(&ty, name).map_err(|d| {
                if d.code != "SHK-N001" {
                    return d;
                }
                let methods = self.globals.methods.get(record).into_iter().flatten();
                let mut hint = shiki_syntax::suggest::did_you_mean(
                    &name.text,
                    methods.map(|(m, _)| m.as_str()),
                );
                // `n.zero()` where `zero` is an associated function (#215).
                if [".", "@"].iter().any(|sep| {
                    self.globals
                        .functions
                        .contains_key(&format!("{record}{sep}{}", name.text))
                }) {
                    hint = format!(
                        "; '{0}' is an associated function without self: call it on the type, as in {1}.{0}()",
                        name.text,
                        display_name(record)
                    );
                }
                Diagnostic {
                    message: format!("no method '{}' on {ty}{hint}", name.text),
                    ..d
                }
            })?;
            return self.apply(name, field, args);
        }
        if matches!(ty, Ty::Numeric(Numeric::Tensor(..)) | Ty::Shape(..))
            && matches!(name.text.as_str(), "solve" | "least_squares")
        {
            arity(name, 1, args.len())?;
            let rhs = self.expr(&args[0])?;
            return crate::prelude::linear_system(&ty, &name.text, &rhs).ok_or_else(|| {
                Diagnostic::new(
                    "SHK-T009",
                    name.span,
                    format!("{} shape or dtype mismatch: {ty} and {rhs}", name.text),
                )
            });
        }
        if matches!(ty, Ty::Numeric(Numeric::Tensor(..)) | Ty::Shape(..))
            && matches!(
                name.text.as_str(),
                "inverse" | "determinant" | "lu" | "cholesky" | "eigh" | "svd"
            )
        {
            arity(name, 0, args.len())?;
            return crate::prelude::factorization(&ty, &name.text).ok_or_else(|| {
                Diagnostic::new(
                    "SHK-T009",
                    name.span,
                    format!("{} incompatible matrix shape: {ty}", name.text),
                )
            });
        }
        if ty == Ty::String && matches!(name.text.as_str(), "pad_start" | "pad_end") {
            arity(name, 2, args.len())?;
            let width = self.expect(&args[0], &Ty::Int)?;
            let pad = self.expr(&args[1])?;
            if !matches!(pad, Ty::String | Ty::Char | Ty::Never) {
                return Err(invalid(name.span, &name.text, &ty));
            }
            return Ok(if width == Ty::Never || pad == Ty::Never {
                Ty::Never
            } else {
                Ty::String
            });
        }
        // A `StrView` searches for a `String`, a `StrView` or a `Char`
        // (ADR 0252).
        if ty == Ty::StrView
            && crate::prelude::VIEW_PATTERN_METHODS.contains(&name.text.as_str())
            && let Some(Ty::Function(_, result, _)) =
                crate::prelude::signature(&ty, &name.text, |_| Ty::Unit)
        {
            arity(name, 1, args.len())?;
            let pattern = self.expr(&args[0])?;
            return match self.inf.resolve(&pattern) {
                Ty::String | Ty::StrView | Ty::Char => Ok(*result),
                Ty::Never => Ok(Ty::Never),
                Ty::Var(_) => {
                    self.inf.unify(&pattern, &Ty::String, args[0].span)?;
                    Ok(*result)
                }
                other => Err(Diagnostic::new(
                    "SHK-T001",
                    args[0].span,
                    format!(
                        "'{}' on StrView expects a String, StrView or Char pattern, found {other}",
                        name.text
                    ),
                )),
            };
        }
        if let Ty::Sized(item, dims) = self.inf.resolve(&ty) {
            return self.sized_method(&ty, &item, &dims, name, args);
        }
        if name.text == "matmul"
            && let Some((dtype, shape)) = ty.shape()
        {
            arity(name, 1, args.len())?;
            let other = self.expr(&args[0])?;
            if let Some((dt, right)) = other.shape()
                && dtype == dt
                && shape.len() == 2
                && right.len() == 2
                && shape[1] == right[0]
            {
                let result = Ty::tensor(dtype, vec![shape[0].clone(), right[1].clone()]);
                result.check_shapes(name.span)?;
                return Ok(result);
            }
            return Err(Diagnostic::new(
                "SHK-T009",
                name.span,
                format!("matmul shape or dtype mismatch: {ty} and {other}"),
            ));
        }
        let (params, result) = match (&ty, name.text.as_str()) {
            (Ty::Numeric(Numeric::Quantity(dim)), "@to" | "@format_unit") => {
                let formatted = name.text == "@format_unit";
                arity(name, if formatted { 4 } else { 2 }, args.len())?;
                if let ExprKind::Construct(Numeric::Quantity(target), _, _) = args[0].kind
                    && *dim != target
                {
                    return Err(Diagnostic::new(
                        "SHK-T010",
                        args[0].span,
                        format!("cannot convert {dim} to {target}"),
                    ));
                }
                if formatted {
                    (vec![ty.clone(), Ty::F64, Ty::String, Int], Ty::String)
                } else {
                    (vec![ty.clone(), Ty::F64], Ty::F64)
                }
            }
            (Ty::Numeric(Numeric::Quantity(dim)), "sqrt") => {
                if let Some(unit) = dim.origin {
                    return Err(shifted_temperature(unit, name.span));
                }
                let result = dim.sqrt().ok_or_else(|| {
                    Diagnostic::new(
                        "SHK-T010",
                        name.span,
                        "quantity sqrt requires even unit exponents",
                    )
                })?;
                (vec![], Ty::Numeric(Numeric::Quantity(result)))
            }
            (Ty::Numeric(Numeric::Quantity(dim)), "pow" | "powi") => {
                arity(name, 1, args.len())?;
                (vec![Int], quantity_power(*dim, &args[0])?)
            }
            (Ty::Numeric(Numeric::Quantity(own)), "min" | "max") => {
                arity(name, 1, args.len())?;
                let rhs = self.expr(&args[0])?;
                if rhs != ty && rhs != Ty::Never {
                    return Err(Diagnostic::new(
                        "SHK-T010",
                        args[0].span,
                        format!("expected {ty}, found {rhs}"),
                    ));
                }
                // The result keeps a Celsius or Fahrenheit origin of either
                // side, so it cannot be scaled afterwards (#190).
                let mut dim = *own;
                if let Ty::Numeric(Numeric::Quantity(other)) = &rhs {
                    dim.origin = own.origin.or(other.origin);
                }
                return Ok(Ty::Numeric(Numeric::Quantity(dim)));
            }
            (Ty::Numeric(Numeric::Quantity(_)), method)
                if method == "value"
                    || method.strip_prefix("in_").and_then(si_factor).is_some() =>
            {
                (vec![], Ty::F64)
            }
            (Ty::Numeric(Numeric::Quantity(_) | Numeric::Complex(_)), "is_finite") => {
                (vec![], Ty::Bool)
            }
            (Ty::Numeric(Numeric::Complex(d)), "real" | "imag" | "abs") => (
                vec![],
                d.map(|dim| Ty::Numeric(Numeric::Quantity(dim)))
                    .unwrap_or(Ty::F64),
            ),
            (Ty::Numeric(Numeric::Complex(_)), "arg") => (vec![], Ty::F64),
            (Ty::Numeric(Numeric::Complex(_)), "conj")
            | (Ty::Numeric(Numeric::Quantity(_)), "abs") => (vec![], ty.clone()),
            (Ty::Numeric(Numeric::Tensor(..)) | Ty::Shape(..), "data") => {
                (vec![], Array(Box::new(Ty::F64)))
            }
            (Ty::Numeric(Numeric::Tensor(..)) | Ty::Shape(..), "shape") => {
                (vec![], Array(Box::new(Int)))
            }
            (Ty::Numeric(Numeric::Tensor(..)) | Ty::Shape(..), "mean" | "sum" | "max") => {
                (vec![], Ty::F64)
            }
            (Ty::Numeric(Numeric::Tensor(..)) | Ty::Shape(..), "exp" | "sqrt" | "softmax") => {
                (vec![], ty.clone())
            }
            (_, "row_sum" | "row_mean" | "row_max")
                if let Some((dtype, shape)) = ty.shape()
                    && shape.len() == 2 =>
            {
                (vec![], Ty::tensor(dtype, vec![shape[0].clone()]))
            }
            (Ty::Shape(_, shape), "to_csv") if shape.len() == 2 => (vec![], Ty::String),
            (Ty::Shape(dt, shape), "transpose") if shape.len() == 2 => (
                vec![],
                Ty::tensor(*dt, vec![shape[1].clone(), shape[0].clone()]),
            ),
            (Ty::Numeric(Numeric::Tensor(_, shape)), "to_csv") if shape.len() == 2 => {
                (vec![], Ty::String)
            }
            (Ty::Numeric(Numeric::Tensor(dt, shape)), "transpose") if shape.len() == 2 => (
                vec![],
                Ty::Numeric(Numeric::Tensor(*dt, vec![shape[1], shape[0]])),
            ),
            _ => {
                // flat_map accepts either kind of finite or lazy sequence.
                // Check the callback once, then select its element type.
                if name.text == "flat_map"
                    && let Ty::Iterator(t) = &ty
                {
                    // `flat_map[U](f)` names the element type U (ADR 0169).
                    let explicit = self
                        .builtin_type_args
                        .take_if(|(span, ..)| *span == name.span)
                        .map(|(_, written, receiver)| (written, receiver));
                    let element = match explicit {
                        Some((written, _)) if written.len() == 1 => Some(written[0].clone()),
                        Some((written, receiver)) => {
                            let owner = format!("method 'flat_map' on {receiver}");
                            let mut error =
                                type_argument_count(&owner, 1, written.len(), name.span);
                            error.message.push_str(" (U)");
                            return Err(error);
                        }
                        None => None,
                    };
                    // With U written, check the callback against Array[U],
                    // then Iterator[U], so that its literals are read at U
                    // (`flat_map[U8](fn(x) { [200] })`).
                    if let Some(u) = &element {
                        for wrap in [Ty::Array as fn(Box<Ty>) -> Ty, Ty::Iterator] {
                            let snapshot = self.snapshot();
                            let callback =
                                Ty::pure_fn(vec![*t.clone()], Box::new(wrap(Box::new(u.clone()))));
                            let attempt = self.apply(
                                name,
                                Ty::pure_fn(vec![callback], Box::new(u.clone())),
                                args,
                            );
                            if attempt.is_ok() {
                                return Ok(Ty::Iterator(Box::new(u.clone())));
                            }
                            self.restore(snapshot);
                        }
                    }
                    let sequence = self.inf.fresh();
                    let callback = Ty::pure_fn(vec![*t.clone()], Box::new(sequence.clone()));
                    let result =
                        self.apply(name, Ty::pure_fn(vec![callback], Box::new(sequence)), args)?;
                    return match result {
                        Ty::Array(found) | Ty::Iterator(found) => {
                            if let Some(u) = element {
                                self.inf.unify(&u, &found, name.span)?;
                            }
                            Ok(Ty::Iterator(found))
                        }
                        Ty::Never => Ok(Ty::Never),
                        other => Err(invalid(name.span, &name.text, &other)),
                    };
                }
                let mut order_key = None;
                let mut group_key = None;
                // `xs.map[String](f)` (ADR 0169): the written types are the
                // method's own type parameters, in the order its signature
                // introduces them.
                let explicit = self
                    .builtin_type_args
                    .take_if(|(span, ..)| *span == name.span)
                    .map(|(_, written, _)| written);
                if let Some(written) = &explicit {
                    let mut own: Vec<String> = vec![];
                    let exists = crate::prelude::signature(&ty, &name.text, |param| {
                        if !own.iter().any(|p| p == param) {
                            own.push(param.to_owned());
                        }
                        Ty::Unit
                    })
                    .is_some();
                    // An unknown method is reported as such below.
                    if exists && own.len() != written.len() {
                        let owner = format!("method '{}' on {}", name.text, self.inf.resolve(&ty));
                        let mut error =
                            type_argument_count(&owner, own.len(), written.len(), name.span);
                        if !own.is_empty() {
                            error.message.push_str(&format!(" ({})", own.join(", ")));
                        }
                        return Err(error);
                    }
                }
                let mut seen: Vec<(String, Ty)> = vec![];
                let signature = crate::prelude::signature(&ty, &name.text, |param| {
                    let fresh = match (&explicit, seen.iter().find(|(p, _)| p == param)) {
                        (_, Some((_, ty))) => ty.clone(),
                        (Some(written), None) => {
                            let ty = written[seen.len()].clone();
                            seen.push((param.to_owned(), ty.clone()));
                            ty
                        }
                        (None, None) => self.inf.fresh(),
                    };
                    if param == "K" {
                        order_key = Some(fresh.clone());
                    } else if param == "G" {
                        group_key = Some(fresh.clone());
                    }
                    fresh
                })
                .ok_or_else(|| {
                    missing_method(name, &ty).unwrap_or_else(|| self.unknown_method(name, &ty))
                })?;
                let signature = if eager_callbacks(&ty, &name.text) {
                    effect_polymorphic(signature)
                } else {
                    signature
                };
                let result =
                    self.adopted(signature, hint, |c, ty| c.apply_declared(name, ty, args))?;
                if let Some(key) = order_key {
                    let key = self.inf.resolve(&key);
                    if !self.globals.ordered(&key, self.bounds) {
                        return Err(unordered(name.span, &format!("'{}'", name.text), &key));
                    }
                }
                if let Some(key) = group_key {
                    self.comparisons.push((name.span, key));
                }
                // Element-ordered sorting helpers (ADR 0091), deferred until
                // inference resolves any element type variables.
                if let (Array(t) | Ty::Iterator(t), "binary_search" | "top_k" | "bottom_k") =
                    (&ty, name.text.as_str())
                {
                    self.ordered_keys
                        .push((name.span, name.text.clone(), *t.clone()));
                }
                match (&ty, name.text.as_str()) {
                    (
                        Array(t),
                        "dedup" | "unique" | "contains" | "index_of" | "is_permutation_of"
                        | "starts_with" | "ends_with" | "last_index_of",
                    )
                    | (Ty::Slice(t), "contains" | "index_of" | "starts_with" | "ends_with")
                    | (Ty::Map(_, t), "contains_value") => {
                        self.comparisons.push((name.span, *t.clone()));
                    }
                    (
                        Ty::Map(k, _),
                        "insert" | "get" | "contains_key" | "remove" | "get_or" | "update"
                        | "upsert",
                    )
                    | (Ty::Set(k), "insert" | "contains" | "remove") => {
                        self.keys.push((name.span, *k.clone(), false));
                    }
                    (Ty::Iterator(t), "to_min_heap" | "to_max_heap") => {
                        self.heap_keys.push((name.span, *t.clone()));
                    }
                    (Ty::Iterator(t), "to_sorted_set" | "counts") => {
                        self.keys.push((name.span, *t.clone(), true));
                    }
                    (Ty::Iterator(_), "to_sorted_map") => {
                        if let Ty::Map(k, _) = &result {
                            self.keys.push((name.span, *k.clone(), true));
                        }
                    }
                    (Ty::Iterator(t), "sum" | "product") => {
                        let n = i64::from(name.text == "product");
                        let identity = match **t {
                            Ty::F64 => Literal::Float(n as f64),
                            Ty::Fixed(w) => Literal::Fixed(Box::new(w.from_int(n).unwrap())),
                            Ty::Narrow(dt) => Literal::Narrow(dt, n as f64),
                            Ty::Int => Literal::Int(n),
                            _ => unreachable!("checked numeric iterator"),
                        };
                        self.identities.insert(name.span, identity);
                    }
                    _ => {}
                }
                return Ok(result);
            }
        };
        self.apply(name, Ty::pure_fn(params, Box::new(result)), args)
    }

    /// A closure literal. An async callback may run on another worker, so
    /// an async closure captures only transferable values (ADR 0199).
    #[inline(never)]
    fn closure_value(&mut self, expr: &Expr, c: &Closure, hint: Option<&Ty>) -> Fallible<Ty> {
        let ty = self.closure(expr.span, c, hint)?;
        if let Ty::Function(_, _, ref eff) = ty
            && eff.async_callback
        {
            if c.from_use && !c.effects.async_callback {
                let mut updated = c.clone();
                updated.effects = eff.clone();
                updated.from_use = false;
                self.rewrites.insert(
                    std::ptr::from_ref(expr) as usize,
                    Expr {
                        span: expr.span,
                        kind: ExprKind::Closure(std::sync::Arc::new(updated)),
                    },
                );
            }
            self.transfer_handler(expr)?;
        }
        Ok(ty)
    }

    fn closure(&mut self, span: Span, c: &Closure, hint: Option<&Ty>) -> Fallible<Ty> {
        // A closure may forward the enclosing variable, never bind a new one.
        if c.effects.tail.is_some() && c.effects.tail != self.effects.tail {
            return Err(Diagnostic::new(
                "SHK-E001",
                span,
                "closure uses an unbound effect row",
            ));
        }
        let base = self.locals.len();
        self.closures.push((span, base));
        let mut names = HashSet::new();
        let mut params = vec![];
        // `fn(x) { ... }` takes each omitted parameter type, and an omitted
        // result, from the function type its context expects (ADR 0099).
        // The expected result also reaches a closure with annotated or no
        // parameters, so a closure it returns can omit its own types.
        let omitted = c.params.iter().any(|(_, t)| t.is_none());
        let expected_fn = match hint.map(|t| self.inf.resolve(t)) {
            Some(Ty::Function(params, result, eff)) => Some((params, *result, eff)),
            _ => None,
        };
        let context = expected_fn
            .as_ref()
            .map(|(params, result, _)| (params.clone(), result.clone()));
        let effective_effects = if c.from_use {
            match expected_fn.as_ref().map(|(_, _, eff)| eff) {
                Some(expected_eff) if expected_eff.tail.is_some() => {
                    let mut labels = self.effects.labels.clone();
                    labels.extend(expected_eff.labels.iter().cloned());
                    EffectRow {
                        labels,
                        tail: self.effects.tail.clone(),
                        async_callback: expected_eff.async_callback,
                    }
                }
                Some(expected_eff) => expected_eff.clone(),
                None => EffectRow {
                    labels: self.effects.labels.clone(),
                    tail: self.effects.tail.clone(),
                    async_callback: false,
                },
            }
        } else {
            c.effects.clone()
        };
        if omitted
            && let Some((expected, result)) = &context
            && expected.len() != c.params.len()
        {
            return Err(Diagnostic::new(
                "SHK-T002",
                span,
                format!(
                    "this closure takes {} parameter(s), but the expected function type {} takes {}",
                    c.params.len(),
                    Ty::pure_fn(expected.clone(), Box::new(result.clone())),
                    expected.len()
                ),
            ));
        }
        // With another arity, unification reports the annotated mismatch.
        let context = context.filter(|(expected, _)| expected.len() == c.params.len());
        for (i, (name, t)) in c.params.iter().enumerate() {
            unique(&mut names, name)?;
            let ty = match (t, &context) {
                (Some(t), _) => self.globals.ty(t, self.scope)?,
                (None, Some((expected, _))) => {
                    self.inferred_params.insert(name.span);
                    expected[i].clone()
                }
                (None, None) => {
                    return Err(Diagnostic::new(
                        "SHK-T003",
                        name.span,
                        format!(
                            "cannot infer the type of closure parameter '{0}': nothing here expects a function type; annotate it, as in fn({0}: Int) {{ ... }}, or give the binding a function type, as in let f: fn(Int) -> Int = fn({0}) {{ ... }}",
                            name.text
                        ),
                    ));
                }
            };
            self.bind(name, ty.clone(), false);
            params.push(ty);
        }
        let expected = match (&c.result, context) {
            (Some(t), _) => self.globals.ty(t, self.scope)?,
            (None, Some((_, result))) => result,
            (None, None) => self.inf.fresh(),
        };
        let result = std::mem::replace(&mut self.result, expected.clone());

        let next_in_spec = self.in_spec_closure
            || self.contract
            || self.asserting
            || self.measure
            || self.record_invariant;
        let in_spec_closure = std::mem::replace(&mut self.in_spec_closure, next_in_spec);
        let contract = std::mem::replace(&mut self.contract, false);
        let outer_loops = std::mem::take(&mut self.loops);
        let deferred = std::mem::take(&mut self.deferred);
        let task_closure = std::mem::take(&mut self.task_closure);
        let in_optional_chain = std::mem::take(&mut self.in_optional_chain);
        let outer_effects = std::mem::replace(&mut self.effects, effective_effects.clone());
        // An async closure's body awaits like an async fn's (ADR 0199).
        let outer_async =
            std::mem::replace(&mut self.asynchronous, effective_effects.async_callback);
        self.expect(&c.body, &expected)?;
        self.asynchronous = outer_async;
        self.in_optional_chain = in_optional_chain;
        self.task_closure = task_closure;
        self.effects = outer_effects;
        self.deferred = deferred;
        self.loops = outer_loops;
        self.result = result;

        self.contract = contract;
        self.in_spec_closure = in_spec_closure;
        self.locals.truncate(base);
        self.closures.pop();
        Ok(Ty::Function(
            params,
            Box::new(self.inf.resolve(&expected)),
            effective_effects,
        ))
    }

    /// The innermost enclosing loop, or the innermost one with this label.
    fn loop_target(&self, label: Option<&Name>) -> Fallible<usize> {
        let Some(label) = label else {
            return Ok(self.loops.len().saturating_sub(1));
        };
        self.loops
            .iter()
            .rposition(|(l, ..)| l.as_deref() == Some(label.text.as_str()))
            .ok_or_else(|| {
                let known: Vec<&str> = self.loops.iter().filter_map(|(l, ..)| l.as_deref()).collect();
                let hint = match shiki_syntax::suggest::closest(&label.text, known.iter().copied()) {
                    Some(close) => format!("; did you mean the label '{close}?"),
                    None if known.is_empty() => format!(
                        "; label an enclosing loop, as in '{}: for x in xs {{ ... }} (a closure or defer body cannot leave an outer loop)",
                        label.text
                    ),
                    None => format!(
                        "; enclosing loop labels: {}",
                        known
                            .iter()
                            .map(|l| format!("'{l}"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                };
                Diagnostic::new(
                    "SHK-T005",
                    label.span,
                    format!("unknown loop label '{}{hint}", label.text),
                )
            })
    }

    /// A literal pattern or range bound. An unsuffixed integer matched
    /// against a fixed-width value takes that width, with its range
    /// checked, as in an expression (#184).
    fn literal_pattern(&mut self, l: &Literal, ty: &Ty, span: Span) -> Fallible<()> {
        if let Literal::Int(n) = l
            && let fixed @ Ty::Fixed(_) = self.inf.resolve(ty)
        {
            self.integer_literal(*n, span, Some(&fixed))?;
            return Ok(());
        }
        self.inf.unify(ty, &Ty::of(l), span)
    }

    fn bind_pattern(&mut self, pat: &Pattern, ty: &Ty) -> Fallible<()> {
        match &pat.kind {
            PatKind::Wild => Ok(()),
            PatKind::Bind(n) => {
                self.bind(n, ty.clone(), false);
                Ok(())
            }
            PatKind::Lit(l) => self.literal_pattern(l, ty, pat.span),
            PatKind::Variant(n, fields)
                if !n.text.starts_with('.')
                    && fields.len() <= 1
                    && fields.iter().all(|f| {
                        matches!(f.kind, PatKind::Wild | PatKind::Bind(_) | PatKind::Lit(_))
                    }) =>
            {
                let (owner, params) = self.globals.constructor(n, &mut self.inf, fields.len())?;
                self.inf.unify(ty, &owner, pat.span)?;
                arity(n, params.len(), fields.len())?;
                for (p, t) in fields.iter().zip(params) {
                    self.bind_pattern(p, &self.inf.resolve(&t))?;
                }
                Ok(())
            }
            _ => self.pattern(pat, ty, &mut HashSet::new()),
        }
    }

    /// `p | q | ...`: each alternative must bind the same names at the same
    /// types (ADR 0099). The first alternative's bindings stay in scope; a
    /// match by any alternative binds the same names at run time.
    fn or_pattern(
        &mut self,
        alternatives: &[Pattern],
        ty: &Ty,
        names: &mut HashSet<String>,
    ) -> Fallible<()> {
        // The names bound by the first alternative, with their types and
        // declarations, and every name of the pattern seen so far.
        type Bound = Vec<(String, Ty, Span)>;
        let mut first: Option<(Bound, HashSet<String>)> = None;
        for alt in alternatives {
            let start = self.locals.len();
            let mut seen = names.clone();
            self.pattern(alt, ty, &mut seen)?;
            let bound: Bound = self.locals[start..]
                .iter()
                .map(|(n, t, _, s)| (n.clone(), t.clone(), *s))
                .collect();
            let Some((expected, _)) = &first else {
                first = Some((bound, seen));
                continue;
            };
            for (name, _, _) in expected {
                if !bound.iter().any(|(n, _, _)| n == name) {
                    return Err(Diagnostic::new(
                        "SHK-M004",
                        alt.span,
                        format!(
                            "variable '{name}' is bound by the first alternative of this or-pattern but not by this one; bind it in every alternative or use _ in all of them"
                        ),
                    ));
                }
            }
            for (name, actual, span) in &bound {
                let Some((_, wanted, _)) = expected.iter().find(|(n, _, _)| n == name) else {
                    return Err(Diagnostic::new(
                        "SHK-M004",
                        *span,
                        format!(
                            "variable '{name}' is not bound by the first alternative of this or-pattern; every alternative must bind the same names"
                        ),
                    ));
                };
                if !self.inf.try_unify(wanted, actual) {
                    return Err(Diagnostic::new(
                        "SHK-T001",
                        *span,
                        format!(
                            "variable '{name}' has type {} in the first alternative of this or-pattern but {} here",
                            self.inf.resolve(wanted),
                            self.inf.resolve(actual)
                        ),
                    ));
                }
            }
            self.locals.truncate(start);
        }
        if let Some((_, seen)) = first {
            *names = seen;
        }
        Ok(())
    }

    fn pattern(&mut self, pat: &Pattern, ty: &Ty, names: &mut HashSet<String>) -> Fallible<()> {
        match &pat.kind {
            PatKind::Wild => {}
            PatKind::Bind(n) => {
                unique(names, n)?;
                self.bind(n, ty.clone(), false);
            }
            PatKind::Lit(l) => self.literal_pattern(l, ty, pat.span)?,
            PatKind::Variant(n, fields) if n.text.starts_with('.') => {
                self.implicit_dot_pattern_variant(pat, n, fields, ty, names)?;
            }
            PatKind::Variant(n, fields) => {
                let (owner, params) = self.globals.constructor(n, &mut self.inf, fields.len())?;
                self.inf.unify(ty, &owner, pat.span)?;
                arity(n, params.len(), fields.len())?;
                for (p, t) in fields.iter().zip(params) {
                    self.pattern(p, &self.inf.resolve(&t), names)?;
                }
            }
            PatKind::Or(alternatives) => self.or_pattern(alternatives, ty, names)?,
            PatKind::Struct(n, fields, rest) if n.text.starts_with('.') => {
                self.implicit_dot_pattern_struct(pat, n, fields, *rest, ty, names)?;
            }
            PatKind::Struct(n, fields, rest) => self.struct_pattern(n, fields, *rest, ty, names)?,
            PatKind::Range(lo, hi, _) => {
                self.pattern(lo, ty, names)?;
                self.pattern(hi, ty, names)?;
                range_bounds(pat)?;
            }
            PatKind::Slice(prefix, rest, suffix) => {
                let item = self.inf.fresh();
                let array = Ty::Array(Box::new(item.clone()));
                if !self.inf.try_unify(ty, &array) {
                    return Err(Diagnostic::new(
                        "SHK-T001",
                        pat.span,
                        format!(
                            "a slice pattern matches an Array, but the value is {}",
                            self.inf.resolve(ty)
                        ),
                    ));
                }
                for p in prefix.iter().chain(suffix) {
                    self.pattern(p, &self.inf.resolve(&item), names)?;
                }
                if let Some(rest) = rest {
                    self.pattern(rest, &self.inf.resolve(&array), names)?;
                }
            }
            PatKind::StrPrefix(_, rest) => {
                if !self.inf.try_unify(ty, &Ty::String) {
                    return Err(Diagnostic::new(
                        "SHK-T001",
                        pat.span,
                        format!(
                            "a string prefix pattern matches a String, but the value is {}",
                            self.inf.resolve(ty)
                        ),
                    ));
                }
                self.pattern(rest, &Ty::String, names)?;
            }
            PatKind::At(n, inner) => {
                unique(names, n)?;
                // The whole value and its parts are both bound.
                if !inner.bindings().is_empty() && !self.globals.affine.is_empty() {
                    self.inf.copy_required.push((
                        ty.clone(),
                        n.span,
                        "a value bound by `name @ pattern` that also binds its parts must be copyable",
                    ));
                }
                self.bind(n, ty.clone(), false);
                self.pattern(inner, ty, names)?;
            }
        }
        Ok(())
    }

    /// `S { f: p, g, .. }` (ADR 0118): each listed field once, every field
    /// unless `..` ends the pattern, with the field types of the struct.
    fn struct_pattern(
        &mut self,
        n: &Name,
        fields: &[(Name, Pattern)],
        rest: bool,
        ty: &Ty,
        names: &mut HashSet<String>,
    ) -> Fallible<()> {
        if !self.globals.records.contains_key(&n.text) {
            return Err(Diagnostic::new(
                "SHK-T001",
                n.span,
                format!(
                    "'{}' is not a struct; a struct pattern names a struct, as in P {{ x, y: 0, .. }}",
                    display_name(&n.text)
                ),
            ));
        }
        let owner = self.globals.instantiate(&n.text, &mut self.inf);
        self.inf.unify(ty, &owner, n.span)?;
        let owner = self.inf.resolve(&owner);
        let mut seen = HashSet::new();
        for (field, p) in fields {
            if !seen.insert(field.text.clone()) {
                return Err(Diagnostic::new(
                    "SHK-N002",
                    field.span,
                    format!("field '{}' appears twice in this pattern", field.text),
                ));
            }
            let field_ty = if field.text == "@inner"
                && let Ty::Named(record, _) = &owner
                && let Some(r) = self.globals.records.get(record)
                && r.len() == 1
                && let Some(inner_ty) = r.get("@inner")
            {
                self.globals.specialize(&owner, inner_ty)
            } else {
                self.field_type(&owner, field)?
            };
            self.field_reference(&owner, field, &field_ty);
            self.pattern(p, &self.inf.resolve(&field_ty), names)?;
        }
        if !rest
            && let Some(missing) = self
                .globals
                .record_order
                .get(&n.text)
                .into_iter()
                .flatten()
                .find(|k| !seen.contains(*k))
        {
            return Err(Diagnostic::new(
                "SHK-T002",
                n.span,
                format!(
                    "this pattern does not list field '{missing}' of {}; match it or end the pattern with '..'",
                    display_name(&n.text).replace('@', ".")
                ),
            ));
        }
        Ok(())
    }

    fn binary(&mut self, op: &str, left: &Expr, right: &Expr, hint: Option<&Ty>) -> Fallible<Ty> {
        // A short-circuit can skip the right operand, never the left one.
        if matches!(op, "&&" | "||") {
            let lhs = self.expect(left, &Ty::Bool)?;
            // A binding the right operand moves or assigns again stays as the
            // left operand left it when the right side is skipped: a value
            // moved on either path counts as moved afterwards.
            let skipped = self.moved.clone();
            self.expect(right, &Ty::Bool)?;
            self.moved.extend(skipped);
            return Ok(lhs);
        }
        let here = self.site.take();
        if op == "??" {
            return self.nullish_coalesce(left, right, hint, here);
        }
        if op == "in" {
            return self.membership_in(left, right, here);
        }
        // An array literal operand takes the shape of a vector or matrix on
        // the other side (`v + [1.0, 0.0]`, ADR 0107).
        let literal = |e: &Expr| matches!(e.kind, ExprKind::Array(_));
        // An unsuffixed integer literal takes the fixed width of the other
        // operand (`x == 3`, `x + 1` with `x: U8`), range-checked as in
        // `let x: U8 = 3` (ADR 0124).
        // `0i64` keeps its written type (Program::suffixed).
        let suffixed = &self.globals.suffixed;
        let unsuffixed = |e: &Expr| {
            matches!(e.kind, ExprKind::Lit(Literal::Int(_)))
                && !suffixed.contains(&(e.span.file, e.span.end))
        };
        let integer = |e: &Expr| match &e.kind {
            ExprKind::Unary(op, inner) => op == "-" && unsuffixed(inner),
            _ => unsuffixed(e),
        };
        let (a, b) = if ergonomics::is_implicit_dot(left) && !ergonomics::is_implicit_dot(right) {
            let b = self.expr(right)?;
            self.hint = Some(self.inf.resolve(&b));
            (self.expr(left)?, b)
        } else if literal(left) && !literal(right) {
            let b = self.expr(right)?;
            (self.shaped_operand(left, &b)?, b)
        } else if integer(left) && !integer(right) && !literal(right) {
            let b = self.expr(right)?;
            if let fixed @ Ty::Fixed(_) = self.inf.resolve(&b) {
                self.hint = Some(fixed);
            }
            (self.expr(left)?, b)
        } else {
            let a = self.expr(left)?;
            if ergonomics::is_implicit_dot(right) {
                self.hint = Some(self.inf.resolve(&a));
            } else if integer(right)
                && let fixed @ Ty::Fixed(_) = self.inf.resolve(&a)
            {
                self.hint = Some(fixed);
            }
            let b = self.shaped_operand(right, &a)?;
            (a, b)
        };
        // A user type's operator trait (ADR 0104) applies before the
        // built-in element-by-element lifting, which never sees user types.
        if let Some(result) = self.trait_binary(op, left, right, &a, &b, here)? {
            return Ok(result);
        }
        // Arrays, vectors and matrices combine element by element (ADR 0107).
        if elementwise::lifted(op) {
            let (ra, rb) = (self.inf.resolve(&a), self.inf.resolve(&b));
            if elementwise::container(&ra) || elementwise::container(&rb) {
                if ra == Ty::Never || rb == Ty::Never {
                    return Ok(Ty::Never);
                }
                return self.lift(op, &ra, &rb, right.span);
            }
        }
        // A temperature written in Celsius or Fahrenheit is a point on a
        // shifted scale: scaling it has no physical meaning (#190).
        if matches!(op, "*" | "/" | "**") {
            for (ty, side) in [(&a, left), (&b, right)] {
                if let Ty::Numeric(Numeric::Quantity(d)) = ty
                    && let Some(unit) = d.origin
                {
                    return Err(shifted_temperature(unit, side.span));
                }
            }
        }
        // A tensor combines with an F64 scalar element by element (#222).
        // Only the commutative operators take the scalar on the left, so the
        // result never depends on operand order.
        let tensor = |t: &Ty| matches!(t, Ty::Numeric(Numeric::Tensor(..)) | Ty::Shape(..));
        if tensor(&a) && b == Ty::F64 && matches!(op, "+" | "-" | "*" | "/") {
            return Ok(a);
        }
        if a == Ty::F64 && tensor(&b) {
            if matches!(op, "+" | "*") {
                return Ok(b);
            }
            if matches!(op, "-" | "/") {
                return Err(Diagnostic::new(
                    "SHK-T009",
                    left.span,
                    format!(
                        "cannot compute F64 {op} {b}; write the tensor on the left, as in t * -1.0 + k"
                    ),
                ));
            }
        }
        if let Ty::Numeric(Numeric::Quantity(x)) = &a {
            if op == "**" {
                return quantity_power(*x, right);
            }
            if matches!(op, "+" | "-")
                && let Ty::Numeric(Numeric::Quantity(y)) = &b
            {
                let dim = x.combine(op, *y).ok_or_else(|| {
                    // Celsius and Fahrenheit are Kelvin temperatures with an
                    // offset; the type keeps only the dimension.
                    let message = if x.absolute && y.absolute && op == "+" {
                        format!("cannot add two temperatures ({} + {}); subtract them for a temperature difference, or add a DeltaKelvin, DeltaCelsius or DeltaFahrenheit", x.written(), y.written())
                    } else if !x.absolute && y.absolute && op == "-" {
                        format!("cannot subtract a temperature from a temperature difference ({} - {}); write temperature - difference", x.written(), y.written())
                    } else {
                        format!("incompatible quantities: {} {op} {}", x.written(), y.written())
                    };
                    Diagnostic::new("SHK-T010", right.span, message)
                })?;
                return Ok(Ty::Numeric(Numeric::Quantity(dim)));
            }
        }
        if matches!(op, "*" | "/") {
            match (&a, &b) {
                (Ty::Numeric(x), Ty::Numeric(y))
                    if !matches!(x, Numeric::Tensor(..)) && !matches!(y, Numeric::Tensor(..)) =>
                {
                    let result = x.product(op, y).ok_or_else(|| {
                        Diagnostic::new("SHK-T010", right.span, "dimension exponent overflow")
                    })?;
                    return Ok(Ty::Numeric(result));
                }
                (Ty::Numeric(Numeric::Quantity(_) | Numeric::Complex(_)), Ty::F64) => return Ok(a),
                (Ty::F64, Ty::Numeric(Numeric::Quantity(_) | Numeric::Complex(_))) if op == "*" => {
                    return Ok(b);
                }
                // `1.0 / r` has the inverse dimension (1/Ohm).
                (Ty::F64, Ty::Numeric(y @ Numeric::Quantity(_))) => {
                    let one = Numeric::Quantity(Dimension::named("One").expect("unit One"));
                    let result = one.product(op, y).ok_or_else(|| {
                        Diagnostic::new("SHK-T010", right.span, "dimension exponent overflow")
                    })?;
                    return Ok(Ty::Numeric(result));
                }
                _ => {}
            }
        }
        if let (Ty::Numeric(x), Ty::Numeric(y)) = (&a, &b)
            && x != y
        {
            let code = if matches!(x, Numeric::Tensor(..)) || matches!(y, Numeric::Tensor(..)) {
                "SHK-T009"
            } else {
                "SHK-T010"
            };
            return Err(Diagnostic::new(
                code,
                right.span,
                format!("incompatible numeric types: {x} and {y}"),
            ));
        }
        let diverges = a == Ty::Never || b == Ty::Never;
        // `o + 1` with `o: Option[Int]` (ADR 0150).
        wrapped_arithmetic(op, &a, &b, left, right)?;
        // `"n=" + 1`: text joins text only.
        let text = op == "+" && (a == Ty::String) != (b == Ty::String);
        let ty = self.join(a, b, right.span).map_err(|d| {
            if text && d.code == "SHK-T001" {
                Diagnostic {
                    message: d.message
                        + "; convert the other operand with .to_string(), or use format(\"{}{}\", a, b)",
                    ..d
                }
            } else {
                d
            }
        })?;
        if ty == Ty::Never {
            return Ok(ty);
        }
        if let Some(result) = exact_operator(op, &ty, right.span) {
            let result = result?;
            return Ok(if diverges { Ty::Never } else { result });
        }
        let result = match op {
            "==" | "!=" => {
                self.comparisons.push((left.span, ty));
                Ty::Bool
            }
            "<" | "<=" | ">" | ">=" if comparable(&ty) => Ty::Bool,
            "..<" | "..=" if matches!(ty, Ty::Int | Ty::Fixed(_) | Ty::Char) => {
                Ty::Iterator(Box::new(ty))
            }
            "&" | "|" | "^" | "<<" | ">>" if matches!(ty, Ty::Int | Ty::Fixed(_)) => ty,
            "**" if matches!(ty, Ty::Int | Ty::F64) => ty,
            "+" if ty == Ty::String => ty,
            "+" | "-" if matches!(ty, Ty::Numeric(_) | Ty::Shape(..)) => ty,
            "*" | "/" if matches!(ty, Ty::Numeric(Numeric::Tensor(..)) | Ty::Shape(..)) => ty,
            "+" | "-" | "*" | "/" | "%" if ty.numeric() => ty,
            _ => return Err(invalid(left.span, op, &ty)),
        };
        Ok(if diverges { Ty::Never } else { result })
    }

    fn expr(&mut self, expr: &Expr) -> Fallible<Ty> {
        self.flow_expr(expr, None)
    }

    // Only statement positions have a resumable continuation. Operands,
    // guards, initializers, contracts and nested closures use expr() above.
    fn flow_expr(&mut self, expr: &Expr, item: Option<&Ty>) -> Fallible<Ty> {
        stacker::maybe_grow(256 * 1024, 2 * 1024 * 1024, || self.infer(expr, item))
    }

    /// Type- and purity-check a deferred `comptime { ... }` block (#450).
    /// Runs with no outer runtime locals, pure `effects {}`, non-async, and no
    /// outer loop targets, mapping effect/capture/unknown errors to `SHK-C001`.
    fn check_deferred_comptime(&mut self, expr: &Expr, hint: Option<Ty>) -> Fallible<Ty> {
        let outer_locals = std::mem::take(&mut self.locals);
        let outer_effects = std::mem::take(&mut self.effects);
        let outer_async = std::mem::replace(&mut self.asynchronous, false);
        let outer_loops = std::mem::take(&mut self.loops);
        let outer_deferred = std::mem::replace(&mut self.deferred, false);
        let outer_in_comptime = std::mem::replace(&mut self.in_comptime, true);
        self.hint = hint;
        let res = self.infer(expr, None);
        self.in_comptime = outer_in_comptime;
        self.deferred = outer_deferred;
        self.loops = outer_loops;
        self.asynchronous = outer_async;
        self.effects = outer_effects;
        self.locals = outer_locals;
        let ty = match res {
            Ok(ty) => ty,
            Err(mut d) => {
                if matches!(d.code, "SHK-E001" | "SHK-E002" | "SHK-N001" | "SHK-T004") {
                    d.code = "SHK-C001";
                }
                return Err(d);
            }
        };
        self.deferred_comptime_sites
            .push((traits::site(expr), expr.span, ty.clone()));
        Ok(ty)
    }

    fn infer(&mut self, expr: &Expr, item: Option<&Ty>) -> Fallible<Ty> {
        use ExprKind::*;
        let span = expr.span;
        let hint = match self.hint.take() {
            None if matches!(expr.kind, Method(..) | Apply(..)) => {
                self.conversion_targets.remove(&span)
            }
            hint => hint,
        };
        if !self.in_comptime
            && matches!(expr.kind, Block(..))
            && self.deferred_comptime.contains(&span)
        {
            return self.check_deferred_comptime(expr, hint);
        }
        if self.in_comptime {
            match &expr.kind {
                For(..) | Closure(_) | Return(_) | Try(_) => {
                    return Err(Diagnostic::new(
                        "SHK-C001",
                        span,
                        "this construct is not allowed directly inside a comptime block; move it into a pure function and call that function from comptime",
                    ));
                }
                Unary(op, _) if matches!(op.as_str(), "await" | "yield" | "defer" | "errdefer") => {
                    return Err(Diagnostic::new(
                        "SHK-C001",
                        span,
                        format!("'{op}' is not allowed inside a comptime block"),
                    ));
                }
                _ => {}
            }
        }
        let ty = match &expr.kind {
            Construct(spec, input, csv) => {
                let output = Ty::Numeric(spec.clone());
                match spec {
                    Numeric::Quantity(_) if !csv => {
                        self.expect(input, &Ty::F64)?;
                        output
                    }
                    Numeric::Tensor(_, shape) if *csv && shape.len() == 2 => {
                        self.expect(input, &Ty::String)?;
                        Ty::Result(Box::new(output), Box::new(Ty::String))
                    }
                    Numeric::Tensor(_, shape) if !csv => {
                        let size = shape.iter().product::<usize>();
                        if let Array(items) = &input.kind
                            && items.len() != size
                        {
                            return Err(Diagnostic::new(
                                "SHK-T009",
                                input.span,
                                format!("expected {size} elements, found {}", items.len()),
                            ));
                        }
                        self.expect(input, &Ty::Array(Box::new(Ty::F64)))?;
                        output
                    }
                    _ => {
                        return Err(Diagnostic::new(
                            "SHK-T009",
                            span,
                            "CSV requires a rank-2 tensor",
                        ));
                    }
                }
            }
            Lit(Literal::Int(n)) => self.integer_literal(*n, span, hint.as_ref())?,
            Lit(l) => Ty::of(l),
            Var(n) if n.text.starts_with('.') => self.implicit_dot_var(expr, n, hint.as_ref())?,
            Var(n) if n.text.starts_with('?') => {
                let ty = self.inf.fresh();
                self.holes.push(Hole {
                    name: n.text[1..].to_owned(),
                    span: n.span,
                    ty: ty.clone(),
                });
                ty
            }
            Var(n) => match self.lookup(n)? {
                None if let Some((span, ty)) = self.globals.operations.get(&n.text) => {
                    self.definitions.insert(n.span, *span);
                    ty.clone()
                }
                None if n.text.contains("@@const#")
                    && self.globals.functions.contains_key(&n.text) =>
                {
                    self.associated_const_call(n, hint.as_ref(), Some((traits::site(expr), span)))?
                }
                None if self.globals.functions.contains_key(&n.text) => {
                    let sig = &self.globals.functions[&n.text];
                    if !sig.function.asynchronous
                        && sig.function.effects.tail.is_none()
                        && sig
                            .function
                            .params
                            .iter()
                            .any(|(p, _)| p.text.starts_with('@'))
                    {
                        self.ghost_reference(n, sig.function, true)?;
                        self.definitions.insert(n.span, sig.function.name.span);
                        return self.witnessed_value(n, traits::site(expr), None);
                    }
                    if sig.function.asynchronous || sig.function.effects.tail.is_some() {
                        return Err(Diagnostic::new(
                            "SHK-E001",
                            n.span,
                            "async and effect-polymorphic functions require direct calls",
                        ));
                    }
                    self.ghost_reference(n, sig.function, true)?;
                    self.definitions.insert(n.span, sig.function.name.span);
                    sig.instantiate(&mut self.inf, n.span, &[])
                }
                Some((ty, _)) => ty,
                None if matches!(
                    n.text.as_str(),
                    "Int.MIN" | "Int.MAX" | "I64.MIN" | "I64.MAX"
                ) =>
                {
                    Ty::Int
                }
                None if matches!(n.text.as_str(), "F64.PI" | "F64.E") => Ty::F64,
                None if let Some(limit) = shiki_syntax::float_limit(&n.text) => Ty::of(&limit),
                None if let Some(x) = self.globals.fixed_limit(&n.text) => Ty::Fixed(x.width()),
                None if let Some(ty) = self.associated_const_var(
                    n,
                    hint.as_ref(),
                    Some((traits::site(expr), span)),
                )? =>
                {
                    ty
                }
                None => {
                    let (owner, fields) = self
                        .globals
                        .constructor(n, &mut self.inf, 0)
                        .map_err(|d| self.suggest_name(d, n))?;
                    self.globals.check_constructor(&owner, n.span)?;
                    self.record_layouts.constructor(n);
                    let is_struct_variant = fields.len() == 1
                        && matches!(
                            &fields[0],
                            Ty::Named(rec, _)
                                if rec != TUPLE
                                    && rec.rsplit("::").next().is_some_and(|s| s.contains('@'))
                        );
                    if fields.is_empty() {
                        owner
                    } else if is_struct_variant {
                        arity(n, fields.len(), 0)?;
                        owner
                    } else {
                        self.record_layouts.ctor_values.insert(n.span);
                        Ty::Function(fields, Box::new(owner), EffectRow::default())
                    }
                }
            },
            Call(name, args) => {
                self.site = Some((traits::site(expr), span));
                self.call(name, args, hint.as_ref())?
            }
            Closure(c) => self.closure_value(expr, c, hint.as_ref())?,
            // `b.map[String](f)`: a method call with explicit type
            // arguments (ADR 0150).
            Apply(f, args)
                if let Some(ty) = self.explicit_method(expr, f, args, hint.as_ref())? =>
            {
                ty
            }
            Apply(f, args) => {
                let ty = self.expr(f)?;
                self.apply(
                    &Name {
                        public: false,
                        text: "function".into(),
                        span: f.span,
                    },
                    ty,
                    args,
                )?
            }
            Method(base, name, args) => {
                self.site = Some((traits::site(expr), span));
                self.method(base, name, args, hint.as_ref())
                    .map_err(|d| self.module_hint(d, expr))?
            }
            Array(items) if let Some(Ty::Sized(item, dims)) = &hint => {
                self.sized_literal(items, item, dims, span)?
            }
            Array(items) => {
                // Each element of `[Circle {..}, Rect {..}]` enters the
                // expected element type on its own (ADR 0080).
                let element = match &hint {
                    Some(Ty::Array(element)) => *element.clone(),
                    _ => self.inf.fresh(),
                };
                let mut diverges = false;
                for item in items {
                    diverges |= self.expect(item, &element)? == Ty::Never;
                }
                if diverges {
                    Ty::Never
                } else {
                    Ty::Array(Box::new(self.inf.resolve(&element)))
                }
            }
            Index(base, index) => {
                // `id[String]` without a call names the instance of a generic
                // function as a value (ADR 0150).
                if let Some(ty) = self.generic_value(expr, base, index)? {
                    return Ok(ty);
                }
                // `f[String]` of a function without type parameters.
                if let (Var(f), Var(t)) = (&base.kind, &index.kind)
                    && t.text.starts_with(|c: char| c.is_ascii_uppercase())
                    && !self
                        .locals
                        .iter()
                        .any(|(n, ..)| *n == f.text || *n == t.text)
                    && self.globals.functions.contains_key(&f.text)
                {
                    let name = display_name(&f.text);
                    return Err(Diagnostic::new(
                        "SHK-T002",
                        index.span,
                        format!(
                            "{name} has no type parameters, so {name}[{}] names nothing; use {name} itself",
                            t.text
                        ),
                    ));
                }
                // `a[i, j]`: a list in brackets is only a list of type
                // arguments (ADR 0169).
                if let Some(items) = type_list(index) {
                    let what = match &base.kind {
                        Var(f)
                            if !self.locals.iter().any(|(n, ..)| *n == f.text)
                                && self.globals.functions.contains_key(&f.text) =>
                        {
                            let name = display_name(&f.text);
                            format!("{name} has no type parameters; remove the type arguments")
                        }
                        _ => format!(
                            "a list of {} items in brackets is a list of type arguments, which only a generic function, type or method takes; an index is a single expression (write `a[i][j]` for an array of arrays)",
                            items.len()
                        ),
                    };
                    return Err(Diagnostic::new("SHK-T002", index.span, what));
                }
                let ty = self.expr(base)?;
                let custom =
                    self.trait_index(base, index, &ty, Some((traits::site(expr), span)))?;
                match self.inf.resolve(&ty) {
                    _ if let Some(output) = custom => output,
                    Ty::EnumMap(key, val) => {
                        let idx = self.expect(index, &key)?;
                        if idx == Ty::Never { Ty::Never } else { *val }
                    }
                    // `xs[i]` of a struct of arrays reassembles the row.
                    // `v[i]` reads an element of a view, and a character of
                    // a text view (ADR 0252).
                    Ty::Array(t) | Ty::Soa(t) | Ty::Slice(t) => {
                        let idx = self.expect(index, &Ty::Int)?;
                        if idx == Ty::Never { Ty::Never } else { *t }
                    }
                    Ty::StrView => {
                        let idx = self.expect(index, &Ty::Int)?;
                        if idx == Ty::Never {
                            Ty::Never
                        } else {
                            Ty::Char
                        }
                    }
                    Ty::Never => {
                        self.expect(index, &Ty::Int)?;
                        Ty::Never
                    }
                    // A matrix row is a vector (ADR 0107).
                    Ty::Sized(t, dims) => {
                        let idx = self.expect(index, &Ty::Int)?;
                        if idx == Ty::Never {
                            Ty::Never
                        } else {
                            sized_item(*t, dims)
                        }
                    }
                    Ty::Iterator(_) => {
                        self.expect(index, &Ty::Int)?;
                        return Err(Diagnostic::new(
                            "SHK-T001",
                            base.span,
                            format!(
                                "indexing is not defined for {ty}; use .nth(i), \
                                 or .collect() to materialize an Array"
                            ),
                        ));
                    }
                    resolved @ (Ty::Map(..) | Ty::Set(_) | Ty::String) => {
                        let hint = match resolved {
                            Ty::Map(..) => "use .get(key), which returns an Option",
                            Ty::Set(_) => "use .contains(item)",
                            _ => "use .get(i) for a character or .substring(start, end)",
                        };
                        return Err(Diagnostic::new(
                            "SHK-T001",
                            base.span,
                            format!("{resolved} does not support indexing; {hint}"),
                        ));
                    }
                    _ => {
                        self.expect(index, &Ty::Int)?;
                        return Err(invalid(base.span, "[]", &ty));
                    }
                }
            }
            Update(n, fields, base) => {
                // `Rect { w: 5, ..r }` names the hidden record of a record
                // variant (ADR 0120), which has no update.
                if let Some(at) = n.text.rfind('@').filter(|&i| i > 0) {
                    let owner = display_name(&n.text[..at]);
                    let variant = format!("{owner}.{}", &n.text[at + 1..]);
                    return Err(Diagnostic::new(
                        "SHK-T001",
                        base.span,
                        format!(
                            "a record variant has no `..base` update: the base is a {owner}, whose variant is known only to a match; take the fields with a pattern (`{variant} {{ .. }} => ...`) and build a new {variant} {{ .. }}"
                        ),
                    ));
                }
                self.record_construction(&n.text, n.span)?;
                let record = self
                    .globals
                    .records
                    .get(&n.text)
                    .ok_or_else(|| unknown(n))?;
                let owner = if n.type_args.is_empty() {
                    self.globals.instantiate(&n.text, &mut self.inf)
                } else {
                    self.globals.ty(
                        &Type::Named(n.name.clone(), n.type_args.clone()),
                        self.scope,
                    )?
                };
                // Same order as evaluation: the listed fields, then the base.
                let mut seen = HashSet::new();
                let mut diverges = false;
                for (field, value) in fields {
                    unique(&mut seen, field)?;
                    let expected = self.field_type(&owner, field)?;
                    self.field_reference(&owner, field, &expected);
                    diverges |= self.expect(value, &expected)? == Ty::Never;
                }
                // The base supplies every other field, so this module must be
                // allowed to spell each of them in a literal.
                if let Some(hidden) = record
                    .keys()
                    .filter(|k| !seen.contains(*k))
                    .filter(|k| self.globals.private_field(&n.text, k, base.span))
                    .min()
                {
                    return Err(Diagnostic::new(
                        "SHK-N004",
                        base.span,
                        format!(
                            "a struct update cannot copy the private field '{hidden}' of {}",
                            display_name(&n.text)
                        ),
                    ));
                }
                diverges |= self.expect(base, &owner)? == Ty::Never;
                if diverges {
                    Ty::Never
                } else {
                    self.inf.resolve(&owner)
                }
            }
            Struct(n, fields) | Validated(n, fields)
                if matches!(expr.kind, Struct(..))
                    && n.text == "EnumMap"
                    && !self.globals.has_type_name(&n.text) =>
            {
                self.enum_map_literal(n, fields, span, hint.as_ref())?
            }
            DefaultStruct(n, fields) => {
                self.record_construction(&n.text, n.span)?;
                let record = self
                    .globals
                    .records
                    .get(&n.text)
                    .ok_or_else(|| unknown(n))?;
                let mut seen = HashSet::new();
                let mut diverges = false;
                let owner = if n.type_args.is_empty() {
                    self.globals.instantiate(&n.text, &mut self.inf)
                } else {
                    self.globals.ty(
                        &Type::Named(n.name.clone(), n.type_args.clone()),
                        self.scope,
                    )?
                };
                if let Some(expected @ Ty::Named(record, _)) = &hint
                    && *record == n.text
                {
                    self.inf.try_unify(expected, &owner);
                }
                let mut elaborated_fields = Vec::with_capacity(record.len());
                for (field, value) in fields {
                    unique(&mut seen, field)?;
                    let expected = self.field_type(&owner, field)?;
                    self.field_reference(&owner, field, &expected);
                    diverges |= self.expect(value, &expected)? == Ty::Never;
                    elaborated_fields.push((field.clone(), self.elaborated(value)));
                }
                self.record_obligations(&n.text, &owner, n.span);
                let order = self
                    .globals
                    .record_order
                    .get(&n.text)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let defaults = self.globals.record_defaults.get(&n.text);
                if let Some(hidden) = order
                    .iter()
                    .filter(|k| !seen.contains(*k))
                    .find(|k| self.globals.private_field(&n.text, k, span))
                {
                    return Err(Diagnostic::new(
                        "SHK-N004",
                        span,
                        format!(
                            "cannot construct {} with '..' because field '{hidden}' is private",
                            display_name(&n.text)
                        ),
                    ));
                }
                if let Some(missing) = order
                    .iter()
                    .filter(|k| !seen.contains(*k))
                    .find(|k| !defaults.is_some_and(|d| d.contains(*k)))
                {
                    return Err(Diagnostic::new(
                        "SHK-T002",
                        span,
                        format!(
                            "missing required field '{missing}' of {} (no default value declared)",
                            display_name(&n.text)
                        ),
                    ));
                }
                let synth = traits::at_end(span);
                for field_name in order.iter().filter(|k| !seen.contains(*k)) {
                    let helper = format!("{}@default${field_name}", n.text);
                    let call_expr = Expr {
                        span: synth,
                        kind: ExprKind::Call(
                            Callee {
                                name: Name {
                                    public: false,
                                    text: helper,
                                    span: synth,
                                },
                                type_args: vec![],
                            },
                            vec![],
                        ),
                    };
                    elaborated_fields.push((
                        Name {
                            public: false,
                            text: field_name.clone(),
                            span: synth,
                        },
                        call_expr,
                    ));
                }
                self.rewrites.insert(
                    traits::site(expr),
                    Expr {
                        span,
                        kind: ExprKind::Struct(n.clone(), elaborated_fields),
                    },
                );
                if diverges {
                    Ty::Never
                } else {
                    self.inf.resolve(&owner)
                }
            }
            Struct(n, fields) if n.name.text.starts_with('.') => {
                self.implicit_dot_struct(expr, n, fields, hint.as_ref())?
            }
            Struct(n, fields) | Validated(n, fields) => {
                // Only a checked constructor emits Validated literals.
                if matches!(expr.kind, Struct(..)) {
                    self.record_construction(&n.text, n.span)?;
                }
                let record = self
                    .globals
                    .records
                    .get(&n.text)
                    .ok_or_else(|| unknown(n))?;
                let mut seen = HashSet::new();
                let mut diverges = false;
                // Self literals and checked constructors carry their full,
                // rigid arguments. Ordinary literals infer fresh arguments.
                let owner = if n.type_args.is_empty() {
                    self.globals.instantiate(&n.text, &mut self.inf)
                } else {
                    self.globals.ty(
                        &Type::Named(n.name.clone(), n.type_args.clone()),
                        self.scope,
                    )?
                };
                // `Holder { item: Circle {..} }` may fill a Holder[dyn Shape].
                if let Some(expected @ Ty::Named(record, _)) = &hint
                    && *record == n.text
                {
                    self.inf.try_unify(expected, &owner);
                }
                for (field, value) in fields {
                    unique(&mut seen, field)?;
                    let expected = self.field_type(&owner, field)?;
                    self.field_reference(&owner, field, &expected);
                    diverges |= self.expect(value, &expected)? == Ty::Never;
                }
                if let Some(missing) = record.keys().filter(|k| !seen.contains(*k)).min() {
                    return Err(Diagnostic::new(
                        "SHK-T002",
                        span,
                        format!("missing field '{missing}'"),
                    ));
                }
                self.record_obligations(&n.text, &owner, n.span);
                self.record_layouts.add(n, fields);
                if diverges {
                    Ty::Never
                } else {
                    self.inf.resolve(&owner)
                }
            }
            Field(base, field) => {
                if let Try(inner) = &base.kind {
                    match self.optional_field(expr, base, inner, field)? {
                        Ok(result_ty) => result_ty,
                        Err(ty) => {
                            let field_ty = self
                                .field_type(&ty, field)
                                .map_err(|d| self.module_hint(d, expr))?;
                            self.field_reference(&ty, field, &field_ty);
                            field_ty
                        }
                    }
                } else if let Var(owner) = &base.kind
                    && let Some(ty) = self.associated_const(
                        owner,
                        field,
                        hint.as_ref(),
                        Some((traits::site(expr), span)),
                    )?
                {
                    ty
                } else {
                    if let Var(n) = &base.kind
                        && self.copyable_field(n, field)
                    {
                        self.peek = Some(n.span);
                    }
                    let ty = self.expr(base).map_err(|d| self.module_hint(d, expr));
                    self.peek = None;
                    let ty = ty?;
                    let field_ty = self
                        .field_type(&ty, field)
                        .map_err(|d| self.module_hint(d, expr))?;
                    self.field_reference(&ty, field, &field_ty);
                    field_ty
                }
            }
            Unary(op, v) if op == "yield" => {
                let Some(expected) = item else {
                    return Err(Diagnostic::new(
                        "SHK-T005",
                        span,
                        "yield requires a statement in a generator body",
                    ));
                };
                if self.expect(v, expected)? == Ty::Never {
                    Ty::Never
                } else {
                    Ty::Unit
                }
            }
            Unary(op, v) if op == "defer" || op == "errdefer" => {
                if self.contract {
                    return Err(Diagnostic::new(
                        "SHK-T005",
                        span,
                        format!("{op} in contract"),
                    ));
                }
                let outer_loops = std::mem::take(&mut self.loops);
                let deferred = std::mem::replace(&mut self.deferred, true);
                // The body runs only when the block exits: an assignment in
                // it cannot make a moved binding usable in the statements
                // before then, while its moves still count from here.
                let before = self.moved.clone();
                let reserved = self.pending.clone();
                self.expect(v, &Ty::Unit)?;
                // Every binding the body consumes stays moved from here on.
                let consumed: Vec<Span> = self.pending.difference(&reserved).copied().collect();
                self.moved.extend(consumed);
                self.moved.extend(before);
                self.deferred = deferred;
                self.loops = outer_loops;
                Ty::Unit
            }
            Unary(op, v) if op == "await" => {
                if self.task_closure {
                    return Err(Diagnostic::new(
                        "SHK-E002",
                        span,
                        "a Task.all worker closure cannot await: Task.all starts the task its body names; await inside the async fn it calls",
                    ));
                }
                if !self.asynchronous {
                    return Err(Diagnostic::new(
                        "SHK-E002",
                        span,
                        "await requires an async fn",
                    ));
                }
                self.require("Async", span)?;
                self.task(v, true)?
            }
            Unary(op, v) if op == "~" => {
                // `let mask: U8 = ~0x0f` complements a U8 literal.
                self.hint = hint.clone().filter(|t| matches!(t, Ty::Fixed(_)));
                let t = self.expr(v)?;
                if !matches!(t, Ty::Int | Ty::Fixed(_) | Ty::Never) {
                    return Err(invalid(span, op, &t));
                }
                t
            }
            Unary(op, v) if op == "!" => {
                if self.expect(v, &Ty::Bool)? == Ty::Never {
                    Ty::Never
                } else {
                    Ty::Bool
                }
            }
            Unary(op, v) => {
                let t = self.expr(v)?;
                let neg = if op == "-" {
                    self.trait_neg(v, &t, Some((traits::site(expr), span)))?
                } else {
                    None
                };
                let resolved = self.inf.resolve(&t);
                if let Some(output) = neg {
                    output
                } else if op == "-" && elementwise::container(&resolved) {
                    // Negation maps over the elements (ADR 0107).
                    let item = elementwise::leaf(&resolved);
                    if !elementwise::scalar(item) || !item.negatable() {
                        return Err(invalid(span, op, &t));
                    }
                    resolved
                } else {
                    if op == "-" && matches!(t, Ty::Var(_)) {
                        self.numeric_operands.push((span, t.clone()));
                    } else if !(t == Ty::Never || op == "-" && t.negatable()) {
                        return Err(invalid(span, op, &t));
                    }
                    t
                }
            }
            Binary(op, l, r) => {
                self.site = Some((traits::site(expr), span));
                self.binary(op, l, r, hint.as_ref())?
            }
            Block(stmts, tail) => {
                // A macro expansion's tail lies in the template, outside the
                // call; it keeps the type that the macro declares.
                let inside = |t: &Expr| {
                    t.span.file == span.file && span.start <= t.span.start && t.span.end <= span.end
                };
                let block_hint = hint.clone().filter(|_| tail.as_deref().is_some_and(inside));
                self.block(stmts, tail.as_deref(), item, block_hint)?
            }
            If(cond, yes, no) => {
                let cond_ty = self.expect(cond, &Ty::Bool)?;
                let before = self.moved.clone();
                // Both branches of a complete if enter the expected type.
                if no.is_some() {
                    self.hint.clone_from(&hint);
                }
                let a = self.flow_expr(yes, item)?;
                let yes_moves = std::mem::replace(&mut self.moved, before.clone());
                let (b, site) = if let Some(no) = no {
                    self.hint = hint.clone().or_else(|| {
                        let resolved = self.inf.resolve(&a);
                        (resolved != Ty::Never
                            && !matches!(resolved, Ty::Var(_))
                            && ergonomics::is_implicit_dot(no))
                        .then_some(resolved)
                    });
                    (self.flow_expr(no, item)?, no.span)
                } else {
                    (Ty::Unit, yes.span)
                };
                // Only paths reaching the continuation decide what is moved
                // there: a branch that diverges contributes nothing, and the
                // surviving branch's state stands alone, including bindings
                // it assigned again.
                if b == Ty::Never {
                    self.moved = if a == Ty::Never { before } else { yes_moves };
                } else if a != Ty::Never {
                    self.moved.extend(yes_moves);
                }
                let result = self.join(a, b, site)?;
                if cond_ty == Ty::Never {
                    Ty::Never
                } else {
                    result
                }
            }
            Break(label, _) | Continue(label) => {
                if !self.contract
                    && self.loops.is_empty()
                    && let Some(label) = label
                {
                    self.loop_target(Some(label))?;
                }
                if self.contract || self.loops.is_empty() {
                    let message = if self.contract {
                        "break and continue cannot appear in a contract"
                    } else if !self.closures.is_empty() {
                        "break and continue cannot leave a closure; the loop around it is not visible inside. Return a value from the closure, or use a for loop instead of the callback"
                    } else if self.deferred {
                        "break and continue cannot leave a defer block"
                    } else {
                        "break and continue must be inside a loop body (for, while or loop)"
                    };
                    return Err(Diagnostic::new("SHK-T005", span, message));
                }
                let target = self.loop_target(label.as_ref())?;
                if let Continue(_) = &expr.kind {
                    self.iteration_moves(target, span)?;
                }
                if let Break(_, value) = &expr.kind {
                    if matches!(self.loops[target].1, LoopTarget::Unit) && value.is_some() {
                        return Err(Diagnostic::new(
                            "SHK-T005",
                            span,
                            "only loop accepts a break value",
                        ));
                    }
                    let ty = match value {
                        Some(v) => self.expr(v)?,
                        None => Ty::Unit,
                    };
                    if let LoopTarget::Value(previous) = &self.loops[target].1 {
                        let joined = self.join(previous.clone(), ty, span)?;
                        self.loops[target].1 = LoopTarget::Value(joined);
                    }
                    let moved = self.moved.iter().copied();
                    self.loops[target].2.exits.extend(moved);
                    self.loops[target].2.breaks = true;
                }
                Ty::Never
            }
            For(pattern, items, spec, body) => {
                self.for_loop(pattern, items, spec, body, item, span)?
            }
            While(cond, spec, body) => self.while_loop(cond, spec, body, item, span)?,
            Match(value, arms) => self.match_expr(value, arms, &hint, item, span)?,
            Try(_) | Return(_) if self.task_closure => {
                return Err(Diagnostic::new(
                    "SHK-T005",
                    span,
                    "cannot return or propagate from a Task.all worker closure: its body is the task for one item; handle the error in the async fn it calls",
                ));
            }
            Try(_) | Return(_) if self.deferred => {
                return Err(Diagnostic::new(
                    "SHK-T005",
                    span,
                    "cannot return or propagate from defer",
                ));
            }
            Try(value) => self.try_operator(expr, value, span)?,
            Quantifier(_, name, annotation, body) => {
                if !(self.contract || self.asserting) || self.record_invariant {
                    return Err(Diagnostic::new(
                        "SHK-T005",
                        span,
                        "forall and exists are ghost expressions: use them only in requires, ensures, loop invariants and assert",
                    ));
                }
                let bound = self.globals.ty(annotation, self.scope)?;
                if !matches!(bound, Ty::Int | Ty::Bool) {
                    return Err(Diagnostic::new(
                        "SHK-T001",
                        name.span,
                        "quantified variables must be Int or Bool",
                    ));
                }
                // The body is a specification even inside assert: it must not
                // change executable state, because execution skips it.
                let base = self.locals.len();
                self.bind(name, bound, false);
                let before = std::mem::replace(&mut self.contract, true);
                let body_ty = self.expect(body, &Ty::Bool);
                self.contract = before;
                self.locals.truncate(base);
                body_ty?;
                Ty::Bool
            }
            Return(value) => {
                if self.contract {
                    return Err(Diagnostic::new("SHK-T005", span, "return in contract"));
                }
                if let Some(v) = value {
                    self.expect(v, &self.result.clone())?;
                } else {
                    self.inf.unify(&self.result, &Ty::Unit, span)?;
                }
                Ty::Never
            }
        };
        // The expression keeps its concrete type. Its context sees the
        // trait object it was coerced to (ADR 0080).
        self.types.push((span, ty.clone()));
        match hint {
            Some(target) => self.coerce(&target, ty, span),
            None => Ok(ty),
        }
    }

    /// `for` (kept out of `infer`, whose stack frame each nested
    /// expression repeats).
    #[inline(never)]
    fn for_loop(
        &mut self,
        pattern: &Pattern,
        items: &Expr,
        spec: &LoopSpec,
        body: &Expr,
        item: Option<&Ty>,
        span: Span,
    ) -> Fallible<Ty> {
        Ok({
            if self.ghost {
                return Err(Diagnostic::new(
                    "SHK-T005",
                    span,
                    "ghost functions cannot contain loops; use recursion with decreases",
                ));
            }
            let source = self.expr(items)?;
            let custom = self.trait_iterable(items, &source)?;
            let row;
            let element = match &source {
                _ if let Some(element) = &custom => element,
                Ty::Sized(t, dims) => {
                    row = sized_item(*t.clone(), dims.clone());
                    &row
                }
                Ty::Array(t)
                | Ty::Iterator(t)
                | Ty::Deque(t)
                | Ty::BinaryHeap(t)
                | Ty::Soa(t)
                | Ty::Slice(t)
                | Ty::Set(t)
                | Ty::EnumSet(t)
                | Ty::Map(t, _)
                | Ty::EnumMap(t, _) => t.as_ref(),
                // A text view yields its characters (ADR 0252).
                Ty::StrView => &Ty::Char,
                Ty::Never => &Ty::Never,
                _ => {
                    let hint = match &source {
                        Ty::String => "; use .chars() for its characters, .lines() or .split(sep)",
                        Ty::Option(_) => "; use if let Some(x) = ... or match",
                        Ty::Int => "; use a range such as 0..<n",
                        _ => "",
                    };
                    return Err(Diagnostic::new(
                        "SHK-T001",
                        items.span,
                        format!("cannot iterate over {source}{hint}"),
                    ));
                }
            };
            let base = self.locals.len();
            let previous = std::mem::replace(&mut self.repeat_base, base);
            let flow = self.loop_flow(base);
            self.bind_pattern(pattern, element)?;
            coverage::irrefutable(
                self.globals,
                self.literals,
                pattern,
                "for pattern must match every element",
            )?;
            self.loop_spec(spec)?;
            self.loops.push((
                spec.label.as_ref().map(|l| l.text.clone()),
                LoopTarget::Unit,
                flow,
            ));
            if self.expect_flow(body, &Ty::Unit, item)? != Ty::Never {
                self.iteration_moves(self.loops.len() - 1, span)?;
            }
            self.repeat_base = previous;
            let flow = self.loops.pop().map(|(.., flow)| flow).unwrap_or_default();
            self.moved = flow.entry;
            self.moved.extend(flow.exits);
            self.locals.truncate(base);
            if source == Ty::Never {
                Ty::Never
            } else {
                Ty::Unit
            }
        })
    }

    /// `match` (kept out of `infer`, whose stack frame each nested
    /// expression repeats).
    #[inline(never)]
    fn match_expr(
        &mut self,
        value: &Expr,
        arms: &[Arm],
        hint: &Option<Ty>,
        item: Option<&Ty>,
        span: Span,
    ) -> Fallible<Ty> {
        Ok({
            let ty = self.expr(value)?;
            let mut bodies = Vec::with_capacity(arms.len());
            let before = self.moved.clone();
            // The moves of the arms that finish; an arm may assign a
            // moved variable again (#255).
            let mut after: Option<HashSet<Span>> = None;
            let mut inferred_hint: Option<Ty> = None;
            for arm in arms {
                self.moved.clone_from(&before);
                let base = self.locals.len();
                self.bind_pattern(&arm.pattern, &ty)?;
                if let Some(g) = &arm.guard {
                    // A failed guard may rebind the same payload in the next arm.
                    let previous = std::mem::replace(&mut self.guard_base, self.locals.len());
                    self.expect(g, &Ty::Bool)?;
                    self.guard_base = previous;
                }
                self.hint = hint.clone().or_else(|| {
                    ergonomics::is_implicit_dot(&arm.body)
                        .then(|| inferred_hint.clone())
                        .flatten()
                });
                let body = self.flow_expr(&arm.body, item)?;
                if inferred_hint.is_none() && body != Ty::Never {
                    let resolved = self.inf.resolve(&body);
                    if !matches!(resolved, Ty::Var(_)) {
                        inferred_hint = Some(resolved);
                    }
                }
                if arm.let_else && body != Ty::Never {
                    return Err(Diagnostic::new(
                        "SHK-T005",
                        arm.body.span,
                        format!(
                            "the else block of let-else must diverge, but it can finish with {}; end it with return, break or continue (or a call that returns Never), or use match to supply a value",
                            self.inf.resolve(&body)
                        ),
                    ));
                }
                if body != Ty::Never {
                    let moves = std::mem::take(&mut self.moved);
                    after.get_or_insert_with(HashSet::new).extend(moves);
                }
                bodies.push((body, arm.body.span));
                self.locals.truncate(base);
            }
            self.moved = after.unwrap_or(before);
            // Join after all arms, so an arm that is a trait object
            // also draws in the arms before it.
            let result = self.join_all(bodies)?;
            // An uninhabited type (`Never`, an empty enum, or a product/sum
            // containing only uninhabited values) has no values: `match v { }`
            // covers them all and never finishes.
            let uninhabited = arms.is_empty() && self.is_uninhabited(&ty, &mut HashSet::new());
            if !uninhabited {
                if self.pattern_rewrites.is_empty() {
                    coverage::check(
                        self.globals,
                        self.literals,
                        arms,
                        span,
                        &mut self.redundant_arms,
                    )?;
                } else {
                    let elaborated: Vec<Arm> = arms
                        .iter()
                        .map(|a| Arm {
                            pattern: self.elaborated_pattern(&a.pattern),
                            ..a.clone()
                        })
                        .collect();
                    coverage::check(
                        self.globals,
                        self.literals,
                        &elaborated,
                        span,
                        &mut self.redundant_arms,
                    )?;
                }
            }
            if ty == Ty::Never || uninhabited {
                Ty::Never
            } else {
                result
            }
        })
    }

    fn is_uninhabited(&mut self, ty: &Ty, visited: &mut HashSet<String>) -> bool {
        match self.inf.resolve(ty) {
            Ty::Never => true,
            Ty::Result(ok, err) => {
                self.is_uninhabited(&ok, visited) && self.is_uninhabited(&err, visited)
            }
            Ty::Named(n, args) if n == TUPLE => {
                args.iter().any(|a| self.is_uninhabited(a, visited))
            }
            Ty::Named(n, args) => {
                if self.globals.enums.get(&n).is_some_and(Vec::is_empty) {
                    return true;
                }
                if !visited.insert(n.clone()) {
                    return false;
                }
                let result = if let Some(fields) = self.globals.records.get(&n) {
                    fields.values().any(|f| {
                        let specialized = self
                            .globals
                            .specialize(&Ty::Named(n.clone(), args.clone()), f);
                        self.is_uninhabited(&specialized, visited)
                    })
                } else if let Some(tags) = self.globals.enums.get(&n) {
                    tags.iter().all(|tag| {
                        self.globals.variants[tag].1.iter().any(|f| {
                            let specialized = self
                                .globals
                                .specialize(&Ty::Named(n.clone(), args.clone()), f);
                            self.is_uninhabited(&specialized, visited)
                        })
                    })
                } else {
                    false
                };
                visited.remove(&n);
                result
            }
            _ => false,
        }
    }

    /// `value?` (kept out of `infer`, whose stack frame each nested
    /// expression repeats).
    #[inline(never)]
    fn try_operator(&mut self, expr: &Expr, value: &Expr, span: Span) -> Fallible<Ty> {
        let t = self.expr(value)?;
        self.try_operator_checked(expr, value, t, span)
    }

    /// `value?` once `value` has already been type-checked to `t`.
    pub(super) fn try_operator_checked(
        &mut self,
        expr: &Expr,
        value: &Expr,
        t: Ty,
        span: Span,
    ) -> Fallible<Ty> {
        if self.task_closure {
            return Err(Diagnostic::new(
                "SHK-E002",
                span,
                "cannot use '?' inside a Task.all worker closure",
            ));
        }
        if self.deferred {
            return Err(Diagnostic::new(
                "SHK-T005",
                span,
                "cannot return or propagate from a defer block",
            ));
        }
        Ok(match (&t, &self.result.clone()) {
            (Ty::Option(inner), Ty::Option(_)) if !self.contract => *inner.clone(),
            (Ty::Result(inner, err), Ty::Result(_, outer)) if !self.contract => {
                match self.error_conversion(value, err, outer, span)? {
                    Some(converted) => {
                        let replacement = Expr {
                            span,
                            kind: ExprKind::Try(Box::new(converted)),
                        };
                        self.rewrites.insert(traits::site(expr), replacement);
                    }
                    None => self.inf.unify(outer, err, span)?,
                }
                *inner.clone()
            }
            _ => {
                return Err(Diagnostic::new(
                    "SHK-T005",
                    span,
                    "'?' requires matching Option or Result types in a function body",
                ));
            }
        })
    }

    /// `while` and `loop` (kept out of `infer`, whose stack frame each
    /// nested expression repeats).
    #[inline(never)]
    fn while_loop(
        &mut self,
        cond: &Expr,
        spec: &LoopSpec,
        body: &Expr,
        item: Option<&Ty>,
        span: Span,
    ) -> Fallible<Ty> {
        if self.ghost {
            return Err(Diagnostic::new(
                "SHK-T005",
                span,
                "ghost functions cannot contain loops; use recursion with decreases",
            ));
        }
        let previous = std::mem::replace(&mut self.repeat_base, self.locals.len());
        let flow = self.loop_flow(self.locals.len());
        let cond_ty = self.expect(cond, &Ty::Bool)?;
        // The loop ends after a test of the condition.
        let tested = self.moved.clone();
        self.loop_spec(spec)?;
        let target = if spec.form == LoopForm::Loop {
            LoopTarget::Value(Ty::Never)
        } else {
            LoopTarget::Unit
        };
        self.loops
            .push((spec.label.as_ref().map(|l| l.text.clone()), target, flow));
        if self.expect_flow(body, &Ty::Unit, item)? != Ty::Never {
            self.iteration_moves(self.loops.len() - 1, span)?;
        }
        self.repeat_base = previous;
        let frame = self.loops.pop();
        self.moved = tested;
        if let Some((.., flow)) = &frame {
            // An unconditional loop ends only at a break, so the states at
            // its breaks are all that reach the code after it.
            if spec.form == LoopForm::Loop && flow.breaks {
                self.moved.clone_from(&flow.exits);
            } else {
                self.moved.extend(flow.exits.iter().copied());
            }
        }
        Ok(match frame.map(|(_, target, _)| target) {
            _ if cond_ty == Ty::Never => Ty::Never,
            Some(LoopTarget::Value(result)) => result,
            _ => Ty::Unit,
        })
    }

    fn enum_map_literal(
        &mut self,
        n: &Callee,
        fields: &[(Name, Expr)],
        span: Span,
        hint: Option<&Ty>,
    ) -> Fallible<Ty> {
        let (mut enum_ty, mut val_ty) = match n.type_args.as_slice() {
            [e] => (
                Some(self.globals.ty(e, self.scope)?),
                match hint {
                    Some(Ty::EnumMap(_, v)) => *v.clone(),
                    _ => self.inf.fresh(),
                },
            ),
            [e, v] => (
                Some(self.globals.ty(e, self.scope)?),
                self.globals.ty(v, self.scope)?,
            ),
            [] => match hint {
                Some(Ty::EnumMap(e, v)) => {
                    let e = self.inf.resolve(e);
                    let inferred = if matches!(e, Ty::Var(_)) {
                        None
                    } else {
                        Some(e)
                    };
                    (inferred, *v.clone())
                }
                _ => (None, self.inf.fresh()),
            },
            _ => {
                return Err(Diagnostic::new(
                    "SHK-T002",
                    n.span,
                    "EnumMap expects at most two type arguments",
                ));
            }
        };
        if enum_ty.is_none()
            && let Some((first, _)) = fields.first()
        {
            if let Some((owner, _)) = first.text.split_once('.') {
                if self.globals.enums.contains_key(owner) {
                    enum_ty = Some(self.globals.instantiate(owner, &mut self.inf));
                } else {
                    return Err(Diagnostic::new(
                        "SHK-T002",
                        first.span,
                        format!("unknown enum '{}'", display_name(owner)),
                    ));
                }
            } else if let Some((owner, _)) = self.globals.variants.get(&first.text) {
                enum_ty = Some(self.globals.instantiate(owner, &mut self.inf));
            }
        }
        let Some(enum_ty) = enum_ty else {
            return Err(Diagnostic::new(
                "SHK-T003",
                span,
                "cannot infer enum type for EnumMap; add a type annotation or EnumMap[E] { ... }",
            ));
        };
        if let Some(Ty::EnumMap(he, hv)) = hint {
            self.inf.try_unify(he, &enum_ty);
            self.inf.try_unify(hv, &val_ty);
            val_ty = self.inf.resolve(&val_ty);
        }
        let enum_ty = self.inf.resolve(&enum_ty);
        let (enum_name, variants) = self.globals.check_unit_enum(&enum_ty, "EnumMap", n.span)?;
        let enum_name = enum_name.to_owned();
        let variants = variants.to_vec();
        let mut seen = vec![false; variants.len()];
        let mut entry_slots = Vec::with_capacity(fields.len());
        let mut diverges = false;
        for (key, value) in fields {
            let ord = if let Some((owner, tag)) = key.text.split_once('.') {
                if owner != enum_name {
                    return Err(Diagnostic::new(
                        "SHK-T002",
                        key.span,
                        format!(
                            "variant '{}' belongs to '{}', expected '{}'",
                            display_name(tag),
                            display_name(owner),
                            display_name(&enum_name)
                        ),
                    ));
                }
                // `Color@Red` (#183) is written `Red`.
                let tag_short = shiki_syntax::variant_name(tag);
                variants
                    .iter()
                    .position(|v| v == tag || shiki_syntax::variant_name(v) == tag_short)
            } else {
                let key_short = shiki_syntax::variant_name(&key.text);
                variants
                    .iter()
                    .position(|v| v == &key.text || shiki_syntax::variant_name(v) == key_short)
            };
            let Some(ord) = ord else {
                return Err(Diagnostic::new(
                    "SHK-T002",
                    key.span,
                    format!(
                        "unknown variant '{}' for enum '{}'",
                        display_name(&key.text),
                        display_name(&enum_name)
                    ),
                ));
            };
            if seen[ord] {
                return Err(Diagnostic::new(
                    "SHK-N002",
                    key.span,
                    format!(
                        "duplicate variant '{}' in EnumMap",
                        shiki_syntax::variant_name(&variants[ord])
                    ),
                ));
            }
            seen[ord] = true;
            entry_slots.push(ord);
            diverges |= self.expect(value, &val_ty)? == Ty::Never;
        }
        let missing: Vec<&str> = variants
            .iter()
            .enumerate()
            .filter(|(i, _)| !seen[*i])
            .map(|(_, v)| shiki_syntax::variant_name(v))
            .collect();
        if !missing.is_empty() {
            let list = missing
                .iter()
                .map(|m| format!("'{m}'"))
                .collect::<Vec<_>>()
                .join(", ");
            let noun = if missing.len() == 1 {
                "variant"
            } else {
                "variants"
            };
            return Err(Diagnostic::new(
                "SHK-T002",
                span,
                format!(
                    "missing {noun} {list} in EnumMap for {}",
                    display_name(&enum_name)
                ),
            ));
        }
        self.enum_sites.push((n.span, enum_ty.clone(), "EnumMap"));
        self.enum_map_slots.insert(n.span, entry_slots);
        if diverges {
            Ok(Ty::Never)
        } else {
            Ok(Ty::EnumMap(
                Box::new(enum_ty),
                Box::new(self.inf.resolve(&val_ty)),
            ))
        }
    }
}

fn check_c_import(signature: &Signature<'_>) -> Fallible<()> {
    fn scalar(ty: &Ty) -> bool {
        matches!(ty, Ty::Int | Ty::Narrow(Dtype::F32) | Ty::F64 | Ty::Bool)
    }
    let f = signature.function;
    let name = f.name.text.rsplit("::").next().unwrap();
    if name == "main"
        || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        || !f.asynchronous
        || !f.effects.labels.contains("Unsafe")
        || !f.effects.labels.contains("Async")
        || signature.params.len() > 2
        || !signature
            .params
            .iter()
            .all(|p| scalar(p) || matches!(p, Ty::Array(t) if scalar(t)))
        || !matches!(&signature.result, Ty::Result(t,e) if scalar(t) && **e == Ty::String)
    {
        return Err(Diagnostic::new(
            "SHK-T011",
            f.name.span,
            "extern C expects an ASCII name, up to two Int, Bool, F32, F64 or array parameters and a scalar return",
        ));
    }
    Ok(())
}

/// Operators on `std.exact` numbers (ADR 0086): both operands have the same
/// exact type, arithmetic keeps it and ordering gives Bool. `None` leaves
/// the operator to the ordinary rules (including structural `==`).
/// Operands of `<`, `<=`, `>` and `>=`: numbers, Bool, Char, String, quantities
/// of one unit and tuples of these, compared lexicographically (ADR 0115).
fn comparable(ty: &Ty) -> bool {
    match ty {
        Ty::Named(name, args) if name == TUPLE => !args.is_empty() && args.iter().all(comparable),
        Ty::Numeric(Numeric::Quantity(_)) => true,
        _ => ty.numeric() || matches!(ty, Ty::Bool | Ty::Char | Ty::String | Ty::StrView),
    }
}

fn exact_operator(op: &str, ty: &Ty, span: Span) -> Option<Fallible<Ty>> {
    let Ty::Named(name, args) = ty else {
        return None;
    };
    let kind = crate::value::exact_kind(name).filter(|k| *k != "BigFloat" && args.is_empty())?;
    Some(match (op, kind) {
        ("+" | "-" | "*", _) | ("/", "BigInt" | "Rational") | ("%", "BigInt") => Ok(ty.clone()),
        ("<" | "<=" | ">" | ">=", _) => Ok(Ty::Bool),
        ("/" | "%", "Decimal") => Err(Diagnostic::new(
            "SHK-T001",
            span,
            format!(
                "operator '{op}' needs an explicit scale and rounding for std.exact.Decimal; use div(other, scale, rounding)"
            ),
        )),
        _ => return None,
    })
}

/// `o + 1` with `o: Option[Int]`: name the operand that has no arithmetic
/// rather than the type the other one was expected to have (ADR 0150).
fn wrapped_arithmetic(op: &str, a: &Ty, b: &Ty, left: &Expr, right: &Expr) -> Fallible<()> {
    if matches!(op, "+" | "-" | "*" | "/" | "%")
        && let Some(wrapped @ (Ty::Option(_) | Ty::Result(..))) = [a, b]
            .into_iter()
            .find(|t| matches!(t, Ty::Option(_) | Ty::Result(..)))
    {
        let span = if matches!(a, Ty::Option(_) | Ty::Result(..)) {
            left.span
        } else {
            right.span
        };
        return Err(Diagnostic::new(
            "SHK-T001",
            span,
            format!(
                "operator '{op}' is not defined for {wrapped}; take the value out first with match, `?` or .unwrap_or(...)"
            ),
        ));
    }
    Ok(())
}

/// The type written as an index, as in `id[String]` or `id[Array[U8]]`
/// (ADR 0150): a capitalized name with optional nested arguments.
fn written_type(e: &Expr) -> Option<Type> {
    // The linker qualifies a type of a module with imports (`@::P`).
    let typed = |n: &Name| {
        n.text
            .rsplit("::")
            .next()
            .is_some_and(|raw| raw.starts_with(|c: char| c.is_ascii_uppercase()))
    };
    match &e.kind {
        ExprKind::Var(n) if typed(n) => Some(Type::Named(n.clone(), vec![])),
        ExprKind::Index(base, arg) => match &base.kind {
            ExprKind::Var(n) if typed(n) => Some(Type::Named(n.clone(), written_types(arg)?)),
            _ => None,
        },
        ExprKind::Call(n, items) if n.text == TUPLE && items.len() >= 2 => Some(Type::Named(
            n.name.clone(),
            items.iter().map(written_type).collect::<Option<Vec<_>>>()?,
        )),
        ExprKind::Call(n, items) if n.text == "@dyn" && !items.is_empty() => Some(Type::Dyn(
            items
                .iter()
                .map(|it| match &it.kind {
                    ExprKind::Var(v) => Some(v.clone()),
                    _ => None,
                })
                .collect::<Option<Vec<_>>>()?,
            e.span,
        )),
        _ => None,
    }
}

/// The elements of the type-argument list `[A, B]` (ADR 0169), or `None`
/// for a single bracketed expression.
fn type_list(e: &Expr) -> Option<&[Expr]> {
    match &e.kind {
        ExprKind::Call(n, items) if n.text == TYPE_LIST => Some(items),
        _ => None,
    }
}

/// The types written in a bracket: `String` or `Int, String` (ADR 0169).
/// `None` when an element is not a written type.
fn written_types(e: &Expr) -> Option<Vec<Type>> {
    match type_list(e) {
        Some(items) => items.iter().map(written_type).collect(),
        None => written_type(e).map(|t| vec![t]),
    }
}

/// Why the bracket after a generic function, type or method holds no list
/// of types: `_` for a type argument, or an element that is an expression.
fn not_written_types(owner: &str, e: &Expr) -> Diagnostic {
    let items = type_list(e).unwrap_or(std::slice::from_ref(e));
    let bad = items
        .iter()
        .find(|item| written_type(item).is_none())
        .unwrap_or(e);
    if matches!(&bad.kind, ExprKind::Var(n) if n.text == "_") {
        return Diagnostic::new(
            "SHK-T002",
            bad.span,
            format!(
                "`_` cannot stand for a type argument of {owner}; write every type argument, or none to infer them all"
            ),
        );
    }
    Diagnostic::new(
        "SHK-T002",
        bad.span,
        format!(
            "{owner} takes type arguments in brackets, and this is not a type; an index is a single expression"
        ),
    )
}

/// `pair[_, String](1, "a")`: Shiki has no placeholder for one type
/// argument (ADR 0169).
fn placeholder(owner: &str, ty: &Type) -> Fallible<()> {
    if let Type::Named(n, args) = ty
        && n.text == "_"
        && args.is_empty()
    {
        return Err(Diagnostic::new(
            "SHK-T002",
            n.span,
            format!(
                "`_` cannot stand for a type argument of {owner}; write every type argument, or none to infer them all"
            ),
        ));
    }
    Ok(())
}

/// The count error of an explicit type-argument list (ADR 0169).
fn type_argument_count(owner: &str, expected: usize, found: usize, span: Span) -> Diagnostic {
    let plural = if expected == 1 { "" } else { "s" };
    Diagnostic::new(
        "SHK-T002",
        span,
        if expected == 0 {
            format!("{owner} has no type parameters; remove the type arguments")
        } else {
            format!(
                "{owner} takes {expected} type argument{plural}, found {found}; write all of them, or none to infer them"
            )
        },
    )
}

/// The bounds of a range pattern (ADR 0118) after constants are replaced:
/// literals of Int, a fixed-width integer or Char, low to high.
fn range_bounds(pat: &Pattern) -> Fallible<()> {
    let Some((lo, hi, inclusive)) = pat.kind.range() else {
        return Err(Diagnostic::new(
            "SHK-P001",
            pat.span,
            "a range pattern takes literal or constant bounds",
        ));
    };
    let order = match (lo, hi) {
        (Literal::Int(a), Literal::Int(b)) => a.cmp(b),
        (Literal::Char(a), Literal::Char(b)) => a.cmp(b),
        (Literal::Fixed(a), Literal::Fixed(b)) => a.cmp(b),
        // `0..=127u8` or `0..=LIMIT` with a U8 constant: the unsuffixed
        // bound takes the other bound's width.
        (Literal::Int(n), Literal::Fixed(f)) | (Literal::Fixed(f), Literal::Int(n)) => {
            let Some(other) = f.width().from_int(*n) else {
                return Err(Diagnostic::new(
                    "SHK-T001",
                    pat.span,
                    format!("{n} is out of range for {}", f.width().name()),
                ));
            };
            let fixed: &shiki_syntax::Fixed = f;
            if matches!(lo, Literal::Int(_)) {
                other.cmp(fixed)
            } else {
                fixed.cmp(&other)
            }
        }
        _ => {
            return Err(Diagnostic::new(
                "SHK-T001",
                pat.span,
                "range patterns match Int, fixed-width integers and Char",
            ));
        }
    };
    let empty = if inclusive {
        order == std::cmp::Ordering::Greater
    } else {
        order != std::cmp::Ordering::Less
    };
    if empty {
        return Err(Diagnostic::new(
            "SHK-T001",
            pat.span,
            "this range pattern matches no value: its lower bound must not exceed the upper bound",
        ));
    }
    Ok(())
}

/// A data-schema error (SHK-T011) at an encoding call such as
/// `Json.encode` advises how to encode the value: the schema messages are
/// written for decoding (#250).
fn encoding_advice(mut d: Diagnostic, encode: bool) -> Diagnostic {
    if !encode || d.code != "SHK-T011" {
        return d;
    }
    if let Some(message) = crate::schema::encoding_message(&d.message) {
        d.message = message;
    }
    d
}

/// `m["a"] = 1` on a Map or Set: name the method that makes the updated
/// collection (#250). Kept out of line so the recursive statement checker
/// keeps its stack frame small.
#[cold]
#[inline(never)]
fn collection_index_assignment(name: &Name, path: &[Place], ty: &Ty) -> Diagnostic {
    let place = written_place(name, path);
    let fix = if matches!(ty, Ty::Map(..)) {
        format!("{place} = {place}.insert(key, value)")
    } else {
        format!("{place} = {place}.insert(item)")
    };
    Diagnostic::new(
        "SHK-T001",
        name.span,
        format!(
            "{ty} does not support index assignment; insert returns the updated collection: write `{fix}`"
        ),
    )
}

/// `h.arr[0]` as the user wrote it, for hints; an index that is not a
/// literal or a name reads `i`.
fn written_place(name: &Name, path: &[Place]) -> String {
    let mut text = name.text.clone();
    for step in path {
        match step {
            Place::Field(f) => {
                text.push('.');
                text.push_str(&f.text);
            }
            Place::Index(i) => {
                let index = match &i.kind {
                    ExprKind::Lit(Literal::Int(n)) => n.to_string(),
                    ExprKind::Var(v) => v.text.clone(),
                    _ => "i".into(),
                };
                text.push_str(&format!("[{index}]"));
            }
        }
    }
    text
}

/// Whether the traits are all instances of one generic trait (`Conv[Int]`,
/// `Conv[String]`): only those are told apart by the expected result;
/// unrelated traits need a qualified call (ADR 0160, ADR 0161).
fn one_template<'a>(mut traits: impl Iterator<Item = &'a str>) -> bool {
    let template = |t: &'a str| t.split_once('[').map(|(name, _)| name);
    match traits.next().and_then(template) {
        Some(first) => traits.all(|t| template(t) == Some(first)),
        None => false,
    }
}

/// The field layouts of struct literals and the tags of variant
/// constructors (ADR 0229). Names are shared: every literal of a struct and
/// every use of a variant refer to the same text, so building a value
/// allocates no name and equal tags compare by address.
#[derive(Default)]
struct RecordLayouts {
    names: HashMap<String, std::sync::Arc<[String]>>,
    tags: HashMap<String, crate::value::Tag>,
    sites: SpanMap<crate::value::RecordLayout>,
    constructors: SpanMap<crate::value::Tag>,
    ctor_values: SpanSet,
    /// Spans shared by different literals or constructors, which keep the
    /// general path.
    shared: HashSet<Span>,
}

impl RecordLayouts {
    fn tag(&mut self, text: &str) -> crate::value::Tag {
        if let Some(tag) = self.tags.get(text) {
            return tag.clone();
        }
        let tag = crate::value::Tag::from(text);
        self.tags.insert(text.to_owned(), tag.clone());
        tag
    }

    /// The variant constructor named at `n`.
    fn constructor(&mut self, n: &Name) {
        if n.span.is_synthetic() || self.shared.contains(&n.span) {
            return;
        }
        let tag = self.tag(tag(&n.text));
        if let Some(old) = self.constructors.insert(n.span, tag.clone())
            && old != tag
        {
            self.constructors.remove(&n.span);
            self.shared.insert(n.span);
        }
    }

    fn add(&mut self, n: &Callee, fields: &[(Name, Expr)]) {
        if n.span.is_synthetic() || self.shared.contains(&n.span) {
            return;
        }
        let mut sorted: Vec<&str> = fields.iter().map(|(f, _)| f.text.as_str()).collect();
        sorted.sort_unstable();
        let names = self
            .names
            .entry(n.text.clone())
            .or_insert_with(|| sorted.iter().map(|f| (*f).to_owned()).collect());
        if names.iter().map(String::as_str).ne(sorted.iter().copied()) {
            return;
        }
        let names = names.clone();
        let slots = fields
            .iter()
            .map(|(f, _)| {
                sorted
                    .binary_search(&f.text.as_str())
                    .expect("sorted field")
            })
            .collect();
        let layout = crate::value::RecordLayout {
            name: self.tag(&n.text),
            names,
            slots,
        };
        if let Some(old) = self.sites.insert(n.span, layout)
            && (old.name != self.sites[&n.span].name || old.slots != self.sites[&n.span].slots)
        {
            self.sites.remove(&n.span);
            self.shared.insert(n.span);
        }
    }
}
