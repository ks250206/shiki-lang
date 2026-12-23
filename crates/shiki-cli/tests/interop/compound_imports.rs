//! Imported functions with compound types in `--target component --wit`
//! builds (ADR 0364, #677), on the same routes as `contract.rs`.
use super::contract::{case, command, routes, write};
use super::*;

/// Every shape as the parameter and the result of `echo` functions: the name,
/// the WIT type and the Shiki type. `check.py` has the values.
const ECHO: &[(&str, &str, &str)] = &[
    ("text", "string", "String"),
    ("words", "words", "types.Words"),
    ("bytes", "list<u8>", "Array[U8]"),
    ("floats", "list<f64>", "Array[F64]"),
    ("bools", "list<bool>", "Array[Bool]"),
    ("chars", "list<char>", "Array[Char]"),
    ("grid", "list<list<string>>", "Array[Array[String]]"),
    ("point", "point", "types.Point"),
    ("single", "single", "types.Single"),
    ("line", "line", "types.Line"),
    ("lines", "list<line>", "Array[types.Line]"),
    ("shape", "shape", "types.Shape"),
    ("shapes", "list<shape>", "Array[types.Shape]"),
    ("only", "only", "types.Only"),
    ("color", "color", "types.Color"),
    ("e256", "e256", "types.E256"),
    ("e257", "e257", "types.E257"),
    ("e257s", "list<e257>", "Array[types.E257]"),
    ("f8", "f8", "EnumSet[types.F8]"),
    ("f9", "f9", "EnumSet[types.F9]"),
    ("f32s", "list<f17>", "Array[EnumSet[types.F17]]"),
    ("full", "f32x", "EnumSet[types.F32x]"),
    ("maybe", "option<string>", "Option[String]"),
    ("maybe-point", "option<point>", "Option[types.Point]"),
    ("maybe-list", "option<list<u32>>", "Option[Array[U32]]"),
    (
        "outcome",
        "result<string, color>",
        "Result[String, types.Color]",
    ),
    ("ok-only", "result<u32>", "Result[U32, Unit]"),
    ("err-only", "result<_, string>", "Result[Unit, String]"),
    ("bare", "result", "Result[Unit, Unit]"),
    (
        "nested",
        "result<list<string>, shape>",
        "Result[Array[String], types.Shape]",
    ),
    ("pair", "tuple<u8, string>", "(U8, String)"),
    (
        "twelve",
        "tuple<u8, u16, u32, u64, s8, s16, s32, s64, f32, f64, bool, char>",
        "(U8, U16, U32, U64, I8, I16, I32, Int, F32, F64, Bool, Char)",
    ),
    ("every", "every", "types.Every"),
];

fn names(prefix: &str, n: usize) -> String {
    let names = (0..n).map(|i| format!("{prefix}{i}")).collect::<Vec<_>>();
    names.join(", ")
}

/// Each function exists in an interface and in the world itself.
fn fixture() -> tempfile::TempDir {
    let mut types = String::new();
    for n in [256, 257] {
        types += &format!("enum e{n} {{ {} }}\n", names("c", n));
    }
    for (name, n) in [("f8", 8), ("f9", 9), ("f17", 17), ("f32x", 32)] {
        types += &format!("flags {name} {{ {} }}\n", names("l", n));
    }
    let (mut api, mut world) = (String::new(), String::new());
    let mut app = include_str!("compound_imports/app.shiki").to_owned();
    for (name, wit, shiki) in ECHO {
        // A renamed `use` is the same type.
        let renamed = wit.replace("line", "row");
        api += &format!("echo-{name}: func(x: {renamed}) -> {renamed};\n");
        world += &format!(
            "import echo-{name}: func(x: {wit}) -> {wit};
export i-{name}: func(x: {wit}) -> {wit};
export w-{name}: func(x: {wit}) -> {wit};\n"
        );
        let snake = name.replace('-', "_");
        for (prefix, module) in [("i", "api"), ("w", "world")] {
            app += &format!(
                "pub fn {prefix}_{snake}(x: {shiki}) -> {shiki} effects {{ Unsafe }} {{ {module}.echo_{snake}(x) }}\n"
            );
        }
    }
    let wit = include_str!("compound_imports/types.wit")
        .replace("// GENERATED TYPES", &types)
        .replace(
            "// GENERATED USE",
            "use types.{e256, e257, f8, f9, f17, f32x};",
        )
        .replace("// GENERATED API", &api)
        .replace("// GENERATED WORLD", &world);
    let dir = tempdir().unwrap();
    write(
        dir.path(),
        &[
            ("app.wit", &wit),
            ("app.shiki", &app),
            (
                "wit_types.shiki",
                include_str!("compound_imports/wit_types.shiki"),
            ),
            ("check.py", include_str!("compound_imports/check.py")),
            ("raw.py", include_str!("compound_imports/raw.py")),
        ],
    );
    dir
}

