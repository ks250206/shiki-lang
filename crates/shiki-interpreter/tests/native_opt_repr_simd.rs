//! Differential tests and empirical evaluation harness for Native `Option` /
//! `Result` representations (`option-repr`) and Cranelift `I64X2` SIMD loop
//! vectorization (`simd`) (ADR 0285, #481).
#![cfg(not(target_family = "wasm"))]

use object::{Object, ObjectSection};
use serde_json::{Value, json};
use shiki_interpreter::{
    ABI_VERSION, CALL_DEPTH_LIMIT, check, ir,
    native_abi::{
        self, NATIVE_OPT_DISABLE_ENV, NATIVE_OPT_ENABLE_ENV, NativeOptConfig, NativeOptPass, Repr,
        Scalar,
    },
    native_codegen::{
        self, Error, Frame,
        jit::{self, Counts},
    },
};
use shiki_syntax::{Backtrace, Diagnostic, Span, parse};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
    time::Instant,
};

const ALL_CONFIGS: [NativeOptConfig; 4] = [
    NativeOptConfig::none(),
    NativeOptConfig::all().disable(NativeOptPass::Simd),
    NativeOptConfig::all().disable(NativeOptPass::OptionRepr),
    NativeOptConfig::all(),
];

struct RuntimeObj {
    _dir: tempfile::TempDir,
    obj_path: PathBuf,
}

fn shared_runtime_obj() -> &'static Path {
    static RT: OnceLock<RuntimeObj> = OnceLock::new();
    &RT.get_or_init(|| {
        let dir = tempfile::tempdir().expect("tempdir for C99 runtime");
        let c_path = dir.path().join("runtime.c");
        let obj_path = dir.path().join("runtime.o");
        fs::write(&c_path, shiki_rt::c_runtime_source()).unwrap();
        let cc = std::env::var_os("CC")
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| if cfg!(windows) { "clang" } else { "cc" }.into());
        let out = Command::new(cc)
            .args(["-std=c99", "-O2", "-c"])
            .arg(format!("-DSHIKI_EXPECTED_ABI={ABI_VERSION}"))
            .arg(&c_path)
            .arg("-o")
            .arg(&obj_path)
            .output()
            .expect("compile runtime.c");
        assert!(
            out.status.success(),
            "C99 runtime compile failed: {}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        RuntimeObj {
            _dir: dir,
            obj_path,
        }
    })
    .obj_path
}

fn line_starts(text: &str) -> Vec<usize> {
    let bytes = text.as_bytes();
    let mut starts = vec![0];
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            starts.push(i + 1);
        } else if bytes[i] == b'\r' {
            if bytes.get(i + 1) == Some(&b'\n') {
                i += 1;
            }
            starts.push(i + 1);
        }
        i += 1;
    }
    starts
}

fn line_column(text: &str, byte: usize) -> (usize, usize) {
    let mut byte = byte.min(text.len());
    while !text.is_char_boundary(byte) {
        byte -= 1;
    }
    let starts = line_starts(text);
    let row = starts.partition_point(|&s| s <= byte) - 1;
    let col = text[starts[row]..byte].chars().count() + 1;
    (row + 1, col)
}

fn build_source_table(
    src_name: &str,
    src: &str,
    frames: &[Frame],
    sites: &[Span],
) -> Result<Vec<u8>, Error> {
    let word = |n: usize| u32::try_from(n).map_err(|_| Error::Plan("table overflow"));
    // Keep in sync with `shiki-cli/src/backend/object.rs` (`table`).
    let mut words = vec![
        ABI_VERSION,
        native_codegen::SLOT_VERSION,
        word(frames.len())?,
        word(sites.len())?,
    ];
    let base = word((4 + 11 * (frames.len() + sites.len())) * 4)?;
    let mut strings = Vec::new();
    let mut push_str = |s: &str| -> Result<u32, Error> {
        let off = word(strings.len())?
            .checked_add(base)
            .ok_or(Error::Plan("table overflow"))?;
        strings.extend_from_slice(s.as_bytes());
        strings.push(0);
        Ok(off)
    };
    for (name, span) in frames
        .iter()
        .map(|f| (f.name.as_str(), f.span))
        .chain(sites.iter().map(|&s| ("", s)))
    {
        let (l, c) = line_column(src, span.start);
        let (el, ec) = line_column(src, span.end);
        words.extend([
            word(span.file)?,
            word(span.start)?,
            word(span.end)?,
            word(l)?,
            word(c)?,
            word(el)?,
            word(ec)?,
            push_str(src_name)?,
            push_str(&json!(src_name).to_string())?,
            push_str(name)?,
            push_str(&json!(name).to_string())?,
        ]);
    }
    let mut bytes: Vec<u8> = words.into_iter().flat_map(u32::to_ne_bytes).collect();
    bytes.extend(strings);
    Ok(bytes)
}

#[derive(Debug)]
struct NativeRunOutcome {
    stdout: String,
    counts: Counts,
    error_code: Option<String>,
    error_span: Option<(usize, usize)>,
    error_message: Option<String>,
    /// Trap backtrace: full frames (function + span) from the JIT, function
    /// names only from the AOT `--format=json` diagnostic.
    backtrace: Option<Backtrace>,
    backtrace_functions: Vec<String>,
    /// Line and column of each AOT backtrace frame.
    backtrace_sites: Vec<(usize, usize)>,
}

fn run_jit(src: &str, config: NativeOptConfig) -> (NativeRunOutcome, usize, usize) {
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let compiled = jit::compile_with_config(&checked, config).unwrap();
    let main = compiled.function("main").unwrap();
    let mut counts = Counts::default();
    let mut output = Vec::new();
    let res = compiled.call_with_output(main, None, &mut counts, Some(&mut output));
    assert_eq!(
        counts.alloc_count, counts.free_count,
        "JIT leak on config {config:?}: {counts:?}"
    );
    let (error_code, error_span, error_message, backtrace) = match res {
        Ok(_) => (None, None, None, None),
        Err(d) => (
            Some(d.code.to_owned()),
            Some((d.span.start, d.span.end)),
            Some(d.message),
            d.backtrace.map(|b| *b),
        ),
    };
    let backtrace_functions = backtrace
        .iter()
        .flat_map(|b| b.frames.iter().map(|f| f.function.clone()))
        .collect();
    (
        NativeRunOutcome {
            stdout: String::from_utf8(output).unwrap(),
            counts,
            error_code,
            error_span,
            error_message,
            backtrace,
            backtrace_functions,
            backtrace_sites: vec![],
        },
        compiled.simd_loops(),
        compiled.clif().len(),
    )
}

fn run_aot(src: &str, config: NativeOptConfig) -> (NativeRunOutcome, usize, usize) {
    run_aot_for(src, config, None)
}

