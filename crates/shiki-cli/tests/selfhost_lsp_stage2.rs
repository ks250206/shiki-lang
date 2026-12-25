//! End-to-end semantic switch and editor latency gate (ADR 0397).
#![cfg(not(target_family = "wasm"))]

include!("support/lsp_client.rs");

const EDITION: &str = "/// Add one.\nfn inc(n: Int) -> Int\n  requires n >= 0\n{ n + 1 }\nfn main() { let value = inc(41); assert value == 42 }\n";
const PHASE17: &str = r#"pub fn vec_id[const N: Nat](v: Vector[Int, N]) -> Vector[Int, N] { v }
struct Point { x: Int }
enum Color { Red, Blue }
trait Read { fn read(self: Self) -> Int }
impl Read for Point { fn read(self: Self) -> Int { self.x } }
/// Add one.
fn inc(n: Int) -> Int
  requires n >= 0
{ n + 1 }
fn main() {
  let xs = [1, ..[2, 3]]
  let p = Point { x: xs.len() }
  let value = inc(p.read())
  let label = f"🍎 {value}"
  assert label == "🍎 4"
  let _ = Color.Red
}
"#;

fn pos(src: &str, needle: &str) -> Value {
    let prefix = &src[..src
        .find(needle)
        .unwrap_or_else(|| panic!("{needle} in {src}"))];
    json!({"line":prefix.matches('\n').count(),"character":prefix.rsplit('\n').next().unwrap().encode_utf16().count()})
}

impl Client {
    fn query(&mut self, method: &str, src: &str, needle: &str) -> Value {
        self.send(json!({"id":42,"method":format!("textDocument/{method}"),"params":{
            "textDocument":{"uri":self.uri},"position":pos(src,needle),
            "context":{"includeDeclaration":true},
            "range":{"start":{"line":0,"character":0},"end":{"line":src.lines().count(),"character":0}}
        }}));
        let mut reply = self.next();
        if method == "references" && reply["method"] == "window/logMessage" {
            assert!(
                reply["params"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("no workspace root"),
                "{reply}"
            );
            reply = self.next();
        }
        assert_eq!(reply["id"], 42, "{reply}");
        assert!(reply["error"].is_null(), "{reply}");
        reply["result"].clone()
    }

    fn check_features(&mut self, src: &str, use_site: &str) -> Vec<Value> {
        let def = self.query("definition", src, use_site);
        assert_eq!(def["uri"], self.uri, "{def}");
        assert_eq!(def["range"]["start"], pos(src, "value ="), "{def}");
        let hover = self.query("hover", src, use_site);
        assert_eq!(hover["contents"]["value"], "value: Int", "{hover}");
        let refs = self.query("references", src, use_site);
        let starts: Vec<_> = refs
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["range"]["start"].clone())
            .collect();
        assert_eq!(starts, [pos(src, "value ="), pos(src, use_site)], "{refs}");
        let list = self.query("completion", src, use_site);
        let labels: Vec<_> = list
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["label"].as_str().unwrap())
            .collect();
        for label in ["value", "inc", "let"] {
            assert!(labels.contains(&label), "{label}: {labels:?}");
        }
        let hints = self.query("inlayHint", src, "");
        let inferred: Vec<_> = hints
            .as_array()
            .unwrap()
            .iter()
            .filter(|h| h["kind"] == 1)
            .cloned()
            .collect();
        assert!(inferred.iter().any(|h| h["label"] == ": Int"), "{hints}");
        let tokens = self.query("semanticTokens/full", src, "");
        assert!(tokens["data"].as_array().unwrap().len() > 30, "{tokens}");
        vec![
            def["range"].clone(),
            hover,
            json!(starts),
            json!(inferred),
            tokens,
        ]
    }
}

#[test]
fn edition_2026_matches_the_seed() {
    let Some(binary) = stage2() else { return };
    let mut results = vec![];
    for seed in [true, false] {
        let mut c = Client::configured(Some(&binary), None, seed);
        c.open(EDITION);
        assert_eq!(c.report(1)["diagnostics"], json!([]));
        let mut features = c.check_features(EDITION, "value ==");
        c.change(2, &EDITION.replace("inc(41)", "inc(true)"));
        let errors = c.report(2);
        let error = &errors["diagnostics"][0];
        assert_eq!(error["code"], "SHK-T001", "{errors}");
        features.push(json!([error["code"], error["severity"], error["range"]]));
        results.push(features);
        c.finish();
    }
    assert_eq!(results[0], results[1]);
}

