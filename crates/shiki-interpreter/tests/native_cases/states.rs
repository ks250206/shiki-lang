//! Issue #1245: loops carry records with several arrays as separate fields, and
//! write the scalars of a row in place beside its arrays and strings. Every
//! program runs on the evaluator and on the JIT, with the passes below turned
//! off one after the other. Values, output and diagnostics agree, and no build
//! leaks or releases a reference twice.
use super::cells;
pub(super) use shiki_interpreter::native_codegen::jit::Counts;
use shiki_interpreter::{
    check, ir,
    native_codegen::{NativeOptConfig, NativeOptPass, jit},
};
use shiki_syntax::{Diagnostic, StackFrame};
use std::collections::BTreeMap;

const PASSES: [&str; 8] = [
    "none",
    "inline",
    "dce,inline",
    "bce",
    "reuse",
    "heap-calls,composite-calls",
    "rc-elision",
    "all",
];

type Key = Option<(&'static str, String, String, Option<Vec<String>>)>;

/// The evaluator has no frames for the methods that the prelude implements.
fn key(d: &Option<Diagnostic>) -> Key {
    d.as_ref().map(|d| {
        let own = |f: &&StackFrame| !f.function.starts_with(ir::prelude::MODULE);
        let trace = d.backtrace.as_ref();
        let trace = trace.map(|t| t.frames.iter().filter(own).map(|f| format!("{f:?}")));
        let trace = trace.map(Iterator::collect);
        (d.code, format!("{:?}", d.span), d.message.clone(), trace)
    })
}

/// The evaluator recurses once per nested expression.
fn on_a_deep_stack<T: Send>(run: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|scope| {
        let thread = std::thread::Builder::new().stack_size(64 << 20);
        let thread = thread.spawn_scoped(scope, run).unwrap();
        thread
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    })
}

/// `s.rows[i].k += e` as the updates that the self-hosted frontend makes of it.
/// The seed has neither an assignment to a field nor a base in a literal. Each field name belongs to one struct.
struct Assign<'a> {
    src: &'a str,
    /// The struct of each field.
    owners: BTreeMap<&'a str, &'a str>,
    temps: usize,
}

enum Step<'a> {
    Field(&'a str),
    Index(String),
}

impl<'a> Assign<'a> {
    fn expand(src: &'a str) -> String {
        let mut owners = BTreeMap::new();
        for item in src.split("struct ").skip(1) {
            let (name, fields) = item.split_once(" {").unwrap();
            let fields = fields.split_once('}').unwrap().0;
            let mut depth = 0;
            for field in fields.split(|c: char| {
                depth += i32::from(c == '[') - i32::from(c == ']');
                depth == 0 && c == ','
            }) {
                let field = field.split(':').next().unwrap().trim();
                let old = owners.insert(field, name);
                assert!(old.is_none(), "{field} is ambiguous");
            }
        }
        let mut this = Assign {
            src,
            owners,
            temps: 0,
        };
        let mut out = String::new();
        let mut at = 0;
        let mut start = true;
        while let Some(c) = src[at..].chars().next() {
            if start && let Some((text, end)) = this.statement(at) {
                out += &text;
                at = end;
                continue;
            }
            // The next statement starts behind white space.
            start = c.is_whitespace();
            out.push(c);
            at += c.len_utf8();
        }
        this.spread(out)
    }

    /// `T { f: x, ..base }` with the other fields of `base` written out.
    fn spread(&self, mut text: String) -> String {
        while let Some(at) = [", ..", "{ .."].iter().find_map(|s| text.rfind(s)) {
            let mut open = 0;
            let brace = text[..=at].rfind(|c: char| {
                open += i32::from("([{".contains(c)) - i32::from(")]}".contains(c));
                open == 1
            });
            let brace = brace.unwrap();
            let name = text[..brace]
                .trim_end()
                .rsplit(|c: char| !c.is_alphanumeric());
            let name = name.into_iter().next().unwrap();
            let base = at + 4;
            let end = base + text[base..].find(" }").unwrap();
            let mut depth = 0;
            let parts = text[brace + 1..at].split(|c: char| {
                depth += i32::from("([{".contains(c)) - i32::from(")]}".contains(c));
                depth == 0 && c == ','
            });
            let given: Vec<_> = parts
                .filter_map(|p| Some(p.split_once(": ")?.0.trim()))
                .collect();
            let fields = self.owners.iter().filter(|(_, owner)| **owner == name);
            let mut list: Vec<_> = fields
                .filter(|(field, _)| !given.contains(field))
                .map(|(field, _)| format!("{field}: {}.{field}", &text[base..end]))
                .collect();
            if !given.is_empty() {
                list.insert(0, text[brace + 1..at].trim().into());
            }
            text.replace_range(brace + 2..end, &list.join(", "));
        }
        text
    }

