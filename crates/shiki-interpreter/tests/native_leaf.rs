//! Issues #1142 and #1146: which runtime calls the machine code of an object
//! contains, by function. A leaf enters its frame only on the cold side, and a
//! counted loop compares its counter with the end of a poll chunk. The CLI
//! tests of the same name run such programs.
#![cfg(not(target_family = "wasm"))]
use object::{Object, ObjectSection, ObjectSymbol, RelocationTarget};
use shiki_interpreter::{
    check, ir,
    ir::opt::{OptConfig, verify_aot},
    native_codegen,
};
use std::collections::BTreeMap;

struct Built {
    /// The runtime symbols that a function refers to, in the order of its code.
    calls: BTreeMap<String, Vec<String>>,
    clif: BTreeMap<String, String>,
}

/// The object of a program with the inliner on or off.
fn build(src: &str, disable: &str) -> Built {
    let ast = shiki_syntax::parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let mut core = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
    let opt = OptConfig::from_disable_list(disable).unwrap();
    let verified = verify_aot(&mut core, &opt).unwrap();
    let functions = &verified.program().functions;
    let names: Vec<_> = functions
        .iter()
        .map(|f| f.signature.item.name.clone())
        .collect();
    let mut clif = String::new();
    let bytes =
        native_codegen::verified_object_with_clif(&verified, |_, _| Ok(vec![0]), Some(&mut clif))
            .unwrap();
    let file = object::File::parse(bytes.as_slice()).unwrap();
    let symbol = |s: &object::Symbol<'_, '_>| s.name().unwrap().trim_start_matches('_').to_owned();
    let text = file.section_by_name(".text").or_else(|| {
        file.sections()
            .find(|s| s.kind() == object::SectionKind::Text)
    });
    let text = text.unwrap();
    let mut starts: Vec<_> = file
        .symbols()
        .filter(|s| s.is_definition() && s.section_index() == Some(text.index()))
        .filter(|s| symbol(s).starts_with("shiki_"))
        .map(|s| (s.address(), symbol(&s)))
        .collect();
    starts.sort();
    let mut calls = BTreeMap::<String, Vec<(u64, String)>>::new();
    for (at, r) in text.relocations() {
        let RelocationTarget::Symbol(id) = r.target() else {
            continue;
        };
        let owner = starts.iter().rev().find(|(start, _)| *start <= at).unwrap();
        let Some(n) = owner.1.strip_prefix("shiki_fn_") else {
            continue;
        };
        // COFF refers to an import through a pointer of its own.
        let target = symbol(&file.symbol_by_index(id).unwrap());
        let target = target.trim_start_matches(".refptr.").to_owned();
        if target.starts_with("shiki_rt_") || target.starts_with("shiki_stub_") {
            let name = names[n.parse::<usize>().unwrap()].clone();
            calls.entry(name).or_default().push((at, target));
        }
    }
    let order = |mut v: Vec<(u64, String)>| {
        v.sort();
        v.into_iter().map(|(_, target)| target).collect()
    };
    let bodies = clif.split("\n}\n").filter(|b| b.contains("function "));
    Built {
        clif: names
            .iter()
            .cloned()
            .zip(bodies.map(str::to_owned))
            .collect(),
        calls: calls.into_iter().map(|(k, v)| (k, order(v))).collect(),
    }
}

impl Built {
    fn count(&self, f: &str, target: &str) -> usize {
        let calls = self.calls.get(f).map_or(&[][..], Vec::as_slice);
        calls.iter().filter(|c| *c == target).count()
    }
}

const OPTIONS: &str = r#"
enum Side { Left, Right }
fn int(n: Int) -> Option[Int] { if n > 0 { Some(n) } else { None } }
fn char(n: Int) -> Option[Char] { if n > 0 { Some('日') } else { None } }
fn real(n: Int) -> Option[F64] { if n > 0 { Some(n.to_f64()) } else { None } }
fn half(n: Int) -> Option[F32] { if n > 0 { Some(n.to_f64().to_f32()) } else { None } }
fn both(n: Int) -> Result[F64, Char] { if n > 0 { Ok(0.5) } else { Err('x') } }
fn flip(s: Side) -> Side { match s { Side.Left => Side.Right, Side.Right => Side.Left } }
fn swap(a: Int, b: Int) -> (Int, Int) { (b, a) }
fn main() effects { Console } {
  for n in 0..<3 {
    println((int(n), char(n), real(n), half(n), both(n)))
    println(flip(if n > 1 { Side.Left } else { Side.Right }))
    let (a, b) = swap(n, 7)
    println(a - b)
  }
}
"#;

#[test]
fn a_leaf_returns_scalars_without_a_frame() {
    let built = build(OPTIONS, "inline");
    for f in ["int", "char", "real", "half", "both", "flip"] {
        // One entry on the cold side, and its two ways to leave. Nothing traps.
        assert_eq!(built.count(f, "shiki_stub_enter"), 1, "{f}");
        for target in [
            "shiki_rt_enter",
            "shiki_rt_frame",
            "shiki_rt_finish",
            "shiki_rt_value",
        ] {
            assert_eq!(built.count(f, target), 0, "{f} {target}");
        }
    }
}

#[test]
fn a_function_with_calls_keeps_its_entry() {
    let src = r#"
fn down(n: Int) -> Int { if n == 0 { 0 } else { 1 + down(n - 1) } }
fn over(n: Int) -> Int { down(n) + 1 }
fn main() effects { Console } { println(over(3)) }
"#;
    let built = build(src, "inline");
    for f in ["down", "over"] {
        assert_eq!(built.count(f, "shiki_rt_enter"), 1, "{f}");
        assert_eq!(built.count(f, "shiki_stub_enter"), 0, "{f}");
    }
}

