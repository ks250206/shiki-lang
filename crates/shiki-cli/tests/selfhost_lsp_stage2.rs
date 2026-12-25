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
        let reply = self.next();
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

/// Measure a complete editor cycle including diagnostics and six sequential
/// interactive round trips. Separately gate the interactive part of each cycle.
#[test]
#[ignore = "release latency gate, requires Stage 2"]
fn semantic_latency() {
    const N: usize = 20;
    let binary = stage2().expect("set SHIKI_TEST_STAGE2");
    let mut totals: [Vec<Duration>; 4] = Default::default();
    let mut interactive: [Vec<Duration>; 4] = Default::default();
    let source = format!("import std.math\n{PHASE17}\npub fn pi() -> F64 {{ math.pi() + 1.0 }}\n");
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
    }
    for (i, name) in ["cold", "warm", "burst24", "documents4"]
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
