//! Native scalar rows (#852) and known dispatch (#855). Keep the hot loops
//! long enough that a per-element allocation or call exceeds the setup budget.
use super::*;

const KERNELS: &[(&str, &str)] = &[
    (
        "tuple",
        r#"fn main() effects { Console } {
  let n = 64
  let mut ps: Array[(F64, F64, F64, F64)] = []
  for i in 0..<n {
    let t = i.to_f64()
    ps = ps.push((t * 0.001, 1.0 + t * 0.003, t * 0.0001, t * 0.0002))
  }
  for _ in 0..<5 {
    for i in 0..<n {
      let (x, y, vx, vy) = ps[i]
      let dx = vx * 0.9999
      let dy = vy * 0.9999 - 0.00981
      ps[i] = (x + 0.001 * dx, y + 0.001 * dy, dx, dy)
    }
  }
  let mut total = 0.0
  for i in 0..<n {
      let (x, y, vx, vy) = ps[i]
      total = total + x + y + vx + vy
  }
  println((total * 1000.0).to_int())
}
"#,
    ),
    (
        "nested",
        r#"struct Vec2 { x: F64, y: F64 }
struct Particle { pos: Vec2, vel: Vec2 }
fn main() effects { Console } {
  let n = 64
  let mut ps: Array[Particle] = []
  for i in 0..<n {
    let t = i.to_f64()
    ps = ps.push(Particle { pos: Vec2 { x: t * 0.001, y: 1.0 + t * 0.003 }, vel: Vec2 { x: t * 0.0001, y: t * 0.0002 } })
  }
  for _ in 0..<5 {
    for i in 0..<n {
      let p = ps[i]
      let x = p.pos.x
      let y = p.pos.y
      let vx = p.vel.x
      let vy = p.vel.y
      let dx = vx * 0.9999
      let dy = vy * 0.9999 - 0.00981
      ps[i] = Particle { pos: Vec2 { x: x + 0.001 * dx, y: y + 0.001 * dy }, vel: Vec2 { x: dx, y: dy } }
    }
  }
  let mut total = 0.0
  for i in 0..<n {
      let p = ps[i]
      let x = p.pos.x
      let y = p.pos.y
      let vx = p.vel.x
      let vy = p.vel.y
      total = total + x + y + vx + vy
  }
  println((total * 1000.0).to_int())
}
"#,
    ),
    (
        "soa",
        r#"fn main() effects { Console } {
  let n = 64
  let mut xs: Array[F64] = []
  let mut ys: Array[F64] = []
  let mut vxs: Array[F64] = []
  let mut vys: Array[F64] = []
  for i in 0..<n {
    let t = i.to_f64()
    xs = xs.push(t * 0.001)
    ys = ys.push(1.0 + t * 0.003)
    vxs = vxs.push(t * 0.0001)
    vys = vys.push(t * 0.0002)
  }
  for _ in 0..<5 {
    for i in 0..<n {
      let x = xs[i]
      let y = ys[i]
      let vx = vxs[i]
      let vy = vys[i]
      let dx = vx * 0.9999
      let dy = vy * 0.9999 - 0.00981
      xs[i] = x + 0.001 * dx
      ys[i] = y + 0.001 * dy
      vxs[i] = dx
      vys[i] = dy
    }
  }
  let mut total = 0.0
  for i in 0..<n {
      let x = xs[i]
      let y = ys[i]
      let vx = vxs[i]
      let vy = vys[i]
      total = total + x + y + vx + vy
  }
  println((total * 1000.0).to_int())
}
"#,
    ),
    (
        "enum",
        r#"enum Op { Add(Int), Mul(Int), Boost(Int, Int) }
fn main() effects { Console } {
  let n = 128
  let mut ops: Array[Op] = []
  for i in 0..<n {
    let tag = i % 3
    let v = i % 97 + 1
    let op = if tag == 0 { Op.Add(v) } else if tag == 1 { Op.Mul(v) } else { Op.Boost(v, 7) }
    ops = ops.push(op)
  }
  let mut x = 13
  for _ in 0..<4 {
    for i in 0..<n {
      let y = match ops[i] { Op.Add(a) => x + a, Op.Mul(a) => x * a, Op.Boost(a, b) => x + a * b }
      x = y % 1000000007
    }
  }
  println(x)
}
"#,
    ),
    (
        "dyn",
        r#"trait Stepper { fn step(self: Self, x: Int) -> Int }
struct Lcg { a: Int, c: Int, m: Int }
impl Stepper for Lcg {
  fn step(self: Self, x: Int) -> Int { (x * self.a + self.c) % self.m }
}
fn run_dyn(k: dyn Stepper, n: Int) -> Int {
  let mut x = 12345
  let mut acc = 0
  for _ in 0..<n { x = k.step(x); acc += x % 1000 }
  acc
}
fn main() effects { Console } {
  println(run_dyn(Lcg { a: 1103515245, c: 12345, m: 2147483647 }, 512))
}
"#,
    ),
    (
        "eff",
        r#"effect Step(x: Int) -> Int
fn run_eff(n: Int) -> Int effects { Step } {
  let mut x = 12345
  let mut acc = 0
  for _ in 0..<n { x = Step(x); acc += x % 1000 }
  acc
}
fn main() effects { Console } {
  let ans = Step.handle(
    fn() effects { Step } { run_eff(512) },
    fn(x: Int) -> Int { (x * 1103515245 + 12345) % 2147483647 }
  )
  println(ans)
}
"#,
    ),
];

