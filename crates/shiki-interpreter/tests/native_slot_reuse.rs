//! Issues #609, #610 and #611 together. Values share physical Slots, options
//! of scalars cross calls without a frame, `slot-sync` reuses the store of a
//! dominating block, and `value-ops` writes reused Slots from CLIF. A store
//! must not count any more once another value has taken its Slot, on any path
//! that leads to the use. Every program runs in the evaluator and natively
//! under each combination of the four switches, for optimized and for
//! unoptimized Core. Output, diagnostics, backtraces and references agree.
#![cfg(not(target_family = "wasm"))]

use shiki_interpreter::{
    check, ir,
    ir::opt::{OptConfig, verify_aot},
    native_codegen::{
        NativeOptConfig, NativeOptPass, SlotStats,
        jit::{self, Counts},
    },
};
use shiki_syntax::{Diagnostic, parse};

const ON: NativeOptConfig = NativeOptConfig::all().disable(NativeOptPass::Simd);
const PASSES: [NativeOptConfig; 4] = [
    ON,
    ON.disable(NativeOptPass::ValueOps),
    ON.disable(NativeOptPass::SlotSync),
    ON.disable(NativeOptPass::ValueOps)
        .disable(NativeOptPass::SlotSync),
];
const LAYOUTS: [&str; 4] = [
    "none",
    "slot-compression",
    "composite-calls",
    "slot-compression,composite-calls",
];

struct Run {
    output: String,
    error: Option<String>,
    counts: Counts,
    frames: Vec<SlotStats>,
    elided: usize,
    /// Frames that `composite-calls` removes (#610).
    saved: usize,
}

impl Run {
    fn of(&self, name: &str) -> &SlotStats {
        self.frames.iter().find(|f| f.function == name).unwrap()
    }
}

fn key(d: &Diagnostic) -> String {
    format!("{} {:?} {} {:?}", d.code, d.span, d.message, d.backtrace)
}

fn native(
    checked: &shiki_interpreter::Checked<'_>,
    raw: bool,
    layout: &str,
    passes: NativeOptConfig,
) -> Run {
    let mut core = ir::lower_checked_to_core_with(checked, ir::Extensions::NATIVE).unwrap();
    let opt = OptConfig::from_disable_list(layout).unwrap();
    let verified = if raw {
        ir::verify(&core).unwrap()
    } else {
        verify_aot(&mut core, &opt).unwrap()
    };
    let jit = jit::compile_verified_with_opt(&verified, passes, &opt).unwrap();
    let (mut counts, mut output) = (Counts::default(), vec![]);
    let main = jit.function("main").unwrap();
    let error = jit
        .call_with_output(main, None, &mut counts, Some(&mut output))
        .err();
    Run {
        output: String::from_utf8(output).unwrap(),
        error: error.as_ref().map(key),
        counts,
        frames: jit.slot_frames().to_vec(),
        elided: jit.elided_syncs(),
        saved: 0,
    }
}

/// Returns the run of unoptimized Core with everything enabled: there, no
/// Core pass has removed the operations under test.
fn agree(src: &str) -> Run {
    agree_in(src, &LAYOUTS)
}

