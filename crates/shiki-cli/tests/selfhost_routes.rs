//! ADR 0262, #635. Measuring a build must not change it: the frontend, the
//! artifact and the diagnostics are the same with and without a route trace,
//! under `auto` and `core`, and with a cold, warm or disabled cache. A refusal
//! keeps its first reason, and only `auto` may bundle the interpreter.
//!
//! CI runs this file with a standalone Stage 2 (`SHIKI_TEST_STAGE2`) and with
//! an embedded one. A development build alone checks the Stage 0 frontend.
#![cfg(not(target_family = "wasm"))]

#[path = "selfhost/emitter.rs"]
mod emitter;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    ops::Range,
    path::{Path, PathBuf},
    process::Command,
};

const HELLO: &str = "fn main() effects { Console } { println(\"hi\") }\n";
/// The interpreter alone is far larger than any direct module here.
const BUNDLE: usize = 8 << 20;

fn stage2() -> Option<Option<PathBuf>> {
    if cfg!(shiki_embedded_stage2) {
        Some(None)
    } else {
        // Commands run in another directory.
        std::env::var_os("SHIKI_TEST_STAGE2")
            .map(|s| Some(fs::canonicalize(s).expect("SHIKI_TEST_STAGE2")))
    }
}

struct Lab {
    dir: tempfile::TempDir,
    stage: Option<PathBuf>,
    /// Take the compiled emitter for modules of the host (#878).
    compiled: bool,
}

type Companions = Vec<(String, Vec<u8>)>;

#[derive(Debug, PartialEq)]
struct Build {
    status: Option<i32>,
    stdout: String,
    stderr: String,
    artifact: Option<Vec<u8>>,
    /// Every other published file, such as a source map or a loader.
    companions: Companions,
}

impl Build {
    fn size(&self) -> usize {
        self.artifact.as_ref().map_or(0, Vec::len)
    }
}

impl Lab {
    fn new(source: &str) -> Option<Self> {
        let Some(stage) = stage2() else {
            eprintln!("no Stage 2 compiler");
            return None;
        };
        Some(Self::with(stage, source))
    }

    fn with(stage: Option<PathBuf>, source: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("main.shiki"), source).unwrap();
        Self {
            dir,
            stage,
            compiled: false,
        }
    }

    fn command(&self, exe: &Path) -> Command {
        let mut cmd = Command::new(exe);
        cmd.current_dir(&self.dir)
            .env("SHIKI_CACHE_DIR", self.dir.path().join("cache"));
        for name in [
            "SHIKI_NO_CACHE",
            "SHIKI_FRONTEND",
            "SHIKI_PIPELINE",
            "SHIKI_PIPELINE_TRACE",
            "SHIKI_STAGE2_BIN",
            "SHIKI_STAGE2_HANDOFF",
            "SHIKI_TEST_EMITTER",
            "SHIKI_TEST_FORCE_LEGACY_FALLBACK",
        ] {
            cmd.env_remove(name);
        }
        cmd
    }

    /// Take the published files, so that the next build starts without them.
    fn take_output(&self, name: &str) -> (Option<Vec<u8>>, Companions) {
        let mut artifact = None;
        let mut companions = Vec::new();
        for entry in fs::read_dir(self.dir.path()).unwrap() {
            let path = entry.unwrap().path();
            let file = path.file_name().unwrap().to_str().unwrap().to_owned();
            if file == name {
                artifact = Some(stable(fs::read(&path).unwrap()));
            } else if file.starts_with("out") {
                companions.push((file, fs::read(&path).unwrap()));
            } else {
                continue;
            }
            fs::remove_file(path).unwrap();
        }
        companions.sort();
        (artifact, companions)
    }

    /// Run the command twice, without and with a trace. Everything the user
    /// can see must agree. Returns it with the single trace record. A build
    /// must publish to a name that starts with "out".
    fn observe(&self, exe: &Path, args: &[&str], env: &[(&str, &str)]) -> (Build, Option<Value>) {
        let out = args
            .iter()
            .position(|a| *a == "-o")
            .map_or("", |i| args[i + 1]);
        assert!(out.is_empty() || out.starts_with("out"));
        let trace = self.dir.path().join("trace.jsonl");
        self.take_output(out);
        let run = |traced: bool| {
            let _ = fs::remove_file(&trace);
            let mut cmd = self.command(exe);
            if let Some(stage) = self.stage.as_deref().filter(|s| *s != exe) {
                cmd.env("SHIKI_STAGE2_BIN", stage);
            }
            if self.compiled {
                emitter::compiled(&mut cmd);
            }
            if traced {
                cmd.env("SHIKI_PIPELINE_TRACE", &trace);
            }
            let result = cmd.args(args).envs(env.iter().copied()).output().unwrap();
            let (artifact, companions) = self.take_output(out);
            Build {
                status: result.status.code(),
                stdout: String::from_utf8(result.stdout).unwrap(),
                stderr: String::from_utf8(result.stderr).unwrap(),
                artifact,
                companions,
            }
        };
        let plain = run(false);
        assert!(!trace.exists(), "{args:?} wrote a trace nobody asked for");
        let traced = run(true);
        assert!(
            plain == traced,
            "{args:?}: tracing changed the build\n{:?} {} {}\n{:?} {} {}",
            plain.status,
            plain.stderr,
            plain.size(),
            traced.status,
            traced.stderr,
            traced.size(),
        );
        let text = fs::read_to_string(&trace).unwrap_or_default();
        let mut rows = text.lines().map(|l| serde_json::from_str(l).unwrap());
        let row = rows.next();
        assert_eq!(rows.next(), None::<Value>, "more than one record: {text}");
        (traced, row)
    }

    fn build(&self, target: &str, extra: &[&str]) -> (Build, Value) {
        let out = if target == "js" { "out.mjs" } else { "out" };
        let mut args = vec!["build", "main.shiki", "--target", target, "-o", out];
        args.extend(extra);
        let (build, row) = self.observe(Path::new(env!("CARGO_BIN_EXE_shiki")), &args, &[]);
        let row = row.unwrap_or_else(|| panic!("no route record: {args:?} {}", build.stderr));
        if target != "native" {
            let binary = match (stage2(), &self.stage) {
                (_, Some(_)) => "external",
                (Some(None), None) => "embedded",
                _ => "absent",
            };
            assert_eq!(row["stage2"], binary, "{row}");
            check_events(&row, &build);
        }
        (build, row)
    }
}

fn events(row: &Value) -> Vec<&str> {
    let list = row["events"].as_array().unwrap();
    list.iter().map(|e| e["event"].as_str().unwrap()).collect()
}

fn event<'a>(row: &'a Value, name: &str) -> &'a Value {
    let mut found = row["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["event"] == name);
    let first = found.next().unwrap_or_else(|| panic!("no {name}: {row}"));
    assert_eq!(found.next(), None, "duplicate {name}: {row}");
    first
}

