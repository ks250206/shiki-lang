//! #583. File, stream, process and system operations of standalone binaries.
//! The interpreter is the reference for output, diagnostics and the files that
//! remain. Every run starts from the same directory at the same path.
use super::{Command, Path, RUST, Value, fs, success};
use std::{
    cell::Cell,
    io::{Seek, Write},
    path::PathBuf,
    process::Output,
    process::Stdio,
};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/host");
// The macOS shell has no -I option, so the script itself takes it.
const PYTHON: &str = r#"#!/bin/sh
case "$1 $2 $3" in
"-I bridge.py read") exec /bin/cat "$4" ;;
"-I bridge.py write") exec /bin/cp "$4" "$5" ;;
esac
exit 2
"#;
const INPUT: &[u8] = b"first\nsecond\nrest";

struct Suite<'a> {
    work: PathBuf,
    src: &'a Path,
    exe: &'a Path,
    build: &'a dyn Fn(),
    /// Whether each run starts with large.bin, a sparse file over 16 MiB, and
    /// links inside the granted directory.
    large: Cell<bool>,
}

impl Suite<'_> {
    fn fixture(&self, name: &str) {
        fs::copy(Path::new(FIXTURES).join(name), self.src).unwrap();
        (self.build)();
    }

    /// The program that stands in for `python -I bridge.py read|write`.
    fn python(&self) -> String {
        self.work.join("python").to_str().unwrap().into()
    }

    fn policy(&self) -> Value {
        let argv = |xs: &[&str]| serde_json::json!({ "argv": xs });
        let shell = "pwd; echo $NAME $HOME; echo bad >&2; exit 4";
        let mut cat = argv(&["/bin/cat"]);
        cat["stdin"] = true.into();
        let mut named = argv(&["/bin/sh", "-c", shell]);
        named["env"] = serde_json::json!({"NAME": "試料"});
        named["cwd"] = self.work.join("work").to_str().unwrap().into();
        let mut spawns = vec![
            argv(&["/bin/sh", "-c", "exit 3"]),
            cat,
            named,
            argv(&["/bin/missing"]),
            argv(&["/bin/sh", "-c", "kill -9 $$"]),
            argv(&["/bin/sleep", "30"]),
        ];
        let python = self.python();
        for args in [
            &["read", "table.arrow"][..],
            &["write", "table.json", "table.arrow"],
            &["read", "signal.h5"],
            &["write", "signal.json", "signal.h5"],
        ] {
            spawns.push(argv(&[&[&python, "-I", "bridge.py"], args].concat()));
        }
        serde_json::json!({
            "files": {"root": ".", "allow": ["read", "create", "modify"], "temp": "tmp"},
            "file_limit": 4096,
            "timeout_ms": 1000,
            "clock": true,
            "random": true,
            "environment": ["SHIKI_HOST_TEST", "SHIKI_HOST_MISSING"],
            "signals": ["hangup", "terminate"],
            "system": ["platform", "pid", "cwd", "home_dir"],
            "processes": [
                ["/bin/echo", "plain", ""],
                ["/bin/sh", "-c", "kill -HUP $PPID; kill -TERM $PPID"],
            ],
            "spawns": spawns,
        })
    }

    fn reset(&self, policy: &str) {
        let _ = fs::remove_dir_all(&self.work);
        for dir in ["tmp", "work"] {
            fs::create_dir_all(self.work.join(dir)).unwrap();
        }
        for (name, text) in [
            ("policy.json", policy),
            ("in.txt", "alpha\nbeta\n"),
            ("keep.txt", "keep"),
            ("other.txt", "other"),
            ("gone.txt", "gone"),
            ("empty.txt", ""),
            ("python", PYTHON),
        ] {
            fs::write(self.work.join(name), text).unwrap();
        }
        if self.large.get() {
            let mut file = fs::File::create(self.work.join("large.bin")).unwrap();
            file.set_len(16 * 1024 * 1024 + 3).unwrap();
            file.seek(std::io::SeekFrom::End(0)).unwrap();
            file.write_all(b"last\n!").unwrap();
            // Links that stay inside the granted directory.
            fs::create_dir(self.work.join("real")).unwrap();
            fs::write(self.work.join("real/f"), "inside").unwrap();
            for (to, link) in [
                ("real", "alias"),
                ("real/f", "file"),
                ("nowhere", "dangling"),
                ("..", "real/up"),
            ] {
                std::os::unix::fs::symlink(to, self.work.join(link)).unwrap();
            }
        }
        let executable = std::os::unix::fs::PermissionsExt::from_mode(0o755);
        fs::set_permissions(self.python(), executable).unwrap();
        // The link leaves the granted directory.
        std::os::unix::fs::symlink("..", self.work.join("link")).unwrap();
    }

    fn run(&self, mut cmd: Command, policy: &str, args: &[&str]) -> (Output, Vec<Entry>) {
        self.reset(policy);
        let mut child = cmd
            .current_dir(&self.work)
            .env("SHIKI_HOST_TEST", "17")
            .env_remove("SHIKI_HOST_MISSING")
            .env_remove("SHIKI_DIAGNOSTIC_FORMAT")
            .env("SHIKI_BACKTRACE", "never")
            .args(["--policy", "policy.json", "--"])
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // A program that rejects its policy never reads the input.
        let _ = child.stdin.take().unwrap().write_all(INPUT);
        let output = child.wait_with_output().unwrap();
        let mut tree = Vec::new();
        entries(&self.work, "", &mut tree);
        (output, tree)
    }

    fn native(&self, json: bool, policy: &str, args: &[&str]) -> (Output, Vec<Entry>) {
        let mut cmd = Command::new(self.exe);
        cmd.env("SHIKI_NATIVE_COUNTS", "1");
        if json {
            cmd.arg("--format=json");
        }
        self.run(cmd, policy, args)
    }

    /// Run both and compare everything a program can leave behind. The
    /// interpreter keeps standard error for its own diagnostics in JSON mode.
    fn compare(&self, json: bool, policy: &str, args: &[&str]) -> (Output, Vec<Entry>) {
        let mut cmd = Command::new(RUST);
        cmd.args(["run", "--frontend", "stage0", "--target=interpreter"]);
        if json {
            cmd.arg("--format=json");
        }
        cmd.arg(self.src);
        let (expected, files) = self.run(cmd, policy, args);
        let (actual, tree) = self.native(json, policy, args);
        let context = format!("{policy} {args:?}\n{expected:?}\n{actual:?}");
        assert_eq!(
            String::from_utf8_lossy(&actual.stdout),
            String::from_utf8_lossy(&expected.stdout),
            "{context}"
        );
        assert_eq!(actual.status.code(), expected.status.code(), "{context}");
        assert_eq!(tree, files, "{context}");
        balanced(&actual);
        let (actual_text, actual_error) = messages(&actual.stderr);
        let (expected_text, expected_error) = messages(&expected.stderr);
        assert_eq!(actual_text, expected_text, "{context}");
        assert_eq!(actual_error.is_some(), expected_error.is_some());
        if let (Some(a), Some(e)) = (actual_error, expected_error) {
            for key in ["code", "message", "line", "column", "endLine", "endColumn"] {
                assert_eq!(a[key], e[key], "{context}");
            }
        }
        (actual, tree)
    }
}