#[test]
fn phase17_uses_original_spans_including_interpolations_and_preserves_lock() {
    let Some(binary) = stage2() else { return };
    assert!(shiki_syntax::parse(PHASE17).is_err());
    let mut c = Client::defaults(&binary);
    let lock = locked_project(c.dir.path());
    let snapshot = || {
        (
            fs::read(&lock).unwrap(),
            fs::metadata(&lock).unwrap().modified().unwrap(),
        )
    };
    let before = snapshot();
    c.open(PHASE17);
    assert_eq!(c.report(1)["diagnostics"], json!([]));
    c.check_features(PHASE17, "value}");
    for (site, decl) in [
        ("n + 1", "n: Int"),
        ("inc(p", "inc(n"),
        ("Point { x: xs", "Point { x: Int"),
        ("Read for", "Read {"),
        ("Color.Red", "Color {"),
        ("Red\n", "Red,"),
        ("read())", "read(self: Self) -> Int {"),
        ("x } }", "x: Int"),
    ] {
        let result = c.query("definition", PHASE17, site);
        assert_eq!(
            result["range"]["start"],
            pos(PHASE17, decl),
            "{site} => {result}"
        );
    }
    for (site, label) in [
        ("n + 1", "n: Int"),
        ("x } }", "x: Int"),
        ("read())", "read: fn(Point) -> Int"),
        ("Point { x: xs", "struct Point"),
        ("Color.Red", "enum Color"),
        ("Read for", "trait Read"),
        ("[1, ..", "Array[Int]"),
    ] {
        let result = c.query("hover", PHASE17, site);
        assert_eq!(result["contents"]["value"], label, "{site} => {result}");
    }
    let refs = c.query("references", PHASE17, "read(self: Self) -> Int }");
    assert_eq!(refs.as_array().unwrap().len(), 3, "{refs}");
    let hover = c.query("hover", PHASE17, "inc(p");
    let value = hover["contents"]["value"].as_str().unwrap();
    for part in ["inc: fn(Int) -> Int", "Add one.", "requires n >= 0"] {
        assert!(value.contains(part), "{value}");
    }
    let members = c.query("completion", PHASE17, "read())");
    for label in ["x", "read"] {
        assert!(
            members
                .as_array()
                .unwrap()
                .iter()
                .any(|i| i["label"] == label),
            "{members}"
        );
    }
    let array = c.query("completion", PHASE17, "len()");
    let methods: Vec<_> = array
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["label"].as_str().unwrap())
        .collect();
    assert!(
        methods.contains(&"len") && methods.contains(&"as_slice") && !methods.contains(&"sqrt"),
        "{methods:?}"
    );
    let hints = c.query("inlayHint", PHASE17, "");
    assert!(
        hints.as_array().unwrap().iter().any(|h| h["kind"] == 2
            && h["label"] == "n:"
            && h["position"] == pos(PHASE17, "p.read")),
        "{hints}"
    );
    let tokens = c.query("semanticTokens/full", PHASE17, "");
    let (mut line, mut col) = (0, 0);
    let mut classified = std::collections::BTreeMap::new();
    let (encoded, remainder) = tokens["data"].as_array().unwrap().as_chunks::<5>();
    assert!(remainder.is_empty());
    for t in encoded {
        let delta = t[0].as_u64().unwrap();
        line += delta;
        if delta != 0 {
            col = 0
        }
        col += t[1].as_u64().unwrap();
        classified.insert((line, col), t[3].as_u64().unwrap());
    }
    for (site, kind) in [
        ("value}", 6),
        ("n + 1", 5),
        ("read())", 10),
        ("x } }", 7),
        ("Color.Red", 2),
        ("Read for", 4),
        ("Point { x: xs", 3),
    ] {
        let at = pos(PHASE17, site);
        assert_eq!(
            classified.get(&(
                at["line"].as_u64().unwrap(),
                at["character"].as_u64().unwrap()
            )),
            Some(&kind),
            "{site}"
        );
    }
    c.change(2, &PHASE17.replace("inc(p.read())", "inc(false)"));
    let report = c.report(2);
    assert_eq!(report["diagnostics"][0]["code"], "SHK-T001", "{report}");
    assert_eq!(snapshot(), before);
    c.finish();
}

