//! Explicit source generation. Reading a signature neither opens a guest
//! module nor grants any permission to the generated Shiki program.
use std::{
    fs::File,
    io::{Read, Write},
    path::Path,
    process::ExitCode,
};

pub fn command(args: &[String]) -> ExitCode {
    let (source, output) = match args {
        [source] => (source, None),
        [source, flag, output] if flag == "-o" => (source, Some(Path::new(output))),
        _ => return super::usage(),
    };
    match generate(source, output) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("wit-bindings: {e}");
            ExitCode::FAILURE
        }
    }
}

fn generate(source: &str, output: Option<&Path>) -> Result<(), Box<dyn std::error::Error>> {
    let mut input = String::new();
    File::open(source)?
        .take(65_537)
        .read_to_string(&mut input)?;
    let module = shiki_interpreter::wit_bindings(&input)?;
    if let Some(path) = output {
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
        tmp.write_all(module.as_bytes())?;
        tmp.persist_noclobber(path)?;
    } else {
        std::io::stdout().write_all(module.as_bytes())?;
    }
    Ok(())
}
