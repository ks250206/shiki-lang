use super::*;
use serde_json::Value;
use shiki_interpreter::TestCase;
#[path = "sample.rs"]
mod sampler;

fn error(msg: impl ToString) -> Diagnostic {
    Diagnostic::new("SHK-I001", Span::default(), msg.to_string())
}

fn baseline(path: &str) -> Fallible<Vec<Value>> {
    let doc: Value = serde_json::from_slice(&fs::read(path).map_err(error)?).map_err(error)?;
    let rows = doc["benchmarks"]
        .as_array()
        .filter(|_| doc["schemaVersion"] == 1)
        .ok_or_else(|| error("invalid benchmark baseline"))?;
    rows.iter()
        .map(|row| {
            let mut r = row.clone();
            if !r.is_object()
                || !r["name"].is_string()
                || !r["medianNs"].as_f64().is_some_and(|v| v > 0.0)
            {
                return Err(error("invalid benchmark baseline row"));
            }
            if r["target"].is_null() {
                r["target"] = doc["target"].clone();
            }
            if !r["target"].is_string() {
                return Err(error("missing baseline target"));
            }
            Ok(r)
        })
        .collect()
}

pub(super) fn run(
    project: &Project,
    checked: &Checked,
    plan: Vec<TestCase>,
    o: &Options,
) -> Fallible<bool> {
    let targets = o.targets.as_deref().unwrap_or("interpreter");
    let warmup = o.warmup.unwrap_or(3);
    let fixed = o.iterations.unwrap_or_default();
    let base = o
        .baseline
        .as_deref()
        .map(baseline)
        .transpose()?
        .unwrap_or_default();
    let mut rows = vec![];
    let options = shiki_interpreter::TestOptions {
        timeout_ms: Some(testing::DEFAULT_TIMEOUT_MS),
        ..Default::default()
    };
    let cases = if plan.is_empty() {
        vec![None]
    } else {
        plan.iter().map(Some).collect()
    };
    for target in targets.split(',') {
        for &case in &cases {
            let name = case.map_or("main", |c| c.name.as_str());
            if o.filter.as_ref().is_some_and(|f| !name.contains(f)) {
                continue;
            }
            let (n, times) = if target == "interpreter" {
                sampler::sample(warmup, fixed, || {
                    if let Some(c) = case {
                        checked.run_test_case(c, &mut io::sink(), &options)?;
                    } else {
                        checked.run(&mut io::sink())?;
                    }
                    Ok::<_, Diagnostic>(())
                })?
            } else if matches!(target, "wasm" | "wasip2") && crate::frontend::primary() == "stage2"
            {
                wasi(project, case, o, target)?
            } else {
                compiled(project, case, target, warmup, fixed, o.policy.as_deref())?
            };
            let mut ns: Vec<_> = times.iter().map(|&t| t as f64 / n as f64).collect();
            ns.sort_by(f64::total_cmp);
            let count = ns.len();
            let mean = ns.iter().sum::<f64>() / count as f64;
            let median = ns[(count - 1) / 2].midpoint(ns[count / 2]);
            let p95 = ns[(count * 95).div_ceil(100) - 1];
            let mut row = json!({"name":name,"target":target,"warmup":warmup,"iterations":n,"samples":count,"minNs":ns[0],"meanNs":mean,"medianNs":median,"p95Ns":p95,"maxNs":ns[count-1],"opsPerSec":1e9/mean});
            if let Some(old) = base
                .iter()
                .find(|r| r["name"] == name && r["target"] == target)
            {
                let prev = old["medianNs"].as_f64().unwrap();
                row["baselineMedianNs"] = json!(prev);
                let delta = 100.0 * (median / prev - 1.0);
                row["deltaPercent"] = json!(delta.is_finite().then_some(delta));
                row["regression"] = json!(median > prev);
            }
            rows.push(row);
        }
    }
    if o.json {
        println!(
            "{}",
            json!({"schemaVersion":1,"target":targets,"benchmarks":rows})
        );
    } else {
        println!(
            "target name iterations warmup samples minNs meanNs medianNs p95Ns maxNs opsPerSec delta"
        );
        for row in rows {
            let delta = row["deltaPercent"].as_f64().map_or_else(
                || "-".into(),
                |d| format!("{d:+.2}%{}", if d > 0.0 { " regression" } else { "" }),
            );
            println!(
                "{} {} {} {} {} {} {} {} {} {} {} {delta}",
                row["target"].as_str().unwrap(),
                row["name"].as_str().unwrap(),
                row["iterations"],
                row["warmup"],
                row["samples"],
                row["minNs"],
                row["meanNs"],
                row["medianNs"],
                row["p95Ns"],
                row["maxNs"],
                row["opsPerSec"]
            );
        }
    }
    Ok(true)
}