#[test]
fn open_importers_join_by_uri_and_unsaved_sources() {
    let Some(binary) = stage2() else { return };
    let mut c = Client::defaults(&binary);
    locked_project(c.dir.path());
    let main = c.uri.clone();
    let lib = main.replace("main.shiki", "helper.shiki");
    let helper = "pub fn size(xs: Array[Int]) -> Int { [1, ..xs].len() }\n";
    let src = "import helper\nfn main() { assert helper.size([2]) == 2 }\n";
    c.uri = lib.clone();
    c.open(helper);
    assert_eq!(c.report(1)["diagnostics"], json!([]));
    c.uri = main.clone();
    c.open(src);
    for _ in 0..2 {
        assert_eq!(c.report(1)["diagnostics"], json!([]));
    }
    assert_eq!(c.query("definition", src, "size(")["uri"], lib);
    assert_eq!(c.query("definition", src, "helper.size")["uri"], lib);
    assert_eq!(c.query("completion", src, "size(")[0]["label"], "size");
    c.uri = lib;
    let refs = c.query("references", helper, "size(");
    assert_eq!(refs.as_array().unwrap().len(), 2, "{refs}");
    assert_eq!(refs[1]["uri"], main);
    assert_eq!(refs[1]["range"]["start"], pos(src, "size("));
    c.finish();
}

#[test]
fn closure_hints_and_incomplete_receiver_completions() {
    let Some(binary) = stage2() else { return };
    let mut c = Client::defaults(&binary);
    let src = "fn run(f: fn(Int) -> Int) -> Int { f(3) }\nfn main() { let _ = [1, ..[2]]; assert run(fn(x) { x + 1 }) == 4 }\n";
    c.open(src);
    assert_eq!(c.report(1)["diagnostics"], json!([]));
    let hints = c.query("inlayHint", src, "");
    assert!(
        hints
            .as_array()
            .unwrap()
            .iter()
            .any(|h| h["label"] == ": Int" && h["position"] == pos(src, ") { x +")),
        "{hints}"
    );
    let incomplete =
        "struct Point { x: Int }\nfn main() { let p = Point { x: [1, ..[2]].len() }; p.";
    c.change(2, incomplete);
    assert!(!c.report(2)["diagnostics"].as_array().unwrap().is_empty());
    c.request(
        1,
        "completion",
        1,
        incomplete.lines().last().unwrap().len() as u32,
    );
    let msg = c.next();
    assert_eq!(msg["result"][0]["label"], "x", "{msg}");
    c.finish();
}

// A telemetry module with independently typed channels, calibration,
// trait dispatch, loops and aggregation, plus the same Phase 17 probes.
fn telemetry(source: &str) -> String {
    let mut program = format!("{source}\npub trait Reading {{ fn scaled(self: Self) -> Int }}\n");
    for channel in [
        "Temperature",
        "Pressure",
        "Humidity",
        "Altitude",
        "Velocity",
        "Voltage",
        "Current",
        "Power",
        "Frequency",
        "Distance",
    ] {
        let name = channel.to_lowercase();
        program.push_str(&format!(
            r#"
pub struct {channel} {{
  pub raw: Int,
  pub offset: Int,
  pub scale: Int,
}}

impl Reading for {channel} {{
  fn scaled(self: Self) -> Int {{
    (self.raw + self.offset) * self.scale
  }}
}}

pub fn {name}_above(samples: Array[{channel}], threshold: Int) -> Int {{
  let mut count = 0
  for sample in samples {{
    let reading = sample.scaled()
    if reading > threshold {{ count = count + 1 }}
  }}
  count
}}
"#
        ));
    }
    assert!(program.lines().count() >= 200);
    program
}