/// [`run_aot`] with the deadline of the test runner, in milliseconds.
fn run_aot_for(
    src: &str,
    config: NativeOptConfig,
    deadline: Option<u32>,
) -> (NativeRunOutcome, usize, usize) {
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let obj_bytes = native_codegen::object_with_config(&checked, config, |frames, sites| {
        build_source_table("test.shiki", src, frames, sites)
    })
    .unwrap();

    let parsed_obj = object::File::parse(obj_bytes.as_slice()).unwrap();
    let text_bytes: usize = parsed_obj
        .sections()
        .filter(|s| s.kind() == object::SectionKind::Text)
        .map(|s| s.size() as usize)
        .sum();

    let dir = tempfile::tempdir().unwrap();
    let obj_path = dir.path().join("program.o");
    let exe_path = dir.path().join("program.exe");
    fs::write(&obj_path, &obj_bytes).unwrap();

    let cc = std::env::var_os("CC")
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| if cfg!(windows) { "clang" } else { "cc" }.into());
    let link = Command::new(cc)
        .arg(&obj_path)
        .arg(shared_runtime_obj())
        .args(cfg!(unix).then_some("-lm"))
        .arg("-o")
        .arg(&exe_path)
        .output()
        .unwrap();
    assert!(
        link.status.success(),
        "AOT link failed: {}{}",
        String::from_utf8_lossy(&link.stdout),
        String::from_utf8_lossy(&link.stderr)
    );

    let out = Command::new(&exe_path)
        .arg("--format=json")
        .env("SHIKI_NATIVE_COUNTS", "1")
        .env("SHIKI_BACKTRACE", "full")
        .envs(deadline.map(|ms| ("SHIKI_NATIVE_TIMEOUT_MS", ms.to_string())))
        .output()
        .unwrap();

    let stdout = String::from_utf8(out.stdout).unwrap();
    let stderr = String::from_utf8(out.stderr).unwrap();
    let mut counts = None;
    let mut diag_json: Option<Value> = None;
    for line in stderr.lines() {
        if let Some(rest) = line.strip_prefix("alloc_count=") {
            let (a, f) = rest.split_once(" free_count=").unwrap();
            let alloc_count: usize = a.parse().unwrap();
            let free_count: usize = f.parse().unwrap();
            assert_eq!(
                alloc_count, free_count,
                "AOT leak on config {config:?}: {line}"
            );
            counts = Some(Counts {
                alloc_count,
                free_count,
                ..Counts::default()
            });
        } else if let Some(rest) = line.strip_prefix("retain_count=") {
            // `#479` reports reference count traffic on its own line.
            let (r, d) = rest.split_once(" release_count=").unwrap();
            let c = counts.as_mut().expect("retain_count before alloc_count");
            c.retain_count = r.parse().unwrap();
            c.release_count = d.parse().unwrap();
        } else if line.starts_with('{') {
            diag_json = Some(serde_json::from_str(line).unwrap());
        }
    }
    let counts = counts.expect("missing SHIKI_NATIVE_COUNTS line");
    let mut backtrace_sites = vec![];
    let (error_code, error_span, error_message, backtrace_functions) = if out.status.success() {
        assert!(diag_json.is_none(), "unexpected error JSON on success");
        (None, None, None, vec![])
    } else {
        let d = diag_json.expect("missing JSON diagnostic on non-zero exit");
        for f in d["backtrace"].as_array().into_iter().flatten() {
            let at = |k: &str| f[k].as_u64().unwrap() as usize;
            backtrace_sites.push((at("line"), at("column")));
        }
        let frames = d["backtrace"]
            .as_array()
            .map(|frames| {
                frames
                    .iter()
                    .map(|f| f["function"].as_str().unwrap().to_owned())
                    .collect()
            })
            .unwrap_or_default();
        (
            Some(d["code"].as_str().unwrap().to_owned()),
            Some((
                d["span"]["startByte"].as_u64().unwrap() as usize,
                d["span"]["endByte"].as_u64().unwrap() as usize,
            )),
            Some(d["message"].as_str().unwrap().to_owned()),
            frames,
        )
    };

    (
        NativeRunOutcome {
            stdout,
            counts,
            error_code,
            error_span,
            error_message,
            backtrace: None,
            backtrace_functions,
            backtrace_sites,
        },
        text_bytes,
        obj_bytes.len(),
    )
}

/// Runs the Legacy Interpreter. Stdout written before a runtime trap (e.g. by
/// `defer` blocks during unwinding) is kept alongside the trap diagnostic.
fn run_interpreter(src: &str) -> (String, Result<(), Diagnostic>) {
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let mut output = Vec::new();
    let res = checked.run(&mut output).map(|_| ());
    (String::from_utf8(output).unwrap(), res)
}

/// Assert that Interpreter, JIT, and AOT agree across all 4 `NativeOptConfig`
/// combinations (`none`, `option-repr`, `simd`, `all`) on stdout, exit status,
/// trap diagnostic code/message/UTF-8 byte span, and `jit.counts == aot.counts`.
/// Returns `[(config, counts)]`.
fn assert_differential_all_configs(src: &str) -> Vec<(NativeOptConfig, Counts)> {
    let (interp_out, interp) = run_interpreter(src);
    let mut results = Vec::with_capacity(ALL_CONFIGS.len());
    for config in ALL_CONFIGS {
        let (jit_out, _, _) = run_jit(src, config);
        let (aot_out, _, _) = run_aot(src, config);
        assert_eq!(
            jit_out.counts.alloc_count, aot_out.counts.alloc_count,
            "JIT vs AOT alloc_count mismatch under {config:?}"
        );
        assert_eq!(
            jit_out.counts.free_count, aot_out.counts.free_count,
            "JIT vs AOT free_count mismatch under {config:?}"
        );
        // RC elision (ADR 0287) runs under every representation config: both
        // backends must perform the same reference count traffic, and every
        // allocation or retain must be matched by exactly one release.
        assert_eq!(
            (jit_out.counts.retain_count, jit_out.counts.release_count),
            (aot_out.counts.retain_count, aot_out.counts.release_count),
            "JIT vs AOT retain/release mismatch under {config:?}"
        );
        assert_eq!(
            jit_out.counts.alloc_count + jit_out.counts.retain_count,
            jit_out.counts.release_count,
            "unbalanced reference counts under {config:?}: {:?}",
            jit_out.counts
        );
        assert_eq!(
            jit_out.stdout, aot_out.stdout,
            "JIT vs AOT stdout mismatch under {config:?}"
        );
        // Stdout is compared on success *and* on failure, so output produced
        // before a trap (`defer` during unwinding) must agree too.
        assert_eq!(
            jit_out.stdout, interp_out,
            "Interpreter vs Native stdout mismatch under {config:?} (result {interp:?})"
        );
        assert_eq!(
            (
                &jit_out.error_code,
                jit_out.error_span,
                &jit_out.error_message
            ),
            (
                &aot_out.error_code,
                aot_out.error_span,
                &aot_out.error_message
            ),
            "JIT vs AOT diagnostic mismatch under {config:?}"
        );
        match &interp {
            Ok(()) => {
                assert!(
                    jit_out.error_code.is_none(),
                    "unexpected Native trap {:?} under {config:?}",
                    jit_out
                );
            }
            Err(d) => {
                assert_eq!(
                    jit_out.error_code.as_deref(),
                    Some(d.code),
                    "trap code mismatch under {config:?}"
                );
                assert_eq!(
                    jit_out.error_span,
                    Some((d.span.start, d.span.end)),
                    "trap span mismatch under {config:?}"
                );
                assert_eq!(
                    jit_out.error_message.as_deref(),
                    Some(d.message.as_str()),
                    "trap message mismatch under {config:?}"
                );
                assert_eq!(
                    jit_out.backtrace.as_ref(),
                    d.backtrace.as_deref(),
                    "trap backtrace mismatch under {config:?}"
                );
                if !aot_out.backtrace_functions.is_empty() {
                    assert_eq!(
                        aot_out.backtrace_functions, jit_out.backtrace_functions,
                        "JIT vs AOT backtrace mismatch under {config:?}"
                    );
                }
            }
        }
        results.push((config, jit_out.counts));
    }
    results
}

// ============================================================================
// Entry checks of inlined scalar leaves (Issue #896)
// ============================================================================