// A key retained by a map or set must survive the next source write
// without keeping the entire source array shared.
const ROW_KEYS: &[(&str, &str)] = &[
    (
        "tuple_map",
        r#"fn main() effects { Console } {
  let mut ts: Array[(Int, Int)] = []
  let mut m: Map[(Int, Int), Int] = Map.new()
  for i in 0..<64 { ts = ts.push((i, i+1)) }
  for i in 0..<64 {
    m = m.insert(ts[i], i)
    ts[i] = (-1, i)
  }
  for i in 0..<64 { assert m.get((i, i+1)) == Some(i) }
  println((m.len(), ts[0], ts[63]))
}
"#,
    ),
    (
        "tuple_set",
        r#"fn main() effects { Console } {
  let mut ts = [(0, 1)]
  let mut seen: Set[(Int, Int)] = Set.new()
  for i in 0..<64 {
    seen = seen.insert(ts[i])
    ts[i] = (-1, i)
    ts = ts.push((i+1, i+2))
  }
  for i in 0..<64 { assert seen.contains((i, i+1)) }
  println((seen.len(), ts[0], ts[64]))
}
"#,
    ),
    (
        "queue",
        r#"fn main() effects { Console } {
  let n = 16
  let mut q = [(0, 0)]
  let mut seen: Set[(Int, Int)] = Set.new()
  let mut at = 0
  while at < q.len() {
    let (x, y) = q[at]
    at += 1
    seen = seen.insert(q[at - 1])
    if x+1 < n { q = q.push((x+1, y)) }
    else if y+1 < n { q = q.push((0, y+1)) }
  }
  assert seen.contains((0, 0))
  assert seen.contains((n-1, n-1))
  println((seen.len(), q.len()))
}
"#,
    ),
    (
        "enum_keys",
        r#"@derive(Eq, Hash, Ord)
enum Key { Empty, One(Int), Pair(Int, Int) }
fn main() effects { Console } {
  let mut xs = [Key.Empty, Key.One(4), Key.Pair(4, 8), Key.One(4)]
  let mut m: Map[Key, Int] = Map.new()
  for i in 0..<xs.len() {
    m = m.insert(xs[i], i)
    xs[i] = Key.One(0)
  }
  println((m.len(), m.get(Key.Empty), m.get(Key.One(4)), m.get(Key.Pair(4, 8))))
}
"#,
    ),
];