/// Measure a complete editor cycle including diagnostics and six sequential
/// interactive round trips. Separately gate the interactive part of each cycle.
#[test]
#[ignore = "release latency gate, requires Stage 2"]
fn semantic_latency() {
    const N: usize = 20;
    let binary = stage2().expect("set SHIKI_TEST_STAGE2");
    let mut totals: [Vec<Duration>; 5] = Default::default();
    let mut interactive: [Vec<Duration>; 5] = Default::default();
    let source = format!("import std.math\n{PHASE17}\npub fn pi() -> F64 {{ math.pi() + 1.0 }}\n");
    let large = telemetry(&source);
    println!(
        "telemetry lines={} bytes={}",
        large.lines().count(),
        large.len()
    );
    for _ in 0..N {
        let mut c = Client::defaults(&binary);
        let main = c.uri.clone();
        for workload in 0..4 {
            if workload == 3 {
                for index in 1..=3 {
                    c.uri = main.replace("main.shiki", &format!("other{index}.shiki"));
                    c.open(&source);
                    for _ in 0..=index {
                        assert_eq!(c.next()["params"]["diagnostics"], json!([]));
                    }
                }
                c.uri = main.clone();
            }
            let start = Instant::now();
            match workload {
                0 => c.open(&source),
                1 => c.save(),
                2 => {
                    for v in 2..=25 {
                        c.change(v, &source.replace("1.0", &format!("{v}.0")));
                    }
                }
                _ => c.change(26, &source),
            }
            let mut uris = std::collections::BTreeSet::new();
            let count = if workload == 3 { 4 } else { 1 };
            for _ in 0..count {
                let msg = c.next();
                assert_eq!(msg["method"], "textDocument/publishDiagnostics", "{msg}");
                let params = &msg["params"];
                assert_eq!(params["diagnostics"], json!([]), "{msg}");
                let version = if params["uri"] == main {
                    [1, 1, 25, 26][workload]
                } else {
                    1
                };
                assert_eq!(params["version"], version);
                uris.insert(params["uri"].as_str().unwrap().to_owned());
            }
            assert_eq!(uris.len(), count);
            assert!(uris.contains(&main));
            let queries = Instant::now();
            c.check_features(&source, "value}");
            interactive[workload].push(queries.elapsed());
            totals[workload].push(start.elapsed());
        }
        c.finish();
        let mut c = Client::defaults(&binary);
        let start = Instant::now();
        c.open(&large);
        assert_eq!(c.report(1)["diagnostics"], json!([]));
        let queries = Instant::now();
        c.check_features(&large, "value}");
        interactive[4].push(queries.elapsed());
        totals[4].push(start.elapsed());
        c.finish();
    }
    for (i, name) in ["cold", "warm", "burst24", "documents4", "telemetry"]
        .into_iter()
        .enumerate()
    {
        for (part, values) in [
            ("all", &mut totals[i]),
            ("interactive", &mut interactive[i]),
        ] {
            values.sort_unstable();
            let ms =
                |percent: usize| values[(percent * N).div_ceil(100) - 1].as_secs_f64() * 1000.0;
            println!(
                "{name} {part} n={N} p50={:.2}ms p95={:.2}ms",
                ms(50),
                ms(95)
            );
            if part == "interactive" {
                assert!(ms(95) <= 50.0, "{name} interactive p95 exceeds 50 ms");
            } else if name == "warm" {
                assert!(ms(95) <= 150.0, "warm p95 exceeds 150 ms");
            }
        }
    }
}

#[test]
fn generic_trait_object_uses_written_trait_and_dynamic_method() {
    let Some(binary) = stage2() else { return };
    let mut c = Client::defaults(&binary);
    let source = "trait Show[T] { fn show(self: Self) -> T }\nstruct P { x: Int }\nimpl Show[Int] for P { fn show(self: Self) -> Int { self.x } }\nfn main() { let d: dyn Show[Int] = P { x: 42 }; assert d.show() == 42 }\n";
    c.open(source);
    assert_eq!(c.report(1)["diagnostics"], json!([]));
    assert_eq!(
        c.query("hover", source, "d.show")["contents"]["value"],
        "d: dyn Show[Int]"
    );
    assert_eq!(
        c.query("definition", source, "show()")["range"]["start"],
        pos(source, "show(self: Self) -> T")
    );
    assert_eq!(
        c.query("definition", source, "Show[Int] =")["range"]["start"],
        pos(source, "Show[T]")
    );
    assert_eq!(c.query("completion", source, "show()")[0]["label"], "show");
    let value = c.query("hover", source, "show()");
    assert_eq!(value["contents"]["value"], "fn show(self: Self) -> T");
    c.finish();
}

