//! Trajectories, dense output, event detection and symplectic integrators in
//! `std.numeric`. The drag reference values come from an independent
//! fixed-step RK4 integration (h = 2e-5, Python floats) with the crossing
//! located by bisection; the two step sizes 2e-5 and 4e-5 agree to 1e-11.
use shiki_interpreter::check;
use shiki_syntax::load;
use std::io::ErrorKind;

fn output(src: &str) -> String {
    let program = load(src, |_, _| Err(ErrorKind::NotFound.into())).unwrap();
    let mut out = vec![];
    check(&program).unwrap().run(&mut out).unwrap();
    String::from_utf8(out).unwrap()
}

fn verify(src: &str) {
    assert_eq!(output(src), "");
}

const PROJECTILE: &str = r#"
import std.numeric as num

// State [x, y, vx, vy] with quadratic air drag k |v| v.
fn drag(k: F64) -> fn(F64, Array[F64]) -> Array[F64] {
  fn(t: F64, s: Array[F64]) {
    let speed = (s[2] * s[2] + s[3] * s[3]).sqrt()
    [s[2], s[3], -k * speed * s[2], -9.81 - k * speed * s[3]]
  }
}

fn launch(speed: F64, degrees: F64) -> Array[F64] {
  let angle = degrees * 3.141592653589793 / 180.0
  [0.0, 0.0, speed * angle.cos(), speed * angle.sin()]
}

fn ground(terminal: Bool) -> num.OdeEventSpec {
  num.OdeEventSpec { eval: fn(t: F64, s: Array[F64]) { s[1] }, direction: num.Falling, terminal: terminal }
}

fn apex() -> num.OdeEventSpec {
  num.OdeEventSpec { eval: fn(t: F64, s: Array[F64]) { s[3] }, direction: num.Any, terminal: false }
}

fn tight() -> num.OdeOptions { num.OdeOptions { atol: 1.0e-12, rtol: 1.0e-12 } }
"#;

#[test]
fn projectile_with_drag_stops_at_the_ground() {
    verify(&format!(
        r#"{PROJECTILE}
fn run() -> Result[Unit, String] {{
  let sol = num.rk45_solve(drag(0.02), 0.0, 100.0, launch(30.0, 45.0), [ground(true), apex()], tight())?
  assert sol.terminated
  // Launching from y = 0 is not itself an event.
  assert sol.events.len() == 2
  let top = sol.events[0]
  let hit = sol.events[1]
  assert top.index == 1 && hit.index == 0
  assert (top.t - 1.5384975328870276).abs() < 1.0e-9
  assert (top.y[1] - 14.07887987196804).abs() < 1.0e-9
  assert (hit.t - 3.365159786150094).abs() < 1.0e-9
  assert (hit.y[0] - 41.55348703650089).abs() < 1.0e-8
  assert hit.y[1].abs() < 1.0e-9
  // The trajectory ends exactly at the event.
  let last = sol.t.len() - 1
  assert sol.t[last] == hit.t && sol.y[last] == hit.y
  assert sol.steps == last && sol.t.len() == sol.y.len()
  for i in 1..<sol.t.len() {{ assert sol.t[i] > sol.t[i - 1] && sol.y[i][1] >= -1.0e-9 }}
  assert sol.event_times(0) == [hit.t] && sol.event_times(1) == [top.t] && sol.event_times(2) == []

  // Without a terminal event the projectile falls through the ground and
  // the root is still recorded; the integration reaches the final time.
  let through = num.rk45_solve(drag(0.02), 0.0, 5.0, launch(30.0, 45.0), [ground(false)], tight())?
  assert !through.terminated && through.t[through.t.len() - 1] == 5.0
  assert through.events.len() == 1 && (through.events[0].t - hit.t).abs() < 1.0e-9
  assert through.y[through.y.len() - 1][1] < -10.0

  // Linear drag has the closed form y(t) = ((vy + g/k)/k)(1 - e^(-kt)) - g t / k.
  let linear = fn(t: F64, s: Array[F64]) {{ [s[2], s[3], -0.2 * s[2], -9.81 - 0.2 * s[3]] }}
  let land = num.rk45_path(linear, [0.0, 1.0, 2.0, 3.0, 4.0, 5.0], launch(30.0, 45.0), [ground(true)], tight())?
  assert land.terminated && land.t.len() == 5
  assert land.t[3] == 3.0 && (land.t[4] - 3.8384469384697284).abs() < 1.0e-10
  assert (land.y[4][0] - 56.84245986297101).abs() < 1.0e-9

  // Without drag the landing time 2 vy / g is reproduced to rounding error.
  let free = fn(t: F64, s: Array[F64]) {{ [s[2], s[3], 0.0, -9.81] }}
  let vacuum = num.rk45_solve(free, 0.0, 10.0, [0.0, 0.0, 12.0, 20.0], [ground(true)], tight())?
  assert (vacuum.events[0].t - 40.0 / 9.81).abs() < 1.0e-12
  assert (vacuum.events[0].y[0] - 480.0 / 9.81).abs() < 1.0e-11
  Ok(())
}}
fn main() {{ assert run().is_ok() }}
"#
    ));
}