const BOUNDARIES: &[(&str, &str)] = &[
    (
        "escape",
        r#"@derive(Eq, Hash, Ord, Display)
enum Op { Nop, Add(Int), Mul(Int), Boost(Int, Int) }
enum Mixed { F(F64), B(Bool, Char), I(Int), Empty }
struct Vec2 { x: Int, y: Int }
struct Pair { a: Vec2, b: Vec2 }
fn project(n: Int) -> Vec2 effects { Console } {
  let mut a: Array[Pair] = []
  for i in 0..<n {
    a = a.push(Pair { a: Vec2 { x: i, y: i+1 }, b: Vec2 { x: i+2, y: i+3 } })
  }
  let saved = a[0]
  a[0] = a[1]
  println(saved)
  a[0].b
}
fn main() effects { Console } {
  let mut ops = [Op.Nop, Op.Boost(2, 3), Op.Add(5), Op.Mul(7)]
  let copy = ops
  let old = ops[1]
  ops[1] = ops[3]
  ops = ops.push(old)
  println(copy)
  println(ops)
  println(old)
  assert old == Op.Boost(2, 3)
  assert old.cmp(Op.Boost(3, 3)) < 0
  let mut map: Map[Op, Int] = Map.new()
  for i in 0..<ops.len() { map = map.insert(ops[i], i) }
  println(map.get(Op.Boost(2, 3)))
  let mut ts = [(2, 3), (4, 5)]
  let first = ts[0]
  ts[0] = ts[1]
  println((first, ts))
  assert first == (2, 3)
  let mixed = [Mixed.F(1.5), Mixed.B(true, 'z'), Mixed.I(42), Mixed.Empty]
  for i in 0..<mixed.len() {
    match mixed[i] { Mixed.F(x) => println(x), Mixed.B(b, c) => println((b, c)), Mixed.I(x) => println(x), Mixed.Empty => println("empty") }
  }
  println(mixed)
  println(project(4))
}
"#,
    ),
    (
        "alias",
        r#"fn update(a: Array[Int], b: Array[Int], n: Int) -> (Array[Int], Array[Int]) {
  let mut xs = a
  let mut ys = b
  for i in 0..<n {
    let x = xs[i]
    let y = ys[i]
    xs[i] = x + y
    ys[i] = y - x
  }
  (xs, ys)
}
fn main() effects { Console } {
  let a = [1,2,3,4]
  let b = a
  println(update(a, b, 4))
  println(a)
  println(update(a, [3,2], 0))
  defer { println("cleanup") }
  println(update(a, [3,2], 4))
}
"#,
    ),
    (
        "poly",
        r#"trait Stepper { fn step(self: Self, x: Int) -> Int }
struct A { n: Int }
struct B { n: Int }
impl Stepper for A { fn step(self: A, x: Int) -> Int { self.n + x } }
impl Stepper for B { fn step(self: B, x: Int) -> Int { self.n * x } }
impl Stepper for Int { fn step(self: Int, x: Int) -> Int { self - x } }
fn choose(xs: Array[dyn Stepper], i: Int) -> Int {
  let k = if i == 0 { xs[0] } else { xs[1] }
  k.step(7)
}
fn main() effects { Console } {
  let a = A { n: 3 }
  let xs: Array[dyn Stepper] = [a, B { n: 5 }, 42]
  let x = 42; println((x.step(7), xs[2].step(7), a.step(7), choose(xs, 0), choose(xs, 1)))
}
"#,
    ),
    (
        "roundtrip",
        r#"@derive(Eq, Hash, Ord, Display)
enum Wide { Zero, F(Int), W(Int, Int, Int, Int, Int) }
struct Holder { w: Wide, t: (Int, Int) }
fn pass(w: Wide, n: Int) -> Wide { if n == 0 { w } else { pass(w, n-1) } }
fn unbox(h: Holder) -> Wide { h.w }
fn pair(h: Holder) -> (Int, Int) { h.t }
fn wrap(w: Wide) -> Result[Wide, String] { Ok(w) }
fn main() effects { Console } {
  let xs = [Wide.Zero, Wide.W(1,2,3,4,5), Wide.F(100)]
  let ts = [(2,3), (4,5)]
  let mut m: Map[(Int,Int), Int] = Map.new()
  m = m.insert(ts[1], 9)
  println(m.get((4,5)))
  println(Json.encode(ts))
  println(Json.encode(ts[0]))
  println(ts[1].cmp(ts[0]))
  for i in 0..<3 {
    let h = Holder { w: xs[i], t: ts[i%2] }
    println((pass(xs[i], 3), unbox(h), pair(h), wrap(xs[i]), Some(xs[i])))
  }
  let mut s = 0
  for i in 0..<3 {
    let a = match xs[i] { Wide.Zero => 1, Wide.F(x) => x, Wide.W(a,b,c,d,e) => a+b+c+d+e }
    s += a
  }
  println(s)
}
"#,
    ),
    (
        "scopes",
        r#"effect Step(x: Int) -> Int
effect Other(x: Int) -> Int
effect Fetch(x: Int) -> Result[Int, String]
fn rec(n: Int) -> Int effects { Step } {
  if n == 0 { Step(1) } else { rec(n - 1) + Step(n) }
}
fn main() effects { Console, State } {
  let offset = [10, 20]
  println(Step.handle(fn() effects { Step } {
    let a = Step(3)
    let b = Step.handle(fn() effects { Step } { Step(4) }, fn(x: Int) { x * 2 })
    a + b + Step(1)
  }, fn(x: Int) { offset[0] + x }))
  println(Step.handle(fn() effects { Step } {
    Other.handle(fn() effects { Other, Step } { Step(Other(2)) }, fn(x: Int) { x * 3 })
  }, fn(x: Int) { x + 1 }))
  println(Step.handle(fn() effects { Step } {
    Step.handle(fn() effects { Step } { Step(4) }, fn(x: Int) effects { Step } { Step(x) + 1 })
  }, fn(x: Int) { x + 2 }))
  let c = Cell.new(0)
  println(Step.handle(fn() effects { Step } { rec(5) }, fn(x: Int) effects { State } { c.set(c.get()+1); x }))
  println(c.get())
  println(Fetch.handle(fn() effects { Fetch } { Fetch(2) }, fn(x: Int) -> Result[Int, String] { if x > 0 { Err("bad") } else { Ok(x) } }))
}
"#,
    ),
    (
        "puretrap",
        r#"effect Step(x: Int) -> Int
fn main() effects { Console } {
  defer { println("done") }
  println(Step.handle(fn() effects { Step } { Step(0) }, fn(x: Int) -> Int { assert false; x }))
}
"#,
    ),
    (
        "handlertrap",
        r#"effect Step(x: Int) -> Int
fn main() effects { Console } {
  defer { println("outer") }
  println(Step.handle(fn() effects { Step, Console } {
    defer { println("body") }
    errdefer { println("error") }
    Step(0)
  }, fn(x: Int) -> Int { assert x > 0; x }))
}
"#,
    ),
];

