use shiki_syntax::{Fallible, format_source, lex};
use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    process::ExitCode,
};

fn files(path: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    if path.is_symlink() {
        return Err(io::Error::other("cannot format a symlink"));
    }
    if path.is_file() {
        if path.extension().is_none_or(|e| e != "shiki") {
            return Err(io::Error::other("expected a .shiki file"));
        }
        out.push(path.to_owned());
    } else {
        for child in fs::read_dir(path)? {
            let child = child?;
            let name = child.file_name();
            let path = child.path();
            let kind = child.file_type()?;
            if (kind.is_dir()
                && !name.to_string_lossy().starts_with('.')
                && name != "target"
                && name != "node_modules")
                || (kind.is_file() && path.extension().is_some_and(|e| e == "shiki"))
            {
                files(&path, out)?;
            }
        }
    }
    Ok(())
}

// The frozen formatter neither continues a line that ends in the `::` of a
// quantifier nor reads a sign after it as unary. It does both after `==>`, and
// `true ==> body` means `body`, so format that and take the prefix out again.
fn format_seed(source: &str) -> Fallible<String> {
    const PREFIX: &str = " true ==>";
    let bodies = |source: &str| -> Fallible<Vec<usize>> {
        let tokens = lex(source)?;
        let bodies = tokens.iter().filter(|t| t.text(source) == "::");
        Ok(bodies.map(|t| t.span.end).collect())
    };
    if !source.contains("::") {
        return format_source(source);
    }
    let mut masked = source.to_owned();
    for at in bodies(source)?.into_iter().rev() {
        masked.insert_str(at, PREFIX);
    }
    let Ok(mut output) = format_source(&masked) else {
        // Report an error at its place in the original source.
        return format_source(source);
    };
    for at in bodies(&output)?.into_iter().rev() {
        if output[at..].starts_with(PREFIX) {
            output.replace_range(at..at + PREFIX.len(), "");
        }
    }
    Ok(output)
}

// The frozen formatter knows compound assignment spacing. Mask each
// reassignment as += and restore by operator ordinal, so real += operators,
// comments and string literals stay intact even when whitespace changes.
fn format_stage0(source: &str) -> Fallible<String> {
    if !source.contains(".=") {
        return format_seed(source);
    }
    let mut masked = source.to_owned();
    let mut assignments = Vec::new();
    for t in lex(source)? {
        match t.text(source) {
            "+=" => assignments.push(false),
            "." if source[t.span.start..].starts_with(".=") => {
                assignments.push(true);
                masked.replace_range(t.span.start..t.span.end, "+");
            }
            _ => {}
        }
    }
    if !assignments.contains(&true) {
        return format_seed(source);
    }
    // A plain compound assignment would also accept a non-method RHS.
    shiki_syntax::module_info(&crate::host_source::prepare_host(
        "",
        source.to_owned(),
        false,
    ))?;
    let mut output = format_seed(&masked)?;
    let mut restore = assignments.into_iter();
    for t in lex(&output)? {
        if t.text(&output) == "+=" && restore.next() == Some(true) {
            output.replace_range(t.span.start..t.span.end, ".=");
        }
    }
    Ok(output)
}

/// Format with the frozen formatter, also where only Stage 2 reads the
/// syntax. An error has its place in `source`.
pub fn format_host(source: &str) -> Fallible<String> {
    let Some(declared) = crate::bindings::declare_effects(source) else {
        return format_modifiers(source);
    };
    let mut output = format_modifiers(&declared)?;
    let end = output
        .rfind(crate::bindings::DECLARED)
        .expect("the formatter keeps comments");
    output.truncate(end);
    output.truncate(output.trim_end().len());
    output.push('\n');
    Ok(output)
}

