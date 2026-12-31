use std::{fs, process::Command};

fn shiki(source: &str, args: &[&str], success: bool) -> String {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("main.shiki");
    fs::write(&path, source).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .args(args)
        .arg(path)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.success(), success, "{args:?}: {stderr}");
    if success {
        String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n")
    } else {
        stderr.into_owned()
    }
}
fn verify(source: &str, expected: &str) {
    shiki(source, &["check"], true);
    assert_eq!(shiki(source, &["run"], true), expected);
    for target in ["js", "native", "wasm"] {
        assert_eq!(
            shiki(source, &["run", "--target", target], true),
            expected,
            "{target}"
        );
    }
}
#[test]
fn lazy_snapshots() {
    let source = r#"generator fn naturals() -> Iterator[Int] {
  let mut n = 0
  loop { yield n; n += 1 }
}
fn main() effects { Console } {
  let it = naturals().map(fn(x: Int) { x + 1 }).filter(fn(x: Int) { x % 2 == 0 })
  let (a, rest) = it.next()
  let (b, _) = rest.next()
  println((a, b, it.next().0))
}
"#;
    verify(source, "(Some(2), Some(4), Some(2))\n");
}
#[test]
fn sorted_merge() {
    let source = r#"fn merge(left: Iterator[Int], right: Iterator[Int]) -> Array[Int] {
  let mut a = left
  let mut b = right
  let mut out: Array[Int] = []
  loop {
    let (x, xs) = a.next()
    let (y, ys) = b.next()
    if x.is_none() && y.is_none() { break }
    if y.is_none() || (x.is_some() && x.unwrap() <= y.unwrap()) {
      out = out.push(x.unwrap())
      a = xs
    } else {
      out = out.push(y.unwrap())
      b = ys
    }
  }
  out
}
fn main() effects { Console } { println(merge([1, 4, 6].iter(), [2, 3, 5].iter())) }
"#;
    verify(source, "[1, 2, 3, 4, 5, 6]\n");
}
#[test]
fn sync_loop_and_break() {
    let source = r#"generator fn count() -> Stream[Int] effects { Console } {
  defer { println("done") }
  let mut n = 0
  while n < 3 { yield n; n += 1 }
}
fn main() effects { Console } {
  let mut s = count()
  println(s.next())
  println(s.collect())
  let b = count()
  for x in b { println(x); break }
}
"#;
    verify(source, "Some(0)\ndone\n[1, 2]\n0\ndone\n");
}
#[test]
fn return_close_drop() {
    let source = r#"generator fn values() -> Stream[Int] effects { Console } {
  defer { println("cleanup") }
  yield 3
  yield 4
}
fn first() -> Int effects { Console } {
  let s = values()
  for n in s { return n }
  0
}
fn main() effects { Console } {
  println(first())
  let a = values()
  println(a.next())
  a.close()
  let b = values()
  println(b.next())
}
"#;
    verify(source, "cleanup\n3\nSome(3)\ncleanup\nSome(3)\ncleanup\n");
}
#[test]
fn async_collect() {
    let source = r#"async fn one() -> Int effects { Async } { 1 }
async generator fn pump() -> AsyncStream[Int] effects { Async, Console } {
  defer { println("closed") }
  let x = await one()
  yield x
  yield 2
}
async fn main() effects { Async, Console } {
  let mut s = pump()
  println(await s.next())
  println(await s.collect())
}
"#;
    verify(source, "Some(1)\nclosed\n[2]\n");
}
#[test]
fn channel() {
    let source = r#"async generator fn events(ch: Channel[Int]) -> AsyncStream[Int] effects { Async, Console } {
  defer { println("closed") }
  let v = (await Channel.recv(ch)).unwrap().unwrap()
  yield v
}
async fn main() effects { Async, Console } {
  let ch = (await Channel.new[Int](1)).unwrap()
  let _ = await Channel.send(ch, 7)
  let s = events(ch)
  println(await s.next())
  await s.close()
}
"#;
    verify(source, "Some(7)\nclosed\n");
}
#[test]
fn algebraic_effect() {
    let source = r#"effect Ask() -> Int
generator fn answers() -> Stream[Int] effects { Ask } {
  yield Ask()
  yield Ask() + 1
}
fn read() -> Array[Int] effects { Ask } {
  let s = answers()
  s.collect()
}
fn main() effects { Console } { println(Ask.handle(read, fn() { 41 })) }
"#;
    verify(source, "[41, 42]\n");
}
#[test]
fn buffer() {
    let source = r#"import std.io as io
async generator fn chunks(buf: ByteBuffer) -> AsyncStream[String] effects { Async } {
  yield (await Io.read_line(buf)).unwrap().unwrap()
  yield (await Io.read_line(buf)).unwrap().unwrap()
}
async fn main() effects { Async, Console } {
  let buf = (await io.from_text("red\nblue")).unwrap()
  let stream = chunks(buf)
  println(await stream.collect())
}
"#;
    assert_eq!(shiki(source, &["run"], true), "[\"red\", \"blue\"]\n");
}
#[test]
fn affine_and_effect_checks() {
    for (source, message) in [
        (
            "generator fn g() -> Stream[Int] { yield 1 } fn main() { let s = g(); s.close(); let _ = s.next() }",
            "consumed",
        ),
        (
            "generator fn g() -> Stream[Int] { yield 1 } fn main() { let s = g(); let t = s }",
            "copied",
        ),
        (
            "generator fn g() -> Stream[Int] effects { FileSystem } { yield 1 } fn main() { let s = g() }",
            "SHK-E001",
        ),
        (
            "generator fn g() -> Iterator[Int] effects { Console } { yield 1 } fn main() {}",
            "reusable generators must be pure",
        ),
        (
            "async generator fn g() -> AsyncStream[Int] effects { Async } { yield 1 } async fn main() effects { Async } { let s = g(); let _ = s.next() }",
            "require await",
        ),
    ] {
        let msg = shiki(source, &["check"], false);
        assert!(msg.contains(message), "{msg}");
    }
}

