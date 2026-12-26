#![allow(dead_code)]
use shiki_component_helper::{Call, Options, Outcome, Runtime, wasmtime::component::Component};
use std::{
    path::{Path, PathBuf},
    process::{Command, ExitStatus, Output},
    sync::{
        Mutex, OnceLock, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use wac_graph::{CompositionGraph, EncodeOptions, types::Package};
use wit_component::{ComponentEncoder, StringEncoding, embed_component_metadata};
use wit_parser::Resolve;

pub const HELPER: &str = env!("CARGO_BIN_EXE_shiki-component-helper");

/// The `shiki` of this repository, or the one that `SHIKI_BIN` names.
pub fn shiki() -> &'static Path {
    static SHIKI: OnceLock<PathBuf> = OnceLock::new();
    SHIKI.get_or_init(|| {
        if let Some(path) = std::env::var_os("SHIKI_BIN") {
            return path.into();
        }
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let built = Command::new(env!("CARGO"))
            .current_dir(&root)
            .args(["build", "--locked", "-p", "shiki-cli", "--bin", "shiki"])
            .status()
            .unwrap();
        assert!(built.success(), "cannot build shiki");
        let target = std::env::var_os("CARGO_TARGET_DIR")
            .map_or_else(|| root.join("target"), |dir| root.join(dir));
        target.join(format!("debug/shiki{}", std::env::consts::EXE_SUFFIX))
    })
}

/// The file name of a native `main.shiki`.
pub const PROGRAM: &str = if cfg!(windows) { "main.exe" } else { "main" };

/// Builds `<name>.shiki` in `dir` with the self-hosted Core pipeline.
pub fn native_build(dir: &Path, name: &str) -> Command {
    // Windows may hold the file of a program for a moment after its end.
    let exe = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let limit = Instant::now() + Duration::from_secs(10);
    while dir.join(&exe).exists() && std::fs::remove_file(dir.join(&exe)).is_err() {
        assert!(Instant::now() < limit, "{exe} is still in use");
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut command = Command::new(stage1());
    command.current_dir(dir).args([
        "build",
        &format!("{name}.shiki"),
        "--target",
        "native",
        "--pipeline",
        "core",
        "-o",
        &exe,
    ]);
    command
}

/// The self-hosted compiler of this repository, or the one that
/// `SHIKI_TEST_STAGE1` names.
fn stage1() -> &'static Path {
    static STAGE1: OnceLock<PathBuf> = OnceLock::new();
    STAGE1.get_or_init(|| {
        if let Some(path) = std::env::var_os("SHIKI_TEST_STAGE1") {
            return path.into();
        }
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let path = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("stage1{}", std::env::consts::EXE_SUFFIX));
        let cargo = |args: &[&str]| {
            let mut cargo = Command::new(env!("CARGO"));
            cargo.current_dir(&root).args(args);
            assert!(cargo.status().unwrap().success(), "{cargo:?}");
        };
        let providers = ["-p", "shiki-providers", "-p", "shiki-host-providers"];
        cargo(&[&["build", "--locked", "--release"][..], &providers].concat());
        let example = ["-p", "shiki-cli", "--example", "stage1", "--"];
        let output = [path.to_str().unwrap()];
        cargo(&[&["run", "--locked", "--release"][..], &example, &output].concat());
        path
    })
}

/// The output of `shiki build --target`. An unoptimized `shiki` interprets
/// its component generator and needs most of a minute for that, so the result
/// is kept for as long as neither the source, the generator nor `shiki`
/// changes.
pub fn build(source: &str, target: &str) -> Vec<u8> {
    let (built, output) = compile(source, target, None);
    assert!(built.status.success(), "{built:?}");
    output
}

/// A component for the only world of `wit`.
pub fn component(source: &str, wit: &str) -> Vec<u8> {
    let (built, output) = compile(source, "component", Some(wit));
    assert!(built.status.success(), "{built:?}");
    output
}

/// What `shiki` says about a program that it refuses.
pub fn refused(source: &str, wit: &str) -> String {
    let (built, _) = run_build(tmp(), source, "component", Some(wit));
    assert!(!built.status.success(), "accepted:\n{source}");
    String::from_utf8(built.stderr).unwrap()
}