    fn word(&self, at: usize) -> &'a str {
        let tail = &self.src[at..];
        let end = tail.find(|c: char| !c.is_ascii_alphanumeric() && c != '_');
        &tail[..end.unwrap_or(tail.len())]
    }

    /// The end of the text at `at` in front of `stop` or an unmatched bracket.
    fn end(&self, at: usize, stop: char) -> usize {
        let mut open = 0;
        let found = self.src[at..].find(|c: char| {
            let end = open == 0 && (c == stop || ")]}".contains(c));
            open += i32::from("([{".contains(c)) - i32::from(")]}".contains(c));
            end
        });
        at + found.unwrap()
    }

    fn statement(&mut self, start: usize) -> Option<(String, usize)> {
        let root = self.word(start);
        let mut at = start + root.len();
        let mut steps = vec![];
        loop {
            match self.src[at..].chars().next()? {
                '.' => {
                    let field = self.word(at + 1);
                    at += 1 + field.len();
                    steps.push(Step::Field(field));
                }
                '[' => {
                    let end = self.end(at + 1, ']');
                    steps.push(Step::Index(self.src[at + 1..end].into()));
                    at = end + 1;
                }
                _ => break,
            }
        }
        let place = &self.src[start..at];
        let (add, from) = if self.src[at..].starts_with(" = ") {
            (false, at + 3)
        } else if self.src[at..].starts_with(" += ") {
            (true, at + 4)
        } else {
            return None;
        };
        if root.is_empty() || !steps.iter().any(|s| matches!(s, Step::Field(_))) {
            return None;
        }
        let end = self.end(from, '\n');
        let value = self.src[from..end].trim_end();
        let value = if add {
            format!("{place} + ({value})")
        } else {
            value.into()
        };
        let v = self.temp();
        let mut out = format!("let {v} = {value}\n");
        self.write(root, &steps, &v, &mut out);
        Some((out, end))
    }

    fn temp(&mut self) -> String {
        self.temps += 1;
        format!("t{}", self.temps)
    }

    fn write(&mut self, place: &str, steps: &[Step<'_>], v: &str, out: &mut String) {
        let [step, rest @ ..] = steps else {
            *out += &format!("{place} = {v}\n");
            return;
        };
        let mut inner = |read: String, out: &mut String| {
            if rest.is_empty() {
                return v.to_owned();
            }
            let t = self.temp();
            *out += &format!("let mut {t} = {read}\n");
            self.write(&t, rest, v, out);
            t
        };
        let store = match step {
            Step::Field(f) => {
                let t = inner(format!("{place}.{f}"), out);
                format!("{place} = {} {{ {f}: {t}, ..{place} }}\n", self.owners[f])
            }
            Step::Index(i) => {
                let t = inner(format!("{place}[{i}]"), out);
                format!("{place}[{i}] = {t}\n")
            }
        };
        *out += &store;
    }
}

pub(super) struct Run {
    /// The code of the trap that ended the program.
    pub(super) code: Option<&'static str>,
    /// Where in the source that trap is.
    pub(super) at: Option<usize>,
    pub(super) output: String,
    /// With every pass.
    pub(super) counts: Counts,
    /// Without the ownership passes, so every record keeps its box.
    pub(super) boxed: Counts,
}

pub(super) fn agree(src: &str) -> Run {
    let src = Assign::expand(src);
    on_a_deep_stack(|| compare(&src))
}

fn compare(src: &str) -> Run {
    let ast = cells::load(src);
    let checked = check(&ast).unwrap_or_else(|e| panic!("{e:?}\n{src}"));
    let seed = cells::Seed::new(src);
    let mut output = vec![];
    let error = checked.run(&mut output).err();
    let output = String::from_utf8(output).unwrap();
    let generic = NativeOptConfig::default()
        .disable(NativeOptPass::ValueOps)
        .disable(NativeOptPass::SlotSync);
    let mut counts = vec![];
    let all = PASSES.map(|passes| (passes, NativeOptConfig::default()));
    let more = [generic, NativeOptConfig::all()].map(|native| ("none", native));
    for (passes, native) in all.into_iter().chain(more) {
        let opt = ir::opt::OptConfig::from_disable_list(passes).unwrap();
        let mut core = seed.core();
        let verified = ir::opt::verify_aot(&mut core, &opt)
            .unwrap_or_else(|e| panic!("{passes}: {e:?}\n{src}"));
        let jit = jit::compile_verified_with_opt(&verified, native, &opt)
            .unwrap_or_else(|e| panic!("{passes}: {e:?}\n{src}"));
        let (mut seen, mut c) = (vec![], Counts::default());
        let main = jit.function("main").unwrap();
        let actual = jit
            .call_with_output(main, None, &mut c, Some(&mut seen))
            .err();
        assert_eq!(key(&actual), key(&error), "without {passes}: {src}");
        let seen = String::from_utf8(seen).unwrap();
        assert_eq!(seen, output, "without {passes}: {src}");
        assert_eq!(c.alloc_count, c.free_count, "without {passes}: {src}");
        assert_eq!(
            c.alloc_count + c.retain_count,
            c.release_count,
            "without {passes}: {src}"
        );
        counts.push(c);
    }
    let boxed = counts.swap_remove(6);
    Run {
        at: error.as_ref().map(|e| e.span.start),
        code: error.map(|e| e.code),
        output,
        counts: counts.swap_remove(0),
        boxed,
    }
}