/// What holds for every record: no duplicate event, a handoff exactly between
/// the two compilers, the first reason at the top, and an output event if and
/// only if a file was published.
fn check_events(row: &Value, build: &Build) {
    let list = row["events"].as_array().unwrap();
    for (i, e) in list.iter().enumerate() {
        assert!(!list[..i].contains(e), "duplicate event {e}: {row}");
    }
    let names = events(row);
    let handed = names.iter().position(|n| *n == "handoff");
    for (i, e) in list.iter().enumerate() {
        if let Some(at) = handed
            && e["event"] != "large_function"
        {
            assert_eq!(e["by"], if i <= at { "stage2" } else { "host" }, "{row}");
        }
    }
    let first = list.iter().find(|e| e["feature"].is_string());
    for key in ["feature", "span", "line", "column"] {
        assert_eq!(row[key], first.map_or(Value::Null, |e| e[key].clone()));
    }
    assert_eq!(names.contains(&"output"), build.artifact.is_some(), "{row}");
    if build.artifact.is_some() {
        assert_eq!(event(row, "output")["bytes"], build.size(), "{row}");
        assert_eq!(names.last(), Some(&"output"), "{row}");
    }
    let route = row["actualRoute"].as_str().unwrap();
    assert_eq!(route == "legacy_fallback", names.contains(&"fallback"));
    // Explicit `legacy` (or a forced fallback) may send a program to a runner
    // that then refuses it.
    let refused = list
        .last()
        .is_some_and(|e| e["event"] == "host_rejected" && e["phase"] == "bundle");
    assert!(
        !refused || matches!(route, "legacy" | "legacy_fallback"),
        "{row}"
    );
    assert_eq!(
        route == "unsupported" || refused,
        build.status != Some(0),
        "{row}"
    );
    if route == "unsupported" {
        assert!(first.is_some(), "a refusal without its reason: {row}");
    }
}

/// The record without what was asked for.
fn outcome(row: &Value) -> Value {
    let mut row = row.clone();
    for key in ["requestedPipeline", "requestedRoute"] {
        row.as_object_mut().unwrap().remove(key);
    }
    row
}

fn compare_modes(name: &str, target: &str) -> Option<(Build, Value)> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples")
        .join(name)
        .with_extension("shiki");
    let lab = Lab::new(&fs::read_to_string(path).unwrap())?;
    let mut modes = Vec::new();
    for pipeline in ["auto", "core"] {
        // The first pair of builds fills the cache, later ones hit it.
        let (cached, row) = lab.build(target, &["--pipeline", pipeline]);
        let (fresh, other) = lab.build(target, &["--pipeline", pipeline, "--no-cache"]);
        let label = format!("{name} {target} {pipeline}");
        assert!(cached == fresh, "{label}: the cache changed the build");
        assert_eq!(row, other, "{label}: the cache changed the route");
        assert_eq!(row["requestedPipeline"], pipeline);
        assert_eq!(row["target"], target);
        assert_eq!(row["command"], "build");
        modes.push((cached, row));
    }
    let core = modes.pop().unwrap();
    let auto = modes.pop().unwrap();
    // `auto` is the default.
    let (default, row) = lab.build(target, &[]);
    assert!(default == auto.0, "{name} {target}: default is not auto");
    assert_eq!(row, auto.1);
    if matches!(target, "native" | "wasm") {
        assert_ne!(auto.1["actualRoute"], "legacy_fallback", "{}", auto.1);
    }
    if target == "native" && auto.1["actualRoute"] == "unsupported" {
        // Both refuse at the same place and name the same construct; only the
        // advice differs (ADR 0368).
        assert_eq!(outcome(&auto.1), outcome(&core.1));
        let feature = auto.1["feature"].as_str().unwrap();
        for (build, _) in [&auto, &core] {
            assert_eq!((build.status, &build.artifact), (Some(1), &None));
            assert!(build.stderr.contains("error[SHK-B001]"), "{build:?}");
            assert!(build.stderr.contains(feature), "{build:?}");
        }
    } else if auto.1["actualRoute"] == "legacy_fallback" {
        // The one permitted difference. Both saw the same refusals first.
        assert_eq!(core.1["actualRoute"], "unsupported", "{}", core.1);
        assert_eq!(core.0.artifact, None);
        assert!(core.0.stderr.contains("SHK-B001"), "{}", core.0.stderr);
        let shared = auto.1["events"]
            .as_array()
            .unwrap()
            .iter()
            .take_while(|e| e["event"] != "fallback")
            .cloned()
            .collect::<Vec<_>>();
        assert_eq!(core.1["events"], json!(shared));
        assert_eq!(event(&auto.1, "fallback")["permittedBy"], "auto");
    } else {
        assert!(auto.0 == core.0, "{name} {target}: {auto:?} {core:?}");
        assert_eq!(outcome(&auto.1), outcome(&core.1));
    }
    Some(auto)
}

/// The macOS linker records the path of each linked archive, which is in a
/// temporary folder with a random name, and the code signature covers it.
/// Two equal builds differ there, with or without a trace. Only those bytes
/// are masked: the folder's random letters in `N_OSO` names, and then the
/// signature. Both must be in `__LINKEDIT`, which holds no program data.
/// Anything else, or a file that is not well-formed, stays as it is.
fn stable(mut bytes: Vec<u8>) -> Vec<u8> {
    for range in linker_noise(&bytes).unwrap_or_default() {
        bytes[range].fill(0);
    }
    bytes
}

const MACHO_64: u32 = 0xfeed_facf;
const HEADER: usize = 32;
const LC_SEGMENT_64: u32 = 0x19;
const LC_SYMTAB: u32 = 0x2;
const LC_CODE_SIGNATURE: u32 = 0x1d;
const N_OSO: u8 = 0x66;