#[test]
fn affine_argument() {
    verify(
        r#"affine struct Ticket { id: Int }
generator fn read(ticket: Ticket) -> Stream[Int] {
  yield ticket.id
  yield ticket.id + 1
}
fn main() effects { Console } {
  let s = read(Ticket { id: 3 })
  println(s.collect())
}"#,
        "[3, 4]\n",
    );
}
#[test]
fn repeated_exhaustion() {
    verify(
        r#"generator fn g() -> Stream[Int] effects { Console } {
 defer { println("once") }
 yield 1
}
fn main() effects { Console } {
 let stream = g()
 println(stream.next())
 println(stream.next())
 println(stream.next())
}
"#,
        "Some(1)\nonce\nNone\nNone\n",
    );
}
#[test]
fn terminal_loop() {
    verify(
        r#"generator fn vals() -> Stream[Int] {
  let mut n = 0
  loop {
    if n >= 2 { break }
    yield n
    n += 1
  }
}
fn main() effects { Console } { let s = vals(); println(s.collect()) }
"#,
        "[0, 1]\n",
    );
}
#[test]
fn flat_map_take() {
    verify(
        r#"generator fn seq() -> Iterator[Int] { let mut n = 1; loop { yield n; n += 1 } }
fn main() effects { Console } {
 let xs = seq().flat_map(fn(i: Int) { [i, -i].iter() }).take(2)
 let (one, rest) = xs.next()
 let (two, last) = rest.next()
 println((one, two, last.next().0))
}
"#,
        "(Some(1), Some(-1), None)\n",
    );
}
#[test]
fn async_effect() {
    verify(
        r#"effect Get() -> Int
async generator fn values() -> AsyncStream[Int] effects { Get, Async } {
  yield Get()
}
async fn read() -> Array[Int] effects { Async, Get } {
  let s = values()
  await s.collect()
}
async fn main() effects { Async, Console } { println(await Get.handle(read(), fn() { 4 })) }
"#,
        "[4]\n",
    );
}

