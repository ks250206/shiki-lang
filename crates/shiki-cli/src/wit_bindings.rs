//! Explicit source generation. Reading a signature neither opens a guest
//! module nor grants any permission to the generated Shiki program.
use std::{io::Write, path::Path, process::ExitCode};

pub fn command(args: &[String]) -> ExitCode {
    let (mut source, mut output, mut world) = (None, None, None);
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let slot = match arg.as_str() {
            "-o" => &mut output,
            "--world" => &mut world,
            _ if source.is_none() && !arg.starts_with('-') => {
                source = Some(arg);
                continue;
            }
            _ => return super::usage(),
        };
        // Every option takes one value and is given once. No world name
        // starts with `-`. A file name can, unless it is another option.
        let missing = |value: &String| match arg.as_str() {
            "--world" => value.starts_with('-'),
            _ => matches!(value.as_str(), "-o" | "--world"),
        };
        match rest.next() {
            Some(value) if !missing(value) => {
                if slot.replace(value).is_some() {
                    return super::usage();
                }
            }
            _ => return super::usage_error(&format!("missing value for '{arg}'")),
        }
    }
    let Some(source) = source else {
        return super::usage();
    };
    match generate(source, world.map(String::as_str), output.map(Path::new)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("wit-bindings: {e}");
            ExitCode::FAILURE
        }
    }
}

fn generate(
    source: &str,
    world: Option<&str>,
    output: Option<&Path>,
) -> Result<(), Box<dyn std::error::Error>> {
    let module = shiki_interpreter::wit_bindings_from(Path::new(source), world)?;
    if let Some(path) = output {
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut tmp = crate::output_file(parent, 0o666)?;
        tmp.write_all(module.as_bytes())?;
        tmp.persist_noclobber(path)?;
    } else {
        std::io::stdout().write_all(module.as_bytes())?;
    }
    Ok(())
}