/// The ranges `stable` masks in a 64-bit Mach-O file, or `None` if `bytes` is
/// not a well-formed one.
fn linker_noise(bytes: &[u8]) -> Option<Vec<Range<usize>>> {
    let word = |at: usize| Some(u32::from_le_bytes(*bytes.get(at..)?.first_chunk()?));
    let size = |at: usize| word(at).map(|n| n as usize);
    let long = |at: usize| {
        let long = u64::from_le_bytes(*bytes.get(at..)?.first_chunk()?);
        usize::try_from(long).ok()
    };
    let range = |start: usize, length: usize| {
        let range = start..start.checked_add(length)?;
        bytes.get(range.clone()).map(|_| range)
    };
    if word(0)? != MACHO_64 {
        return None;
    }
    let commands = range(HEADER, size(20)?)?;
    let (mut linkedit, mut segments) = (None, Vec::new());
    let (mut symbols, mut signature) = (None, None);
    let mut at = commands.start;
    for _ in 0..word(16)? {
        // The kind and the size are inside the commands, like the rest.
        let head = range(at, 8).filter(|r| r.end <= commands.end)?;
        let (kind, length) = (word(at)?, size(at + 4)?);
        let least = match kind {
            LC_SEGMENT_64 => 72,
            LC_SYMTAB => 24,
            LC_CODE_SIGNATURE => 16,
            _ => head.len(),
        };
        let end = range(at, length)?.end;
        if length < least || end > commands.end {
            return None;
        }
        let repeated = match kind {
            LC_SEGMENT_64 => {
                let file = range(long(at + 40)?, long(at + 48)?)?;
                if bytes[at + 8..at + 24] == *b"__LINKEDIT\0\0\0\0\0\0" {
                    linkedit.replace(file).is_some()
                } else {
                    segments.push(file);
                    false
                }
            }
            LC_SYMTAB => {
                let table = range(size(at + 8)?, size(at + 12)?.checked_mul(16)?)?;
                let names = range(size(at + 16)?, size(at + 20)?)?;
                symbols.replace((table, names)).is_some()
            }
            LC_CODE_SIGNATURE => {
                let data = range(size(at + 8)?, size(at + 12)?)?;
                signature.replace(data).is_some()
            }
            _ => false,
        };
        if repeated {
            return None;
        }
        at = end;
    }

    let (linkedit, (table, names)) = (linkedit?, symbols?);
    // The symbols, their names and the signature share no byte with each
    // other, the commands or a segment of the program.
    let mut others = segments;
    others.push(0..commands.end);
    for part in [Some(&table), Some(&names), signature.as_ref()] {
        let Some(part) = part else { continue };
        let inside = linkedit.start <= part.start && part.end <= linkedit.end;
        if !inside || others.iter().any(|o| overlap(o, part)) {
            return None;
        }
        others.push(part.clone());
    }

    let mut noise = Vec::new();
    for symbol in bytes[table].as_chunks::<16>().0 {
        if symbol[4] != N_OSO {
            continue;
        }
        let name = u32::from_le_bytes(*symbol.first_chunk()?) as usize;
        let start = names.start.checked_add(name)?;
        let name = bytes.get(start..names.end)?;
        let name = &name[..name.iter().position(|b| *b == 0)?];
        if let Some(letters) = random_letters(name) {
            noise.push(start + letters.start..start + letters.end);
        }
    }
    if !noise.is_empty() {
        noise.extend(signature);
    }
    Some(noise)
}

fn overlap(a: &Range<usize>, b: &Range<usize>) -> bool {
    a.start.max(b.start) < a.end.min(b.end)
}

/// The random letters in `.../.shikiXXXXXX/ARCHIVE.a(MEMBER)`.
fn random_letters(name: &[u8]) -> Option<Range<usize>> {
    const PREFIX: &[u8] = b".shiki";
    let archive = name.windows(3).position(|w| w == b".a(")?;
    let end = name[..archive].iter().rposition(|b| *b == b'/')?;
    let folder = name[..end].iter().rposition(|b| *b == b'/')? + 1;
    let letters = name[folder..end].strip_prefix(PREFIX)?;
    (letters.len() == 6 && letters.iter().all(u8::is_ascii_alphanumeric))
        .then_some(folder + PREFIX.len()..end)
}

// Where `macho` puts each load command, and then the program's data.
const DATA_COMMAND: usize = HEADER;
const LINKEDIT_COMMAND: usize = DATA_COMMAND + 72;
const SYMTAB_COMMAND: usize = LINKEDIT_COMMAND + 72;
const SIGNATURE_COMMAND: usize = SYMTAB_COMMAND + 24;
const DATA: usize = SIGNATURE_COMMAND + 16;

fn put(file: &mut [u8], at: usize, words: &[usize]) {
    for (i, word) in words.iter().enumerate() {
        let word = u32::try_from(*word).unwrap().to_le_bytes();
        file[at + 4 * i..][..4].copy_from_slice(&word);
    }
}

/// A Mach-O file with a data segment, one symbol per `(type, name)`, and a
/// signature. Without one, the last load command is of another kind.
fn macho(data: &[u8], symbols: &[(u8, &str)], signature: &[u8]) -> Vec<u8> {
    let (mut table, mut names) = (Vec::new(), vec![0]);
    for (kind, name) in symbols {
        let at = table.len();
        table.resize(at + 16, 0);
        put(&mut table, at, &[names.len(), usize::from(*kind)]);
        names.extend(name.bytes().chain([0]));
    }
    let linkedit = DATA + data.len();
    let strings = linkedit + table.len();
    let end = strings + names.len();
    let mut out = vec![0; DATA];
    let magic = MACHO_64 as usize;
    put(&mut out, 0, &[magic, 0, 0, 2, 4, DATA - HEADER]);
    for (at, name, file) in [
        (DATA_COMMAND, "__DATA", DATA..linkedit),
        (
            LINKEDIT_COMMAND,
            "__LINKEDIT",
            linkedit..end + signature.len(),
        ),
    ] {
        put(&mut out, at, &[LC_SEGMENT_64 as usize, 72]);
        out[at + 8..][..name.len()].copy_from_slice(name.as_bytes());
        put(&mut out, at + 40, &[file.start, 0, file.len(), 0]);
    }
    let symtab = [LC_SYMTAB as usize, 24, linkedit, symbols.len()];
    put(&mut out, SYMTAB_COMMAND, &symtab);
    put(&mut out, SYMTAB_COMMAND + 16, &[strings, names.len()]);
    if signature.is_empty() {
        put(&mut out, SIGNATURE_COMMAND, &[0x1b, 16]);
    } else {
        let command = [LC_CODE_SIGNATURE as usize, 16, end, signature.len()];
        put(&mut out, SIGNATURE_COMMAND, &command);
    }
    for part in [data, &table, &names, signature] {
        out.extend(part);
    }
    out
}

const ARCHIVE: (u8, &str) = (N_OSO, "/tmp/.shikiABCDEF/providers.a(core.o)");

#[test]
fn only_the_archive_folder_and_the_signature_are_masked() {
    let other = (N_OSO, "/tmp/.shikiUVWXYZ/providers.a(core.o)");
    let first = macho(b"data", &[ARCHIVE], b"\xfa\xde\x0c\xc0one");
    let second = macho(b"data", &[other], b"\xfa\xde\x0c\xc0two");
    assert_ne!(first, second);
    assert_eq!(stable(first.clone()), stable(second));
    let masked = (N_OSO, "/tmp/.shiki\0\0\0\0\0\0/providers.a(core.o)");
    assert_eq!(stable(first), macho(b"data", &[masked], &[0; 7]));

    // The signature alone is no reason to ignore it.
    let signed = macho(b"data", &[], b"\xfa\xde\x0c\xc0one");
    assert_eq!(stable(signed.clone()), signed);
    // Names of other symbols, and of other files, are kept.
    for symbol in [
        (0x64, ARCHIVE.1),
        (0x0f, ARCHIVE.1),
        (N_OSO, "/tmp/.shikiABCDEF/program.o"),
        (N_OSO, "/tmp/.shikiABCDEF/more/providers.a(core.o)"),
    ] {
        let file = macho(b"data", &[symbol], b"signature");
        assert_eq!(stable(file.clone()), file, "{symbol:?}");
    }
}