type Entry = (String, Option<Vec<u8>>);

fn entries(dir: &Path, prefix: &str, out: &mut Vec<Entry>) {
    let mut names: Vec<_> = fs::read_dir(dir).unwrap().map(|e| e.unwrap()).collect();
    names.sort_by_key(|e| e.file_name());
    for entry in names {
        let path = format!("{prefix}/{}", entry.file_name().to_str().unwrap());
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            out.push((path.clone(), None));
            entries(&entry.path(), &path, out);
        } else if kind.is_file() {
            out.push((path, Some(fs::read(entry.path()).unwrap())));
        } else {
            out.push((path, None));
        }
    }
}

fn count(output: &Output, name: &str) -> Option<usize> {
    let text = String::from_utf8_lossy(&output.stderr).into_owned();
    text.split_whitespace()
        .find_map(|s| s.strip_prefix(name)?.strip_prefix('='))
        .map(|n| n.parse().unwrap())
}

/// Every block and every host handle is released, however the program ends.
fn balanced(output: &Output) {
    let blocks = count(output, "alloc_count");
    assert!(blocks.is_some_and(|n| n != 0), "{output:?}");
    assert_eq!(blocks, count(output, "free_count"), "{output:?}");
    assert_eq!(
        count(output, "host_open_count"),
        count(output, "host_drop_count"),
        "{output:?}"
    );
    // Only a program with tasks has these (ADR 0352).
    for kind in ["tasks", "waiters", "handles", "messages", "timers"] {
        let left = count(output, &format!("live_{kind}"));
        assert!(left.is_none_or(|n| n == 0), "{output:?}");
    }
}

/// Split standard error into the program's own text and its diagnostic.
fn messages(stderr: &[u8]) -> (String, Option<Value>) {
    let mut text = String::new();
    let mut error = None;
    for line in String::from_utf8_lossy(stderr).lines() {
        if line.starts_with("{\"code\"") {
            error = Some(serde_json::from_str(line).unwrap());
        } else if !line.contains("_count=") && !line.contains("async_workers=") {
            text += line;
            text.push('\n');
        }
    }
    (text, error)
}

