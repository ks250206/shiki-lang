//! ADR 0338. Trusted Stage 2 services consume SHKC-1 or the fixed science
//! workload. Neither interface accepts guest source for evaluation.
use super::{diagnostic, status};
use shiki_interpreter::ir;
use shiki_syntax::{Diagnostic, Span};
use std::io;

fn unsupported(message: impl Into<String>) -> Diagnostic {
    Diagnostic::new("SHK-B001", Span::default(), message.into())
}

fn reply(result: Result<(), Diagnostic>, sources: &[(String, String)], json: bool) -> Vec<String> {
    let mut answer = status(result.is_ok());
    if let Err(d) = result {
        let (path, source) = sources
            .get(d.span.file)
            .map(|(p, s)| (p.as_str(), s.as_str()))
            .unwrap_or(("science", ""));
        answer[2] = if json {
            diagnostic(d.code, &d.message, path, source, d.span.start, d.span.end)
        } else {
            let (line, column) = crate::lines::line_column(source, d.span.start);
            format!("{path}:{line}:{column}: error[{}]: {}", d.code, d.message)
        } + "\n";
    }
    answer
}

pub(super) fn trace(command: &str, flag: &str, target: &str) {
    use std::io::Write;
    let Some(path) = std::env::var_os("SHIKI_PIPELINE_TRACE") else {
        return;
    };
    let default = std::env::var("SHIKI_PIPELINE").unwrap_or_default();
    let requested = if !flag.is_empty() {
        flag
    } else if default.is_empty() {
        "auto"
    } else {
        &default
    };
    let event = serde_json::json!({"schemaVersion":1,"command":command,"target":target,"requestedPipeline":requested,"actualRoute":"core","route":"core","frontend":"stage2","reason":null});
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)
    {
        let _ = writeln!(file, "{event}");
    }
}

pub(super) fn gpu_service(args: &[&str]) -> io::Result<Vec<String>> {
    let [bytes, action, out, json, flag] = args else {
        return Err(io::Error::other("invalid GPU invocation"));
    };
    let input = crate::core_bin::decode(bytes.as_bytes()).map_err(io::Error::other)?;
    if !shiki_rt::check_abi(input.abi)
        || input.host_abi.is_some()
        || !matches!(input.profile, crate::Profile::User)
        || input.sources.len() != input.core.source_file_count
        || !matches!((*action, out.is_empty()), ("build", false) | ("run", true))
    {
        return Err(io::Error::other("invalid GPU request"));
    }
    #[cfg(feature = "gpu")]
    let result = execute(
        input.core,
        (!out.is_empty()).then(|| std::path::Path::new(out)),
        super::gpu_link::stage,
        || trace(action, flag, "gpu"),
    );
    #[cfg(not(feature = "gpu"))]
    let result = {
        let _ = flag;
        Err(unsupported("GPU support requires the gpu feature"))
    };
    Ok(reply(result, &input.sources, *json == "true"))
}

#[cfg(feature = "gpu")]
pub fn gpu_core(
    program: ir::Program<ir::core::Function>,
    output: Option<&std::path::Path>,
    record: impl FnOnce(),
) -> Result<(), Diagnostic> {
    execute(program, output, super::gpu_link::build, record)
}

#[cfg(feature = "gpu")]
fn execute(
    mut program: ir::Program<ir::core::Function>,
    output: Option<&std::path::Path>,
    build: impl FnOnce(
        &std::path::Path,
        &ir::Verified<'_>,
        &ir::opt::OptConfig,
    ) -> Result<(), Diagnostic>,
    record: impl FnOnce(),
) -> Result<(), Diagnostic> {
    let config = ir::opt::OptConfig::from_env().map_err(|e| unsupported(e.to_string()))?;
    let verified = ir::opt::verify_gpu(&mut program, &config).map_err(|errors| {
        let v = &errors[0];
        Diagnostic::new(
            "SHK-B001",
            v.span,
            format!("invalid GPU Core {:?} in {:?}", v.kind, v.function),
        )
    })?;
    record();
    let entry = shiki_gpu::Entry::compile(&verified, &config)?;
    match output {
        Some(path) => build(path, &verified, &config),
        None => entry.run(),
    }
}

#[cfg(feature = "gpu")]
pub fn gpu_science(seed: u64) -> Result<(String, f64), Diagnostic> {
    let err = |e| Diagnostic::new("SHK-B002", Span::default(), e);
    shiki_interpreter::gpu::with_device(|name| {
        shiki_interpreter::kernel_error(seed).map(|v| (name.to_string(), v))
    })
    .map_err(err)?
    .map_err(err)
}

