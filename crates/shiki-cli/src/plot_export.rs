//! A user-selected output, never a path or external command from the figure.
//! Only the validated SVG generated from the closed display list is converted.
use std::{
    fs,
    io::{self, Read, Write},
    path::Path,
    process::{Command, ExitCode},
};
use tempfile::tempdir;

const USAGE: &str =
    "usage: shiki plot FILE.shiki|- -o FILE.{svg,pdf,eps,png,tiff} [--dpi 72..2400] [--force]";
const HELP: &str =
    "Usage: shiki plot FILE.shiki|- -o FILE.{svg,pdf,eps,png,tiff} [--dpi 72..2400] [--force]

Run FILE.shiki with the default policy, or read standard input with -, and
write its single plot.publication figure to a new file. The output of
plot.show and plot.svg is not accepted.

Options:
  -o FILE    Output path. The extension selects the format; the file must not
             exist unless --force is given.
  --dpi N    Resolution for png and tiff, 72..2400 (default 600).
  --force    Replace an existing regular file at the output path.

External tools:
  svg              None.
  pdf, eps, png    Inkscape 1.x as `inkscape` on PATH.
  tiff             Inkscape 1.x, and ImageMagick as `convert` on PATH.";
const MAX_INPUT: usize = 32 * 1024 * 1024 + 2;

/// Why `shiki plot` stopped: wrong arguments (status 2, like every other
/// command) or a failure while running or exporting the figure (status 1).
enum Failure {
    Usage(String),
    Error(String),
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Failure::Error(message)
    }
}

impl From<&str> for Failure {
    fn from(message: &str) -> Self {
        Failure::Error(message.to_owned())
    }
}

/// Invalid arguments, with the reason in front of the usage line.
fn usage(reason: &str) -> Failure {
    Failure::Usage(reason.to_owned())
}

pub fn command(args: &[String]) -> ExitCode {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!("{HELP}");
        return ExitCode::SUCCESS;
    }
    match export(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failure::Usage(reason)) => {
            eprintln!("error: {reason}\n{USAGE}\nrun `shiki plot --help` for usage");
            ExitCode::from(2)
        }
        Err(Failure::Error(e)) => {
            // A diagnostic already starts with its file and position.
            if e.contains(": error[") {
                eprintln!("{e}");
            } else {
                eprintln!("error: {e}");
            }
            ExitCode::FAILURE
        }
    }
}

fn read(input: &str) -> Result<String, Failure> {
    let mut buf = vec![0; MAX_INPUT];
    let n = if input == "-" {
        let mut bytes = vec![];
        io::stdin()
            .take(MAX_INPUT as u64)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        buf = bytes;
        buf.len()
    } else {
        let mut sources = vec![(input.to_owned(), String::new())];
        let mut out = io::Cursor::new(&mut buf[..]);
        let project = super::Project::file(input);
        super::load(&project, &mut sources, false)
            .and_then(|program| shiki_interpreter::check(&program)?.run(&mut out))
            .map_err(|e| {
                // The same `file:line:column: error[CODE]: message` as check.
                let (path, source) = &sources[e.span.file];
                if source.is_empty() && e.span == shiki_syntax::Span::default() {
                    format!("{path}: error[{}]: {}", e.code, e.message)
                } else {
                    let (line, column) = super::line_column(source, e.span.start);
                    format!("{path}:{line}:{column}: error[{}]: {}", e.code, e.message)
                }
            })?;
        out.position() as usize
    };
    if n == MAX_INPUT {
        return Err("figure exceeds 32 MiB".into());
    }
    buf.truncate(n);
    String::from_utf8(buf).map_err(|_| "expected UTF-8 figure data".into())
}

