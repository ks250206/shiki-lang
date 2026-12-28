//! Help, usage errors, messages and output files of the command line.
#![cfg(not(target_family = "wasm"))]
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};

fn shiki(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_shiki"))
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

const ALL_COMMANDS: &[&str] = &[
    "run",
    "check",
    "build",
    "test",
    "fmt",
    "lint",
    "doc",
    "show",
    "bench",
    "prove",
    "policy",
    "debug",
    "fuzz",
    "profile",
    "science",
    "kernel",
    "model",
    "explain",
    "new",
    "init",
    "add",
    "remove",
    "lock",
    "update",
    "publish",
    "mirror",
    "sbom",
    "abi",
    "plot",
    "wit-bindings",
    "wasm-gc-bundle",
    "notebook",
    "compat",
    "repl",
    "lsp",
    "mcp",
    "inspect",
    "patch",
    "cache",
    "guide",
    "doctor",
    "help",
];

#[test]
fn every_command_answers_help_and_shiki_help_names_one() {
    let dir = tempfile::tempdir().unwrap();

    // Top-level overview: `shiki -h`, `shiki --help`, and `shiki help` are identical,
    // categorized, concise, and list every command once.
    let overview = text(&shiki(dir.path(), &["--help"]).stdout);
    assert_eq!(overview, text(&shiki(dir.path(), &["-h"]).stdout));
    assert_eq!(overview, text(&shiki(dir.path(), &["help"]).stdout));
    assert!(overview.contains("Usage: shiki [--frontend stage0] <COMMAND> [ARGS]..."));
    assert!(overview.contains("Global options:\n"));
    assert!(overview.contains("Common command options (pass after <COMMAND>):\n"));
    for category in [
        "Development:",
        "Verification & Diagnostics:",
        "Packages & Workspaces:",
        "Interop, Plots & Notebooks:",
        "IDE, Guidance & Maintenance:",
    ] {
        assert!(
            overview.contains(category),
            "overview missing category {category}:\n{overview}"
        );
    }
    assert!(overview.contains("shiki <COMMAND> --help"));
    assert!(overview.contains("shiki help --all"));

    // Every command works with `<CMD> -h`, `<CMD> --help`, and `help <CMD>`.
    for &cmd in ALL_COMMANDS {
        let prefix = format!("  {cmd} ");
        assert_eq!(
            overview.lines().filter(|l| l.starts_with(&prefix)).count(),
            1,
            "overview must list '{cmd}' exactly once"
        );
        let by_long = shiki(dir.path(), &[cmd, "--help"]);
        let by_short = shiki(dir.path(), &[cmd, "-h"]);
        let by_help = shiki(dir.path(), &["help", cmd]);
        assert_eq!(by_long.status.code(), Some(0), "{cmd} --help: {by_long:?}");
        assert_eq!(by_short.status.code(), Some(0), "{cmd} -h: {by_short:?}");
        assert_eq!(by_help.status.code(), Some(0), "help {cmd}: {by_help:?}");
        let stdout = text(&by_long.stdout);
        assert_eq!(stdout, text(&by_short.stdout), "{cmd} -h vs --help");
        assert_eq!(stdout, text(&by_help.stdout), "help {cmd} vs --help");
        assert!(
            stdout.starts_with("Usage:\n")
                && stdout.contains(&format!("shiki {cmd}"))
                && stdout.contains("\nOptions:\n")
                && stdout.contains("\nExamples:\n"),
            "{cmd} --help missing structured sections:\n{stdout}"
        );
    }

    // `shiki help --all` prints the complete flat synopsis including build --profile/--pipeline.
    let all_out = shiki(dir.path(), &["help", "--all"]);
    assert_eq!(all_out.status.code(), Some(0), "{all_out:?}");
    let all_text = text(&all_out.stdout);
    assert!(
        all_text
            .contains("shiki plot FILE.shiki|- -o FILE.svg|pdf|eps|png|tiff [--dpi N] [--force]"),
        "{all_text}"
    );
    assert!(
        all_text.contains("shiki help [COMMAND | --all]"),
        "{all_text}"
    );
    assert!(
        all_text.contains("--profile typed|checked")
            && all_text.contains("--pipeline auto|core|legacy"),
        "{all_text}"
    );

    // Invalid top-level help invocations must exit 2 with a usage error.
    for bad in [
        &["--help", "extra"][..],
        &["-h", "--bogus"][..],
        &["--bogus", "--help"][..],
        &["--version", "--help"][..],
        &["tset", "--help"][..],
    ] {
        let out = shiki(dir.path(), bad);
        assert_eq!(out.status.code(), Some(2), "{bad:?}: {out:?}");
        assert!(
            text(&out.stderr).starts_with("error: "),
            "{bad:?}: {}",
            text(&out.stderr)
        );
    }

    // Spot-check precision details in per-command help.
    let run_help = text(&shiki(dir.path(), &["run", "--help"]).stdout);
    assert!(
        run_help.contains("Allow the executed program to read standard input"),
        "{run_help}"
    );
    let build_help = text(&shiki(dir.path(), &["build", "--help"]).stdout);
    assert!(
        build_help.contains(
            "shiki build [file.shiki|directory] --target js --bindings typescript -o DIR"
        ) && build_help
            .contains("shiki build [file.shiki|directory] --target native|wasm --explain"),
        "{build_help}"
    );
    let mirror_help = text(&shiki(dir.path(), &["mirror", "--help"]).stdout);
    assert!(
        mirror_help.contains("https://example.com/registry/"),
        "{mirror_help}"
    );
    let bench_help = text(&shiki(dir.path(), &["bench", "--help"]).stdout);
    assert!(
        bench_help.contains("shiki bench --suite arrays")
            && bench_help.contains("--format text|json"),
        "{bench_help}"
    );
    let debug_help = text(&shiki(dir.path(), &["debug", "--help"]).stdout);
    assert!(
        debug_help.contains("cannot combine with --format json"),
        "{debug_help}"
    );
    let add_help = text(&shiki(dir.path(), &["add", "--help"]).stdout);
    assert!(add_help.contains("--offline"), "{add_help}");
    let kernel_help = text(&shiki(dir.path(), &["kernel", "--help"]).stdout);
    let model_help = text(&shiki(dir.path(), &["model", "--help"]).stdout);
    assert!(kernel_help.contains("--format json"), "{kernel_help}");
    assert!(model_help.contains("--format json"), "{model_help}");

    // A file name before the flag does not matter; after `--` it belongs to
    // the program.
    let out = shiki(dir.path(), &["notebook", "missing.shiki", "--help"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let out = shiki(dir.path(), &["help", "test"]);
    assert_eq!(out.status.code(), Some(0));
    let test_help = text(&out.stdout);
    assert!(
        test_help.contains("--timeout-ms N") && test_help.contains("--watch"),
        "{test_help}"
    );
    let out = shiki(dir.path(), &["help", "tset"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(
        text(&out.stderr).starts_with("error: unknown command 'tset'"),
        "{out:?}"
    );
    let out = shiki(dir.path(), &["plot", "--help"]);
    assert_eq!(out.status.code(), Some(0));
    let plot_help = text(&out.stdout);
    assert!(
        plot_help.contains("--force")
            && plot_help.contains("Replace an existing regular file")
            && plot_help.contains("Inkscape 1.x"),
        "{plot_help}"
    );
}

#[test]
fn plot_usage_errors_exit_2_and_program_errors_have_positions() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    fs::write(d.join("bad.shiki"), "fn main() { let x: Int = \"a\" }\n").unwrap();
    for args in [
        &["plot", "bad.shiki", "-o", "fig.jpg"][..],
        &["plot", "bad.shiki", "-o", "fig.svg", "--dpi", "10"],
        &["plot", "bad.shiki"],
        &["plot", "bad.shiki", "--width", "3"],
    ] {
        let out = shiki(d, args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
        assert!(text(&out.stderr).starts_with("error: "), "{out:?}");
    }
    let out = shiki(d, &["plot", "bad.shiki", "-o", "fig.svg"]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        text(&out.stderr),
        "bad.shiki:1:26: error[SHK-T001]: expected Int, found String\n"
    );
}

#[cfg(unix)]
#[test]
fn build_outputs_get_the_mode_of_an_ordinary_new_file() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    fs::write(
        d.join("m.shiki"),
        "pub fn add(a: Int, b: Int) -> Int { a + b }\n",
    )
    .unwrap();
    // What the umask of this process leaves of 0666.
    fs::write(d.join("plain"), "").unwrap();
    let expected = fs::metadata(d.join("plain")).unwrap().permissions().mode() & 0o777;
    let out = shiki(d, &["build", "m.shiki", "--target", "js", "-o", "m.js"]);
    assert!(out.status.success(), "{out:?}");
    let out = shiki(d, &["build", "m.shiki", "--target", "wit", "-o", "m.wit"]);
    assert!(out.status.success(), "{out:?}");
    for file in ["m.js", "m.js.map", "m.wit"] {
        let mode = fs::metadata(d.join(file)).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, expected, "{file}");
    }
}

#[test]
fn init_package_messages() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().join("lib-only");
    fs::create_dir_all(d.join("src")).unwrap();
    fs::write(d.join("src/lib.shiki"), "pub fn one() -> Int { 1 }\n").unwrap();
    let out = shiki(&d, &["init"]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        text(&out.stdout),
        "initialized library package 'lib-only' in ./\n"
    );
    assert!(!d.join("src/main.shiki").exists());
    let out = shiki(&d, &["init"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr).contains("this directory already has a shiki.toml"),
        "{out:?}"
    );
    let out = shiki(&d, &["check", "--locked"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr)
            .contains("--locked needs shiki.lock, which does not exist yet; run shiki lock first"),
        "{out:?}"
    );
    // fmt without arguments outside a package says why it failed.
    let out = shiki(dir.path(), &["fmt"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr).starts_with("error: no shiki.toml found"),
        "{out:?}"
    );
}

#[test]
fn repl_type_without_an_expression_says_what_is_missing() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .arg("repl")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b":type\n:type 1 + 2\n")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(text(&out.stdout), "Int\n");
    assert_eq!(
        text(&out.stderr),
        "error: :type needs an expression, as in :type 1 + 2\n"
    );
}