/// A program that must end normally.
pub(super) fn completes(src: &str) -> Run {
    let run = agree(src);
    assert_eq!(run.code, None, "{src}");
    run
}

pub(super) fn traps(src: &str, code: &str) -> Run {
    let run = agree(src);
    assert_eq!(run.code, Some(code), "{src}");
    run
}

/// A record with `arrays` arrays and two scalars, across a call in a loop.
fn state(arrays: usize, rounds: usize) -> String {
    let each = |f: &dyn Fn(usize) -> String, by: &str| {
        let all: Vec<_> = (0..arrays).map(f).collect();
        all.join(by)
    };
    let fields = each(&|k| format!("a{k}: Array[Int]"), ", ");
    let writes = each(
        &|k| {
            format!(
                "  t.a{k}[i % 8] = t.a{}[i % 8] + i % {}\n",
                (k + 1) % arrays,
                k + 2
            )
        },
        "",
    );
    let empty = each(&|k| format!("a{k}: [{k}, 1, 2, 3, 4, 5, 6, 7]"), ", ");
    let shown = each(&|k| format!("  println(s.a{k})\n"), "");
    format!(
        "struct State {{ {fields}, n: Int, x: F64 }}
fn step(s: State, i: Int) -> State {{
  let mut t = s
{writes}  t.n += t.a0[i % 8]
  t.x = t.x * 0.5 + i.to_f64()
  t
}}
fn run(rounds: Int) -> State {{
  let mut s = State {{ {empty}, n: 0, x: 0.0 }}
  for i in 0..<rounds {{
    s = step(s, i)
    if i % 3 == 0 {{ s.n += 1 }} else {{ s.a0[1] = s.n % 10 }}
  }}
  s
}}
fn main() effects {{ Console }} {{
  let s = run({rounds})
{shown}  println(s.n)\n  println(s.x)
}}
"
    )
}

#[test]
fn a_loop_allocates_no_record_for_several_arrays() {
    for arrays in [2, 5, 8] {
        let few = completes(&state(arrays, 3)).counts;
        let many = completes(&state(arrays, 300)).counts;
        // The formatted numbers of the output are not part of the loop.
        assert_eq!(few.alloc_count, many.alloc_count, "{arrays} arrays");
        assert!(many.retain_count < 64, "{arrays}: {}", many.retain_count);
        assert_eq!(few.copy_bytes, many.copy_bytes, "{arrays} arrays");
    }
}