#[test]
fn application_paths_like_the_archive_folder_stay_distinct() {
    let build = |data: &[u8]| stable(macho(data, &[ARCHIVE], b"signature"));
    let first = build(b"/.shikiABCDEF/data\0");
    let second = build(b"/.shikiUVWXYZ/data\0");
    assert_ne!(first, second);
    assert!(first.windows(18).any(|w| w == b"/.shikiABCDEF/data"));
    assert!(second.windows(18).any(|w| w == b"/.shikiUVWXYZ/data"));
}

#[test]
fn unsigned_data_like_a_signature_is_kept() {
    let build = |data: &[u8]| macho(data, &[ARCHIVE], b"");
    let data = b"before\xfa\xde\x0c\xc0after";
    let file = build(data);
    let result = stable(file.clone());
    assert_eq!(result.len(), file.len());
    let changed = (0..file.len()).filter(|i| file[*i] != result[*i]);
    let letters = file.windows(6).position(|w| w == b"ABCDEF").unwrap();
    assert!(changed.eq(letters..letters + 6));
    assert_ne!(result, stable(build(b"before\xfa\xde\x0c\xc0other")));
}

#[test]
fn malformed_files_are_kept() {
    let file = macho(b"data", &[ARCHIVE], b"signature");
    for length in 0..file.len() {
        assert_eq!(stable(file[..length].to_vec()), file[..length]);
    }
    let commands = DATA - HEADER;
    for (at, value) in [
        // The size of all commands: past the file, and too small for them.
        (20, file.len()),
        (20, commands - 8),
        (20, commands - 16),
        // The size of one command.
        (DATA_COMMAND + 4, 64),
        (LINKEDIT_COMMAND + 4, 64),
        (SYMTAB_COMMAND + 4, 16),
        (SIGNATURE_COMMAND + 4, 8),
        (SIGNATURE_COMMAND + 4, 24),
        // A second signature in place of the symbols, and the reverse.
        (SYMTAB_COMMAND, LC_CODE_SIGNATURE as usize),
        (SIGNATURE_COMMAND, LC_SYMTAB as usize),
        // No `__LINKEDIT`.
        (LINKEDIT_COMMAND + 8, 0),
    ] {
        let mut file = file.clone();
        put(&mut file, at, &[value]);
        assert_eq!(stable(file.clone()), file, "{value} at {at}");
    }
}

#[test]
fn a_command_without_a_size_ends_the_search() {
    for at in [DATA_COMMAND, SYMTAB_COMMAND, SIGNATURE_COMMAND] {
        for size in [0, 7] {
            let mut file = macho(b"data", &[ARCHIVE], b"signature");
            put(&mut file, 16, &[u32::MAX as usize]);
            put(&mut file, at + 4, &[size]);
            assert_eq!(stable(file.clone()), file, "{size} at {at}");
        }
    }
    // Also when it is the last command.
    let mut file = macho(b"data", &[ARCHIVE], b"signature");
    put(&mut file, SIGNATURE_COMMAND + 4, &[0]);
    assert_eq!(stable(file.clone()), file);
}

#[test]
fn a_signature_outside_its_segment_is_not_masked() {
    let build = |data: &[u8], start: usize, length: usize| {
        let mut file = macho(data, &[ARCHIVE], b"signature");
        put(&mut file, SIGNATURE_COMMAND + 8, &[start, length]);
        file
    };
    let first = build(b"AAAA", DATA, 4);
    let second = build(b"BBBB", DATA, 4);
    assert_ne!(stable(first.clone()), stable(second));
    assert_eq!(stable(first.clone()), first);
    // The commands, the end of the data, the symbols and their names.
    let names = first.len() - b"signature".len() - 4;
    for start in [HEADER, DATA + 3, DATA + 4, names] {
        let file = build(b"AAAA", start, 4);
        assert_eq!(stable(file.clone()), file, "{start}");
    }
    // `__LINKEDIT` may not cover the program's data either.
    let mut file = first;
    put(&mut file, LINKEDIT_COMMAND + 40, &[0, 0, DATA + 4]);
    assert_eq!(stable(file.clone()), file);
}

#[test]
fn names_outside_their_segment_are_not_masked() {
    let build = |folder: &str| {
        let data = format!("\0/tmp/.shiki{folder}/providers.a(core.o)\0");
        let mut file = macho(data.as_bytes(), &[ARCHIVE], b"signature");
        put(&mut file, SYMTAB_COMMAND + 16, &[DATA, data.len()]);
        file
    };
    let first = build("ABCDEF");
    assert_eq!(stable(first.clone()), first);
    assert_ne!(stable(first), stable(build("UVWXYZ")));
}

const EXAMPLES: [&str; 4] = ["hello", "dataframe", "effects", "portable_async"];

fn check_target_example(target: &str, name: &str) {
    let Some((build, row)) = compare_modes(name, target) else {
        return;
    };
    if target == "native" {
        // Native keeps the record it had before events were added.
        assert_eq!(row["frontend"], "stage2");
        for key in ["stage2", "events"] {
            assert!(row.get(key).is_none(), "{row}");
        }
        return;
    }
    if name == "hello" || name == "dataframe" && target == "wasm" {
        assert_eq!(row["actualRoute"], "core", "{name} {target}: {row}");
    }
    if target == "js" {
        // What is compared above must not be two missing files.
        assert_eq!(build.artifact.is_some(), build.status == Some(0));
        assert!(name != "hello" || build.size() > 0, "{}", build.stderr);
        if build.artifact.is_some() {
            let names: Vec<_> = build.companions.iter().map(|(n, _)| n.as_str()).collect();
            assert_eq!(names, ["out.mjs.map"]);
        }
    } else {
        assert_eq!(row["frontend"], "stage2", "{row}");
        assert_eq!(
            build.size() > BUNDLE,
            row["actualRoute"] == "legacy_fallback",
            "{name} {target}: {} bytes, {row}",
            build.size()
        );
    }
}

fn check_target(target: &str) {
    for name in EXAMPLES {
        // By far the slowest to compile. It covers the WASM targets.
        if name == "dataframe" && matches!(target, "js" | "native") {
            continue;
        }
        check_target_example(target, name);
    }
}

#[test]
fn tracing_preserves_preview1_builds_hello() {
    check_target_example("wasm", "hello");
}

#[test]
fn tracing_preserves_preview1_builds_dataframe() {
    check_target_example("wasm", "dataframe");
}

#[test]
fn tracing_preserves_preview1_builds_effects() {
    check_target_example("wasm", "effects");
}

#[test]
fn tracing_preserves_preview1_builds_portable_async() {
    check_target_example("wasm", "portable_async");
}

#[test]
fn tracing_preserves_wasip2_builds_hello() {
    check_target_example("wasip2", "hello");
}

#[test]
fn tracing_preserves_wasip2_builds_dataframe() {
    check_target_example("wasip2", "dataframe");
}

#[test]
fn tracing_preserves_wasip2_builds_effects() {
    check_target_example("wasip2", "effects");
}

#[test]
fn tracing_preserves_wasip2_builds_portable_async() {
    check_target_example("wasip2", "portable_async");
}