#[test]
fn compact_rows_and_known_dispatch() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let stage = dir.join("stage1.exe");
    stage1::build(&stage);
    let san = sanitizer(dir);
    for &(name, source) in KERNELS.iter().chain(BOUNDARIES).chain(ROW_KEYS) {
        fs::write(dir.join(format!("{name}.shiki")), source).unwrap();
        let reference = command(Path::new(env!("CARGO_BIN_EXE_shiki")), dir)
            .args(["run", &format!("{name}.shiki"), "--format=json"])
            .args(["--target", "interpreter", "--pipeline", "legacy"])
            .output()
            .unwrap();
        let trap = match name {
            "alias" => Some("R007"),
            "handlertrap" | "puretrap" => Some("R003"),
            _ => None,
        };
        assert_eq!(
            reference.status.success(),
            trap.is_none(),
            "{name}: {reference:?}"
        );
        // Suppress inlining once to require both the direct and vtable entries.
        let modes = if matches!(name, "poly" | "roundtrip") {
            &["", "inline"][..]
        } else {
            &[""][..]
        };
        for disable in modes {
            let stats = build(&stage, dir, name, "app.exe", disable, None);
            if name == "poly" && !disable.is_empty() {
                assert!(
                    stats["frameless"] > 0,
                    "direct method lost its private entry"
                );
            }
            let native = run(dir, "app.exe", true);
            assert_eq!(native.stdout, reference.stdout, "{name}: {native:?}");
            assert_eq!(
                native.status.code(),
                reference.status.code(),
                "{name}: {native:?}"
            );
            if let Some(code) = trap {
                assert!(text(&native.stderr).contains(code), "{name}: {native:?}");
            }
            let counts = fields(&text(&native.stderr), "native_counts");
            assert_eq!(counts["alloc_count"], counts["free_count"], "{name}");
            assert_eq!(
                counts["alloc_count"] + counts["retain_count"],
                counts["release_count"],
                "{name}"
            );
            if ROW_KEYS.iter().any(|&(k, _)| k == name) {
                assert_eq!(counts["cow_count"], 0, "{name}: {counts:?}");
            }
            if KERNELS.iter().any(|&(k, _)| k == name) {
                assert!(
                    counts["alloc_count"] <= 8
                        && counts["retain_count"] == 0
                        && counts["frame_count"] <= 1,
                    "{name}: {counts:?}"
                );
            }
            if let Some(cc) = &san {
                build(&stage, dir, name, "san.exe", disable, Some(cc));
                same(
                    name,
                    &run(dir, "app.exe", false),
                    &run(dir, "san.exe", false),
                );
            }
        }
    }
}