#[test]
fn a_network_keeps_its_layers_in_place() {
    let src = |rounds| {
        format!(
            "struct Synapse {{ weight: F64, last: F64, source: Int }}
struct Neuron {{ inputs: Array[Int], name: String, output: F64, error: F64 }}
struct Net {{ neurons: Array[Neuron], synapses: Array[Synapse], first: Array[Int], x: Array[F64] }}
fn build() -> Net {{
  let mut neurons: Array[Neuron] = []
  let mut synapses: Array[Synapse] = []
  for i in 0..<6 {{
    let mut inputs: Array[Int] = []
    if i > 2 {{
      for j in 0..<3 {{
        inputs = inputs.push(synapses.len())
        synapses = synapses.push(Synapse {{ weight: (i + j).to_f64() * 0.1, last: 0.0, source: j }})
      }}
    }}
    neurons = neurons.push(Neuron {{ inputs: inputs, name: \"n\" + i.to_string(), output: 0.0, error: 0.0 }})
  }}
  Net {{ neurons: neurons, synapses: synapses, first: [0, 1, 2], x: [0.5, -0.25, 1.0] }}
}}
fn learn(net: Net, n: Int, rate: F64) -> Net {{
  let mut nn = net
  nn.neurons[n].error = 1.0 - nn.neurons[n].output
  for s in nn.neurons[n].inputs {{
    let old = nn.synapses[s].weight
    nn.synapses[s].weight += rate * nn.neurons[n].error * nn.neurons[nn.synapses[s].source].output
    nn.synapses[s].last = old
  }}
  nn
}}
fn feed(net: Net) -> Net {{
  let mut nn = net
  for n in nn.first {{ nn.neurons[n].output = nn.x[n] }}
  for n in 3..<6 {{
    let mut sum = 0.0
    for s in nn.neurons[n].inputs {{
      sum += nn.synapses[s].weight * nn.neurons[nn.synapses[s].source].output
    }}
    nn.neurons[n].output = sum
  }}
  nn
}}
fn main() effects {{ Console }} {{
  let mut net = build()
  for k in 0..<{rounds} {{
    net = feed(net)
    for n in 3..<6 {{ net = learn(net, n, 0.01) }}
  }}
  println(net)
}}
"
        )
    };
    let [few, many] = [2, 40].map(|n| completes(&src(n)).counts);
    assert_eq!(few.alloc_count, many.alloc_count);
    assert_eq!(few.copy_bytes, many.copy_bytes);
}

const ROW: &str = "struct Row { xs: Array[Int], name: String, k: Int, x: F64 }
fn rows(n: Int) -> Array[Row] {
  let mut out: Array[Row] = []
  for i in 0..<n {
    out = out.push(Row { xs: [i, i + 1], name: \"r\" + i.to_string(), k: i, x: i.to_f64() })
  }
  out
}
fn turn(rows: Array[Row], d: F64) -> Array[Row] {
  let mut rs = rows
  for i in 0..<rs.len() {
    rs[i].x += d
    rs[i].k += 1
  }
  rs
}
fn bend(rows: Array[Row]) -> Array[Row] {
  let mut rs = rows
  for i in 0..<rs.len() {
    if rs[i].x > 4.0 { rs[i].x = 0.0 - rs[i].x } else { rs[i].k += 2 }
  }
  rs
}
";

#[test]
fn unique_rows_change_in_place() {
    let src = |rounds| {
        format!(
            "{ROW}fn main() effects {{ Console }} {{
  let mut rs = rows(9)
  for k in 0..<{rounds} {{ rs = bend(turn(rs, 0.5)) }}
  println(rs)
}}
"
        )
    };
    let [few, many] = [2, 50].map(|n| completes(&src(n)));
    assert_eq!(few.counts.alloc_count, many.counts.alloc_count);
    assert_eq!(few.counts.copy_bytes, many.counts.copy_bytes);
    // Neither the array nor the string of a row is touched.
    assert_eq!(few.counts.retain_count, many.counts.retain_count);
    assert!(many.counts.retain_count < many.boxed.retain_count);
}

#[test]
fn shared_rows_are_copied() {
    // The outer array has another owner, or only one of its rows does.
    for (keep, name) in [
        ("let kept = rs", "r1"),
        ("let kept = [rs[4]]", "r4"),
        ("let kept = (rs[0], rs[8])", "r8"),
        ("let kept = [rs, [rs[3]], rs]", "r3"),
        ("let kept = rs[2].xs", "r2"),
        ("rs[5] = rs[6]\n  let kept = 0", "r6"),
        (
            "rs = [rs[1], rs[1], rs[2], rs[1]]\n  let kept = rs[0]",
            "r1",
        ),
    ] {
        let run = completes(&format!(
            "{ROW}fn main() effects {{ Console }} {{
  let mut rs = rows(9)
  {keep}
  rs = turn(rs, 0.5)
  let between = rs[1]
  rs = bend(rs)
  println(kept)
  println(between)
  println(rs)
}}
"
        ));
        let name = format!("name: \"{name}\"");
        assert!(run.output.contains(&name), "{}", run.output);
    }
}

#[test]
fn a_row_can_take_references_from_elsewhere() {
    completes(&format!(
        "{ROW}fn mix(rows: Array[Row], spare: Array[Int]) -> Array[Row] {{
  let mut rs = rows
  for i in 0..<rs.len() {{
    rs[i] = Row {{ xs: spare, ..rs[i] }}
    rs[i] = Row {{ name: rs[(i + 1) % rs.len()].name, ..rs[i] }}
    let j = (i * 5) % rs.len()
    rs[i] = Row {{ k: i, x: 0.5, xs: rs[j].xs, name: rs[j].name }}
    rs[j].xs[0] = i
    rs[i] = rs[j]
  }}
  rs
}}
fn swap(rows: Array[Row]) -> Array[Row] {{
  let mut rs = rows
  for i in 0..<rs.len() / 2 {{
    let a = rs[i]
    rs[i] = rs[rs.len() - 1 - i]
    rs[rs.len() - 1 - i] = a
  }}
  rs
}}
fn main() effects {{ Console }} {{
  let spare = [7, 8, 9]
  let rs = swap(mix(rows(7), spare))
  println(rs)
  println(swap(swap(rs)) == rs)
  println(spare)
}}
"
    ));
}

