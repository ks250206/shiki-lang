//! Lower to statements and fresh temporaries in evaluation order. In
//! particular, an argument is captured before evaluating the next argument.
//! All early returns branch through the function's postconditions.
use super::*;
use shiki_interpreter::Ty;
use shiki_syntax::*;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

pub(super) fn generate(program: &Program, checked: &Checked<'_>) -> Fallible<Module> {
    // A program that differentiates is lowered again with its F64
    // operators in the runtime, where a tracked value keeps its derivative
    // (ADR 0184). Other programs keep plain JavaScript arithmetic.
    let (module, differentiates) = generate_mode(program, checked, false)?;
    if !differentiates {
        return Ok(module);
    }
    Ok(generate_mode(program, checked, true)?.0)
}

/// A function of the program's own source that is lowered whether or not
/// emitted code names it: `main`, an export, or a generated function
/// (`T@try_from`, `T@from_bytes`, ...), which has no JavaScript name. Every
/// other function is lowered only once reached (ADR 0211), also a public
/// generic function, which is not an export (#1176). Ghost fns are never
/// executed (ADR 0074).
fn root(f: &Function) -> bool {
    let name = f.name.text.strip_prefix("@::").unwrap_or(&f.name.text);
    !f.ghost && (name == "main" || name.contains('@') || f.name.public && !bindings::generic(f))
}

fn generate_mode(
    program: &Program,
    checked: &Checked<'_>,
    autodiff: bool,
) -> Fallible<(Module, bool)> {
    let functions: HashMap<_, _> = program
        .functions
        .iter()
        .enumerate()
        .map(|(i, f)| (f.name.text.as_str(), i))
        .collect();
    let mut methods = HashMap::new();
    let mut implementers = HashMap::<&str, HashSet<String>>::new();
    // Standard-trait impls (ADR 0104): receiver methods dispatch under their
    // hook names, and every method is also callable by name.
    let mut statics = HashMap::new();
    let mut hooks = vec![];
    // Static hooks of imported modules (`Date.parse`) may wrap host
    // operations this target cannot run: lower them only once emitted code
    // names them or dispatches statics generically.
    let mut deferred = vec![];
    for (i, imp) in program.impls.iter().enumerate() {
        if let Some(interface) = &imp.interface {
            implementers
                .entry(interface.text.as_str())
                .or_default()
                .insert(checked.impl_owner(imp));
        }
        for (j, f) in imp.methods.iter().enumerate() {
            let id = format!("m{i}_{j}");
            match checked.hook(f) {
                Some((owner, name, receiver)) => {
                    if !receiver && f.name.span.file != 0 {
                        deferred.push(id.clone());
                    }
                    statics.insert(format!("{owner}.{name}"), id.clone());
                    hooks.push((format!("static:{owner}.{name}"), id.clone()));
                    if receiver {
                        methods.insert((owner, name), id.clone());
                        hooks.push((format!("{owner}|{name}"), id));
                    }
                }
                None => {
                    methods.insert((imp.target.text.as_str(), f.name.text.as_str()), id);
                }
            }
        }
    }
    let mut defaults = vec![];
    for (owner, name, f) in checked.inherited() {
        let key = std::ptr::from_ref(f) as usize;
        let index = match defaults.iter().position(|(k, _)| *k == key) {
            Some(index) => index,
            None => {
                defaults.push((key, f));
                defaults.len() - 1
            }
        };
        methods.insert((owner, name), format!("t{index}"));
    }
    let mut variants = BTreeMap::from([
        ("Some", "Option"),
        ("None", "Option"),
        ("Ok", "Result"),
        ("Err", "Result"),
        (TUPLE, TUPLE),
    ]);
    for e in &program.enums {
        for (v, _) in &e.variants {
            variants.insert(v.text.rsplit('.').next().unwrap(), &e.name.text);
        }
    }
    // Hook keys name the runtime owner: a record type or each variant tag.
    let hooks: Vec<(String, String)> = hooks
        .into_iter()
        .flat_map(|(key, id)| match key.split_once('|') {
            Some((owner, name)) => {
                let mut keys = vec![(format!("record:{owner}|{name}"), id.clone())];
                for (&tag, &enumeration) in &variants {
                    if enumeration == owner {
                        keys.push((format!("variant:{tag}|{name}"), id.clone()));
                    }
                }
                keys
            }
            None => vec![(key, id)],
        })
        .collect();
    // Only a module with the generated scanner needs the reverse call graph.
    let scanners: Vec<_> = program
        .functions
        .iter()
        .enumerate()
        .filter(|(_, f)| {
            let name = &f.name.text;
            name.rsplit("::").next() == Some("shikiCliScan")
                && functions.contains_key(
                    format!("{}shikiCliCall0", name.trim_end_matches("shikiCliScan")).as_str(),
                )
        })
        .map(|(i, _)| format!("f{i}"))
        .collect();
    let mut lower = Lower {
        checked,
        module: Module::new(),
        functions,
        operations: program
            .operations
            .iter()
            .map(|op| op.name.text.as_str())
            .collect(),
        // A function not yet lowered is lowered when emitted code first
        // names it (ADR 0211).
        needed: program
            .functions
            .iter()
            .map(|f| f.name.span.file == 0 && (f.ghost || root(f)))
            .collect(),
        pending: Vec::new(),
        origin: HashMap::new(),
        current: None,
        callers: CliCallers((!scanners.is_empty()).then(HashMap::new)),
        units: units(program, &defaults),
        used_methods: hooks
            .iter()
            .filter(|(_, id)| !deferred.contains(id))
            .map(|(_, id)| id.clone())
            .collect(),
        generic_statics: false,
        methods,
        statics,
        implementers,
        variants,
        locals: HashMap::new(),
        owned: HashSet::new(),
        unboxed: HashSet::new(),
        floats: HashSet::new(),
        owned_pops: HashSet::new(),
        consuming: HashSet::new(),
        consumers: HashSet::new(),
        last_uses: last_uses(program, checked),
        sinks: HashSet::new(),
        exempt: HashSet::new(),
        linear: true,
        hands: false,
        borrowed: HashMap::new(),
        program,
        defers: false,
        temps: vec![],
        awaits: false,
        int_params: program
            .functions
            .iter()
            .map(|f| f.params.iter().map(|(_, t)| int_type(t)).collect())
            .collect(),
        counter: 0,
        constant_arrays: &program.constant_arrays,
        constants: HashMap::new(),
        current_loop: String::new(),
        loop_labels: vec![],
        inference: false,
        host: false,
        bytes: false,
        random: false,
        sync: false,
        runtime: BTreeSet::new(),
        codecs: 0,
        codec_table: None,
        shapes: HashMap::new(),
        declarations: &program.functions,
        generic: vec![],
        autodiff,
        differentiates: false,
        coop_sync: HashSet::new(),
    };
    lower.coop_sync = compute_coop_sync_js(program, checked, &lower.functions);
    // Imported modules often provide other APIs requiring unrelated host
    // effects. Only lower imported functions referenced by emitted code.
    // The program's own functions start from its entry and exports.
    let mut exports = Vec::new();
    let mut lowered = HashSet::new();
    for (i, f) in program
        .functions
        .iter()
        .enumerate()
        .filter(|(_, f)| (f.name.span.file == 0 || f.name.text == "main") && root(f))
    {
        let id = format!("f{i}");
        lower.lower_unit(f, id.clone())?;
        let name = f.name.text.strip_prefix("@::").unwrap_or(&f.name.text);
        if name == "main" || f.name.public && !name.contains('@') {
            if scanners.is_empty() {
                bindings::export(&mut lower.module, checked, f, &id, name, false)?;
            } else {
                exports.push((f, id, name));
            }
        }
    }
    // Follow the emitter's resolved references, including shared helpers,
    // methods and cycles. Unrelated Console exports keep their usual ABI.
    if !scanners.is_empty() {
        settle(&mut lower, program, &defaults, &mut lowered)?;
        let commands = lower.callers.reaching(scanners);
        for (f, id, name) in exports {
            bindings::export(
                &mut lower.module,
                checked,
                f,
                &id,
                name,
                commands.contains(&id),
            )?;
        }
    }
    for (path, span) in std::mem::take(&mut lower.module.binding_ctors) {
        let id = lower
            .reference(&format!("{path}@try_from"), span)
            .ok_or_else(|| unsupported(span, "missing boundary constructor"))?;
        lower.module.line(
            span,
            format!("bindingTypes.get({}).ctor = {id};", quote(&path)),
        );
    }
    // Methods in imported modules follow the same rule: an `impl` there may
    // also wrap host operations this target cannot run, so lower a method only
    // once emitted code calls it. Methods of the program itself are lowered.
    settle(&mut lower, program, &defaults, &mut lowered)?;
    // A static hook reached only through a generic witness (`T.parse(s)`)
    // is registered when this target can run it; an imported one that wraps
    // an unsupported host operation stays out instead of failing the build.
    let mut tried = HashSet::new();
    while lower.generic_statics {
        let Some(id) = deferred
            .iter()
            .find(|id| !lower.used_methods.contains(*id) && tried.insert((*id).clone()))
        else {
            break;
        };
        let saved = (
            lower.module.code.len(),
            lower.module.positions.len(),
            lower.needed.clone(),
            lower.used_methods.clone(),
            lowered.clone(),
            (
                lower.inference,
                lower.host,
                lower.bytes,
                lower.random,
                lower.sync,
                lower.runtime.clone(),
            ),
        );
        lower.used_methods.insert(id.clone());
        match settle(&mut lower, program, &defaults, &mut lowered) {
            Ok(()) => {}
            Err(d) if d.code == "SHK-B001" => {
                let (code, positions, needed, used, done, flags) = saved;
                lower.module.code.truncate(code);
                lower.module.positions.truncate(positions);
                lower.needed = needed;
                lower.pending.clear();
                lower.used_methods = used;
                lowered = done;
                (
                    lower.inference,
                    lower.host,
                    lower.bytes,
                    lower.random,
                    lower.sync,
                    lower.runtime,
                ) = flags;
            }
            Err(d) => return Err(d),
        }
    }
    let hooks: Vec<_> = hooks
        .iter()
        .filter(|(_, id)| lowered.contains(id))
        .collect();
    if !hooks.is_empty() {
        let entries = hooks
            .iter()
            .map(|(key, id)| format!("[{}, {id}]", quote(key)))
            .collect::<Vec<_>>()
            .join(", ");
        lower
            .module
            .code
            .push_str(&format!("registerHooks([{entries}]);\n"));
    }
    // Append the dependency-free CPU implementation only for callers of
    // the local model primitives, after all source-mapped statements.
    let generated = std::mem::take(&mut lower.module.code);
    if lower.inference {
        lower.module.code.push_str(include_str!("inference.mjs"));
    }
    if lower.random {
        lower
            .module
            .code
            .push_str(super::strip_esm_export(include_str!("random.mjs")));
    }
    if lower.bytes || lower.host {
        lower
            .module
            .code
            .push_str(super::strip_esm_export(include_str!("bytes.mjs")));
    }
    if lower.host {
        lower.module.code.push_str(include_str!("host.mjs"));
    }
    if lower.sync {
        lower.module.code.push_str(include_str!("sync.mjs"));
    }
    // A program whose only conversions are generic (ADR 0204) has the
    // table of named shapes and no shape of its own.
    let database = lower.runtime.contains("dbTask");
    if database {
        lower.module.code.push_str(include_str!("db.mjs"));
    }
    if database || lower.codecs > 0 || lower.codec_table.is_some() {
        let names = (0..lower.codecs)
            .map(|i| format!("$codec{i}"))
            .collect::<Vec<_>>()
            .join(", ");
        if !names.is_empty() {
            lower.module.code.push_str(&format!("var {names};\n"));
        }
        lower.module.code.push_str(
            lower
                .codec_table
                .as_deref()
                .unwrap_or("function codecNamedShape() {}\n"),
        );
        lower.module.code.push_str(include_str!("codec.mjs"));
    }
    // The JSON reader of `wasm-gc` has a name in common with serde.mjs.
    let safetensors = format!(
        "const safetensorsOp = (() => {{\n{}{}return safetensorsOp;\n}})();\n",
        shiki_compiler::compiler_host::inline_esm_helper(include_str!("../wasmgc/json.mjs")),
        super::strip_esm_export(include_str!("../wasmgc/safetensors.mjs")),
    );
    let compress = super::strip_esm_export(include_str!("compress.mjs"));
    let science = super::strip_esm_export(include_str!("../wasmgc/science.mjs"));
    let raster = super::strip_esm_export(include_str!("../wasmgc/raster.mjs"));
    let linalg = super::strip_esm_export(include_str!("linalg.mjs"));
    // The runtime files of ADR 0178-0180 come with their first caller.
    let mut added = HashSet::new();
    for (call, file) in [
        ("Toml", include_str!("formats.mjs")),
        ("Yaml", include_str!("formats.mjs")),
        (
            "Toml",
            super::strip_esm_export(include_str!("documents.mjs")),
        ),
        (
            "Yaml",
            super::strip_esm_export(include_str!("documents.mjs")),
        ),
        (
            "Yaml",
            super::strip_esm_export(include_str!("yamlread.mjs")),
        ),
        (
            "calendarOp",
            super::strip_esm_export(include_str!("calendar.mjs")),
        ),
        (
            "regexOp",
            super::strip_esm_export(include_str!("regex.mjs")),
        ),
        ("serdeParseJson", include_str!("serde.mjs")),
        (
            "digestOp",
            super::strip_esm_export(include_str!("digest.mjs")),
        ),
        ("tensorFactor", linalg),
        ("linearOp", linalg),
        ("sparseOp", linalg),
        (
            "sparseOp",
            super::strip_esm_export(include_str!("sparse.mjs")),
        ),
        ("compressOp", compress),
        ("sharedOp", include_str!("shared.mjs")),
        ("zstdOp", compress),
        (
            "zstdOp",
            super::strip_esm_export(include_str!("../wasmgc/zstd.mjs")),
        ),
        ("scienceOp", compress),
        ("scienceOp", science),
        ("hdf5Op", compress),
        ("hdf5Op", science),
        (
            "hdf5Op",
            super::strip_esm_export(include_str!("../wasmgc/hdf5.mjs")),
        ),
        ("parquetOp", compress),
        ("parquetOp", science),
        ("parquetOp", include_str!("parquet.mjs")),
        ("rasterOp", compress),
        ("rasterOp", raster),
        ("pixelOp", compress),
        ("pixelOp", raster),
        ("pixelOp", include_str!("pixels.mjs")),
        ("safetensorsOp", &safetensors),
    ] {
        if lower.runtime.contains(call) && added.insert(file) {
            lower.module.code.push_str(file);
        }
    }
    // Zone-aware std.time primitives carry the bundled IANA data, which is
    // compressed.
    if lower.runtime.contains("tzdata") {
        if added.insert(compress) {
            lower.module.code.push_str(compress);
        }
        lower.module.code.push_str(&super::tzdata::module());
    }
    // Exact records reach the runtime's operators, so std.exact brings its
    // arithmetic along whether or not a primitive is called.
    if lower.runtime.contains("exactOp")
        || program
            .structs
            .iter()
            .any(|s| s.name.text.starts_with("std::exact::"))
    {
        lower
            .module
            .code
            .push_str(super::strip_esm_export(include_str!("exact.mjs")));
    }
    // std.crypto on node:crypto (ADR 0187), for the calls that were kept.
    if lower.runtime.contains("cryptoOp") {
        lower.module.code.push_str(include_str!("crypto.mjs"));
    }
    lower.module.library = std::mem::replace(&mut lower.module.code, generated);
    // Last: it replaces runtime functions, codec.mjs's included.
    if lower.autodiff {
        lower.module.code.push_str(include_str!("autodiff.mjs"));
    }
    Ok((lower.module, lower.differentiates))
}

/// Every function and method id with whether it belongs to the standard
/// library (its name is `std::` qualified) and its name for messages.
fn units(program: &Program, defaults: &[(usize, &Function)]) -> HashMap<String, (bool, String)> {
    let named = |owner: Option<&str>, f: &Function| {
        let name = match owner {
            Some(owner) => format!("{owner}.{}", f.name.text),
            None => f.name.text.clone(),
        };
        (name.starts_with("std::"), name.replace("::", "."))
    };
    let mut units = HashMap::new();
    for (i, f) in program.functions.iter().enumerate() {
        units.insert(format!("f{i}"), named(None, f));
    }
    for (i, imp) in program.impls.iter().enumerate() {
        for (j, f) in imp.methods.iter().enumerate() {
            units.insert(format!("m{i}_{j}"), named(Some(&imp.target.text), f));
        }
    }
    for (k, (_, f)) in defaults.iter().enumerate() {
        units.insert(format!("t{k}"), named(None, f));
    }
    units
}

/// Lower every function and method that emitted code reaches.
fn settle(
    lower: &mut Lower<'_>,
    program: &Program,
    defaults: &[(usize, &Function)],
    lowered: &mut HashSet<String>,
) -> Fallible<()> {
    loop {
        let mut progressed = false;
        for (i, imp) in program.impls.iter().enumerate() {
            for (j, f) in imp.methods.iter().enumerate() {
                let id = format!("m{i}_{j}");
                if (f.name.span.file == 0 || lower.used_methods.contains(&id))
                    && lowered.insert(id.clone())
                {
                    lower.lower_unit(f, id)?;
                    progressed = true;
                }
            }
        }
        for (k, (_, f)) in defaults.iter().enumerate() {
            let id = format!("t{k}");
            if lower.used_methods.contains(&id) && lowered.insert(id.clone()) {
                lower.lower_unit(f, id)?;
                progressed = true;
            }
        }
        while let Some(i) = lower.pending.pop() {
            lower.lower_unit(&program.functions[i], format!("f{i}"))?;
            progressed = true;
        }
        if !progressed {
            return Ok(());
        }
    }
}

/// Record every edge, including calls to functions already queued for emission.
/// The diagnostic origin map only records the first caller.
struct CliCallers(Option<HashMap<String, Vec<String>>>);

impl CliCallers {
    fn record(&mut self, caller: &Option<String>, callee: &str) {
        if let (Some(edges), Some(caller)) = (&mut self.0, caller) {
            edges
                .entry(callee.to_owned())
                .or_default()
                .push(caller.clone());
        }
    }

    fn reaching(&mut self, mut pending: Vec<String>) -> HashSet<String> {
        let mut callers = self.0.take().unwrap_or_default();
        let mut commands = HashSet::new();
        while let Some(id) = pending.pop() {
            if let Some(parents) = callers.remove(&id) {
                pending.extend(parents);
            }
            commands.insert(id);
        }
        commands
    }
}

struct Lower<'a> {
    checked: &'a Checked<'a>,
    module: Module,
    functions: HashMap<&'a str, usize>,
    /// User effect operations by name (ADR 0154).
    operations: HashSet<&'a str>,
    needed: Vec<bool>,
    pending: Vec<usize>,
    /// The function and span that first referenced each function, so an
    /// unsupported feature inside the standard library is reported at the
    /// program's own call (issue #192).
    origin: HashMap<String, (Option<String>, Span)>,
    /// The function or method being lowered, by its emitted id.
    current: Option<String>,
    callers: CliCallers,
    /// Whether each function or method id comes from the standard library,
    /// and its name for messages (`std.serde.Value.to_json`).
    units: HashMap<String, (bool, String)>,
    /// Method IDs referenced by emitted code (see the lowering loop).
    used_methods: HashSet<String>,
    /// Whether emitted code dispatches a static hook by witness (ADR 0104).
    generic_statics: bool,
    methods: HashMap<(&'a str, &'a str), String>,
    /// Standard-trait impl methods by name, as `Point.@default` (ADR 0104).
    statics: HashMap<String, String>,
    /// The types that implement each trait, by its resolved name.
    implementers: HashMap<&'a str, HashSet<String>>,
    variants: BTreeMap<&'a str, &'a str>,
    locals: HashMap<String, String>,
    /// The ids of `let mut` locals: their reads go through `share` unless
    /// the read cannot alias the container (see `ownedMethod`).
    owned: HashSet<String>,
    /// The ids of `Int` locals that hold a safe integer as a JavaScript
    /// number and only a larger value as a BigInt (ADR 0126). Reads outside
    /// Int arithmetic convert them back with `big`.
    unboxed: HashSet<String>,
    /// The ids of `F64` locals: compound assignments to them are plain
    /// JavaScript arithmetic.
    floats: HashSet<String>,
    /// Which parameters of each program function are declared `Int`: a
    /// direct call passes them hybrid values (ADR 0126).
    int_params: Vec<Vec<bool>>,
    /// The spans of `xs.pop()` calls that pop an owned array in place
    /// (see `owned_pop`).
    owned_pops: HashSet<Span>,
    /// The tail-position reads and updates of a callback's first parameter
    /// that hand the container back to `fold` or `Cell.update` without a
    /// copy (see `consumer`).
    consuming: HashSet<Span>,
    /// The spans of the callback closures whose sites are in `consuming`.
    consumers: HashSet<Span>,
    /// Reads that are the last use of their binding (ADR 0171), except
    /// spans that several reads of one name share.
    last_uses: HashSet<Span>,
    /// Expressions whose value is handed on whole: to a binding, a
    /// direct call, a constructor or the function's result (ADR 0171). A
    /// last use there keeps the ownership marks of the value.
    sinks: HashSet<Span>,
    /// Reads that do not let the value escape: the receiver of a query,
    /// the base of a field access, an argument of a borrowed parameter.
    exempt: HashSet<Span>,
    /// Whether the body being lowered may hand marked values on: not in
    /// generators, whose parameters every traversal reads again.
    linear: bool,
    /// Whether the result of the code being lowered goes to the direct
    /// caller of a synchronous function, which may keep its marks.
    hands: bool,
    /// Which parameters of each function or method id only read fields
    /// and queries (ADR 0171), by id.
    borrowed: HashMap<String, Vec<bool>>,
    program: &'a Program,
    /// Whether the code being lowered is the body of an async function,
    /// whose loops let other tasks run (ADR 0172).
    awaits: bool,
    /// Whether the function being lowered has a `defer`, which might read
    /// a local after a trap.
    defers: bool,
    /// The temporaries of the async body being lowered, with the
    /// JavaScript block that declares each (see `statement_temps`).
    temps: Vec<(usize, String)>,
    counter: usize,
    /// The array literals that replaced uses of array consts, and the slot
    /// in `constantArrays` that holds each once built (ADR 0168).
    constant_arrays: &'a HashSet<Span>,
    constants: HashMap<Span, usize>,
    current_loop: String,
    // Source loop labels and the ids of their JavaScript loops (ADR 0099).
    loop_labels: Vec<(String, String)>,
    inference: bool,
    host: bool,
    bytes: bool,
    random: bool,
    /// Channels are used (sync.mjs).
    sync: bool,
    /// The runtime functions that emitted code calls and that live in files
    /// of their own. Never search the output for them: a program can hold the
    /// same text in a string.
    runtime: BTreeSet<&'static str>,
    /// The number of data shapes of `Json.*` calls, each kept in a module
    /// variable `$codecN` once first used (ADR 0172).
    codecs: usize,
    /// `codecNamedShape`, the table of named data shapes (ADR 0204).
    codec_table: Option<String>,
    /// Display shapes by their JavaScript expression (ADR 0121).
    shapes: HashMap<String, usize>,
    /// Every top-level function, to find the type parameters of a callee.
    declarations: &'a [Function],
    /// The type parameters of the generic function being lowered: their
    /// display shapes arrive in its `$shapes` parameter (ADR 0123).
    generic: Vec<String>,
    /// Whether F64 operators go through the runtime, where autodiff.mjs
    /// follows tracked values (ADR 0184).
    autodiff: bool,
    /// Whether emitted code differentiates: `generate` then lowers again
    /// with `autodiff`.
    differentiates: bool,
    /// Synchronous functions reachable from async tasks that contain a loop
    /// (directly or transitively), which also emit `async function f{i}$a`
    /// mirrors so single-threaded JS scheduling never starves (#311).
    coop_sync: HashSet<usize>,
}