/// The first line of a diagnostic stays `file:line:column: ...`; the source
/// line and carets follow only on a terminal or with SHIKI_EXCERPT=1, and
/// check JSON carries the same positions as lint JSON (ADR 0132).
#[test]
fn diagnostics_show_an_excerpt_on_request_and_positions_in_json() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    fs::write(
        d.join("e.shiki"),
        "fn main() {\n  let x: Int = \"abc\"\n}\n",
    )
    .unwrap();
    let plain = shiki(d, &["check", "e.shiki"]);
    assert_eq!(
        text(&plain.stderr),
        "e.shiki:2:16: error[SHK-T001]: expected Int, found String\n"
    );
    let shown = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .args(["check", "e.shiki"])
        .current_dir(d)
        .env("SHIKI_EXCERPT", "1")
        .output()
        .unwrap();
    assert_eq!(
        text(&shown.stderr),
        "e.shiki:2:16: error[SHK-T001]: expected Int, found String\n  |\n2 |   let x: Int = \"abc\"\n  |                ^^^^^\n"
    );
    let json = shiki(d, &["check", "e.shiki", "--format", "json"]);
    let value: serde_json::Value = serde_json::from_slice(&json.stderr).unwrap();
    assert_eq!(
        (
            &value["line"],
            &value["column"],
            &value["endLine"],
            &value["endColumn"]
        ),
        (&2.into(), &16.into(), &2.into(), &21.into())
    );
    fs::write(d.join("w.shiki"), "pub fn f(x: Int, y: Int) -> Int { x }\n").unwrap();
    let lint = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .args(["lint", "w.shiki"])
        .current_dir(d)
        .env("SHIKI_EXCERPT", "1")
        .output()
        .unwrap();
    assert_eq!(
        text(&lint.stderr),
        "w.shiki:1:18: warning[SHK-W001]: unused parameter y\n  |\n1 | pub fn f(x: Int, y: Int) -> Int { x }\n  |                  ^\n"
    );
}