fn symbols(exe: &Path) -> Vec<String> {
    use object::{Object, ObjectSymbol};
    let bytes = fs::read(exe).unwrap();
    let file = object::File::parse(&*bytes).unwrap();
    file.symbols()
        .chain(file.dynamic_symbols())
        .filter_map(|s| s.name().ok())
        // Mach-O adds an underscore and ELF may add a version.
        .map(|s| s.trim_start_matches('_').split('@').next().unwrap().into())
        .collect()
}

fn links(names: &[String], wanted: &str) -> bool {
    names.iter().any(|n| n == wanted)
}

pub fn check(dir: &Path, src: &Path, exe: &Path, providers: bool, build: impl Fn()) {
    let suite = Suite {
        work: dir.join("host"),
        src,
        exe,
        build: &build,
        large: Cell::new(false),
    };
    let policy = suite.policy().to_string();
    operations(&suite, &policy, providers);
    random_access(&suite, &policy);
    cleanup(&suite, &policy);
    grants(&suite);
}

fn operations(suite: &Suite, policy: &str, providers: bool) {
    let work = suite.work.join("work");
    for name in [
        "files", "streams", "generic", "system", "process", "signals",
    ] {
        suite.fixture(&format!("{name}.shiki"));
        let (output, _) = suite.compare(false, policy, &[work.to_str().unwrap()]);
        success(output);
    }
    let names = symbols(suite.exe);
    assert!(links(&names, "fork"), "{names:?}");
    suite.fixture("cli.shiki");
    let (output, _) = suite.compare(false, policy, &[]);
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    // ADR 0349. A small tool links neither the provider archive nor the
    // process and signal operations.
    suite.fixture("light.shiki");
    success(suite.compare(false, policy, &["one", "二"]).0);
    let names = symbols(suite.exe);
    assert!(links(&names, "main"), "{names:?}");
    for name in ["fork", "vfork", "execve", "execv", "waitpid", "sigaction"] {
        assert!(!links(&names, name), "{name}");
    }
    assert!(!names.iter().any(|n| n.starts_with("shiki_provider")));
    if providers {
        for name in ["formats", "values"] {
            suite.fixture(&format!("{name}.shiki"));
            success(suite.compare(false, policy, &[&suite.python()]).0);
        }
        // Only the domains in use are linked from the archive.
        let names = symbols(suite.exe);
        assert!(links(&names, "shiki_provider_v1_packet_science"));
        assert!(!links(&names, "shiki_provider_v1_packet_compress"));
        assert!(!links(&names, "fork"));
    }
}

