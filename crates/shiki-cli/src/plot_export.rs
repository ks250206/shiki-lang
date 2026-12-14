//! A user-selected output, never a path or external command from the figure.
//! Only the validated SVG generated from the closed display list is converted.
use std::{
    fs,
    io::{self, Read, Write},
    path::Path,
    process::{Command, ExitCode},
};
use tempfile::{NamedTempFile, tempdir};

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

pub fn command(args: &[String]) -> ExitCode {
    if matches!(args, [flag] if flag == "-h" || flag == "--help") {
        println!("{HELP}");
        return ExitCode::SUCCESS;
    }
    match export(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("shiki plot: {e}");
            ExitCode::FAILURE
        }
    }
}

fn read(input: &str) -> Result<String, String> {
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
        super::load(&project, &mut sources)
            .and_then(|program| shiki_interpreter::check(&program)?.run(&mut out))
            .map_err(|e| format!("{}: {} {}", sources[e.span.file].0, e.code, e.message))?;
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

fn export(args: &[String]) -> Result<(), String> {
    let Some((input, options)) = args.split_first() else {
        return Err(USAGE.into());
    };
    let (mut output, mut dpi, mut force) = (None, None, false);
    let mut it = options.iter();
    while let Some(key) = it.next() {
        if key == "--force" && !force {
            force = true;
            continue;
        }
        let value = it.next().ok_or(USAGE)?;
        match key.as_str() {
            "-o" if output.is_none() => output = Some(Path::new(value)),
            "--dpi" if dpi.is_none() => dpi = Some(value.parse::<u32>().map_err(|_| USAGE)?),
            _ => return Err(USAGE.into()),
        }
    }
    let dpi = dpi.unwrap_or(600);
    if !(72..=2400).contains(&dpi) {
        return Err(USAGE.into());
    }
    let path = output.ok_or(USAGE)?;
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .ok_or(USAGE)?
        .to_ascii_lowercase();
    if !matches!(ext.as_str(), "svg" | "pdf" | "eps" | "png" | "tif" | "tiff") {
        return Err(USAGE.into());
    }
    if path.is_symlink() || path.exists() && !(force && path.is_file()) {
        return Err(if force || path.is_symlink() {
            format!(
                "{}: refusing to replace a directory, link or special file",
                path.display()
            )
        } else {
            format!(
                "{}: output already exists; pass --force to replace it",
                path.display()
            )
        });
    }
    let raw = read(input)?;
    let (svg, w, h) = shiki_interpreter::render_plot_json(raw.trim())?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    if !parent.is_dir() {
        return Err(format!(
            "cannot write {}: directory {} does not exist",
            path.display(),
            parent.display()
        ));
    }
    let mut tmp = NamedTempFile::new_in(parent)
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
    .map_err(|e| format!("{}: {}", path.display(), e.error))?;
    Ok(())
}