#[test]
fn inlined_calls_enter_only_on_cold_paths() {
    let src = r#"
fn div(a: Int, b: Int) -> Result[Int, Int] { if b == 0 { Err(a) } else { Ok(a / b) } }
fn chain(a: Int, b: Int, c: Int) -> Result[Int, Int] {
  let x = div(a, b)?
  let y = div(x + c, c)?
  Ok(x + y)
}
fn opaque(n: Int) -> Int { if n <= 0 { 1 } else { opaque(n - 1) } }
fn mixed(n: Int) -> Int {
  match div(n, opaque(n)) { Ok(v) => v, Err(e) => 0 - e }
}
fn main() effects { Console } {
  for i in 0..<9 { println((chain(i * 7, i % 3, 1), mixed(i))) }
}
"#;
    // `chain` stays a call here. Both calls of `div` are part of its body.
    let built = build(src, "none");
    let Some(calls) = built.calls.get("chain") else {
        panic!("chain was inlined")
    };
    assert_eq!(built.count("chain", "shiki_stub_enter"), 3, "{calls:?}");
    // An ordinary entry only follows a trap, to complete its backtrace.
    let first = calls.iter().position(|c| c == "shiki_rt_value");
    let entries = built.count("chain", "shiki_rt_enter");
    assert!(first.is_some() && entries > 0, "{calls:?}");
    // `mixed` calls, so it has a frame, but the body of `div` has none.
    assert_eq!(built.count("mixed", "shiki_stub_enter"), 1);
}

#[test]
fn counted_loops_compare_with_the_end_of_a_chunk() {
    let src = r#"
fn range(n: Int) -> Int { let mut s = 0
  for i in 0..<n { s += i }
  s }
fn upto(n: Int) -> Int { let mut s = 0
  let mut i = 0
  while i <= n { s += i
    i += 3 }
  s }
fn at(xs: Array[Int]) -> Int { let mut s = 0
  for i in 0..<xs.len() { s += xs[i] }
  s }
fn each(xs: Array[F64]) -> F64 { let mut s = 0.0
  for x in xs { s = s * 0.5 + x }
  s }
fn free(n: Int) -> Int { let mut i = n
  while i > 1 { i = if i % 2 == 0 { i / 2 } else { i * 3 + 1 } }
  i }
fn main() effects { Console } {
  println((range(5), upto(5), at([1, 2]), each([1.0, 2.0]), free(7)))
}
"#;
    let built = build(src, "inline");
    for f in ["range", "upto", "at", "each"] {
        assert!(built.clif[f].contains("smin"), "{f}: {}", built.clif[f]);
        assert_eq!(built.count(f, "shiki_rt_frame"), 0, "{f}");
        // A trap enters this leaf just before its report. `each` has none.
        let calls = &built.calls[f];
        let enters = (0..calls.len()).filter(|&k| calls[k] == "shiki_rt_enter");
        assert_eq!(enters.clone().count() > 0, f != "each", "{f} {calls:?}");
        for k in enters {
            assert_eq!(calls[k + 1], "shiki_rt_value", "{f} {calls:?}");
        }
    }
    // Without a counter, the budget counts down on every edge.
    assert!(!built.clif["free"].contains("smin"));
}

/// The header computes the bound. The first chunk opens behind it, so that it
/// ends at that bound or after 64 iterations, whichever comes first.
#[test]
fn the_first_chunk_ends_at_the_bound_of_its_header() {
    let src = r#"
fn below() -> Int { let mut s = 0
  let mut i = -100
  while i < -50 { s += 1
    i += 1 }
  s }
fn hundred() -> Int { let mut s = 0
  let mut i = 0
  while i < 100 { s += i
    i += 1 }
  s }
fn rows(xss: Array[Array[String]]) -> Int { let mut s = 0
  for k in 0..<xss.len() { let xs = xss[k]
    let mut i = 0
    while i < xs.len() { s += i
      i += 1 } }
  s }
fn main() effects { Console } {
  println((below(), hundred(), rows([["a", "b"], ["c"]])))
}
"#;
    let built = build(src, "inline");
    for f in ["below", "hundred", "rows"] {
        let clif = &built.clif[f];
        let aliases: BTreeMap<_, _> = clif
            .lines()
            .filter_map(|l| l.trim().split_once(" -> "))
            .collect();
        let value = |text: &str| {
            let mut v = text.split("  ;").next().unwrap().trim();
            while let Some(&to) = aliases.get(v) {
                v = to;
            }
            v.to_owned()
        };
        // Either operand pair of the first match in the same block.
        let pair = |block: &str, op: &str| {
            let line = block.lines().find(|l| l.contains(op))?;
            let (a, b) = line.split_once(op)?.1.split_once(", ")?;
            Some((value(a), value(b)))
        };
        let blocks: Vec<_> = clif.split("\nblock").collect();
        let opened: Vec<_> = blocks
            .iter()
            .filter_map(|b| {
                let (bound, _) = pair(b, "smin.i64 ").or_else(|| pair(b, "smin "))?;
                let (_, limit) = pair(b, " slt ")?;
                Some((bound, limit))
            })
            .collect();
        assert_eq!(opened.len(), 1, "{f}: {clif}");
        assert_eq!(opened[0].0, opened[0].1, "{f}: {clif}");
        // The other chunks follow a poll.
        assert_eq!(clif.matches("smin").count(), 2, "{f}: {clif}");
    }
}
