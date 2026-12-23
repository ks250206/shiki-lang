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
         Err(\"WIT data exceeds 64 KiB\")\ntrue\nErr(\"permission denied: Wit.call\")\n\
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
    let start = std::time::Instant::now();
    let out = project.run("println(await Task.timeout(100, api.sum([1])))");
    assert_eq!(out, "Err(\"timeout\")\n");
    assert!(start.elapsed().as_secs() < 6);
    // An open file of a running program could not be deleted on Windows.
    fs::remove_file(helper).unwrap();
    drop(dir);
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

/// Texts that only the code behind `Wit.call` contains. They work on every
/// system, unlike a symbol table.
#[test]
fn programs_without_a_call_contain_no_code_for_it() {
    let project = Project::shapes(&["sum"]);
    let marks = [
        "WIT data exceeds 64 KiB",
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
