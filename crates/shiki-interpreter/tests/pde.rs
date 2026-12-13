use shiki_interpreter::check;
use shiki_syntax::load;
use std::{f64::consts::PI, io::ErrorKind};

fn run(src: &str) -> String {
    let program = load(src, |_, _| Err(ErrorKind::NotFound.into())).unwrap();
    let mut output = vec![];
    check(&program).unwrap().run(&mut output).unwrap();
    String::from_utf8(output).unwrap()
}

#[test]
fn runtime_shapes_views_and_multiple_rhs() {
    run(r#"
import std.numpy as np
fn main() -> Result[Unit, String] {
  let a = np.transpose(np.array([2.0,3.0,1.0,4.0],[2,2])?)?
  let b = np.slice(np.array([4.0,9.0,2.0,3.0],[2,2])?,0,1,-1,-1)?
  let x = np.solve(a,b)?
  assert x.shape == [2,2]
  let product = np.values(np.matmul(a,x)?)
  for i in 0..<4 { assert (product[i] - np.values(b)[i]).abs() < 1.0e-12 }
  let m = np.array([1.0,0.0,1.0,1.0,1.0,2.0],[3,2])?
  let y = np.array([2.0,3.0,7.0],[3])?
  let ls = np.least_squares(m,y)?
  assert ls.shape == [2]
  assert (np.at(ls,[0])? - 1.5).abs() < 1.0e-12
  assert (np.at(ls,[1])? - 2.5).abs() < 1.0e-12
  let two = np.broadcast_to(np.reshape(y,[3,1])?,[3,2])?
  let both = np.least_squares(m,two)?
  assert both.shape == [2,2] && (np.at(both,[1,1])? - 2.5).abs() < 1.0e-12
  assert np.solve(m,y).is_err() && np.solve(a,y).is_err()
  assert np.solve(np.array([1.0,1.0,2.0,2.0],[2,2])?,b).is_err()
  assert np.least_squares(np.transpose(m)?,b).is_err()
  assert np.least_squares(m,np.array([],[3,0])?).is_err()
  assert Linear.solve([0,0],[],[0],[]).is_err()
  assert Linear.solve([2,2],[1.0],[2],[1.0,2.0]).is_err()
  Ok(())
}
"#);
}

#[test]
fn sparse_and_banded_solvers_match_dense_pivoted_qr() {
    run(r#"
import std.numpy as np
import std.sparse as sp
fn same(x: Array[F64], y: Array[F64]) {
  assert x.len() == y.len()
  for i in 0..<x.len() { assert (x[i] - y[i]).abs() < 1.0e-10 }
}
fn main() -> Result[Unit, String] {
  let b = [1.0,2.0,-1.0]
  let rhs = np.array(b,[3])?
  let a = np.array([4.0,-1.0,0.0,-1.0,5.0,2.0,0.0,2.0,3.0],[3,3])?
  let x = np.values(np.solve(a,rhs)?)
  let m = sp.coo(3,3,[2,1,0,0,1,1,2,0,0,0],[2,1,1,0,0,2,1,0,2,2],[3.0,5.0,-1.0,1.0,-1.0,2.0,2.0,3.0,1.0,-1.0])?
  assert m.offsets == [0,2,5,7] && m.columns == [0,1,0,1,2,1,2]
  assert m == sp.csr(3,3,[0,2,5,7],[1,0,0,1,2,1,2],[-1.0,4.0,-1.0,5.0,2.0,2.0,3.0])?
  same(sp.mul(m,x)?,b)
  for pc in [sp.Identity,sp.Jacobi,sp.IC0] {
    let sol = sp.cg(m,b,1.0e-12,10,pc)?
    assert sol.relative_residual <= 1.0e-12
    same(sol.x,x)
    same(sp.bicgstab(m,b,1.0e-12,10,pc)?.x,x)
  }
  assert sp.cg(m,b,1.0e-12,1,sp.IC0)?.iterations == 1
  assert sp.cg(m,b,1.0e-12,1,sp.Identity).is_err()
  assert sp.cg(m,[0.0,0.0,0.0],1.0e-9,10,sp.Jacobi)?.iterations == 0
  same(sp.tridiagonal([-1.0,2.0],[4.0,5.0,3.0],[-1.0,2.0],b)?,x)
  same(sp.tridiagonal([],[3.0],[],[6.0])?,[2.0])
  let c = np.array([4.0,-1.0,3.0,-1.0,5.0,2.0,0.0,2.0,3.0],[3,3])?
  let y = np.values(np.solve(c,rhs)?)
  let r = sp.csr(3,3,[0,3,6,8],[0,1,2,0,1,2,1,2],[4.0,-1.0,3.0,-1.0,5.0,2.0,2.0,3.0])?
  same(sp.bicgstab(r,b,1.0e-12,10,sp.Jacobi)?.x,y)
  same(sp.banded(1,2,[0.0,4.0,-1.0,3.0,-1.0,5.0,2.0,0.0,2.0,3.0,0.0,0.0],b)?,y)
  assert sp.cg(r,b,1.0e-8,10,sp.Jacobi).is_err()
  assert sp.bicgstab(r,b,1.0e-8,10,sp.IC0).is_err()
  assert sp.cg(m,b,0.0,10,sp.Jacobi).is_err()
  assert sp.cg(m,b,1.0e-6,-1,sp.Jacobi).is_err()
  assert sp.tridiagonal([1.0],[0.0,1.0],[1.0],[1.0,2.0]).is_err()
  assert sp.banded(1,2,[1.0],b).is_err()
  assert sp.csr(2,2,[0,2,1],[0],[1.0]).is_err()
  assert sp.coo(1,1,[-1],[0],[1.0]).is_err()
  assert sp.coo(1,1,[0],[1],[1.0]).is_err()
  assert sp.coo(1,1,[0],[0],[(-1.0).sqrt()]).is_err()
  assert Linear.spmv((1,1,[0,1],[],[]),[1.0]).is_err()
  Ok(())
}
"#);
}

#[test]
fn mixed_and_periodic_faces_preserve_exact_steady_states() {
    run(r#"
import std.pde as p
import std.sparse as sp
fn main() -> Result[Unit, String] {
  let d = p.Dirichlet(0.0)
  let n = p.Neumann(0.0)
  let t = p.Periodic
  let g = p.grid2d(4,2,0.25,0.5)?
  assert p.index2d(g,3,1)? == 7 && p.index2d(g,4,0).is_err()
  let op = p.laplacian2d(g,[d,p.Neumann(1.0),t,t])?
  let line = [0.125,0.375,0.625,0.875,0.125,0.375,0.625,0.875]
  assert p.sample2d(g,fn(x: F64, y: F64) { x })? == line
  assert sp.mul(op.matrix,line)? == op.load
  assert p.explicit_steps(op,line,1.0,0.01,3)? == line
  assert p.crank_nicolson_steps(op,line,1.0,1.0,3,1.0e-10,32,sp.Jacobi)? == line
  let left = p.laplacian1d(4,0.25,[p.Neumann(-1.0),p.Dirichlet(1.0)])?
  assert sp.mul(left.matrix,[0.125,0.375,0.625,0.875])? == left.load
  let cube = p.grid3d(2,1,2,1.0,0.5,0.25)?
  assert p.index3d(cube,1,0,1)? == 3 && p.index3d(cube,0,1,0).is_err()
  assert p.sample3d(cube,fn(x: F64, y: F64, z: F64) { x + y + z })? == [0.875,1.875,1.125,2.125]
  let box = p.laplacian3d(cube,[t,t,t,t,n,n])?
  assert sp.mul(box.matrix,[1.0,1.0,1.0,1.0])? == [0.0,0.0,0.0,0.0]
  assert sp.mul(box.matrix,[1.0,0.0,0.0,0.0])? == [18.0,-2.0,-16.0,0.0]
  let cycle = p.laplacian1d(4,1.0,[t,t])?
  let isolated = p.laplacian1d(1,1.0,[n,n])?
  for pc in [sp.Identity,sp.Jacobi,sp.IC0] {
    let sol = p.poisson(cycle,[2.0,0.0,-2.0,0.0],1.0e-12,8,pc)?
    assert (sol.x[0] - 1.0).abs() < 1.0e-12 && (sol.x[2] + 1.0).abs() < 1.0e-12
    assert sol.x[1].abs() < 1.0e-12 && sol.x[3].abs() < 1.0e-12
    assert p.poisson(isolated,[0.0],1.0e-12,8,pc)?.x == [0.0]
    let ends = p.laplacian1d(3,1.0,[p.Neumann(-1.0),p.Neumann(1.0)])?
    let steady = p.poisson(ends,[0.0,0.0,0.0],1.0e-12,8,pc)?
    assert (steady.x[0]+1.0).abs() < 1.0e-12 && (steady.x[2]-1.0).abs() < 1.0e-12
  }
  assert p.poisson(cycle,[1.0,1.0,1.0,1.0],1.0e-9,8,sp.Jacobi).is_err()
  assert p.grid3d(128,128,128,1.0,1.0,1.0).is_err()
  assert p.grid2d(0,1,1.0,1.0).is_err()
  assert p.laplacian1d(1,1.0,[t,d]).is_err()
  assert p.laplacian2d(g,[d,d]).is_err()
  assert p.explicit_steps(op,line,1.0,1.0,1).is_err()
  assert p.explicit_steps(op,[],1.0,0.01,1).is_err()
  assert p.crank_nicolson_steps(op,line,-1.0,1.0,1,1.0e-10,32,sp.Jacobi).is_err()
  Ok(())
}
"#);
}

fn error(field: &str, exact: impl Fn(usize) -> f64, count: usize) -> f64 {
    let x: Vec<f64> = serde_json::from_str(field).unwrap();
    assert_eq!(x.len(), count);
    x.iter()
        .enumerate()
        .map(|(i, &u)| (u - exact(i)).abs())
        .fold(0., f64::max)
}

fn second_order(errors: &[f64], limit: f64) {
    assert!(*errors.last().unwrap() < limit, "{errors:?}");
    for pair in errors.windows(2) {
        let order = (pair[0] / pair[1]).log2();
        assert!(
            (1.93..2.07).contains(&order),
            "order {order} from {errors:?}"
        );
    }
}

#[test]
fn heat_equation_converges_to_decaying_sine() {
    let out = run(r#"
import std.pde as p
import std.sparse as sp
fn main() -> Result[Unit, String] effects { Console } {
  let d = p.Dirichlet(0.0)
  for n in [16,32,64] {
    let h = 1.0 / n.to_f64()
    let op = p.laplacian1d(n,h,[d,d])?
    let x = (0..<n).map(fn(i: Int) { (3.141592653589793 * h * (i.to_f64() + 0.5)).sin() }).collect()
    println(p.explicit_steps(op,x,1.0,0.2 * h * h,n * n / 4)?)
    println(p.crank_nicolson_steps(op,x,1.0,0.05 * h,n,1.0e-12,32,sp.IC0)?)
  }
  Ok(())
}
"#);
    let mut lines = out.lines();
    let (mut euler, mut cn) = (vec![], vec![]);
    for n in [16, 32, 64] {
        let exact = |i| (-PI * PI * 0.05).exp() * (PI * (i as f64 + 0.5) / n as f64).sin();
        euler.push(error(lines.next().unwrap(), exact, n));
        cn.push(error(lines.next().unwrap(), exact, n));
    }
    println!("heat max error: explicit {euler:?}, Crank–Nicolson {cn:?}");
    second_order(&euler, 2e-5);
    second_order(&cn, 7e-5);
}

#[test]
fn poisson_square_converges_to_sine_product() {
    let out = run(r#"
import std.pde as p
import std.sparse as sp
fn main() -> Result[Unit, String] effects { Console } {
  let d = p.Dirichlet(0.0)
  let pi = 3.141592653589793
  for n in [8,16,32] {
    let h = 1.0 / n.to_f64()
    let grid = p.grid2d(n,n,h,h)?
    let op = p.laplacian2d(grid,[d,d,d,d])?
    let wave = (0..<n).map(fn(i: Int) { (pi * h * (i.to_f64() + 0.5)).sin() }).collect()
    let f = (0..<(n*n)).map(fn(i: Int) { 2.0 * pi * pi * wave[i%n] * wave[i/n] }).collect()
    let sol = p.poisson(op,f,1.0e-11,n*n,sp.IC0)?
    assert sol.relative_residual < 1.0e-11
    println(sol.x)
  }
  Ok(())
}
"#);
    let mut lines = out.lines();
    let mut errors = vec![];
    for n in [8, 16, 32] {
        let wave = |i| (PI * (i as f64 + 0.5) / n as f64).sin();
        errors.push(error(
            lines.next().unwrap(),
            |i| wave(i % n) * wave(i / n),
            n * n,
        ));
    }
    println!("Poisson max error: {errors:?}");
    second_order(&errors, 9e-4);
}

#[test]
fn example_reports_midpoint_errors() {
    let out = run(include_str!("../../../examples/pde/main.shiki"));
    let errors: Vec<f64> = out.lines().map(|s| s.parse().unwrap()).collect();
    assert_eq!(errors.len(), 2);
    assert!(errors[0] < 3e-4 && errors[1] < 9e-4);
}

#[test]
fn matrix_free_stencils_match_assembled_operators() {
    run(r#"
import std.pde as p
import std.sparse as sp
fn main() -> Result[Unit, String] {
  let d = p.Dirichlet(0.5)
  let q = p.Neumann(-1.0)
  let t = p.Periodic
  let g = p.grid2d(5,4,0.2,0.25)?
  let u = g.sample(fn(x: F64, y: F64) { (3.0 * x).sin() + x * y * y })?
  for faces in [[d,q,t,t],[q,d,d,q],[t,t,d,d],[t,t,t,t]] {
    let op = g.laplacian(faces)?
    let ku = sp.mul(op.matrix,u)?
    let lap = g.laplace(u,faces)?
    assert lap == p.laplace2d(g,u,faces)?
    for i in 0..<u.len() { assert (lap[i] + ku[i] - op.load[i]).abs() < 1.0e-9 }
  }
  let line = [1.0,2.0,4.0]
  let one = p.laplacian1d(3,0.5,[d,q])?
  let ku = sp.mul(one.matrix,line)?
  let lap = p.laplace1d(line,0.5,[d,q])?
  for i in 0..<3 { assert (lap[i] + ku[i] - one.load[i]).abs() < 1.0e-12 }
  // Ghost cells: Dirichlet mirrors through the face, Neumann adds h * q.
  let small = p.grid2d(2,2,0.5,0.25)?
  let v = [1.0,2.0,3.0,4.0]
  assert p.neighbor2d(small,v,-1,0,[d,q,t,t])? == [-0.0,1.0,-2.0,3.0]
  assert p.neighbor2d(small,v,1,0,[d,q,t,t])? == [2.0,1.5,4.0,3.5]
  assert p.neighbor2d(small,v,0,1,[d,q,t,t])? == [3.0,4.0,1.0,2.0]
  assert p.neighbor2d(small,v,0,-1,[d,d,q,q])? == [0.75,1.75,1.0,2.0]
  assert p.neighbor2d(small,v,1,1,[d,d,d,d]).is_err()
  assert p.neighbor2d(small,v,0,0,[d,d,d,d]).is_err()
  assert p.laplace2d(small,[1.0],[d,d,d,d]).is_err()
  assert p.laplace2d(small,v,[t,d,d,d]).is_err()
  assert p.laplace2d(small,v,[d,d,d]).is_err()
  assert p.laplace2d(small,[1.0,0.0 / 0.0,1.0,1.0],[d,d,d,d]).is_err()
  assert p.laplace1d(v,0.5,[d]).is_err()
  // Grids hold up to 1,048,576 cells; assembled operators up to 262,144.
  assert p.grid2d(1024,1024,1.0,1.0).is_ok() && p.grid2d(1025,1024,1.0,1.0).is_err()
  assert p.grid3d(100,100,100,1.0,1.0,1.0).is_ok()
  assert p.grid2d(512,512,1.0,1.0)?.laplacian([d,d,d,d]).is_ok()
  assert p.grid2d(513,512,1.0,1.0)?.laplacian([d,d,d,d]).is_err()
  Ok(())
}
"#);
}

#[test]
fn upwind_advection_is_first_order_and_steppers_reach_their_order() {
    let out = run(r#"
import std.pde as p
fn main() -> Result[Unit, String] effects { Console } {
  let pi = 3.141592653589793
  let t = p.Periodic
  // One revolution of a periodic sine at Courant number 0.5.
  for n in [50,100,200] {
    let h = 1.0 / n.to_f64()
    let g = p.grid2d(n,1,h,h)?
    let wave = (0..<n).map(fn(i: Int) { (2.0 * pi * (i.to_f64() + 0.5) * h).sin() }).collect()
    let c = (0..<n).map(fn(i: Int) { 1.0 }).collect()
    let dt = p.upwind_dt(g,c,wave.scale(0.0),0.5)?
    let rhs = fn(v: Array[F64]) { p.advect_upwind1d(v,c,h,[t,t]) }
    let u = p.ssprk3_steps(wave,dt,2 * n,rhs)?
    println(u.sub(wave))
    // The same flow in two dimensions, moving along x only.
    let plane = p.grid2d(n,2,h,h)?
    let u2 = wave.concat(wave)
    let vx = c.concat(c)
    let vy = vx.scale(0.0)
    let w = p.ssprk3_steps(u2,dt,2 * n,fn(v: Array[F64]) { plane.advect_upwind(v,vx,vy,[t,t,t,t]) })?
    assert w == u.concat(u)
  }
  // The logistic equation u' = u (1 - u) up to t = 1.
  for steps in [10,20,40] {
    let dt = 1.0 / steps.to_f64()
    let u0 = [0.1,0.5,0.9]
    let rhs = fn(v: Array[F64]) { Ok(v.sub(v.mul(v))) }
    println(p.euler_steps(u0,dt,steps,rhs)?)
    println(p.ssprk2_steps(u0,dt,steps,rhs)?)
    println(p.ssprk3_steps(u0,dt,steps,rhs)?)
  }
  let rhs = fn(v: Array[F64]) { Ok(v) }
  assert p.euler_steps([1.0],0.0,1,rhs).is_err()
  assert p.euler_steps([1.0],0.1,-1,rhs).is_err()
  assert p.euler_steps([],0.1,1,rhs).is_err()
  assert p.euler_steps([1.0],0.1,1,fn(v: Array[F64]) { Ok([1.0,2.0]) }).is_err()
  assert p.ssprk3_steps([1.0],0.1,1,fn(v: Array[F64]) { Err("stop") }) == Err("stop")
  assert p.ssprk2_steps([1.0e300],1.0e10,3,rhs).is_err()
  assert p.euler_steps([1.0],0.1,0,rhs)? == [1.0]
  let g = p.grid2d(2,1,1.0,1.0)?
  assert p.upwind_dt(g,[0.0,0.0],[0.0,0.0],0.5).is_err()
  assert p.upwind_dt(g,[1.0,-2.0],[0.0,0.0],1.5).is_err()
  assert p.upwind_dt(g,[1.0,-2.0],[0.5,0.0],0.5)? == 0.25
  Ok(())
}
"#);
    let mut lines = out.lines();
    let mut errors = vec![];
    for n in [50, 100, 200] {
        errors.push(error(lines.next().unwrap(), |_| 0.0, n));
    }
    println!("upwind max error: {errors:?}");
    for pair in errors.windows(2) {
        let order = (pair[0] / pair[1]).log2();
        assert!((0.8..1.2).contains(&order), "order {order} from {errors:?}");
    }
    let exact = |i: usize| {
        let u0 = [0.1, 0.5, 0.9][i];
        1.0 / (1.0 + (1.0 / u0 - 1.0) * (-1.0f64).exp())
    };
    let mut by_method = [vec![], vec![], vec![]];
    for _ in 0..3 {
        for method in &mut by_method {
            method.push(error(lines.next().unwrap(), exact, 3));
        }
    }
    println!("logistic max error (Euler, SSP-RK2, SSP-RK3): {by_method:?}");
    for (expected, errors) in [1.0, 2.0, 3.0].iter().zip(&by_method) {
        for pair in errors.windows(2) {
            let order = (pair[0] / pair[1]).log2();
            assert!(
                (order - expected).abs() < 0.15,
                "order {order} from {errors:?}"
            );
        }
    }
}

#[test]
fn stencil_and_advection_inputs_are_validated() {
    // Each case used to succeed with a wrong answer or trap (issue #137).
    run(r#"
import std.pde as p
fn main() -> Result[Unit, String] {
  let d = p.Dirichlet(0.5)
  let nan = 0.0 / 0.0
  let inf = 1.0 / 0.0
  let small = p.grid2d(2,2,0.5,0.25)?
  let v = [1.0,2.0,3.0,4.0]
  // Offsets are compared without arithmetic, so extremes are errors.
  let unit = Err("expected a unit offset along one axis")
  assert p.neighbor2d(small,v,Int.MIN,0,[d,d,d,d]) == unit
  assert p.neighbor2d(small,v,Int.MAX,Int.MIN,[d,d,d,d]) == unit
  assert p.neighbor2d(small,v,0,Int.MIN,[d,d,d,d]) == unit
  assert p.neighbor2d(small,v,-1,1,[d,d,d,d]) == unit
  assert p.neighbor2d(small,v,0,-1,[d,d,d,d]).is_ok()
  // Non-finite fields and boundary values are rejected even where the
  // result does not read them.
  assert p.neighbor2d(small,[inf,2.0,3.0,4.0],1,0,[d,d,d,d]) == Err("non-finite field value")
  let bad = Err("non-finite boundary value")
  assert p.neighbor2d(small,v,0,1,[p.Dirichlet(nan),d,d,d]) == bad
  assert p.laplace2d(small,v,[d,d,p.Neumann(inf),d]) == bad
  let ones = [1.0,1.0,1.0,1.0]
  assert p.advect_upwind2d(small,v,ones,ones,[d,p.Dirichlet(nan),d,d]) == bad
  assert p.laplace1d([1.0,2.0],0.5,[d,p.Neumann(nan)]) == bad
  // Laplacian weights 1 / h^2 must be finite and nonzero, as for laplacian*.
  let spacing = Err("invalid cell spacing")
  assert p.laplace1d([1.0,2.0,3.0],1.0e200,[d,d]) == spacing
  let assembled = match p.laplacian1d(3,1.0e200,[d,d]) { Ok(_) => "ok", Err(e) => e }
  assert assembled == "invalid cell spacing"
  let wide = p.grid2d(2,2,1.0,1.0e200)?
  assert p.laplace2d(wide,v,[d,d,d,d]) == spacing
  assert wide.laplacian([d,d,d,d]).is_err()
  let fine = p.grid2d(2,2,1.0e-200,1.0)?
  assert p.laplace2d(fine,v,[d,d,d,d]) == spacing
  assert fine.laplacian([d,d,d,d]).is_err()
  // upwind_dt checks the grid and never returns a zero step.
  let flat = p.Grid2D { nx: 2, ny: 1, hx: 0.0, hy: 1.0 }
  assert p.upwind_dt(flat,[1.0,1.0],[0.0,0.0],0.5) == Err("invalid two-dimensional grid")
  let tiny = p.grid2d(2,1,1.0e-10,1.0)?
  assert p.upwind_dt(tiny,[1.0e300,0.0],[0.0,0.0],0.5) == Err("non-finite time step")
  assert p.upwind_dt(tiny,[1.0,0.0],[0.0,0.0],0.5)? == 0.5e-10
  Ok(())
}
"#);
}