/// The static display shape of a type (ADR 0121). Strings and chars are
/// both JavaScript strings, and a nested one prints quoted as a String
/// unless the shape marks its position with `"c"`: `{i}` for the items of
/// a sequence, set or `EnumMap`, `{k, i}` for a map, `{f}` for record
/// fields and `{v}` for payloads by variant (`"@tuple"` for a tuple). Each
/// declaration has one function from the shapes of its type arguments, whose
/// getter builds the parts of an instance each time a value shows them: a type
/// such as `enum Nest[T] { More(Nest[Array[T]]) }` has no last instance, so
/// keeping the instances could fill the memory.
struct Shapes<'c> {
    checked: &'c Checked<'c>,
    /// The functions of the declarations, `$s0`, ...
    defs: Vec<String>,
    ids: HashMap<String, usize>,
    /// Type parameters whose shapes the caller passes in `$shapes`.
    generic: &'c [String],
}

impl Shapes<'_> {
    fn parts(&self, ty: &Ty) -> Vec<Ty> {
        if let Some(fields) = self.checked.display_fields(ty) {
            fields.into_iter().map(|(_, t)| t).collect()
        } else if let Some(variants) = self.checked.display_variants(ty) {
            variants.into_iter().flat_map(|(_, p)| p).collect()
        } else {
            vec![]
        }
    }

    /// Visits each declaration once, with open parameters, and the type
    /// arguments apart.
    fn has_shape(&self, ty: &Ty, seen: &mut HashSet<String>) -> bool {
        match ty {
            Ty::Char | Ty::Narrow(_) => true,
            Ty::Param(p) => p.starts_with('#') || self.generic.contains(p),
            Ty::Array(t)
            | Ty::Sized(t, _)
            | Ty::Deque(t)
            | Ty::BinaryHeap(t)
            | Ty::Set(t)
            | Ty::Soa(t)
            | Ty::Slice(t)
            | Ty::Option(t)
            | Ty::EnumMap(_, t) => self.has_shape(t, seen),
            Ty::Map(k, v) | Ty::Result(k, v) => self.has_shape(k, seen) || self.has_shape(v, seen),
            Ty::Named(n, args) if n == TUPLE => args.iter().any(|t| self.has_shape(t, seen)),
            Ty::Named(n, args) => {
                // No type parameter has an empty name.
                let open = vec![Ty::Param(String::new()); args.len()];
                args.iter().any(|t| self.has_shape(t, seen))
                    || seen.insert(n.clone())
                        && self
                            .parts(&Ty::Named(n.clone(), open))
                            .iter()
                            .any(|t| self.has_shape(t, seen))
            }
            _ => false,
        }
    }

    fn build(&mut self, ty: &Ty) -> String {
        if !self.has_shape(ty, &mut HashSet::new()) {
            return "0".into();
        }
        let list = |shapes: &mut Self, tys: &[Ty]| {
            tys.iter()
                .map(|t| shapes.build(t))
                .collect::<Vec<_>>()
                .join(",")
        };
        match ty {
            Ty::Char => "\"c\"".into(),
            Ty::Narrow(dt) => format!("\"{dt:?}\""),
            Ty::Param(p) => match p.strip_prefix('#') {
                Some(i) => format!("p[{i}]"),
                None => format!("($shapes?.[{}] ?? 0)", quote(p)),
            },
            Ty::Array(t)
            | Ty::Sized(t, _)
            | Ty::Deque(t)
            | Ty::BinaryHeap(t)
            | Ty::Set(t)
            | Ty::Soa(t)
            | Ty::Slice(t)
            | Ty::EnumMap(_, t) => format!("{{i:{}}}", self.build(t)),
            Ty::Option(t) => format!("{{v:{{Some:[{}]}}}}", self.build(t)),
            Ty::Result(t, e) => format!("{{v:{{Ok:[{}],Err:[{}]}}}}", self.build(t), self.build(e)),
            Ty::Map(k, v) => format!("{{k:{},i:{}}}", self.build(k), self.build(v)),
            Ty::Named(n, args) if n == TUPLE => {
                format!("{{v:{{\"@tuple\":[{}]}}}}", list(self, args))
            }
            Ty::Named(n, args) => match self.declaration(n, args.len()) {
                Some(id) => format!("$s{id}({})", list(self, args)),
                None => "0".into(),
            },
            _ => "0".into(),
        }
    }

    /// The function `$s{id}` of the declaration `name`, whose body names the
    /// shape of its type parameter `i` as `p[i]`.
    fn declaration(&mut self, name: &str, arity: usize) -> Option<usize> {
        if let Some(id) = self.ids.get(name) {
            return Some(*id);
        }
        let checked = self.checked;
        // `#` cannot occur in the name of a source type parameter.
        let params = (0..arity).map(|i| Ty::Param(format!("#{i}"))).collect();
        let open = Ty::Named(name.into(), params);
        let (fields, variants) = (
            checked.display_fields(&open),
            checked.display_variants(&open),
        );
        if fields.is_none() && variants.is_none() {
            return None;
        }
        let id = self.defs.len();
        self.ids.insert(name.into(), id);
        self.defs.push(String::new());
        let mut parts = vec![];
        for (f, t) in fields.iter().flatten() {
            let shape = self.build(t);
            if shape != "0" {
                parts.push(format!("{}:{shape}", quote_field(f)));
            }
        }
        for (tag, payload) in variants.iter().flatten() {
            let tag = tag.rsplit("::").next().unwrap_or(tag);
            let payload: Vec<_> = payload.iter().map(|t| self.build(t)).collect();
            parts.push(format!("{}:[{}]", quote(tag), payload.join(",")));
        }
        let key = if fields.is_some() { "f" } else { "v" };
        self.defs[id] = format!(
            "(...p) => ({{get {key}() {{ return {{{}}}; }}}})",
            parts.join(",")
        );
        Some(id)
    }
}

/// A shape expression with the functions of the declarations it refers to
/// (`$s0`, ...).
fn with_definitions(root: String, defs: &[String]) -> String {
    if defs.is_empty() {
        return root;
    }
    let defs: Vec<_> = (defs.iter().enumerate())
        .map(|(i, d)| format!("$s{i} = {d}"))
        .collect();
    format!("(() => {{ const {}; return {root}; }})()", defs.join(", "))
}

/// Bind the type parameters `names` that a declared parameter type
/// mentions to the matching parts of an argument's type.
fn instantiation(declared: &Type, actual: &Ty, names: &[String], out: &mut HashMap<String, Ty>) {
    match declared {
        Type::Named(n, args) if args.is_empty() && names.contains(&n.text) => {
            out.entry(n.text.clone()).or_insert_with(|| actual.clone());
        }
        Type::Named(_, args) => {
            let parts: Vec<&Ty> = match actual {
                Ty::Array(t)
                | Ty::Sized(t, _)
                | Ty::Set(t)
                | Ty::Deque(t)
                | Ty::BinaryHeap(t)
                | Ty::Soa(t)
                | Ty::Slice(t)
                | Ty::Iterator(t)
                | Ty::Option(t) => vec![t],
                Ty::Map(k, v) | Ty::Result(k, v) | Ty::EnumMap(k, v) => vec![k, v],
                Ty::Named(_, items) => items.iter().collect(),
                _ => vec![],
            };
            if parts.len() == args.len() {
                for (d, t) in args.iter().zip(parts) {
                    instantiation(d, t, names, out);
                }
            }
        }
        Type::Function(params, result, _) => {
            if let Ty::Function(tps, tr, _) = actual
                && tps.len() == params.len()
            {
                for (d, t) in params.iter().zip(tps) {
                    instantiation(d, t, names, out);
                }
                instantiation(result, tr, names, out);
            }
        }
        _ => {}
    }
}

// Negative widths are signed, positive widths unsigned.
/// The innermost element of an array, vector or matrix: elementwise
/// operators apply the scalar rules of this type (ADR 0107).
fn leaf(ty: Option<&Ty>) -> Option<&Ty> {
    match ty {
        Some(Ty::Array(t) | Ty::Sized(t, _)) => leaf(Some(t)),
        _ => ty,
    }
}

/// The unit and narrow float type of the elements of an elementwise result
/// as trailing runtime arguments: `, unit, dtype`, or nothing for scalars.
fn element_extras(ty: Option<&Ty>) -> String {
    let unit = match leaf(ty) {
        Some(Ty::Numeric(Numeric::Quantity(dim) | Numeric::Complex(Some(dim)))) => {
            quote(&dim.to_string())
        }
        _ => "undefined".into(),
    };
    match leaf(ty) {
        Some(Ty::Narrow(dt)) => format!(", {unit}, '{dt:?}'"),
        _ if unit != "undefined" => format!(", {unit}"),
        _ => String::new(),
    }
}

pub(super) fn width(ty: Option<&Ty>) -> i32 {
    match ty {
        Some(Ty::Int) => -64,
        Some(Ty::Fixed(w)) => {
            let suffix = w.suffix();
            let bits: i32 = suffix[1..].parse().unwrap();
            if suffix.starts_with('i') { -bits } else { bits }
        }
        _ => 0,
    }
}

/// How often `e` mentions `name`: reads, calls and assignments, closure
/// bodies included.
fn mentions(e: &Expr, name: &str) -> usize {
    let mut count = 0;
    e.any(&mut |x| {
        match &x.kind {
            ExprKind::Var(n) if n.text == name => count += 1,
            ExprKind::Call(n, _) if n.text == name => count += 1,
            ExprKind::Block(stmts, _) => {
                for st in stmts {
                    if let Statement::Assign(n, ..) = st
                        && n.text == name
                    {
                        count += 1;
                    }
                }
            }
            _ => {}
        }
        false
    });
    count
}

/// Whether `e` has a closure, whose body reads variables when it runs.
fn has_closure(e: &Expr) -> bool {
    e.any(&mut |x| matches!(x.kind, ExprKind::Closure(_)))
}

/// `mentions` for a statement.
fn statement_mentions(st: &Statement, name: &str) -> usize {
    match st {
        Statement::Bind(_, _, e)
        | Statement::Let { value: e, .. }
        | Statement::Assert(e)
        | Statement::Discard(e) => mentions(e, name),
        Statement::Assign(n, path, _, e) => {
            let indices: usize = path
                .iter()
                .map(|p| match p {
                    Place::Index(i) => mentions(i, name),
                    Place::Field(_) => 0,
                })
                .sum();
            usize::from(n.text == name) + indices + mentions(e, name)
        }
    }
}

/// Whether a statement may leave its block other than by finishing or
/// trapping: `break`, `continue`, `return` or `?`.
fn statement_exits(st: &Statement) -> bool {
    let exits = |e: &Expr| {
        e.any(&mut |x| {
            matches!(
                x.kind,
                ExprKind::Break(..)
                    | ExprKind::Continue(_)
                    | ExprKind::Return(_)
                    | ExprKind::Try(_)
            )
        })
    };
    match st {
        Statement::Bind(_, _, e)
        | Statement::Let { value: e, .. }
        | Statement::Assert(e)
        | Statement::Discard(e) => exits(e),
        Statement::Assign(_, path, _, e) => {
            exits(e)
                || path
                    .iter()
                    .any(|p| matches!(p, Place::Index(i) if exits(i)))
        }
    }
}

/// `x.method(args)` with `args.len()` arguments on a container of type `ty`
/// is a consuming update that `ownedMethod` performs in place.
fn in_place(ty: &Ty, method: &str, args: usize) -> bool {
    matches!(
        (ty, method, args),
        (Ty::Soa(_), "push", 1)
            | (Ty::Array(_), "push" | "concat" | "extend" | "remove_at", 1)
            | (Ty::Array(_), "insert" | "swap" | "set", 2)
            | (Ty::Map(..), "insert" | "update", 2)
            | (Ty::Map(..), "upsert", 3)
            | (Ty::Map(..) | Ty::Set(_), "remove", 1)
            | (Ty::Set(_), "insert", 1)
    )
}

/// Whether every mention of `name` in `e`, evaluated in tail position, is
/// itself the value of `e`: `name` alone or `name.method(args)` with `args`
/// not mentioning it, reached only through blocks, `if` and `match` whose
/// other parts do not mention or rebind `name`. Collects those sites.
fn tail_uses<'e>(e: &'e Expr, name: &str, sites: &mut Vec<&'e Expr>) -> bool {
    let binds = |p: &Pattern| p.bindings().iter().any(|n| n.text == name);
    match &e.kind {
        ExprKind::Var(n) if n.text == name => {
            sites.push(e);
            true
        }
        ExprKind::Method(base, _, args) if matches!(&base.kind, ExprKind::Var(n) if n.text == name) =>
        {
            sites.push(e);
            args.iter().all(|a| mentions(a, name) == 0)
        }
        ExprKind::Block(stmts, tail) => {
            stmts.iter().all(|st| {
                statement_mentions(st, name) == 0
                    && match st {
                        Statement::Let { name: n, .. } => n.text != name,
                        Statement::Bind(p, ..) => !binds(p),
                        _ => true,
                    }
            }) && tail.as_ref().is_none_or(|t| tail_uses(t, name, sites))
        }
        ExprKind::If(cond, then, other) => {
            mentions(cond, name) == 0
                && tail_uses(then, name, sites)
                && other.as_ref().is_none_or(|o| tail_uses(o, name, sites))
        }
        ExprKind::Match(scrutinee, arms) => {
            mentions(scrutinee, name) == 0
                && arms.iter().all(|arm| {
                    !binds(&arm.pattern)
                        && arm.guard.as_ref().is_none_or(|g| mentions(g, name) == 0)
                        && tail_uses(&arm.body, name, sites)
                })
        }
        _ => mentions(e, name) == 0,
    }
}

/// Whether values of this type are JavaScript primitives, which carry no
/// ownership mark (ADR 0171).
fn primitive(ty: Option<&Ty>) -> bool {
    matches!(
        ty,
        Some(
            Ty::Int
                | Ty::F64
                | Ty::Bool
                | Ty::Char
                | Ty::String
                | Ty::Unit
                | Ty::Fixed(_)
                | Ty::Narrow(_)
        )
    )
}

/// Builtin queries that return no reference to their receiver.
fn query(ty: Option<&Ty>, method: &str) -> bool {
    if matches!(ty, Some(Ty::Soa(_))) {
        return matches!(method, "len" | "is_empty");
    }
    matches!(
        method,
        "len"
            | "is_empty"
            | "get"
            | "get_or"
            | "contains"
            | "contains_key"
            | "first"
            | "last"
            | "min"
            | "max"
            | "min_key"
            | "max_key"
    ) && matches!(ty, Some(Ty::Array(_) | Ty::Map(..) | Ty::Set(_)))
}

/// The variable at the root of `x` or of a chain of field accesses on it.
fn field_root(e: &Expr) -> Option<&Name> {
    match &e.kind {
        ExprKind::Var(n) => Some(n),
        ExprKind::Field(base, _) => field_root(base),
        _ => None,
    }
}

/// The last uses of bindings (ADR 0171), without a span that two reads
/// of the same name share: code the parser writes may give several reads
/// one span, and only one of them can be the last.
fn last_uses(program: &Program, checked: &Checked<'_>) -> HashSet<Span> {
    let mut reads: HashMap<(Span, String), usize> = HashMap::new();
    let mut count = |e: &Expr| {
        if let ExprKind::Var(n) = &e.kind {
            *reads.entry((n.span, n.text.clone())).or_default() += 1;
        }
        false
    };
    let methods = program.impls.iter().flat_map(|i| &i.methods);
    for f in program.functions.iter().chain(methods) {
        let contracts = f.requires.iter().chain(&f.ensures).chain(&f.decreases);
        for e in std::iter::once(&f.body).chain(contracts) {
            e.any(&mut count);
        }
    }
    let shared: HashSet<Span> = reads
        .into_iter()
        .filter(|(_, n)| *n > 1)
        .map(|((span, _), _)| span)
        .collect();
    let mut uses = checked.last_uses();
    uses.retain(|s| !shared.contains(s));
    uses
}

/// Which parameters of `f` its body reads only as the base of a field of
/// a primitive type or of a query (ADR 0171). Nothing keeps or updates
/// such a parameter, so a caller may lend it its value without clearing
/// the value's marks. A lazy or asynchronous body may run after its caller
/// has moved on, so none of its parameters are borrowed.
fn borrowed(checked: &Checked<'_>, f: &Function) -> Vec<bool> {
    f.params
        .iter()
        .map(|(p, _)| {
            if f.asynchronous || f.generator {
                return false;
            }
            let name = p.text.as_str();
            let mut allowed = HashSet::new();
            let mut uses = vec![];
            let mut escapes = false;
            let mut visit = |e: &Expr| {
                match &e.kind {
                    ExprKind::Var(n) if n.text == name => uses.push(n.span),
                    ExprKind::Closure(c) if mentions(&c.body, name) > 0 => escapes = true,
                    ExprKind::Field(..) if primitive(checked.type_at(e.span)) => {
                        if let Some(root) = field_root(e).filter(|r| r.text == name) {
                            allowed.insert(root.span);
                        }
                    }
                    ExprKind::Method(base, m, _)
                        if query(checked.type_at(base.span), &m.text)
                            && checked.rewrite(base).is_none() =>
                    {
                        if let Some(root) = field_root(base).filter(|r| r.text == name) {
                            allowed.insert(root.span);
                        }
                    }
                    _ => {}
                }
                if checked.rewrite(e).is_some() && mentions(e, name) > 0 {
                    escapes = true;
                }
                false
            };
            let contracts = f.requires.iter().chain(&f.ensures).chain(&f.decreases);
            for e in std::iter::once(&f.body).chain(contracts) {
                e.any(&mut visit);
            }
            !escapes && uses.iter().all(|s| allowed.contains(s))
        })
        .collect()
}

/// The span of the one read of `name` in `e`, when `e` mentions it once,
/// outside any loop or closure, and declares no binding of that name.
fn sole_read(e: &Expr, name: &str) -> Option<Span> {
    if mentions(e, name) != 1 {
        return None;
    }
    let mut read = None;
    let blocked = e.any(&mut |x| match &x.kind {
        ExprKind::While(..) | ExprKind::For(..) | ExprKind::Closure(_) => true,
        ExprKind::Block(stmts, _) => stmts.iter().any(|st| match st {
            Statement::Let { name: n, .. } => n.text == name,
            Statement::Bind(p, ..) => p.bindings().iter().any(|n| n.text == name),
            _ => false,
        }),
        ExprKind::Match(_, arms) => arms
            .iter()
            .any(|a| a.pattern.bindings().iter().any(|n| n.text == name)),
        ExprKind::Var(n) if n.text == name => {
            read = Some(n.span);
            false
        }
        _ => false,
    });
    if blocked { None } else { read }
}

/// A pattern that only takes a value apart: bindings, wildcards, records
/// and tuples. Each binding names a distinct part (ADR 0171).
fn destructures(p: &Pattern) -> bool {
    match &p.kind {
        PatKind::Bind(_) | PatKind::Wild => true,
        PatKind::Struct(_, fields, _) => fields.iter().all(|(_, q)| destructures(q)),
        PatKind::Variant(n, items) => n.text == TUPLE && items.iter().all(destructures),
        _ => false,
    }
}

/// Whether `body` registers a `defer` anywhere.
fn has_defer(body: &Expr) -> bool {
    body.any(&mut |x| {
        matches!(&x.kind, ExprKind::Unary(op, _) if matches!(op.as_str(), "defer" | "errdefer"))
    })
}

/// Whether a declared parameter type is `Int`.
fn int_type(ty: &Type) -> bool {
    matches!(ty, Type::Named(t, args) if t.text == "Int" && args.is_empty())
}

fn literal(value: &Literal, span: Span) -> Fallible<String> {
    Ok(match value {
        Literal::Int(n) => format!("{n}n"),
        Literal::Fixed(n) => format!("{n}n"),
        Literal::Bool(b) => b.to_string(),
        Literal::String(s) => quote(s),
        Literal::Char(c) => quote(&c.to_string()),
        Literal::Unit => "undefined".into(),
        Literal::Float(n) | Literal::Narrow(_, n) if n.is_finite() => format!("{n:?}"),
        _ => return Err(unsupported(span, "non-finite literal")),
    })
}

