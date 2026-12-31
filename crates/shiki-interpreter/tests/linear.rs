use shiki_interpreter::check;
use shiki_syntax::{Fallible, parse};

fn run(body: &str) -> Fallible<String> {
    let src = format!("fn main() effects {{ Console }} {{\n{body}\n}}");
    let program = parse(&src)?;
    let mut out = vec![];
    check(&program)?.run(&mut out)?;
    Ok(String::from_utf8(out).unwrap())
}

#[test]
fn square_pivot_and_multiple_right_hand_sides_keep_their_original_order() {
    let out = run(r#"
        let a = Tensor[F64, 3, 3]([0.0, 4.0, 1.0, 1.0, 0.0, 2.0, 1.0, 2.0, 0.0])
        let x = Tensor[F64, 3, 2]([1.0, -2.0, 3.0, 4.0, 5.0, -6.0])
        let b = a.matmul(x)
        let answer: Result[Tensor[F64, 3, 2], String] = a.solve(b)
        match answer {
          Ok(y) => {
            println(y.shape())
            for r in (y - x).data() { assert r.abs() < 1.0e-13 }
          },
          Err(msg) => println(msg),
        }
        assert b == a.matmul(x)
        let p = Tensor[F32, 2, 2]([0.0, 2.0, 1.0, 0.0])
        let v = Tensor[F32, 2]([8.0, 3.0])
        assert p.solve(v) == Ok(Tensor[F32, 2]([3.0, 4.0]))
        assert p.solve(v) == p.least_squares(v)
    "#)
    .unwrap();
    assert_eq!(out, "[3, 2]\n");
}

#[test]
fn tall_system_has_an_orthogonal_residual() {
    let out = run(r#"
        let a = Tensor[F64, 4, 2]([1.0, 0.0, 1.0, 1.0, 1.0, 2.0, 1.0, 3.0])
        let b = Tensor[F64, 4, 2]([0.0, 2.0, 1.0, 3.0, 3.0, 7.0, 4.0, -2.0])
        let fit: Result[Tensor[F64, 2, 2], String] = a.least_squares(b)
        match fit {
          Ok(x) => {
            let residual = a.matmul(x) - b
            for v in a.transpose().matmul(residual).data() { assert v.abs() < 1.0e-12 }
            println(x.shape())
          },
          Err(e) => println(e),
        }
        let y: Result[Tensor[F64, 2], String] = a.least_squares(Tensor[F64, 4]([0.0, 1.0, 3.0, 4.0]))
        match y {
          Ok(x) => {
            assert (x.data()[0] + 0.1).abs() < 1.0e-12
            assert (x.data()[1] - 1.4).abs() < 1.0e-12
            println(x.shape())
          },
          Err(e) => println(e),
        }
    "#).unwrap();
    assert_eq!(out, "[2, 2]\n[2]\n");
}

#[test]
fn rank_detection_is_relative_and_uses_the_declared_precision() {
    for scale in ["1.0e200", "1.0e-200", "5.0e-324", "5.0e307"] {
        let src = format!(
            r#"
            let s = {scale}
            let same = Tensor[F64, 2, 2]([s, s, s, s])
            assert same.solve(Tensor[F64, 2]([s, s])).is_err()
            let a = Tensor[F64, 2, 2]([s, s, 0.0, s])
            match a.solve(Tensor[F64, 2]([3.0 * s, s])) {{
              Ok(x) => {{
                assert (x.data()[0] - 2.0).abs() < 1.0e-12
                assert (x.data()[1] - 1.0).abs() < 1.0e-12
                println(true)
              }},
              Err(e) => println(e),
            }}
        "#
        );
        assert_eq!(run(&src).unwrap(), "true\n");
    }
    let out = run(r#"
        let a = [1.0, 1.0, 1.0, 1.00000012]
        println(Tensor[F32,2,2](a).solve(Tensor[F32,2]([1.0, 1.0])).is_err())
        println(Tensor[F64,2,2](a).solve(Tensor[F64,2]([1.0, 1.0])).is_ok())
        let large = Tensor[F64,1,1]([1.7e308])
        println(large.solve(Tensor[F64,1]([1.7e308])) == Ok(Tensor[F64,1]([1.0])))
    "#)
    .unwrap();
    assert_eq!(out, "true\n".repeat(3));
}

#[test]
fn rank_detection_ignores_the_unit_of_a_column() {
    let out = run(r#"
        let ones = Tensor[F64, 2]([1.0, 1.0])
        for (big, small) in [(1.0e10, 1.0e-10), (1.0e200, 1.0e-200), (1.0e308, 1.0e-308), (1.0e308, 1.0e-310), (1.0, 5.0e-324)] {
            let a = Tensor[F64, 2, 2]([big, 0.0, 0.0, small])
            println(a.solve(Tensor[F64, 2]([big, small])) == Ok(ones))
            println(a.lu().is_ok())
            // Dependent columns stay dependent in any unit.
            let same = Tensor[F64, 2, 2]([big, small, big, small])
            println(same.solve(ones).is_err() && same.lu().is_err() && same.inverse().is_err())
            println(Tensor[F64, 2, 2]([big, 0.0, small, 0.0]).solve(ones).is_err())
        }
        println(Tensor[F32,2,2]([1.0, 0.0, 0.0, 1.0e-30]).solve(Tensor[F32,2]([1.0, 1.0e-30])) == Ok(Tensor[F32,2]([1.0, 1.0])))
        // The large columns must not hide that two of them are dependent.
        let c = Tensor[F64, 3, 3]([1.0e20, 1.0e20, 0.0, 0.0, 1.0e10, 1.0, 1.0e20, 1.0e20, 0.0])
        println(c.solve(Tensor[F64, 3]([1.0, 2.0, 3.0])).is_err())
        // Each right-hand side has its own scale.
        let r = Tensor[F64, 2, 2]([1.0, 0.0, 0.0, 1.0])
        let wide = Tensor[F64, 2, 2]([1.0e308, 1.0e-310, -1.0e308, 3.0e-310])
        println(r.solve(wide) == Ok(wide))
    "#)
    .unwrap();
    assert_eq!(out, "true\n".repeat(23));
}

#[test]
fn invalid_data_and_unrepresentable_answers_return_err() {
    let out = run(r#"
        let nan = (-1.0).sqrt()
        let b = Tensor[F64, 2]([1.0, 2.0])
        println(Tensor[F64,2,2]([1.0,2.0,2.0,4.0]).solve(b).is_err())
        println(Tensor[F64,2,2]([0.0,0.0,0.0,0.0]).solve(b).is_err())
        println(Tensor[F64,3,2]([1.0,2.0,2.0,4.0,3.0,6.0]).least_squares(Tensor[F64,3]([0.0,0.0,1.0])).is_err())
        println(Tensor[F64,2,2]([1.0,0.0,0.0,nan]).solve(b).is_err())
        println(Tensor[F64,1,1]([2.0]).solve(Tensor[F64,1]([nan])).is_err())
        println(Tensor[F32,1,1]([1.0e-20]).solve(Tensor[F32,1]([1.0e30])).is_err())
        println(Tensor[F64,1,1]([1.0e-200]).solve(Tensor[F64,1]([1.0e200])).is_err())
    "#).unwrap();
    assert_eq!(out, "true\n".repeat(7));
}

#[test]
fn wrong_rank_shape_and_precision_are_static_errors() {
    for expr in [
        "a.solve(b)",
        "a.least_squares(Tensor[F64,2]([0.0,1.0]))",
        "a.least_squares(Tensor[F32,3]([0.0,1.0,2.0]))",
        "a.least_squares(Tensor[F64,3,1,1]([0.0,1.0,2.0]))",
        "a.transpose().least_squares(Tensor[F64,2]([0.0,1.0]))",
        "b.solve(b)",
        "a.least_squares(1)",
    ] {
        let src = format!(
            "let a = Tensor[F64,3,2]([0.0,0.0,0.0,0.0,0.0,0.0])\nlet b = Tensor[F64,3]([0.0,1.0,2.0])\nlet x = {expr}"
        );
        assert_eq!(run(&src).unwrap_err().code, "SHK-T009", "{expr}");
    }
}

#[test]
fn pivoted_lu_inverse_cholesky_and_symmetric_eigenpairs_reconstruct() {
    for (dtype, tol) in [("F32", "2.0e-5"), ("F64", "1.0e-12")] {
        let src = r#"
            let tol=TOL
            let a=Tensor[DT,3,3]([0.0,4.0,1.0,1.0,0.0,2.0,1.0,2.0,0.0])
            let eye=Tensor[DT,3,3]([1.0,0.0,0.0,0.0,1.0,0.0,0.0,0.0,1.0])
            assert (a.determinant().unwrap_or(0.0)-10.0).abs()<tol
            let inv=a.inverse().unwrap_or(a)
            for x in (a.matmul(inv)-eye).data() { assert x.abs()<tol }
            match a.lu() {
              Ok(t) => {
                for x in (t.0.matmul(a)-t.1.matmul(t.2)).data() {assert x.abs()<tol}
                assert t.0.matmul(t.0.transpose())==eye
                assert t.1.data()[1]==0.0 && t.1.data()[4]==1.0 && t.2.data()[6]==0.0
              },
              Err(e)=>println(e),
            }
            let b=Tensor[DT,3,3]([2.0,1.0,1.0,1.0,2.0,1.0,1.0,1.0,2.0])
            let l=b.cholesky().unwrap_or(b)
            for x in (l.matmul(l.transpose())-b).data(){assert x.abs()<tol}
            assert l.data()[1]==0.0 && l.data()[2]==0.0 && l.data()[5]==0.0
            match b.eigh() {
              Ok(pair)=>{
                let values=pair.0
                let q=pair.1
                for x in (values-Tensor[DT,3]([1.0,1.0,4.0])).data(){assert x.abs()<tol}
                let diag=Tensor[DT,3,3]([1.0,0.0,0.0,0.0,1.0,0.0,0.0,0.0,4.0])
                for x in (b.matmul(q)-q.matmul(diag)).data() {assert x.abs()<tol}
                for x in (q.transpose().matmul(q)-eye).data() {assert x.abs()<tol}
              },
              Err(e)=>println(e),
            }
            let swap=Tensor[DT,2,2]([0.0,1.0,1.0,0.0])
            assert swap.determinant()==Ok(-1.0)
            match swap.eigh(){
              Ok(p)=>{assert p.0.data()==[-1.0,1.0]},
              Err(e)=>println(e),
            }
        "#
        .replace("DT", dtype)
        .replace("TOL", tol);
        assert_eq!(run(&src).unwrap(), "");
    }
}

fn verify_svd(dtype: &str, m: usize, n: usize, a: &[f64]) {
    let k = m.min(n);
    let tol = if dtype == "F32" { 1e-5 } else { 1e-12 };
    let src = format!(
        r#"
       let a=Tensor[{dtype},{m},{n}]({a:?})
       let output:Result[(Tensor[{dtype},{m},{k}],Tensor[{dtype},{k}],Tensor[{dtype},{k},{n}]),String]=a.svd()
       match output {{
         Ok(t)=>{{println(t.0.data());println(t.1.data());println(t.2.data())}},
         Err(e)=>println(e),
       }}"#
    );
    let out = run(&src).unwrap();
    let factors: Vec<Vec<f64>> = out
        .lines()
        .map(|s| serde_json::from_str(s).unwrap_or_else(|_| panic!("{m}x{n}: {s}")))
        .collect();
    let [u, s, vt] = factors.as_slice() else {
        panic!("incomplete factors")
    };
    assert!(s.windows(2).all(|x| x[0] >= x[1]));
    assert!(s.iter().all(|x| *x >= 0.));
    for i in 0..k {
        for j in 0..k {
            let expected = if i == j { 1. } else { 0. };
            let dot_u = (0..m).map(|r| u[r * k + i] * u[r * k + j]).sum::<f64>();
            let dot_v = (0..n).map(|r| vt[i * n + r] * vt[j * n + r]).sum::<f64>();
            assert!(
                (dot_u - expected).abs() < tol,
                "UᵀU at {i},{j} for {m}×{n}: {dot_u}"
            );
            assert!(
                (dot_v - expected).abs() < tol,
                "VVᵀ at {i},{j} for {m}×{n}: {dot_v}"
            );
        }
    }
    let scale = a
        .iter()
        .fold(0_f64, |x, y| x.max(y.abs()))
        .max(f64::MIN_POSITIVE);
    for i in 0..m {
        for j in 0..n {
            let value = (0..k)
                .map(|r| u[i * k + r] * s[r] * vt[r * n + j])
                .sum::<f64>();
            assert!(
                (value - a[i * n + j]).abs() / scale < tol,
                "{m}×{n} ({i},{j}): {value} vs {}",
                a[i * n + j]
            );
        }
    }
}

#[test]
fn thin_svd_includes_orthonormal_vectors_for_rank_deficient_inputs() {
    for dt in ["F32", "F64"] {
        for (m, n) in [
            (1, 1),
            (1, 7),
            (7, 1),
            (5, 3),
            (3, 5),
            (7, 7),
            (17, 13),
            (11, 17),
        ] {
            let a: Vec<_> = (0..m * n)
                .map(|i| ((37 * i + 17 * i * i) % 101) as f64 - 50.)
                .collect();
            verify_svd(dt, m, n, &a);
        }
        verify_svd(dt, 3, 2, &[1., 2., 2., 4., 3., 6.]);
        verify_svd(dt, 2, 3, &[1., 2., 3., 2., 4., 6.]);
        verify_svd(dt, 4, 4, &[0.; 16]);
    }
    for s in [1e-250, 1e250] {
        verify_svd("F64", 2, 2, &[s, s, 0., s]);
    }
}

#[test]
fn decomposition_errors_and_physical_units_follow_solve() {
    run(r#"
        let singular=Tensor[F64,2,2]([1.0,2.0,2.0,4.0])
        assert singular.inverse().is_err() && singular.lu().is_err()
        assert singular.cholesky().is_err()
        assert singular.determinant()==Ok(0.0)
        let scaled=Tensor[F64,2,2]([1.0e200,0.0,0.0,1.0e-200])
        assert (scaled.determinant().unwrap_or(0.0)-1.0).abs()<1.0e-12
        let uneven=Tensor[F64,2,2]([1.0e200,1.0e-200,1.0e200,0.0])
        assert (uneven.determinant().unwrap_or(0.0)+1.0).abs()<1.0e-14
        assert (uneven.transpose().determinant().unwrap_or(0.0)+1.0).abs()<1.0e-14
        let tiny=Tensor[F64,3,3]([1.0e-200,0.0,0.0,0.0,1.0e-123,0.0,0.0,0.0,1.0e308])
        assert (tiny.determinant().unwrap_or(0.0)-1.0e-15).abs()<1.0e-28
        let large32=Tensor[F32,2,2]([1.0e20,0.0,0.0,1.0e20])
        assert (large32.determinant().unwrap_or(0.0)/1.0e40-1.0).abs()<1.0e-6
        let overflow=Tensor[F64,2,2]([1.0e200,0.0,0.0,1.0e200])
        assert overflow.determinant().is_err()
        let small=Tensor[F64,2,2]([2.0e-250,1.0e-250,1.0e-250,2.0e-250])
        assert small.cholesky().is_ok() && small.lu().is_ok() && small.inverse().is_ok()
        assert small.eigh().is_ok()
        let other=Tensor[F64,2,2]([1.0,2.0,3.0,4.0])
        assert other.cholesky().is_err() && other.eigh().is_err()
        assert Tensor[F64,2,2]([1.0,0.0,0.0,-1.0]).cholesky().is_err()
        let bad=Tensor[F64,1,1]([(-1.0).sqrt()])
        assert bad.inverse().is_err() && bad.determinant().is_err()
        assert bad.lu().is_err() && bad.cholesky().is_err()
        assert bad.eigh().is_err() && bad.svd().is_err()
        assert Tensor[F32,1,1]([1.0e-40]).inverse().is_err()
        let big=Tensor[F32,2,2]([3.0e38,3.0e38,3.0e38,3.0e38])
        assert big.eigh().is_err() && big.svd().is_err()
        let r=Quantity[F64,Ohm](4.0)
        let a=Tensor[F64,1,1]([r.value()])
        let inv=a.inverse().unwrap_or(a).data()[0]
        let volts=Quantity[F64,Volt](12.0)
        let current:Quantity[F64,Ampere]=volts*Quantity[F64,One / Ohm](inv)
        assert current.value()==3.0
    "#)
    .unwrap();
    for op in ["inverse", "determinant", "lu", "cholesky", "eigh", "svd"] {
        let src = format!("let x=Tensor[F64,1]([1.0]).{op}()");
        assert_eq!(run(&src).unwrap_err().code, "SHK-T009");
        if op != "svd" {
            let src = format!("let x=Tensor[F64,1,2]([1.0,1.0]).{op}()");
            assert_eq!(run(&src).unwrap_err().code, "SHK-T009");
        }
        let src =
            format!("assert 1.0.grad(fn(x:F64){{let y=Tensor[F64,1,1]([x]).{op}();x}}).is_err()");
        run(&src).unwrap();
    }
}