/// Each loop is simple enough for a copy of its own. The scalars of the new
/// row go to one element, but its references belong to another one.
#[test]
fn a_row_with_the_references_of_another_is_no_scalar_store() {
    for from in [
        "rs[0]",
        "rs[j]",
        "rs[i - 1]",
        "other[i]",
        "other[0]",
        "other[j]",
    ] {
        for branch in ["", "if rs[i].k % 2 == 0 "] {
            completes(&format!(
                "{ROW}fn spread(rows: Array[Row], other: Array[Row], j: Int) -> Array[Row] {{
  let mut rs = rows
  for i in 1..<rs.len() {{
    {branch}{{ rs[i] = Row {{ xs: {from}.xs, name: {from}.name, k: {from}.k + 10, x: 0.25 }} }}
  }}
  rs
}}
fn main() effects {{ Console }} {{
  let other = turn(rows(8), 2.0)
  let mut rs = spread(rows(8), other, 3)
  println(rs)
  rs = spread(rs, rs, 5)
  rs[2].xs[0] = 77
  println(rs)
  println(other)
}}
"
            ));
        }
    }
}

const PAIR: &str = "struct Pair { a: Array[Int], b: Array[Int], n: Int }
";

#[test]
fn one_array_in_two_fields_has_two_owners() {
    let run = completes(&format!(
        "{PAIR}fn bump(p: Pair, i: Int) -> Pair {{
  let mut q = p
  q.a[i % 3] += 1
  q.b[i % 3] += 10
  q
}}
fn both(xs: Array[Int], rounds: Int) -> Pair {{
  let mut p = Pair {{ a: xs, b: xs, n: 0 }}
  for i in 0..<rounds {{
    p = bump(p, i)
    if i % 4 == 1 {{ p = Pair {{ a: p.b, b: p.a, n: p.n + 1 }} }}
    if i % 4 == 2 {{ p.a = p.b }}
    if i % 4 == 3 {{ p = Pair {{ a: p.a, b: p.a, n: p.n }} }}
    p.a = p.a
    p = p
  }}
  p
}}
fn main() effects {{ Console }} {{
  let xs = [1, 2, 3]
  println(both(xs, 0))
  println(both(xs, 1))
  println(both(xs, 11))
  println(xs)
}}
"
    ));
    assert!(run.output.ends_with("[1, 2, 3]\n"), "{}", run.output);
}

/// The array ends at the record, which needs one more reference to it than
/// there are left.
#[test]
fn a_dying_array_can_fill_two_fields() {
    completes(&format!(
        "{PAIR}struct Nest {{ left: Pair, right: Pair, m: Int }}
fn twin(xs: Array[Int], d: Int) -> Pair {{
  if d == 0 {{ return Pair {{ a: xs, b: xs, n: 0 }} }}
  let mut ys = xs
  ys[d % 2] = d
  let p = twin(ys, d - 1)
  Pair {{ a: p.b, b: p.b, n: p.n + d }}
}}
fn nest(xs: Array[Int], d: Int) -> Nest {{
  if d == 0 {{
    let p = twin(xs, 3)
    return Nest {{ left: p, right: p, m: 1 }}
  }}
  let t = nest(xs, d - 1)
  Nest {{ left: t.right, right: t.right, m: t.m + 1 }}
}}
fn main() effects {{ Console }} {{
  for i in 0..<4 {{
    let mut p = twin([i, i], i)
    p.a[0] = 50
    println(p)
    let mut t = nest([i, i], i)
    t.left.a[1] = 60
    t.right.b[1] = 70
    println((t.left, t.right, t.m))
  }}
}}
"
    ));
}

#[test]
fn early_exits_release_every_array() {
    let source = |stop: &str| {
        format!(
            "{PAIR}fn find(p: Pair, goal: Int) -> Pair {{
  let mut q = p
  for i in 0..<9 {{
    q.a[i % 3] += i
    if q.a[i % 3] > goal {{ {stop} }}
    q.b = q.b.push(q.a[0])
    for j in 0..<q.b.len() {{
      if q.b[j] == 5 {{ continue }}
      if q.b[j] > 20 {{ return Pair {{ n: j, ..q }} }}
      q.b[j] += 1
    }}
    q.n += 1
  }}
  q
}}
fn main() effects {{ Console }} {{
  let p = Pair {{ a: [0, 0, 0], b: [], n: 0 }}
  for goal in 0..<14 {{ println(find(p, goal)) }}
  println(p)
}}
"
        )
    };
    for stop in [
        "return q",
        "return p",
        "return Pair { a: q.b, b: q.b, n: -1 }",
        "break",
    ] {
        completes(&source(stop));
    }
    traps(&source("q.n = 1 / (q.n - q.n)"), "SHK-R002");
    traps(&source("q.b[q.b.len()] = 1"), "SHK-R007");
}