#[test]
fn dense_output_matches_analytic_solutions() {
    verify(
        r#"
import std.numeric as num
fn run() -> Result[Unit, String] {
  let opts = num.OdeOptions { atol: 1.0e-11, rtol: 1.0e-11 }
  let decay = fn(t: F64, y: Array[F64]) { [-y[0]] }
  let times = [0.0, 0.013, 0.1, 0.77, 1.0, 1.4142135623730951, 2.5, 3.0, 4.999, 5.0]
  let path = num.rk45_path(decay, times, [1.0], [], opts)?
  assert path.t == times && path.y.len() == times.len() && !path.terminated
  for i in 0..<times.len() {
    assert (path.y[i][0] - (-times[i]).exp()).abs() < 1.0e-10
  }
  // Output times do not change the steps: the same integration as one span.
  let whole = num.rk45_solve(decay, 0.0, 5.0, [1.0], [], opts)?
  assert whole.steps == path.steps && whole.t.len() == whole.steps + 1
  assert whole.y[whole.steps] == path.y[times.len() - 1]
  // A dense grid needs no more steps than a sparse one.
  let grid = (0..<2001).map(fn(i: Int) { 0.0025 * i.to_f64() }).collect()
  let fine = num.rk45_path(decay, grid, [1.0], [], opts)?
  assert fine.steps == path.steps && fine.y.len() == 2001
  for i in 0..<2001 { assert (fine.y[i][0] - (-grid[i]).exp()).abs() < 1.0e-10 }

  // Harmonic oscillator x = cos t, v = -sin t, forward and backward in time.
  let osc = fn(t: F64, s: Array[F64]) { [s[1], -s[0]] }
  let ts = (0..<64).map(fn(i: Int) { 0.31 * i.to_f64() }).collect()
  let wave = num.rk45_path(osc, ts, [1.0, 0.0], [], opts)?
  for i in 0..<ts.len() {
    assert (wave.y[i][0] - ts[i].cos()).abs() < 1.0e-9
    assert (wave.y[i][1] + ts[i].sin()).abs() < 1.0e-9
  }
  let back_times = [10.0, 7.5, 3.3, 0.0]
  let start = [10.0.cos(), -10.0.sin()]
  let back = num.rk45_path(osc, back_times, start, [], opts)?
  for i in 0..<4 { assert (back.y[i][0] - back_times[i].cos()).abs() < 1.0e-9 }
  let reverse = num.rk45_solve(osc, 10.0, 0.0, start, [], opts)?
  for i in 1..<reverse.t.len() { assert reverse.t[i] < reverse.t[i - 1] }
  assert reverse.t[reverse.t.len() - 1] == 0.0
  assert (reverse.y[reverse.y.len() - 1][0] - 1.0).abs() < 1.0e-9

  // The adaptive steps are recorded with their states.
  let steps = num.rk45_solve(osc, 0.0, 6.0, [1.0, 0.0], [], num.default_ode_options())?
  for i in 0..<steps.t.len() { assert (steps.y[i][0] - steps.t[i].cos()).abs() < 1.0e-5 }
  let (t, x) = steps.series(0)?
  assert t == steps.t && x.len() == t.len() && steps.component(1)?.len() == t.len()
  assert steps.component(2).is_err() && steps.component(-1).is_err()
  let single = num.rk45_solve(osc, 1.0, 1.0, [1.0, 0.0], [], opts)?
  assert single.t == [1.0] && single.y == [[1.0, 0.0]] && single.steps == 0
  Ok(())
}
fn main() { assert run().is_ok() }
"#,
    );
}

