//! Bulk `Array[F64]` kernels (ADR 0090): elementwise arithmetic, shifted
//! copies, selection by a mask and 3 x 3 stencils on row-major grids.
//! The interpreter, the full runtime, WebAssembly and the direct native subset
//! all compile this file, and the JavaScript runtime mirrors it. Each result
//! element is one fixed sequence of IEEE operations with no fused
//! multiply-add, so every target produces the same bits.
//! The file is self-contained: it is also embedded in standalone native units.

/// Read-only element access for packed words (`f64` bits) and plain floats.
pub trait Floats {
    fn count(&self) -> usize;
    fn at(&self, i: usize) -> f64;
}

impl Floats for [f64] {
    #[inline(always)]
    fn count(&self) -> usize {
        self.len()
    }
    #[inline(always)]
    fn at(&self, i: usize) -> f64 {
        self[i]
    }
}

impl Floats for [u64] {
    #[inline(always)]
    fn count(&self) -> usize {
        self.len()
    }
    #[inline(always)]
    fn at(&self, i: usize) -> f64 {
        f64::from_bits(self[i])
    }
}

fn same<A: Floats + ?Sized, B: Floats + ?Sized>(a: &A, b: &B) -> Result<usize, String> {
    if a.count() != b.count() {
        return Err(format!(
            "array lengths differ: {} and {}",
            a.count(),
            b.count()
        ));
    }
    Ok(a.count())
}

/// `a.add(b)`, `a.sub(b)`, `a.mul(b)` and `a.div(b)`, element by element.
pub fn zip<A: Floats + ?Sized, B: Floats + ?Sized, T>(
    a: &A,
    b: &B,
    op: &str,
    out: impl Fn(f64) -> T,
) -> Result<Vec<T>, String> {
    let n = same(a, b)?;
    let f: fn(f64, f64) -> f64 = match op {
        "add" => |x, y| x + y,
        "sub" => |x, y| x - y,
        "mul" => |x, y| x * y,
        _ => |x, y| x / y,
    };
    Ok((0..n).map(|i| out(f(a.at(i), b.at(i)))).collect())
}

/// `a.scale(k)`: `a[i] * k`.
pub fn scale<A: Floats + ?Sized, T>(a: &A, k: f64, out: impl Fn(f64) -> T) -> Vec<T> {
    (0..a.count()).map(|i| out(a.at(i) * k)).collect()
}

/// `a.add_scaled(k, b)`: `a[i] + k * b[i]`, rounded after the product.
pub fn add_scaled<A: Floats + ?Sized, B: Floats + ?Sized, T>(
    a: &A,
    k: f64,
    b: &B,
    out: impl Fn(f64) -> T,
) -> Result<Vec<T>, String> {
    let n = same(a, b)?;
    Ok((0..n).map(|i| out(a.at(i) + k * b.at(i))).collect())
}

/// `mask.select(a, b)`: `a[i]` where the mask holds, else `b[i]`.
pub fn select<A: Floats + ?Sized, B: Floats + ?Sized, T>(
    mask: &[bool],
    a: &A,
    b: &B,
    out: impl Fn(f64) -> T,
) -> Result<Vec<T>, String> {
    let n = same(a, b)?;
    if mask.len() != n {
        return Err(format!("array lengths differ: {} and {}", mask.len(), n));
    }
    Ok((0..n)
        .map(|i| out(if mask[i] { a.at(i) } else { b.at(i) }))
        .collect())
}

/// The neighbour position `i + d` when it lies in `0..n`.
#[inline(always)]
fn offset(i: usize, d: i64, n: usize) -> Option<usize> {
    let j = (i as i128) + (d as i128);
    (0..n as i128).contains(&j).then_some(j as usize)
}

/// `a.shift(k, fill)`: `a[i + k]`, or `fill` past either end.
pub fn shift<A: Floats + ?Sized, T>(a: &A, k: i64, fill: f64, out: impl Fn(f64) -> T) -> Vec<T> {
    let n = a.count();
    (0..n)
        .map(|i| out(offset(i, k, n).map_or(fill, |j| a.at(j))))
        .collect()
}

/// Rows of a row-major grid with `nx` columns: `len` must be a multiple.
/// The arithmetic is in 64 bits, so 32-bit targets agree.
pub fn rows(nx: i64, len: usize) -> Result<usize, String> {
    let n = len as u64;
    if nx > 0 && n.is_multiple_of(nx as u64) {
        Ok((n / nx as u64) as usize)
    } else {
        Err(format!("invalid grid width {nx} for {len} elements"))
    }
}

/// `a.shift2d(nx, dx, dy, fill)`: the value at column `x + dx`, row
/// `y + dy`, or `fill` outside the grid.
pub fn shift2d<A: Floats + ?Sized, T>(
    a: &A,
    nx: i64,
    dx: i64,
    dy: i64,
    fill: f64,
    out: impl Fn(f64) -> T,
) -> Result<Vec<T>, String> {
    let ny = rows(nx, a.count())?;
    let w = a.count() / ny.max(1);
    let mut result = Vec::with_capacity(a.count());
    for y in 0..ny {
        let row = offset(y, dy, ny);
        for x in 0..w {
            let value = match (row, offset(x, dx, w)) {
                (Some(r), Some(c)) => a.at(r * w + c),
                _ => fill,
            };
            result.push(out(value));
        }
    }
    Ok(result)
}