#[test]
fn handlers_see_the_fields_they_name() {
    let source = |seen: &str, last: &str| {
        format!(
            "{PAIR}struct Row {{ xs: Array[Int], name: String, k: Int }}
fn work(p: Pair, d: Int) -> Pair effects {{ Console }} {{
  let mut q = p
  for i in 0..<4 {{
    let before = q
    defer {{ println({seen}) }}
    q.a[i % 2] = 12 / (d - i)
    q.b[i] = q.a[0] + before.a[1]
    q.n += 1
  }}
  q
}}
fn paint(rows: Array[Row], d: Int) -> Array[Row] effects {{ Console }} {{
  let mut rs = rows
  let first = rs[0]
  defer {{ println(first) }}
  for i in 0..<3 {{
    defer {{ println(rs[i].name) }}
    rs[i].k = 6 / (d - i)
    rs[i].k += rs[i].xs[0]
  }}
  rs
}}
fn main() effects {{ Console }} {{
  let p = Pair {{ a: [1, 2], b: [3, 4, 5, 6], n: 0 }}
  let rs = [Row {{ xs: [1], name: \"a\" + \"b\", k: 0 }}, Row {{ xs: [2], name: \"c\", k: 1 }}, Row {{ xs: [3], name: \"d\", k: 2 }}]
  defer {{ println((p, rs)) }}
  println(work(p, 9))
  println(paint(rs, 9))
  {last}
}}
"
        )
    };
    for seen in ["before", "before.b", "(before.a, before.n)", "i"] {
        completes(&source(seen, ""));
        for last in ["println(work(p, 2))", "println(paint(rs, 1))"] {
            traps(&source(seen, last), "SHK-R002");
        }
        let short = "println(work(Pair { b: [1], ..p }, 9))";
        traps(&source(seen, short), "SHK-R007");
        let short = "println(paint([rs[0], Row { xs: [], ..rs[1] }], 9))";
        traps(&source(seen, short), "SHK-R007");
    }
}

#[test]
fn recursive_calls_pass_every_array() {
    let source = |bottom: &str| {
        format!(
            "{PAIR}fn down(p: Pair, d: Int) -> Pair {{
  if d == 0 {{ return {bottom} }}
  let mut q = p
  q.a[d % 3] += d
  let r = down(q, d - 1)
  let mut s = down(Pair {{ a: r.b, b: r.a, n: r.n + 1 }}, d - 1)
  s.b[d % 2] += q.a[0]
  s
}}
fn main() effects {{ Console }} {{
  let p = Pair {{ a: [0, 1, 2], b: [3, 4, 5], n: 0 }}
  println(down(p, 7))
  println(p)
}}
"
        )
    };
    completes(&source("p"));
    completes(&source("Pair { a: p.a, b: p.a, n: p.n }"));
    traps(&source("Pair { n: p.n + 0 / (60 - p.n), ..p }"), "SHK-R002");
    traps(&source("Pair { a: [p.a[p.n % 64 / 20]], ..p }"), "SHK-R007");
}

#[test]
fn a_box_that_ends_in_both_arms_is_reused() {
    // The reads of both arms come first, unless a handler or a later use of
    // the whole record needs them where they are.
    let source = |rounds: usize, head: &str, tail: &str| {
        format!(
            "struct List {{ items: Array[Int], marks: Array[Int], head: Int, size: Int }}
struct Box {{ list: List, log: Array[Int] }}
fn touch(l: List, n: Int) -> List effects {{ Console }} {{
  let mut c = l
  {head}
  if n == c.head {{ return c }}
  if n % 2 == 0 {{ c.items[n] += 1 }} else {{ c.marks[n] += c.items[n] }}
  if c.items[0] > 3 {{ c.size += 1 }}
  {tail}
  c.head = n
  c
}}
fn main() effects {{ Console }} {{
  let mut b = Box {{ list: List {{ items: [0, 0, 0, 0], marks: [1, 1, 1, 1], head: 0, size: 0 }}, log: [0] }}
  for i in 0..<{rounds} {{
    b.list = touch(b.list, i * 3 % 4)
    b.log[0] += b.list.size
  }}
  println(b)
}}
"
        )
    };
    let [few, many] = [8, 80].map(|n| completes(&source(n, "", "")).counts);
    assert_eq!(few.alloc_count, many.alloc_count);
    for (head, tail) in [
        ("defer { println(l.size) }", ""),
        ("defer { println(l) }", "defer { println(c.items) }"),
        ("", "if c.size > 2 { println(l) }"),
        ("", "if c.size > 2 { println(l.items) }"),
    ] {
        completes(&source(9, head, tail));
    }
}

/// Both arms of the inner branch read the record, and so does the code behind
/// the outer one, which can skip them.
#[test]
fn a_read_around_a_branch_stays_behind_it() {
    completes(&format!(
        "{PAIR}fn skirt(p: Pair, d: Int) -> Pair {{
  let mut k = 0
  if d > 1 {{
    if d % 2 == 0 {{ k = p.a[0] }} else {{ k = p.b[1] }}
  }}
  let mut q = Pair {{ a: p.b, b: p.a, n: p.n + k }}
  for i in 0..<4 {{
    q.a[i % 2] += k
    q.n += i
  }}
  q
}}
fn main() effects {{ Console }} {{
  let mut p = Pair {{ a: [1, 2], b: [3, 4], n: 0 }}
  for d in 0..<6 {{
    p = skirt(p, d)
    println(p)
  }}
}}
"
    ));
}