/// `calls` entry checks in one straight-line region, `depth` frames down.
fn leaves(calls: usize, depth: usize) -> String {
    let body = "  x = leaf(x, 1)\n".repeat(calls);
    format!(
        r#"
fn leaf(x: Int, k: Int) -> Int {{
  if k == 1 {{ return x ^ 17 }} else {{ return x + k }}
}}
fn mix(seed: Int) -> Int {{
  let mut x = seed
{body}  x
}}
fn down(n: Int) -> Int {{ if n == 0 {{ mix(n) }} else {{ down(n - 1) }} }}
fn main() effects {{ Console }} {{
  defer {{ println("done") }}
  println(down({depth}))
}}
"#
    )
}

// Only an AOT image publishes a limit, so only there the entry test passes and
// the other checks of the region are skipped. The JIT always takes the runtime
// entry of each check.
#[test]
fn shared_entry_tests_keep_the_exact_depth_boundary() {
    // `main`, `down` for each n, `mix`, then `leaf`.
    let depth = |deepest: usize| deepest - 4;
    for (deepest, calls) in [
        (CALL_DEPTH_LIMIT - 1, 48),
        (CALL_DEPTH_LIMIT, 48),
        (CALL_DEPTH_LIMIT + 1, 48),
        // Now `mix` itself is one too deep.
        (CALL_DEPTH_LIMIT + 2, 48),
    ] {
        let src = leaves(calls, depth(deepest));
        let config = NativeOptConfig::all();
        let run = || (run_interpreter(&src), run_jit(&src, config).0);
        let ((out, expected), jit) = std::thread::scope(|s| {
            std::thread::Builder::new()
                .stack_size(64 << 20)
                .spawn_scoped(s, run)
                .unwrap()
                .join()
                .unwrap()
        });
        let aot = run_aot(&src, config).0;
        assert_eq!((&jit.stdout, &aot.stdout), (&out, &out), "{deepest}");
        assert_eq!(expected.is_ok(), deepest <= CALL_DEPTH_LIMIT, "{deepest}");
        let Err(d) = expected else {
            assert_eq!((jit.error_code, aot.error_code), (None, None), "{deepest}");
            continue;
        };
        assert_eq!(d.code, "SHK-R005");
        for native in [&jit, &aot] {
            assert_eq!(native.error_code.as_deref(), Some(d.code));
            assert_eq!(native.error_span, Some((d.span.start, d.span.end)));
            assert_eq!(native.error_message.as_deref(), Some(d.message.as_str()));
        }
        let trace = d.backtrace.unwrap();
        assert_eq!(jit.backtrace.as_ref(), Some(&*trace));
        // Innermost first: the first call of the region is the one that fails.
        let callee = if deepest > CALL_DEPTH_LIMIT + 1 {
            "mix"
        } else {
            "leaf"
        };
        assert_eq!(trace.frames[0].function, callee);
        for (k, frame) in trace.frames.iter().enumerate().take(8) {
            assert_eq!(aot.backtrace_functions[k], frame.function);
            if k > 0 {
                let site = line_column(&src, frame.span.start);
                assert_eq!(aot.backtrace_sites[k], site, "{deepest} {k}");
            }
        }
    }
}

#[test]
fn shared_entry_tests_observe_a_deadline() {
    let src = leaves(48, 0).replace(
        "println(down(0))",
        "let mut s = 0\n  while s >= 0 { s = mix(s) }\n  println(s)",
    );
    let (run, _, _) = run_aot_for(&src, NativeOptConfig::all(), Some(20));
    assert_eq!(run.error_code.as_deref(), Some("SHK-R009"), "{run:?}");
    assert_eq!(run.stdout, "done\n");
    // A deadline that is far away changes nothing but the path taken.
    let src = leaves(48, 5);
    let [slow, fast] =
        [Some(600_000), None].map(|ms| run_aot_for(&src, NativeOptConfig::all(), ms).0);
    assert_eq!((slow.error_code, &slow.stdout), (None, &fast.stdout));
}

// ============================================================================
// Part 1: Native `Option` / `Result` Representation & Allocation Tests
// ============================================================================

#[test]
fn option_scalar_and_result_scalar_run_with_zero_heap_allocations() {
    let src = r#"
fn find_even(limit: Int) -> Option[Int] {
  let mut i = 1
  while i <= limit {
    if i % 4 == 0 { return Some(i * 10) }
    i = i + 1
  }
  None
}

fn toggle(flag: Bool) -> Option[Bool] {
  if flag { Some(!flag) } else { None }
}

fn step_calc(x: Int) -> Result[Int, Int] {
  if x < 0 { Err(x) } else { Ok(x + 5) }
}

fn chain_calc(a: Int, b: Int) -> Result[Int, Int] {
  let x = step_calc(a)?
  let y = step_calc(b)?
  Ok(x + y)
}

fn flag_result(ok: Bool) -> Result[Int, Bool] {
  if ok { Ok(77) } else { Err(false) }
}

fn main() effects { Console } {
  let mut total = 0
  let mut k = 0
  while k < 50 {
    match find_even(k % 6) {
      Some(v) => { total = total + v },
      None => { total = total + 1 },
    }
    match toggle(k % 2 == 0) {
      Some(b) => if b { total = total + 2 } else { total = total + 3 },
      None => { total = total + 4 },
    }
    match chain_calc(k - 10, k - 25) {
      Ok(v) => { total = total + v },
      Err(e) => { total = total - e },
    }
    match flag_result(k % 3 == 0) {
      Ok(v) => { total = total + v },
      Err(b) => if !b { total = total + 1 } else { () },
    }
    k = k + 1
  }
  println(total)
  println(Some(42))
  println(toggle(true))
  println(toggle(false))
  println(chain_calc(3, 4))
  println(chain_calc(3, -9))
}
"#;

    let counts = assert_differential_all_configs(src);
    let disabled = counts
        .iter()
        .find(|(c, _)| !c.option_repr && !c.simd)
        .unwrap()
        .1;
    let enabled = counts
        .iter()
        .find(|(c, _)| c.option_repr && !c.simd)
        .unwrap()
        .1;
    assert!(
        // The matches consume their constructors even with option-repr off.
        // Only the four nonempty wrappers printed after the loop escape.
        disabled.alloc_count + disabled.reuse_hit_count == 4,
        "boxed baseline must allocate Option/Result wrappers, got {disabled:?}"
    );
    assert_eq!(
        enabled.alloc_count, 0,
        "option-repr must achieve 0 heap allocations on Option[Int]/Option[Bool]/Result[Int,Int]/Result[Int,Bool]"
    );
}

#[test]
fn option_niche_elides_outer_box_for_string_array_and_struct() {
    let src = r#"
struct Pair { label: String, nums: Array[Int] }

fn pick_str(xs: Array[String], idx: Int) -> Option[String] {
  if idx >= 0 && idx < xs.len() { Some(xs[idx]) } else { None }
}

fn pick_arr(flag: Bool, xs: Array[Int]) -> Option[Array[Int]] {
  if flag { Some(xs) } else { None }
}

fn pick_pair(flag: Bool, p: Pair) -> Option[Pair] {
  if flag { Some(p) } else { None }
}

fn main() effects { Console } {
  let words = ["式", "ネイティブ"]
  let nums = [10, 20, 30]
  let pair = Pair { label: "ok", nums: [7, 8] }

  let mut acc = 0
  let mut i = 0
  while i < 40 {
    match pick_str(words, i % 3) {
      Some(s) => { acc = acc + s.len() },
      None => { acc = acc + 1 },
    }
    match pick_arr(i % 2 == 0, nums) {
      Some(a) => { acc = acc + a[0] },
      None => { acc = acc + 2 },
    }
    match pick_pair(i % 4 == 0, pair) {
      Some(p) => { acc = acc + p.nums[1] },
      None => { acc = acc + 3 },
    }
    i = i + 1
  }
  println(acc)
  println(pick_str(words, 0))
  println(pick_str(words, 9))
  println(pick_arr(true, nums))
  println(pick_arr(false, nums))
  println([pick_str(words, 1), pick_str(words, 5)])
}
"#;

    let counts = assert_differential_all_configs(src);
    let disabled = counts
        .iter()
        .find(|(c, _)| !c.option_repr && !c.simd)
        .unwrap()
        .1;
    let enabled = counts
        .iter()
        .find(|(c, _)| c.option_repr && !c.simd)
        .unwrap()
        .1;
    // Only words, nums, [7, 8], pair and the final printed array allocate.
    assert_eq!(
        enabled.alloc_count, 5,
        "NicheOption must allocate 0 outer Option boxes across all 120 loop lookups + 6 prints"
    );
    assert!(
        // The string and array matches forward their payloads. Keep the
        // depth check for ten Some(Pair) values and three escaping boxes.
        disabled.alloc_count == enabled.alloc_count + 13,
        "only Some needs a box: disabled={disabled:?}, enabled={enabled:?}"
    );
}