#[test]
fn event_directions_and_terminal_events() {
    verify(
        r#"
import std.numeric as num
fn crossings(direction: num.EventDirection) -> Result[Array[F64], String] {
  let osc = fn(t: F64, s: Array[F64]) { [s[1], -s[0]] }
  let spec = num.OdeEventSpec { eval: fn(t: F64, s: Array[F64]) { s[0] }, direction: direction, terminal: false }
  let opts = num.OdeOptions { atol: 1.0e-12, rtol: 1.0e-12 }
  Ok(num.rk45_solve(osc, 0.0, 12.0, [1.0, 0.0], [spec], opts)?.event_times(0))
}
fn near(actual: Array[F64], expected: Array[F64]) -> Bool {
  if actual.len() != expected.len() { return false }
  for i in 0..<actual.len() { if (actual[i] - expected[i]).abs() > 1.0e-10 { return false } }
  true
}
fn run() -> Result[Unit, String] {
  let pi = 3.141592653589793
  // x = cos t falls through zero at π/2 and 5π/2 and rises at 3π/2 and 7π/2.
  assert near(crossings(num.Any)?, [0.5 * pi, 1.5 * pi, 2.5 * pi, 3.5 * pi])
  assert near(crossings(num.Falling)?, [0.5 * pi, 2.5 * pi])
  assert near(crossings(num.Rising)?, [1.5 * pi, 3.5 * pi])

  // Two event functions; the terminal one stops the run after the other
  // event already happened in time order, even within the same step.
  let osc = fn(t: F64, s: Array[F64]) { [s[1], -s[0]] }
  let opts = num.OdeOptions { atol: 1.0e-12, rtol: 1.0e-12 }
  let velocity = num.OdeEventSpec { eval: fn(t: F64, s: Array[F64]) { s[1] }, direction: num.Any, terminal: false }
  let second_rise = num.OdeEventSpec { eval: fn(t: F64, s: Array[F64]) { s[0] - 0.5 }, direction: num.Rising, terminal: true }
  let sol = num.rk45_solve(osc, 0.0, 100.0, [1.0, 0.0], [velocity, second_rise], opts)?
  assert sol.terminated
  // v = -sin t changes sign at π; x = cos t rises through 0.5 at 5π/3.
  assert near(sol.event_times(0), [pi])
  assert near(sol.event_times(1), [5.0 * pi / 3.0])
  assert sol.events[sol.events.len() - 1].index == 1
  assert (sol.y[sol.y.len() - 1][0] - 0.5).abs() < 1.0e-10

  // With output times the trajectory keeps the times before the event and
  // ends at the event.
  let times = (0..<21).map(fn(i: Int) { 0.5 * i.to_f64() }).collect()
  let path = num.rk45_path(osc, times, [1.0, 0.0], [second_rise], opts)?
  assert path.terminated && path.t.len() == 12
  assert path.t[10] == 5.0 && (path.t[11] - 5.0 * pi / 3.0).abs() < 1.0e-10
  // An event exactly at an output time is not duplicated.
  let at_two = num.OdeEventSpec { eval: fn(t: F64, s: Array[F64]) { t - 2.0 }, direction: num.Rising, terminal: true }
  let exact = num.rk45_path(osc, times, [1.0, 0.0], [at_two], opts)?
  assert exact.t[exact.t.len() - 1] == 2.0 && exact.t[exact.t.len() - 2] == 1.5
  // Directions follow the integration: backwards in time t - 2 falls.
  let back = num.rk45_solve(osc, 4.0, 0.0, [4.0.cos(), -4.0.sin()], [at_two], opts)?
  assert !back.terminated && back.events.is_empty()
  let falling = num.OdeEventSpec { eval: at_two.eval, direction: num.Falling, terminal: true }
  let back = num.rk45_solve(osc, 4.0, 0.0, [4.0.cos(), -4.0.sin()], [falling], opts)?
  assert back.terminated && (back.events[0].t - 2.0).abs() < 1.0e-15
  assert (back.y[back.y.len() - 1][0] - 2.0.cos()).abs() < 1.0e-10
  Ok(())
}
fn main() { assert run().is_ok() }
"#,
    );
}

