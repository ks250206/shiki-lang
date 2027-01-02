//! Issue #1241: loops with inlined leaf calls, close to the depth limit. The
//! last one fills an array, like a decoder (#1262). Only an object publishes a
//! limit, so the CLI runs these. The JIT tests look at the code they get.

/// `main` is the first level, and `down(n, _)` has `n + 1` of them. A loop is
/// one more, `low` the next, and `low` inside `twice` the last.
pub const LEVELS: usize = 5;

pub const LOOPS: [&str; 5] = ["framed", "frameless", "stored", "scanned", "pushed"];

/// Call the loop called `name` below `depth` levels of recursion.
pub fn program(name: &str, depth: usize) -> String {
    format!(
        "{SOURCE}fn down(n: Int) -> Int {{ if n == 0 {{ {name}(3) }} else {{ down(n - 1) }} }}
fn main() effects {{ Console }} {{ println(down({depth})) }}
"
    )
}

const SOURCE: &str = "
fn low(x: Int, k: Int) -> Int { if k == 1 { return x & 1023 } else { return x + k } }
fn twice(x: Int) -> Int { low(x + 1, 1) + low(x + 3, 1) }
fn opaque(n: Int) -> Int { if n <= 0 { 1 } else { opaque(n - 1) } }
fn framed(seed: Int) -> Int {
  let mut x = seed
  for i in 0..<9 {
    x = low(x * 3 + i, 1)
    x = low(x + 5, 1)
    if i > 4 { x = twice(x) }
  }
  x + opaque(0)
}
fn frameless(seed: Int) -> Int {
  let mut x = seed
  let mut i = 0
  while i < 9 {
    for k in 0..<3 { x = low(x * 3 + k, 1) }
    if i > 4 { x = twice(x) }
    i += 1
  }
  x
}
fn stored(seed: Int) -> Int {
  let mut a = [seed, 2, 3, 4]
  let mut x = seed
  for i in 0..<9 {
    x = low(x + a[i & 3], 1)
    a[(i + 1) & 3] = x
    if i > 4 { x = twice(x) }
  }
  x + a[2]
}
fn scanned(seed: Int) -> Int {
  let a = [seed, 1, 2, 30, 4, 50, 6, 99]
  let mut x = seed
  let mut i = 0
  while a[i] < 99 {
    x = low(x + a[i], 1)
    if i > 4 { x = twice(x) }
    i += 1
  }
  x
}
fn pushed(seed: Int) -> Int {
  let mut out = [seed]
  let mut x = seed
  for i in 0..<9 {
    x = low(x + i, 1)
    out = out.push(x)
    if i > 4 { x = twice(x) }
  }
  x + out[9]
}
";
