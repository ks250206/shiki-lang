//! `memory_limit`, `fuel`, `transfer_limit` and `module_limit` of one policy
//! entry (#687, ADR 0378), with both engines, one-shot calls and sessions.
use super::{common::*, *};

const WORLD: &str = "t:calc/w";
const WIT: &str = "package t:calc; world w {
  export scale: func(xs: list<f64>, by: f64) -> list<f64>;
  export count: func(xs: list<f64>) -> s64;
  export make: func(n: s64) -> list<f64>;
  export spin: func(n: s64) -> s64;
  export grow: func(pages: s64) -> s64;
}";
const EXPORTS: [&str; 5] = ["scale", "count", "make", "spin", "grow"];

/// Written by hand, so that both engines run the same file. `$start` pages are
/// the initial memory, and `pad` makes the file larger.
fn calc(start: usize, pad: usize) -> Vec<u8> {
    let types = [
        (
            "scale",
            r#"(param "xs" (list f64)) (param "by" f64) (result (list f64))"#,
        ),
        ("count", r#"(param "xs" (list f64)) (result s64)"#),
        ("make", r#"(param "n" s64) (result (list f64))"#),
        ("spin", r#"(param "n" s64) (result s64)"#),
        ("grow", r#"(param "pages" s64) (result s64)"#),
    ];
    let lifts: String = types
        .iter()
        .map(|(name, ty)| {
            format!(
                r#"(func (export "{name}") {ty}
                (canon lift (core func ${name}) (memory $memory) (realloc $realloc)))"#
            )
        })
        .collect();
    let aliases: String = types
        .iter()
        .map(|(name, _)| format!(r#"(alias core export $i "{name}" (core func ${name}))"#))
        .collect();
    let module = format!(
        r#"(memory (export "memory") {start})
        (global $top (mut i32) (i32.const 64))
        ;; Never frees. Traps if the memory cannot grow.
        (func $realloc (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
            (local $at i32) (local $pages i32)
            (local.set $at (i32.and (i32.add (global.get $top) (i32.const 7)) (i32.const -8)))
            (global.set $top (i32.add (local.get $at) (local.get 3)))
            (local.set $pages (i32.sub
                (i32.shr_u (i32.add (global.get $top) (i32.const 65535)) (i32.const 16))
                (memory.size)))
            (if (i32.gt_s (local.get $pages) (i32.const 0))
                (then (if (i32.eq (memory.grow (local.get $pages)) (i32.const -1))
                    (then unreachable))))
            (local.get $at))
        (func $list (param $at i32) (param $n i32) (result i32)
            (i32.store (i32.const 0) (local.get $at))
            (i32.store (i32.const 4) (local.get $n))
            (i32.const 0))
        (func (export "scale") (param $at i32) (param $n i32) (param $by f64) (result i32)
            (local $p i32) (local $end i32)
            (local.set $p (local.get $at))
            (local.set $end (i32.add (local.get $at) (i32.shl (local.get $n) (i32.const 3))))
            (block $done (loop $next
                (br_if $done (i32.ge_u (local.get $p) (local.get $end)))
                (f64.store (local.get $p) (f64.mul (f64.load (local.get $p)) (local.get $by)))
                (local.set $p (i32.add (local.get $p) (i32.const 8)))
                (br $next)))
            (call $list (local.get $at) (local.get $n)))
        (func (export "count") (param i32 i32) (result i64) (i64.extend_i32_u (local.get 1)))
        (func (export "make") (param $n i64) (result i32)
            (call $list
                (call $realloc (i32.const 0) (i32.const 0) (i32.const 8)
                    (i32.shl (i32.wrap_i64 (local.get $n)) (i32.const 3)))
                (i32.wrap_i64 (local.get $n))))
        (func (export "spin") (param $n i64) (result i64) (local $i i64)
            (loop $next
                (local.set $i (i64.add (local.get $i) (i64.const 1)))
                (br_if $next (i64.lt_u (local.get $i) (local.get $n))))
            (local.get $i))
        (func (export "grow") (param $pages i64) (result i64)
            (if (i32.eq (memory.grow (i32.wrap_i64 (local.get $pages))) (i32.const -1))
                (then unreachable))
            (i64.extend_i32_u (memory.size)))
        ;; Nothing reads it, so it costs neither memory nor fuel.
        (@custom "pad" "{}")"#,
        "p".repeat(pad)
    );
    wat(&format!(
        r#"(component (core module $m {module}) (core instance $i (instantiate $m))
        (alias core export $i "memory" (core memory $memory))
        (alias core export $i "cabi_realloc" (core func $realloc)) {aliases} {lifts})"#
    ))
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum With {
    Wasmi,
    Wasmtime,
    Session,
}

const ALL: [With; 3] = [With::Wasmi, With::Wasmtime, With::Session];

/// Calls by hand, because the bindings open sessions only for resources.
const CALLS: &str = r#"struct SessionRef { session: Int }
async fn open() -> Result[SessionRef, String] effects { Async, Unsafe } {
  await Wit.call("t:calc/w", "[session-open]")
}
async fn close(s: SessionRef) -> Result[Unit, String] effects { Async, Unsafe } {
  await Wit.call_unit("t:calc/w", "[session-close]", s)
}
"#;

fn project(with: With, component: &[u8]) -> Project {
    let mut project = Project::new(WIT, WORLD, component, &EXPORTS);
    match with {
        With::Wasmi => {
            for key in ["engine", "helper"] {
                project.grant.as_object_mut().unwrap().remove(key);
            }
        }
        With::Wasmtime => {}
        With::Session => project = project.set("max_sessions", 1).set("max_resources", 1),
    }
    project
}

/// Builds a program that prints how each call ends. It has no f-string, which
/// takes the interpreter seconds to load. A list has only its length, first and last item.
/// Every call of `With::Session` has a new session, as errors end it. Closing
/// such a session again is an error that nothing needs.
#[track_caller]
fn program(project: &Project, with: With, calls: &[(&str, String)]) -> Command {
    let mut body = String::new();
    for (name, args) in calls {
        let list = matches!(*name, "scale" | "make");
        let ty = if list { "Array[F64]" } else { "Int" };
        let show = if list {
            "(r.len(), r[0], r[r.len() - 1])"
        } else {
            "r"
        };
        let session = if with == With::Session { "s, " } else { "" };
        let call = format!(
            r#"let r: Result[{ty}, String] = await Wit.call("{WORLD}", "{name}", {session}{args})
  match r {{ Ok(r) => println({show}), Err(e) => println(e) }}"#
        );
        body += &match with {
            With::Session => format!(
                "match await open() {{ Ok(s) => {{ {call}\n  let closed = await close(s) }}, Err(e) => println(\"open: \" + e) }}\n"
            ),
            _ => format!("{{ {call} }}\n"),
        };
    }
    project.program(CALLS, &body)
}

/// Runs the program again, with the policy and the module of now. A native
/// program takes long to build.
#[track_caller]
fn ends(project: &Project, program: &mut Command) -> Vec<String> {
    let out = project.output_of(program);
    assert!(out.status.success(), "{out:?}");
    let out = String::from_utf8(out.stdout).unwrap();
    out.lines().map(String::from).collect()
}

/// What every call of a program prints if the file is too large.
fn too_large(with: With, limit: usize) -> String {
    let open = if with == With::Session { "open: " } else { "" };
    format!("{open}WIT module exceeds its module limit of {limit} bytes")
}

fn floats(n: usize) -> String {
    format!("Array.filled({n}, 1.5)")
}

fn too_much(side: &str, limit: usize) -> String {
    format!("WIT {side} exceeds its transfer limit of {limit} bytes")
}

fn no_memory(limit: usize, wanted: usize) -> String {
    format!(
        "WIT guest exceeded its memory limit of {limit} bytes (refused growth to {wanted} bytes): "
    )
}

const PAGE: usize = 65_536;

/// Without the new fields, everything is as before #687.
#[test]
fn a_policy_without_limits_keeps_the_defaults() {
    for with in ALL {
        // Wasmi does not count the 8 bytes of the list itself (ADR 0365).
        let most = if with == With::Wasmi { 8192 } else { 8191 };
        let project = project(with, &calc(1, 0));
        let calls = [
            ("count", floats(most)),
            ("count", floats(most + 1)),
            ("make", most.to_string()),
            ("make", (most + 1).to_string()),
            // 512 pages are 32 MiB.
            ("grow", "511".into()),
            ("grow", "512".into()),
            ("spin", "1000000".into()),
            ("spin", "4000000".into()),
        ];
        let mut program = program(&project, with, &calls);
        let out = ends(&project, &mut program);
        println!("{with:?}: {out:#?}");
        assert_eq!(out[0], most.to_string());
        assert_eq!(out[1], too_much("input", 65_536));
        assert_eq!(out[2], format!("({most}, 0, 0)"));
        assert_eq!(out[3], too_much("output", 65_536));
        assert_eq!(out[4], "512");
        assert!(out[5].starts_with(&no_memory(32 << 20, (32 << 20) + PAGE)));
        assert_eq!(out[6], "1000000");
        assert_eq!(out[7], "WIT guest used up its fuel of 10000000");

        // The largest file is 4 MiB for Wasmi and 1 MiB for Wasmtime.
        let limit = if with == With::Wasmi {
            4 << 20
        } else {
            1 << 20
        };
        // The lengths in the file take the same room for both paddings.
        let pad = limit - (calc(1, limit - 4096).len() - (limit - 4096));
        let largest = calc(1, pad);
        assert_eq!(largest.len(), limit);
        fs::write(project.path("guest.wasm"), largest).unwrap();
        assert_eq!(ends(&project, &mut program), out);
        fs::write(project.path("guest.wasm"), calc(1, pad + 1)).unwrap();
        let mut want = vec![too_large(with, limit); calls.len()];
        if with == With::Wasmtime {
            // It looks at the arguments before it reads the file.
            want[1].clone_from(&out[1]);
        }
        assert_eq!(ends(&project, &mut program), want);
    }
}

/// Each limit can go down and up, has its own error, and changes nothing else.
#[test]
fn every_limit_has_its_own_error() {
    for with in ALL {
        let bytes = calc(1, 0);
        let mut project = project(with, &bytes);
        // 800 bytes are 100 items, or 99 and the list itself.
        let most = if with == With::Wasmi { 100 } else { 99 };
        let calls = [
            ("spin", "10".into()),
            ("spin", "10000".into()),
            ("spin", "4000000".into()),
            ("spin", "40000000".into()),
            ("count", floats(most)),
            ("count", floats(most + 1)),
            ("make", most.to_string()),
            ("make", (most + 1).to_string()),
            ("count", floats(8191)),
            ("grow", "1".into()),
            ("grow", "2".into()),
            ("grow", "1023".into()),
            ("grow", "1024".into()),
        ];
        let mut program = program(&project, with, &calls);
        let defaults = ends(&project, &mut program);
        println!("{with:?}: {defaults:#?}");
        let mut changes = |key: &str, limit: usize, changed: &[(usize, String)]| {
            project.grant[key] = limit.into();
            let out = ends(&project, &mut program);
            project.grant.as_object_mut().unwrap().remove(key);
            let mut want = defaults.clone();
            for (i, line) in changed {
                want[*i].clone_from(line);
            }
            // Wasmi also takes fuel for the growth of the memory.
            let calls = if limit == 1000 { 8 } else { want.len() };
            assert_eq!(out.len(), want.len());
            for (out, want) in out.iter().zip(&want).take(calls) {
                // The end of this error comes from the engine.
                let same = out == want || want.ends_with(": ") && out.starts_with(want);
                assert!(same, "{with:?} {key} {limit}: {out}, not {want}");
            }
        };
        let no_fuel = |fuel: usize| format!("WIT guest used up its fuel of {fuel}");

        let input = too_much("input", 800);
        let output = too_much("output", 800);
        changes(
            "transfer_limit",
            800,
            &[(5, input.clone()), (7, output), (8, input)],
        );

        changes("fuel", 1000, &[1, 2, 3].map(|i| (i, no_fuel(1000))));
        // More than one slice of Wasmi, with a result and without one.
        let more = 40_000_000;
        changes("fuel", more, &[(2, "4000000".into()), (3, no_fuel(more))]);

        // The arguments need memory as well.
        let grown = [2, 2, 3, 1024, 1025].map(|pages| pages * PAGE);
        let small = |limit: usize| {
            let calls = (8..).zip(grown).filter(move |(_, pages)| *pages > limit);
            calls
                .map(move |(i, pages)| (i, no_memory(limit, pages)))
                .collect::<Vec<_>>()
        };
        changes("memory_limit", PAGE, &small(PAGE));
        changes("memory_limit", 2 * PAGE, &small(2 * PAGE));
        let large = [(11, "1024".into()), small(64 << 20).remove(0)];
        changes("memory_limit", 64 << 20, &large);

        changes("module_limit", bytes.len(), &[]);
        let short = bytes.len() - 1;
        let all = (0..calls.len()).map(|i| (i, too_large(with, short)));
        changes("module_limit", short, &all.collect::<Vec<_>>());

        // The memory that a module starts with counts.
        fs::write(project.path("guest.wasm"), calc(3, 0)).unwrap();
        project.grant["memory_limit"] = (2 * PAGE).into();
        for e in ends(&project, &mut program) {
            let e = e.strip_prefix("open: ").unwrap_or(&e);
            assert!(e.starts_with(&no_memory(2 * PAGE, 3 * PAGE)), "{e}");
        }
    }
}

/// Both entries have the same file, exports and helper. Only the limits
/// differ, and the calls alternate.
#[test]
fn two_modules_do_not_share_their_limits() {
    let bytes = calc(1, 0);
    for with in ALL {
        let mut project = project(with, &bytes)
            .set("transfer_limit", 1 << 20)
            .set("fuel", 20_000_000)
            .set("memory_limit", 48 << 20);
        let mut small = project.grant.clone();
        small["interface"] = "small.wit".into();
        small["transfer_limit"] = 4096.into();
        small["fuel"] = 5000.into();
        small["memory_limit"] = PAGE.into();
        project.other = Some(("t:small/w", small));
        fs::write(project.path("small.wit"), WIT.replace("t:calc", "t:small")).unwrap();
        let items = r#"struct SessionRef { session: Int }
async fn large(s: SessionRef) -> Unit effects { Async, Unsafe, Console } {
  CALLS("t:calc/w")
}
async fn small(s: SessionRef) -> Unit effects { Async, Unsafe, Console } {
  CALLS("t:small/w")
}
"#;
        let session = if with == With::Session { "s, " } else { "" };
        let calls = |world: &str| {
            [
                ("count", "Array.filled(1000, 1.5)"),
                ("spin", "2000000"),
                ("grow", "600"),
            ]
            .map(|(name, args)| {
                format!(
                    r#"let r: Result[Int, String] = await Wit.call("{world}", "{name}", {session}{args})
  match r {{ Ok(r) => println(r), Err(e) => println(e) }}"#
                )
            })
        };
        // An error ends a session, so there each function has a program.
        let programs: &[&[usize]] = match with {
            With::Session => &[&[0], &[1], &[2]],
            _ => &[&[0, 1, 2]],
        };
        let mut out: Vec<Vec<String>> = Vec::new();
        for program in programs {
            let text = |world: &str| {
                let calls = calls(world);
                let calls: Vec<_> = program.iter().map(|&i| calls[i].clone()).collect();
                calls.join("\n  ")
            };
            let items = items
                .replace(r#"CALLS("t:calc/w")"#, &text("t:calc/w"))
                .replace(r#"CALLS("t:small/w")"#, &text("t:small/w"));
            let open = |name: &str, world: &str| match with {
                With::Session => format!(
                    r#"let {name}: Result[SessionRef, String] = await Wit.call("{world}", "[session-open]")"#
                ),
                _ => format!(
                    "let {name}: Result[SessionRef, String] = Ok(SessionRef {{ session: 0 }})"
                ),
            };
            let body = format!(
                "{}\n{}\nmatch (a, b) {{\n  (Ok(a), Ok(b)) => {{ await small(b)\n    await large(a)\n    await small(b)\n    await large(a) }},\n  _ => println(\"no session\"),\n}}",
                open("a", WORLD),
                open("b", "t:small/w")
            );
            let text = project.run_with(&items, &body);
            out.push(text.lines().map(String::from).collect());
        }
        let small = [
            too_much("input", 4096),
            "WIT guest used up its fuel of 5000".into(),
            no_memory(PAGE, 601 * PAGE),
        ];
        let large = ["1000", "2000000", "601"].map(String::from);
        for (program, out) in programs.iter().zip(out) {
            println!("{with:?}: {out:#?}");
            // The input is refused before the guest runs, so only that session
            // is still open for the second round.
            let closed = with == With::Session && program[0] > 0;
            let mut lines = out.iter();
            for round in 0..2 {
                for (which, want) in [(0, &small), (1, &large)] {
                    for &i in *program {
                        let line = lines.next().unwrap();
                        if closed && round == 1 && which == 0 {
                            assert_eq!(line, "WIT session is closed");
                        } else if closed && round == 1 && i == 2 {
                            // The memory of the session has already grown.
                            assert!(
                                line.starts_with(&no_memory(48 << 20, 1201 * PAGE)),
                                "{line}"
                            );
                        } else {
                            assert!(line.starts_with(want[i].as_str()), "{line}");
                        }
                    }
                }
            }
            assert_eq!(lines.next(), None);
        }
    }
}

/// More fuel must not make a guest run past the deadline or a cancellation.
/// Wasmi looks at both only between slices of the fuel.
#[test]
fn more_fuel_keeps_the_deadline() {
    for with in [With::Wasmi, With::Wasmtime] {
        let mut project = project(with, &calc(1, 0)).set("fuel", 100_000_000_000u64);
        project.timeout_ms = 1500;
        let out = project.run(
            r#"println(await Task.timeout(100, api.spin(9000000000000)))
  println(await api.spin(9000000000000))
  println(await api.spin(3))"#,
        );
        let want = format!("Err(\"timeout\")\nErr(\"{TIMEOUT}\")\nOk(3)\n");
        assert_eq!(out, want, "{with:?}");
    }
}

/// The guest does not notice that its memory stayed at one page, and returns a
/// pointer to the second one. Nothing traps in it.
#[test]
fn refused_growth_explains_a_wrong_pointer() {
    let module = r#"(memory (export "memory") 1)
        (func (export "f") (result i32)
            (drop (memory.grow (i32.const 1))) (i32.const 65536))"#;
    let lift = r#"(func (export "f") (result string)
        (canon lift (core func $i "f") (memory (core memory $i "memory"))))"#;
    let wit = "package t:t; world w { export f: func() -> string; }";
    let mut project =
        Project::new(wit, "t:t/w", &core(module, lift), &["f"]).set("memory_limit", PAGE);
    for engine in ["wasmtime", "wasmi"] {
        if engine == "wasmi" {
            project.grant.as_object_mut().unwrap().remove("helper");
        }
        project.grant["engine"] = engine.into();
        let e = project.error("api.f()");
        assert!(e.starts_with(&no_memory(PAGE, 2 * PAGE)), "{engine}: {e}");
    }
}

/// A result that is ready within the first slice of fuel, but too late.
#[test]
fn a_late_result_is_a_timeout() {
    for with in [With::Wasmi, With::Wasmtime] {
        let mut project = project(with, &calc(1, 0));
        project.timeout_ms = 1;
        let e = project.error("api.spin(1000000)");
        assert_eq!(e, TIMEOUT, "{with:?}");
    }
}

/// Every value outside of the documented range stops the program before `main`.
#[test]
fn invalid_limits_refuse_the_policy() {
    let bytes = calc(1, 0);
    let max = [
        ("memory_limit", 268_435_456u64),
        ("transfer_limit", 8_388_608),
        ("module_limit", 16_777_216),
        ("fuel", 100_000_000_000),
    ];
    // Native programs take long to build, and this one never changes.
    let project = project(With::Wasmi, &bytes);
    // A native program that never calls a WIT function does not read them.
    let call = r#"println("ran")
  let r: Result[Int, String] = await Wit.call("t:calc/w", "spin", 1)"#;
    let mut program = project.program("", call);
    for engine in ["wasmi", "wasmtime"] {
        let mut run = |name: &str, value: &str| {
            let policy = format!(
                r#"{{"wit_modules":{{"{WORLD}":{{"interface":"api.wit","module":"guest.wasm","exports":[],"engine":"{engine}","{name}":{value}}}}}}}"#
            );
            fs::write(project.path(project.policy), policy).unwrap();
            let out = program.output().unwrap();
            let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
            (out.status.success(), text(&out.stdout), text(&out.stderr))
        };
        for (name, max) in max {
            for good in ["1", "null", &max.to_string()] {
                let (ok, out, e) = run(name, good);
                assert!(ok && out == "ran\n", "{engine} {name} {good}: {e}");
            }
            let range = format!("expected '{name}' of a WIT module in 1..={max}");
            for (bad, want) in [
                ("0", &*range),
                (&(max + 1).to_string(), &range),
                ("18446744073709551615", &range),
                ("18446744073709551616", "invalid type"),
                ("-1", "invalid value"),
                ("1.5", "invalid type"),
                ("1e3", "invalid type"),
                ("NaN", "expected"),
                ("\"1000\"", "invalid type"),
                ("true", "invalid type"),
            ] {
                let (ok, out, e) = run(name, bad);
                assert!(!ok && out.is_empty(), "{engine} {name} {bad}: {out}");
                let want = if NATIVE { "invalid policy" } else { want };
                assert!(e.contains(want), "{engine} {name} {bad}: {e}");
            }
        }
    }
}

/// 10,000 atoms are 30,000 coordinates or 240,000 bytes each way. The program
/// prints its times to stderr, because they differ between runs.
#[test]
fn many_floats_round_trip() {
    round_trips(&[10_000, 30_000]);
}

/// The measurement of ADR 0378 near the largest `transfer_limit`. The program
/// itself needs most of the time, to fill and to check the array.
#[test]
#[ignore = "slow with the interpreter"]
fn a_million_floats_round_trip() {
    round_trips(&[1_000_000]);
}

fn round_trips(sizes: &[usize]) {
    let bytes = calc(1, 0);
    for with in ALL {
        for &n in sizes {
            let project = project(with, &bytes)
                // The list itself and `by` count too.
                .set("transfer_limit", 8 * n + 16)
                .set("fuel", 100_000_000)
                .set("memory_limit", 64 << 20);
            let session = if with == With::Session { "s, " } else { "" };
            let rounds = r#"let mut xs = Array.filled(N, 0.0)
  for i in 0..<N { xs[i] = i.to_f64() / 4.0 }
  for round in 0..<6 {
    let start = (await Clock.monotonic_nanos())?
    let r: Result[Array[F64], String] = await Wit.call("t:calc/w", "scale", SESSIONxs, 2.0)
    let end = (await Clock.monotonic_nanos())?
    eprintln((end - start) / 1000)
    xs = r?
  }
  let mut wrong = 0
  for i in 0..<N { if xs[i] != i.to_f64() * 16.0 { wrong += 1 } }
  Ok((xs.len(), wrong, xs[N - 1]))"#;
            let open = if with == With::Session {
                "let s = (await open())?\n  "
            } else {
                ""
            };
            let rounds = rounds
                .replace("SESSION", session)
                .replace('N', &n.to_string());
            let items = format!(
                "{CALLS}async fn body() -> Result[(Int, Int, F64), String] effects {{ Async, Clock, Unsafe, Console }} {{\n  {open}{rounds}\n}}\n"
            );
            let main = "match await body() { Ok(r) => println(r), Err(e) => println(e) }";
            let out = project.output_with(&items, main);
            let text = String::from_utf8_lossy(&out.stdout);
            let last = (n - 1) * 16;
            assert_eq!(text, format!("({n}, 0, {last})\n"), "{out:?}");
            let times = String::from_utf8(out.stderr).unwrap();
            let mut times: Vec<u64> = times.lines().map(|l| l.parse().unwrap()).collect();
            let first = times.remove(0);
            times.sort_unstable();
            let program = if NATIVE { "native" } else { "interpreter" };
            println!(
                "{program} {with:?} {n} x f64 both ways: first {first} us, then median {} us",
                times[times.len() / 2]
            );
            // Far above every measurement, but below the timeout.
            assert!(times[0] < 10_000_000, "{times:?}");
        }
    }
}