#[test]
fn symplectic_methods_conserve_energy_where_rk4_drifts() {
    verify(
        r#"
import std.numeric as num

// Classical RK4 on the same oscillator and step for comparison.
fn rk4_energy(h: F64, steps: Int) -> F64 {
  let mut x = 1.0
  let mut v = 0.0
  for i in 0..<steps {
    let k1x = v
    let k1v = -x
    let k2x = v + 0.5 * h * k1v
    let k2v = -(x + 0.5 * h * k1x)
    let k3x = v + 0.5 * h * k2v
    let k3v = -(x + 0.5 * h * k2x)
    let k4x = v + h * k3v
    let k4v = -(x + h * k3x)
    x += h * (k1x + 2.0 * k2x + 2.0 * k3x + k4x) / 6.0
    v += h * (k1v + 2.0 * k2v + 2.0 * k3v + k4v) / 6.0
  }
  0.5 * (x * x + v * v)
}

fn energy_error(sol: num.SymplecticSolution, potential: fn(F64) -> F64, from: Int, to: Int) -> F64 {
  let e0 = 0.5 * sol.v[0][0] * sol.v[0][0] + potential(sol.q[0][0])
  let mut worst = 0.0
  for i in from..<to {
    let e = 0.5 * sol.v[i][0] * sol.v[i][0] + potential(sol.q[i][0])
    worst = worst.max((e - e0).abs() / e0.abs())
  }
  worst
}

fn run() -> Result[Unit, String] {
  let tau = 6.283185307179586
  let spring = fn(t: F64, q: Array[F64]) { [-q[0]] }
  let quadratic = fn(q: F64) { 0.5 * q * q }
  // 1000 periods with 20 steps per period.
  let steps = 20000
  let h = 1000.0 * tau / steps.to_f64()
  for kick in [true, false] {
    let sol = if kick { num.verlet(spring, 0.0, 1000.0 * tau, [1.0], [0.0], steps, 10)? } else { num.leapfrog(spring, 0.0, 1000.0 * tau, [1.0], [0.0], steps, 10)? }
    assert sol.steps == steps && sol.t.len() == 2001 && sol.t[2000] == 1000.0 * tau
    let early = energy_error(sol, quadratic, 0, 200)
    let late = energy_error(sol, quadratic, 1800, 2001)
    // The energy error oscillates with amplitude about h²/4 and does not grow.
    assert early < 0.03 && late < 0.03 && late < 1.5 * early
  }
  let drift = (rk4_energy(h, steps) - 0.5).abs() / 0.5
  assert drift > 0.2

  // A large-amplitude pendulum keeps its energy E = v²/2 - cos q.
  let pendulum = fn(t: F64, q: Array[F64]) { [-q[0].sin()] }
  let cosine = fn(q: F64) { -q.cos() }
  let swing = num.verlet(pendulum, 0.0, 1000.0, [2.0], [0.0], 10000, 1)?
  assert swing.t.len() == 10001 && energy_error(swing, cosine, 0, 10001) < 1.0e-2
  let mid = num.leapfrog(pendulum, 0.0, 1000.0, [2.0], [0.0], 10000, 10000)?
  assert mid.t == [0.0, 1000.0] && energy_error(mid, cosine, 0, 2) < 1.0e-2

  // Both methods are time reversible.
  let there = num.verlet(pendulum, 0.0, 50.0, [2.0], [0.0], 500, 500)?
  let back = num.verlet(pendulum, 50.0, 0.0, there.q[1], there.v[1], 500, 500)?
  assert (back.q[1][0] - 2.0).abs() < 1.0e-9 && back.v[1][0].abs() < 1.0e-9
  let lf = num.leapfrog(pendulum, 0.0, 50.0, [2.0], [0.0], 500, 500)?
  let lb = num.leapfrog(pendulum, 50.0, 0.0, lf.q[1], lf.v[1], 500, 500)?
  assert (lb.q[1][0] - 2.0).abs() < 1.0e-9 && lb.v[1][0].abs() < 1.0e-9

  // Kepler orbit in two dimensions: the angular momentum is conserved.
  let gravity = fn(t: F64, q: Array[F64]) {
    let r = (q[0] * q[0] + q[1] * q[1]).sqrt()
    let s = -1.0 / (r * r * r)
    [s * q[0], s * q[1]]
  }
  let orbit = num.leapfrog(gravity, 0.0, 100.0, [1.0, 0.0], [0.0, 1.2], 10000, 100)?
  let l0 = orbit.q[0][0] * orbit.v[0][1] - orbit.q[0][1] * orbit.v[0][0]
  for i in 0..<orbit.t.len() {
    let l = orbit.q[i][0] * orbit.v[i][1] - orbit.q[i][1] * orbit.v[i][0]
    assert (l - l0).abs() < 1.0e-12
  }
  let (t, x) = orbit.position(0)?
  let (_, vy) = orbit.velocity(1)?
  let (qx, vx) = orbit.phase(0)?
  assert t == orbit.t && x.len() == t.len() && vy.len() == t.len() && qx == x && vx.len() == t.len()
  assert orbit.position(2).is_err() && orbit.phase(-1).is_err()
  Ok(())
}
fn main() { assert run().is_ok() }
"#,
    );
}