// Stage 0 accepts either modifier alone. Preserve async as a unique inline
// comment while formatting the generator, without touching strings or trivia.
fn format_modifiers(source: &str) -> Fallible<String> {
    if !source.contains("generator") || !source.contains("async") {
        return format_stage0(source);
    }
    let tokens = shiki_syntax::lex(source)?
        .into_iter()
        .filter(|t| {
            !matches!(
                t.kind,
                shiki_syntax::Kind::Trivia | shiki_syntax::Kind::Newline
            )
        })
        .collect::<Vec<_>>();
    let mut marker = "/*async*/".to_owned();
    while source.contains(&marker) {
        marker.insert(2, '_');
    }
    let mut masked = source.to_owned();
    for trio in tokens.windows(3).rev() {
        if trio[0].text(source) == "async"
            && trio[1].text(source) == "generator"
            && trio[2].text(source) == "fn"
        {
            masked.replace_range(trio[0].span.start..trio[0].span.end, &marker);
        }
    }
    Ok(format_stage0(&masked)?.replace(&marker, "async"))
}

fn run(args: &[&str]) -> Result<bool, String> {
    let check = args.contains(&"--check");
    let stdout = args.contains(&"--stdout") || args.contains(&"-");
    let mut paths = vec![];
    for &arg in args {
        match arg {
            "--check" | "--stdout" => continue,
            "-" => paths.push(PathBuf::from("-")),
            _ => files(Path::new(arg), &mut paths).map_err(|e| format!("{arg}: {e}"))?,
        }
    }
    if paths.is_empty() {
        #[cfg(not(target_family = "wasm"))]
        if args.iter().all(|a| a.starts_with("--")) {
            let project = crate::package::open(None).map_err(|e| e.message)?;
            crate::package::emit_warnings(&project.warnings, false);
            files(&project.packages[0].src, &mut paths).map_err(|e| e.to_string())?;
        }
    }
    paths.sort();
    paths.dedup();
    if paths.is_empty() || (stdout && paths.len() != 1) {
        return Err("expected Shiki sources (one file for stdout)".into());
    }
    #[cfg(not(target_family = "wasm"))]
    if crate::frontend::primary() == "stage2" {
        let mut flags = vec!["fmt".to_owned()];
        if check {
            flags.push("--check".into());
        } else if stdout {
            flags.push("--stdout".into());
        }
        flags.extend(
            paths
                .into_iter()
                .map(|path| path.to_string_lossy().into_owned()),
        );
        return Ok(crate::frontend::invoke(flags) == Some(ExitCode::SUCCESS));
    }
    // Parse every file first. An error in one file leaves the entire batch intact.
    let mut changes = vec![];
    for path in paths {
        let mut source = String::new();
        if path == Path::new("-") {
            io::stdin()
                .read_to_string(&mut source)
                .map_err(|e| e.to_string())?;
        } else {
            source = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        }
        let output = format_host(&source).map_err(|e| {
            let (line, col) = crate::line_column(&source, e.span.start);
            format!(
                "{}:{line}:{col}: error[{}]: {}",
                path.display(),
                e.code,
                e.message
            )
        })?;
        if stdout && !check {
            print!("{output}");
        } else if source != output {
            changes.push((path, output));
        }
    }
    let clean = changes.is_empty();
    for (path, output) in changes {
        if check {
            eprintln!("would format {}", path.display());
        } else {
            fs::write(&path, output).map_err(|e| format!("{}: {e}", path.display()))?;
        }
    }
    Ok(!check || clean)
}

pub fn command(args: &[String]) -> ExitCode {
    if args
        .iter()
        .any(|a| a.starts_with('-') && !matches!(a.as_str(), "-" | "--stdout" | "--check"))
        || args.iter().any(|a| a == "--stdout") && args.iter().any(|a| a == "--check")
    {
        return super::usage();
    }
    match run(&args.iter().map(String::as_str).collect::<Vec<_>>()) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            // A syntax error already reads `file:line:column: error[CODE]: ...`.
            if e.contains(": error[") {
                eprintln!("{e}");
            } else {
                eprintln!("error: {e}");
            }
            ExitCode::FAILURE
        }
    }
}