#[test]
fn phase17_scopes_lints_and_range_filtering() {
    let Some(binary) = stage2() else { return };
    let mut c = Client::defaults(&binary);
    let src = "pub fn run(n: Int) -> Int {\n  let xs = [n, ..[2]]\n  if n > 0 { let hidden = 1; assert hidden == 1 }\n  let unused = 42\n  xs.len()\n}\n";
    c.open(src);
    let report = c.report(1);
    assert_eq!(report["diagnostics"][0]["code"], "SHK-W003", "{report}");
    assert_eq!(
        report["diagnostics"][0]["range"]["start"],
        pos(src, "unused")
    );
    let list = c.query("completion", src, "xs.len");
    let names: Vec<_> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["label"].as_str().unwrap())
        .collect();
    assert!(
        names.contains(&"n") && names.contains(&"xs") && !names.contains(&"hidden"),
        "{names:?}"
    );
    c.send(json!({"id":23,"method":"textDocument/inlayHint","params":{"textDocument":{"uri":c.uri},"range":{"start":pos(src,"let xs"),"end":pos(src,"if n")}}}));
    let reply = c.next();
    assert_eq!(reply["result"].as_array().unwrap().len(), 1, "{reply}");
    assert_eq!(reply["result"][0]["label"], ": Array[Int]");
    c.finish();
}

fn completion(c: &mut Client, src: &str, at: &str) -> Vec<String> {
    c.query("completion", src, at)
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["label"].as_str().unwrap().to_string())
        .collect()
}

fn checked_client(src: &str) -> Option<Client> {
    let mut c = Client::defaults(&stage2()?);
    c.open(src);
    let report = c.report(1);
    for d in report["diagnostics"].as_array().unwrap() {
        assert!(d["severity"] != 1 && d["code"] != "SHK-W001", "{d}");
    }
    Some(c)
}

#[test]
fn lowered_parameters_do_not_leak_names_or_shift_argument_hints() {
    let src = r#"extern "C" fn identity(n: Int) -> Int effects { Unsafe }
struct P { x: Int }
impl P { fn bump(mut self: Self) -> Int { self.x = self.x + 1; self.x } }
fn bump(mut n: Int, by: Int) -> Int { n = n + by; n }
fn pair((x, y): (Int, Int)) -> Int { x + y }
fn main() { let _ = [1, ..[2]]; let a = bump(1,2); let b = pair((1,2)); let _ = P { x:a+b }.bump() }"#;
    let Some(mut c) = checked_client(src) else {
        return;
    };
    for (at, name) in [("n = n", "n"), ("self.x =", "self"), ("x + y", "x")] {
        let items = completion(&mut c, src, at);
        assert!(items.iter().any(|s| s == name), "{name}: {items:?}");
        assert!(
            !items
                .iter()
                .any(|s| s.contains("mut ") || s.contains("param$") || s.contains("x, y"))
        );
    }
    let hints = c.query("inlayHint", src, "");
    let params: Vec<_> = hints
        .as_array()
        .unwrap()
        .iter()
        .filter(|h| h["kind"] == 2)
        .map(|h| (&h["label"], &h["position"]))
        .collect();
    assert_eq!(params, [(&json!("by:"), &pos(src, "2); let b"))]);
    c.finish();
}

#[test]
fn generated_members_preserve_record_identity_and_fields() {
    let src = r#"newtype Id = Int
struct R { x: Int, invariant x > 0 }
@bitfield(U16Be, msb0)
struct Ctl { @bits(4) offset: U8, syn: Bool }
@packet
struct Header { tag: U8 }
fn main() {
  let _ = [1, ..[2]]
  let a = Id(1)
  let _ = a.value()
  let r = R {x: 1}
  let _ = r.x
  let _ = R.try_from(1)
  let c = Ctl.from_bits(4096u16).unwrap()
  let _ = c.to_bits()
  let h = Header { tag: 1u8 }
  let _ = h.to_bytes()
}"#;
    let Some(mut c) = checked_client(src) else {
        return;
    };
    for (at, header) in [
        ("Id(1)", "newtype Id"),
        ("R.try_from", "struct R"),
        ("Ctl.from_bits", "struct Ctl"),
        ("Header { tag: 1", "struct Header"),
    ] {
        let hover = c.query("hover", src, at);
        assert!(
            hover["contents"]["value"]
                .as_str()
                .unwrap()
                .starts_with(header),
            "{hover}"
        );
    }
    for (at, name) in [
        ("value()", "value"),
        ("x\n  let _ = R", "x"),
        ("try_from(", "try_from"),
        ("to_bits()", "to_bits"),
        ("to_bits()", "with_syn"),
        ("to_bytes()", "to_bytes"),
    ] {
        let items = completion(&mut c, src, at);
        assert!(items.iter().any(|s| s == name), "{name}: {items:?}");
    }
    c.finish();
}