#[test]
fn forwarding_and_direct_loop() {
    let src = r#"generator fn items() -> Stream[Int] effects { Console } {
  defer { println("closed") }
  yield 1
}
fn factory() -> Stream[Int] effects { Console } { items() }
fn main() effects { Console } {
  for n in factory() { println(n); break }
}"#;
    verify(src, "1\nclosed\n");
    let denied = src
        .replace("main() effects { Console }", "main()")
        .replace("println(n); ", "");
    assert!(shiki(&denied, &["check"], false).contains("SHK-E001"));
}

#[test]
fn propagation_closes_stream() {
    verify(
        r#"generator fn g() -> Stream[Int] effects { Console } {
  defer { println("cleanup") }
  yield 1
}
fn consume() -> Result[Int, String] effects { Console } {
  let s = g()
  for x in s {
    let val: Result[Int, String] = Err("stop")
    let _ = val?
  }
  Ok(0)
}
fn main() effects { Console } { println(consume()) }"#,
        "cleanup\nErr(\"stop\")\n",
    );
}

#[test]
fn io_bounds_still_resolve() {
    shiki(
        r#"fn reader[T: Reader](h: T) -> T { h }
fn writer[T: Writer](h: T) -> T { h }
generator fn nums() -> Stream[Int] { yield 4 }
fn both(buf: ByteBuffer) {
  let _ = reader(writer(buf))
  let s = nums()
  assert s.next() == Some(4)
}
fn main() {}"#,
        &["check"],
        true,
    );
}

#[test]
fn consumer_trap_unwinds_registered_defers_only() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("main.shiki");
    fs::write(
        &path,
        r#"generator fn items() -> Stream[Int] effects { Console } {
  defer { println("outer") }
  defer { println("inner") }
  yield 1
  defer { println("unreached") }
}
fn main() effects { Console } {
  let s = items()
  for n in s { assert n == 0 }
}"#,
    )
    .unwrap();
    for args in [
        vec!["run"],
        vec!["run", "--target", "js"],
        vec!["run", "--target", "native"],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .args(args)
            .arg(&path)
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("SHK-R003"));
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"),
            "inner\nouter\n"
        );
    }
}

#[test]
fn suspended_shadowed_bindings() {
    verify(
        r#"generator fn g(x: Int) -> Stream[Int] effects { Console } {
  let x = 10
  defer { println(x) }
  yield x
  yield x + 1
  let x = x + 2
  yield x
  yield x + 1
}
fn main() effects { Console } { let s = g(999); println(s.collect()) }"#,
        "10\n[10, 11, 12, 13]\n",
    );
}

#[test]
fn iteration_cleanup_on_resume_and_close() {
    verify(
        r#"generator fn g() -> Stream[Int] effects { Console } {
  let mut n = 0
  while n < 2 {
    defer { println("iter_defer") }
    println("before_yield")
    yield n
    println("after_yield")
    n += 1
  }
}
fn main() effects { Console } {
  let s = g()
  println(s.next())
  println("between")
  println(s.next())
  println("closing")
  s.close()
}"#,
        "before_yield\nSome(0)\nbetween\nafter_yield\niter_defer\nbefore_yield\nSome(1)\nclosing\niter_defer\n",
    );
}

#[test]
fn iteration_cleanup_on_jumps() {
    verify(
        r#"generator fn g() -> Stream[Int] effects { Console } {
  defer { println("outer") }
  let mut n = 0
  loop {
    let x = n
    defer { println(x) }
    defer { println("inner") }
    yield n
    n += 1
    if n == 1 { continue }
    break
  }
}
fn main() effects { Console } { let s = g(); println(s.collect()) }"#,
        "inner\n0\ninner\n1\nouter\n[0, 1]\n",
    );
}