fn agree_in(src: &str, layouts: &[&str]) -> Run {
    let ast = parse(src).unwrap_or_else(|e| panic!("{e:?}\n{src}"));
    let checked = check(&ast).unwrap_or_else(|e| panic!("{e:?}\n{src}"));
    let mut output = vec![];
    let error = checked.run(&mut output).err().as_ref().map(key);
    let output = String::from_utf8(output).unwrap();
    let mut all: Option<Run> = None;
    for raw in [false, true] {
        for &layout in layouts {
            let mut refs = None;
            for passes in PASSES {
                let run = native(&checked, raw, layout, passes);
                let at = format!("raw={raw} disable={layout} {passes:?}\n{src}");
                assert_eq!(run.output, output, "{at}");
                assert_eq!(run.error, error, "{at}");
                let c = &run.counts;
                assert_eq!(c.alloc_count, c.free_count, "{at}");
                assert_eq!(c.alloc_count + c.retain_count, c.release_count, "{at}");
                // Neither pass of #611 changes a reference operation. #610
                // may save the retain of an option that is only inspected.
                let now = (c.alloc_count, c.retain_count, c.frame_count);
                assert_eq!(*refs.get_or_insert(now), now, "{at}");
                // The verifier of the layout never has to fall back.
                let expected = layout.contains("slot").then_some("disabled");
                assert!(run.frames.iter().all(|f| f.identity == expected), "{at}");
                assert!(passes.slot_sync || run.elided == 0, "{at}");
                if raw && passes == ON {
                    match (layout, &mut all) {
                        // Measure the Slot layout separately from the default
                        // differential execution above. Keep #610 enabled.
                        ("none", all) => *all = Some(native(&checked, true, "heap-calls", ON)),
                        ("composite-calls", Some(all)) => {
                            all.saved = run.counts.frame_count - all.counts.frame_count;
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    all.unwrap()
}

const SPAN: &str = r#"
struct Span { file: Int, at: Int, name: String }
enum Color { Red, Green, Blue }
fn half(n: Int) -> Option[Int] { if n % 2 == 0 { Some(n / 2) } else { None } }
fn pick(o: Option[Int], d: Int) -> Int { match o { Some(v) => v, None => d } }
fn turn(c: Color) -> Color {
  match c { Color.Red => Color.Green, Color.Green => Color.Blue, Color.Blue => Color.Red }
}
fn digit(n: Int) -> String {
  let ds = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"]
  if n < 0 { "-" + digit(0 - n) } else if n < 10 { ds[n] } else { digit(n / 10) + ds[n % 10] }
}
"#;

/// `x` and `y` are stored in different blocks, so they share a Slot. `y`
/// overwrites `x` on only one of the paths to the last use of `x`.
#[test]
fn a_slot_taken_on_one_path_is_stored_again() {
    let run = agree(&format!(
        "{SPAN}fn between(a: Int, b: Int, s: String) -> Int {{
  let x = a * 3
  let first = Span {{ file: x, at: a, name: s }}
  let mut n = first.file
  if a < b {{
    let y = b * 5
    let mid = Span {{ file: y, at: b, name: s }}
    n += mid.file
  }}
  let last = Span {{ file: x, at: a, name: s }}
  (last.file * 1000 + last.at) * 1000 + n
}}
fn main() effects {{ Console }} {{
  println(between(2, 7, \"p\"))
  println(between(7, 2, \"q\"))
}}\n"
    ));
    assert_eq!(run.output, "6002041\n21007021\n");
    let f = run.of("between");
    assert!(f.scalar_slots < f.scalars, "{f:?}");
}

/// Nothing takes the Slots of `k` and `a` on the way into the arms, so
/// sharing Slots elsewhere does not cost these stores.
#[test]
fn a_store_still_reaches_dominated_blocks_with_shared_slots() {
    let run = agree(&format!(
        "{SPAN}fn make(a: Int, b: Int, s: String) -> Int {{
  let k = a * b
  let first = Span {{ file: k, at: a, name: s }}
  if a < b {{
    let second = Span {{ file: k, at: a, name: s }}
    let z = k + first.at
    let third = Span {{ file: z, at: z, name: s }}
    second.file + third.at
  }} else {{
    let other = Span {{ file: k, at: a, name: s }}
    other.at + first.file
  }}
}}
fn main() effects {{ Console }} {{
  println(make(3, 5, \"x\"))
  println(make(5, 3, \"y\"))
}}\n"
    ));
    let f = run.of("make");
    assert!(f.scalar_slots < f.scalars, "{f:?}");
    assert!(run.elided >= 4, "{}", run.elided);
}

/// The block that takes the Slot of `x` is emitted after its use and reaches
/// it over the back edge. The inner loop does the same without leaving.
#[test]
fn a_back_edge_invalidates_an_outer_store() {
    let run = agree(&format!(
        "{SPAN}fn walk(n: Int, s: String) -> Int {{
  let x = n * 11
  let first = Span {{ file: x, at: n, name: s }}
  let mut acc = first.file
  let mut i = 0
  while i < n {{
    let use_ = Span {{ file: x, at: n, name: s }}
    acc = (acc * 7 + use_.file * 3 + use_.at) % 100003
    if i % 2 == 0 {{
      let y = acc + i
      let taken = Span {{ file: y, at: i, name: s }}
      acc += taken.file % 5
      for j in 0..<2 {{
        let in_ = Span {{ file: x, at: y, name: s }}
        let z = in_.file + j
        let more = Span {{ file: z, at: j, name: s }}
        acc = (acc + in_.at + more.file) % 100003
      }}
    }}
    i += 1
  }}
  acc
}}
fn main() effects {{ Console }} {{ println(walk(9, \"w\")); println(walk(0, \"w\")) }}\n"
    ));
    let f = run.of("walk");
    assert!(f.scalar_slots < f.scalars, "{f:?}");
}

/// The guarded block may fail before or after another scalar took the Slot
/// which the handler reads.
#[test]
fn a_handler_sees_no_stale_slot() {
    let run = agree(&format!(
        "{SPAN}fn guarded(xs: Array[Span], i: Int, s: String) -> Int effects {{ Console }} {{
  let x = i * 11
  let first = Span {{ file: x, at: i, name: s }}
  defer {{ println(Span {{ file: x, at: i, name: s }}) }}
  let v = xs[i - 1]
  let y = v.at + 500
  let r = Span {{ file: y, at: y + 1, name: s }}
  println(r)
  let w = xs[i]
  r.file + w.file + first.file
}}
fn main() effects {{ Console }} {{
  let xs = [Span {{ file: 1, at: 2, name: \"a\" }}, Span {{ file: 3, at: 4, name: \"b\" }}]
  println(guarded(xs, 1, \"ok\"))
  println(guarded(xs, 2, \"bad\"))
}}\n"
    ));
    assert!(run.error.unwrap().contains("index 2 out of bounds"));
    let last = "Span { at: 2, file: 22, name: \"bad\" }\n";
    assert!(run.output.ends_with(last), "{}", run.output);
}

/// The edge of a `match` writes its scalar payload into a shared Slot. The
/// option comes from a frameless call (#610) into a reused Slot.
#[test]
fn a_switch_payload_takes_a_slot() {
    let run = agree(&format!(
        "{SPAN}fn arms(k: Int, s: String) -> Int {{
  let x = k * 13
  let first = Span {{ file: x, at: k, name: s }}
  let mut n = first.at
  for i in 0..<4 {{
    let o = half(k + i)
    match o {{
      Some(v) => {{
        let a = Span {{ file: v, at: x, name: s }}
        n += a.file * 2 + a.at
      }},
      None => {{
        let b = Span {{ file: x, at: i, name: s }}
        n += b.file - b.at
      }},
    }}
    n += pick(half(n), x)
    let c = Span {{ file: x, at: pick(o, n), name: s }}
    n = (n + c.file + c.at) % 10007
  }}
  n
}}
fn main() effects {{ Console }} {{ println(arms(3, \"m\")); println(arms(8, \"m\")) }}\n"
    ));
    let f = run.of("arms");
    assert!(f.scalar_slots < f.scalars, "{f:?}");
    assert!(run.of("half").composite && run.of("pick").composite);
    assert!(run.saved >= 16, "{}", run.saved);
}

/// The edge alone writes `v` over the outer `x` here: the arm never stores it.
/// Then `y` replaces a payload that the edge delivered but nothing has read.
#[test]
fn an_unread_payload_replaces_and_is_replaced() {
    let run = agree(&format!(
        "{SPAN}fn over(k: Int, s: String) -> Int {{
  let x = k * 13
  let first = Span {{ file: x, at: x, name: s }}
  match half(k) {{
    Some(v) => {{
      let a = Span {{ file: x, at: x, name: s }}
      a.file * 100 + a.at + v
    }},
    None => first.file,
  }}
}}
fn under(k: Int, s: String) -> Int {{
  match half(k) {{
    Some(v) => {{
      let y = k * 17
      let a = Span {{ file: y, at: y, name: s }}
      let b = Span {{ file: v, at: v, name: s }}
      (a.file * 100 + b.file) * 100 + b.at
    }},
    None => 0 - 1,
  }}
}}
fn main() effects {{ Console }} {{
  println(over(4, \"o\"))
  println(over(3, \"o\"))
  println(under(4, \"u\"))
}}\n"
    ));
    assert_eq!(run.output, "5254\n39\n680202\n");
    assert_eq!(run.of("over").scalar_slots, 1, "{:?}", run.of("over"));
    assert_eq!(run.of("under").scalar_slots, 1, "{:?}", run.of("under"));
}

/// CLIF writes owners, options, tags and closures into Slots which earlier
/// values of every other layout have used. No field may survive.
#[test]
fn dedicated_paths_replace_every_field_of_a_reused_slot() {
    let run = agree(&format!(
        "{SPAN}struct Deep {{ span: Span, tags: Array[String], color: Color, size: Option[Int], text: Option[String] }}
fn name(n: Int) -> Option[String] {{ if n % 3 == 0 {{ None }} else {{ Some(digit(n)) }} }}
fn step(d: Deep, all: Array[Deep], k: Int) -> Deep effects {{ Console }} {{
  if k % 4 == 0 {{
    let view = d.tags.view(1, d.tags.len())
    println(view[0] + d.span.name)
    let say = fn(q: Int) {{ d.span.name + view[q % view.len()] }}
    println(say(k) + say(k + 1))
  }}
  if k % 4 == 1 {{
    let color = turn(d.color)
    let size = half(k)
    println(color == all[0].color)
    return Deep {{ span: all[k % all.len()].span, tags: d.tags.push(digit(k)), color, size, text: name(k) }}
  }}
  if k % 4 == 2 {{
    let xs = [1, 2, k].push(k)
    let none: Option[Int] = None
    println(xs)
    println(pick(d.size, k) + pick(none, xs[3]))
    let e = all[all.len() - 1]
    return Deep {{ span: Span {{ file: k, at: xs[2], name: e.span.name + \"'\" }}, tags: e.tags, color: Color.Blue, size: Some(k), text: d.text }}
  }}
  let text = match d.text {{ Some(t) => t + d.span.name, None => \"none\" }}
  println(text)
  Deep {{ span: d.span, tags: [text], color: turn(d.color), size: half(k + 1), text: Some(text) }}
}}
fn main() effects {{ Console }} {{
  let mut d = Deep {{ span: Span {{ file: 1, at: 2, name: \"r\" }}, tags: [\"t\", \"u\"], color: Color.Red, size: None, text: None }}
  let mut all = [d]
  for k in 1..<13 {{
    d = step(d, all, k)
    if d.tags.len() < 2 {{ d = Deep {{ span: d.span, tags: d.tags.push(\"z\"), color: d.color, size: d.size, text: d.text }} }}
    all = all.push(d)
    println(d)
  }}
  println(all.len())
}}\n"
    ));
    let f = run.of("step");
    assert!(f.owner_slots < f.owners, "{f:?}");
    assert!(f.immediate_slots < f.immediates, "{f:?}");
    assert!(run.saved > 0);
}

/// Random control flow over scalars that go in and out of Slots.
struct Gen {
    seed: u64,
    src: String,
    depth: usize,
    looped: bool,
    fresh: usize,
    /// Immutable integers in scope: their stores can outlive a block.
    ints: Vec<String>,
}

impl Gen {
    fn below(&mut self, n: usize) -> usize {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        (self.seed >> 8) as usize % n
    }
    fn fixed(&mut self) -> String {
        let n = self.below(self.ints.len());
        self.ints[n].clone()
    }
    fn int(&mut self) -> String {
        match self.below(9) {
            0..=2 => self.fixed(),
            3 => format!("({} + n{})", self.fixed(), self.below(3)),
            4 => format!("(n{} * 3 - {})", self.below(3), self.fixed()),
            5 => format!("r{}.file", self.below(2)),
            6 => format!("pick(o, n{})", self.below(3)),
            7 => format!("rs[{}].at", self.below(2)),
            _ => format!("n{}", self.below(3)),
        }
    }
    fn span(&mut self) -> String {
        let (a, b) = (self.int(), self.int());
        format!("Span {{ file: {a}, at: {b}, name: s }}")
    }
    fn line(&mut self, text: &str) {
        self.src += &"  ".repeat(self.depth + 1);
        self.src += text;
        self.src.push('\n');
    }
    fn block(&mut self, open: &str, close: &str) {
        self.line(open);
        self.depth += 1;
        let scope = self.ints.len();
        for _ in 0..1 + self.below(4) {
            self.statement();
        }
        self.ints.truncate(scope);
        self.depth -= 1;
        self.line(close);
    }
    fn statement(&mut self) {
        let k = self.fresh;
        self.fresh += 1;
        let n = self.below(3);
        match self.below(if self.depth < 3 { 21 } else { 14 }) {
            0 | 1 => {
                let v = self.int();
                self.line(&format!("let k{k} = {v} % 997"));
                self.ints.push(format!("k{k}"));
            }
            2 => {
                let v = self.int();
                self.line(&format!("n{n} = {v} % 1000"));
            }
            3..=5 => {
                let (r, v) = (self.below(2), self.span());
                self.line(&format!("r{r} = {v}"));
            }
            6 => {
                let v = self.int();
                self.line(&format!("println({v})"));
            }
            7 => {
                let v = self.int();
                self.line(&format!("o = half({v})"));
            }
            8 => {
                let r = self.below(2);
                self.line(&format!("if rs.len() < 9 {{ rs = rs.push(r{r}) }}"));
            }
            9 => {
                // Rarely out of range: a trap with scalars in shared Slots.
                let v = self.int();
                let past = usize::from(self.below(4) == 0);
                self.line(&format!("r0 = rs[(({v}) % 9 + 9) % (rs.len() + {past})]"));
            }
            10 => {
                self.line("c = turn(c)");
                self.line(&format!("if c == Color.Red {{ n{n} += 1 }}"));
            }
            11 => {
                let v = self.int();
                self.line(&format!(
                    "let f{k} = fn(q: Int) {{ q * 2 + {} + s.len() }}",
                    self.ints[0]
                ));
                self.line(&format!("n{n} = f{k}({v}) % 1000"));
            }
            12 => {
                let v = self.int();
                self.line(&format!(
                    "s = if s.len() > 9 {{ \"t\" }} else {{ s + digit({v} % 10) }}"
                ));
            }
            13 if self.looped => {
                let word = ["break", "continue"][self.below(2)];
                let m = self.below(5);
                self.line(&format!("if n{n} % 5 == {m} {{ {word} }}"));
            }
            14..=16 => {
                let (a, b) = (self.int(), self.int());
                self.block(&format!("if {a} < {b} {{"), "}");
                if self.below(2) == 0 {
                    self.src.pop();
                    self.block(" else {", "}");
                }
            }
            17 | 18 => {
                let old = std::mem::replace(&mut self.looped, true);
                let times = 1 + self.below(4);
                self.block(&format!("for i{k} in 0..<{times} {{"), "}");
                self.looped = old;
            }
            19 => {
                self.line("match o {");
                self.depth += 1;
                self.ints.push(format!("v{k}"));
                self.block(&format!("Some(v{k}) => {{"), "},");
                self.ints.pop();
                self.block("None => {", "},");
                self.depth -= 1;
                self.line("}");
            }
            _ => {
                let v = self.span();
                self.line(&format!("defer {{ println({v}) }}"));
            }
        }
    }
}

fn random_program(seed: u64) -> String {
    let mut g = Gen {
        seed: seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1,
        src: format!(
            "{SPAN}fn work(k: Int) -> Int effects {{ Console }} {{
  let k0 = k * 17 + 3
  let k1 = k - 2
  let (mut n0, mut n1, mut n2) = (k, 5, k0)
  let mut s = \"s\"
  let mut r0 = Span {{ file: k0, at: k1, name: s }}
  let mut r1 = r0
  let mut rs = [r0, r1]
  let mut o = half(k)
  let mut c = Color.Red\n"
        ),
        depth: 0,
        looped: false,
        fresh: 2,
        ints: vec!["k0".into(), "k1".into()],
    };
    for _ in 0..14 {
        g.statement();
    }
    g.src += "  println(r0)
  println(r1)
  println(rs)
  println(o)
  println(s)
  n0 + n1 + n2 + k0 + k1
}
fn main() effects { Console } { for k in 0..<3 { println(work(k)) } }\n";
    g.src
}

/// Shards keep one test short.
fn random_shard(shard: u64) {
    let (mut traps, mut elided, mut shared) = (0, 0, 0);
    for seed in (1..=16).filter(|s| s % 4 == shard) {
        let run = agree_in(&random_program(seed), &LAYOUTS[..2]);
        traps += usize::from(run.error.is_some());
        elided += run.elided;
        let f = run.of("work");
        shared += f.scalars - f.scalar_slots;
    }
    println!("{traps} of 4 programs trap, {elided} stores carried, {shared} scalars share a Slot");
    assert!(elided > 0 && shared > 50);
}

#[test]
fn random_programs_0() {
    random_shard(0);
}

#[test]
fn random_programs_1() {
    random_shard(1);
}

#[test]
fn random_programs_2() {
    random_shard(2);
}

#[test]
fn random_programs_3() {
    random_shard(3);
}
