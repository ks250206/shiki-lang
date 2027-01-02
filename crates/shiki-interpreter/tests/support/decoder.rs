//! Issue #1262: a loop that decodes characters and pushes them, like one over
//! the `chars` of a string. Both steps call the runtime only on a cold path, so
//! the copy of the loop leaves out the depth check of the other leaf. Only an
//! object runs that copy.
use shiki_interpreter::{
    check, ir,
    ir::{
        core::{Function, Op},
        intrinsic::Intrinsic,
    },
};

/// The seed frontend has no intrinsic for a character, `'a'` stands for it.
pub const SOURCE: &str = "
fn low(n: Int) -> Int { n & 127 }
fn letter(n: Int) -> Char { 'a' }
fn opaque(n: Int) -> Int { if n <= 0 { 1 } else { opaque(n - 1) } }
fn decode(codes: Array[Int], k: Int) -> Int effects { Console } {
  let mut out: Array[Char] = []
  let mut sum = opaque(0)
  for n in codes {
    sum += low(n)
    out = out.push(letter(n * k))
  }
  println(out)
  sum
}
fn down(n: Int, codes: Array[Int], k: Int) -> Int effects { Console } {
  if n == 0 { decode(codes, k) } else { down(n - 1, codes, k) }
}
fn main() effects { Console } {
  let codes = [97, 233, 12354, 127800, 98, 99, 100, 101, 102, 103]
  println(down(2, codes, 1))
  println(down(2, codes, 9))
}
";

pub const OUTPUT: &str = "['a', 'é', 'あ', '🌸', 'b', 'c', 'd', 'e', 'f', 'g']\n928\n";

/// One number of the second call is no character. The innermost function that
/// reports it has no frame in the loop.
pub const CODE: &str = "SHK-R007";
pub const FRAMES: [&str; 6] = ["letter", "decode", "down", "down", "down", "main"];

pub fn core() -> ir::Program<Function> {
    let ast = shiki_syntax::parse(SOURCE).unwrap();
    let checked = check(&ast).unwrap();
    let mut p = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
    let mut found = 0;
    for b in p.functions.iter_mut().flat_map(|f| &mut f.blocks) {
        let n = b.params.first().map(|p| p.id);
        for i in &mut b.instructions {
            if matches!(i.op, Op::Literal(ir::Literal::Char('a'))) {
                i.op = Op::Intrinsic(Intrinsic::CharFrom, vec![n.unwrap()]);
                found += 1;
            }
        }
    }
    assert_eq!(found, 1);
    p
}