/// Programs over records with arrays in several roles. Most indices and
/// divisors are fine, and some are not.
struct Gen {
    seed: u64,
    fuel: usize,
    depth: usize,
    indent: usize,
    names: usize,
    out: String,
}

impl Gen {
    fn below(&mut self, n: u64) -> u64 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        (self.seed >> 8) % n
    }

    fn pick<'a>(&mut self, all: &[&'a str]) -> &'a str {
        all[self.below(all.len() as u64) as usize]
    }

    fn line(&mut self, text: &str) {
        self.out += &"  ".repeat(self.indent);
        self.out += text;
        self.out.push('\n');
    }

    /// An index into arrays of at least three elements.
    fn index(&mut self) -> String {
        match self.below(45) {
            0 => "(s.n % 5)".into(),
            1 => "(s.b.len() - 1)".into(),
            k => ["0", "1", "2", "(n % 3)", "((n + 1) % 3)"][k as usize % 5].into(),
        }
    }

    fn int(&mut self) -> String {
        let (i, j) = (self.index(), self.index());
        let s = self.pick(&["s", "s", "s", "kept"]);
        match self.below(9) {
            0 => format!("{}", self.below(9)),
            1 => "n".into(),
            2 => format!("{s}.n % 100"),
            3 => format!("{s}.a[{i}] % 50 + 1"),
            4 => format!("{s}.b[{i}] - {s}.a[{j}]"),
            5 => format!("{s}.rows[{i}].k + 1"),
            6 => format!("{s}.rows[{i}].xs[{j}] % 30"),
            7 => format!("{s}.rows[{i}].name.len()"),
            _ if self.below(2) == 0 => format!("60 / ({s}.a[{i}] % 5 - 1)"),
            _ => format!("{s}.b.len()"),
        }
    }

    fn row(&mut self) -> String {
        let (i, e) = (self.index(), self.int());
        let f = self.pick(&["a", "b"]);
        match self.below(5) {
            0 => format!("Row {{ k: {e}, ..s.rows[{i}] }}"),
            1 => format!("Row {{ xs: s.{f}, ..s.rows[{i}] }}"),
            2 => format!("Row {{ name: \"n\" + ({e}).to_string(), ..kept.rows[{i}] }}"),
            3 => format!("kept.rows[{i}]"),
            _ => format!("s.rows[{i}]"),
        }
    }

    fn state(&mut self) -> String {
        let e = self.int();
        let (f, g) = (self.pick(&["a", "b"]), self.pick(&["a", "b"]));
        match self.below(5) {
            0 => format!("S {{ a: s.{f}, b: s.{g}, n: {e}, ..s }}"),
            1 => "S { rows: kept.rows, ..s }".into(),
            2 => format!("S {{ a: kept.{f}, ..s }}"),
            3 => "kept".into(),
            _ => "s".into(),
        }
    }

    fn block(&mut self, size: u64) {
        self.indent += 1;
        for _ in 0..=self.below(size) {
            self.statement();
        }
        self.indent -= 1;
    }

    fn statement(&mut self) {
        if self.fuel == 0 {
            return self.line("s.n += 1");
        }
        self.fuel -= 1;
        let (i, j, e) = (self.index(), self.index(), self.int());
        let f = self.pick(&["a", "b"]);
        let kind = self.below(if self.depth < 3 { 24 } else { 18 });
        match kind {
            0 | 1 => self.line(&format!("s.{f}[{i}] = {e}")),
            2 | 3 => self.line(&format!("s.rows[{i}].k = {e}")),
            4 => self.line(&format!("s.rows[{i}].x += 0.5")),
            5 => self.line(&format!("s.rows[{i}].xs[{j}] = {e}")),
            6 => {
                let row = self.row();
                self.line(&format!("s.rows[{i}] = {row}"));
            }
            7 => self.line(&format!("s.{f} = s.{f}.push({e})")),
            8 => {
                let g = self.pick(&["a", "b", "rows[0].xs", "rows[1].xs"]);
                self.line(&format!("s.{f} = s.{g}"));
            }
            9 => {
                let state = self.state();
                self.line(&format!("s = {state}"));
            }
            10 => self.line("kept = s"),
            11 | 12 => {
                let state = self.state();
                let g = self.pick(&["f0", "f1", "sweep", "sweep"]);
                self.line(&format!("s = {g}({state}, n - 1)"));
            }
            13 => self.line(&format!("s.n += {e}")),
            14 => {
                self.names += 1;
                let r = format!("r{}", self.names);
                self.line(&format!("let {r} = s.rows[{i}]"));
                self.line(&format!("s.rows[{j}].k += {r}.k % 9"));
                self.line(&format!("s.rows[{i}] = Row {{ k: 1, ..{r} }}"));
            }
            15 => {
                let seen = self.pick(&["s0", "s0.b", "s0.rows[0]", "s0.n"]);
                self.line(&format!("defer {{ println({seen}) }}"));
            }
            16 => self.line(&format!("println(s.{f})")),
            17 => self.line(&format!(
                "s.title = s.title + \"{}\"",
                kind + self.fuel as u64
            )),
            18..=20 => {
                self.line(&format!("if {e} > {} {{", self.fuel % 7));
                self.depth += 1;
                self.block(3);
                if self.below(5) == 0 {
                    let state = self.state();
                    self.line(&format!("  return {state}"));
                }
                if self.below(2) == 0 {
                    self.line("} else {");
                    self.block(3);
                }
                self.depth -= 1;
                self.line("}");
            }
            _ => {
                self.names += 1;
                let (v, end) = (format!("i{}", self.names), self.below(4) + 1);
                let to = match self.below(3) {
                    0 => "s.rows.len()".into(),
                    _ => format!("{end}"),
                };
                self.line(&format!("for {v} in 0..<{to} {{"));
                self.depth += 1;
                self.line(&format!("  s.rows[{v} % 3].k += s.a[{v} % 3]"));
                self.block(3);
                if self.below(4) == 0 {
                    let exit = self.pick(&["break", "continue"]);
                    self.line(&format!("  if s.n % 3 == {v} {{ {exit} }}"));
                    self.line(&format!("  s.b[{v} % 3] = {v}"));
                }
                self.depth -= 1;
                self.line("}");
            }
        }
    }
}