impl Lower<'_> {
    fn reference(&mut self, name: &str, span: Span) -> Option<String> {
        let &i = self.functions.get(name)?;
        let id = format!("f{i}");
        self.callers.record(&self.current, &id);
        if !self.needed[i] {
            self.needed[i] = true;
            self.pending.push(i);
            self.reached(id.clone(), span);
        }
        Some(id)
    }

    /// A typed `Json.*` or `Csv.*` call: the checker's data shape of the call becomes
    /// a module constant the runtime codec reads (ADR 0172).
    fn codec(&mut self, n: &Name, args: &[Expr], pos: &str) -> Fallible<Option<String>> {
        if !matches!(
            n.text.as_str(),
            "Json.encode"
                | "Json.encode_declared"
                | "Json.encode_pretty"
                | "Json.decode"
                | "Json.decode_lenient"
                | "Csv.encode"
                | "Csv.encode_with"
                | "Csv.encode_sorted"
                | "Csv.decode"
                | "Csv.decode_with"
                | "Csv.columns"
                | "Csv.records"
                | "Csv.record_at"
                | "Csv.decode_options"
                | "Csv.encode_options"
                | "Csv.decode_record"
                | "Toml.encode"
                | "Toml.decode"
                | "Yaml.encode"
                | "Yaml.decode"
        ) {
            return Ok(None);
        }
        // The document formats have a reader and a writer of their own.
        if let Some(format) = ["Toml", "Yaml"]
            .into_iter()
            .find(|f| n.text.split('.').next() == Some(f))
        {
            self.runtime.insert(format);
        }
        let checked = self.checked;
        let mut missing = None;
        let witnessed = checked.codec_witnessed(n.span);
        let mut shapes = vec![];
        if witnessed {
            shapes.push(String::new());
        } else {
            let Some(shape) = checked.codec_javascript(n.span, &mut |f| {
                self.reference(f, n.span).unwrap_or_else(|| {
                    missing.get_or_insert_with(|| f.to_owned());
                    "undefined".into()
                })
            }) else {
                return Ok(None);
            };
            shapes.push(shape);
        }
        // Named shapes come with the first conversion (ADR 0204).
        if self.codec_table.is_none() {
            let mut cases = String::new();
            for (name, shape) in checked.codec_named_javascript(&mut |f| {
                self.reference(f, n.span).unwrap_or_else(|| {
                    missing.get_or_insert_with(|| f.to_owned());
                    "undefined".into()
                })
            }) {
                shapes.push(shape.clone());
                cases.push_str(&format!("    case {}: return {shape};\n", quote(&name)));
            }
            self.codec_table = Some(format!(
                "function codecNamedShape(name) {{\n  switch (name) {{\n{cases}  }}\n}}\n"
            ));
        }
        if let Some(f) = missing {
            return Err(unsupported(n.span, format!("codec function '{f}'")));
        }
        if shapes.iter().any(|s| s.contains("{trait:")) {
            self.generic_statics = true;
        }
        if witnessed {
            // The last argument names the converted type at run time.
            let (witness, rest) = args.split_last().expect("checked witness");
            let a = self.args(rest)?;
            let w = self.expr(witness)?;
            return Ok(Some(format!(
                "dataCodec($ctx, codecNamed({w}), {}, [{a}], {pos})",
                quote(&n.text)
            )));
        }
        let shape = &shapes[0];
        let a = self.args(args)?;
        let i = self.codecs;
        self.codecs += 1;
        Ok(Some(format!(
            "dataCodec($ctx, ($codec{i} ??= {shape}), {}, [{a}], {pos})",
            quote(&n.text)
        )))
    }

    /// Mark a method id as called by emitted code at `span`.
    fn use_method(&mut self, id: &str, span: Span) {
        self.callers.record(&self.current, id);
        if self.used_methods.insert(id.to_owned()) {
            self.reached(id.to_owned(), span);
        }
    }

    fn reached(&mut self, id: String, span: Span) {
        let caller = self.current.clone();
        self.origin.entry(id).or_insert((caller, span));
    }

    fn lower_unit(&mut self, f: &Function, id: String) -> Fallible<()> {
        let outer = self.current.replace(id.clone());
        let result = self.function(f, &id);
        self.current = outer;
        result.map_err(|d| self.attribute(&id, d))
    }

    /// Move SHK-B001 from a standard-library body to the program's call
    /// that reached it: `serde.parse_json` rather than `std/serde.shiki:98`,
    /// also through methods such as `Value.to_json`.
    fn attribute(&self, id: &str, d: Diagnostic) -> Diagnostic {
        let in_std = |k: &str| self.units.get(k).is_some_and(|(std, _)| *std);
        if d.code != "SHK-B001" || !in_std(id) {
            return d;
        }
        let mut k = id;
        while let Some((caller, span)) = self.origin.get(k) {
            match caller {
                Some(c) if in_std(c) => k = c,
                _ => {
                    let entry = &self.units[k].1;
                    return Diagnostic::new(
                        d.code,
                        *span,
                        format!("{} (used by {entry})", d.message),
                    );
                }
            }
        }
        d
    }

    fn fresh(&mut self) -> String {
        self.counter += 1;
        format!("v{}", self.counter)
    }

    fn only_soa_query(&self, arg: &Expr, name: &str) -> bool {
        let Some(read) = sole_read(arg, name) else {
            return false;
        };
        arg.any(&mut |e| {
            let ExprKind::Method(base, method, args) = &e.kind else {
                return false;
            };
            args.is_empty()
                && matches!(&base.kind, ExprKind::Var(v) if v.span == read && v.text == name)
                && matches!(self.checked.type_at(base.span), Some(Ty::Soa(_)))
                && query(self.checked.type_at(base.span), &method.text)
                && self.checked.rewrite(e).is_none()
        })
    }

    /// `x = x.push(e)` and the other consuming updates of a builtin
    /// collection held by a `let mut` local, which `ownedMethod` performs in
    /// place when the local owns its container.
    fn self_update<'e>(&self, n: &Name, e: &'e Expr) -> Option<(&'e str, &'e [Expr])> {
        let ExprKind::Method(base, method, args) = &e.kind else {
            return None;
        };
        let ExprKind::Var(v) = &base.kind else {
            return None;
        };
        // Arguments run before the consuming update. A sole Soa size
        // query, as in ps = ps.push(p(ps.len())), cannot retain the old
        // container. Keep rejecting other reads, captures and assignments.
        if v.text != n.text
            || self.checked.rewrite(e).is_some()
            || !self.owned.contains(self.locals.get(&n.text)?)
            || args
                .iter()
                .any(|a| mentions(a, &n.text) > 0 && !self.only_soa_query(a, &n.text))
        {
            return None;
        }
        let ok = in_place(self.checked.type_at(base.span)?, &method.text, args.len());
        ok.then_some((method.text.as_str(), args.as_slice()))
    }

    /// `x.f = x.f.push(e)` (and nested field chains) on a `let mut` local,
    /// which `ownedPlaceMethod` performs in place without sharing the field
    /// when the local owns its container and field (#272).
    fn place_update<'e>(
        &self,
        n: &Name,
        path: &'e [Place],
        e: &'e Expr,
    ) -> Option<(Vec<&'e str>, &'e str, &'e [Expr])> {
        if path.is_empty() {
            return None;
        }
        let ExprKind::Method(base, method, args) = &e.kind else {
            return None;
        };
        if self.checked.rewrite(e).is_some()
            || !self.owned.contains(self.locals.get(&n.text)?)
            || args.iter().any(|a| mentions(a, &n.text) > 0)
        {
            return None;
        }
        let mut fields = Vec::with_capacity(path.len());
        for step in path {
            let Place::Field(f) = step else {
                return None;
            };
            fields.push(f.text.as_str());
        }
        let mut cur = base.as_ref();
        for &expected in fields.iter().rev() {
            if self.checked.rewrite(cur).is_some() {
                return None;
            }
            let ExprKind::Field(parent, f) = &cur.kind else {
                return None;
            };
            if f.text != expected || matches!(self.checked.type_at(parent.span), Some(Ty::Soa(_))) {
                return None;
            }
            cur = parent;
        }
        let ExprKind::Var(v) = &cur.kind else {
            return None;
        };
        if v.text != n.text {
            return None;
        }
        let ok = in_place(self.checked.type_at(base.span)?, &method.text, args.len());
        ok.then_some((fields, method.text.as_str(), args.as_slice()))
    }

    /// Registers `callback`, the function argument of a builtin `fold` or
    /// of `Cell.update`, as a consumer of its first parameter when it is a
    /// closure literal whose every use of that parameter is in tail
    /// position: either an update that `ownedMethod` can perform in place
    /// or the parameter itself, returned unchanged. The runtime is then the
    /// only holder of the container on either side of the call, so a
    /// container it marked owned stays owned (ADR 0158).
    fn consumer(&mut self, callback: &Expr) {
        let ExprKind::Closure(c) = &callback.kind else {
            return;
        };
        let Some((acc, _)) = c.params.first() else {
            return;
        };
        if has_defer(&c.body) || self.checked.rewrite(callback).is_some() {
            return;
        }
        let mut sites = vec![];
        if !tail_uses(&c.body, &acc.text, &mut sites) {
            return;
        }
        let mut updates = 0;
        for &e in &sites {
            if self.checked.rewrite(e).is_some() {
                return;
            }
            let ok = match &e.kind {
                ExprKind::Method(base, method, args) => {
                    updates += 1;
                    self.checked.rewrite(base).is_none()
                        && self
                            .checked
                            .type_at(base.span)
                            .is_some_and(|t| in_place(t, &method.text, args.len()))
                }
                _ => matches!(
                    self.checked.type_at(e.span),
                    Some(Ty::Array(_) | Ty::Map(..) | Ty::Set(_))
                ),
            };
            if !ok {
                return;
            }
        }
        if updates == 0 {
            return;
        }
        self.consuming.extend(sites.iter().map(|e| e.span));
        self.consumers.insert(callback.span);
    }

    /// `let (x, rest) = xs.pop().unwrap()` (or `.expect(m)`) at `stmts[i]`
    /// on an owned array or Soa local, followed in the same block by `xs = rest`
    /// (ADR 0127). Between the two nothing mentions `xs` or leaves the
    /// block early, `rest` is read only there, and no `defer` of the
    /// function could see `xs` after a trap, so the array may lose its last
    /// element in place: no remaining reference can observe the old value.
    /// Returns the span of the `pop` call.
    fn owned_pop(&self, stmts: &[Statement], tail: Option<&Expr>, i: usize) -> Option<Span> {
        let Statement::Bind(pat, _, value) = &stmts[i] else {
            return None;
        };
        let PatKind::Variant(tuple, parts) = &pat.kind else {
            return None;
        };
        let [first, second] = parts.as_slice() else {
            return None;
        };
        let (PatKind::Bind(_) | PatKind::Wild, PatKind::Bind(rest)) = (&first.kind, &second.kind)
        else {
            return None;
        };
        let ExprKind::Method(popped, unwrap, unwrap_args) = &value.kind else {
            return None;
        };
        let ExprKind::Method(base, pop, pop_args) = &popped.kind else {
            return None;
        };
        let ExprKind::Var(xs) = &base.kind else {
            return None;
        };
        if self.defers
            || tuple.text != TUPLE
            || pop.text != "pop"
            || !pop_args.is_empty()
            || !matches!(unwrap.text.as_str(), "unwrap" | "expect")
            || rest.text == xs.text
            || pat.bindings().iter().any(|n| n.text == xs.text)
            || unwrap_args.iter().any(|a| mentions(a, &xs.text) > 0)
            || self.checked.rewrite(value).is_some()
            || self.checked.rewrite(popped).is_some()
            || !matches!(
                self.checked.type_at(base.span),
                Some(Ty::Array(_) | Ty::Soa(_))
            )
            || !self.owned.contains(self.locals.get(&xs.text)?)
        {
            return None;
        }
        let later = &stmts[i + 1..];
        let j = later.iter().position(|st| {
            matches!(st, Statement::Assign(n, path, op, e)
                if n.text == xs.text && path.is_empty() && op == "="
                    && matches!(&e.kind, ExprKind::Var(r) if r.text == rest.text))
        })?;
        let between = &later[..j];
        let rest_reads: usize = later
            .iter()
            .map(|st| statement_mentions(st, &rest.text))
            .sum::<usize>()
            + tail.map_or(0, |t| mentions(t, &rest.text));
        let quiet = between
            .iter()
            .all(|st| statement_mentions(st, &xs.text) == 0 && !statement_exits(st));
        (quiet && rest_reads == 1).then_some(popped.span)
    }

    /// A read of `e` that does not let the container escape. The local
    /// itself is read after `later`, which is evaluated next, so it is
    /// used only when `later` cannot reassign it; otherwise `e` is
    /// snapshotted first.
    fn unshared(&mut self, e: &Expr, later: &[Expr]) -> Fallible<String> {
        if let ExprKind::Var(n) = &e.kind
            && let Some(id) = self.locals.get(&n.text)
            && self.owned.contains(id)
            && later.iter().all(|x| mentions(x, &n.text) == 0)
        {
            return Ok(id.clone());
        }
        self.lend(e, later);
        self.expr(e)
    }

    /// Reads `e` without clearing its marks when it is a local or a field
    /// of one that `later` does not mention: the read lets nothing escape
    /// and nothing updates the value before it is used (ADR 0171).
    fn lend(&mut self, e: &Expr, later: &[Expr]) {
        if self.checked.rewrite(e).is_none()
            && let Some(root) = field_root(e)
            && self.locals.contains_key(&root.text)
            && later.iter().all(|x| mentions(x, &root.text) == 0)
        {
            self.exempt.insert(e.span);
        }
    }

    /// Whether the read of `n` at `span` keeps the marks of its value
    /// (ADR 0171): it lets nothing escape, or it is the binding's last use
    /// and hands the value on whole.
    fn keeps(&self, n: &Name, span: Span) -> bool {
        self.exempt.contains(&span)
            || self.linear && self.sinks.contains(&span) && self.last_uses.contains(&n.span)
    }

    /// The arguments of a direct call of `id`, its receiver first for a
    /// method: each one is handed to a parameter, and one that the callee
    /// only borrows is lent instead (ADR 0171). An earlier plain variable
    /// argument may be its binding's last use, read after the others
    /// (ADR 0240), and hand its marks on whole, so it also stops a lend.
    fn hand_args(&mut self, id: &str, args: &[&Expr]) {
        let lent = self.borrowed_of(id);
        for (i, arg) in args.iter().enumerate() {
            self.sinks.insert(arg.span);
            if lent.get(i).copied().unwrap_or(false) {
                let others: Vec<Expr> = args
                    .iter()
                    .enumerate()
                    .filter(|(j, a)| *j > i || (*j < i && matches!(a.kind, ExprKind::Var(_))))
                    .map(|(_, &a)| a.clone())
                    .collect();
                self.lend(arg, &others);
            }
        }
    }

    /// The result of a call of source code at `span`: a value that may
    /// carry ownership marks, which a use other than handing it on clears.
    fn handed(&self, span: Span, call: String) -> String {
        if self.sinks.contains(&span)
            || self.exempt.contains(&span)
            || primitive(self.checked.type_at(span))
        {
            call
        } else {
            format!("share({call})")
        }
    }

    fn borrowed_of(&mut self, id: &str) -> Vec<bool> {
        if let Some(found) = self.borrowed.get(id) {
            return found.clone();
        }
        let f = if let Some(i) = id.strip_prefix('f').and_then(|i| i.parse::<usize>().ok()) {
            self.declarations.get(i)
        } else if let Some((i, j)) = id.strip_prefix('m').and_then(|r| r.split_once('_')) {
            match (i.parse::<usize>(), j.parse::<usize>()) {
                (Ok(i), Ok(j)) => self.program.impls.get(i).and_then(|m| m.methods.get(j)),
                _ => None,
            }
        } else {
            None
        };
        let found = f.map(|f| borrowed(self.checked, f)).unwrap_or_default();
        self.borrowed.insert(id.to_owned(), found.clone());
        found
    }

    /// Whether `e` is a plain `Int` expression (ADR 0126).
    fn is_int(&self, e: &Expr) -> bool {
        self.checked.rewrite(e).is_none() && matches!(self.checked.type_at(e.span), Some(Ty::Int))
    }

    /// Whether `e` is a plain `F64` expression: a JavaScript number.
    fn is_float(&self, e: &Expr) -> bool {
        self.checked.rewrite(e).is_none() && matches!(self.checked.type_at(e.span), Some(Ty::F64))
    }

    /// Integer arithmetic that `int` lowers without the generic `binary`.
    fn int_arithmetic<'e>(&self, e: &'e Expr) -> Option<(&'static str, &'e Expr, &'e Expr)> {
        let ExprKind::Binary(op, l, r) = &e.kind else {
            return None;
        };
        let f = match op.as_str() {
            "+" => "iadd",
            "-" => "isub",
            "*" => "imul",
            "/" => "idiv",
            "%" => "irem",
            _ => return None,
        };
        (self.is_int(e) && self.is_int(l) && self.is_int(r)).then_some((f, l, r))
    }

    /// An `Int` method on `Int` operands that `int` lowers without the
    /// generic `method` (ADR 0126).
    fn int_method<'e>(&self, e: &'e Expr) -> Option<(&'static str, &'e Expr, &'e [Expr])> {
        let ExprKind::Method(base, name, args) = &e.kind else {
            return None;
        };
        let f = match (name.text.as_str(), args.len()) {
            ("rem_euclid", 1) => "iremEuclid",
            ("div_euclid", 1) => "idivEuclid",
            ("abs", 0) => "iabs",
            ("min", 1) => "imin",
            ("max", 1) => "imax",
            _ => return None,
        };
        (self.is_int(e) && self.is_int(base) && args.iter().all(|a| self.is_int(a))).then_some((
            f,
            base,
            args.as_slice(),
        ))
    }

    /// Hybrid `Int` operands, read in order. A local read before an operand
    /// that might assign it is copied first.
    fn int_operands(&mut self, operands: &[&Expr]) -> Fallible<Vec<String>> {
        let mut out = Vec::with_capacity(operands.len());
        for (i, e) in operands.iter().enumerate() {
            let mut value = self.int(e)?;
            let later_effects = operands[i + 1..]
                .iter()
                .any(|r| !matches!(r.kind, ExprKind::Lit(_) | ExprKind::Var(_)));
            if self.unboxed.contains(&value) && later_effects {
                value = self.temp(e.span, value);
            }
            out.push(value);
        }
        Ok(out)
    }

    /// An `Int` expression as a hybrid value: a safe integer as a JavaScript
    /// number, a larger one as a BigInt (ADR 0126). The result is a literal,
    /// a temporary or an unboxed local.
    fn int(&mut self, e: &Expr) -> Fallible<String> {
        if let Some((f, l, r)) = self.int_arithmetic(e) {
            let values = self.int_operands(&[l, r])?;
            let (a, b) = (&values[0], &values[1]);
            return Ok(self.plain(e.span, format!("{f}({a}, {b}, {})", site(e.span))));
        }
        if let Some((f, base, args)) = self.int_method(e) {
            let operands: Vec<&Expr> = std::iter::once(base).chain(args).collect();
            let values = self.int_operands(&operands)?.join(", ");
            return Ok(self.plain(e.span, format!("{f}({values}, {})", site(e.span))));
        }
        if let ExprKind::Method(base, name, args) = &e.kind
            && name.text == "len"
            && self.checked.rewrite(e).is_none()
            && let Some(length) = self.length(base, "len", args)?
        {
            return Ok(self.plain(e.span, length));
        }
        match &e.kind {
            ExprKind::Lit(Literal::Int(n)) if n.unsigned_abs() < (1 << 53) => {
                return Ok(n.to_string());
            }
            ExprKind::Var(n)
                if self.checked.rewrite(e).is_none()
                    && let Some(id) = self.locals.get(&n.text)
                    && self.unboxed.contains(id) =>
            {
                return Ok(id.clone());
            }
            ExprKind::Unary(op, v) if op == "-" && self.is_int(e) && self.is_int(v) => {
                let a = self.int(v)?;
                return Ok(self.plain(e.span, format!("ineg({a}, {})", site(e.span))));
            }
            _ => {}
        }
        let code = self.expr(e)?;
        Ok(self.plain(e.span, format!("norm({code})")))
    }

    /// Bind `name` to an unboxed `Int` local holding `value` (ADR 0126).
    fn bind_int(&mut self, name: &Name) -> String {
        let id = self.bind(name);
        if name.text != "_" {
            self.unboxed.insert(id.clone());
        }
        id
    }

    /// Unbox the parameters declared `Int` on entry (ADR 0126).
    fn unbox_params<'n>(&mut self, params: impl Iterator<Item = (&'n Name, Option<&'n Type>)>) {
        for (name, ty) in params {
            let Some(Type::Named(t, args)) = ty else {
                continue;
            };
            if name.text == "_" || !args.is_empty() {
                continue;
            }
            let Some(id) = self.locals.get(&name.text).cloned() else {
                continue;
            };
            match t.text.as_str() {
                "Int" => {
                    self.module.line(name.span, format!("{id} = norm({id});"));
                    self.unboxed.insert(id);
                }
                "F64" => {
                    self.floats.insert(id);
                }
                _ => {}
            }
        }
    }

    fn bind(&mut self, name: &Name) -> String {
        let id = self.fresh();
        if name.text != "_" {
            self.locals.insert(name.text.clone(), id.clone());
        }
        id
    }

    /// A literal or `..` update of a record with an invariant runs its
    /// checked constructor on the fields in declaration order (ADR 0166).
    /// Other records are built as they are.
    fn checked_record(&mut self, record: &str, value: String, span: Span, pos: &str) -> String {
        if !self.checked.guarded(record) {
            return value;
        }
        let ctor = format!("{record}@try_from");
        let Some(&i) = self.functions.get(ctor.as_str()) else {
            return value;
        };
        let names: Vec<String> = (self.declarations[i].params.iter())
            .map(|(p, _)| p.text.clone())
            .collect();
        let Some(id) = self.reference(&ctor, span) else {
            return value;
        };
        let r = self.temp(span, value);
        let args = names
            .iter()
            .map(|p| format!("{r}.fields[{}]", quote_field(p)))
            .collect::<Vec<_>>()
            .join(", ");
        format!("invariantResult({id}($ctx, {args}), {pos})")
    }

    fn temp(&mut self, span: Span, value: impl std::fmt::Display) -> String {
        let id = self.fresh();
        if self.awaits {
            // A temporary of an async body may be cleared once its
            // statement is done (`statement_temps`).
            self.temps.push((self.module.block(), id.clone()));
            self.module.line(span, format!("let {id} = {value};"));
        } else {
            self.module.line(span, format!("const {id} = {value};"));
        }
        id
    }

    /// A temporary that holds a primitive value, which holds no channel and
    /// is never cleared (see `statement_temps`).
    fn plain(&mut self, span: Span, value: impl std::fmt::Display) -> String {
        let id = self.fresh();
        self.module.line(span, format!("const {id} = {value};"));
        id
    }

    /// Clear the temporaries that statement `st` declared in the current
    /// block once it is done (issue #244). A suspended async function keeps
    /// every variable of its frame, even one that is no longer read, so a
    /// temporary that held a binding's initial value would keep that value
    /// reachable until the function returns: a channel and every channel
    /// queued in it would outlive the binding, unlike in the interpreter,
    /// and fill the ownership graph (ADR 0175). `mark` is the length of
    /// `temps` before the statement. Synchronous bodies cannot wait on a
    /// channel and keep their `const` temporaries.
    fn statement_temps(&mut self, mark: usize, st: &Statement) {
        let e = match st {
            Statement::Bind(_, _, e)
            | Statement::Let { value: e, .. }
            | Statement::Assert(e)
            | Statement::Discard(e) => e,
            Statement::Assign(_, path, _, e) => {
                if path
                    .iter()
                    .any(|p| matches!(p, Place::Index(i) if has_closure(i)))
                {
                    return;
                }
                e
            }
        };
        if let Some(clear) = self.released(mark, e) {
            self.module.line(e.span, format!("{clear};"));
        }
    }

    /// `a = b = undefined` for the temporaries declared since `mark` in the
    /// current block that no binding reads, or None when there are none.
    /// Kept are all temporaries of code with a closure, whose body reads
    /// the enclosing variables later; they stay in `temps`, where an
    /// enclosing statement may clear them.
    fn released(&mut self, mark: usize, e: &Expr) -> Option<String> {
        if !self.awaits || self.temps.len() == mark || has_closure(e) {
            return None;
        }
        let block = self.module.block();
        let mut read = HashSet::new();
        for code in self.locals.values() {
            read.extend(
                code.split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '$')
                    .filter(|w| w.starts_with('v')),
            );
        }
        let mut kept = vec![];
        let mut dead = vec![];
        for (at, id) in self.temps.drain(mark..) {
            if at != block {
                // Declared in a block that is closed now.
                continue;
            }
            if read.contains(id.as_str()) {
                kept.push((at, id));
            } else {
                dead.push(id);
            }
        }
        self.temps.extend(kept);
        (!dead.is_empty()).then(|| format!("{} = undefined", dead.join(" = ")))
    }

    fn params<'n>(&mut self, params: impl Iterator<Item = &'n Name>) -> String {
        std::iter::once("$parent".into())
            .chain(params.map(|n| self.bind(n)))
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn function(&mut self, f: &Function, id: &str) -> Fallible<()> {
        self.emit_function(f, id, f.asynchronous)?;
        if !f.asynchronous
            && !f.generator
            && id
                .strip_prefix('f')
                .and_then(|s| s.parse::<usize>().ok())
                .is_some_and(|i| self.coop_sync.contains(&i))
        {
            self.emit_function(f, &format!("{id}$a"), true)?;
        }
        Ok(())
    }

    fn emit_function(&mut self, f: &Function, id: &str, asynchronous: bool) -> Fallible<()> {
        let span = f.name.span;
        if let Some(effect) = f.effects.labels.iter().find(|s| {
            !matches!(
                s.as_str(),
                "Async"
                    | "Console"
                    | "FileSystem"
                    | "Network"
                    | "Clock"
                    | "Environment"
                    | "Random"
                    | "Database"
                    | "State"
            ) && !self.operations.contains(s.as_str())
        }) {
            return Err(unsupported(span, format!("effect {effect}")));
        }
        self.host |= bindings::has_host(f);
        self.locals.clear();
        self.defers = has_defer(&f.body);
        // A generator reads its parameters on every traversal, and a task
        // result may be stored by the runtime: their values keep no marks.
        self.linear = !f.generator;
        self.hands = !f.generator && !asynchronous;
        self.awaits = asynchronous;
        self.temps.clear();
        if self.hands {
            self.sinks.insert(f.body.span);
        }
        let params = self.params(f.params.iter().map(|(n, _)| n));
        // A generic function receives the display shapes of its type
        // parameters after its arguments (ADR 0123).
        let saved = std::mem::replace(
            &mut self.generic,
            f.generics.iter().map(|g| g.name.text.clone()).collect(),
        );
        let signature = if f.generics.is_empty() {
            params.clone()
        } else {
            format!("{params}, $shapes")
        };
        let prefix = if asynchronous { "async " } else { "" };
        self.module
            .line(span, format!("{prefix}function {id}({signature}) {{"));
        if f.name.text == "std::bench::black_box" {
            self.module
                .line(span, "benchSink.set(benchSink, arguments[1]);");
        }
        // A built-in written in Shiki takes no frame (ADR 0291).
        let parent = if shiki_syntax::frameless(&f.name.text) {
            "{ __proto__: $parent, depth: $parent.depth - 1 }"
        } else {
            "$parent"
        };
        self.module.line(
            span,
            format!("const $ctx = enter({parent}, {});", site(span)),
        );
        self.unbox_params(f.params.iter().map(|(n, t)| (n, Some(t))));
        self.guards(&f.requires, "precondition")?;
        // A structural measure is proven, never run (ADR 0089).
        if let Some(e) = &f.decreases
            && !self.checked.ghost_clause(e)
        {
            let measure = self.expr(e)?;
            self.module.line(
                e.span,
                format!("begin($ctx, {id}, {measure}, {});", site(e.span)),
            );
        }
        if f.generator {
            // Check contracts now, but create a fresh generator frame on
            // each traversal. The caller supplies the consuming context.
            let captures = params.strip_prefix("$parent, ").unwrap_or("");
            self.module.line(span, format!("const $result = aggregate({{ *iterate($parent) {{ const $ctx = enter($parent, {});", site(span)));
            self.body(&f.body)?;
            self.module
                .line(span, format!("}} }}, [{captures}], {});", site(span)));
        } else {
            self.body(&f.body)?;
        }
        self.locals.insert("result".into(), "$result".into());
        self.guards(&f.ensures, "postcondition")?;
        // A task's result may be stored by the runtime (`Task.join`): an
        // early `?` or `return` must not hand it a marked value either.
        let result = if asynchronous {
            "share($result)"
        } else {
            "$result"
        };
        self.module
            .line(span, format!("return leave($parent, {result}); }}"));
        self.generic = saved;
        Ok(())
    }

    fn body(&mut self, body: &Expr) -> Fallible<()> {
        self.module
            .line(body.span, "let $result, $returned = false; $exit: {");
        let result = self.expr(body)?;
        self.module
            .line(body.span, format!("$result = {result}; }}"));
        Ok(())
    }

    fn guards(&mut self, expressions: &[Expr], kind: &str) -> Fallible<()> {
        // A clause that calls a ghost fn is proven, never run (ADR 0074).
        for e in expressions.iter().filter(|e| !self.checked.ghost_clause(e)) {
            let value = self.expr(e)?;
            self.module.line(
                e.span,
                format!(
                    "if (!{value}) fail({}, 'SHK-R004', '{kind} failed');",
                    site(e.span)
                ),
            );
        }
        Ok(())
    }

    fn pattern(&mut self, pat: &Pattern, value: &str) -> Fallible<String> {
        let pat = self.checked.pattern_rewrite(pat).unwrap_or(pat);
        Ok(match &pat.kind {
            PatKind::Wild => "true".into(),
            PatKind::Bind(n) => {
                self.locals.insert(n.text.clone(), value.into());
                "true".into()
            }
            PatKind::Lit(l) => format!("{value} === {}", literal(l, pat.span)?),
            PatKind::Variant(n, fields) => {
                let mut tests = vec![format!(
                    "{value}.tag === {}",
                    quote(n.text.rsplit('.').next().unwrap())
                )];
                for (i, part) in fields.iter().enumerate() {
                    tests.push(self.pattern(part, &format!("{value}.fields[{i}]"))?);
                }
                tests.join(" && ")
            }
            // A binding refers to the payload of the first alternative that
            // matches; the tests are pure, so it re-tests them on each use.
            PatKind::Or(alternatives) => {
                let mut tests = vec![];
                let mut sources: Vec<(String, Vec<String>)> = vec![];
                for alt in alternatives {
                    let saved = self.locals.clone();
                    let test = format!("({})", self.pattern(alt, value)?);
                    let paths = pat
                        .bindings()
                        .iter()
                        .map(|n| self.locals.get(&n.text).cloned().unwrap_or_default())
                        .collect();
                    self.locals = saved;
                    sources.push((test.clone(), paths));
                    tests.push(test);
                }
                for (i, name) in pat.bindings().iter().enumerate() {
                    let mut chosen = String::from("undefined");
                    for (test, paths) in sources.iter().rev() {
                        chosen = format!("({test} ? {} : {chosen})", paths[i]);
                    }
                    self.locals.insert(name.text.clone(), chosen);
                }
                format!("({})", tests.join(" || "))
            }
            PatKind::Struct(_, fields, _) => {
                let mut tests = vec!["true".to_string()];
                for (name, part) in fields {
                    let at = format!("{value}.fields[{}]", quote_field(&name.text));
                    tests.push(self.pattern(part, &at)?);
                }
                tests.join(" && ")
            }
            PatKind::Range(..) => {
                let (lo, hi, inclusive) = pat.kind.range().expect("checked range bounds");
                format!(
                    "within({value}, {}, {}, {inclusive})",
                    literal(lo, pat.span)?,
                    literal(hi, pat.span)?
                )
            }
            PatKind::Slice(prefix, rest, suffix) => {
                let fixed = prefix.len() + suffix.len();
                let mut tests = vec![if rest.is_some() {
                    format!("{value}.length >= {fixed}")
                } else {
                    format!("{value}.length === {fixed}")
                }];
                for (i, part) in prefix.iter().enumerate() {
                    tests.push(self.pattern(part, &format!("{value}[{i}]"))?);
                }
                for (i, part) in suffix.iter().enumerate() {
                    let at = format!("{value}[{value}.length - {}]", suffix.len() - i);
                    tests.push(self.pattern(part, &at)?);
                }
                if let Some(rest) = rest {
                    let at = format!(
                        "middle({value}, {}, {}, {})",
                        prefix.len(),
                        suffix.len(),
                        site(rest.span)
                    );
                    tests.push(self.pattern(rest, &at)?);
                }
                format!("({})", tests.join(" && "))
            }
            PatKind::StrPrefix(prefix, rest) => {
                let p = quote(prefix.as_str());
                let cut = prefix.encode_utf16().count();
                let tail = format!("{value}.slice({cut})");
                format!(
                    "({value}.startsWith({p}) && {})",
                    self.pattern(rest, &tail)?
                )
            }
            PatKind::At(n, inner) => {
                let test = self.pattern(inner, value)?;
                self.locals.insert(n.text.clone(), value.into());
                test
            }
        })
    }

    fn statement(&mut self, st: &Statement) -> Fallible<()> {
        match st {
            Statement::Bind(p, _, e) => {
                // Taking a value apart hands each part to its binding
                // (ADR 0171).
                if destructures(p) {
                    self.sinks.insert(e.span);
                }
                let value = self.expr(e)?;
                let var = self.temp(e.span, value);
                self.pattern(p, &var)?;
            }
            Statement::Let {
                name,
                mutable,
                value,
                ..
            } => {
                if self.is_int(value) {
                    let rhs = self.int(value)?;
                    let id = self.bind_int(name);
                    let kind = if *mutable { "let" } else { "const" };
                    self.module.line(name.span, format!("{kind} {id} = {rhs};"));
                    return Ok(());
                }
                self.sinks.insert(value.span);
                let rhs = self.expr(value)?;
                let id = self.bind(name);
                if self.is_float(value) {
                    self.floats.insert(id.clone());
                } else if *mutable {
                    self.owned.insert(id.clone());
                }
                let kind = if *mutable { "let" } else { "const" };
                self.module.line(name.span, format!("{kind} {id} = {rhs};"));
            }
            Statement::Assign(n, path, op, e)
                if op == "="
                    && path.is_empty()
                    && let Some((method, args)) = self.self_update(n, e) =>
            {
                let id = self.locals[&n.text].clone();
                let args = self.args(args)?;
                self.module.line(
                    n.span,
                    format!(
                        "{id} = ownedMethod($ctx, {id}, {}, [{args}], {});",
                        quote(method),
                        site(e.span)
                    ),
                );
            }
            Statement::Assign(n, path, op, e)
                if op == "="
                    && let Some((fields, method, args)) = self.place_update(n, path, e) =>
            {
                let id = self.locals[&n.text].clone();
                let args = self.args(args)?;
                let steps: Vec<String> = fields.into_iter().map(quote_field).collect();
                self.module.line(
                    n.span,
                    format!(
                        "{id} = ownedPlaceMethod($ctx, {id}, [{}], {}, [{args}], {});",
                        steps.join(", "),
                        quote(method),
                        site(e.span)
                    ),
                );
            }
            // An unboxed Int local (ADR 0126).
            Statement::Assign(n, path, op, e)
                if path.is_empty() && self.unboxed.contains(&self.locals[&n.text]) =>
            {
                let id = self.locals[&n.text].clone();
                let rhs = if op == "=" {
                    self.int(e)?
                } else {
                    let old = if matches!(e.kind, ExprKind::Lit(_) | ExprKind::Var(_)) {
                        id.clone()
                    } else {
                        self.temp(n.span, &id)
                    };
                    let rhs = self.int(e)?;
                    let at = site(n.span);
                    match &op[..op.len() - 1] {
                        "+" => format!("iadd({old}, {rhs}, {at})"),
                        "-" => format!("isub({old}, {rhs}, {at})"),
                        "*" => format!("imul({old}, {rhs}, {at})"),
                        "/" => format!("idiv({old}, {rhs}, {at})"),
                        "%" => format!("irem({old}, {rhs}, {at})"),
                        other => format!("islow({old}, {}, {rhs}, {at})", quote(other)),
                    }
                };
                self.module.line(n.span, format!("{id} = {rhs};"));
            }
            Statement::Assign(n, path, op, e) if let Some(index) = Place::element(path) => {
                let op = self.checked.assignment_op(n, op);
                let id = self.locals[&n.text].clone();
                let idx = index.map(|i| self.expr(i)).transpose()?;
                let old = if let (Some(i), Some(idx)) = (index, &idx) {
                    self.temp(i.span, format!("at({id}, {idx}, {})", site(i.span)))
                } else {
                    self.temp(n.span, &id)
                };
                if index.is_none() && op == "=" {
                    self.sinks.insert(e.span);
                    // `x = x.m(..)`: the assignment ends the old value, so
                    // the one read of `x` on its right-hand side is its last
                    // use unless a `defer` could still read it (ADR 0171).
                    if !self.defers
                        && let Some(read) = sole_read(e, &n.text)
                    {
                        self.last_uses.insert(read);
                    }
                }
                let mut rhs = self.expr(e)?;
                let float = index.is_none()
                    && matches!(op, "+=" | "-=" | "*=" | "/=" | "%=")
                    && self.is_float(e)
                    && self.floats.contains(&id);
                if float && self.autodiff {
                    let code = format!("{}({old}, {rhs}, {})", tracked(&op[..1]), site(n.span));
                    rhs = self.temp(n.span, code);
                } else if float {
                    rhs = self.temp(n.span, format!("canonF64({old} {} {rhs})", &op[..1]));
                } else if op != "=" {
                    let root = self
                        .checked
                        .definition(n.span)
                        .and_then(|d| self.checked.type_at(d))
                        .or_else(|| self.checked.type_at(n.span));
                    let target = self
                        .place_type(root, path)
                        .or_else(|| self.checked.type_at(n.span).cloned());
                    let container = matches!(target.as_ref(), Some(Ty::Array(_) | Ty::Sized(..)));
                    let ty = if container {
                        target.as_ref()
                    } else {
                        self.checked.type_at(e.span)
                    };
                    let bits = width(leaf(ty));
                    let code = format!(
                        "binary({old}, {}, {rhs}, {bits}, {}{})",
                        quote(&op[..1]),
                        site(n.span),
                        element_extras(ty)
                    );
                    rhs = self.temp(
                        n.span,
                        if container {
                            code
                        } else {
                            self.round(e.span, code)
                        },
                    );
                }
                if let (Some(i), Some(expr)) = (idx, index) {
                    let replace = if self.owned.contains(&id) {
                        "replaceOwned"
                    } else {
                        "replace"
                    };
                    rhs = format!("{replace}({id}, {i}, {rhs}, {})", site(expr.span));
                }
                self.module.line(n.span, format!("{id} = {rhs};"));
            }
            // Each index is checked against the current value as soon as it
            // is evaluated; the old value, the RHS and the copying write follow.
            Statement::Assign(n, path, op, e) => {
                let op = self.checked.assignment_op(n, op);
                let id = self.locals[&n.text].clone();
                let mut steps: Vec<String> = vec![];
                for place in path {
                    match place {
                        Place::Field(field) => steps.push(quote_field(&field.text)),
                        Place::Index(i) => {
                            let idx = self.expr(i)?;
                            self.module.line(
                                i.span,
                                format!(
                                    "at(readPlace({id}, [{}]), {idx}, {});",
                                    steps.join(", "),
                                    site(i.span)
                                ),
                            );
                            steps.push(format!("[{idx}, {}]", site(i.span)));
                        }
                    }
                }
                let place = self.temp(n.span, format!("[{}]", steps.join(", ")));
                let old =
                    (op != "=").then(|| self.temp(n.span, format!("readPlace({id}, {place})")));
                let mut rhs = self.expr(e)?;
                if let Some(old) = old {
                    let root = self
                        .checked
                        .definition(n.span)
                        .and_then(|d| self.checked.type_at(d))
                        .or_else(|| self.checked.type_at(n.span));
                    let target = self
                        .place_type(root, path)
                        .or_else(|| self.checked.type_at(n.span).cloned());
                    let container = matches!(target.as_ref(), Some(Ty::Array(_) | Ty::Sized(..)));
                    let ty = if container {
                        target.as_ref()
                    } else {
                        self.checked.type_at(e.span)
                    };
                    let bits = width(leaf(ty));
                    let code = format!(
                        "binary({old}, {}, {rhs}, {bits}, {}{})",
                        quote(&op[..1]),
                        site(n.span),
                        element_extras(ty)
                    );
                    rhs = self.temp(
                        n.span,
                        if container {
                            code
                        } else {
                            self.round(e.span, code)
                        },
                    );
                }
                let assign = if self.owned.contains(&id) {
                    "assignPlaceOwned"
                } else {
                    "assignPlace"
                };
                self.module.line(
                    n.span,
                    format!("{id} = {assign}({id}, {place}, {rhs}, {});", site(n.span)),
                );
            }
            Statement::Assert(e) if self.checked.ghost_clause(e) => {}
            // A failed comparison shows both operands, as the interpreter does.
            Statement::Assert(
                e @ Expr {
                    kind: ExprKind::Binary(op, l, r),
                    ..
                },
            ) if matches!(op.as_str(), "==" | "!=" | "<" | "<=" | ">" | ">=")
                && self.checked.rewrite(e).is_none() =>
            {
                let (left, right) = (self.fresh(), self.fresh());
                let value = self.expr(l)?;
                self.module.line(e.span, format!("const {left} = {value};"));
                let value = self.expr(r)?;
                self.module
                    .line(e.span, format!("const {right} = {value};"));
                let bits = width(self.checked.type_at(l.span));
                let shape = match self.shape(self.checked.type_at(l.span)) {
                    Some(shape) => format!(", {shape}"),
                    None => String::new(),
                };
                let (op, at) = (quote(op), site(e.span));
                self.module.line(
                    e.span,
                    format!(
                        "if (!binary({left}, {op}, {right}, {bits}, {at})) fail({at}, 'SHK-R003', assertion({op}, {left}, {right}{shape}));"
                    ),
                );
            }
            Statement::Assert(e) => {
                let value = self.expr(e)?;
                self.module.line(
                    e.span,
                    format!(
                        "if (!{value}) fail({}, 'SHK-R003', 'assertion failed');",
                        site(e.span)
                    ),
                );
            }
            Statement::Discard(e) => {
                self.expr(e)?;
            }
        }
        Ok(())
    }

    /// A shared display shape for values of `ty`, when a Char is nested in
    /// them (ADR 0121).
    fn shape(&mut self, ty: Option<&Ty>) -> Option<String> {
        let ty = ty?;
        let mut shapes = Shapes {
            checked: self.checked,
            defs: vec![],
            ids: HashMap::new(),
            generic: &self.generic,
        };
        if matches!(ty, Ty::Char) || !shapes.has_shape(ty, &mut HashSet::new()) {
            return None;
        }
        let root = shapes.build(ty);
        let body = with_definitions(root, &shapes.defs);
        // A shape that reads the caller's `$shapes` differs per call.
        if body.contains("$shapes") {
            return Some(body);
        }
        let next = self.shapes.len();
        let id = *self.shapes.entry(body.clone()).or_insert(next);
        Some(format!("shapeOf({id}, () => ({body}))"))
    }

    /// The `$shapes` argument of a call to a generic function: the shape of
    /// each type parameter as this call instantiates it, read from the
    /// argument types (ADR 0123). `None` when no parameter holds a Char.
    fn type_shapes(&mut self, callee: &Function, args: &[Expr]) -> Option<String> {
        if callee.generics.is_empty() {
            return None;
        }
        let checked = self.checked;
        let pairs = (callee.params.iter().zip(args))
            .filter_map(|((_, declared), arg)| Some((declared, checked.type_at(arg.span)?)));
        self.instantiated_shapes(callee, pairs)
    }

    /// A generic function used as a value keeps the shapes of the type it
    /// is instantiated at: the value is a wrapper that passes them, so an
    /// indirect call displays like a direct one (ADR 0123).
    fn generic_value(&mut self, name: &str, id: String, at: Span) -> String {
        let Some(callee) = self.functions.get(name).map(|&i| &self.declarations[i]) else {
            return id;
        };
        if callee.generics.is_empty() {
            return id;
        }
        let Some(Ty::Function(params, result, _)) = self.checked.type_at(at) else {
            return id;
        };
        let declared = callee.params.iter().map(|(_, t)| t);
        let mut pairs: Vec<(&Type, &Ty)> = declared.zip(params.iter()).collect();
        if let Some(r) = &callee.result {
            pairs.push((r, result));
        }
        match self.instantiated_shapes(callee, pairs.into_iter()) {
            Some(shapes) => format!("(($c, ...$a) => {id}($c, ...$a, {shapes}))"),
            None => id,
        }
    }

    /// The `$shapes` object for the type parameters of `callee` bound by
    /// matching its declared types against instantiated ones.
    fn instantiated_shapes<'t>(
        &mut self,
        callee: &Function,
        pairs: impl Iterator<Item = (&'t Type, &'t Ty)>,
    ) -> Option<String> {
        let names: Vec<String> = callee
            .generics
            .iter()
            .map(|g| g.name.text.clone())
            .collect();
        let mut bound = HashMap::new();
        for (declared, ty) in pairs {
            instantiation(declared, ty, &names, &mut bound);
        }
        let mut shapes = Shapes {
            checked: self.checked,
            defs: vec![],
            ids: HashMap::new(),
            generic: &self.generic,
        };
        let mut entries = vec![];
        for name in &names {
            if let Some(ty) = bound.get(name)
                && shapes.has_shape(ty, &mut HashSet::new())
            {
                let shape = shapes.build(ty);
                entries.push(format!("{}: {shape}", quote(name)));
            }
        }
        if entries.is_empty() {
            return None;
        }
        let root = format!("{{{}}}", entries.join(", "));
        Some(with_definitions(root, &shapes.defs))
    }

    fn args(&mut self, args: &[Expr]) -> Fallible<String> {
        Ok(args
            .iter()
            .map(|v| self.expr(v))
            .collect::<Fallible<Vec<_>>>()?
            .join(", "))
    }

    /// Arguments of a direct call: a parameter declared `Int` receives a
    /// hybrid value, which the callee normalizes on entry (ADR 0126).
    fn call_args(&mut self, args: &[Expr], ints: &[bool]) -> Fallible<String> {
        let mut out = Vec::with_capacity(args.len());
        for (i, (arg, &int)) in args.iter().zip(ints).enumerate() {
            if int && self.is_int(arg) {
                let mut value = self.int(arg)?;
                let later_effects = args[i + 1..]
                    .iter()
                    .any(|r| !matches!(r.kind, ExprKind::Lit(_) | ExprKind::Var(_)));
                if self.unboxed.contains(&value) && later_effects {
                    value = self.temp(arg.span, value);
                }
                out.push(value);
            } else {
                out.push(self.expr(arg)?);
            }
        }
        Ok(out.join(", "))
    }

    /// The JavaScript variables that a closure at `s` reads. Resolve
    /// captures in the enclosing scope before binding parameters. Stable
    /// ordering keeps builds reproducible.
    fn captures(&mut self, s: Span) -> Fallible<Vec<String>> {
        let mut names: Vec<&str> = self.checked.closure_captures(s).collect();
        names.sort_unstable();
        let mut captures = vec![];
        for name in names {
            let id = self
                .locals
                .get(name)
                .cloned()
                .ok_or_else(|| unsupported(s, format!("missing captured local '{name}'")))?;
            // A `let mut` local is captured by value when the closure
            // is created (#217): later assignments outside, including
            // in-place updates of an owned container, do not reach it.
            // Unboxed Int and F64 locals are JavaScript variables that
            // an arrow function would read by reference, so they are
            // copied too.
            let int = self.unboxed.contains(&id);
            let float = self.floats.contains(&id);
            if !self.owned.contains(&id) && !int && !float {
                // The closure keeps another reference (ADR 0171).
                self.module.line(s, format!("share({id});"));
            }
            let id = if self.owned.contains(&id) || int || float {
                let snapshot = self.fresh();
                let value = if int || float {
                    id.clone()
                } else {
                    format!("share({id})")
                };
                self.module.line(s, format!("const {snapshot} = {value};"));
                if int {
                    self.unboxed.insert(snapshot.clone());
                }
                if float {
                    self.floats.insert(snapshot.clone());
                }
                self.locals.insert(name.to_owned(), snapshot.clone());
                snapshot
            } else {
                id
            };
            captures.push(id);
        }
        Ok(captures)
    }

    /// `Task.all(items, limit, worker)`. The worker becomes a function
    /// from an item to the `[function, arguments]` pair of its task, called
    /// just before the item's group starts. For a worker closure it
    /// evaluates the arguments of the task its body names (ADR 0170).
    /// The items, limit and worker of `Task.all`: the worker makes the job
    /// of one item.
    fn task_all(&mut self, args: &[Expr]) -> Fallible<(String, String, String)> {
        let items = self.expr(&args[0])?;
        let limit = self.expr(&args[1])?;
        let worker = self.fresh();
        match &args[2].kind {
            // An async closure is a worker like a named one (ADR 0199).
            ExprKind::Closure(c) if c.effects.async_callback => {
                let function = self.expr(&args[2])?;
                self.module.line(
                    args[2].span,
                    format!("const {worker} = item => [{function}, [item]];"),
                );
            }
            ExprKind::Closure(c) => {
                let Some((destructure, body)) = shiki_interpreter::worker_body(c) else {
                    unreachable!("checked worker closure")
                };
                let saved = self.locals.clone();
                self.captures(args[2].span)?;
                let param = self.bind(&c.params[0].0);
                self.module
                    .line(args[2].span, format!("const {worker} = ({param}) => {{"));
                self.unbox_params(c.params.iter().map(|(n, t)| (n, t.as_ref())));
                // A pattern parameter binds its names first (ADR 0223).
                for st in destructure {
                    self.statement(st)?;
                }
                // The inputs' types give a channel message its shape.
                let job = self.job(body)?;
                self.module.line(body.span, format!("return {job}; }};"));
                self.locals = saved;
            }
            ExprKind::Var(n) => {
                let function = match self.task_function(n, &[])? {
                    id if self.locals.contains_key(&n.text) => id,
                    id => self.generic_value(&n.text, id, args[2].span),
                };
                // The function is read now: a local's temporary is cleared
                // before the task group waits.
                self.module.line(
                    args[2].span,
                    format!("const {worker} = (f => item => [f, [item]])({function});"),
                );
            }
            _ => unreachable!("checked Task.all worker"),
        }
        Ok((items, limit, worker))
    }

    /// The shape of a message or mutex state of type `ty`, by which
    /// `transferItem` charges a Char as 8 bytes: `0` when it holds none.
    fn message_shape(&mut self, ty: Option<&Ty>) -> String {
        match ty {
            Some(Ty::Char) => "\"c\"".into(),
            ty => self.shape(ty).unwrap_or_else(|| "0".into()),
        }
    }

    /// The function of a task call to `n`. `args` are the call's
    /// arguments, if any: a channel message is charged by its type.
    fn task_function(&mut self, n: &Name, args: &[Expr]) -> Fallible<String> {
        if let Some(id) = self.locals.get(&n.text) {
            return Ok(self.temp(n.span, id.clone()));
        }
        use shiki_interpreter::sync_api;
        if sync_api::file_operation(&n.text) || sync_api::stream_operation(&n.text) {
            return Err(Diagnostic::new(
                "SHK-B001",
                n.span,
                format!(
                    "{} requires the native interpreter or --target native",
                    n.text
                ),
            ));
        }
        if let Some(op) = shiki_interpreter::sync_api::operation(&n.text) {
            self.sync = true;
            let shape = match op.as_str() {
                "Watch.new" => {
                    self.message_shape(args.first().and_then(|a| self.checked.type_at(a.span)))
                }
                "Watch.send" | "Broadcast.send" | "Channel.try_send" => {
                    self.message_shape(args.get(1).and_then(|a| self.checked.type_at(a.span)))
                }
                _ => "0".into(),
            };
            return Ok(format!(
                "channelTask.bind(null, {}, {}, {shape})",
                quote(&op),
                site(n.span)
            ));
        }
        if let Some(op) = shiki_interpreter::sync_api::tcp_operation(&n.text) {
            return Err(unsupported(n.span, op));
        }
        if let Some(id) = self.reference(&n.text, n.span) {
            // A generic async function receives the shapes of its
            // instantiation after its arguments, as in a direct call: a
            // `Channel.send` inside it charges `T` by them.
            let callee = self
                .functions
                .get(n.text.as_str())
                .map(|&i| &self.declarations[i]);
            return Ok(match callee.and_then(|f| self.type_shapes(f, args)) {
                Some(shapes) => format!("(($ctx, ...$args) => {id}($ctx, ...$args, {shapes}))"),
                None => id,
            });
        }
        match n.text.as_str() {
            "Db.query" | "Db.query_in" | "Db.execute" | "Db.execute_in" | "Db.begin"
            | "Db.commit" | "Db.rollback" => {
                let shape = self
                    .checked
                    .codec_javascript(n.span, &mut |_| "undefined".into())
                    .unwrap_or_else(|| "null".into());
                self.runtime.insert("dbTask");
                Ok(format!(
                    "dbTask.bind(null, {}, {shape}, {})",
                    quote(&n.text),
                    site(n.span)
                ))
            }
            "Fs.read_text"
            | "Fs.read_bytes"
            | "Fs.exists"
            | "Fs.list"
            | "Fs.write_text"
            | "Fs.write_bytes"
            | "Fs.replace_text"
            | "Fs.replace_bytes"
            | "Fs.create_dir"
            | "Http.get"
            | "Http.request"
            | "Uuid.v4"
            | "Env.get"
            | "Env.list"
            | "Random.bytes"
            | "Cli.args"
            | "Cli.stderr"
            | "Cli.exit"
            | "Cli.read_line"
            | "Cli.is_terminal"
            | "Task.sleep"
            | "Clock.now_millis"
            | "Clock.monotonic_nanos" => {
                self.host = true;
                Ok(format!(
                    "hostTask.bind(null, {}, {})",
                    quote(&n.text),
                    site(n.span)
                ))
            }
            "Channel.new" | "Channel.send" | "Channel.recv" | "Channel.close"
            | "Channel.select" => {
                self.sync = true;
                let payload = args.get(1).and_then(|a| self.checked.type_at(a.span));
                let shape = match payload {
                    _ if n.text != "Channel.send" => "0".into(),
                    ty => self.message_shape(ty),
                };
                Ok(format!(
                    "channelTask.bind(null, {}, {}, {shape})",
                    quote(&n.text),
                    site(n.span),
                ))
            }
            // Mutex, Semaphore and Atomic (sync.mjs).
            "Mutex.new"
            | "Semaphore.new"
            | "Atomic.new"
            | "Atomic.load"
            | "Atomic.store"
            | "Atomic.fetch_add"
            | "Atomic.compare_exchange" => {
                self.sync = true;
                let shape = match args.first() {
                    Some(state) if n.text == "Mutex.new" => {
                        let ty = self.checked.type_at(state.span);
                        self.message_shape(ty)
                    }
                    _ => "0".into(),
                };
                Ok(format!(
                    "lockTask.bind(null, {}, {}, {shape})",
                    quote(&n.text),
                    site(n.span),
                ))
            }
            _ => Err(unsupported(n.span, &n.text)),
        }
    }

    /// A prepared task for the runtime: `[function, arguments]`, called with
    /// the context of the task that runs it. Every argument, also of the
    /// tasks of a group, is evaluated here, before any task starts.
    /// The function and the arguments of a call of an async method
    /// (ADR 0200), called as `function($ctx, values)`: the method of the
    /// receiver's static type, or through a bound or a trait object the
    /// one of its runtime owner. The receiver, then the arguments, are
    /// evaluated here, before the task starts. Like the arguments of an
    /// async fn, nothing is handed to the task.
    fn async_method(&mut self, e: &Expr) -> Fallible<Option<(String, String)>> {
        let checked = self.checked;
        let e = checked.rewrite(e).unwrap_or(e);
        let ExprKind::Method(base, name, args) = &e.kind else {
            return Ok(None);
        };
        if shiki_interpreter::handler_shape(base, name) {
            return Ok(None);
        }
        let ty = match checked.rewrite(base) {
            Some(replacement) => checked.type_at(replacement.span),
            None => checked.type_at(base.span),
        };
        let op = name.text.as_str();
        let receiver = self.expr(base)?;
        let values = self.args(args)?;
        let values = if values.is_empty() {
            String::new()
        } else {
            format!(", {values}")
        };
        if let Some(Ty::Named(owner, _)) = ty
            && let Some(id) = self.methods.get(&(owner.as_str(), op)).cloned()
        {
            self.use_method(&id, e.span);
            return Ok(Some((id, format!("{receiver}{values}"))));
        }
        // A blanket trait impl covers every matching type with one function.
        if shiki_interpreter::is_qualified(op)
            && let Some(id) = self.methods.get(&("*", op)).cloned()
        {
            self.use_method(&id, e.span);
            return Ok(Some((id, format!("{receiver}{values}"))));
        }
        // A source trait implemented for a built-in type (ADR 0174).
        if shiki_interpreter::is_qualified(op)
            && let Some(owner) = ty.and_then(|t| self.checked.trait_owner(t))
            && let Some(id) = self.methods.get(&(owner.as_str(), op)).cloned()
        {
            self.use_method(&id, e.span);
            return Ok(Some((id, format!("{receiver}{values}"))));
        }
        let object = match ty {
            Some(Ty::Dyn(interface, _)) => Some(self.implementers.get(interface.as_str())),
            _ => None,
        };
        let mut cases = BTreeMap::new();
        let mut builtin = false;
        for (&(owner, method), id) in &self.methods {
            let candidate = object.is_none_or(|owners| owners.is_some_and(|o| o.contains(owner)));
            if method != op || !candidate {
                continue;
            }
            // A built-in owner is keyed by its JavaScript representation,
            // as for synchronous trait methods (ADR 0174).
            if let Some(keys) = builtin_keys(owner) {
                builtin = true;
                for key in keys {
                    cases.insert(key, id.clone());
                }
                continue;
            }
            cases.insert(format!("record:{owner}"), id.clone());
            for (&tag, &variant) in &self.variants {
                if variant == owner {
                    cases.insert(format!("variant:{tag}"), id.clone());
                }
            }
        }
        for id in cases.values() {
            self.use_method(id, e.span);
        }
        let fields = cases
            .iter()
            .map(|(key, id)| format!("[{}]: {id}", quote(key)))
            .collect::<Vec<_>>()
            .join(", ");
        let v = self.fresh();
        self.module.line(e.span, format!("const {v} = {receiver};"));
        let key = if builtin {
            format!("traitKey({v})")
        } else {
            format!("{v}.tag ? 'variant:' + {v}.tag : 'record:' + {v}.name")
        };
        Ok(Some((
            format!("({{{fields}}})[{key}]"),
            format!("{v}{values}"),
        )))
    }

    fn job(&mut self, e: &Expr) -> Fallible<String> {
        if let Some(replacement) = self.checked.rewrite(e) {
            return self.job(replacement);
        }
        if let Some((function, values)) = self.async_method(e)? {
            return Ok(format!("[{function}, [{values}]]"));
        }
        if let ExprKind::Method(v, n, args) = &e.kind
            && n.text == "handle"
            && let ExprKind::Var(op) = &v.kind
            && !self.locals.contains_key(&op.text)
            && self.operations.contains(op.text.as_str())
        {
            let pos = site(e.span);
            let job = self.job(&args[0])?;
            let handler = self.expr(&args[1])?;
            return Ok(format!(
                "[handleOperationAsync, [{}, {pos}, {job}, {handler}]]",
                quote(&op.text)
            ));
        }
        let ExprKind::Call(n, args) = &e.kind else {
            return Err(unsupported(e.span, "task expression"));
        };
        let pos = site(e.span);
        if let Some(ops) = shiki_interpreter::host_operations(&n.text) {
            self.host = true;
            let job = self.job(&args[0])?;
            let mut frames = vec![];
            for (op, handler) in ops.iter().zip(&args[1..]) {
                frames.push(format!("[{}, {}]", quote(op), self.expr(handler)?));
            }
            return Ok(format!(
                "[handleHost, [{pos}, {job}, [{}]]]",
                frames.join(", ")
            ));
        }
        match n.text.as_str() {
            "Console.capture" | "Console.handle" => {
                let job = self.job(&args[0])?;
                let handler = if args.len() > 1 {
                    format!(", {}", self.expr(&args[1])?)
                } else {
                    String::new()
                };
                Ok(format!("[withConsoleAsync, [{pos}, {job}{handler}]]"))
            }
            "Task.all" => {
                let (items, limit, worker) = self.task_all(args)?;
                Ok(format!("[taskAll, [{items}, {limit}, {worker}, {pos}]]"))
            }
            "Task.join" | "Task.zip" | "Task.select" => {
                let jobs = args
                    .iter()
                    .map(|arg| self.job(arg))
                    .collect::<Fallible<Vec<_>>>()?
                    .join(", ");
                Ok(match n.text.as_str() {
                    // One result per task as a tuple (ADR 0166).
                    "Task.zip" => format!("[zip, [[{jobs}], {pos}]]"),
                    "Task.select" => format!("[join, [[{jobs}], {pos}, true]]"),
                    _ => format!("[join, [[{jobs}], {pos}]]"),
                })
            }
            "Task.timeout" => {
                let ms = self.expr(&args[0])?;
                let job = self.job(&args[1])?;
                Ok(format!("[timeout, [{ms}, {job}, {pos}]]"))
            }
            // A task under a permit, or the update of a `Mutex[T]`. The
            // gate and the update are evaluated before the permit is taken.
            "Mutex.with" | "Semaphore.with" => {
                self.sync = true;
                let gate = self.expr(&args[0])?;
                if let Some(Ty::Shared("Mutex", state)) = self.checked.type_at(args[0].span) {
                    let shape = self.message_shape(Some(state));
                    let update = self.expr(&args[1])?;
                    Ok(format!("[updateCell, [{gate}, {update}, {shape}, {pos}]]"))
                } else {
                    let job = self.job(&args[1])?;
                    Ok(format!("[guarded, [{gate}, {job}, {pos}]]"))
                }
            }
            _ => {
                let function = self.task_function(n, args)?;
                let values = self.args(args)?;
                Ok(format!("[{function}, [{values}]]"))
            }
        }
    }

    fn task(&mut self, e: &Expr) -> Fallible<String> {
        if let Some(replacement) = self.checked.rewrite(e) {
            return self.task(replacement);
        }
        let pos = site(e.span);
        let mark = self.temps.len();
        let direct = matches!(&e.kind, ExprKind::Call(n, _) if shiki_interpreter::host_operations(&n.text).is_none() && !matches!(
            n.text.as_str(),
            "Task.all" | "Task.join" | "Task.zip" | "Task.select" | "Task.timeout"
                | "Mutex.with" | "Semaphore.with" | "Console.capture" | "Console.handle"
        ));
        let method = self.async_method(e)?;
        let direct = direct || method.is_some();
        let call = match &e.kind {
            _ if let Some((function, values)) = method => format!("{function}($ctx, {values})"),
            ExprKind::Call(n, args) if direct => {
                let function = self.task_function(n, args)?;
                let values = self.args(args)?;
                format!("{function}($ctx, {values})")
            }
            _ => {
                let job = self.job(e)?;
                format!("runJob($ctx, {job}, {pos})")
            }
        };
        // The arguments' temporaries are cleared before the function waits:
        // optimized code saves only the variables it reads later when it
        // suspends, so a variable written at an earlier, unoptimized wait
        // would keep its old value as long as the function runs (ADR 0175).
        let call = match self.released(mark, e) {
            Some(clear) => format!("promised({call}, {clear})"),
            None => call,
        };
        Ok(if direct {
            format!("resumed($ctx, await {call}, {pos})")
        } else {
            format!("await {call}")
        })
    }

    /// Arguments of println, format and the like, shown as displayed. A
    /// narrow float field of `format` keeps its exact value for `{:.2}`.
    fn shown_args(&mut self, args: &[Expr], format: bool) -> Fallible<String> {
        let mut out = vec![];
        for (i, arg) in args.iter().enumerate() {
            let code = self.expr(arg)?;
            let ty = self.checked.type_at(arg.span);
            // A format value that holds a Char or narrow float keeps its shape,
            // so `{}` and `{:?}` tell 'a' from "a" and format F32/F16/BF16 in
            // shortest form (ADR 0123, #418).
            let shape = match ty {
                _ if !format || i == 0 || self.checked.rewrite(arg).is_some() => None,
                Some(Ty::Char) => Some("'c'".to_string()),
                _ => self.shape(ty),
            };
            out.push(match ty {
                Some(Ty::Narrow(dt)) if format => format!("{{ narrow: {code}, dtype: '{dt:?}' }}"),
                _ => match shape {
                    Some(shape) => format!("{{ shaped: {code}, shape: {shape} }}"),
                    None => code,
                },
            });
        }
        Ok(out.join(", "))
    }

    /// `a.concat(b).concat(c)` on arrays: evaluate the operands from left to
    /// right, then allocate the result once. The host lowers `[..a, ..b, c]`
    /// as this chain (ADR 0359).
    fn concat_chain(&mut self, base: &Expr, last: &Expr, span: Span) -> Fallible<Option<String>> {
        let mut operands = vec![last];
        let mut root = base;
        while !self.consuming.contains(&root.span)
            && let ExprKind::Method(inner, name, args) = &root.kind
            && name.text == "concat"
            && let [arg] = args.as_slice()
        {
            operands.push(arg);
            root = inner;
        }
        if operands.len() == 1
            || self.checked.rewrite(root).is_some()
            || !matches!(self.checked.type_at(root.span), Some(Ty::Array(_)))
        {
            return Ok(None);
        }
        operands.push(root);
        let parts = operands
            .into_iter()
            .rev()
            .map(|part| self.expr(part))
            .collect::<Fallible<Vec<_>>>()?;
        Ok(Some(format!(
            "flattenArrays([{}], {})",
            parts.join(", "),
            site(span)
        )))
    }

    /// `len()` of an array, map or set as a JavaScript number, without the
    /// dispatch by name of the runtime's `method` (#1149).
    fn length(&mut self, base: &Expr, op: &str, args: &[Expr]) -> Fallible<Option<String>> {
        if self.autodiff || !args.is_empty() || self.checked.rewrite(base).is_some() {
            return Ok(None);
        }
        let field = match self.checked.type_at(base.span) {
            Some(Ty::Array(_)) => "length",
            Some(Ty::Map(..) | Ty::Set(_)) => "size",
            _ => return Ok(None),
        };
        let zero = match op {
            "len" => "",
            "is_empty" => " === 0",
            _ => return Ok(None),
        };
        Ok(Some(format!("{}.{field}{zero}", self.unshared(base, &[])?)))
    }

    /// The key of a `Map` or `Set` as the runtime stores it. Scalars and text
    /// stand for themselves, and `keyOf` interns the other values.
    fn key(&mut self, e: &Expr) -> Fallible<String> {
        let value = self.expr(e)?;
        Ok(if primitive(self.checked.type_at(e.span)) {
            value
        } else {
            self.temp(e.span, format!("keyOf({value})"))
        })
    }

    /// `base.get(key)` on a `Map` or an `Array`: whether the item exists, and
    /// the expression that reads it. Nothing may run between the two.
    fn lookup(&mut self, base: &Expr, key: &Expr) -> Fallible<Option<(String, String)>> {
        if self.checked.rewrite(base).is_some() {
            return Ok(None);
        }
        let later = std::slice::from_ref(key);
        match self.checked.type_at(base.span) {
            Some(Ty::Map(..)) => {
                let v = self.unshared(base, later)?;
                let k = self.key(key)?;
                Ok(Some((format!("{v}.has({k})"), format!("{v}.get({k})"))))
            }
            Some(Ty::Array(_)) => {
                let v = self.unshared(base, later)?;
                let i = self.int(key)?;
                let found = format!("{i} >= 0 && {i} < {v}.length");
                Ok(Some((found, format!("{v}[{i}]"))))
            }
            _ => Ok(None),
        }
    }

    /// The lookup of an `Option` that its only reader takes apart at once: a
    /// name for whether the item exists, and one for the item. A deeper item
    /// needs the value, whose depth the runtime checks.
    fn found(&mut self, option: &Expr) -> Fallible<Option<(String, String)>> {
        let ExprKind::Method(base, name, args) = &option.kind else {
            return Ok(None);
        };
        let shallow = match self.checked.type_at(option.span) {
            Some(Ty::Option(item)) => primitive(Some(item)),
            _ => false,
        };
        if !shallow || name.text != "get" || self.checked.rewrite(option).is_some() {
            return Ok(None);
        }
        let [key] = args.as_slice() else {
            return Ok(None);
        };
        let Some((found, item)) = self.lookup(base, key)? else {
            return Ok(None);
        };
        let found = self.plain(option.span, found);
        let item = self.plain(option.span, format!("{found} ? {item} : undefined"));
        Ok(Some((found, item)))
    }

    /// A basic method of a builtin type that is known here (#1149). `expr`
    /// has given the receiver and every argument a name, so they run in order
    /// and before the result, whether it reads them or not. The runtime of
    /// derivatives replaces `method`, so its programs keep the call.
    fn known_method(
        &mut self,
        base: &Expr,
        op: &str,
        args: &[Expr],
        span: Span,
    ) -> Fallible<Option<String>> {
        if self.autodiff || self.checked.rewrite(base).is_some() {
            return Ok(None);
        }
        if let Some(length) = self.length(base, op, args)? {
            return Ok(Some(if op == "len" {
                format!("BigInt({length})")
            } else {
                length
            }));
        }
        let ty = self.checked.type_at(base.span);
        let good = match ty {
            Some(Ty::Option(_)) => "Some",
            Some(Ty::Result(..)) => "Ok",
            _ => "",
        };
        let pos = site(span);
        let code = match (ty, op, args) {
            (Some(Ty::Map(..) | Ty::Array(_)), "get", [key]) => {
                let Some((found, item)) = self.lookup(base, key)? else {
                    return Ok(None);
                };
                format!(
                    "{found} ? variant(\"Some\", [{item}], {pos}) : variant(\"None\", [], {pos})"
                )
            }
            (Some(Ty::Map(..)), "contains_key", [key]) | (Some(Ty::Set(_)), "contains", [key]) => {
                let v = self.unshared(base, args)?;
                format!("{v}.has({})", self.key(key)?)
            }
            (Some(Ty::Option(_) | Ty::Result(..)), "unwrap_or", [other]) => {
                let (found, item) = match self.found(base)? {
                    Some(found) => found,
                    None => {
                        let v = self.expr(base)?;
                        (format!("{v}.tag === \"{good}\""), format!("{v}.fields[0]"))
                    }
                };
                format!("{found} ? {item} : {}", self.expr(other)?)
            }
            (Some(Ty::Option(_) | Ty::Result(..)), "unwrap", []) => {
                let (found, item, v) = match self.found(base)? {
                    Some((found, item)) => {
                        let none = format!("variant(\"None\", [], {})", site(base.span));
                        (found, item, none)
                    }
                    None => {
                        let v = self.expr(base)?;
                        let found = format!("{v}.tag === \"{good}\"");
                        (found, format!("{v}.fields[0]"), v)
                    }
                };
                let bits = width(ty);
                format!("{found} ? {item} : method($ctx, {v}, \"unwrap\", [], {bits}, {pos})")
            }
            (Some(Ty::Option(_)), "is_some" | "is_none", [])
            | (Some(Ty::Result(..)), "is_ok" | "is_err", []) => {
                let v = self.expr(base)?;
                let test = if matches!(op, "is_some" | "is_ok") {
                    "==="
                } else {
                    "!=="
                };
                format!("{v}.tag {test} \"{good}\"")
            }
            _ => return Ok(None),
        };
        Ok(Some(code))
    }

    fn method(&mut self, base: &Expr, name: &Name, args: &[Expr], span: Span) -> Fallible<String> {
        if name.text == "concat"
            && let [last] = args
            && let Some(joined) = self.concat_chain(base, last, span)?
        {
            return Ok(joined);
        }
        if name.text == "pop"
            && self.owned_pops.contains(&span)
            && let ExprKind::Var(n) = &base.kind
        {
            let id = self.locals[&n.text].clone();
            return Ok(format!("popOwned({id}, {})", site(span)));
        }
        // A consuming update in a `fold` or `Cell.update` callback (ADR 0158).
        if self.consuming.contains(&span)
            && let ExprKind::Var(n) = &base.kind
            && let Some(id) = self.locals.get(&n.text).cloned()
        {
            let args = self.args(args)?;
            return Ok(format!(
                "ownedMethod($ctx, {id}, {}, [{args}], {})",
                quote(&name.text),
                site(span)
            ));
        }
        // A builtin `fold` hands its accumulator to the callback and takes
        // it back; it shares the final result (ADR 0158).
        if name.text == "fold"
            && args.len() == 2
            && self.checked.rewrite(base).is_none()
            && matches!(
                self.checked.type_at(base.span),
                Some(Ty::Array(_) | Ty::Iterator(_) | Ty::Map(..) | Ty::Set(_))
            )
        {
            self.consumer(&args[1]);
        }
        // Rounds to nearest, as `Int.to_f64` does on every target.
        if name.text == "to_f64" && args.is_empty() && self.is_int(base) {
            return Ok(format!("Number({})", self.int(base)?));
        }
        // `unwrap` and `expect` hand on the payload of a value that is
        // itself handed on (ADR 0171).
        if matches!(name.text.as_str(), "unwrap" | "expect")
            && self.sinks.contains(&span)
            && matches!(
                self.checked.type_at(base.span),
                Some(Ty::Option(_) | Ty::Result(..))
            )
        {
            self.sinks.insert(base.span);
        }
        // A method of source code receives its receiver and arguments as
        // parameters (ADR 0171).
        let target = {
            let ty = match self.checked.rewrite(base) {
                Some(replacement) => self.checked.type_at(replacement.span),
                None => self.checked.type_at(base.span),
            };
            let op = name.text.as_str();
            if shiki_interpreter::is_hook(op) {
                ty.and_then(|t| self.checked.hook_owner(t))
                    .and_then(|owner| self.methods.get(&(owner.as_str(), op)).cloned())
            } else if let Some(Ty::Named(owner, _)) = ty {
                self.methods.get(&(owner.as_str(), op)).cloned()
            } else {
                None
            }
        };
        if let Some(id) = &target {
            let parts: Vec<&Expr> = std::iter::once(base).chain(args).collect();
            self.hand_args(id, &parts);
        }
        if let Some(code) = self.known_method(base, &name.text, args, span)? {
            return Ok(code);
        }
        // These builtin queries return no reference to their receiver.
        let query = query(self.checked.type_at(base.span), &name.text);
        let v = if query {
            self.unshared(base, args)?
        } else {
            self.expr(base)?
        };
        let args = self.args(args)?;
        let op = name.text.as_str();
        // An elaborated receiver (`@iterate(c)`) has the replacement's type.
        let ty = match self.checked.rewrite(base) {
            Some(replacement) => self.checked.type_at(replacement.span),
            None => self.checked.type_at(base.span),
        };
        // A standard-trait hook (ADR 0104): a source impl of the static
        // owner, else dynamic dispatch with the built-in behaviour.
        if shiki_interpreter::is_hook(op) {
            let checked = self.checked;
            if let Some(owner) = ty.and_then(|t| checked.hook_owner(t))
                && let Some(id) = self.methods.get(&(owner.as_str(), op)).cloned()
            {
                self.use_method(&id, span);
                return Ok(self.handed(span, format!("{id}($ctx, {v}, {args})")));
            }
            let shape = match op {
                "@to_string" => match self.shape(ty) {
                    Some(shape) => format!(", {shape}"),
                    None => String::new(),
                },
                _ => String::new(),
            };
            return Ok(format!(
                "callHook($ctx, {v}, {}, [{args}], {}{shape})",
                quote(op),
                site(span)
            ));
        }
        if op == "len"
            && matches!(
                ty,
                Some(Ty::Array(_) | Ty::String | Ty::Map(..) | Ty::Set(_))
            )
        {
            return Ok(format!("lengthOf({v})"));
        }
        if let Some(Ty::Named(owner, _)) = ty
            && let Some(id) = self.methods.get(&(owner.as_str(), op)).cloned()
        {
            self.use_method(&id, span);
            return Ok(self.handed(span, format!("{id}($ctx, {v}, {args})")));
        }
        // A source trait implemented for a built-in type (ADR 0174): the
        // static type names the implementation, even where the value
        // alone could not (`Char` and `String`, `Int` and `U8`).
        if shiki_interpreter::is_qualified(op)
            && let Some(owner) = ty.and_then(|t| self.checked.trait_owner(t))
            && let Some(id) = self.methods.get(&(owner.as_str(), op)).cloned()
        {
            self.use_method(&id, span);
            return Ok(self.handed(span, format!("{id}($ctx, {v}, {args})")));
        }
        // A blanket trait impl covers every matching type with one function.
        if shiki_interpreter::is_qualified(op)
            && let Some(id) = self.methods.get(&("*", op)).cloned()
        {
            self.use_method(&id, span);
            return Ok(self.handed(span, format!("{id}($ctx, {v}, {args})")));
        }
        // Calls through trait bounds and trait objects (ADR 0080) retain the
        // runtime owner. Build the dispatch table in stable order and use
        // compiler-generated IDs.
        // A trait object holds only implementations of its own trait, so
        // its table never mentions unrelated methods of the same name
        // (which may not even lower on this target).
        let object = match ty {
            Some(Ty::Dyn(interface, _)) => Some(self.implementers.get(interface.as_str())),
            _ => None,
        };
        if let Some(Ty::Param(_) | Ty::Dyn(..)) = ty {
            let mut cases = BTreeMap::new();
            let mut builtin = false;
            for (&(owner, method), id) in &self.methods {
                let candidate = match object {
                    Some(owners) => owners.is_some_and(|o| o.contains(owner)),
                    None => true,
                };
                if method == op && candidate {
                    self.callers.record(&self.current, id);
                    if self.used_methods.insert(id.clone()) {
                        let caller = self.current.clone();
                        self.origin.entry(id.clone()).or_insert((caller, span));
                    }
                    // A built-in owner is keyed by its JavaScript
                    // representation (ADR 0174); the checker admits one
                    // implementer per representation here.
                    if let Some(keys) = builtin_keys(owner) {
                        builtin = true;
                        for key in keys {
                            cases.insert(key, id);
                        }
                        continue;
                    }
                    // Record type names and enum constructor names are in
                    // different namespaces and can have the same spelling.
                    cases.insert(format!("record:{owner}"), id);
                    for (&tag, &name) in &self.variants {
                        if name == owner {
                            cases.insert(format!("variant:{tag}"), id);
                        }
                    }
                }
            }
            // Without an implementation no trait object or bounded call can
            // reach this dispatch at runtime, so an empty table is never
            // consulted.
            let source_method = shiki_interpreter::is_qualified(op)
                || self.program.traits.iter().any(|t| {
                    t.methods.iter().any(|m| {
                        m.name.text == op && m.params.first().is_some_and(|(n, _)| n.text == "self")
                    })
                });
            if !cases.is_empty() || object.is_some() || source_method {
                let fields = cases
                    .iter()
                    .map(|(key, id)| format!("[{}]: {id}", quote(key)))
                    .collect::<Vec<_>>()
                    .join(", ");
                let key = if builtin {
                    format!("traitKey({v})")
                } else {
                    format!("{v}.tag ? 'variant:' + {v}.tag : 'record:' + {v}.name")
                };
                return Ok(format!("share(({{{fields}}})[{key}]($ctx, {v}, {args}))"));
            }
        }
        // Vectors and matrices are arrays and arrays of rows (ADR 0107).
        if let Some(Ty::Sized(..)) = ty {
            let bits = width(leaf(ty));
            return Ok(match op {
                "len" | "get" | "iter" => format!(
                    "method($ctx, {v}, {}, [{args}], {bits}, {})",
                    quote(op),
                    site(span)
                ),
                _ => {
                    // The unit of a result element; `norm` keeps the element unit.
                    let extras = element_extras(self.checked.type_at(span));
                    let extras = if extras.is_empty() {
                        ", undefined".into()
                    } else {
                        extras
                    };
                    format!(
                        "sizedMethod({v}, {}, [{args}], {bits}, {}{extras})",
                        quote(op),
                        site(span)
                    )
                }
            });
        }
        // Zero-copy views (ADR 0252) run in views.mjs. A StrView is a
        // string, so its other methods are the String methods.
        match (ty, op) {
            (Some(Ty::Slice(_)), _) if op != "to_string" => {
                return Ok(format!(
                    "sliceMethod($ctx, {v}, {}, [{args}], {})",
                    quote(op),
                    site(span)
                ));
            }
            (Some(Ty::Array(_)), "as_slice" | "as_view" | "view") => {
                return Ok(format!(
                    "sliceMethod($ctx, {v}, {}, [{args}], {})",
                    quote(op),
                    site(span)
                ));
            }
            (Some(Ty::String | Ty::StrView), "as_view" | "view") | (Some(Ty::StrView), "slice") => {
                return Ok(format!(
                    "textView({v}, {}, [{args}], {})",
                    quote(op),
                    site(span)
                ));
            }
            _ => {}
        }
        let ty = match ty {
            Some(Ty::StrView) => Some(&Ty::String),
            _ => ty,
        };
        // Reverse-mode differentiation runs in autodiff.mjs (ADR 0184): of
        // an F64, an Array[F64], a tensor, or a struct or tuple of them
        // (ADR 0165) unless the struct has a function field of that name.
        if matches!(op, "grad" | "value_and_grad" | "hvp" | "second_derivative")
            && match ty {
                Some(owner @ Ty::Named(..)) => (self.checked.display_fields(owner))
                    .is_none_or(|fields| fields.iter().all(|(field, _)| *field != op)),
                Some(Ty::F64 | Ty::Numeric(Numeric::Tensor(..)) | Ty::Shape(..)) => true,
                Some(Ty::Array(item)) => **item == Ty::F64,
                _ => false,
            }
        {
            self.differentiates = true;
            return Ok(format!(
                "differentiate($ctx, {v}, {}, [{args}], {})",
                quote(op),
                site(span)
            ));
        }
        if let Some(Ty::Named(_, _)) = ty {
            // A checked call without a nominal method invokes a function field.
            return Ok(format!(
                "invoke($ctx, {v}.fields[{}], {}, {args})",
                quote_field(op),
                site(span)
            ));
        }
        if matches!(ty, Some(Ty::Numeric(_) | Ty::Shape(..))) {
            if let Some(factor) = op.strip_prefix("in_").and_then(si_factor) {
                return Ok(format!("({v}.value / {factor:?})"));
            }
            if matches!(ty, Some(Ty::Numeric(Numeric::Quantity(_))))
                && matches!(
                    op,
                    "sqrt" | "pow" | "powi" | "min" | "max" | "@to" | "@format_unit"
                )
            {
                let unit = match self.checked.type_at(span) {
                    Some(Ty::Numeric(Numeric::Quantity(dim))) => quote(&dim.to_string()),
                    _ => "undefined".into(),
                };
                return Ok(format!(
                    "quantityMethod({v}, {}, [{args}], {}, {unit})",
                    quote(op),
                    site(span)
                ));
            }
            return match op {
                // Elementwise through the callback, rounded to the dtype (ADR 0165).
                "to_string" => Ok(format!("display({v})")),
                "as_slice" => Ok(format!(
                    "sliceMethod($ctx, {v}.data, 'as_slice', [], {})",
                    site(span)
                )),
                "with_data" => Ok(format!(
                    "scientificMethod({v}, 'with_data', [{args}], {})",
                    site(span)
                )),
                "map" => Ok(format!("tensorMap($ctx, {v}, {args}, {})", site(span))),
                "value" | "is_finite" | "abs" | "real" | "imag" | "arg" | "conj" | "data"
                | "shape" | "mean" | "sum" | "to_csv" | "transpose" | "matmul" | "solve"
                | "least_squares" | "add_bias" | "relu" | "tanh" | "stop_gradient" | "exp"
                | "sqrt" | "softmax" | "max" | "row_sum" | "row_mean" | "row_max" => Ok(format!(
                    "scientificMethod({v}, {}, [{args}], {})",
                    quote(op),
                    site(span)
                )),
                // Dense factorizations of linear.rs (ADR 0180).
                "inverse" | "determinant" | "lu" | "cholesky" | "eigh" | "svd" => {
                    self.runtime.insert("tensorFactor");
                    Ok(format!("tensorFactor({v}, {}, {})", quote(op), site(span)))
                }
                _ => Err(unsupported(name.span, format!("method '{op}'"))),
            };
        }
        if let Some(Ty::Array(item)) = ty {
            if matches!(op, "fft" | "ifft" | "rfft") {
                return Ok(format!("fourierOp({v}, {}, {})", quote(op), site(span)));
            }
            if op == "window" {
                let dtype = match **item {
                    Ty::Narrow(dt) => quote(&format!("{dt:?}")),
                    _ => "undefined".into(),
                };
                return Ok(format!("windowOp({v}, {args}, {dtype}, {})", site(span)));
            }
        }
        // A built-in value prints as println shows it (ADR 0121).
        if op == "to_string"
            && let Some(shape) = self.shape(ty)
        {
            return Ok(format!("display({v}, {shape})"));
        }
        if matches!(ty, Some(Ty::Char)) && op != "to_string" {
            return Ok(format!(
                "charMethod({v}, {}, [{args}], {})",
                quote(op),
                site(span)
            ));
        }
        if let Some(dtype) = Dtype::conversion(op) {
            return Ok(format!("rounded('{dtype:?}', {v})"));
        }
        if matches!(ty, Some(Ty::Param(_))) {
            return Err(unsupported(name.span, format!("method '{op}'")));
        }
        if let Some(target) = Width::conversion(op) {
            let bits = width(Some(&Ty::Fixed(target)));
            return Ok(format!("convertInteger({v}, {bits}, {})", site(span)));
        }
        if let Some(Ty::Iterator(item)) = ty
            && matches!(op, "sum" | "product")
        {
            let bits = width(Some(item));
            let dtype = match **item {
                Ty::Narrow(dt) => format!("{dt:?}"),
                _ => "F64".to_owned(),
            };
            return Ok(format!(
                "reduceNumbers($ctx, {v}, {}, {bits}, '{dtype}', {})",
                quote(op),
                site(span)
            ));
        }
        // What `method` calls for an F64, without the rest of the runtime.
        if matches!(ty, Some(Ty::F64))
            && !self.autodiff
            && let Some(function) = match op {
                "sqrt" => Some("Math.sqrt"),
                "floor" => Some("Math.floor"),
                "ceil" => Some("Math.ceil"),
                "trunc" => Some("Math.trunc"),
                "abs" => Some("Math.abs"),
                "sin" => Some("fmSin"),
                "cos" => Some("fmCos"),
                "tan" => Some("fmTan"),
                "tanh" => Some("fmTanh"),
                "exp" => Some("fmExp"),
                "ln" => Some("fmLog"),
                _ => None,
            }
        {
            return Ok(format!("{function}({v})"));
        }
        let bits = width(ty);
        match op {
            "checked_add"
            | "checked_sub"
            | "checked_mul"
            | "checked_div"
            | "checked_rem"
            | "saturating_add"
            | "wrapping_add"
            | "to_int"
            | "to_string"
            | "to_f64"
            | "to_int_round"
            | "to_f64_round"
            | "is_finite"
            | "abs"
            | "sqrt"
            | "sin"
            | "cos"
            | "exp"
            | "tanh"
            | "ln"
            | "len"
            | "is_empty"
            | "get"
            | "first"
            | "next"
            | "last"
            | "join"
            | "push"
            | "slice"
            | "zip"
            | "insert"
            | "remove"
            | "contains_key"
            | "contains"
            | "keys"
            | "values"
            | "iter"
            | "map"
            | "filter"
            | "take"
            | "collect"
            | "fold"
            | "enumerate"
            | "trim"
            | "split"
            | "byte_len"
            | "skip"
            | "take_while"
            | "skip_while"
            | "any"
            | "all"
            | "find_map"
            | "count"
            | "position"
            | "filter_map"
            | "find"
            | "reduce"
            | "try_fold"
            | "sorted"
            | "lines"
            | "join_path"
            | "parent"
            | "file_name"
            | "to_fixed"
            | "starts_with"
            | "ends_with"
            | "unwrap_or"
            | "is_none"
            | "and_then"
            | "or_else"
            | "unwrap"
            | "expect"
            | "unwrap_or_else"
            | "ok"
            | "err"
            | "is_some"
            | "is_ok"
            | "is_err"
            | "ok_or"
            | "map_err"
            | "stop_gradient"
            | "floor"
            | "ceil"
            | "round"
            | "trunc"
            | "min"
            | "max"
            | "clamp"
            | "pow"
            | "powi"
            | "tan"
            | "asin"
            | "acos"
            | "atan"
            | "atan2"
            | "sinh"
            | "cosh"
            | "log10"
            | "log2"
            | "hypot"
            | "total_cmp"
            | "cmp"
            | "signum"
            | "replace"
            | "to_lower"
            | "to_upper"
            | "chars"
            | "substring"
            | "split_whitespace"
            | "repeat"
            | "pad_start"
            | "pad_end"
            | "format"
            | "coordinates"
            | "sort_by"
            | "sort_by_key"
            | "index_of"
            | "dedup"
            | "unique"
            | "windows"
            | "chunks"
            | "concat"
            | "extend"
            | "reverse"
            | "entries"
            | "nth"
            | "front"
            | "back"
            | "peek"
            | "pop"
            | "pop_front"
            | "pop_back"
            | "push_front"
            | "push_back"
            | "min_key"
            | "max_key"
            | "range"
            | "range_inclusive"
            | "to_deque"
            | "to_sorted_map"
            | "to_sorted_set"
            | "to_min_heap"
            | "to_max_heap"
            | "to_min_heap_by_key"
            | "to_max_heap_by_key"
            | "min_by_key"
            | "max_by_key"
            | "rev"
            | "chain"
            | "flat_map"
            | "step_by"
            | "trim_start"
            | "trim_end"
            | "trim_matches"
            | "strip_prefix"
            | "strip_suffix"
            | "split_once"
            | "rsplit_once"
            | "rfind"
            | "splitn"
            | "replacen"
            | "is_ascii"
            | "eq_ignore_case"
            | "count_ones"
            | "count_zeros"
            | "leading_zeros"
            | "trailing_zeros"
            | "rotate_left"
            | "rotate_right"
            | "swap_bytes"
            | "bit"
            | "with_bit"
            | "is_permutation_of"
            | "add"
            | "sub"
            | "mul"
            | "div"
            | "scale"
            | "add_scaled"
            | "shift"
            | "shift2d"
            | "roll2d"
            | "stencil2d"
            | "select"
            | "union"
            | "intersection"
            | "difference"
            | "symmetric_difference"
            | "is_subset"
            | "is_superset"
            | "to_array"
            | "set"
            | "with" => Ok(format!(
                "method($ctx, {v}, {}, [{args}], {bits}, {})",
                quote(op),
                site(span)
            )),
            // Collection and numeric additions (ADR 0115).
            "remove_at" | "swap" | "fill" | "split_at" | "is_sorted" | "flatten"
            | "is_disjoint" | "get_or" | "__key" | "__value" | "__entry" | "__seed" | "update" | "upsert" | "merge" | "map_values" | "scan"
            | "cycle" | "unzip" | "collect_string" | "for_each" | "min_by" | "max_by"
            | "wrapping_sub" | "wrapping_mul" | "wrapping_neg" | "saturating_sub"
            | "saturating_mul" | "rem_euclid" | "div_euclid" | "checked_neg" | "checked_abs"
            | "checked_pow" | "to_string_radix" | "to_char" | "is_nan" | "is_infinite" | "cbrt"
            | "to_bits"
            // Option, Result, Int and F64 additions (ADR 0137).
            | "map_or" | "is_some_and" | "is_ok_and" | "is_err_and" | "ok_or_else"
            | "unwrap_err" | "xor" | "isqrt" | "ilog2" | "ilog10" | "abs_diff" | "gcd"
            | "lcm" | "is_power_of_two" | "fract" | "recip" | "to_degrees" | "to_radians"
            | "exp2" | "ln_1p" | "exp_m1" | "asinh" | "acosh" | "atanh" | "log" | "copysign"
            | "mul_add" | "is_sign_negative" | "is_sign_positive"
            // More collection, text and Option/Result methods (ADR 0143, #446).
            | "or" | "map_while" | "counts" | "retain" | "par_map" | "par_filter" | "par_reduce" | "last_index_of" | "chunks_exact"
            | "dedup_by_key" | "unique_by_key" | "contains_value" | "char_byte_indices" | "char_indices" | "rsplit"
            | "trim_start_matches" | "trim_end_matches" | "transpose" | "map_or_else" | "and"
            | "expect_err" | "try_for_each" | "rposition" | "intersperse" => Ok(format!(
                "method($ctx, {v}, {}, [{args}], {bits}, {})",
                quote(op),
                site(span)
            )),
            // Sorting helpers (ADR 0091) share the runtime's method dispatch.
            "binary_search"
            | "binary_search_by_key"
            | "partition"
            | "group_by_key"
            // Practical additions (ADR 0359).
            | "group_by"
            | "sorted_desc"
            | "to_map"
            | "then"
            | "top_k"
            | "bottom_k"
            | "top_k_by_key"
            | "bottom_k_by_key"
            // Reachability over an adjacency list (#221).
            | "reachable"
            // collect() into Result/Option (#215).
            | "@sequence" => Ok(format!(
                "method($ctx, {v}, {}, [{args}], {bits}, {})",
                quote(op),
                site(span)
            )),
            _ => Err(unsupported(name.span, format!("method '{op}'"))),
        }
    }

    fn place_type(&self, root: Option<&Ty>, path: &[Place]) -> Option<Ty> {
        let mut cur = root?.clone();
        for step in path {
            match step {
                Place::Index(_) => {
                    cur = match cur {
                        Ty::Array(item) | Ty::Soa(item) | Ty::EnumMap(_, item) => *item,
                        Ty::Sized(item, dims) if dims.len() > 1 => {
                            Ty::Sized(item, dims[1..].to_vec())
                        }
                        Ty::Sized(item, _) => *item,
                        _ => return None,
                    };
                }
                Place::Field(field) => {
                    cur = match &cur {
                        Ty::Named(name, args) if name == shiki_syntax::TUPLE => {
                            let idx: usize = field.text.parse().ok()?;
                            args.get(idx)?.clone()
                        }
                        _ => {
                            self.checked
                                .binding_record(&cur)?
                                .0
                                .into_iter()
                                .find(|(k, _)| k == &field.text)?
                                .1
                        }
                    };
                }
            }
        }
        Some(cur)
    }

    fn round(&self, span: Span, code: String) -> String {
        match self.checked.type_at(span) {
            Some(Ty::Narrow(dtype)) => format!("rounded('{dtype:?}', {code})"),
            _ => code,
        }
    }

    fn optional(&mut self, e: Option<&Expr>) -> Fallible<String> {
        e.map_or_else(|| Ok("undefined".into()), |x| self.expr(x))
    }

    fn expr(&mut self, e: &Expr) -> Fallible<String> {
        use ExprKind::*;
        // The checker's elaboration of a standard-trait use (ADR 0104).
        let checked = self.checked;
        if let Some(replacement) = checked.rewrite(e) {
            return self.expr(replacement);
        }
        let s = e.span;
        let pos = site(s);
        let code = match &e.kind {
            Construct(spec, input, csv) => {
                let spec = bindings::scientific(spec, s)?;
                let v = self.expr(input)?;
                format!("construct({spec}, {v}, {csv}, {pos})")
            }
            Lit(l) => return literal(l, s),
            // Ghost: only the verifier reads a quantifier (ADR 0073).
            Quantifier(..) => return literal(&Literal::Bool(true), s),
            // An operation as a function value (ADR 0154).
            Var(n)
                if !self.locals.contains_key(&n.text)
                    && self.operations.contains(n.text.as_str()) =>
            {
                format!("operation({}, {pos})", quote(&n.text))
            }
            Var(n) => {
                let name = n.text.as_str();
                let global = !self.locals.contains_key(name);
                if let Some(id) = self
                    .locals
                    .get(name)
                    .cloned()
                    .or_else(|| self.reference(name, n.span))
                {
                    if global {
                        self.generic_value(name, id, e.span)
                    } else if self.consuming.contains(&e.span) {
                        // Handed back to `fold` or `Cell.update` (ADR 0158).
                        id
                    } else if self.unboxed.contains(&id) {
                        format!("big({id})")
                    } else if self.keeps(n, e.span) || primitive(self.checked.type_at(e.span)) {
                        id
                    } else {
                        // Another reference to the value: it is no longer
                        // the only one (ADR 0171).
                        format!("share({id})")
                    }
                } else if name == "F64.PI" {
                    return Ok("Math.PI".into());
                } else if name == "F64.E" {
                    return Ok("Math.E".into());
                } else if let Some(limit) = shiki_syntax::float_limit(name) {
                    // F64 and F32 limits (ADR 0115), non-finite ones included.
                    let (Literal::Float(x) | Literal::Narrow(_, x)) = limit else {
                        unreachable!("float limit")
                    };
                    return Ok(match x {
                        x if x.is_nan() => "NaN".into(),
                        x if x.is_infinite() => {
                            (if x > 0.0 { "Infinity" } else { "-Infinity" }).into()
                        }
                        x => format!("{x:?}"),
                    });
                } else if matches!(name, "Int.MAX" | "I64.MAX") {
                    return Ok(format!("{}n", i64::MAX));
                } else if matches!(name, "Int.MIN" | "I64.MIN") {
                    return Ok(format!("{}n", i64::MIN));
                } else if let Some(Ty::Fixed(width)) = self.checked.type_at(s)
                    && let Some((_, limit)) = name.split_once('.')
                    && let Some(fixed) = width.limit(limit)
                {
                    return Ok(format!("{fixed}n"));
                } else if self.checked.is_variant_ctor_value(n.span) {
                    let t = self
                        .checked
                        .constructor_tag(n.span)
                        .unwrap_or_else(|| name.rsplit('.').next().unwrap());
                    format!(
                        "aggregate(($parent, ...$a) => variant({}, $a, {pos}), [], {pos})",
                        quote(t)
                    )
                } else if self.variants.contains_key(name.rsplit('.').next().unwrap()) {
                    format!(
                        "variant({}, [], {pos})",
                        quote(name.rsplit('.').next().unwrap())
                    )
                } else {
                    return Err(unsupported(s, name));
                }
            }
            // A lemma call is a proof step, never run (ADR 0089).
            Call(..) if self.checked.erased_call(e) => "undefined".into(),
            // A user effect operation (ADR 0154).
            Call(n, args)
                if !self.locals.contains_key(&n.text)
                    && self.operations.contains(n.text.as_str()) =>
            {
                let a = self.args(args)?;
                format!("perform($ctx, {}, {pos}, [{a}])", quote(&n.text))
            }
            Call(n, args) => {
                let name = n.text.as_str();
                // `c.update(f)` moves the payload through `f` (ADR 0158).
                if name == "@cell"
                    && let [op, _, callback] = args.as_slice()
                    && matches!(&op.kind, Lit(Literal::String(s)) if &**s == "update")
                {
                    self.consumer(callback);
                }
                if !self.locals.contains_key(name)
                    && let Some(call) = self.codec(n, args, &pos)?
                {
                    return Ok(call);
                }
                let local = self.locals.get(name).cloned().map(|v| self.temp(n.span, v));
                let direct = match (&local, self.functions.get(name)) {
                    (None, Some(&i)) if self.int_params[i].len() == args.len() => {
                        Some(self.int_params[i].clone())
                    }
                    _ => None,
                };
                // A function of source code receives its arguments as
                // parameters; a constructor that is handed on hands on its
                // parts (ADR 0171).
                let tag = name.rsplit('.').next().unwrap();
                let coop = local.is_none()
                    && self.awaits
                    && self
                        .functions
                        .get(name)
                        .is_some_and(|i| self.coop_sync.contains(i));
                if local.is_none()
                    && !coop
                    && let Some(&i) = self.functions.get(name)
                {
                    let parts: Vec<&Expr> = args.iter().collect();
                    self.hand_args(&format!("f{i}"), &parts);
                } else if local.is_none()
                    && self.sinks.contains(&s)
                    && self.variants.contains_key(tag)
                {
                    self.sinks.extend(args.iter().map(|a| a.span));
                }
                let mark = self.temps.len();
                let a = if let Some(ints) = direct {
                    self.call_args(args, &ints)?
                } else if matches!(name, "format" | "print" | "println" | "eprintln") {
                    self.shown_args(args, name == "format")?
                } else {
                    self.args(args)?
                };
                if let Some(id) = local {
                    format!("invoke($ctx, {id}, {pos}, {a})")
                } else if let Some(op) = shiki_interpreter::bytes::intrinsic(name) {
                    format!("denseBytes({},[{a}],{pos})", quote(op.name()))
                } else if let Some(id) = self.reference(name, n.span) {
                    let callee = self.functions.get(name).map(|&i| &self.declarations[i]);
                    let target = if coop { format!("{id}$a") } else { id };
                    let call = match callee.and_then(|f| self.type_shapes(f, args)) {
                        Some(shapes) => format!("{target}($ctx, {a}, {shapes})"),
                        None => format!("{target}($ctx, {a})"),
                    };
                    if coop {
                        let call = match self.released(mark, e) {
                            Some(clear) => format!("promised({call}, {clear})"),
                            None => call,
                        };
                        format!("resumed($ctx, await {call}, {pos})")
                    } else {
                        self.handed(s, call)
                    }
                } else if let Some(id) = self.statics.get(name).cloned() {
                    self.use_method(&id, n.span);
                    format!("share({id}($ctx, {a}))")
                } else if name == "@static" {
                    self.generic_statics = true;
                    format!("staticCall($ctx, {pos}, {a})")
                } else if name == "@cell" {
                    format!("cellOp($ctx, {pos}, {a})")
                } else if name == "@iterate" {
                    format!("iterateValue({a}, {pos})")
                } else if self.checked.is_complex_constructor(name) {
                    format!("complexValue({a})")
                } else if self.variants.contains_key(tag) {
                    format!("variant({}, [{a}], {pos})", quote(tag))
                } else {
                    match name {
                        "Console.capture" | "Console.handle" => {
                            format!("withConsole($ctx, {pos}, {a})")
                        }
                        "format" => format!("formatValues([{a}],{pos})"),
                        "eprintln" => match self.shape(self.checked.type_at(args[0].span)) {
                            Some(shape) => format!("echo($ctx,{a},true,{pos},true,{shape})"),
                            None => format!("echo($ctx,{a},true,{pos},true)"),
                        },
                        "print" | "println" => {
                            let newline = name == "println";
                            match self.shape(self.checked.type_at(args[0].span)) {
                                Some(shape) => {
                                    format!("echo($ctx, {a}, {newline}, {pos}, false, {shape})")
                                }
                                None => format!("echo($ctx, {a}, {newline}, {pos})"),
                            }
                        }
                        "Ai.quantize_i8" | "Ai.logits" | "Ai.logits_i8" => {
                            self.inference = true;
                            format!("localInference({}, [{a}], {pos})", quote(name))
                        }
                        "Bytes.utf8"
                        | "Bytes.from_utf8"
                        | "Bytes.from_latin1"
                        | "Bytes.from_windows1252"
                        | "Bytes.from_shift_jis"
                        | "Bytes.hex"
                        | "Bytes.from_hex"
                        | "Bytes.base64"
                        | "Bytes.from_base64"
                        | "Bytes.base64url"
                        | "Bytes.from_base64url"
                        | "Bytes.to_latin1"
                        | "Bytes.to_windows1252"
                        | "Bytes.to_shift_jis" => {
                            self.bytes = true;
                            format!("byteMethod({}, {a}, {pos})", quote(name))
                        }
                        // The host operations of std.text (ADR 0385).
                        "Bytes.normalize" | "Bytes.is_normalized" => {
                            self.bytes = true;
                            format!("normalizeText({}, [{a}], {pos})", quote(name))
                        }
                        "Bytes.f32_to_be" | "Bytes.f32_to_le" | "Bytes.f32_from_be"
                        | "Bytes.f32_from_le" | "Bytes.f64_to_be" | "Bytes.f64_to_le"
                        | "Bytes.f64_from_be" | "Bytes.f64_from_le" => {
                            self.bytes = true;
                            format!("floatBytes({}, {a}, {pos})", quote(name))
                        }
                        "Deque.new"
                        | "BinaryHeap.new"
                        | "BinaryHeap.min"
                        | "BinaryHeap.max"
                        | "BinaryHeap.min_by_key"
                        | "BinaryHeap.max_by_key" => {
                            format!("emptyQueue({}, [{a}][0], {pos})", quote(name))
                        }
                        "Char.from_int" => format!("charFromInt({a}, {pos})"),
                        // The reader of std.serde.parse_json (ADR 0221).
                        "Json.parse_value" => {
                            self.runtime.insert("serdeParseJson");
                            format!("serdeParseJson({a}, {pos})")
                        }
                        // Only lower implemented primitives. New std operations must
                        // reach the SHK-B001 fallback until their JS adapter exists.
                        // std.time, std.regex and std.hash primitives in
                        // their own runtime files (ADR 0178, ADR 0179).
                        "Calendar.date"
                        | "Calendar.format"
                        | "Calendar.format_millis"
                        | "Calendar.parse"
                        | "Calendar.parts"
                        | "Calendar.resolve"
                        | "Calendar.strftime"
                        | "Calendar.strptime" => {
                            self.runtime.insert("calendarOp");
                            if !matches!(name, "Calendar.date" | "Calendar.parse") {
                                self.runtime.insert("tzdata");
                            }
                            format!("calendarOp({}, [{a}], {pos})", quote(name))
                        }
                        "Regex.capture"
                        | "Regex.capture_named"
                        | "Regex.captures"
                        | "Regex.captures_all"
                        | "Regex.escape"
                        | "Regex.find"
                        | "Regex.find_all"
                        | "Regex.find_all_spans"
                        | "Regex.find_span"
                        | "Regex.is_match"
                        | "Regex.replace"
                        | "Regex.replace_all"
                        | "Regex.replace_all_expand"
                        | "Regex.replace_expand"
                        | "Regex.segments"
                        | "Regex.split" => {
                            self.runtime.insert("regexOp");
                            format!("regexOp({}, [{a}], {pos})", quote(name))
                        }
                        "SciFormat.parquet_decode" | "SciFormat.parquet_encode" => {
                            self.runtime.insert("parquetOp");
                            format!("parquetOp({}, [{a}], {pos})", quote(name))
                        }
                        "Linear.solve"
                        | "Linear.least_squares"
                        | "Linear.svd"
                        | "Linear.eig"
                        | "Linear.csr"
                        | "Linear.coo"
                        | "Linear.spmv"
                        | "Linear.tridiagonal"
                        | "Linear.banded"
                        | "Linear.cg"
                        | "Linear.mean_zero_cg"
                        | "Linear.laplacian"
                        | "Linear.evolve"
                        | "Linear.bicgstab" => {
                            self.runtime.insert("linearOp");
                            format!("linearOp({}, [{a}], {pos})", quote(name))
                        }
                        "Linear.sparse_ordering"
                        | "Linear.sparse_cholesky"
                        | "Linear.sparse_cholesky_solve"
                        | "Linear.sparse_lu"
                        | "Linear.sparse_lu_solve"
                        | "Linear.mean_zero_direct" => {
                            self.runtime.insert("sparseOp");
                            format!("sparseOp({}, [{a}], {pos})", quote(name))
                        }
                        // The host modules of `wasm-gc` (shared.mjs).
                        "Compress.zstd_compress"
                        | "Compress.zstd_decompress"
                        | "SciFormat.hdf5_decode"
                        | "SciFormat.hdf5_inspect"
                        | "SciFormat.unpack"
                        | "SciFormat.unpack_int"
                        | "SciFormat.pack"
                        | "SciFormat.pack_int"
                        | "SciFormat.netcdf_decode"
                        | "SciFormat.netcdf_encode"
                        | "SciFormat.tiff_decode"
                        | "SciFormat.tiff_decode_raw"
                        | "SciFormat.tiff_encode"
                        | "SciFormat.tiff_encode_raw"
                        | "SciFormat.tiff_encode_strips"
                        | "Raster.decode"
                        | "Raster.png"
                        | "Raster.jpeg"
                        | "Raster.rgb"
                        | "Raster.crop"
                        | "Raster.resize"
                        | "Raster.gray"
                        | "Raster.convolve"
                        | "Safetensors.load"
                        | "Safetensors.load_cnn"
                        | "Safetensors.save_cnn" => {
                            let run = match name.split_once('.').unwrap() {
                                ("Compress", _) => "zstdOp",
                                ("Raster", "decode" | "png" | "jpeg") => "rasterOp",
                                ("Raster", _) => "pixelOp",
                                ("Safetensors", _) => "safetensorsOp",
                                (_, op) if op.starts_with("hdf5_") => "hdf5Op",
                                _ => "scienceOp",
                            };
                            self.runtime.extend(["sharedOp", run]);
                            format!(
                                "sharedOp({run}, {}, {}, [{a}], {pos})",
                                quote(name),
                                quote(shared_result(name))
                            )
                        }
                        "Digest.algorithm"
                        | "Digest.blake3_derive_key"
                        | "Digest.blake3_keyed"
                        | "Digest.blake3_xof"
                        | "Digest.finish"
                        | "Digest.hash"
                        | "Digest.hmac"
                        | "Digest.hmac_verify"
                        | "Digest.init"
                        | "Digest.length"
                        | "Digest.siphash24"
                        | "Digest.update"
                        | "Hash.sha256"
                        | "Hash.sha256_bytes"
                        | "Hash.sha512"
                        | "Hash.sha512_bytes"
                        | "Hash.crc32"
                        | "Uuid.parse"
                        | "Uuid.bytes"
                        | "Uuid.from_bytes"
                        | "Uuid.v7" => {
                            self.bytes = true;
                            self.runtime.insert("digestOp");
                            format!("digestOp({}, [{a}], {pos})", quote(name))
                        }
                        "Compress.deflate_compress"
                        | "Compress.deflate_decompress"
                        | "Compress.gzip_compress"
                        | "Compress.gzip_decompress"
                        | "Compress.zlib_compress"
                        | "Compress.zlib_decompress" => {
                            self.runtime.insert("compressOp");
                            format!("compressOp({}, [{a}], {pos})", quote(name))
                        }
                        // std.crypto (crypto.mjs).
                        "Crypto.aes256gcm_open"
                        | "Crypto.aes256gcm_seal"
                        | "Crypto.ed25519_public"
                        | "Crypto.ed25519_sign"
                        | "Crypto.ed25519_verify"
                        | "Crypto.es256_sign"
                        | "Crypto.es256_verify"
                        | "Crypto.rs256_sign"
                        | "Crypto.rs256_verify"
                        | "Crypto.hkdf_sha256"
                        | "Crypto.hmac_sha256"
                        | "Crypto.hmac_sha256_verify"
                        | "Crypto.hmac_sha512"
                        | "Crypto.hmac_sha512_verify"
                        | "Crypto.password_hash"
                        | "Crypto.password_verify" => {
                            self.runtime.insert("cryptoOp");
                            format!("cryptoOp({}, [{a}], {pos})", quote(name))
                        }
                        // The std.exact primitives (ADR 0173).
                        "BigFloat.add"
                        | "BigFloat.compare"
                        | "BigFloat.div"
                        | "BigFloat.mul"
                        | "BigFloat.parse"
                        | "BigFloat.sub"
                        | "BigFloat.to_decimal"
                        | "BigInt.add"
                        | "BigInt.compare"
                        | "BigInt.div"
                        | "BigInt.gcd"
                        | "BigInt.isqrt"
                        | "BigInt.mul"
                        | "BigInt.parse"
                        | "BigInt.pow"
                        | "BigInt.rem"
                        | "BigInt.sub"
                        | "Decimal.add"
                        | "Decimal.compare"
                        | "Decimal.div"
                        | "Decimal.mul"
                        | "Decimal.parse"
                        | "Decimal.round"
                        | "Decimal.sub"
                        | "Interval.add"
                        | "Interval.atan"
                        | "Interval.cos"
                        | "Interval.cosh"
                        | "Interval.div"
                        | "Interval.exp"
                        | "Interval.ln"
                        | "Interval.mul"
                        | "Interval.new"
                        | "Interval.powi"
                        | "Interval.sin"
                        | "Interval.sinh"
                        | "Interval.sqr"
                        | "Interval.sqrt"
                        | "Interval.sub"
                        | "Rational.add"
                        | "Rational.compare"
                        | "Rational.div"
                        | "Rational.mul"
                        | "Rational.parse"
                        | "Rational.sub"
                        | "Rational.to_bigfloat"
                        | "Rational.to_decimal" => {
                            self.runtime.insert("exactOp");
                            format!("exactOp({}, [{a}], {pos})", quote(name))
                        }
                        // Static builtins of ADR 0115.
                        "Array.filled" => format!("arrayFilled({a}, {pos})"),
                        "Array.from_fn" => format!("arrayFromFn($ctx, {a}, {pos})"),
                        "Array.with_capacity" => format!("arrayWithCapacity({a}, {pos})"),
                        "Int.parse_radix" => format!("parseRadix({a}, {pos})"),
                        "F64.from_bits" => format!("floatFromBits({a})"),
                        "panic" => format!("fail({pos}, \"SHK-R012\", {a})"),
                        "todo" => format!("fail({pos}, \"SHK-R012\", \"not yet implemented\")"),
                        "unreachable" => {
                            format!("fail({pos}, \"SHK-R012\", \"entered unreachable code\")")
                        }
                        "Soa.new" | "Soa.with_capacity" | "Soa.from_array" | "Soa.from_columns" => {
                            format!("soaConstruct({}, [{a}][0], {pos})", quote(name))
                        }
                        // Pure SplitMix64 draws; `Random.bytes` stays a host effect.
                        "Random.bernoulli"
                        | "Random.fill_bernoulli"
                        | "Random.fill_exponential"
                        | "Random.fill_integers"
                        | "Random.fill_normal"
                        | "Random.fill_poisson"
                        | "Random.fill_sample_indices"
                        | "Random.fill_uniform"
                        | "Random.fill_weighted"
                        | "Random.integers"
                        | "Random.next_bernoulli"
                        | "Random.next_exponential"
                        | "Random.next_f64"
                        | "Random.next_int"
                        | "Random.next_normal"
                        | "Random.next_poisson"
                        | "Random.next_range"
                        | "Random.next_u64"
                        | "Random.next_weighted"
                        | "Random.normal"
                        | "Random.sample_indices"
                        | "Random.uniform" => {
                            self.random = true;
                            format!("randomOp({}, [{a}], {pos})", quote(name))
                        }
                        "Map.new" | "SortedMap.new" => format!("aggregate(new Map(), [], {pos})"),
                        "Set.new" | "SortedSet.new" => format!("aggregate(new Set(), [], {pos})"),
                        "Map.from" | "SortedMap.from" => format!("mapFromPairs([{a}][0], {pos})"),
                        "Set.from" | "SortedSet.from" => format!("setFromItems([{a}][0], {pos})"),
                        "EnumSet.empty" | "EnumSet.all" | "EnumSet.single"
                        | "EnumSet.from_array" | "EnumMap.filled" | "EnumMap.from_fn" => {
                            let (enum_name, variants) = self
                                .checked
                                .enum_layout(n.span)
                                .ok_or_else(|| unsupported(s, name))?;
                            let vs = variants
                                .iter()
                                .map(|v| quote(v))
                                .collect::<Vec<_>>()
                                .join(", ");
                            let en = quote(enum_name);
                            match name {
                                "EnumSet.empty" => format!("enumSet({en}, [{vs}], 0n, {pos})"),
                                "EnumSet.all" => format!("enumSetAll({en}, [{vs}], {pos})"),
                                "EnumSet.single" => {
                                    format!("enumSetSingle({en}, [{vs}], {a}, {pos})")
                                }
                                "EnumSet.from_array" => {
                                    format!("enumSetFromArray({en}, [{vs}], {a}, {pos})")
                                }
                                "EnumMap.filled" => {
                                    format!("enumMapFilled({en}, [{vs}], {a}, {pos})")
                                }
                                "EnumMap.from_fn" => {
                                    format!("enumMapFromFn($ctx, {en}, [{vs}], {a}, {pos})")
                                }
                                _ => unreachable!(),
                            }
                        }
                        _ => return Err(unsupported(s, name)),
                    }
                }
            }
            Apply(f, args) => {
                let fun = self.expr(f)?;
                let values = self.args(args)?;
                format!("invoke($ctx, {fun}, {pos}, {values})")
            }
            Closure(c) => {
                let saved = self.locals.clone();
                let mut captures = self.captures(s)?;
                captures.sort_unstable();
                let captures = captures.join(", ");
                let outer_defers = std::mem::replace(&mut self.defers, has_defer(&c.body));
                // The runtime may store what a closure returns.
                let outer_hands = std::mem::replace(&mut self.hands, false);
                // An async closure awaits like an async fn (ADR 0199).
                let asynchronous = c.effects.async_callback;
                let outer_awaits = std::mem::replace(&mut self.awaits, asynchronous);
                let id = self.fresh();
                let params = self.params(c.params.iter().map(|(n, _)| n));
                let prefix = if asynchronous { "async " } else { "" };
                self.module.line(
                    s,
                    format!("const {id} = aggregate({prefix}({params}) => {{"),
                );
                self.module
                    .line(s, format!("const $ctx = enter($parent, {pos});"));
                self.unbox_params(c.params.iter().map(|(n, t)| (n, t.as_ref())));
                self.body(&c.body)?;
                // The runtime may store what a closure returns, also through
                // an early `?` or `return`; only a consuming callback hands
                // its accumulator back (ADR 0158).
                let result = if self.consumers.contains(&s) {
                    "$result"
                } else {
                    "share($result)"
                };
                self.module.line(
                    s,
                    format!("return leave($parent, {result}); }}, [{captures}], {pos});"),
                );
                self.locals = saved;
                self.defers = outer_defers;
                self.hands = outer_hands;
                self.awaits = outer_awaits;
                if self.consumers.contains(&s) {
                    return Ok(format!("consuming({id})"));
                }
                return Ok(id);
            }
            // A use of an array const is built once (ADR 0168). Updates copy
            // it first: it never carries the OWNED mark.
            Array(values) if matches!(self.checked.type_at(e.span), Some(Ty::Array(t)) if matches!(**t,Ty::Narrow(shiki_syntax::Dtype::F32))) =>
            {
                format!("f32Array([{}])", self.args(values)?)
            }
            Array(values) if self.constant_arrays.contains(&e.span) => {
                let next = self.constants.len();
                let slot = *self.constants.entry(e.span).or_insert(next);
                format!(
                    "(constantArrays[{slot}] ??= array([{}], {pos}))",
                    self.args(values)?
                )
            }
            Array(values) => format!("array([{}], {pos})", self.args(values)?),
            // `at` takes a hybrid Int index (ADR 0126).
            Index(v, i) => {
                let values = self.unshared(v, std::slice::from_ref(i))?;
                let index = if self.is_int(i) {
                    self.int(i)?
                } else {
                    self.expr(i)?
                };
                match self.checked.type_at(v.span) {
                    Some(Ty::Slice(_) | Ty::StrView) => {
                        format!("viewAt({values}, {index}, {})", site(i.span))
                    }
                    _ => format!("at({values}, {index}, {})", site(i.span)),
                }
            }
            Method(..) if self.int_method(e).is_some() => format!("big({})", self.int(e)?),
            // `Op.handle(body, handler)` (ADR 0154). A task body needs the
            // interpreter, like other task expressions.
            Method(v, n, args)
                if n.text == "handle"
                    && let Var(op) = &v.kind
                    && !self.locals.contains_key(&op.text)
                    && self.operations.contains(op.text.as_str()) =>
            {
                if !matches!(self.checked.type_at(args[0].span), Some(Ty::Function(..))) {
                    return Err(unsupported(args[0].span, "task expression"));
                }
                let a = self.args(args)?;
                format!("handleOperation($ctx, {}, {pos}, {a})", quote(&op.text))
            }
            Method(v, n, args) => self.method(v, n, args, s)?,
            Struct(n, fields) | Validated(n, fields) => {
                if let Some(slots) = self.checked.enum_map_slots(n.span) {
                    let (enum_name, variants) = self
                        .checked
                        .enum_layout(n.span)
                        .ok_or_else(|| unsupported(s, "EnumMap"))?;
                    let mut ordered = vec![String::new(); variants.len()];
                    for ((_, expr), &slot) in fields.iter().zip(slots) {
                        let val = self.expr(expr)?;
                        ordered[slot] = self.temp(expr.span, val);
                    }
                    let vs = variants
                        .iter()
                        .map(|v| quote(v))
                        .collect::<Vec<_>>()
                        .join(", ");
                    format!(
                        "enumMap({}, [{vs}], [{}], {pos})",
                        quote(enum_name),
                        ordered.join(", ")
                    )
                } else {
                    if self.sinks.contains(&s) {
                        self.sinks.extend(fields.iter().map(|(_, e)| e.span));
                    }
                    let mut parts = vec![];
                    for (field, expr) in fields {
                        parts.push(format!(
                            "[{}]: {}",
                            quote_field(&field.text),
                            self.expr(expr)?
                        ));
                    }
                    let record = format!(
                        "record({}, {{{}}}, {pos})",
                        quote(&n.text),
                        parts.join(", ")
                    );
                    if matches!(e.kind, Struct(..)) {
                        self.checked_record(&n.text, record, n.span, &pos)
                    } else {
                        record
                    }
                }
            }
            DefaultStruct(..) => unreachable!("elaborated by checker"),
            // Fields first, in source order, then the base. Hoist each field so
            // a pure trapping expression (e.g. `1 / 0`) runs before `base`.
            Update(_, fields, base) => {
                let mut parts = vec![];
                for (field, expr) in fields {
                    let value = self.expr(expr)?;
                    let temp = self.temp(expr.span, value);
                    parts.push(format!("[{}]: {temp}", quote_field(&field.text)));
                }
                let base = self.expr(base)?;
                let update = format!("updateRecord({base}, {{{}}}, {pos})", parts.join(", "));
                match self.checked.type_at(s) {
                    Some(Ty::Named(record, _)) => {
                        let record = record.clone();
                        self.checked_record(&record, update, s, &pos)
                    }
                    _ => update,
                }
            }
            // A field of a struct of arrays is its column (ADR 0109).
            Field(v, n) if matches!(self.checked.type_at(v.span), Some(Ty::Soa(_))) => {
                format!("soaColumn({}, {})", self.expr(v)?, quote_field(&n.text))
            }
            // Taking a field out of a value keeps the value's marks; the
            // field itself is another reference to the part (ADR 0171).
            Field(v, n) => {
                self.exempt.insert(v.span);
                let code = format!("{}.fields[{}]", self.expr(v)?, quote_field(&n.text));
                if self.exempt.contains(&s) || primitive(self.checked.type_at(s)) {
                    code
                } else {
                    format!("share({code})")
                }
            }
            Unary(op, v) if op == "yield" => {
                let value = self.expr(v)?;
                self.module.line(s, format!("yield {value};"));
                return Ok("undefined".into());
            }
            Unary(op, v) if op == "await" => self.task(v)?,
            Unary(op, v) if op == "!" => format!("!{}", self.expr(v)?),
            Unary(op, v) if op == "-" && self.is_int(e) && self.is_int(v) => {
                format!("big({})", self.int(e)?)
            }
            Unary(op, v) if op == "-" => format!(
                "negate({}, {}, {pos})",
                self.expr(v)?,
                width(leaf(self.checked.type_at(s)))
            ),
            // BigInt `~` is two's complement; wrap restores an unsigned range.
            Unary(op, v) if op == "~" => format!(
                "wrap(~{}, {})",
                self.expr(v)?,
                width(self.checked.type_at(s))
            ),
            Unary(op, _) => return Err(unsupported(s, op)),
            Binary(op, l, r) if op == "&&" || op == "||" => {
                let left = self.expr(l)?;
                let result = self.fresh();
                let prefix = if op == "||" { "!" } else { "" };
                self.module.line(
                    s,
                    format!("let {result} = {left}; if ({prefix}{result}) {{"),
                );
                let right = self.expr(r)?;
                self.module.line(s, format!("{result} = {right}; }}"));
                return Ok(result);
            }
            // Int arithmetic and comparisons run on hybrid values (ADR 0126);
            // JavaScript compares a number with a BigInt exactly.
            Binary(..) if self.int_arithmetic(e).is_some() => format!("big({})", self.int(e)?),
            Binary(op, l, r)
                if matches!(op.as_str(), "<" | "<=" | ">" | ">=" | "==" | "!=")
                    && self.is_int(l)
                    && self.is_int(r) =>
            {
                let values = self.int_operands(&[l, r])?;
                format!("{} {op} {}", values[0], values[1])
            }
            // F64 arithmetic and comparisons are plain JavaScript operators.
            Binary(op, l, r)
                if matches!(
                    op.as_str(),
                    "+" | "-" | "*" | "/" | "%" | "<" | "<=" | ">" | ">=" | "==" | "!="
                ) && self.is_float(l)
                    && self.is_float(r) =>
            {
                let left = self.expr(l)?;
                let right = self.expr(r)?;
                match op.as_str() {
                    op if self.autodiff => format!("{}({left}, {right}, {pos})", tracked(op)),
                    "+" | "-" | "*" | "/" | "%" => format!("canonF64({left} {op} {right})"),
                    "==" => format!("({left} === {right})"),
                    "!=" => format!("({left} !== {right})"),
                    op => format!("({left} {op} {right})"),
                }
            }
            // `binary` and `method` reach most of the runtime, which a package
            // leaves out if it can (#1139).
            Binary(op, l, r)
                if op == "+"
                    && [l, r].iter().all(|x| {
                        self.checked.rewrite(x).is_none()
                            && matches!(self.checked.type_at(x.span), Some(Ty::String))
                    }) =>
            {
                format!("({} + {})", self.expr(l)?, self.expr(r)?)
            }
            Binary(op, l, r) if matches!(op.as_str(), "==" | "!=") && !self.autodiff => {
                let left = self.expr(l)?;
                let right = self.expr(r)?;
                let not = if op == "!=" { "!" } else { "" };
                format!("{not}same({left}, {right}, {pos})")
            }
            Binary(op, l, r) => {
                let left = self.expr(l)?;
                let right = self.expr(r)?;
                let (lt, rt) = (self.checked.type_at(l.span), self.checked.type_at(r.span));
                let lifted = |t: Option<&Ty>| matches!(t, Some(Ty::Array(_) | Ty::Sized(..)));
                let bits = width(leaf(if lifted(lt) { lt } else { rt }));
                let unit = if lifted(lt) || lifted(rt) {
                    element_extras(self.checked.type_at(s))
                } else if let Some(Ty::Numeric(
                    Numeric::Quantity(unit) | Numeric::Complex(Some(unit)),
                )) = self.checked.type_at(s)
                {
                    format!(", {}", quote(&unit.to_string()))
                } else {
                    String::new()
                };
                self.round(
                    s,
                    format!(
                        "binary({left}, {}, {right}, {bits}, {pos}{unit})",
                        quote(op)
                    ),
                )
            }
            Block(..) if let Some((loc, arg)) = shiki_interpreter::debug_block(&e.kind) => {
                let label = self.expr(loc)?;
                if let Some(arg) = arg {
                    let value = self.expr(arg)?;
                    let shape = self
                        .shape(self.checked.type_at(arg.span))
                        .unwrap_or_else(|| "0".into());
                    format!("debugTrace({label},{value},{shape})")
                } else {
                    format!("debugTrace({label})")
                }
            }
            Block(stmts, tail) => {
                let saved = self.locals.clone();
                let mut cleanups = vec![];
                let result = self.fresh();
                for i in 0..stmts.len() {
                    if let Some(pop) = self.owned_pop(stmts, tail.as_deref(), i) {
                        self.owned_pops.insert(pop);
                    }
                }
                let done = self.fresh();
                let mut has_errdefer = false;
                for st in stmts {
                    if let Statement::Discard(Expr {
                        kind: Unary(op, body),
                        ..
                    }) = st
                        && matches!(op.as_str(), "defer" | "errdefer")
                    {
                        let on_error_only = op == "errdefer";
                        if cleanups.is_empty() {
                            self.module
                                .line(s, format!("let {result}, {done} = false;"));
                        }
                        if on_error_only {
                            has_errdefer = true;
                        }
                        let trap = self.fresh();
                        self.module
                            .line(body.span, format!("let {trap} = false; try {{"));
                        cleanups.push((body, self.locals.clone(), trap, on_error_only));
                    } else {
                        let mark = self.temps.len();
                        self.statement(st)?;
                        self.statement_temps(mark, st);
                    }
                }
                if let Some(tail) = tail
                    && self.sinks.contains(&s)
                {
                    self.sinks.insert(tail.span);
                }
                let value = self.optional(tail.as_deref())?;
                if cleanups.is_empty() {
                    self.locals = saved;
                    return Ok(value);
                }
                if has_errdefer {
                    self.module
                        .line(s, format!("{done} = true; {result} = {value};"));
                } else {
                    self.module.line(s, format!("{result} = {value};"));
                }
                // finally also runs on return, break and IteratorClose.
                // Preserve the original trap if a cleanup fails as well.
                for (body, scope, trap, on_error_only) in cleanups.into_iter().rev() {
                    self.locals = scope;
                    // A cleanup runs with the grace of `cleaning` (ADR 0172).
                    if on_error_only {
                        self.module.line(
                            body.span,
                            format!(
                                "}} catch (e) {{ {trap} = true; throw e; }} finally {{ if ({trap} || ({done} ? {result}?.tag === 'Err' : ($returned && $result?.tag === 'Err'))) {{ const $outer{trap} = $ctx; try {{ const $ctx = cleaning($outer{trap});"
                            ),
                        );
                        self.expr(body)?;
                        self.module.line(
                            body.span,
                            format!("}} catch (e) {{ if (!{trap}) throw e; }} }} }}"),
                        );
                    } else {
                        self.module.line(
                            body.span,
                            format!("}} catch (e) {{ {trap} = true; throw e; }} finally {{ const $outer{trap} = $ctx; try {{ const $ctx = cleaning($outer{trap});"),
                        );
                        self.expr(body)?;
                        self.module.line(
                            body.span,
                            format!("}} catch (e) {{ if (!{trap}) throw e; }} }}"),
                        );
                    }
                }
                self.locals = saved;
                return Ok(result);
            }
            If(cond, yes, no) => {
                if self.sinks.contains(&s) {
                    self.sinks.insert(yes.span);
                    self.sinks.extend(no.iter().map(|n| n.span));
                }
                let test = self.expr(cond)?;
                let result = self.fresh();
                self.module.line(s, format!("let {result}; if ({test}) {{"));
                let a = self.expr(yes)?;
                self.module.line(s, format!("{result} = {a}; }} else {{"));
                let b = self.optional(no.as_deref())?;
                self.module.line(s, format!("{result} = {b}; }}"));
                return Ok(result);
            }
            Match(v, arms) => {
                if self.sinks.contains(&s) {
                    self.sinks.extend(arms.iter().map(|a| a.body.span));
                }
                let value = self.expr(v)?;
                let var = self.temp(s, value);
                let result = self.fresh();
                self.module
                    .line(s, format!("let {result}; choice{result}: {{"));
                for arm in arms {
                    let saved = self.locals.clone();
                    let test = self.pattern(&arm.pattern, &var)?;
                    self.module
                        .line(arm.pattern.span, format!("if ({test}) {{"));
                    if let Some(g) = &arm.guard {
                        let check = self.expr(g)?;
                        self.module.line(g.span, format!("if ({check}) {{"));
                    }
                    let value = self.expr(&arm.body)?;
                    self.module.line(
                        arm.body.span,
                        format!("{result} = {value}; break choice{result}; }}"),
                    );
                    if arm.guard.is_some() {
                        self.module.line(s, "}");
                    }
                    self.locals = saved;
                }
                self.module
                    .line(s, "throw new Error('invalid checked match'); }");
                return Ok(result);
            }
            Try(v) => {
                if self.sinks.contains(&s) {
                    self.sinks.insert(v.span);
                }
                let value = self.expr(v)?;
                self.module.line(s,format!("if ({value}.tag === 'Err' || {value}.tag === 'None') {{ $returned = true; $result = {value}; break $exit; }}"));
                format!("{value}.fields[0]")
            }
            Return(v) => {
                if self.hands
                    && let Some(v) = v
                {
                    self.sinks.insert(v.span);
                }
                let value = self.optional(v.as_deref())?;
                self.module.line(
                    s,
                    format!("$returned = true; $result = {value}; break $exit;"),
                );
                return Ok("undefined".into());
            }
            Break(label, _) | Continue(label) => {
                // A labeled exit names the JavaScript label of its loop.
                let id = match label {
                    None => self.current_loop.clone(),
                    Some(label) => self
                        .loop_labels
                        .iter()
                        .rev()
                        .find(|(name, _)| *name == label.text)
                        .map(|(_, id)| id.clone())
                        .ok_or_else(|| unsupported(label.span, "a label outside this function"))?,
                };
                if let Break(_, Some(value)) = &e.kind {
                    let output = self.expr(value)?;
                    self.module.line(s, format!("out{id} = {output};"));
                }
                let target = if matches!(e.kind, Break(..)) {
                    "loop"
                } else {
                    "step"
                };
                self.module.line(s, format!("break {target}{id};"));
                return Ok("undefined".into());
            }
            While(cond, spec, body) => {
                let id = self.fresh();
                self.guards(&spec.invariants, "invariant")?;
                if spec.form == LoopForm::Loop {
                    self.module.line(s, format!("let out{id};"));
                }
                self.module.line(s, format!("loop{id}: while (true) {{"));
                let check = self.expr(cond)?;
                self.module.line(s, format!("if (!{check}) break;"));
                if let Some(m) = &spec.decreases {
                    let value = self.expr(m)?;
                    self.module.line(
                        m.span,
                        format!(
                            "const before{id} = decrease({value}, undefined, {});",
                            site(m.span)
                        ),
                    );
                }
                self.loop_body(&id, spec, body)?;
                self.guards(&spec.invariants, "invariant")?;
                if let Some(m) = &spec.decreases {
                    let value = self.expr(m)?;
                    self.module.line(
                        m.span,
                        format!("decrease({value}, before{id}, {});", site(m.span)),
                    );
                }
                self.module.line(s, "}");
                return Ok(if spec.form == LoopForm::Loop {
                    format!("out{id}")
                } else {
                    "undefined".into()
                });
            }
            // A range of Ints counts in a hybrid local (ADR 0126). The bounds
            // are evaluated once, the lower one first.
            For(pat, items, spec, body)
                if let PatKind::Bind(name) = &pat.kind
                    && let Binary(op, lo, hi) = &items.kind
                    && matches!(op.as_str(), "..<" | "..=")
                    && self.checked.rewrite(items).is_none()
                    && self.is_int(lo)
                    && self.is_int(hi) =>
            {
                let id = self.fresh();
                let start = self.int(lo)?;
                let start = self.temp(lo.span, start);
                let end = self.int(hi)?;
                let end = self.temp(hi.span, end);
                let saved = self.locals.clone();
                let item = self.bind_int(name);
                let test = if op == "..<" { "<" } else { "<=" };
                self.module.line(
                    s,
                    format!(
                        "let prev{id}; loop{id}: for (let {item} = {start}; {item} {test} {end}; {item} = inext({item})) {{"
                    ),
                );
                self.guards(&spec.invariants, "invariant")?;
                if let Some(m) = &spec.decreases {
                    let value = self.expr(m)?;
                    self.module.line(
                        m.span,
                        format!("prev{id} = decrease({value}, prev{id}, {});", site(m.span)),
                    );
                }
                self.loop_body(&id, spec, body)?;
                self.module.line(s, "}");
                self.locals = saved;
                return Ok("undefined".into());
            }
            For(pat, items, spec, body) => {
                let id = self.fresh();
                let values = self.expr(items)?;
                let saved = self.locals.clone();
                // Lazy stages report the loop as their call site, as the
                // interpreter traverses at the span of the `for`.
                let at = site(s);
                self.module.line(
                    s,
                    format!(
                        "let prev{id}; loop{id}: for (const item{id} of iterable({values}, {{ ...$ctx, cursorSite: {at} }})) {{"
                    ),
                );
                self.pattern(pat, &format!("item{id}"))?;
                self.guards(&spec.invariants, "invariant")?;
                if let Some(m) = &spec.decreases {
                    let value = self.expr(m)?;
                    self.module.line(
                        m.span,
                        format!("prev{id} = decrease({value}, prev{id}, {});", site(m.span)),
                    );
                }
                self.loop_body(&id, spec, body)?;
                self.module.line(s, "}");
                self.locals = saved;
                return Ok("undefined".into());
            }
        };
        // A primitive holds no channel: it need not be cleared.
        Ok(if primitive(self.checked.type_at(s)) {
            self.plain(s, code)
        } else {
            self.temp(s, code)
        })
    }

    fn loop_body(&mut self, id: &str, spec: &LoopSpec, body: &Expr) -> Fallible<()> {
        let saved = std::mem::replace(&mut self.current_loop, id.into());
        if let Some(label) = &spec.label {
            self.loop_labels.push((label.text.clone(), id.into()));
        }
        // Loops in a cancellation scope check it (ADR 0172).
        self.module.line(
            body.span,
            if self.awaits {
                format!(
                    "if ($ctx.scope !== undefined && loopTick($ctx, {0})) await pause($ctx, {0});",
                    site(body.span)
                )
            } else {
                format!(
                    "if ($ctx.scope !== undefined) tick($ctx, {});",
                    site(body.span)
                )
            },
        );
        self.module.line(body.span, format!("step{id}: {{"));
        let result = self.expr(body);
        self.module.line(body.span, "}");
        if spec.label.is_some() {
            self.loop_labels.pop();
        }
        self.current_loop = saved;
        result.map(|_| ())
    }
}