/// The Core module of the internal stage that makes components, for the rows
/// and the modules given here.
pub fn emit_component(layout: &str, modules: &[(&str, &str)]) -> Vec<u8> {
    use std::{io::Write, process::Stdio};
    let mut input = format!("{layout}\0");
    for (path, source) in modules {
        input += &format!("\0{path}\0\0{source}");
    }
    let driver = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../compiler/main.shiki");
    let mut child = Command::new(shiki())
        .arg("run")
        .arg(driver)
        .args(["--target", "interpreter", "--stdin", "--", "emit-component"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(input.as_bytes()).unwrap();
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let hex = out.stdout.trim_ascii();
    let digits = |pair: &[u8]| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16);
    hex.chunks(2).map(|pair| digits(pair).unwrap()).collect()
}

fn compile(source: &str, target: &str, wit: Option<&str>) -> (Output, Vec<u8>) {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let program = std::fs::metadata(shiki()).unwrap();
    let mut hash = DefaultHasher::new();
    (source, target, wit).hash(&mut hash);
    (program.len(), program.modified().unwrap()).hash(&mut hash);
    let generator = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../compiler");
    for file in std::fs::read_dir(generator).unwrap() {
        let file = file.unwrap();
        (
            file.file_name(),
            file.metadata().unwrap().modified().unwrap(),
        )
            .hash(&mut hash);
    }
    let dir = tmp().join(format!("{:016x}", hash.finish()));
    let kept = dir.join("out");
    // The threads of one binary build one file at a time, and only once.
    static BUILDING: Mutex<()> = Mutex::new(());
    let _building = BUILDING.lock().unwrap_or_else(PoisonError::into_inner);
    if let Ok(bytes) = std::fs::read(&kept) {
        let output = Output {
            status: ExitStatus::default(),
            stdout: Vec::new(),
            stderr: Vec::new(),
        };
        return (output, bytes);
    }
    std::fs::create_dir_all(&dir).unwrap();
    let (built, output) = run_build(&dir, source, target, wit);
    if !built.status.success() {
        return (built, Vec::new());
    }
    let bytes = std::fs::read(&output).unwrap();
    // Windows refuses to replace a file that someone reads. It is complete
    // then, and has the same content.
    if let Err(e) = std::fs::rename(&output, &kept) {
        assert!(kept.exists(), "{e}");
        let _ = std::fs::remove_file(output);
    }
    (built, bytes)
}

fn tmp() -> &'static Path {
    Path::new(env!("CARGO_TARGET_TMPDIR"))
}

/// Runs `shiki build` with files in `dir`. Another thread or test binary may
/// build the same source there now.
fn run_build(dir: &Path, source: &str, target: &str, wit: Option<&str>) -> (Output, PathBuf) {
    static BUILDS: AtomicU64 = AtomicU64::new(0);
    let number = BUILDS.fetch_add(1, Ordering::Relaxed);
    let part = |name: &str| dir.join(format!("{}-{number}-{name}", std::process::id()));
    let (input, output) = (part("in.shiki"), part("out"));
    std::fs::write(&input, source).unwrap();
    let mut command = Command::new(shiki());
    if std::env::var_os("SHIKI_STAGE2_BIN").is_none() {
        command.env("SHIKI_STAGE2_BIN", stage1());
    }
    command.arg("build").arg(&input);
    command.args(["--target", target, "-o"]).arg(&output);
    if let Some(text) = wit {
        let path = part("api.wit");
        std::fs::write(&path, text).unwrap();
        command.arg("--wit").arg(path);
    }
    (command.output().unwrap(), output)
}

pub const SHAPES: &str = include_str!("../fixtures/shapes.shiki");

pub fn shapes() -> Vec<u8> {
    build(SHAPES, "component")
}

/// Arguments in the format of `wire`.
pub fn text(s: &str) -> Vec<u8> {
    list(s.len(), s.as_bytes())
}

pub fn list(count: usize, items: &[u8]) -> Vec<u8> {
    [&(count as u32).to_le_bytes(), items].concat()
}

pub fn runtime() -> Runtime {
    Runtime::new(Options::default()).unwrap()
}

pub const FUEL: u64 = 10_000_000;
pub const LONG: Duration = Duration::from_secs(20);

/// One call. The tests that count calls build their own [`Call`].
pub fn call(r: &Runtime, c: &Component, export: &str, args: &[u8], fuel: u64) -> Outcome {
    static NUMBER: AtomicU64 = AtomicU64::new(1);
    let number = NUMBER.fetch_add(1, Ordering::Relaxed);
    r.call(
        c,
        Call {
            number,
            export,
            args,
            fuel,
            timeout: LONG,
        },
    )
}