#[test]
fn tracing_preserves_wasmgc_builds_hello() {
    check_target_example("wasm-gc", "hello");
}

#[test]
fn tracing_preserves_wasmgc_builds_dataframe() {
    check_target_example("wasm-gc", "dataframe");
}

#[test]
fn tracing_preserves_wasmgc_builds_effects() {
    check_target_example("wasm-gc", "effects");
}

#[test]
fn tracing_preserves_wasmgc_builds_portable_async() {
    check_target_example("wasm-gc", "portable_async");
}

#[test]
fn tracing_preserves_javascript_builds() {
    check_target("js");
}

#[test]
fn tracing_preserves_native_builds() {
    check_target("native");
}

#[test]
fn stage2_link_steps_are_events() {
    let source = "import std.crypto\nfn main() -> Result[Unit, String] effects { Console } {\n  println(crypto.hmac_sha256([1], [2])?.len())\n  Ok(())\n}\n";
    let Some(lab) = Lab::new(source) else { return };
    let row = lab.build("wasm", &[]).1;
    assert_eq!(events(&row), ["provider_linked", "output"], "{row}");
    let row = lab.build("wasip2", &[]).1;
    assert_eq!(
        events(&row),
        ["provider_linked", "adapter_attached", "output"],
        "{row}"
    );
    let adapter = event(&row, "adapter_attached");
    assert_eq!(adapter["adapter"], "wasi_snapshot_preview1");
    assert_eq!(adapter["world"], "command");
}

/// Preview 1 no longer falls back automatically (ADR 0373): `auto` refuses
/// `http.shiki` with `SHK-B001`, while explicit `--pipeline legacy` still
/// reaches the bundle checker (and fails there because `http.shiki` has no `main`).
#[test]
fn a_refused_bundle_is_the_last_event() {
    // A request handler needs a network, and the runner needs a `main`.
    let source = include_str!("../../../benchmarks/wasm/http.shiki");
    let Some(lab) = Lab::new(source) else { return };
    let (build, row) = lab.build("wasm", &[]);
    assert_eq!((build.status, &build.artifact), (Some(1), &None));
    assert_eq!(
        events(&row),
        ["stage2_rejected", "handoff", "host_rejected"],
        "{row}"
    );
    assert_eq!(row["feature"], row["events"][0]["feature"]);
    assert_eq!(row["actualRoute"], "unsupported");

    let (legacy, row) = lab.build("wasm", &["--pipeline", "legacy"]);
    assert_eq!((legacy.status, &legacy.artifact), (Some(1), &None));
    assert_eq!(events(&row), ["host_rejected"], "{row}");
    assert_eq!(row["events"][0]["phase"], "bundle");
    assert_eq!(row["actualRoute"], "legacy");
}

/// The environment selects a pipeline exactly as the flag does.
#[test]
fn environment_and_flag_select_the_same_route() {
    let Some(lab) = Lab::new(HELLO) else { return };
    let shiki = Path::new(env!("CARGO_BIN_EXE_shiki"));
    let args = ["build", "main.shiki", "--target", "wasm", "-o", "out"];
    for pipeline in ["core", "legacy"] {
        let (build, row) = lab.build("wasm", &["--pipeline", pipeline]);
        let (other, env) = lab.observe(shiki, &args, &[("SHIKI_PIPELINE", pipeline)]);
        assert!(
            build == other,
            "{pipeline}: {} {}",
            build.stderr,
            other.stderr
        );
        assert_eq!(Some(&row), env.as_ref());
        assert_eq!(build.status, Some(0), "{}", build.stderr);
        assert_eq!(row["actualRoute"], pipeline);
        assert_eq!(build.size() > BUNDLE, pipeline == "legacy");
        if pipeline == "legacy" {
            assert!(
                build.stderr.starts_with("warning[SHK-B007]: "),
                "{}",
                build.stderr
            );
        } else {
            assert_eq!(build.stderr, "");
        }
    }
    for (extra, env) in [
        (&["--pipeline", "fast"][..], &[][..]),
        (&[][..], &[("SHIKI_PIPELINE", "fast")][..]),
    ] {
        let args = [&args[..], extra].concat();
        let (build, row) = lab.observe(shiki, &args, env);
        assert_eq!(build.status, Some(2), "{}", build.stderr);
        assert_eq!((build.artifact, row), (None, None));
    }
}

// Simd belongs to the host, which falls back to the bundled runner on WASI.
const HANDOFF: &str =
    "fn main() effects { Console } {\n  println(Simd.splat[Int, 4](1).reduce_add())\n}\n";

// Async generators belong to the host and fail both WasmGC generators.
const ASYNC_HANDOFF: &str = "async generator fn count() -> AsyncStream[Int] effects { Async } {\n  yield 1\n}\nasync fn main() effects { Async, Console } {\n  let s = count()\n  println(await s.next())\n}\n";

#[test]
fn a_handoff_keeps_the_first_reason_and_the_final_route() {
    let Some(lab) = Lab::new(HANDOFF) else { return };
    let (auto, row) = lab.build("wasm", &[]);
    assert_eq!((auto.status, &auto.artifact), (Some(1), &None));
    assert!(auto.stderr.contains("SHK-B001"), "{}", auto.stderr);
    assert_eq!(
        events(&row),
        ["stage2_rejected", "handoff", "host_rejected"],
        "{row}"
    );
    let first = event(&row, "stage2_rejected");
    assert_eq!(first["phase"], "requirement");
    assert_eq!(first["code"], "SHK-B001");
    assert_eq!(first["feature"], "Simd");
    assert_eq!(
        first["span"],
        json!({"file": "main.shiki", "startByte": 42, "endByte": 46})
    );
    assert_eq!((&first["line"], &first["column"]), (&json!(2), &json!(11)));
    assert_eq!(event(&row, "handoff")["to"], "host");
    assert_eq!(row["frontend"], "stage2");
    assert_eq!(row["actualRoute"], "unsupported");
    assert_eq!(row["reason"], "core_unsupported");

    let (core, row) = lab.build("wasm", &["--pipeline", "core"]);
    assert_eq!(core.status, Some(1));
    assert!(core.stderr.contains("--pipeline core"), "{}", core.stderr);
    assert_eq!(
        events(&row),
        ["stage2_rejected", "handoff", "host_rejected"],
        "{row}"
    );
    assert_eq!(row["feature"], "Simd");
    assert_eq!(row["actualRoute"], "unsupported");
    assert_eq!(row["frontend"], "stage2");

    // Explicit `--pipeline legacy` still bundles with a deprecation warning.
    let (legacy, row) = lab.build("wasm", &["--pipeline", "legacy"]);
    assert_eq!(legacy.status, Some(0), "{}", legacy.stderr);
    assert!(
        legacy.stderr.starts_with("warning[SHK-B007]: "),
        "{}",
        legacy.stderr
    );
    assert_eq!(row["actualRoute"], "legacy");
    assert_eq!(event(&row, "output")["artifact"], "bundled_runner");
    assert!(legacy.size() > BUNDLE);
}