fn convert(program: &str, dir: &Path, args: &[&str]) -> Result<(), String> {
    let out = Command::new(program)
        .args(args)
        .current_dir(dir)
        .output()
        .map_err(|e| {
            let needed = if program == "inkscape" {
                "pdf, eps, png and tiff output requires Inkscape 1.x on PATH; svg needs no external tool"
            } else {
                "tiff output also requires ImageMagick's convert on PATH"
            };
            if e.kind() == io::ErrorKind::NotFound {
                format!("{program} not found; {needed}")
            } else {
                format!("cannot run {program}: {e}")
            }
        })?;
    if !out.status.success() {
        return Err(format!(
            "{program} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(())
}

fn export(args: &[String]) -> Result<(), Failure> {
    let Some((input, options)) = args.split_first() else {
        return Err(usage("missing input file"));
    };
    let (mut output, mut dpi, mut force) = (None, None, false);
    let mut it = options.iter();
    while let Some(key) = it.next() {
        if key == "--force" && !force {
            force = true;
            continue;
        }
        if !matches!(key.as_str(), "-o" | "--dpi")
            || key == "-o" && output.is_some()
            || key == "--dpi" && dpi.is_some()
        {
            return Err(usage(&format!("unexpected argument '{key}'")));
        }
        let value = it
            .next()
            .ok_or_else(|| usage(&format!("missing value for '{key}'")))?;
        match key.as_str() {
            "-o" => output = Some(Path::new(value)),
            _ => {
                dpi = Some(value.parse::<u32>().map_err(|_| {
                    usage(&format!(
                        "invalid value '{value}' for '--dpi'; expected 72..2400"
                    ))
                })?)
            }
        }
    }
    let dpi = dpi.unwrap_or(600);
    if !(72..=2400).contains(&dpi) {
        return Err(usage(&format!(
            "invalid value '{dpi}' for '--dpi'; expected 72..2400"
        )));
    }
    let path = output.ok_or_else(|| usage("missing -o FILE"))?;
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !matches!(ext.as_str(), "svg" | "pdf" | "eps" | "png" | "tif" | "tiff") {
        return Err(usage(&format!(
            "unsupported output '{}'; expected .svg, .pdf, .eps, .png or .tiff",
            path.display()
        )));
    }
    if path.is_symlink() || path.exists() && !(force && path.is_file()) {
        return Err(Failure::Error(if force || path.is_symlink() {
            format!(
                "{}: refusing to replace a directory, link or special file",
                path.display()
            )
        } else {
            format!(
                "{}: output already exists; pass --force to replace it",
                path.display()
            )
        }));
    }
    let raw = read(input)?;
    let (svg, w, h) = shiki_interpreter::render_plot_json(raw.trim())?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    if !parent.is_dir() {
        return Err(Failure::Error(format!(
            "cannot write {}: directory {} does not exist",
            path.display(),
            parent.display()
        )));
    }
    let mut tmp = crate::output_file(parent, 0o666)
        .map_err(|e| format!("cannot write {}: {}", path.display(), e.kind()))?;
    if ext == "svg" {
        tmp.write_all(svg.as_bytes()).map_err(|e| e.to_string())?;
    } else {
        let tiff = matches!(ext.as_str(), "tif" | "tiff");
        let format = if tiff { "png" } else { &ext };
        let pixels = |mm: f64| (mm * f64::from(dpi) / 25.4).ceil();
        if format != "pdf" && pixels(w) * pixels(h) > 64_000_000. {
            return Err("raster export exceeds 64 megapixels".into());
        }
        let dir = tempdir().map_err(|e| e.to_string())?;
        let cwd = dir.path();
        fs::write(cwd.join("page.svg"), svg).map_err(|e| e.to_string())?;
        let page = format!("page.{format}");
        let filename = format!("--export-filename={page}");
        let resolution = format!("--export-dpi={dpi}");
        let mut flags = vec!["page.svg", "--export-area-page", &filename, &resolution];
        if format == "eps" {
            flags.push("--export-text-to-path");
        }
        convert("inkscape", cwd, &flags)?;
        let name = if tiff {
            convert(
                "convert",
                cwd,
                &[
                    "page.png",
                    "-units",
                    "PixelsPerInch",
                    "-density",
                    &dpi.to_string(),
                    "-compress",
                    "LZW",
                    "page.tiff",
                ],
            )?;
            "page.tiff"
        } else {
            &page
        };
        let mut file = fs::File::open(cwd.join(name)).map_err(|e| e.to_string())?;
        io::copy(&mut file, &mut tmp).map_err(|e| e.to_string())?;
    }
    if force {
        tmp.persist(path)
    } else {
        tmp.persist_noclobber(path)
    }
    .map_err(|e| Failure::Error(format!("{}: {}", path.display(), e.error)))?;
    Ok(())
}