#[test]
fn invalid_inputs_are_errors() {
    assert_eq!(
        output(
            r#"
import std.numeric as num
fn main() effects { Console } {
  let osc = fn(t: F64, s: Array[F64]) { [s[1], -s[0]] }
  let opts = num.default_ode_options()
  let x = num.OdeEventSpec { eval: fn(t: F64, s: Array[F64]) { s[0] }, direction: num.Any, terminal: false }
  let nan = num.OdeEventSpec { eval: fn(t: F64, s: Array[F64]) { if t > 1.0 { (-1.0).sqrt() } else { 1.0 } }, direction: num.Any, terminal: false }
  println(num.rk45_solve(osc, 0.0, 1.0, [], [], opts).is_err())
  println(num.rk45_solve(osc, 0.0, 1.0, [1.0, 0.0], [], num.OdeOptions { atol: 0.0, rtol: 1.0e-6 }))
  println(num.rk45_solve(osc, 0.0, 1.0, [(-1.0).sqrt(), 0.0], [], opts))
  println(num.rk45_solve(fn(t: F64, s: Array[F64]) { [s[0], 0.0] }, 0.0, 1.0, [1.0], [], opts))
  println(num.rk45_solve(fn(t: F64, s: Array[F64]) { [1.0 / 0.0] }, 0.0, 1.0, [1.0], [], opts))
  println(num.rk45_solve(osc, 0.0, 3.0, [1.0, 0.0], [nan], opts))
  println(num.rk45_solve(osc, 0.0, 3.0, [1.0, 0.0], (0..<65).map(fn(i: Int) { x }).collect(), opts))
  println(num.rk45_path(osc, [0.0], [1.0, 0.0], [], opts))
  println(num.rk45_path(osc, [0.0, 1.0, 1.0], [1.0, 0.0], [], opts))
  println(num.rk45_path(osc, [0.0, 1.0, 0.5], [1.0, 0.0], [], opts))
  let wide = (0..<65536).map(fn(i: Int) { 0.0 }).collect()
  println(num.rk45_path(fn(t: F64, s: Array[F64]) { s }, [0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0, 11.0, 12.0, 13.0, 14.0, 15.0, 16.0, 17.0, 18.0, 19.0, 20.0, 21.0, 22.0, 23.0, 24.0, 25.0, 26.0, 27.0, 28.0, 29.0, 30.0, 31.0, 32.0, 33.0, 34.0, 35.0, 36.0, 37.0, 38.0, 39.0, 40.0, 41.0, 42.0, 43.0, 44.0, 45.0, 46.0, 47.0, 48.0, 49.0, 50.0, 51.0, 52.0, 53.0, 54.0, 55.0, 56.0, 57.0, 58.0, 59.0, 60.0, 61.0, 62.0, 63.0, 64.0], wide, [], opts))
  let spring = fn(t: F64, q: Array[F64]) { [-q[0]] }
  println(num.verlet(spring, 0.0, 1.0, [1.0], [0.0, 1.0], 10, 1))
  println(num.verlet(spring, 0.0, 0.0, [1.0], [0.0], 10, 1))
  println(num.verlet(spring, 0.0, 1.0, [1.0], [0.0], 0, 1))
  println(num.leapfrog(spring, 0.0, 1.0, [1.0], [0.0], 10, 11))
  println(num.leapfrog(spring, 0.0, 1.0, [1.0], [0.0], 16777217, 1))
  println(num.leapfrog(spring, 0.0, 1.0, [1.0], [0.0], 4194304, 1))
  println(num.verlet(spring, 0.0, 1.0, [1.0], [(-1.0).sqrt()], 10, 1))
  println(num.verlet(fn(t: F64, q: Array[F64]) { [] }, 0.0, 1.0, [1.0], [0.0], 10, 1))
  println(num.leapfrog(fn(t: F64, q: Array[F64]) { [1.0 / q[0]] }, 0.0, 1.0, [0.0], [0.0], 10, 1))
  // An overflowing half step fails before the acceleration sees it; this
  // acceleration would report a dimension mismatch for a non-finite input.
  let guarded = fn(t: F64, q: Array[F64]) { if q[0].is_finite() { [-q[0]] } else { [] } }
  println(num.leapfrog(guarded, 0.0, 10.0, [1.0e308], [1.0e308], 1, 1))
  println(num.verlet(fn(t: F64, q: Array[F64]) { [1.0e308] }, 0.0, 10.0, [0.0], [0.0], 1, 1))
}
"#,
        ),
        "true\n\
         Err(\"invalid RK45 input\")\n\
         Err(\"invalid initial value\")\n\
         Err(\"derivative dimension mismatch\")\n\
         Err(\"non-finite derivative\")\n\
         Err(\"non-finite event value\")\n\
         Err(\"expected at most 64 event functions\")\n\
         Err(\"expected 2 to 65536 output times\")\n\
         Err(\"output times must be strictly monotonic\")\n\
         Err(\"output times must be strictly monotonic\")\n\
         Err(\"trajectory exceeds 4194304 stored values\")\n\
         Err(\"expected positions and velocities of equal length 1 to 65536\")\n\
         Err(\"expected a finite, non-empty time interval\")\n\
         Err(\"expected 1 to 16777216 steps and 1 <= every <= steps\")\n\
         Err(\"expected 1 to 16777216 steps and 1 <= every <= steps\")\n\
         Err(\"expected 1 to 16777216 steps and 1 <= every <= steps\")\n\
         Err(\"trajectory exceeds 4194304 stored values\")\n\
         Err(\"invalid initial value\")\n\
         Err(\"acceleration dimension mismatch\")\n\
         Err(\"non-finite acceleration\")\n\
         Err(\"non-finite value\")\n\
         Err(\"non-finite value\")\n"
    );
}