#[test]
fn hints_skip_type_arguments_named_arguments_and_shorthand() {
    let src = r#"fn pair[A,B](left: A, right: B) -> (A,B) { (left,right) }
fn address(host: String, port: Int = 80) -> String { host + port.to_string() }
fn main() {
  let host = "x"
  let _ = pair[String,Int]("x",1)
  let _ = address(host, port: 8080)
  let _ = address(host:)
  let _ = address(port: 90, host: "y")
}"#;
    let Some(mut c) = checked_client(src) else {
        return;
    };
    let hints = c.query("inlayHint", src, "");
    let params: Vec<_> = hints
        .as_array()
        .unwrap()
        .iter()
        .filter(|h| h["kind"] == 2)
        .map(|h| json!([h["label"], h["position"]]))
        .collect();
    assert_eq!(
        params,
        [
            json!(["left:", pos(src, "\"x\",1")]),
            json!(["right:", pos(src, "1)\n")])
        ]
    );
    c.finish();
}

#[test]
fn folded_macro_and_function_have_distinct_declarations_and_references() {
    let Some(binary) = stage2() else { return };
    let mut c = Client::defaults(&binary);
    locked_project(c.dir.path());
    let library = "pub macro twice(n:Int)->Int { n*2 }\npub fn twice(x:Int)->Int{x}";
    fs::write(c.dir.path().join("src/sizes.shiki"), library).unwrap();
    let src = "import sizes as m\nfn main() { let x=comptime { m.twice!(2) }; let y=m.twice!(x); assert m.twice(y)==8 }";
    c.open(src);
    assert_eq!(c.report(1)["diagnostics"], json!([]));
    let lib = c.uri.replace("main.shiki", "sizes.shiki");
    for at in ["twice!(2)", "twice!(x)", "twice(y)"] {
        let decl = c.query("definition", src, at);
        assert_eq!(decl["uri"], lib);
        let is_macro = at.contains('!');
        assert_eq!(
            decl["range"]["start"],
            pos(library, if is_macro { "twice(n" } else { "twice(x" })
        );
        let refs = c.query("references", src, at);
        assert_eq!(
            refs.as_array().unwrap().len(),
            if is_macro { 3 } else { 2 },
            "{refs}"
        );
    }
    assert_eq!(completion(&mut c, src, "twice!(2)"), ["twice", "twice!"]);
    c.finish();
}

#[test]
fn incomplete_expressions_keep_scoped_names_and_close_calls_at_cursor() {
    let Some(binary) = stage2() else { return };
    let mut c = Client::defaults(&binary);
    for (index, tail) in ["let y = ", "if p", "match p"].into_iter().enumerate() {
        let src = format!(
            "struct Point {{ x: Int }}\nfn run(param: Int) {{ let p = [param, ..[2]]; {tail}\n}}"
        );
        let version = index as i64 + 1;
        if index == 0 {
            c.open(&src);
        } else {
            c.change(version, &src);
        }
        c.report(version);
        let items = completion(&mut c, &src, "\n}");
        for name in ["run", "Point", "p", "param"] {
            assert!(items.iter().any(|s| s == name), "{tail} {name}: {items:?}");
        }
    }
    let src = "enum Shape { Circle(Int), Square(Int) }\nfn area(s: Shape) -> Int { match s { Shape.Circle(r) => r, Shape.Square(q) => q } }\nfn main() effects { Console } {\n  println(area(Shape.\n  println(1)\n}\n";
    c.change(4, src);
    c.report(4);
    assert_eq!(
        completion(&mut c, src, "\n  println(1)"),
        ["Circle", "Square"]
    );
    c.finish();
}

