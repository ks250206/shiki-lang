//! `Wit.call` in native programs of the self-hosted Core pipeline. Every test
//! of `wit_call.rs` runs again with a native program, and most of them compare
//! its output with the interpreter as well. The tests below need a program.
#[path = "wit_call.rs"]
mod wit_call;
use std::{fs, path::Path, process::Command};
use wit_call::{common::*, *};

/// `alloc_count`, `free_count`, `retain_count` and `release_count`.
fn counts(stderr: &str) -> [u64; 4] {
    ["alloc", "free", "retain", "release"].map(|name| {
        let (_, rest) = stderr.split_once(&format!("{name}_count=")).unwrap();
        let digits = rest.find(|c: char| !c.is_ascii_digit());
        rest[..digits.unwrap_or(rest.len())].parse().unwrap()
    })
}

#[track_caller]
fn balanced(project: &Project, imports: &str, body: &str) -> String {
    let out = project
        .program(imports, body)
        .env("SHIKI_NATIVE_COUNTS", "1")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    let [alloc, free, retain, release] = counts(&stderr);
    assert_eq!(alloc, free, "{stderr}");
    assert_eq!(release, retain + alloc, "{stderr}");
    String::from_utf8(out.stdout).unwrap()
}

/// Results, every kind of failure and cancelled calls release all values.
#[test]
fn values_do_not_leak() {
    let names = [
        "scale", "sum", "divide", "grow", "first", "caption", "twice", "spin", "overflow",
    ];
    let project = Project::shapes(&names).set("fuel", 100_000_000_000u64);
    let long = "a".repeat(40_000);
    let out = balanced(
        &project,
        "",
        &format!(
            r#"let p = api.Point {{ x: 1.5, y: -2.0 }}
  println(await api.scale(p, 2.0) == Ok(api.Point {{ x: 3.0, y: -4.0 }}))
  println(await api.grow(api.Shape.Path([p, p]), 1.0) == Ok(api.Shape.Path([p, p])))
  println(await api.first([p, p]) == Ok(Some(p)))
  println(await api.divide(1, 0))
  println(await api.caption("a", "b"))
  println(await api.twice("{long}"))
  println((await api.overflow(1)).is_err())
  println(await api.depth(1))
  println(await Task.timeout(100, api.spin(9000000000000)))
  println(await Task.zip(api.sum([1, 2]), api.caption("c", "d")))"#
        ),
    );
    assert_eq!(
        out,
        "true\ntrue\ntrue\nOk(Err(\"division by zero\"))\nOk(\"ab\")\n\
         Err(\"WIT output exceeds its transfer limit of 65536 bytes\")\ntrue\nErr(\"permission denied: Wit.call\")\n\
         Err(\"timeout\")\n(Ok(3), Ok(\"cd\"))\n"
    );
}

/// The loser of a `Task.select` is an endless guest. Its helper ends or is
/// killed, and the same program calls again.
#[test]
fn a_selected_task_cancels_the_call() {
    let project = Project::shapes(&["spin", "sum"]).set("fuel", 100_000_000_000u64);
    let quick = "async fn quick() -> Result[Int, String] effects { Async, Clock } {\n  \
                 await Task.sleep(100)\n  Ok(4)\n}\n";
    let out = balanced(
        &project,
        quick,
        "println((await Task.select(api.spin(9000000000000), quick())).0)\n  \
         println(await api.sum([1, 2]))",
    );
    assert_eq!(out, "1\nOk(3)\n");

    // This one does not react to the request, so it is killed.
    let (dir, helper) = rogue("deaf");
    let project = project.set("helper", helper.to_str().unwrap());
    let out = project.run("println(await Task.timeout(100, api.sum([1])))");
    assert_eq!(out, "Err(\"timeout\")\n");
    let took = project.took.get();
    assert!(took.as_secs() < 6, "{took:?}");
    // An open file of a running program could not be deleted on Windows.
    fs::remove_file(helper).unwrap();
    drop(dir);
}