#[test]
fn nested_option_preserves_none_vs_some_none_vs_some_some_and_cow() {
    let src = r#"
fn classify_int(x: Option[Option[Int]]) -> Int {
  match x {
    None => 100,
    Some(None) => 200,
    Some(Some(v)) => 300 + v,
  }
}

fn classify_str(x: Option[Option[String]]) -> String {
  match x {
    None => "outer-none",
    Some(None) => "inner-none",
    Some(Some(s)) => s,
  }
}

fn main() effects { Console } {
  let a: Option[Option[Int]] = None
  let b: Option[Option[Int]] = Some(None)
  let c: Option[Option[Int]] = Some(Some(7))
  println(a)
  println(b)
  println(c)
  println(classify_int(a))
  println(classify_int(b))
  println(classify_int(c))

  let s0: Option[Option[String]] = None
  let s1: Option[Option[String]] = Some(None)
  let s2: Option[Option[String]] = Some(Some("式"))
  println(s0)
  println(s1)
  println(s2)
  println(classify_str(s0))
  println(classify_str(s1))
  println(classify_str(s2))

  // Verify COW uniqueness when an Array is shared with NicheOption Some(arr).
  let mut arr = [1, 2, 3]
  let saved = Some(arr)
  arr[0] = 99
  println(arr)
  println(saved)
}
"#;

    let counts = assert_differential_all_configs(src);
    let disabled = counts
        .iter()
        .find(|(c, _)| !c.option_repr && !c.simd)
        .unwrap()
        .1;
    let enabled = counts
        .iter()
        .find(|(c, _)| c.option_repr && !c.simd)
        .unwrap()
        .1;
    assert!(
        enabled.alloc_count < disabled.alloc_count,
        "inner Option[Int] and Option[String] elide inner boxes while outer Option[Option[..]] stays safely boxed"
    );
}

#[test]
fn result_int_string_try_propagation_defer_errdefer_and_unwind() {
    let src = r#"
fn parse_pos(x: Int) -> Result[Int, String] {
  if x > 0 { Ok(x * 3) } else { Err("non-positive") }
}

fn run_job(a: Int, b: Int) -> Result[Int, String] effects { Console } {
  defer { println("defer-job") }
  errdefer { println("errdefer-job") }
  let u = parse_pos(a)?
  let v = parse_pos(b)?
  Ok(u + v)
}

fn main() effects { Console } {
  let mut sum = 0
  let mut i = 1
  while i <= 25 {
    match parse_pos(i) {
      Ok(v) => { sum = sum + v },
      Err(msg) => println(msg),
    }
    i = i + 1
  }
  println(sum)
  println(run_job(4, 5))
  println(run_job(4, -1))
}
"#;

    let counts = assert_differential_all_configs(src);
    let disabled = counts
        .iter()
        .find(|(c, _)| !c.option_repr && !c.simd)
        .unwrap()
        .1;
    let enabled = counts
        .iter()
        .find(|(c, _)| c.option_repr && !c.simd)
        .unwrap()
        .1;
    // The error and cleanup literals also use static owners.
    assert_eq!(enabled.alloc_count, 0);
    // Only the two printed results escape the matches and ? operators.
    assert_eq!(disabled.alloc_count + disabled.reuse_hit_count, 2);
}

#[test]
fn verifier_certifies_repr_plan_invariants_in_both_modes() {
    let src = r#"
struct Boxed { x: Int }
fn f(a: Option[Int], b: Option[String], c: Option[Option[Int]], d: Result[Int, Int], e: Result[Int, String], g: Option[Boxed]) -> Option[Bool] {
  Some(true)
}
fn main() { () }
"#;
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let core = ir::lower_checked_to_core(&checked).unwrap();
    let verified = ir::verify(&core).unwrap();

    let plan_off = native_abi::lower_with(&verified, false).unwrap();
    native_abi::verify_repr_plan(&verified, &plan_off, false).unwrap();
    assert!(
        native_abi::verify_repr_plan(&verified, &plan_off, true).is_err(),
        "boxed plan must fail option_repr=true representation verification"
    );

    let plan_on = native_abi::lower_with(&verified, true).unwrap();
    native_abi::verify_repr_plan(&verified, &plan_on, true).unwrap();
    assert!(
        native_abi::verify_repr_plan(&verified, &plan_on, false).is_err(),
        "unboxed plan must fail option_repr=false representation verification"
    );

    let f_vals = &plan_on.functions[0].values;
    let params = &core.functions[0].blocks[0].params;
    assert_eq!(f_vals[&params[0].id], Repr::InlineOption(Some(Scalar::I64)));
    assert_eq!(f_vals[&params[1].id], Repr::NicheOption);
    assert_eq!(f_vals[&params[2].id], Repr::BoxedAdt);
    assert_eq!(f_vals[&params[3].id], Repr::InlineResult(Some(Scalar::I64)));
    assert_eq!(f_vals[&params[4].id], Repr::UnboxedResult);
    assert_eq!(f_vals[&params[5].id], Repr::NicheOption);
}

// ============================================================================
// Part 2: Cranelift `I64X2` SIMD Vectorization Differential & Edge-Case Tests
// ============================================================================