#[test]
fn cursor_loop_boundaries_and_shadowing() {
    for header in ["while true", "loop", "for i in 0..<2"] {
        for operation in ["let _ = s.collect()", "s.close()", "for x in s {}"] {
            let source = format!(
                "generator fn g() -> Stream[Int] {{ yield 1 }} fn main() {{ let s = g(); {header} {{ {operation} }} }}"
            );
            assert!(shiki(&source, &["check"], false).contains("SHK-T013"));
        }
    }
    verify(
        r#"generator fn g() -> Stream[Int] { yield 1 }
fn main() effects { Console } {
  let s = g()
  for i in 0..<2 { println(s.next()); let s = g(); println(s.collect()) }
  s.close()
  if true { let s = 42; println(s) }
  let s = 43
  let g = 44
  println(s + g)
}"#,
        "Some(1)\n[1]\nNone\n[1]\n42\n87\n",
    );
}

#[test]
fn affine_argument_in_cleanup() {
    verify(
        r#"affine struct Ticket { id: Int }
generator fn read(ticket: Ticket) -> Stream[Int] effects { Console } {
  defer { println(ticket.id) }
  yield ticket.id
}
fn main() effects { Console } {
  let s = read(Ticket { id: 3 })
  println(s.next())
  s.close()
  let b = read(Ticket { id: 4 })
  println(b.collect())
}"#,
        "Some(3)\n3\n4\n[4]\n",
    );
}

#[test]
fn generator_diagnostics_and_return() {
    for (source, expected) in [
        (
            "async generator fn g() -> Iterator[Int] { yield 1 } fn main() {}",
            "async generator fn must declare an AsyncStream[T] result",
        ),
        (
            "generator fn pair[T](v: T) -> Stream[T] { yield v } fn main() {}",
            "SHK-B001",
        ),
    ] {
        let msg = shiki(source, &["check"], false);
        assert!(msg.contains(expected), "{msg}");
    }
    verify(
        r#"async generator fn g() -> AsyncStream[Int] effects { Async, Console } {
  defer { println("done") }
  yield 1
  return
}
async fn main() effects { Async, Console } { let s = g(); println(await s.collect()) }"#,
        "done\n[1]\n",
    );
}

#[test]
fn async_generator_host_fmt() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("main.shiki");
    fs::write(
        &path,
        "async generator fn g()->AsyncStream[Int] effects { Async } {yield 1}",
    )
    .unwrap();
    for flag in [None, Some("--check")] {
        let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .env("SHIKI_FRONTEND", "stage0")
            .arg("fmt")
            .args(flag)
            .arg(&path)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    assert_eq!(
        fs::read_to_string(path).unwrap(),
        "async generator fn g() -> AsyncStream[Int] effects { Async } {\n  yield 1\n}\n"
    );
}

#[test]
fn affine_move_in_cleanup() {
    verify(
        r#"affine struct Ticket { id: Int }
fn spend(t: Ticket) effects { Console } { println(t.id) }
generator fn read(ticket: Ticket) -> Stream[Int] effects { Console } {
  defer { spend(ticket) }
  yield ticket.id
}
fn main() effects { Console } {
  let s = read(Ticket { id: 7 })
  println(s.next())
  println(s.next())
  println(s.next())
}"#,
        "Some(7)\n7\nNone\nNone\n",
    );
}

#[test]
fn explicit_unit_return_in_loop() {
    verify(
        r#"generator fn g() -> Stream[Int] effects { Console } {
  defer { println("outer") }
  loop {
    defer { println("inner") }
    yield 1
    return ()
  }
}
fn main() effects { Console } { let s = g(); println(s.collect()) }"#,
        "inner\nouter\n[1]\n",
    );
}