/// The cleanup of the task takes long, and the helper never answers. It has
/// the time to stop from the cancellation on, not from the end of the cleanup.
#[test]
fn a_cancellation_does_not_wait_for_the_cleanup() {
    let (dir, helper) = rogue("pulse");
    let project = Project::new(
        "package t:t; world w { export f: func(); }",
        "t:t/w",
        &core(
            r#"(func (export "f"))"#,
            r#"(func (export "f") (canon lift (core func $i "f")))"#,
        ),
        &["f"],
    )
    .set("helper", helper.to_str().unwrap());
    let work = "async fn work() -> Result[Unit, String] effects { Async, Clock, Unsafe, Console } {
  defer {
    let start = (await Clock.now_millis()).unwrap()
    println(start)
    while (await Clock.now_millis()).unwrap() < start + 1500 {}
    println((await Clock.now_millis()).unwrap())
  }
  await api.f()
}
async fn first() -> Result[Unit, String] effects { Async, Clock } {
  await Task.sleep(300)
  Ok(())
}
";
    for body in [
        "println(await Task.timeout(300, work()))",
        // The request passes through a group of the cancelled task.
        "println(await Task.timeout(300, Task.zip(work(), Task.sleep(60000))))",
        "println((await Task.select(work(), first())).0)",
    ] {
        let beats = dir.path().join("beats");
        let _ = fs::remove_file(&beats);
        let out = project.run_with(work, body);
        println!("{out}");
        let times: Vec<u64> = out.lines().filter_map(|l| l.parse().ok()).collect();
        let (start, end) = (times[0], times[1]);
        assert!(end >= start + 1500, "{out}");
        let beats = fs::read_to_string(beats).unwrap();
        let last: u64 = beats.lines().last().unwrap().parse().unwrap();
        println!(
            "killed {} ms after the cancellation",
            last as i64 - start as i64
        );
        assert!(last < start + 400, "{start} {last}");
    }
}

/// Programs start processes while the provider starts helpers. `cat` ends
/// only when nobody else holds the other end of its input.
#[cfg(unix)]
#[test]
fn processes_and_helpers_start_at_the_same_time() {
    let (dir, helper) = rogue("mute");
    let mut project = Project::shapes(&["sum"]).set("helper", helper.to_str().unwrap());
    project.more = serde_json::json!({
        "timeout_ms": 3000,
        "spawns": [{ "argv": ["/bin/cat"], "stdin": true, "env": {} }],
    });
    let work = "async fn cat(i: Int) -> Int effects { Async, Process } {
  let mut good = 0
  for _ in 0..<40 {
    match await Process.spawn(\"/bin/cat\", [], \"abc\", [], \"\") {
      Ok(o) => { if o.stdout == \"abc\" { good += 1 } },
      Err(_) => {},
    }
  }
  good
}
async fn call(i: Int) -> Bool effects { Async, Clock, Unsafe } {
  (await Task.timeout(60, api.sum([i]))).is_err()
}
async fn calls() -> Int effects { Async, Clock, Unsafe } {
  let mut n = 0
  for i in 0..<12 { if await call(i) { n += 1 } }
  n
}
";
    let out = project.run_with(
        work,
        "println(await Task.zip(Task.zip(cat(0), cat(1)), calls()))",
    );
    assert_eq!(out, "((40, 40), 12)\n");
    assert!(fs::read(dir.path().join("started")).unwrap().len() >= 2);
}

/// A call by hand. The types come from the program and not from the WIT.
#[test]
fn types_that_do_not_match() {
    let project = Project::shapes(&["sum", "caption", "divide"]);
    let world = "shiki:library/library";
    for (arguments, result) in [
        ("\"sum\", 256", "Int"),
        ("\"sum\", [1.5]", "Int"),
        ("\"sum\", [1]", "Bool"),
        ("\"sum\"", "Int"),
        ("\"sum\", [1], 2", "Int"),
        ("\"caption\", \"a\", 'b'", "String"),
        ("\"divide\", 1, 1", "Result[Int, Int]"),
        ("\"sum\", Map.new().insert(\"a\", 1)", "Int"),
        ("\"sum\", [1]", "Map[String, Int]"),
    ] {
        let out = project.run(&format!(
            "let r: Result[{result}, String] = await Wit.call(\"{world}\", {arguments})\n  println(r)"
        ));
        assert_eq!(out, "Err(\"WIT type mismatch\")\n", "{arguments}: {result}");
    }
    let unit = project.run(&format!(
        "println(await Wit.call_unit(\"{world}\", \"sum\", [1]))"
    ));
    assert_eq!(unit, "Err(\"WIT type mismatch\")\n");
    for (world, name) in [("shiki:library/other", "sum"), (world, "nothing")] {
        let out = project.run(&format!(
            "let r: Result[Int, String] = await Wit.call(\"{world}\", \"{name}\", [1])\n  println(r)"
        ));
        assert_eq!(out, "Err(\"permission denied: Wit.call\")\n");
    }
}