#[test]
fn simd_empty_singleton_odd_remainders_views_and_extremes() {
    let src = r#"
fn sum_while(xs: Array[Int]) -> Int {
  let mut i = 0
  let mut acc = 0
  while i < xs.len() {
    acc = acc + xs[i]
    i = i + 1
  }
  acc
}

fn sum_for(xs: Array[Int]) -> Int {
  let mut acc = 0
  for i in 0..<xs.len() {
    acc = acc + xs[i]
  }
  acc
}

fn sum_slice(local xs: Slice[Int], init: Int) -> Int {
  let mut acc = init
  for i in 0..<xs.len() {
    acc = xs[i] + acc
  }
  acc
}

fn build_range(n: Int) -> Array[Int] {
  let mut out: Array[Int] = []
  let mut i = 1
  while i <= n {
    let v = if i % 3 == 0 { -i } else { i }
    out = out.push(v)
    i = i + 1
  }
  out
}

fn main() effects { Console } {
  let empty: Array[Int] = []
  let one = [10]
  let neg_one = [-42]
  let three = [1, 2, 3]
  let seventeen = build_range(17)
  let large_odd = build_range(1025)

  // Non-associative intermediate extremes that do NOT overflow sequentially:
  let alternating = [Int.MAX, -Int.MAX, Int.MAX, -Int.MAX, 7]
  let min_max = [Int.MIN, Int.MAX, -1, 2]
  let reach_min = [Int.MIN + 1, -1]

  for xs in [empty, one, neg_one, three, seventeen, large_odd, alternating, min_max, reach_min] {
    let a = sum_while(xs)
    let b = sum_for(xs)
    let c = sum_slice(xs.as_slice(), 0)
    assert a == b
    assert b == c
    println(a)
  }

  // Interior slices with empty, singleton, odd, and even lengths:
  println(sum_slice(seventeen.view(5, 5), 100))
  println(sum_slice(seventeen.view(5, 6), 100))
  println(sum_slice(seventeen.view(2, 15), -50))
}
"#;

    // `for xs in [...]` is outside the Core subset, so test individual calls explicitly:
    let core_src = src.replace(
        r#"  for xs in [empty, one, neg_one, three, seventeen, large_odd, alternating, min_max, reach_min] {
    let a = sum_while(xs)
    let b = sum_for(xs)
    let c = sum_slice(xs.as_slice(), 0)
    assert a == b
    assert b == c
    println(a)
  }"#,
        r#"  println(sum_while(empty))
  println(sum_for(empty))
  println(sum_slice(empty.as_slice(), 0))
  println(sum_while(one))
  println(sum_for(one))
  println(sum_while(neg_one))
  println(sum_for(three))
  println(sum_while(seventeen))
  println(sum_for(seventeen))
  println(sum_while(large_odd))
  println(sum_for(large_odd))
  println(sum_slice(large_odd.as_slice(), 0))
  println(sum_while(alternating))
  println(sum_for(alternating))
  println(sum_while(min_max))
  println(sum_for(min_max))
  println(sum_while(reach_min))
  println(sum_for(reach_min))"#,
    );

    let (_, simd_off_loops, _) = run_jit(&core_src, NativeOptConfig::none());
    let (_, simd_on_loops, _) = run_jit(
        &core_src,
        NativeOptConfig {
            option_repr: true,
            simd: true,
            ..NativeOptConfig::default()
        },
    );
    assert_eq!(simd_off_loops, 0);
    assert_eq!(
        simd_on_loops, 3,
        "sum_while, sum_for, and sum_slice must all vectorize with I64X2"
    );

    assert_differential_all_configs(&core_src);
}

#[test]
fn simd_overflow_and_bounds_preserve_exact_span_index_and_defer_state() {
    let cases = [
        // 1. Mid-array Lane-1 non-associative overflow (`[Int.MAX, 1, -1, 0]` MUST trap at i=1!).
        r#"
fn sum(xs: Array[Int]) -> Int {
  let mut acc = 0
  for i in 0..<xs.len() {
    acc = acc + xs[i]
  }
  acc
}
fn main() effects { Console } {
  println(sum([Int.MAX, 1, -1, 0]))
}
"#,
        // 2. Mid-array Lane-0 overflow with `defer` printing exact `i` and `acc` at failure!
        r#"
fn sum_traced(xs: Array[Int]) -> Int effects { Console } {
  let mut i = 0
  let mut acc = 0
  defer {
    println(i)
    println(acc)
  }
  while i < xs.len() {
    acc = acc + xs[i]
    i = i + 1
  }
  acc
}
fn main() effects { Console } {
  println(sum_traced([10, 20, Int.MAX, 1, 2]))
}
"#,
        // 3. Odd-tail remainder overflow (`len = 3`, overflows on final element index 2).
        r#"
fn sum_tail(xs: Array[Int]) -> Int effects { Console } {
  let mut i = 0
  let mut acc = 0
  defer {
    println(i)
    println(acc)
  }
  while i < xs.len() {
    acc = acc + xs[i]
    i = i + 1
  }
  acc
}
fn main() effects { Console } {
  println(sum_tail([1, 2, Int.MAX]))
}
"#,
        // 4. Signed 64-bit negative underflow (`Int.MIN + -1`).
        r#"
fn sum_neg(xs: Array[Int]) -> Int {
  let mut acc = 0
  for i in 0..<xs.len() {
    acc = acc + xs[i]
  }
  acc
}
fn main() effects { Console } {
  println(sum_neg([Int.MIN, -1, 10, 20]))
}
"#,
        // 5. Singleton overflow (`len = 1`, `init = 1`, `xs = [Int.MAX]`).
        r#"
fn sum_from(xs: Array[Int], init: Int) -> Int {
  let mut acc = init
  for i in 0..<xs.len() {
    acc = acc + xs[i]
  }
  acc
}
fn main() effects { Console } {
  println(sum_from([Int.MAX], 1))
}
"#,
        // 6. Negative initial index (`i = -1 < xs.len()`) must trap with `SHK-R007`, not enter SIMD!
        r#"
fn bad_start(xs: Array[Int]) -> Int {
  let mut i = -1
  let mut acc = 0
  while i < xs.len() {
    acc = acc + xs[i]
    i = i + 1
  }
  acc
}
fn main() effects { Console } {
  println(bad_start([1, 2, 3, 4]))
}
"#,
    ];

    for (idx, src) in cases.iter().enumerate() {
        let (_, loops, _) = run_jit(src, NativeOptConfig::all());
        assert_eq!(loops, 1, "case {idx} must trigger SIMD recognizer");
        assert_differential_all_configs(src);
    }
}