#[test]
fn synchronous_generator_diagnostics_distinguish_cursors_from_iterators() {
    let invalid = "generator fn nums() -> Int { yield 1 } fn main() {}";
    let cursor = r#"generator fn nums() -> Stream[Int] { yield 1 }
fn main() effects { Console } { let s = nums(); println(s.collect()) }"#;
    let expected = "generator fn must declare an Iterator[T] result";
    for command in ["check", "run"] {
        let err = shiki(invalid, &[command], false);
        assert!(err.contains(expected), "{err}");
    }
    for target in ["jit", "wasm-gc", "wasip2"] {
        let err = shiki(cursor, &["run", "--target", target], false);
        assert!(
            err.contains("SHK-B001") && err.contains("Iterator[T]"),
            "{err}"
        );
    }
}

#[test]
fn mutable_state_starts_from_a_parameter() {
    verify(
        r#"async generator fn countdown(n: Int) -> AsyncStream[Int] effects { Async } {
  let mut i = n
  while i > 0 {
    yield i
    i -= 1
  }
}
async fn main() effects { Async, Console } {
  let s = countdown(3)
  println(await s.collect())
}
"#,
        "[3, 2, 1]\n",
    );
}

#[test]
fn mutable_state_takes_any_initializer() {
    verify(
        r#"struct P { x: Int, tag: String }
enum Mode { Up, Down }
effect Seed() -> Int
fn twice(n: Int) -> Int { n * 2 }
async fn later(n: Int) -> Int effects { Async } { n + 100 }
async generator fn mixed(n: Int, xs: Array[Int], p: P) -> AsyncStream[String] effects { Async, Console, Seed } {
  println("start")
  let mut n = twice(n) + xs.len()
  let mut double = n * 2
  let mut q = p
  let mut seen: Map[Int, Int] = Map.new()
  let mut acc = xs
  let mut waited = await later(double)
  let mut pair: (Int, String) = (n, "p")
  let mut mode = Mode.Up
  let mut seed = Seed()
  let mut first = xs[0] == 7
  defer { println("closed " + q.x.to_string() + " " + acc.len().to_string() + " " + pair.1) }
  yield n.to_string() + ":" + double.to_string() + ":" + waited.to_string() + ":" + seed.to_string()
  first = !first
  assert !first
  while q.x < 3 {
    let mut k = q.x * 10
    yield q.tag + " " + k.to_string() + " " + n.to_string() + " " + seen.len().to_string()
    k += 1
    q.x += 1
    q.tag = q.tag + k.to_string()
    acc .= push(k)
    seen = seen.insert(k, q.x)
    pair = (pair.0 + q.x, pair.1 + "!")
    if q.x > 1 { mode = Mode.Down }
    match mode {
      Mode.Up => { n += 1 },
      Mode.Down => { n = 0 },
    }
  }
}
async fn body() effects { Async, Console, Seed } {
  let unused = mixed(1, [], P { x: 0, tag: "u" })
  await unused.close()
  let s = mixed(2, [7, 8], P { x: 0, tag: "t" })
  println("made")
  println(await s.next())
  println(await s.collect())
}
async fn main() effects { Async, Console } { await Seed.handle(body(), fn() { 42 }) }
"#,
        "made\nstart\nSome(\"6:12:112:42\")\nclosed 3 5 p!!!\n[\"t 0 6 0\", \"t1 10 7 1\", \"t111 20 0 2\"]\n",
    );
}

#[test]
fn failed_steps_clean_up_with_the_current_state() {
    let source = r#"struct P { x: Int }
generator fn g(n: Int, p: P) -> Stream[Int] effects { Console } {
  let mut i = n
  let mut q = p
  defer { println("i=" + i.to_string() + " x=" + q.x.to_string()) }
  yield i
  i += 1
  q.x = q.x + i
  assert i == n
  yield i
}
fn main() effects { Console } {
  let s = g(4, P { x: 10 })
  println(s.collect())
}
"#;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("main.shiki");
    fs::write(&path, source).unwrap();
    for target in [&[][..], &["--target", "js"], &["--target", "native"]] {
        let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
            .arg("run")
            .args(target)
            .arg(&path)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{target:?}");
        assert!(
            stderr.contains("SHK-R003") && stderr.contains(":9:"),
            "{stderr}"
        );
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"),
            "i=5 x=15\n",
            "{target:?}"
        );
    }
}