/// A checker error selects no backend, whoever reports it.
#[test]
fn checker_errors_have_no_route() {
    let source = "fn main() { let x: Int = \"a\" }\n";
    let Some(lab) = Lab::new(source) else { return };
    let shiki = Path::new(env!("CARGO_BIN_EXE_shiki"));
    for target in ["wasm", "wasip2", "wasm-gc"] {
        for pipeline in ["auto", "core"] {
            let args = [
                "build",
                "main.shiki",
                "--target",
                target,
                "--pipeline",
                pipeline,
                "--format=json",
                "-o",
                "out",
            ];
            let (build, row) = lab.observe(shiki, &args, &[]);
            assert_eq!(build.status, Some(1));
            let d: Value = serde_json::from_str(&build.stderr).unwrap();
            assert_eq!(d["code"], "SHK-T001", "{d}");
            assert_eq!((build.artifact, row), (None, None));
        }
    }
}

/// Replace the cached module by one that parses but does not validate, as a
/// broken emitter would produce.
fn poison(lab: &Lab, target: &str, pipeline: &str) {
    const INVALID: &str = "0061736d010000000105016000017f030201000a040102000b";
    // Both pipelines share the entry, so drop one poisoned before.
    let _ = fs::remove_dir_all(lab.dir.path().join("cache"));
    let mut cmd = lab.command(Path::new(env!("CARGO_BIN_EXE_shiki")));
    if let Some(stage) = &lab.stage {
        cmd.env("SHIKI_STAGE2_BIN", stage);
    }
    let log = cmd
        .args(["build", "main.shiki", "--target", target, "-o", "out"])
        .args(["--pipeline", pipeline])
        .env("SHIKI_CACHE_TRACE", "1")
        .output()
        .unwrap();
    assert!(log.status.success(), "{log:?}");
    let log = String::from_utf8(log.stderr).unwrap();
    let key = log
        .lines()
        .find(|l| l.contains(" graph build "))
        .and_then(|l| l.split(' ').next_back())
        .unwrap_or_else(|| panic!("no cache entry: {log}"));
    fn find(dir: &Path, name: &str) -> Option<PathBuf> {
        fs::read_dir(dir).unwrap().find_map(|entry| {
            let path = entry.unwrap().path();
            if path.is_dir() {
                find(&path, name)
            } else {
                path.ends_with(name).then_some(path)
            }
        })
    }
    let path = find(&lab.dir.path().join("cache"), key).expect("cache file");
    let data = format!("{INVALID}\0");
    let mut hash = Sha256::new();
    for field in [key, &data] {
        hash.update((field.len() as u64).to_le_bytes());
        hash.update(field);
    }
    fs::write(path, [&hash.finalize()[..], data.as_bytes()].concat()).unwrap();
}

#[test]
fn a_rejected_module_is_never_published_and_is_recorded_once() {
    let Some(lab) = Lab::new(HELLO) else { return };
    for target in ["wasm", "wasip2"] {
        for pipeline in ["auto", "core"] {
            poison(&lab, target, pipeline);
            let (build, row) = lab.build(target, &["--pipeline", pipeline]);
            assert_eq!(build.status, Some(0), "{}", build.stderr);
            // The host generates a new module. That is still direct output.
            let mut expected = vec!["validator_rejected", "handoff"];
            if target == "wasip2" {
                expected.push("adapter_attached");
            }
            expected.push("output");
            assert_eq!(events(&row), expected, "{row}");
            let first = event(&row, "validator_rejected");
            assert_eq!(first["by"], "stage2");
            assert!(
                first["feature"].as_str().unwrap().contains("type mismatch"),
                "{first}"
            );
            assert_eq!(row["feature"], first["feature"]);
            assert_eq!(event(&row, "output")["by"], "host");
            assert_eq!(row["actualRoute"], "core");
            assert!(build.size() < BUNDLE);
        }
    }
    // For a program with imports, both `auto` and `core` regenerate directly
    // instead of bundling the interpreter (ADR 0373).
    fs::write(
        lab.dir.path().join("dep.shiki"),
        "module dep\npub fn text() -> String { \"dep\" }\n",
    )
    .unwrap();
    fs::write(
        lab.dir.path().join("main.shiki"),
        "import dep\nfn main() effects { Console } { println(dep.text()) }\n",
    )
    .unwrap();
    for pipeline in ["auto", "core"] {
        poison(&lab, "wasm", pipeline);
        let (build, row) = lab.build("wasm", &["--pipeline", pipeline]);
        assert_eq!(build.status, Some(0), "{pipeline}: {}", build.stderr);
        assert_eq!(
            events(&row),
            ["validator_rejected", "handoff", "output"],
            "{row}"
        );
        assert_eq!(row["feature"], event(&row, "validator_rejected")["feature"]);
        assert_eq!(row["actualRoute"], "core");
        assert_eq!(event(&row, "output")["artifact"], "direct");
        assert!(build.size() < BUNDLE);
    }
}

fn large_program() -> String {
    // More than 50,000 expressions in one function.
    let list = vec!["1"; 60_000].join(", ");
    format!(
        "fn small() {{}}\nfn table() -> Int {{ [{list}].len() }}\nfn main() effects {{ Console }} {{ println(table()) }}\n"
    )
}

fn check_large(lab: &Lab, extra: &[&str], frontend: &str) {
    let source = fs::read_to_string(lab.dir.path().join("main.shiki")).unwrap();
    let (build, row) = lab.build("wasm", extra);
    assert_eq!((build.status, &build.artifact), (Some(1), &None));
    assert!(build.stderr.contains("SHK-B001"), "{}", build.stderr);
    let mut expected = vec!["large_function"];
    if frontend == "stage2" {
        expected.extend(["handoff", "host_rejected"]);
    }
    assert_eq!(events(&row), expected, "{row}");
    let first = event(&row, "large_function");
    assert_eq!(
        first["feature"],
        "function exceeds direct WASI expression budget"
    );
    let at = source.find("table").unwrap();
    assert_eq!(
        first["span"],
        json!({"file": "main.shiki", "startByte": at, "endByte": at + 5})
    );
    assert_eq!(row["frontend"], frontend);
    assert_eq!(row["actualRoute"], "unsupported");
    assert_eq!(row["reason"], "core_unsupported");
}

/// Only an embedded compiler routes by size before Stage 2 sees the program.
/// Without one, the host applies the same shortcut itself.
#[test]
fn the_large_function_shortcut_is_recorded_once() {
    let lab = Lab::with(None, &large_program());
    check_large(&lab, &["--frontend", "stage0"], "stage0");
    if cfg!(shiki_embedded_stage2) {
        check_large(&lab, &[], "stage2");
        check_large(&lab, &["--no-cache"], "stage2");
    }
}