#[test]
fn bindings_are_visible_only_in_their_own_block_or_arm() {
    let src = r#"pub fn test(xs: Array[Int], opt: Option[Int]) -> Int {
 for i in xs { assert i >= 0 }
 if let Some(z) = opt { assert z >= 0 }
 let (x, y) = (1, 2)
 match opt { Some(v) => v + x, None => y }
}"#;
    let Some(mut c) = checked_client(src) else {
        return;
    };
    for (at, name) in [
        ("i >=", "i"),
        ("z >=", "z"),
        ("v + x", "v"),
        ("v + x", "x"),
        ("y }", "y"),
    ] {
        let items = completion(&mut c, src, at);
        assert!(items.iter().any(|s| s == name), "{name}: {items:?}");
    }
    let items = completion(&mut c, src, "y }");
    assert!(!items.iter().any(|s| matches!(s.as_str(), "i" | "z" | "v")));
    c.finish();
}

#[test]
fn labels_and_trait_prototypes_are_not_item_references() {
    let src = "fn size() -> Int { 3 }\nfn f(size: Int) -> Int { size }\ntrait Shape { fn resize(self: Self, size: Int) -> Int }\nfn main() { assert f(size: 3) == size() }";
    let Some(mut c) = checked_client(src) else {
        return;
    };
    let refs = c.query("references", src, "size() ->");
    assert_eq!(refs.as_array().unwrap().len(), 2, "{refs}");
    assert_eq!(refs[1]["range"]["start"], pos(src, "size() }"));
    for at in ["size: 3", "size: Int) -> Int }"] {
        assert!(c.query("definition", src, at).is_null());
    }
    c.finish();
}

#[test]
fn trait_defaults_marker_bounds_and_instantiated_fields() {
    let src = r#"trait Read {
 fn get(self: Self) -> Int
 fn twice(self: Self) -> Int { let v = self.get(); v + v }
}
struct P { x: Int }
impl Read for P { fn get(self: Self) -> Int { self.x } }
struct Box[T] { value: T }
fn main() {
 let p = P { x: 1 }
 let _ = p.twice()
 let d: dyn Read + Send = p
 let _ = d.get()
 let b = Box { value: 42 }
 let _ = b.value
}"#;
    let Some(mut c) = checked_client(src) else {
        return;
    };
    for (at, name) in [
        ("twice()", "twice"),
        ("get()\n let b", "get"),
        ("v + v", "v"),
    ] {
        let items = completion(&mut c, src, at);
        assert!(items.iter().any(|s| s == name), "{name}: {items:?}");
    }
    assert_eq!(
        c.query("definition", src, "get()\n let b")["range"]["start"],
        pos(src, "get(self")
    );
    let fields = c.query("completion", src, "value\n}");
    assert_eq!(fields[0]["detail"], "Int", "{fields}");
    c.finish();
}

#[test]
fn loaded_importer_contributes_references_without_opening_it() {
    let Some(binary) = stage2() else { return };
    let mut c = Client::defaults(&binary);
    locked_project(c.dir.path());
    fs::write(
        c.dir.path().join("src/leaf.shiki"),
        "pub fn size() -> Int { 3 }\n",
    )
    .unwrap();
    fs::write(
        c.dir.path().join("src/mid.shiki"),
        "import leaf\npub fn read() -> Int { leaf.size() }\n",
    )
    .unwrap();
    let src = "import mid\nimport leaf\nfn main() { assert mid.read() == leaf.size() }\n";
    c.open(src);
    assert_eq!(c.report(1)["diagnostics"], json!([]));
    let refs = c.query("references", src, "size()");
    assert_eq!(refs.as_array().unwrap().len(), 3, "{refs}");
    for file in ["main", "mid", "leaf"] {
        assert!(
            refs.as_array()
                .unwrap()
                .iter()
                .any(|r| r["uri"] == c.uri.replace("main.shiki", &format!("{file}.shiki"))),
            "{refs}"
        );
    }
    c.finish();
}