/// The `traitKey` values of the runtime owner of a built-in type
/// (ADR 0174), or `None` for a struct or enum. Integers share `BigInt`
/// and `Char` and `String` share strings, so each such owner takes the
/// key of its representation.
fn builtin_keys(owner: &str) -> Option<Vec<String>> {
    let key = |k: &str| Some(vec![k.to_owned()]);
    match owner {
        "Int" => key("bigint"),
        _ if Width::named(owner).is_some() => key("bigint"),
        "F64" => key("number"),
        "String" | "Char" => key("string"),
        "Bool" => key("boolean"),
        "Unit" => key("undefined"),
        "Array" => key("array"),
        "Map" => key("map"),
        "Set" => key("set"),
        "Option" => Some(vec!["variant:Some".into(), "variant:None".into()]),
        "Result" => Some(vec!["variant:Ok".into(), "variant:Err".into()]),
        _ => {
            let n = owner.strip_prefix(TUPLE)?.parse::<usize>().ok()?;
            key(&format!("tuple:{n}"))
        }
    }
}

/// The autodiff.mjs function for an F64 operator: plain arithmetic on two
/// numbers, the generic `binary` for a tracked operand (ADR 0184).
fn tracked(op: &str) -> &'static str {
    match op {
        "+" => "adAdd",
        "-" => "adSub",
        "*" => "adMul",
        "/" => "adDiv",
        "%" => "adRem",
        "<" => "adLt",
        "<=" => "adLe",
        ">" => "adGt",
        ">=" => "adGe",
        "==" => "adEq",
        _ => "adNe",
    }
}