/// Numbers from a development build must not pass for Stage 2 results.
#[test]
fn builds_without_stage2_say_so() {
    let lab = Lab::with(None, HELLO);
    let (build, row) = lab.build("wasm", &["--frontend", "stage0"]);
    assert_eq!(build.status, Some(0), "{}", build.stderr);
    assert_eq!(row["frontend"], "stage0");
    assert_eq!(row["actualRoute"], "core");
    assert_eq!(events(&row), ["output"]);
    if !cfg!(shiki_embedded_stage2) {
        assert_eq!(row["stage2"], "absent");
        let (same, default) = lab.build("wasm", &[]);
        assert!(build == same);
        assert_eq!(row, default);
    }
}

/// A standalone compiler has nobody to hand a program to.
#[test]
fn a_standalone_stage2_records_its_refusal() {
    let Some(lab) = Lab::new(HANDOFF) else { return };
    let Some(stage) = lab.stage.clone() else {
        return;
    };
    let args = ["build", "main.shiki", "--target", "wasm", "-o", "out"];
    let (build, row) = lab.observe(&stage, &args, &[]);
    let row = row.expect("no route record");
    assert_ne!(build.status, Some(0));
    check_events(&row, &build);
    assert_eq!(events(&row), ["stage2_rejected"], "{row}");
    assert_eq!(row["actualRoute"], "unsupported");
    assert_eq!(row["frontend"], "stage2");
    assert_eq!(row["stage2"], "external");
    fs::write(lab.dir.path().join("main.shiki"), HELLO).unwrap();
    let (build, row) = lab.observe(&stage, &args, &[]);
    assert_eq!(build.status, Some(0), "{}", build.stderr);
    let row = row.expect("no route record");
    check_events(&row, &build);
    assert_eq!(row["actualRoute"], "core");
}

/// WasmGC tries two generators for numeric programs, in an order that depends
/// on the imports. The second refusal must not hide the first.
#[test]
fn a_failed_numeric_retry_keeps_the_first_reason() {
    const LOWERING: &str = "wasm-gc does not support async state machine subset";
    for (import, order) in [("std.numpy", [true, false]), ("std.linalg", [false, true])] {
        let source = format!("import {import}\n{ASYNC_HANDOFF}");
        let Some(lab) = Lab::new(&source) else { return };
        let (build, row) = lab.build("wasm-gc", &[]);
        assert_eq!(build.status, Some(1));
        assert_eq!(
            events(&row),
            [
                "stage2_rejected",
                "handoff",
                "host_rejected",
                "host_rejected"
            ],
            "{row}"
        );
        for (i, lowering) in order.into_iter().enumerate() {
            let feature = row["events"][i + 2]["feature"].as_str().unwrap();
            assert_eq!(feature.contains(LOWERING), lowering, "{import}: {row}");
        }
    }
}

#[test]
fn webgpu_records_have_every_field() {
    let Some(lab) = Lab::new(HELLO) else { return };
    let shiki = Path::new(env!("CARGO_BIN_EXE_shiki"));
    for (target, out) in [("wasm-gc", "out.wasm"), ("js", "out.mjs")] {
        let args = ["build", "main.shiki", "--target", target, "--webgpu"];
        let build = |extra: &[&str]| lab.observe(shiki, &[&args[..], extra].concat(), &[]);
        let (built, row) = build(&["-o", out]);
        let row = row.expect("no route record");
        assert_eq!(built.status, Some(0), "{}", built.stderr);
        check_events(&row, &built);
        assert_eq!(events(&row), ["output"], "{row}");
        assert_eq!(event(&row, "output")["artifact"], "direct");
        assert_eq!(event(&row, "output")["by"], "stage2");
        assert_eq!(row["target"], target);
        assert_eq!(row["command"], "build");
        assert_eq!(row["actualRoute"], "core");
        assert_eq!(row["requestedPipeline"], "auto");
        assert_eq!(row["requestedRoute"], "auto");
        assert_eq!(row["frontend"], "stage2");
        let embedded = lab.stage.is_none();
        let binary = if embedded { "embedded" } else { "external" };
        assert_eq!(row["stage2"], binary);
        assert_eq!(built.companions.len(), usize::from(target == "wasm-gc"));

        let (refused, row) = build(&["-o", out, "--pipeline", "legacy"]);
        let row = row.expect("no route record");
        assert_eq!((refused.status, refused.artifact), (Some(1), None));
        assert_eq!(row["actualRoute"], "unsupported");
        assert_eq!(row["reason"], "legacy_pipeline_unsupported");
        assert_eq!(row["target"], target);
    }
}

/// Library targets have no legacy generator to select.
#[test]
fn legacy_libraries_are_refused_before_output() {
    let source = include_str!("../../../examples/interop/reading.shiki");
    let shiki = Path::new(env!("CARGO_BIN_EXE_shiki"));
    let mut labs = vec![(Lab::with(None, source), &["--frontend", "stage0"][..])];
    labs.extend(Lab::new(source).map(|lab| (lab, &[][..])));
    for (lab, frontend) in labs {
        for (target, out) in [
            ("component", "out.wasm"),
            ("wit", "out.wit"),
            ("browser", "out.mjs"),
        ] {
            let args = ["build", "main.shiki", "--target", target, "-o", out];
            let args = [&args[..], frontend].concat();
            let flag = [&args[..], &["--pipeline", "legacy"]].concat();
            let by_flag = lab.observe(shiki, &flag, &[]);
            let by_env = lab.observe(shiki, &args, &[("SHIKI_PIPELINE", "legacy")]);
            assert!(by_flag == by_env, "{by_flag:?} {by_env:?}");
            let (build, row) = by_flag;
            let row = row.expect("no route record");
            assert_eq!((build.status, build.artifact), (Some(1), None));
            assert_eq!(build.companions, []);
            assert!(build.stderr.contains("--pipeline legacy"), "{row}");
            assert_eq!(row["actualRoute"], "unsupported");
            assert_eq!(row["reason"], "legacy_pipeline_unsupported");
            assert_eq!(row["target"], target);
            assert_eq!(row["events"], json!([]));
        }
    }
}

/// An unknown pipeline is a usage error, whatever else is wrong.
#[test]
fn unknown_pipelines_fail_first() {
    let shiki = Path::new(env!("CARGO_BIN_EXE_shiki"));
    let mut labs = vec![Lab::with(None, HELLO)];
    labs.extend(Lab::new(HELLO));
    for lab in &labs {
        let test = ["test", "missing.shiki", "--target", "jit"];
        let flag = [&test[..], &["--pipeline", "fast"]].concat();
        for (args, env) in [
            (&flag[..], &[][..]),
            (&test[..], &[("SHIKI_PIPELINE", "fast")][..]),
        ] {
            let (build, row) = lab.observe(shiki, args, env);
            assert_eq!(build.status, Some(2), "{args:?} {}", build.stderr);
            assert_eq!(row, None);
        }
        // Other tests have no pipeline, so the variable does not concern them.
        let args = ["test", "main.shiki"];
        let (build, _) = lab.observe(shiki, &args, &[("SHIKI_PIPELINE", "fast")]);
        assert_ne!(build.status, Some(2), "{}", build.stderr);
    }
    // The standalone driver reads the variable without the host's help.
    let Some(lab) = labs.pop().filter(|lab| lab.stage.is_some()) else {
        return;
    };
    let stage = lab.stage.clone().unwrap();
    for (target, out) in [
        ("wasm", "out"),
        ("wasip2", "out"),
        ("wasm-gc", "out"),
        ("js", "out.mjs"),
        ("wit", "out.wit"),
        ("native", "out"),
    ] {
        let args = ["build", "main.shiki", "--target", target, "-o", out];
        let (build, row) = lab.observe(&stage, &args, &[("SHIKI_PIPELINE", "fast")]);
        assert_eq!(build.status, Some(2), "{target} {}", build.stderr);
        assert_eq!((build.artifact, row), (None, None), "{target}");
        if target == "wasm" {
            let (build, row) = lab.observe(&stage, &args, &[("SHIKI_PIPELINE", "legacy")]);
            assert_eq!((build.status, build.artifact, row), (Some(2), None, None));
            let (build, row) = lab.observe(&stage, &args, &[("SHIKI_PIPELINE", "core")]);
            assert_eq!(build.status, Some(0), "{}", build.stderr);
            assert_eq!(row.unwrap()["requestedPipeline"], "core");
        }
    }
}