pub fn wat(text: &str) -> Vec<u8> {
    wat::parse_str(text).unwrap()
}

/// A component around one Core module, all of it written here.
pub fn core(module: &str, lifts: &str) -> Vec<u8> {
    wat(&format!(
        "(component (core module $m {module}) (core instance $i (instantiate $m)) {lifts})"
    ))
}

pub fn encode(mut module: Vec<u8>, wit: &str) -> Vec<u8> {
    let mut resolve = Resolve::default();
    let package = resolve.push_str("eval.wit", wit).unwrap();
    let world = resolve.select_world(&[package], None).unwrap();
    embed_component_metadata(&mut module, &resolve, world, StringEncoding::UTF8, false).unwrap();
    ComponentEncoder::default()
        .module(&module)
        .unwrap()
        .encode()
        .unwrap()
}

/// The Core module that the Shiki compiler generated.
pub fn shiki_core() -> Vec<u8> {
    core_of(&shapes())
}

/// The first Core module of a component.
pub fn core_of(component: &[u8]) -> Vec<u8> {
    for payload in wasmparser::Parser::new(0).parse_all(component) {
        if let wasmparser::Payload::ModuleSection {
            unchecked_range, ..
        } = payload.unwrap()
        {
            return component[unchecked_range.start as usize..unchecked_range.end as usize]
                .to_vec();
        }
    }
    panic!("no Core module");
}

/// The same module with its functions in an interface. Shiki cannot generate
/// interface exports before #673, but only these names would differ.
fn shiki_core_in(interface: &str) -> Vec<u8> {
    use wasm_encoder::reencode::{Error, Reencode, utils};
    struct Rename<'a>(&'a str);
    impl Reencode for Rename<'_> {
        type Error = std::convert::Infallible;
        fn parse_export(
            &mut self,
            exports: &mut wasm_encoder::ExportSection,
            export: wasmparser::Export<'_>,
        ) -> Result<(), Error<Self::Error>> {
            let name = match export.name {
                name @ ("memory" | "cabi_realloc" | "_initialize") => name.into(),
                name => match name.strip_prefix("cabi_post_") {
                    Some(name) => format!("cabi_post_{}#{name}", self.0),
                    None => format!("{}#{name}", self.0),
                },
            };
            let exported = wasmparser::Export {
                name: &name,
                ..export
            };
            utils::parse_export(self, exports, exported)
        }
    }
    let core = shiki_core();
    let mut module = wasm_encoder::Module::new();
    Rename(interface)
        .parse_core_module(&mut module, wasmparser::Parser::new(0), &core)
        .unwrap();
    module.finish()
}

/// A world that exports the interface `eval:geometry/shapes@1.2.0`.
pub const GEOMETRY: &str = "package eval:geometry@1.2.0;
interface types { record point { x: f64, y: f64 } }
interface shapes {
  use types.{point};
  variant shape { dot, circle(f64), path(list<point>) }
  scale: func(p: point, k: f64) -> point;
  grow: func(s: shape, k: f64) -> shape;
  divide: func(a: s64, b: s64) -> result<s64, string>;
  first: func(ps: list<point>) -> option<point>;
}
world geometry { export shapes; }";

pub fn geometry() -> Vec<u8> {
    encode(shiki_core_in("eval:geometry/shapes@1.2.0"), GEOMETRY)
}

/// Shiki code whose record comes from an interface. `use` turns into an
/// import of an instance that contains only an equality-bound type.
pub fn used_type() -> Vec<u8> {
    encode(
        shiki_core(),
        "package eval:used@0.1.0;
        interface types { record point { x: f64, y: f64 } }
        world w {
            use types.{point};
            export scale: func(p: point, k: f64) -> point;
            export first: func(ps: list<point>) -> option<point>;
        }",
    )
}

fn compose(
    parts: &[(&str, &[u8])],
    build: impl FnOnce(&mut CompositionGraph, &[wac_graph::PackageId]),
) -> Vec<u8> {
    let mut graph = CompositionGraph::new();
    let ids: Vec<_> = parts
        .iter()
        .map(|(name, bytes)| {
            let package =
                Package::from_bytes(name, None, bytes.to_vec(), graph.types_mut()).unwrap();
            graph.register_package(package).unwrap()
        })
        .collect();
    build(&mut graph, &ids);
    graph.encode(EncodeOptions::default()).unwrap()
}