#[test]
fn mutable_parameters_are_stream_state() {
    verify(
        r#"struct P { x: Int, tag: String }
generator fn count(mut n: Int) -> Stream[Int] {
  while n > 0 {
    yield n
    n -= 1
  }
}
generator fn mixed(mut p: P, k: Int, mut x: Int) -> Stream[String] effects { Console } {
  defer { println("end " + p.x.to_string()) }
  yield p.tag + p.x.to_string()
  p.x += k
  x += 1
  p = P { x, ..p }
  yield p.tag + p.x.to_string()
  let p = 7
  yield p.to_string()
}
fn main() effects { Console } {
  let a = count(3)
  println(a.collect())
  let unused = mixed(P { x: 0, tag: "u" }, 0, 0)
  unused.close()
  let b = mixed(P { x: 1, tag: "t" }, 4, 8)
  println(b.collect())
}
"#,
        "[3, 2, 1]\nend 9\n[\"t1\", \"t9\", \"7\"]\n",
    );
}

#[test]
fn mutable_parameters_are_async_stream_state() {
    verify(
        r#"async generator fn countdown(mut n: Int, mut log: Array[Int]) -> AsyncStream[Int] effects { Async, Console } {
  defer { println(log) }
  while n > 0 {
    yield n
    log .= push(n)
    n -= 1
  }
}
async fn main() effects { Async, Console } {
  let s = countdown(3, [])
  println(await s.next())
  println(await s.collect())
}
"#,
        "Some(3)\n[3, 2, 1]\n[2, 1]\n",
    );
}

#[test]
fn stream_state_infers_tuples_and_slices() {
    verify(
        r#"generator fn g(n: Int) -> Stream[Int] {
  let (mut a, b) = (n, 2)
  a += b
  let mut t = (n, "x")
  let mut xs = [1, 2, 3][1..<3]
  let mut s = "abc"[0..=1]
  yield a
  t = (t.0 + 1, "y")
  xs .= push(t.0)
  s = s + t.1
  yield xs.len() + s.len()
}
fn main() effects { Console } {
  let s = g(1)
  println(s.collect())
}
"#,
        "[3, 6]\n",
    );
}

#[test]
fn unsupported_stream_bindings_have_diagnostics() {
    for (generator, expected) in [
        (
            "generator fn g((mut a, b): (Int, Int)) -> Stream[Int] { yield a }",
            "main.shiki:1:16: error[SHK-T001]: a stream generator cannot destructure a parameter",
        ),
        (
            "async generator fn g((a, b): (Int, Int)) -> AsyncStream[Int] effects { Async } { yield a }",
            "main.shiki:1:22: error[SHK-T001]: a stream generator cannot destructure a parameter",
        ),
        (
            "generator fn g(n: Int) -> Stream[Int] { let (mut a, b) = (n, 2); yield b; yield a }",
            "main.shiki:1:50: error[SHK-T001]: stream state cannot be a 'mut' name of a pattern",
        ),
        (
            "affine struct T { id: Int }\ngenerator fn g(mut t: T) -> Stream[Int] { yield t.id }",
            "main.shiki:2:20: error[SHK-T013]: a stream generator cannot take an affine parameter",
        ),
        (
            "generator fn g(xs: Array[Int]) -> Stream[Int] { while let Some(x) = xs.get(0) { yield x } }",
            "main.shiki:1:49: error[SHK-T001]: unsupported nested stream yield",
        ),
    ] {
        let source = format!("{generator}\nfn main() {{}}\n");
        let error = shiki(&source, &["check"], false);
        assert!(error.contains(expected), "{source}\n{error}");
    }
}