/// `a.roll2d(nx, dx, dy)`: the periodic shift, wrapping both axes.
pub fn roll2d<A: Floats + ?Sized, T>(
    a: &A,
    nx: i64,
    dx: i64,
    dy: i64,
    out: impl Fn(f64) -> T,
) -> Result<Vec<T>, String> {
    let ny = rows(nx, a.count())?;
    let w = a.count() / ny.max(1);
    let mut result = Vec::with_capacity(a.count());
    if a.count() == 0 {
        return Ok(result);
    }
    let sx = dx.rem_euclid(w as i64) as usize;
    let sy = dy.rem_euclid(ny as i64) as usize;
    for y in 0..ny {
        let r = (y + sy) % ny;
        for x in 0..w {
            result.push(out(a.at(r * w + (x + sx) % w)));
        }
    }
    Ok(result)
}

/// `a.stencil2d(nx, weights, fill)`: at each interior point, the sum of
/// `weights[k] * a[neighbour k]` over the nine neighbours in row-major order
/// (`dy` = -1, 0, 1 outside `dx` = -1, 0, 1). Zero weights are skipped and
/// the sum starts with the first remaining term (0.0 if none). Points on
/// the outer rows and columns are `fill`.
pub fn stencil2d<A: Floats + ?Sized, W: Floats + ?Sized, T>(
    a: &A,
    nx: i64,
    weights: &W,
    fill: f64,
    out: impl Fn(f64) -> T,
) -> Result<Vec<T>, String> {
    let ny = rows(nx, a.count())?;
    if weights.count() != 9 {
        return Err(format!(
            "expected 9 stencil weights, got {}",
            weights.count()
        ));
    }
    let w = a.count() / ny.max(1);
    let terms: Vec<(usize, isize, f64)> = (0..9)
        .filter(|&k| weights.at(k) != 0.0)
        .map(|k| (k, (k / 3) as isize - 1, weights.at(k)))
        .collect();
    let mut result = Vec::with_capacity(a.count());
    for y in 0..ny {
        for x in 0..w {
            if x == 0 || y == 0 || x + 1 == w || y + 1 == ny {
                result.push(out(fill));
                continue;
            }
            let mut sum = None::<f64>;
            for &(k, dy, weight) in &terms {
                let dx = (k % 3) as isize - 1;
                let j = ((y as isize + dy) as usize) * w + (x as isize + dx) as usize;
                let term = weight * a.at(j);
                sum = Some(sum.map_or(term, |s| s + term));
            }
            result.push(out(sum.unwrap_or(0.0)));
        }
    }
    Ok(result)
}

/// Select the observable integer bits. An optimized floating-point select
/// can preserve the hardware NaN sign and payload after a square root.
#[inline(always)]
pub fn canon_nan(x: f64) -> f64 {
    let bits = x.to_bits();
    f64::from_bits(if (bits & i64::MAX as u64) > f64::INFINITY.to_bits() {
        0x7ff8_0000_0000_0000
    } else {
        bits
    })
}

/// The IEEE operation of an elementwise operator `+ - * /` (ADR 0107).
#[inline(always)]
pub fn arithmetic(op: &str) -> fn(f64, f64) -> f64 {
    match op {
        "+" => |x, y| canon_nan(x + y),
        "-" => |x, y| canon_nan(x - y),
        "*" => |x, y| canon_nan(x * y),
        _ => |x, y| canon_nan(x / y),
    }
}

/// The IEEE comparison of an elementwise ordering `< <= > >=`; a NaN
/// operand compares false, as for scalars.
#[inline(always)]
pub fn ordering(op: &str) -> fn(f64, f64) -> bool {
    match op {
        "<" => |x, y| x < y,
        "<=" => |x, y| x <= y,
        ">" => |x, y| x > y,
        _ => |x, y| x >= y,
    }
}

/// `a op b` element by element, for arrays of equal length.
pub fn pairwise<A: Floats + ?Sized, B: Floats + ?Sized, R, T>(
    a: &A,
    b: &B,
    f: fn(f64, f64) -> R,
    out: impl Fn(R) -> T,
) -> Result<Vec<T>, String> {
    let n = same(a, b)?;
    Ok((0..n).map(|i| out(f(a.at(i), b.at(i)))).collect())
}

/// `a op k` (or `k op a` when `left`) for every element of `a`.
pub fn broadcast<A: Floats + ?Sized, R, T>(
    a: &A,
    k: f64,
    left: bool,
    f: fn(f64, f64) -> R,
    out: impl Fn(R) -> T,
) -> Vec<T> {
    (0..a.count())
        .map(|i| out(if left { f(k, a.at(i)) } else { f(a.at(i), k) }))
        .collect()
}

/// `v.dot(w)`: the products summed from the first, left to right.
pub fn dot<A: Floats + ?Sized, B: Floats + ?Sized>(a: &A, b: &B) -> Result<f64, String> {
    let n = same(a, b)?;
    let mut sum = None::<f64>;
    for i in 0..n {
        let term = a.at(i) * b.at(i);
        sum = Some(sum.map_or(term, |s| s + term));
    }
    Ok(sum.unwrap_or(0.0))
}