/// The older engine, together with other host operations and with a provider
/// that comes from a second Rust archive.
#[test]
fn other_archives_and_the_default_engine() {
    let mut project = Project::new(
        "package t:t; world w { export f: func(a: string) -> string; }",
        "t:t/w",
        &build("pub fn f(a: String) -> String { \"<\" + a }", "component"),
        &["f"],
    );
    for key in ["engine", "helper"] {
        project.grant.as_object_mut().unwrap().remove(key);
    }
    let out = project.run_with(
        "import std.hash\n",
        r#"let xs: Result[Array[Int], String] = Json.decode("[1, 2]")
  println(xs)
  println(hash.sha256_text("a").is_ok())
  println(await api.f("x"))
  println(await Task.zip(api.f("y"), api.f("z")))"#,
    );
    assert!(
        out.ends_with("Ok(\"<x\")\n(Ok(\"<y\"), Ok(\"<z\"))\n"),
        "{out}"
    );
}

/// Both parts of the host providers read the policy, and each accepts the
/// grants of the other. A wait for the network and one for a call end alone.
#[test]
fn a_program_with_calls_and_network_operations() {
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = server.local_addr().unwrap().to_string();
    let serve = std::thread::spawn(move || {
        use std::io::{Read, Write};
        // The interpreter runs the same program.
        for _ in 0..2 {
            let (mut peer, _) = server.accept().unwrap();
            let mut text = [0; 4];
            peer.read_exact(&mut text).unwrap();
            peer.write_all(b"pong").unwrap();
        }
    });
    let mut project = Project::shapes(&["sum"]);
    project.more = serde_json::json!({ "network": [address] });
    let out = project.run(&format!(
        r#"println(await Task.zip(Tcp.exchange("{address}", "ping"), api.sum([1, 2])))
  println((await Tcp.exchange("127.0.0.1:1", "ping")).is_err())
  println(await api.sum([3]))"#
    ));
    assert_eq!(out, "(Ok(\"pong\"), Ok(3))\ntrue\nOk(3)\n");
    serve.join().unwrap();
}

/// A session that ends with its scope or its task releases the values around
/// it, too.
#[test]
fn sessions_do_not_leak_values() {
    let project = desk(&["twice"]).set("max_sessions", 1);
    let items = r#"async fn leave(how: Int, text: String) -> Result[String, String] effects { Async, Unsafe } {
  let s = (await api.session_open())?
  let kept = text + "!"
  if how == 1 { return Err(kept) }
  let n = (await api.desk_twice(s.handle, how))?
  let failed: Result[String, String] = if how == 2 { Err(kept + "?") } else { Ok(kept) }
  Ok(failed? + f"{n}")
}
async fn slow(s: api.Session, text: String) -> Result[String, String] effects { Async, Clock, Unsafe } {
  await Task.sleep(5000)
  let n = (await api.desk_twice(s.handle, 1))?
  Ok(text + f"{n}")
}
async fn both(text: String) -> Result[String, String] effects { Async, Clock, Unsafe } {
  let s = (await api.session_open())?
  (await Task.timeout(100, slow(s, text + ".")))?
}
"#;
    let out = balanced(
        &project,
        items,
        r#"for how in 1..=3 { println(await leave(how, f"text {how}")) }
  println(await both("a"))
  println(await leave(3, "end"))"#,
    );
    assert_eq!(
        out,
        "Err(\"text 1!\")\nErr(\"text 2!?\")\nOk(\"text 3!6\")\nErr(\"timeout\")\nOk(\"end!6\")\n"
    );
}