fn compiled(
    project: &Project,
    case: Option<&TestCase>,
    target: &str,
    warmup: usize,
    fixed: usize,
    policy: Option<&str>,
) -> Fallible<(usize, Vec<u64>)> {
    let mut sources = vec![(project.entry.display().to_string(), String::new())];
    let mut report = LoadReport::default();
    let stage2_gc = target == "wasm-gc" && crate::frontend::primary() == "stage2";
    let mut program = load_entry(
        project,
        &mut sources,
        target == "wasm-gc",
        read_entry(project)?,
        (stage2_gc || matches!(target, "wasm" | "wasip2")).then_some(&mut report),
    )?;
    if let Some(d) = report.bindings.into_iter().next() {
        return Err(d);
    }
    if matches!(target, "wasm" | "wasip2") {
        if case.is_some_and(TestCase::has_hooks) {
            return Err(error("compiled benchmarks do not support hooks"));
        }
        return backend::wasi_benchmark(
            &report.modules,
            if target == "wasip2" {
                &report.original
            } else {
                &sources
            },
            target,
            policy,
            case.map_or("", |c| c.name.as_str()),
            warmup,
            fixed,
        );
    }
    if let Some(case) = case {
        if case.has_hooks() {
            return Err(error("compiled benchmarks do not support hooks"));
        }
        program
            .functions
            .retain(|f| !f.test || f.name.span == case.span);
        for f in &mut program.functions {
            if f.name.span == case.span {
                f.name.text = "main".into();
                f.test = false;
                f.testing = None;
            } else if matches!(f.name.text.as_str(), "main" | "@::main") {
                f.name.text = "#original".into();
            }
        }
    }
    let checked = shiki_interpreter::check(&program)?;
    if matches!(target, "gpu" | "cpu") {
        let core = shiki_interpreter::ir::lower_reachable(&checked, &["main"])
            .map_err(|e| e.diagnostic(str::to_owned))?;
        return shiki_compiler::compiler_host::sample_core(core, target, warmup, fixed);
    }
    if target == "jit" {
        let jit = pipeline::jit("bench", &checked, None, |_| None)?
            .ok_or_else(|| error("JIT unavailable"))?;
        let main = jit
            .function("main")
            .or_else(|| jit.function("@::main"))
            .ok_or_else(|| error("missing JIT entry"))?;
        let mut output = Vec::new();
        return sampler::sample(warmup, fixed, || {
            output.clear();
            jit.call_uncounted(main, None, Some(&mut output))
                .map(|_| ())
        });
    }
    // Ask the same emitter as a shipped build to select and lower the
    // benchmark from the original package. Node still times the exported main.
    let module = if stage2_gc {
        let name = case.map_or("", |c| c.name.as_str());
        Some(backend::wasmgc_package(
            &report.original,
            &report.modules,
            Some(name),
        )?)
    } else {
        None
    };
    backend::benchmark(
        &program,
        &checked,
        &sources,
        target,
        (warmup, fixed),
        case.map_or("", |c| c.name.as_str()),
        module,
    )
}

// Run the compiler in a fresh process for each case. Embedded Stage 2
// consumes its argv once, and its stdout belongs to the samples protocol.
fn wasi(
    project: &Project,
    case: Option<&TestCase>,
    o: &Options,
    target: &str,
) -> Fallible<(usize, Vec<u64>)> {
    if case.is_some_and(TestCase::has_hooks) {
        return Err(error("compiled benchmarks do not support hooks"));
    }
    let mut command = std::process::Command::new(std::env::current_exe().map_err(error)?);
    command
        .arg("run")
        .arg(&project.entry)
        // Bench has no pipeline or route. Its guest is not a user's run.
        .env_remove("SHIKI_PIPELINE")
        .env_remove("SHIKI_PIPELINE_TRACE")
        .args([
            "--target",
            target,
            "--wasi-bench",
            case.map_or("", |c| c.name.as_str()),
        ])
        .arg(o.warmup.unwrap_or(3).to_string())
        .arg(o.iterations.unwrap_or_default().to_string());
    if let Some(path) = &o.policy {
        command.arg("--policy").arg(path);
    }
    let output = command.output().map_err(error)?;
    if !output.status.success() {
        return Err(error(String::from_utf8_lossy(&output.stderr)));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let (n, samples): (usize, Vec<u64>) =
        serde_json::from_str(stdout.lines().last().unwrap_or("")).map_err(error)?;
    if n == 0 || samples.len() != 10 {
        return Err(error("invalid WASI benchmark samples"));
    }
    Ok((n, samples))
}
