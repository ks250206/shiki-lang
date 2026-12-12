
/- Ground binary64 witnesses are checked using integers only. One unit
   is 2^(-1074), the spacing between consecutive subnormal values. -/
namespace Shiki.Binary64

def scale : Int := 2 ^ 1074

def finite (bits : Nat) : Bool :=
  bits < 2 ^ 64 && bits / (2 ^ 52) % 2048 < 2047

def units (bits : Nat) : Int :=
  let exponent := bits / (2 ^ 52) % 2048
  let fraction := bits % (2 ^ 52)
  let n := if exponent == 0 then fraction else (2 ^ 52 + fraction) * 2 ^ (exponent - 1)
  if bits < 2 ^ 63 then Int.ofNat n else -Int.ofNat n

def inRange (n : Int) : Bool := -(2 ^ 63) ≤ n && n < 2 ^ 63

-- r and s are adjacent representable values bracketing x. For nearest
-- modes compare exact distances, including the halfway case.
def rounded (mode : Nat) (x r s : Int) (even : Bool) : Bool :=
  if x == r then true else
    let d := (x - r).natAbs
    let e := (x - s).natAbs
    ((r < x && x < s) || (s < x && x < r)) &&
      match mode with
      | 0 => d < e || (d == e && even)
      | 1 => d < e || (d == e && r.natAbs > s.natAbs)
      | 2 => x < r
      | 3 => x > r
      | 4 => x.natAbs > r.natAbs
      | _ => false

def toFloat (n : Int) (mode bits : Nat) : Bool :=
  let r := units bits
  let x := n * scale
  let next := if r.natAbs < x.natAbs then bits + 1 else bits - 1
  finite bits && inRange n && ((n < 0) == (bits ≥ 2 ^ 63)) &&
    rounded mode x r (units next) (bits % 2 == 0)

def toInt (bits mode : Nat) (n : Int) : Bool :=
  let r := n * scale
  let x := units bits
  let other := if r < x then r + scale else r - scale
  finite bits && inRange n && rounded mode x r other (n % 2 == 0)

def root (bits result : Nat) : Bool :=
  let x := units bits * scale
  let y := units result
  let z := units (if y*y < x then result + 1 else result - 1)
  let mid := (y+z)*(y+z)
  finite bits && finite result &&
    if x == 0 then result == bits else
      x > 0 && y > 0 && (y*y == x ||
        ((y*y < x && x < z*z && 4*x < mid) ||
         (z*z < x && x < y*y && 4*x > mid) ||
         (4*x == mid && result % 2 == 0)))

def remainder (a b r : Nat) : Bool :=
  finite a && finite b && finite r && units b != 0 &&
    Int.tmod (units a) (units b) == units r && a / (2 ^ 63) == r / (2 ^ 63)

end Shiki.Binary64