#[test]
fn native_opt_config_parsing_and_isolated_env_subprocesses() {
    const WORKER_ENV: &str = "SHIKI_TEST_NATIVE_OPT_WORKER";
    if let Ok(mode) = std::env::var(WORKER_ENV) {
        let ast =
            parse("fn f(x: Int) -> Option[Int] { Some(x) }\nfn main() { let _ = f(1) }").unwrap();
        let checked = check(&ast).unwrap();
        match mode.as_str() {
            "default" => {
                let cfg = NativeOptConfig::from_env().unwrap();
                assert_eq!(cfg, NativeOptConfig::default());
                assert!(jit::compile(&checked).is_ok());
            }
            "disable_all" => {
                let cfg = NativeOptConfig::from_env().unwrap();
                assert_eq!(cfg, NativeOptConfig::none());
                assert!(jit::compile(&checked).is_ok());
            }
            "enable_simd" => {
                let cfg = NativeOptConfig::from_env().unwrap();
                assert!(cfg.simd);
                assert!(jit::compile(&checked).is_ok());
            }
            "invalid" => {
                assert!(NativeOptConfig::from_env().is_err());
                match jit::compile(&checked) {
                    Err(jit::Rejection::Unsupported(u)) => {
                        assert_eq!(u.feature, "invalid SHIKI_NATIVE_OPT_DISABLE");
                    }
                    other => panic!(
                        "expected invalid SHIKI_NATIVE_OPT_DISABLE, got {:?}",
                        other.err()
                    ),
                }
            }
            other => panic!("unknown worker mode {other}"),
        }
        return;
    }

    assert_eq!(NATIVE_OPT_DISABLE_ENV, "SHIKI_NATIVE_OPT_DISABLE");
    assert_eq!(NATIVE_OPT_ENABLE_ENV, "SHIKI_NATIVE_OPT_ENABLE");
    assert_eq!(
        NativeOptConfig::from_lists(Some("simd"), Some("option-repr")).unwrap(),
        NativeOptConfig {
            option_repr: false,
            simd: true,
            ..NativeOptConfig::default()
        }
    );
    assert_eq!(
        NativeOptConfig::from_lists(Some("all"), Some("simd")).unwrap(),
        NativeOptConfig {
            option_repr: true,
            simd: false,
            ..NativeOptConfig::default()
        }
    );
    assert_eq!(
        NativeOptConfig::from_disable_list("all").unwrap(),
        NativeOptConfig::none()
    );
    assert!(NativeOptConfig::from_disable_list("bogus-pass").is_err());
    for pass in NativeOptPass::ALL {
        let cfg = NativeOptConfig::all().disable(pass);
        assert!(!cfg.is_enabled(pass));
    }

    let exe = std::env::current_exe().unwrap();
    for (mode, enable, disable) in [
        ("default", None, None),
        ("disable_all", None, Some("all")),
        ("enable_simd", Some("simd"), None),
        ("invalid", None, Some("not-a-pass")),
    ] {
        let mut cmd = Command::new(&exe);
        cmd.args([
            "--exact",
            "native_opt_config_parsing_and_isolated_env_subprocesses",
            "--nocapture",
        ])
        .env(WORKER_ENV, mode)
        .env_remove(NATIVE_OPT_DISABLE_ENV)
        .env_remove(NATIVE_OPT_ENABLE_ENV);
        if let Some(e) = enable {
            cmd.env(NATIVE_OPT_ENABLE_ENV, e);
        }
        if let Some(d) = disable {
            cmd.env(NATIVE_OPT_DISABLE_ENV, d);
        }
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "worker {mode} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

// ============================================================================
// Empirical Benchmark Harness (`cargo test --test native_opt_repr_simd -- --ignored --nocapture`)
// ============================================================================

fn bench_jit_us(
    src: &str,
    config: NativeOptConfig,
    warm_runs: usize,
) -> (f64, f64, Counts, usize, usize, usize) {
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let compiled = jit::compile_with_config(&checked, config).unwrap();
    let obj_bytes = native_codegen::object_with_config(&checked, config, |frames, sites| {
        build_source_table("bench.shiki", src, frames, sites)
    })
    .unwrap();
    let parsed_obj = object::File::parse(obj_bytes.as_slice()).unwrap();
    let text_bytes: usize = parsed_obj
        .sections()
        .filter(|s| s.kind() == object::SectionKind::Text)
        .map(|s| s.size() as usize)
        .sum();

    let main = compiled.function("main").unwrap();
    let mut counts = Counts::default();
    // 2 warmup calls
    for _ in 0..2 {
        compiled.call_counted(main, None, &mut counts).unwrap();
    }
    let mut samples = Vec::with_capacity(warm_runs);
    for _ in 0..warm_runs {
        let t0 = Instant::now();
        compiled.call_counted(main, None, &mut counts).unwrap();
        samples.push(t0.elapsed().as_secs_f64() * 1e6);
    }
    samples.sort_by(f64::total_cmp);
    let median = samples[samples.len() / 2];
    let p95 = samples[((samples.len() as f64 * 0.95).ceil() as usize).clamp(1, samples.len()) - 1];
    (
        median,
        p95,
        counts,
        compiled.clif().len(),
        text_bytes,
        obj_bytes.len(),
    )
}

#[test]
#[ignore = "empirical benchmark suite for ADR 0285; run with --ignored --nocapture"]
fn measure_option_result_and_simd_benchmarks() {
    let opt_int_bench = r#"
fn step_opt(i: Int) -> Option[Int] {
  if i % 5 == 0 { None } else { Some(i * 3) }
}
fn main() {
  let mut total = 0
  let mut i = 0
  while i < 10000 {
    match step_opt(i) {
      Some(v) => { total = total + v },
      None => { total = total + 1 },
    }
    i = i + 1
  }
  assert total > 0
}
"#;

    let res_try_bench = r#"
fn check_a(i: Int) -> Result[Int, Int] {
  if i % 7 == 0 { Err(i) } else { Ok(i + 1) }
}
fn check_b(i: Int) -> Result[Int, Int] {
  let v = check_a(i)?
  Ok(v * 2)
}
fn main() {
  let mut total = 0
  let mut i = 0
  while i < 10000 {
    match check_b(i) {
      Ok(v) => { total = total + v },
      Err(e) => { total = total - e },
    }
    i = i + 1
  }
  assert total != 0
}
"#;

    let opt_str_bench = r#"
fn lookup(xs: Array[String], i: Int) -> Option[String] {
  if i < xs.len() { Some(xs[i]) } else { None }
}
fn main() {
  let xs = ["alpha", "beta", "gamma", "delta"]
  let mut total = 0
  let mut i = 0
  while i < 10000 {
    match lookup(xs, i % 5) {
      Some(s) => { total = total + s.len() },
      None => { total = total + 1 },
    }
    i = i + 1
  }
  assert total > 0
}
"#;

    let res_mixed_bench = r#"
fn validate(i: Int, bad: String) -> Result[Int, String] {
  if i % 10 == 0 { Err(bad) } else { Ok(i * 2) }
}
fn main() {
  let err_msg = "invalid"
  let mut total = 0
  let mut i = 0
  while i < 10000 {
    match validate(i, err_msg) {
      Ok(v) => { total = total + v },
      Err(s) => { total = total + s.len() },
    }
    i = i + 1
  }
  assert total > 0
}
"#;

    println!(
        "\n=== PART 1: Option / Result Representation Benchmark (simd=false, 21 warm runs) ==="
    );
    println!(
        "| Workload | Mode | Median (us) | P95 (us) | alloc_count | free_count | .text (B) | .o (B) |"
    );
    println!("| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |");
    for (name, src) in [
        ("Option[Int] x10k", opt_int_bench),
        ("Result[Int,Int] `?` x10k", res_try_bench),
        ("Option[String] niche x10k", opt_str_bench),
        ("Result[Int,String] x10k", res_mixed_bench),
    ] {
        for (label, cfg) in [
            (
                "boxed (off)",
                NativeOptConfig {
                    option_repr: false,
                    simd: false,
                    ..NativeOptConfig::default()
                },
            ),
            (
                "option-repr (on)",
                NativeOptConfig {
                    option_repr: true,
                    simd: false,
                    ..NativeOptConfig::default()
                },
            ),
        ] {
            let (med, p95, counts, _clif, text_b, obj_b) = bench_jit_us(src, cfg, 21);
            println!(
                "| {name} | {label} | {med:.1} | {p95:.1} | {} | {} | {text_b} | {obj_b} |",
                counts.alloc_count, counts.free_count
            );
        }
    }

    println!("\n=== PART 2: Cranelift I64X2 SIMD Reduction Candidate Benchmark (21 warm runs) ===");
    println!(
        "| Array len x reps | Config | Median (us) | P95 (us) | alloc_count | CLIF (B) | .text (B) | .o (B) |"
    );
    println!("| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |");
    for (label_n, n_elems, reps) in [
        ("N=0 (empty) x2000", 0usize, 2000usize),
        ("N=1 (singleton) x2000", 1, 2000),
        ("N=3 (odd small) x2000", 3, 2000),
        ("N=17 (odd medium) x1000", 17, 1000),
        ("N=64 (even medium) x500", 64, 500),
        ("N=1025 (odd large) x100", 1025, 100),
        ("N=8192 (even large) x25", 8192, 25),
    ] {
        let simd_src = format!(
            r#"
fn sum_seq(xs: Array[Int]) -> Int {{
  let mut i = 0
  let mut acc = 0
  while i < xs.len() {{
    acc = acc + xs[i]
    i = i + 1
  }}
  acc
}}

fn main() {{
  let mut xs: Array[Int] = []
  let mut k = 0
  while k < {n_elems} {{
    xs = xs.push((k % 13) - 6)
    k = k + 1
  }}
  let mut total = 0
  let mut r = 0
  while r < {reps} {{
    total = total + sum_seq(xs)
    r = r + 1
  }}
  assert total > -999999999
}}
"#
        );
        for (cfg_name, cfg, scalar_clif) in [
            ("none (slot-helper)", NativeOptConfig::none(), false),
            (
                "option-repr only",
                NativeOptConfig {
                    option_repr: true,
                    simd: false,
                    ..NativeOptConfig::default()
                },
                false,
            ),
            (
                "scalar-clif (I64 sadd_overflow)",
                NativeOptConfig {
                    option_repr: false,
                    simd: false,
                    ..NativeOptConfig::default()
                },
                true,
            ),
            (
                "simd only (I64X2)",
                NativeOptConfig {
                    option_repr: false,
                    simd: true,
                    ..NativeOptConfig::default()
                },
                false,
            ),
            ("both (option-repr+simd)", NativeOptConfig::all(), false),
        ] {
            let (med, p95, counts, clif_b, text_b, obj_b) = if scalar_clif {
                let ast = parse(&simd_src).unwrap();
                let checked = check(&ast).unwrap();
                let compiled = jit::compile_with_scalar_clif_loop(&checked, false).unwrap();
                let obj_bytes = native_codegen::object_with_scalar_clif_loop(
                    &checked,
                    false,
                    |frames, sites| build_source_table("bench.shiki", &simd_src, frames, sites),
                )
                .unwrap();
                let parsed_obj = object::File::parse(obj_bytes.as_slice()).unwrap();
                let text_bytes: usize = parsed_obj
                    .sections()
                    .filter(|s| s.kind() == object::SectionKind::Text)
                    .map(|s| s.size() as usize)
                    .sum();
                let main = compiled.function("main").unwrap();
                let mut counts = Counts::default();
                for _ in 0..2 {
                    compiled.call_counted(main, None, &mut counts).unwrap();
                }
                let mut samples = Vec::with_capacity(21);
                for _ in 0..21 {
                    let t0 = Instant::now();
                    compiled.call_counted(main, None, &mut counts).unwrap();
                    samples.push(t0.elapsed().as_secs_f64() * 1e6);
                }
                samples.sort_by(f64::total_cmp);
                (
                    samples[samples.len() / 2],
                    samples[((samples.len() as f64 * 0.95).ceil() as usize)
                        .clamp(1, samples.len())
                        - 1],
                    counts,
                    compiled.clif().len(),
                    text_bytes,
                    obj_bytes.len(),
                )
            } else {
                bench_jit_us(&simd_src, cfg, 21)
            };
            println!(
                "| {label_n} | {cfg_name} | {med:.1} | {p95:.1} | {} | {clif_b} | {text_b} | {obj_b} |",
                counts.alloc_count
            );
        }
    }
}

#[test]
fn simd_wrap_back_overflow_traps_on_lane0_with_exact_defer_state() {
    // Lane 0 overflows (`Int.MAX + 1`) while lane 1 (`(Int.MAX + 1) + -2`)
    // would wrap back into range: a lane-1-only or final-sum check would miss
    // the trap. Both `I64X2` and scalar execution must stop at `i = 0`.
    let src = r#"
fn sum_wrap(xs: Array[Int], init: Int) -> Int effects { Console } {
  let mut i = 0
  let mut acc = init
  defer {
    println((i, acc))
  }
  while i < xs.len() {
    acc = acc + xs[i]
    i = i + 1
  }
  acc
}
fn main() effects { Console } {
  println(sum_wrap([1, -2], Int.MAX))
}
"#;
    let (_, loops, _) = run_jit(src, NativeOptConfig::all());
    assert_eq!(loops, 1, "wrap-back loop must be SIMD-lowered");
    let (interp_out, interp) = run_interpreter(src);
    let d = interp.expect_err("interpreter must trap on lane-0 overflow");
    let expected_stdout = format!("(0, {})\n", i64::MAX);
    assert_eq!(interp_out, expected_stdout);
    assert_eq!(d.code, "SHK-R001");
    assert_eq!(&src[d.span.start..d.span.end], "acc + xs[i]");
    // Parity with the interpreter (stdout incl. defer output, code, message,
    // span, backtrace) under SIMD OFF and ON, JIT and AOT.
    assert_differential_all_configs(src);
    for config in ALL_CONFIGS {
        let (jit, _, _) = run_jit(src, config);
        let (aot, _, _) = run_aot(src, config);
        for (what, out) in [("JIT", &jit), ("AOT", &aot)] {
            assert_eq!(out.stdout, expected_stdout, "{what} {config:?}");
            assert_eq!(
                out.error_code.as_deref(),
                Some("SHK-R001"),
                "{what} {config:?}"
            );
            assert_eq!(
                out.error_span,
                Some((d.span.start, d.span.end)),
                "{what} {config:?}"
            );
        }
    }
}

fn node_chain(nodes: usize, wrap_top: bool) -> String {
    format!(
        r#"
struct Node {{ next: Option[Node] }}
fn main() effects {{ Console }} {{
  let mut node = Node {{ next: None }}
  let mut i = 1
  while i < {nodes} {{
    node = Node {{ next: Some(node) }}
    i = i + 1
  }}
  {top}
  println("built")
}}
"#,
        top = if wrap_top { "let top = Some(node)" } else { "" }
    )
}

#[test]
fn recursive_niche_option_depth_boundary_matches_interpreter() {
    // Each `Node { next: Some(_) }` level contributes 2 to the value depth,
    // so a 50,000-node chain is exactly depth 100,000 and one more `Some`
    // makes it 100,001.
    let at_limit = node_chain(50_000, false);
    let over_limit = node_chain(50_000, true);

    let (out, res) = run_interpreter(&at_limit);
    assert!(res.is_ok(), "depth 100,000 must succeed: {res:?}");
    assert_eq!(out, "built\n");

    let (_, res) = run_interpreter(&over_limit);
    let d = res.expect_err("depth 100,001 must trap");
    assert_eq!(d.code, "SHK-R005");
    assert_eq!(d.message, "value depth limit exceeded");
    assert_eq!(&over_limit[d.span.start..d.span.end], "Some(node)");

    // option-repr ON (`NicheOption`) and OFF (boxed), JIT and AOT: same
    // result, code, message and span; `run_jit`/`run_aot` assert that
    // `alloc_count == free_count`.
    for src in [&at_limit, &over_limit] {
        let counts = assert_differential_all_configs(src);
        for (config, c) in counts {
            assert_eq!(c.alloc_count, c.free_count, "{config:?}");
        }
    }
    let plan_repr = |option_repr| {
        let ast = parse(&at_limit).unwrap();
        let checked = check(&ast).unwrap();
        let core = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
        let verified = ir::verify(&core).unwrap();
        let plan = native_abi::lower_with(&verified, option_repr).unwrap();
        plan.functions
            .iter()
            .flat_map(|f| f.values.values().copied())
            .any(|r| r == Repr::NicheOption)
    };
    assert!(
        plan_repr(true),
        "Option[Node] must use NicheOption under option-repr"
    );
    assert!(
        !plan_repr(false),
        "option-repr OFF must not use NicheOption"
    );
}

#[test]
fn simd_rejects_side_effects_foreign_arrays_strides_and_calls() {
    let cases = [
        (
            "Perform inside the loop",
            r#"
fn sum(xs: Array[Int]) -> Int effects { Console } {
  let mut i = 0
  let mut acc = 0
  while i < xs.len() {
    println(i)
    acc = acc + xs[i]
    i = i + 1
  }
  acc
}
fn main() effects { Console } { println(sum([1, 2, 3, 4])) }
"#,
        ),
        (
            "call inside the loop",
            r#"
fn id(x: Int) -> Int { x }
fn sum(xs: Array[Int]) -> Int {
  let mut i = 0
  let mut acc = 0
  while i < xs.len() {
    acc = acc + id(xs[i])
    i = i + 1
  }
  acc
}
fn main() effects { Console } { println(sum([1, 2, 3, 4])) }
"#,
        ),
        (
            "access to a different array than the bound",
            r#"
fn sum(xs: Array[Int], ys: Array[Int]) -> Int {
  let mut i = 0
  let mut acc = 0
  while i < xs.len() {
    acc = acc + ys[i]
    i = i + 1
  }
  acc
}
fn main() effects { Console } { println(sum([1, 2, 3, 4], [5, 6, 7, 8])) }
"#,
        ),
        (
            "non-unit stride",
            r#"
fn sum(xs: Array[Int]) -> Int {
  let mut i = 0
  let mut acc = 0
  while i < xs.len() {
    acc = acc + xs[i]
    i = i + 2
  }
  acc
}
fn main() effects { Console } { println(sum([1, 2, 3, 4, 5])) }
"#,
        ),
    ];
    for (what, src) in cases {
        let (_, loops, _) = run_jit(src, NativeOptConfig::all());
        assert_eq!(loops, 0, "{what}: loop must not be SIMD-lowered");
        assert_differential_all_configs(src);
    }
}

#[test]
fn niche_option_discriminant_uses_payload_kind() {
    let src = r#"
fn pick(flag: Bool, s: String) -> Option[String] { if flag { Some(s) } else { None } }
fn main() effects { Console } {
  // A constant selector is folded before the niche load is emitted.
  for flag in [true, false] {
    match pick(flag, "a") { Some(s) => println(s), None => println("n") }
  }
  println([pick(true, "d"), pick(false, "e")])
}
"#;
    assert_differential_all_configs(src);
    let clif = |option_repr| {
        let ast = parse(src).unwrap();
        let checked = check(&ast).unwrap();
        let config = NativeOptConfig {
            option_repr,
            simd: false,
            ..NativeOptConfig::default()
        };
        // Inspect the layout of a materialized Option. With SROA, neither
        // of these two switches needs to load a discriminant.
        let mut core = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
        let opt = ir::opt::OptConfig::all().disable(ir::opt::OptPass::EscapeAnalysis);
        let verified = ir::opt::verify_aot(&mut core, &opt).unwrap();
        jit::compile_verified_with_opt(&verified, config, &opt)
            .unwrap()
            .clif()
            .to_owned()
    };
    let on = clif(true);
    let off = clif(false);
    // Op 33 preserves the payload word. Check the Slot load, excluding
    // the unrelated Context.frame loads at the same offset (ADR 0433).
    assert!(on.contains("iconst.i32 33"), "niche constructor op missing");
    let inner_load = |clif: &str| {
        let offset = format!("+{}", shiki_rt::layout::INNER);
        clif.lines()
            .any(|l| l.contains("load.i32 notrap aligned") && l.ends_with(&offset))
    };
    assert!(inner_load(&on), "{on}");
    assert!(!inner_load(&off), "{off}");
    assert!(!on.contains("iconst.i32 -2"));
}

#[test]
fn slots_keep_parallel_loop_arguments_and_numeric_operators_in_ssa() {
    let src = r#"
struct Data { scale: F64, items: Array[Int], name: String }
fn work(d: Data, n: Int) -> F64 {
  let mut x = d.items[0]
  let mut y = d.items[1]
  let mut value = d.scale
  let mut flip = false
  let mut i = 0
  while i < n {
    let tmp = x
    x = y
    y = tmp
    // i += 1 is proven safe by i < n. Exercise checked addition separately.
    let k = ((x * 3 - y + 1) / 3) % 7
    // A power of two divides by a biased shift instead (#812).
    let half = (y - x * 3) / 2
    value = (value + k.to_f64() * d.scale + half.to_f64()) / 2.0
    flip = !flip
    i += 1
  }
  if flip && value < 0.0 { (-value).sqrt() } else { value.abs() }
}
fn main() effects { Console } {
  let d = Data { scale: 0.5, items: [1, 5], name: "mixed" }
  println(work(d, 5))
  println(work(d, 6))
  println(d.name)
}
"#;
    assert_differential_all_configs(src);
    let ast = parse(src).unwrap();
    let checked = check(&ast).unwrap();
    let jit = jit::compile(&checked).unwrap();
    let clif = jit.clif();
    for op in [
        "sadd_overflow",
        "ssub_overflow",
        "smul_overflow",
        "sdiv",
        "srem",
        "sshr",
        "fcvt_from_sint",
        "fadd",
        "fmul",
        "fdiv",
        "fneg",
        "fabs",
        "sqrt",
        "fcmp",
        "brif",
    ] {
        assert!(clif.contains(op), "missing {op}: {clif}");
    }
}

#[test]
fn mixed_checked_traps_match_spans_backtraces_and_release_owners() {
    for (expr, x, y) in [
        ("x + y", "Int.MAX", "1"),
        ("x - y", "Int.MIN", "1"),
        ("x * y", "Int.MIN", "-1"),
        ("-x", "Int.MIN", "0"),
        ("x / y", "Int.MIN", "-1"),
        ("x % y", "Int.MIN", "-1"),
        ("x / y", "4", "0"),
        ("x % y", "4", "0"),
    ] {
        let src = format!(
            r#"
fn compute(xs: Array[Int], label: String) -> Int effects {{ Console }} {{
  let x = xs[0]
  let y = xs[1]
  let saved = y + 42
  defer {{ println(label); println(xs); println(saved) }}
  {expr}
}}
fn main() effects {{ Console }} {{
  println(compute([{x}, {y}], "算術"))
}}
"#
        );
        let err = run_interpreter(&src).1.unwrap_err();
        assert_eq!(err.span.start, src.find(expr).unwrap());
        for (_, counts) in assert_differential_all_configs(&src) {
            assert_eq!(counts.alloc_count, 1); // xs only
            assert_eq!(counts.alloc_count, counts.free_count);
        }
    }
}

#[test]
fn static_owners_are_non_null_and_survive_cow() {
    let literals = r#"
enum Tree { Leaf, Node(Int) }
fn leaf() -> Tree { Leaf }
fn main() effects { Console } {
    println(leaf())
    println("")
    println("a雪b")
    println("longer than an inline text allocation")
}
"#;
    for (_, c) in assert_differential_all_configs(literals) {
        assert_eq!((c.alloc_count, c.retain_count, c.release_count), (0, 0, 0));
    }
    let cow = r#"
enum Tree { Leaf, Node(Int) }
fn append(mut s: String) -> String { s += "!"
    s }
fn main() effects { Console } {
    let x = "a雪b"
    let strings: Array[Option[String]] = [Some(""), Some(x), None]
    let trees: Array[Option[Tree]] = [Some(Leaf), None]
    println(strings)
    println(trees)
    println(append(x))
    println(x)
    println(strings)
}
"#;
    assert_differential_all_configs(cow);
}

#[test]
fn static_text_ranks_across_split_utf8_scalars() {
    // Exact threshold, a scalar crossing byte 256, and several blocks.
    let src = format!(
        r#"
fn main() effects {{ Console }} {{
    println("{}雪".len())
    println("{}雪".len())
    println("{}".len())
}}
"#,
        "a".repeat(253),
        "a".repeat(254),
        "雪🙂".repeat(1000)
    );
    for (_, c) in assert_differential_all_configs(&src) {
        assert_eq!((c.alloc_count, c.retain_count, c.release_count), (0, 0, 0));
    }
}