fn random(seed: u64) -> String {
    let mut g = Gen {
        seed: seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1,
        fuel: 0,
        depth: 0,
        indent: 0,
        names: 0,
        out: "struct Row { xs: Array[Int], name: String, k: Int, x: F64 }
struct S { a: Array[Int], b: Array[Int], rows: Array[Row], title: String, n: Int }
fn sweep(s: S, n: Int) -> S {
  let mut t = s
  let d = n.to_f64()
  for i in 0..<t.rows.len() { t.rows[i].x += d }
  for i in 0..<t.rows.len() {
    if t.rows[i].k % 2 == 0 { t.rows[i].k += 1 } else { t.rows[i].x = t.rows[i].x - 1.0 }
  }
  t
}
"
        .into(),
    };
    for name in ["f0", "f1"] {
        g.line(&format!(
            "fn {name}(s0: S, n: Int) -> S effects {{ Console }} {{"
        ));
        g.line("  if n <= 0 { return s0 }");
        g.line("  let mut s = s0\n  let mut kept = s0");
        g.fuel = 14;
        g.block(8);
        let state = g.state();
        g.line(&format!("  {state}\n}}"));
    }
    g.out += "fn main() effects { Console } {
  let xs = [1, 2, 3]
  let row = Row { xs: xs, name: \"row\" + \"\", k: 1, x: 0.5 }
  let s = S { a: xs, b: [4, 5, 6], rows: [row, Row { k: 2, xs: [7, 8, 9], ..row }, row], title: \"s\" + \"\", n: 0 }
  defer { println(s) }
  let t = f0(s, 2)
  println(t)
  println(f1(t, 2))
  println(sweep(f1(s, 1), 3))
  println(t)
}
";
    g.out
}

/// `SHIKI_TEST_PROGRAMS` programs for each shard, or a few.
fn random_programs(shard: u64) {
    let count = std::env::var("SHIKI_TEST_PROGRAMS");
    let count = count.map_or(10, |n| n.parse::<u64>().unwrap());
    let (mut trapped, mut saved) = (0, 0);
    for k in 0..count {
        let run = agree(&random(k * 4 + shard + 1));
        trapped += u64::from(run.code.is_some());
        saved += u64::from(run.counts.retain_count < run.boxed.retain_count);
    }
    println!("{trapped} of {count} programs trap, {saved} retain less");
    assert!((1..count).contains(&trapped), "{trapped}");
    assert!(saved > count / 2, "{saved}");
}

#[test]
fn random_programs_0() {
    random_programs(0);
}

#[test]
fn random_programs_1() {
    random_programs(1);
}

#[test]
fn random_programs_2() {
    random_programs(2);
}

#[test]
fn random_programs_3() {
    random_programs(3);
}