fn build(dir: &Path) -> Vec<Vec<u8>> {
    let components = routes().into_iter().map(|route| {
        success(
            command(dir, &route, &["--wit", "app.wit"])
                .output()
                .unwrap(),
        );
        fs::read(dir.join("app.component.wasm")).unwrap()
    });
    components.collect()
}

#[test]
#[ignore = "requires Wasmtime Python component bindings"]
fn wasmtime_exchanges_every_compound_type_with_its_host() {
    let dir = fixture();
    let python = std::env::var("SHIKI_PYTHON").unwrap_or("python3".into());
    for (i, component) in build(dir.path()).iter().enumerate() {
        let name = format!("route{i}.wasm");
        fs::write(dir.path().join(&name), component).unwrap();
        // A component host, then a Core host that can break the ABI.
        run(dir.path(), &python, &["-B", "check.py", &name]);
        run(dir.path(), &python, &["-B", "raw.py", &name]);
    }
}

/// Section 3. A module of refinements must have the shape of the WIT.
#[test]
fn compound_refinements_must_match_the_wit() {
    let wit = "package a:b;
interface base { type name = string; record pair { left: name, right: list<u8> } flags access { read, write } }
interface store { use base.{pair, access}; get: func(may: access) -> list<pair>; }
world w { import store; export run: func() -> s64; }
";
    let app = "import wit.a.b.store
pub fn run() -> Int effects { Unsafe } { store.get(EnumSet.all()).len() }
";
    // The modules are compared even if nothing calls their functions.
    let idle = "import wit.a.b.store\npub fn run() -> Int { 1 }\n";
    let files = |app, types| {
        [
            ("app.wit", wit),
            ("app.shiki", app),
            ("wit_types.shiki", types),
        ]
    };
    for (types, message) in [
        (
            "pub newtype Name = String where self.len() > 0\npub struct Pair { pub left: Name, pub right: Array[U16] }\n",
            "result, field 'Pair.right': Shiki type U16 does not match WIT type u8",
        ),
        (
            "pub struct Pair { pub left: String }\n",
            "result: Shiki type Pair has no field 'right' for the WIT field 'right'",
        ),
        (
            "pub newtype Pair = Array[U8] where self.len() > 0\n",
            "result, value of Pair: Shiki type Array[U8] does not match WIT type pair",
        ),
        (
            "pub enum Access { Write, Read }\n",
            "parameter 'may': Shiki type Access has the cases Write, Read, and WIT type access needs Read, Write",
        ),
        (
            "pub newtype Access = U8 where self < 4u8\n",
            "parameter 'may', value of Access: Shiki type U8 does not match WIT type access",
        ),
    ] {
        let text = case(&files(idle, types), &["--wit", "app.wit"]);
        assert!(text.starts_with("app.wit:3:"), "{text}");
        let message = format!("error[SHK-B001]: WIT import a:b/store#get, {message}\n");
        assert!(text.contains(&message), "{message}{text}");
    }
    // The right shape builds, and a private one names the file.
    let right = "pub newtype Name = String where self.len() > 0
pub struct Pair { pub right: Array[U8], pub left: Name, invariant right.len() < 9 }
";
    let dir = tempdir().unwrap();
    write(dir.path(), &files(app, right));
    build(dir.path());
}

/// Section 2. A type of an import stands for one Shiki type, so an export that
/// uses the same type needs that of the generated module.
#[test]
fn exports_share_the_types_of_imports() {
    let wit = "package a:b;
interface base { record pair { left: u8 } }
interface store { use base.{pair}; get: func() -> pair; }
world w { import store; use base.{pair}; export run: func(x: pair) -> pair; }
";
    let shared = "import wit.a.b.base
import wit.a.b.store
pub fn run(x: base.Pair) -> base.Pair effects { Unsafe } { if x.left > 1u8 { store.get() } else { x } }
";
    let dir = tempdir().unwrap();
    write(dir.path(), &[("app.wit", wit), ("app.shiki", shared)]);
    build(dir.path());
    let own = "import wit.a.b.store
pub struct Pair { pub left: U8 }
pub fn run(x: Pair) -> Pair effects { Unsafe } { let _ = store.get()
  x }
";
    let text = case(
        &[("app.wit", wit), ("app.shiki", own)],
        &["--wit", "app.wit"],
    );
    assert!(
        text.starts_with("app.shiki:3:8: error[SHK-B001]: "),
        "{text}"
    );
    assert!(
        text.contains("WIT type 'pair' already stands for"),
        "{text}"
    );
    // Without an import that needs the type, an own type still matches.
    let alone = "pub struct Pair { pub left: U8 }\npub fn run(x: Pair) -> Pair { x }\n";
    write(dir.path(), &[("app.shiki", alone)]);
    build(dir.path());
}