/// Native code cannot end the session of these programs in every case, so it
/// refuses them. The interpreter has no such limit.
#[test]
fn owners_of_sessions_that_native_code_refuses() {
    let project = desk(&["twice"]);
    let items = r#"import api
async fn hold(s: api.Session, n: Int) -> Result[Int, String] effects { Async, Unsafe } {
  await api.desk_twice(s.handle, n)
}
async fn number(n: Int) -> Result[Int, String] effects { Async } { Ok(n) }
"#;
    let task = r#"async fn body() -> Result[(Result[Int, String], Result[Int, String]), String] effects { Async, Unsafe } {
  let s = (await api.session_open())?
  Ok(await Task.zip(hold(s, 1), number((await number(2))?)))
}
"#;
    let dir = project.path("");
    let build = |name: &str, text: &str| {
        let main = "async fn main() effects { Async, Unsafe, Console } { println(await body()) }\n";
        fs::write(
            dir.join(format!("{name}.shiki")),
            format!("{items}{text}{main}"),
        )
        .unwrap();
        native_build(&dir, name).output().unwrap()
    };
    let out = build("task", task);
    let e = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{e}");
    assert!(e.contains("task.shiki:8:21: error[SHK-B001]"), "{e}");
    assert!(
        e.contains("task that takes a session before an argument that can leave"),
        "{e}"
    );
    // As the text says, it works with a variable for that argument.
    let bound = task
        .replace("  Ok(await", "  let n = (await number(2))?\n  Ok(await")
        .replace("number((await number(2))?)", "number(n)");
    let out = build("bound", &bound);
    assert!(out.status.success(), "{out:?}");
}

/// Texts that only the code behind `Wit.call` contains. They work on every
/// system, unlike a symbol table.
#[test]
fn programs_without_a_call_contain_no_code_for_it() {
    let project = Project::shapes(&["sum"]);
    let marks = [
        " exceeds its transfer limit of ",
        "WIT component helper",
        "wit_modules",
    ];
    let dir = project.path("");
    let holds = |name: &str, source: &str| {
        fs::write(dir.join(format!("{name}.shiki")), source).unwrap();
        success(&mut native_build(&dir, name));
        let exe = fs::read(
            dir.join(name)
                .with_extension(std::env::consts::EXE_EXTENSION),
        )
        .unwrap();
        println!("{name}: {} bytes", exe.len());
        marks.map(|m| exe.windows(m.len()).any(|w| w == m.as_bytes()))
    };
    let hello = "fn main() effects { Console } { println(\"Hello, World!\") }\n";
    assert_eq!(holds("hello", hello), [false; 3]);
    let tasks = "async fn one() -> Int effects { Async } { 1 }\n\
                 async fn main() effects { Async, Console } { println(await Task.join(one(), one())) }\n";
    assert_eq!(holds("tasks", tasks), [false; 3]);
    let files = "async fn main() effects { Async, FileSystem, Console } {\n  println((await Fs.read_text(\"a\")).is_ok())\n}\n";
    assert_eq!(holds("files", files), [false; 3]);
    // An import alone does not count either.
    let unused =
        "import api\nfn main() effects { Console } { println(api.Point { x: 1.0, y: 2.0 }.x) }\n";
    assert_eq!(holds("unused", unused), [false; 3]);
    let used = "import api\nasync fn main() effects { Async, Unsafe, Console } { println(await api.sum([1])) }\n";
    assert_eq!(holds("used", used), [true; 3]);
}

/// The compiler names the reason where the interpreter does.
#[test]
fn types_that_no_call_can_have() {
    let project = Project::shapes(&["sum"]);
    fs::write(
        project.path("main.shiki"),
        "struct Even { n: Int, invariant n % 2 == 0 }\n\
         async fn main() effects { Async, Unsafe, Console } {\n  \
         let r: Result[Even, String] = await Wit.call(\"a:b/c\", \"f\")\n  println(r.is_ok())\n}\n",
    )
    .unwrap();
    let run = Command::new(shiki())
        .current_dir(project.path(""))
        .args(["check", "main.shiki"])
        .output()
        .unwrap();
    let native = native_build(Path::new(&project.path("")), "main")
        .output()
        .unwrap();
    for out in [run, native] {
        let e = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{e}");
        assert!(e.contains("SHK-T011") && e.contains("try_from"), "{e}");
    }
}