#[test]
fn steps_that_round_onto_the_final_time_end_the_integration() {
    // Far from zero, b - t is exact while t + h rounds: a step slightly
    // shorter than b - t lands on b. Each pair below used to end in a
    // spurious step underflow (f = 0 makes the step sizes 1e-6 * 10^k).
    verify(
        r#"
import std.numeric as num
fn run() -> Result[Unit, String] {
  let zero = fn(t: F64, y: Array[F64]) { [0.0] }
  let opts = num.default_ode_options()
  let mut checked = 0
  for s in 0..<8 {
    let a = 1.0e6 + 0.37 * s.to_f64()
    let mut t = a
    let mut h = 1.0e-6
    for k in 0..<6 {
      let b = t + h
      if h < b - t { checked += 1 }
      let forward = num.rk45_solve(zero, a, b, [1.0], [], opts)?
      assert forward.t[forward.t.len() - 1] == b && forward.y[forward.y.len() - 1] == [1.0]
      let path = num.rk45_path(zero, [a, b], [1.0], [], opts)?
      assert path.t == [a, b]
      let backward = num.rk45_solve(zero, b, a, [1.0], [], opts)?
      assert backward.t[backward.t.len() - 1] == a
      t = b
      h *= 10.0
    }
  }
  assert checked > 0
  Ok(())
}
fn main() { assert run().is_ok() }
"#,
    );
}

#[test]
fn trajectories_plot_without_runtime_features() {
    let source = r#"
import std.numeric as num
import std.plot as plot
fn run() -> Result[String, String] {
  let osc = fn(t: F64, s: Array[F64]) { [s[1], -s[0]] }
  let times = (0..<41).map(fn(i: Int) { 0.25 * i.to_f64() }).collect()
  let sol = num.rk45_path(osc, times, [1.0, 0.0], [], num.default_ode_options())?
  let (t, x) = sol.series(0)?
  let orbit = num.verlet(fn(t: F64, q: Array[F64]) { [-q[0]] }, 0.0, 10.0, [1.0], [0.0], 400, 10)?
  let (q, v) = orbit.phase(0)?
  let a = plot.auto_panel("t", "x", [plot.line("rk45", ("s", t), ("m", x))], false, false)?
  let b = plot.auto_panel("q", "v", [plot.scatter("verlet", ("m", q), ("m/s", v))], false, false)?
  plot.svg("trajectories", [a, b])
}
fn main() effects { Console } {
  let svg = run().unwrap_or("")
  println(svg.starts_with("<svg") && svg.contains("rk45") && svg.contains("verlet"))
}
"#;
    let program = load(source, |_, _| Err(ErrorKind::NotFound.into())).unwrap();
    let checked = check(&program).unwrap();
    assert!(
        checked.runtime_features().is_empty(),
        "{:?}",
        checked.runtime_features()
    );
    let mut out = vec![];
    checked.run(&mut out).unwrap();
    assert_eq!(String::from_utf8(out).unwrap(), "true\n");
}