fn is_cli_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_'
}

fn contains_exact_token(doc: &str, token: &str) -> bool {
    let bytes = doc.as_bytes();
    let mut start = 0;
    while let Some(rel) = doc[start..].find(token) {
        let idx = start + rel;
        let end = idx + token.len();
        let before_ok = idx == 0 || !is_cli_token_byte(bytes[idx - 1]);
        let after_ok = end == bytes.len() || !is_cli_token_byte(bytes[end]);
        if before_ok && after_ok {
            return true;
        }
        start = idx + 1;
    }
    false
}

fn contains_command_mention(doc: &str, cmd: &str) -> bool {
    let bytes = doc.as_bytes();
    let mut start = 0;
    while let Some(rel) = doc[start..].find("shiki") {
        let idx = start + rel;
        let before_ok = idx == 0 || !is_cli_token_byte(bytes[idx - 1]);
        let after_shiki = idx + "shiki".len();
        if before_ok && after_shiki < bytes.len() && bytes[after_shiki].is_ascii_whitespace() {
            let rest = doc[after_shiki..].trim_start_matches(|c: char| c.is_ascii_whitespace());
            if let Some(after_cmd) = rest.strip_prefix(cmd) {
                if after_cmd.is_empty() || !is_cli_token_byte(after_cmd.as_bytes()[0]) {
                    return true;
                }
            } else if let Some(group) = rest.strip_prefix('<')
                && let Some(close) = group.find('>')
                && contains_exact_token(&group[..close], cmd)
            {
                return true;
            }
        }
        start = idx + 1;
    }
    false
}