pub(super) fn science_service(args: &[&str]) -> io::Result<Vec<String>> {
    let Some((flag, options)) = args.split_first() else {
        return Err(io::Error::other("missing GPU options"));
    };
    let mut seed = 42u64;
    let mut json = false;
    let mut gpu = false;
    for pair in options.chunks(2) {
        match pair {
            ["--target", "gpu"] => gpu = true,
            ["--seed", n] => seed = n.parse().map_err(io::Error::other)?,
            ["--format", "json"] => json = true,
            ["--format", "text"] => json = false,
            _ => return Err(io::Error::other("invalid science option")),
        }
    }
    if !gpu {
        return Err(io::Error::other("expected --target gpu"));
    }
    #[cfg(not(feature = "gpu"))]
    {
        let _ = (seed, flag);
        Ok(reply(
            Err(unsupported(
                "unsupported science backend or missing gpu feature",
            )),
            &[],
            json,
        ))
    }
    #[cfg(feature = "gpu")]
    {
        trace("science", flag, "gpu");
        let (device, max) = match gpu_science(seed) {
            Ok(x) => x,
            Err(d) => return Ok(reply(Err(d), &[], json)),
        };
        let tolerance = 1e-6;
        let mut answer = status(max <= tolerance);
        answer[1] = if json {
            serde_json::json!({"schemaVersion":1,"backend":"gpu","device":device,"seed":seed,"dtype":"F32","elements":1027,"operators":["+","-","*"],"reference":"scalar-f32","maxAbsoluteError":max,"tolerance":tolerance,"passed":max<=tolerance}).to_string()
        } else {
            format!("{device} F32 seed={seed} max_abs_error={max} tolerance={tolerance}")
        } + "\n";
        Ok(answer)
    }
}

#[path = "development/sample.rs"]
mod sampler;

/// One compiled entry and device per workload. The timer includes the
/// execution fence but excludes compiler, adapter and driver startup.
pub fn sample_core(
    mut program: ir::Program<ir::core::Function>,
    target: &str,
    warmup: usize,
    fixed: usize,
) -> Result<(usize, Vec<u64>), Diagnostic> {
    let config = ir::opt::OptConfig::from_env().map_err(|e| unsupported(e.to_string()))?;
    let verified = if target == "gpu" {
        ir::opt::verify_gpu(&mut program, &config)
    } else {
        ir::opt::verify_native(&mut program, &config)
    }
    .map_err(|e| unsupported(format!("invalid benchmark Core: {:?}", e[0])))?;
    let exe = ir::compile_with_config(&verified, &config)
        .map_err(|e| Diagnostic::new("SHK-B001", e.span, e.feature))?;
    let main = exe
        .function("main")
        .or_else(|| exe.function("@::main"))
        .ok_or_else(|| unsupported("missing benchmark entry"))?;
    let call = || exe.call_with(main, &[], &mut |_, _| Ok(())).map(|_| ());
    if target == "cpu" {
        return sampler::sample(warmup, fixed, call);
    }
    #[cfg(feature = "gpu")]
    {
        use shiki_interpreter::gpu;
        gpu::check_core(&verified)?;
        let fail = |e| Diagnostic::new("SHK-B002", Span::default(), e);
        gpu::with_device(|_| {
            sampler::sample(warmup, fixed, || {
                call()?;
                gpu::synchronize().map_err(fail)
            })
        })
        .map_err(fail)?
    }
    #[cfg(not(feature = "gpu"))]
    Err(unsupported("GPU support requires the gpu feature"))
}

pub(super) fn bench_service(args: &[&str]) -> io::Result<Vec<String>> {
    let [bytes, target, warmup, fixed, json] = args else {
        return Err(io::Error::other("invalid benchmark request"));
    };
    let input = crate::core_bin::decode(bytes.as_bytes()).map_err(io::Error::other)?;
    let warmup = warmup.parse::<usize>().map_err(io::Error::other)?;
    let fixed = fixed.parse::<usize>().map_err(io::Error::other)?;
    if !shiki_rt::check_abi(input.abi)
        || input.host_abi.is_some()
        || !matches!(input.profile, crate::Profile::User)
        || input.sources.len() != input.core.source_file_count
        || !matches!(*target, "cpu" | "gpu")
        || warmup > 10000
        || fixed > 10000
    {
        return Err(io::Error::other("invalid benchmark request"));
    }
    match sample_core(input.core, target, warmup, fixed) {
        Err(e) => Ok(reply(Err(e), &input.sources, *json == "true")),
        Ok((n, times)) => {
            let mut result = status(true);
            result[1] = format!(
                "{n} {}",
                times
                    .iter()
                    .map(u64::to_string)
                    .collect::<Vec<_>>()
                    .join(" ")
            );
            Ok(result)
        }
    }
}