/// The Shiki component, exported by `wac` as one interface.
pub fn interface_named(name: &str) -> Vec<u8> {
    compose(&[("shiki:library", &shapes())], |g, ids| {
        let instance = g.instantiate(ids[0]);
        g.export(instance, name).unwrap();
    })
}

fn consumer() -> Vec<u8> {
    encode(
        wat(r#"(module
        (import "$root" "sum" (func $sum (param i32 i32) (result i64)))
        (import "$root" "scale" (func $scale (param f64 f64 f64 i32)))
        (memory (export "memory") 1)
        (func (export "eval:consumer/report@2.0.0#scaled") (param $x f64) (param $y f64) (param $k f64) (result i32)
            (call $scale (local.get $x) (local.get $y) (local.get $k) (i32.const 256))
            (i32.const 256))
        (func (export "run") (param $k f64) (result f64)
            (i64.store (i32.const 64) (i64.const 40))
            (i64.store (i32.const 72) (i64.const 2))
            (call $scale (f64.const 1.5) (f64.const 2.5) (local.get $k) (i32.const 128))
            (f64.add
                (f64.convert_i64_s (call $sum (i32.const 64) (i32.const 2)))
                (f64.add (f64.load (i32.const 128)) (f64.load (i32.const 136)))))
        (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32) unreachable))"#),
        CONSUMER,
    )
}

/// Its world exports a function and an interface.
pub const CONSUMER: &str = "package eval:consumer@2.0.0;
interface report {
  record point { x: f64, y: f64 }
  scaled: func(p: point, k: f64) -> point;
}
world consumer {
  record point { x: f64, y: f64 }
  import sum: func(xs: list<s64>) -> s64;
  import scale: func(p: point, k: f64) -> point;
  export run: func(k: f64) -> f64;
  export report;
}";

/// The composed component. Nothing is left to import.
pub const COMPOSED: &str = "package eval:consumer@2.0.0;
interface report {
  record point { x: f64, y: f64 }
  scaled: func(p: point, k: f64) -> point;
}
world composed {
  export run: func(k: f64) -> f64;
  export report;
}";

/// A hand-written consumer that `wac` connects to the Shiki component. It
/// passes a list and a record, so both Core modules and the GC path take part.
pub fn composed() -> Vec<u8> {
    compose(
        &[("shiki:library", &shapes()), ("eval:consumer", &consumer())],
        |g, ids| {
            let (library, consumer) = (g.instantiate(ids[0]), g.instantiate(ids[1]));
            for name in ["sum", "scale"] {
                let f = g.alias_instance_export(library, name).unwrap();
                g.set_instantiation_argument(consumer, name, f).unwrap();
            }
            let run = g.alias_instance_export(consumer, "run").unwrap();
            g.export(run, "run").unwrap();
            let report = "eval:consumer/report@2.0.0";
            let instance = g.alias_instance_export(consumer, report).unwrap();
            g.export(instance, report).unwrap();
        },
    )
}

/// Costs the compiler a large part of a second for each function, but little
/// memory. Each of 1,000 jumps to the start of the loop carries 100 variables.
pub fn slow(functions: usize) -> Vec<u8> {
    let mut body = String::from("(loop ");
    for i in 0..100 {
        body += &format!("(local.set {i} (i64.add (local.get {i}) (i64.const 1)))");
    }
    body += &"(br_if 0 (i64.eqz (local.get 0)))".repeat(1000);
    let locals = "i64 ".repeat(98);
    let mut module = String::new();
    for i in 0..functions {
        module += &format!(
            "(func (export \"f{i}\") (param i64 i64) (result i64) (local {locals}) {body}) (local.get 0))"
        );
    }
    core(&module, BINARY)
}

const BINARY: &str = r#"(func (export "f") (param "x" s64) (param "y" s64) (result s64) (canon lift (core func $i "f0")))"#;

/// A valid component with `functions` functions of `operations` steps each.
pub fn bulky(functions: usize, operations: usize) -> Vec<u8> {
    let mut body = String::new();
    for i in 0..operations {
        body += &format!(
            "(local.set $x (i64.add (i64.mul (local.get $x) (i64.const {})) (local.get $y))) (local.set $y (i64.xor (local.get $y) (local.get $x)))",
            i + 3
        );
    }
    let mut module = String::new();
    for i in 0..functions {
        module += &format!(
            "(func (export \"f{i}\") (param $x i64) (param $y i64) (result i64) {body} (local.get $x))"
        );
    }
    core(&module, BINARY)
}