#[test]
fn shorthand_fields_and_destructuring_do_not_omit_required_fields() {
    let Some(binary) = stage2() else { return };
    let mut c = Client::defaults(&binary);
    let src = r#"struct Opts { retries: Int = 3, verbose: Bool }
pub fn make(verbose: Bool) -> Opts { Opts { verbose, .. } }
"#;
    c.open(src);
    assert_eq!(c.report(1)["diagnostics"], json!([]));
    let patterns = r#"struct P { x: Int, y: Int }
pub fn g(P { y, .. }: P) -> Int { y }
pub fn apply(p: P) -> Int { let f = fn(P { y, .. }: P) { y }; f(p) }
"#;
    c.change(2, patterns);
    assert_eq!(c.report(2)["diagnostics"], json!([]));
    c.finish();
}

#[test]
fn nested_default_literals_check_each_resolved_record_independently() {
    let Some(binary) = stage2() else { return };
    let mut c = Client::defaults(&binary);
    locked_project(c.dir.path());
    fs::write(
        c.dir.path().join("src/net.shiki"),
        "pub struct Options { pub port: Int = 80 }\n",
    )
    .unwrap();
    let src = r#"import net
struct Config { net: net.Options, name: String, enabled: Bool = true }
pub fn make() -> Config { Config { net: net.Options { .. }, name: "x", .. } }
struct Box[T] { value: T, flag: Bool = false }
struct Outer { b: Box[Int], name: String, enabled: Bool = true }
pub fn wrap() -> Outer { Outer { b: Box[Int] { value: 1, .. }, name: "x", .. } }
"#;
    c.open(src);
    assert_eq!(c.report(1)["diagnostics"], json!([]));
    let missing = src.replace("value: 1, ..", "..");
    c.change(2, &missing);
    let report = c.report(2);
    let diagnostics = report["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 1, "{report}");
    let error = &diagnostics[0];
    assert_eq!(error["code"], "SHK-T002", "{error}");
    assert!(
        error["message"].as_str().unwrap().contains("'value'"),
        "{error}"
    );
    assert_eq!(error["range"]["start"], pos(&missing, "Box[Int] { .. }"));
    c.finish();
}

#[test]
fn negation_on_the_next_line_does_not_turn_a_reference_into_a_macro() {
    let Some(binary) = stage2() else { return };
    let mut c = Client::defaults(&binary);
    let src = "pub fn invert(a: Bool) -> Bool {\n  let c = a\n  !c\n}\n";
    c.open(src);
    assert_eq!(c.report(1)["diagnostics"], json!([]));
    let decl = c.query("definition", src, "a\n");
    assert_eq!(decl["range"]["start"], pos(src, "a: Bool"), "{decl}");
    let refs = c.query("references", src, "a: Bool");
    assert_eq!(refs.as_array().unwrap().len(), 2, "{refs}");
    c.finish();
}

#[test]
fn effects_with_several_operations_name_their_members() {
    let src = r#"/// One value.
effect Store[T] {
  fn get() -> T
  fn put(v: T)
}
effect group All = { Console, Store[Int] }
fn get() -> Int { 7 }
fn work() effects { All } { Store[Int].put(Store[Int].get() + get()) }
fn main() effects { Console } {
  let r = Store[Int].handle(fn() effects { All } { work() }, { get: fn() { 1 }, put: fn(v: Int) { () } })
  println(r)
}
"#;
    let Some(mut c) = checked_client(src) else {
        return;
    };
    for (at, to) in [
        ("get() + get", "get() -> T"),
        ("get()) }", "get() -> Int"),
        ("put(Store", "put(v: T)"),
        ("Store[Int] }", "Store[T]"),
        ("All } {", "All = "),
    ] {
        let found = c.query("definition", src, at);
        assert_eq!(found["range"]["start"], pos(src, to), "{at}: {found}");
    }
    for (at, text) in [
        ("Store[Int].put", "effect Store[T]"),
        ("Store[Int].put", "One value."),
        ("All } {", "effect group All ="),
        ("get() + get", "get: fn() -> T effects { Store[T] }"),
    ] {
        let hover = c.query("hover", src, at);
        let value = hover["contents"]["value"].as_str().unwrap();
        assert!(value.contains(text), "{at}: {value}");
    }
    let members = completion(&mut c, src, "put(Store");
    assert_eq!(members, ["get", "put"]);
    let names = completion(&mut c, src, "Store[Int].put");
    assert!(
        names.iter().any(|n| n == "All") && !names.iter().any(|n| n == "put"),
        "{names:?}"
    );
    c.finish();
}