#[test]
fn token_boundary_matcher_rejects_prefix_and_suffix_substrings() {
    assert!(!contains_command_mention(
        "Run `shiki fuzz-extra file.shiki`",
        "fuzz"
    ));
    assert!(contains_command_mention(
        "Run `shiki fuzz file.shiki`",
        "fuzz"
    ));
    assert!(contains_command_mention(
        "Run `shiki <fmt|check|lint>`",
        "check"
    ));
    assert!(!contains_exact_token(
        "Error `SHK-T006x` happened",
        "SHK-T006"
    ));
    assert!(contains_exact_token(
        "Error `SHK-T006` happened",
        "SHK-T006"
    ));
    assert!(!contains_exact_token("Pass `--webgpu_extra`", "--webgpu"));
    assert!(contains_exact_token("Pass `--webgpu`", "--webgpu"));
}

#[test]
fn cli_reference_docs_cover_every_help_flag_and_explain_code() {
    let dir = tempfile::tempdir().unwrap();
    let overview_out = shiki(dir.path(), &["--help"]);
    assert_eq!(overview_out.status.code(), Some(0));
    let all_out = shiki(dir.path(), &["help", "--all"]);
    assert_eq!(all_out.status.code(), Some(0));

    let mut help_texts = vec![text(&overview_out.stdout), text(&all_out.stdout)];
    for &cmd in ALL_COMMANDS {
        let out = shiki(dir.path(), &[cmd, "--help"]);
        assert_eq!(out.status.code(), Some(0), "{cmd} --help: {out:?}");
        help_texts.push(text(&out.stdout));
    }

    // Collect every long flag (`--foo`) and command/subcommand mentioned across
    // `shiki --help`, `shiki help --all`, and every `shiki <CMD> --help`.
    let mut help_flags = std::collections::BTreeSet::new();
    let mut help_commands = std::collections::BTreeSet::new();
    let mut help_subcommands = std::collections::BTreeSet::new();
    for help_text in &help_texts {
        let bytes = help_text.as_bytes();
        let mut i = 0;
        while i + 2 < bytes.len() {
            let prev_ok = i == 0 || !is_cli_token_byte(bytes[i - 1]);
            if prev_ok
                && bytes[i] == b'-'
                && bytes[i + 1] == b'-'
                && bytes[i + 2].is_ascii_lowercase()
            {
                let mut j = i + 2;
                while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'-') {
                    j += 1;
                }
                if j == bytes.len() || !is_cli_token_byte(bytes[j]) {
                    help_flags.insert(help_text[i..j].to_owned());
                }
                i = j;
                continue;
            }
            i += 1;
        }
        let mut in_examples = false;
        for raw_line in help_text.lines() {
            let trimmed = raw_line.trim();
            if trimmed == "Examples:" {
                in_examples = true;
                continue;
            }
            if !raw_line.starts_with(' ') && !trimmed.is_empty() {
                in_examples = false;
            }
            if in_examples {
                continue;
            }
            let body = trimmed.trim_start_matches("Usage: ");
            let Some(rest) = body.strip_prefix("shiki ") else {
                continue;
            };
            let mut parts = rest.split_whitespace();
            let Some(head) = parts.next() else { continue };
            let is_cmd_word = |s: &str| {
                s.starts_with(|c: char| c.is_ascii_lowercase())
                    && s.bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            };
            if let Some(group) = head.strip_prefix('<').and_then(|s| s.strip_suffix('>')) {
                for item in group.split('|') {
                    if is_cmd_word(item) {
                        help_commands.insert(item.to_owned());
                    }
                }
            } else if is_cmd_word(head) {
                help_commands.insert(head.to_owned());
                if let Some(sub) = parts.next()
                    && is_cmd_word(sub)
                {
                    help_subcommands.insert(format!("{head} {sub}"));
                }
            }
        }
    }
    assert!(
        help_flags.len() >= 70,
        "unexpectedly few HELP flags: {}",
        help_flags.len()
    );
    help_flags.insert("--frontend".to_owned());

    // Collect every SHK-* code registered in development.rs `explain()`.
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dev_rs = fs::read_to_string(root.join("crates/shiki-cli/src/development.rs")).unwrap();
    let explain_start = dev_rs
        .find("fn explain(code: &str) -> Option<&'static str> {")
        .unwrap();
    let explain_end = dev_rs[explain_start..].find("\n}").unwrap() + explain_start;
    let explain_body = &dev_rs[explain_start..explain_end];
    let mut explain_codes = std::collections::BTreeSet::new();
    let mut rest = explain_body;
    while let Some(pos) = rest.find("\"SHK-") {
        let candidate = &rest[pos + 1..];
        if let Some(end) = candidate.find('"') {
            let code = &candidate[..end];
            if code.len() == 8 && code.starts_with("SHK-") {
                explain_codes.insert(code.to_owned());
            }
            rest = &candidate[end + 1..];
        } else {
            break;
        }
    }
    assert!(
        explain_codes.len() >= 70,
        "unexpectedly few explain codes: {}",
        explain_codes.len()
    );

    // Spot-check that `shiki explain` recognizes an extracted code.
    let exp = shiki(dir.path(), &["explain", "SHK-T006"]);
    assert_eq!(exp.status.code(), Some(0), "{exp:?}");

    for rel in [
        "docs/src/content/docs/reference/cli.md",
        "docs/src/content/docs/en/reference/cli.md",
    ] {
        let doc = fs::read_to_string(root.join(rel)).unwrap();
        for cmd in &help_commands {
            assert!(
                contains_command_mention(&doc, cmd),
                "{rel} is missing command `shiki {cmd}` from `shiki --help`"
            );
        }
        for sub in &help_subcommands {
            assert!(
                contains_exact_token(&doc, &format!("shiki {sub}")),
                "{rel} is missing subcommand `shiki {sub}` from `shiki --help`"
            );
        }
        for flag in &help_flags {
            assert!(
                contains_exact_token(&doc, flag),
                "{rel} is missing CLI flag {flag} from `shiki --help`"
            );
        }
        for code in &explain_codes {
            assert!(
                contains_exact_token(&doc, code),
                "{rel} is missing diagnostic code {code} from `shiki explain`"
            );
        }
    }
}
