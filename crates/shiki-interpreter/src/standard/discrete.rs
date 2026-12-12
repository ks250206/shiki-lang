//! Checked conversion from dynamic arrays to the numerical kernels. These
//! primitives can also be called directly, without the Shiki constructors.
use super::{
    Data,
    evolution::{Stepper, laplacian},
    int, result,
    sparse::{self, Matrix, Method, N, NNZ, Solver, finite},
};
use crate::value::Value as V;
use shiki_syntax::{Dtype, Fallible, Literal as L, Span, TUPLE};

fn index(v: &V) -> Data<usize> {
    v.integer()
        .try_into()
        .map_err(|_| "invalid size or index".into())
}
fn dimension(v: &V) -> Data<usize> {
    let n = index(v)?;
    if !(1..=N).contains(&n) {
        return Err("expected 1..65536 rows or columns".into());
    }
    Ok(n)
}
fn number(v: &V) -> Data<f64> {
    match v {
        V::Lit(L::Float(x)) => finite(*x),
        V::Tracked(_, _) => {
            crate::autodiff::unsupported();
            Err("expected untracked linear algebra input".into())
        }
        _ => unreachable!("checked F64"),
    }
}
fn indices(v: &V, max: usize) -> Data<Vec<usize>> {
    let V::Array(xs, _) = v else {
        unreachable!("checked array")
    };
    if xs.len() > max {
        return Err("linear algebra input limit exceeded".into());
    }
    let mut out = Vec::with_capacity(xs.len());
    match xs {
        crate::array::Buffer::Packed(p) if p.kind == crate::array::Kind::Int => {
            for &w in &p.data {
                out.push(usize::try_from(w as i64).map_err(|_| "invalid size or index")?);
            }
        }
        _ => {
            for x in xs.iter() {
                out.push(index(x)?);
            }
        }
    }
    Ok(out)
}
fn values(v: &V, max: usize) -> Data<Vec<f64>> {
    let V::Array(xs, _) = v else {
        unreachable!("checked array")
    };
    if xs.len() > max {
        return Err("linear algebra input limit exceeded".into());
    }
    let mut out = Vec::with_capacity(xs.len());
    match xs {
        crate::array::Buffer::Packed(p) if p.kind == crate::array::Kind::Float => {
            for &w in &p.data {
                out.push(finite(f64::from_bits(w))?);
            }
        }
        _ => {
            for x in xs.iter() {
                out.push(number(x)?);
            }
        }
    }
    Ok(out)
}
fn float(v: f64) -> V {
    V::Lit(L::Float(v))
}
fn array(xs: impl Iterator<Item = V>) -> Data<V> {
    V::array(xs.collect(), Span::default()).map_err(|d| d.message)
}
fn vector(xs: Vec<f64>) -> Data<V> {
    array(xs.into_iter().map(float))
}
fn tuple(fields: Vec<V>) -> Data<V> {
    V::variant(TUPLE, fields, Span::default()).map_err(|d| d.message)
}
fn fields(a: Matrix) -> Data<Vec<V>> {
    Ok(vec![
        array(a.offsets.into_iter().map(|i| int(i as i64)))?,
        array(a.columns.into_iter().map(|i| int(i as i64)))?,
        vector(a.values)?,
    ])
}
fn matrix(v: &V) -> Data<Matrix> {
    let V::Variant(_, a, _) = v else {
        unreachable!("checked sparse tuple")
    };
    Matrix::checked(
        dimension(&a[0])?,
        dimension(&a[1])?,
        indices(&a[2], N + 1)?,
        indices(&a[3], NNZ)?,
        values(&a[4], NNZ)?,
    )
}

fn dense(args: &[V], least: bool) -> Data<V> {
    let shape = indices(&args[0], 2)?;
    let rhs = indices(&args[2], 2)?;
    let &[m, n] = shape.as_slice() else {
        return Err("expected rank-two coefficient matrix".into());
    };
    let count = rhs.get(1).copied().unwrap_or(1);
    let a = values(&args[1], N)?;
    let b = values(&args[3], N)?;
    if n == 0
        || count == 0
        || m < n
        || (!least && m != n)
        || rhs.first() != Some(&m)
        || m.checked_mul(n) != Some(a.len())
        || m.checked_mul(count) != Some(b.len())
    {
        return Err("invalid matrix or right-hand side shape".into());
    }
    vector(crate::linear::solve(Dtype::F64, m, n, &a, &b)?)
}

fn run(name: &str, args: &[V]) -> Data<V> {
    let vec_at = |i: usize| values(&args[i], N);
    match name {
        "Linear.solve" | "Linear.least_squares" => dense(args, name == "Linear.least_squares"),
        "Linear.tridiagonal" => vector(sparse::thomas(
            &vec_at(0)?,
            &vec_at(1)?,
            &vec_at(2)?,
            vec_at(3)?,
        )?),
        "Linear.banded" => vector(sparse::banded(
            index(&args[0])?,
            index(&args[1])?,
            values(&args[2], NNZ)?,
            vec_at(3)?,
        )?),
        "Linear.csr" | "Linear.coo" => {
            let a = Matrix::assemble(
                dimension(&args[0])?,
                dimension(&args[1])?,
                &indices(&args[2], NNZ)?,
                &indices(&args[3], NNZ)?,
                &values(&args[4], NNZ)?,
                name == "Linear.coo",
            )?;
            tuple(fields(a)?)
        }
        "Linear.spmv" => {
            let a = matrix(&args[0])?;
            let mut y = vec![0.; a.rows()];
            a.mul(&vec_at(1)?, &mut y)?;
            vector(y)
        }
        "Linear.cg" | "Linear.mean_zero_cg" | "Linear.bicgstab" => {
            let a = matrix(&args[0])?;
            let x = vec![0.; a.cols];
            let mut solver = Solver::new(
                a,
                args[4].integer(),
                number(&args[2])?,
                index(&args[3])?,
                match name {
                    "Linear.cg" => Method::Cg,
                    "Linear.mean_zero_cg" => Method::MeanZeroCg,
                    _ => Method::Bicgstab,
                },
            )?;
            let s = solver.solve(&vec_at(1)?, x)?;
            tuple(vec![
                vector(s.x)?,
                int(s.iterations as i64),
                float(s.relative),
            ])
        }
        "Linear.laplacian" => {
            let (a, load) = laplacian(
                &indices(&args[0], 3)?,
                &values(&args[1], 3)?,
                &indices(&args[2], 6)?,
                &values(&args[3], 6)?,
            )?;
            let mut out = fields(a)?;
            out.push(vector(load)?);
            tuple(out)
        }
        "Linear.evolve" => {
            let method = Stepper {
                diffusivity: number(&args[3])?,
                dt: number(&args[4])?,
                steps: index(&args[5])?,
                implicit: args[6].truth(),
                tolerance: number(&args[7])?,
                iterations: index(&args[8])?,
                preconditioner: args[9].integer(),
            };
            vector(method.evolve(matrix(&args[0])?, &vec_at(1)?, vec_at(2)?)?)
        }
        _ => unreachable!("checked linear algebra primitive"),
    }
}
pub fn call(name: &str, args: &[V], span: Span) -> Fallible<V> {
    result(run(name, args), span)
}