/// ADR 0381. Offsets beyond 16 MiB, every rejected position and each missing
/// permission have the results of the interpreter.
fn random_access(suite: &Suite, policy: &str) {
    suite.large.set(true);
    suite.fixture("random.shiki");
    success(suite.compare(false, policy, &[]).0);
    let files = |allow: &str| format!(r#"{{"files":{{"root":".","allow":[{allow}]}}}}"#);
    for (policy, changes) in [
        ("{}".into(), false),
        (r#"{"read_root":"."}"#.into(), false),
        (r#"{"modify_root":"."}"#.into(), true),
        (files(r#""read""#), false),
        (files(r#""create""#), false),
        (files(r#""read","create""#), false),
        (files(r#""modify""#), true),
        // A file larger than the limit can be read and changed in place.
        (
            r#"{"files":{"root":".","allow":["read","modify"]},"file_limit":3}"#.into(),
            true,
        ),
    ] {
        let (output, tree) = suite.compare(true, &policy, &[]);
        success(output);
        assert!(!tree.iter().any(|(p, _)| p == "/missing.txt"), "{policy}");
        // Only the write that passes through no link reaches the file.
        let inside = tree.iter().find(|(p, _)| p == "/real/f").unwrap();
        let expected: &[u8] = if changes { b"iNside" } else { b"inside" };
        assert_eq!(inside.1.as_deref(), Some(expected), "{policy}");
        suite.reset(&policy);
        let mut before = Vec::new();
        entries(&suite.work, "", &mut before);
        assert_eq!(tree != before, changes, "{policy}");
    }
    suite.large.set(false);
}

fn cleanup(suite: &Suite, policy: &str) {
    suite.fixture("cleanup.shiki");
    for (how, code) in [
        ("ok", 0),
        ("error", 1),
        ("host", 1),
        ("exit", 9),
        ("trap", 1),
        ("timeout", 0),
    ] {
        let (output, tree) = suite.compare(true, policy, &[how]);
        assert_eq!(output.status.code(), Some(code), "{how}");
        assert_eq!(count(&output, "host_open_count"), Some(3), "{how}");
        // The temporary directory is gone with its contents.
        assert!(!tree.iter().any(|(p, _)| p.starts_with("/tmp/")), "{how}");
    }
}

fn grants(suite: &Suite) {
    suite.fixture("grants.shiki");
    let untouched = |tree: &[Entry], policy: &str| {
        suite.reset(policy);
        let mut before = Vec::new();
        entries(&suite.work, "", &mut before);
        assert_eq!(tree, before, "{policy}");
    };
    let spawn = r#"["/bin/sh","-c","echo ran > ran.txt"]"#;
    let run = r#"["/bin/sh","-c","echo ran > run.txt"]"#;
    // Nothing below may write a file, delete one or start a program.
    for policy in [
        "{}".into(),
        r#"{"read_root":"."}"#.into(),
        r#"{"files":{"root":".","allow":["read"],"temp":"tmp"}}"#.into(),
        r#"{"files":{"root":"work","allow":["read"]},"timeout_ms":5}"#.into(),
        // A grant covers the whole argument list, never a prefix.
        r#"{"processes":[["/bin/sh","-c"]],"spawns":[{"argv":["/bin/sh","-c"]}]}"#.into(),
        // Each list only grants its own operation.
        format!(r#"{{"processes":[{spawn}],"spawns":[{{"argv":{run}}}]}}"#),
        format!(r#"{{"spawns":[{{"argv":{spawn},"env":{{"A":"other"}}}}]}}"#),
        r#"{"clock":false,"random":false,"environment":[],"system":["pid"],"signals":[]}"#.into(),
        r#"{"clock":true,"random":true,"environment":["SHIKI_HOST_TEST"],"system":["platform","hostname","cwd","home_dir","temp_dir"],"signals":["interrupt"]}"#.into(),
    ] {
        let (output, tree) = suite.compare(true, &policy, &[]);
        success(output);
        untouched(&tree, &policy);
    }
    for policy in [
        r#"{"create_root":"."}"#.into(),
        r#"{"modify_root":"."}"#.into(),
        r#"{"read_root":".","create_root":"tmp","modify_root":"work"}"#.into(),
        r#"{"files":{"root":".","allow":["read","create"],"temp":"tmp"}}"#.into(),
        r#"{"files":{"root":".","allow":["create","modify"],"temp":"tmp"}}"#.into(),
        r#"{"files":{"root":".","allow":["read","modify"],"temp":"tmp"}}"#.into(),
        r#"{"files":{"root":".","allow":["read","create","modify"],"temp":"tmp"},"file_limit":4}"#
            .into(),
        format!(r#"{{"processes":[{run}],"spawns":[{{"argv":{spawn}}}]}}"#),
        format!(r#"{{"spawns":[{{"argv":{spawn},"env":{{"A":"b"}}}}]}}"#),
    ] {
        let policy: String = policy;
        success(suite.compare(true, &policy, &[]).0);
    }
    // An invalid document stops the program before its first operation.
    for policy in [
        r#"{"files":{"root":"."}}"#,
        r#"{"files":{"root":".","allow":[]}}"#,
        r#"{"files":{"root":".","allow":["read"]},"modify_root":"."}"#,
        r#"{"files":{"root":".","allow":["read","create"],"temp":"../x"}}"#,
        r#"{"files":{"root":"missing","allow":["read","create"]}}"#,
        r#"{"read_root":".","timeout_ms":0}"#,
        r#"{"timeout_ms":1.5}"#,
        r#"{"environment":["A=B"]}"#,
        r#"{"system":["uptime"]}"#,
        r#"{"signals":["hangup","hangup"]}"#,
        r#"{"processes":["/bin/sh"]}"#,
        r#"{"spawns":[{"argv":["/bin/sh"],"shell":true}]}"#,
        r#"{"spawns":[{"argv":["/bin/sh"],"env":{"A":1}}]}"#,
        r#"{"create_root":".""#,
    ] {
        let (output, tree) = suite.native(true, policy, &[]);
        assert_eq!(output.status.code(), Some(2), "{policy} {output:?}");
        assert!(output.stdout.is_empty(), "{policy} {output:?}");
        untouched(&tree, policy);
        let mut cmd = Command::new(RUST);
        cmd.args(["run", "--frontend", "stage0"]).arg(suite.src);
        let (reference, tree) = suite.run(cmd, policy, &[]);
        assert!(!reference.status.success(), "{policy}");
        untouched(&tree, policy);
    }
}