fn expr_visit_js(checked: &Checked<'_>, e: &Expr, f: &mut impl FnMut(&Expr)) {
    let e = checked.rewrite(e).unwrap_or(e);
    e.any(&mut |sub| {
        if let Some(r) = checked.rewrite(sub) {
            expr_visit_js(checked, r, f);
        }
        f(sub);
        false
    });
}

fn compute_coop_sync_js(
    program: &Program,
    checked: &Checked<'_>,
    functions: &HashMap<&str, usize>,
) -> HashSet<usize> {
    let has_async = program.functions.iter().any(|f| f.asynchronous)
        || program
            .impls
            .iter()
            .any(|imp| imp.methods.iter().any(|m| m.asynchronous));
    if !has_async {
        return HashSet::new();
    }
    let n = program.functions.len();
    let mut callees: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut may_loop: HashSet<usize> = HashSet::new();
    let mut async_reachable: HashSet<usize> = HashSet::new();
    let mut worklist: Vec<usize> = Vec::new();

    let scan_calls = |expr: &Expr, out: &mut Vec<usize>, loops: &mut bool| {
        expr_visit_js(checked, expr, &mut |sub| match &sub.kind {
            ExprKind::While(..) | ExprKind::For(..) => *loops = true,
            ExprKind::Call(name, _) => {
                if let Some(&idx) = functions.get(name.text.as_str()) {
                    let target = &program.functions[idx];
                    if !target.asynchronous
                        && !target.generator
                        && !target.extern_c
                        && !target.ghost
                    {
                        out.push(idx);
                    }
                }
            }
            _ => {}
        });
    };

    for (i, f) in program.functions.iter().enumerate() {
        if f.ghost || shiki_interpreter::is_c_import(f) {
            continue;
        }
        let mut calls = Vec::new();
        let mut loops = false;
        for e in f
            .requires
            .iter()
            .chain(f.ensures.iter())
            .chain(f.decreases.iter())
            .chain(std::iter::once(&f.body))
        {
            scan_calls(e, &mut calls, &mut loops);
        }
        if f.asynchronous {
            for idx in calls {
                if async_reachable.insert(idx) {
                    worklist.push(idx);
                }
            }
        } else if !f.generator && functions.get(f.name.text.as_str()) == Some(&i) {
            if loops {
                may_loop.insert(i);
            }
            callees[i] = calls;
        }
        if !f.asynchronous {
            expr_visit_js(checked, &f.body, &mut |sub| {
                if let ExprKind::Closure(c) = &sub.kind
                    && c.effects.async_callback
                {
                    let mut c_calls = Vec::new();
                    let mut dummy = false;
                    scan_calls(&c.body, &mut c_calls, &mut dummy);
                    for idx in c_calls {
                        if async_reachable.insert(idx) {
                            worklist.push(idx);
                        }
                    }
                }
            });
        }
    }
    for imp in &program.impls {
        for m in &imp.methods {
            if m.asynchronous {
                let mut calls = Vec::new();
                let mut dummy = false;
                scan_calls(&m.body, &mut calls, &mut dummy);
                for idx in calls {
                    if async_reachable.insert(idx) {
                        worklist.push(idx);
                    }
                }
            }
        }
    }

    while let Some(i) = worklist.pop() {
        for &j in &callees[i] {
            if async_reachable.insert(j) {
                worklist.push(j);
            }
        }
    }

    loop {
        let mut changed = false;
        for &i in &async_reachable {
            if !may_loop.contains(&i) && callees[i].iter().any(|j| may_loop.contains(j)) {
                may_loop.insert(i);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    async_reachable
        .into_iter()
        .filter(|i| may_loop.contains(i))
        .collect()
}

/// The result type of a builtin in the signature letters of `compute.mjs`.
fn shared_result(name: &str) -> &'static str {
    // Stage 2 generates the pixel operations, so they are in no host table.
    if let "Raster.rgb" | "Raster.crop" | "Raster.resize" | "Raster.gray" | "Raster.convolve" = name
    {
        return "(iiy)";
    }
    include_str!("../wasmgc/compute.mjs")
        .lines()
        .find_map(|line| line.strip_prefix(name)?.strip_prefix(' '))
        .and_then(|types| types.split_once(' '))
        .expect("a signature for every shared operation")
        .1
}