/// The standalone driver has no host to refuse `legacy` or an unknown name.
#[test]
fn the_standalone_driver_refuses_legacy_itself() {
    let source = include_str!("../../../examples/interop/reading.shiki");
    let Some(lab) = Lab::new(source) else { return };
    let Some(stage) = lab.stage.clone() else {
        return;
    };
    let build = |target, out| vec!["build", "main.shiki", "--target", target, "-o", out];
    let mut gc = build("wasm-gc", "out.wasm");
    gc.push("--webgpu");
    for (args, target) in [
        (vec!["science", "--target", "gpu"], "gpu"),
        (build("component", "out.wasm"), "component"),
        (build("wit", "out.wit"), "wit"),
        (build("browser", "out.mjs"), "browser"),
        (build("wasip2", "out.wasm"), "wasip2"),
        (build("gpu", "out"), "gpu"),
        (gc, "wasm-gc"),
        (vec!["run", "main.shiki", "--target", "wasip2"], "wasip2"),
    ] {
        let flag = [&args[..], &["--pipeline", "legacy"]].concat();
        let by_flag = lab.observe(&stage, &flag, &[]);
        let by_env = lab.observe(&stage, &args, &[("SHIKI_PIPELINE", "legacy")]);
        assert!(by_flag == by_env, "{by_flag:?} {by_env:?}");
        let (build, row) = by_flag;
        let row = row.unwrap_or_else(|| panic!("no route record: {args:?} {}", build.stderr));
        assert_eq!((build.status, build.artifact), (Some(1), None), "{args:?}");
        assert_eq!(build.companions, []);
        assert!(build.stderr.contains("SHK-B001"), "{}", build.stderr);
        assert_eq!(row["command"], args[0]);
        assert_eq!(row["target"], target);
        assert_eq!(row["requestedPipeline"], "legacy");
        assert_eq!(row["actualRoute"], "unsupported");
        assert_eq!(row["reason"], "legacy_pipeline_unsupported");
        assert_eq!(row["frontend"], "stage2");
        assert_eq!(row["stage2"], "external");
        assert_eq!(row["events"], json!([]));

        let (build, row) = lab.observe(&stage, &args, &[("SHIKI_PIPELINE", "fast")]);
        assert_eq!(build.status, Some(2), "{args:?} {}", build.stderr);
        assert_eq!((build.artifact, row), (None, None), "{args:?}");
    }
}

#[cfg(unix)]
fn script(path: &Path, text: &str) {
    use std::os::unix::fs::PermissionsExt;
    fs::write(path, format!("#!/bin/sh\n{text}")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// A guest can run for ever or be killed. Its route must be on disk before
/// it starts, so the runtime itself is replaced by a look at the trace.
#[cfg(unix)]
#[test]
fn a_run_is_recorded_before_the_guest_starts() {
    let mut labs = vec![(Lab::with(None, HELLO), &["--frontend", "stage0"][..])];
    labs.extend(Lab::new(HELLO).map(|lab| (lab, &[][..])));
    for (lab, frontend) in labs {
        let bin = lab.dir.path().join("bin");
        fs::create_dir(&bin).unwrap();
        script(&bin.join("wasmtime"), "cat \"$SHIKI_PIPELINE_TRACE\"\n");
        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
        for target in ["wasm", "wasip2"] {
            let trace = lab.dir.path().join("trace.jsonl");
            let _ = fs::remove_file(&trace);
            let mut cmd = lab.command(Path::new(env!("CARGO_BIN_EXE_shiki")));
            if let Some(stage) = &lab.stage {
                cmd.env("SHIKI_STAGE2_BIN", stage);
            }
            let out = cmd
                .args(["run", "main.shiki", "--target", target])
                .args(frontend)
                .env("PATH", &path)
                .env("SHIKI_PIPELINE_TRACE", &trace)
                .output()
                .unwrap();
            assert!(out.status.success(), "{target}: {out:?}");
            let seen = String::from_utf8(out.stdout).unwrap();
            let row: Value =
                serde_json::from_str(&seen).unwrap_or_else(|e| panic!("{target}: {e}: {seen:?}"));
            assert_eq!(row["command"], "run");
            assert_eq!(row["target"], target);
            assert_eq!(row["actualRoute"], "core");
            let stage0 = !frontend.is_empty();
            assert_eq!(row["frontend"], if stage0 { "stage0" } else { "stage2" });
            assert_eq!(fs::read_to_string(&trace).unwrap(), seen, "written twice");
        }
    }
}

/// The event file only observes a separate compiler. Whatever happens to it,
/// the host takes the program over as if nobody had asked for a trace.
#[cfg(unix)]
#[test]
fn a_damaged_event_file_does_not_stop_a_handoff() {
    let mut lab = Lab::with(None, HELLO);
    // The interpreted emitter. The handoffs below must give the same bytes.
    let direct = lab.build("wasm", &["--frontend", "stage0"]).0;
    let stage = lab.dir.path().join("stage2");
    lab.stage = Some(stage.clone());
    lab.compiled = true;
    for damage in [
        "",
        "printf '[{\"event\":\"stage2_rej' > \"$events\"",
        "printf '{}' > \"$events\"",
        "printf '[1]' > \"$events\"",
        "printf '\\377\\376' > \"$events\"",
        "mkdir \"$events\"",
    ] {
        script(
            &stage,
            &format!(
                ": > \"$SHIKI_STAGE2_HANDOFF\"\nevents=$SHIKI_STAGE2_HANDOFF.events\n{damage}\n"
            ),
        );
        let (build, row) = lab.build("wasm", &[]);
        assert!(build == direct, "{damage}: {}", build.stderr);
        assert_eq!(events(&row), ["stage2_rejected", "handoff", "output"]);
        assert_eq!(event(&row, "stage2_rejected")["phase"], "unknown");
        assert_eq!(row["actualRoute"], "core");
    }
}
