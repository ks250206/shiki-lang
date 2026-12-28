//! Exercise the same single-file installation and plain pipes as an offline reader.
#![cfg(not(target_family = "wasm"))]

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const TOPICS: &[&str] = &[
    "generics",
    "traits",
    "effects",
    "contracts",
    "testing",
    "performance",
];

fn binary(dir: &Path) -> PathBuf {
    dir.join(format!("shiki{}", std::env::consts::EXE_SUFFIX))
}

fn install() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::copy(env!("CARGO_BIN_EXE_shiki"), binary(dir.path())).unwrap();
    fs::create_dir(dir.path().join("empty")).unwrap();
    dir
}

fn invoke(dir: &Path, args: &[&str], vars: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new(binary(dir));
    for key in [
        "SHIKI_LANG",
        "LANG",
        "LC_ALL",
        "LC_MESSAGES",
        "SHIKI_STAGE2_BIN",
        "SHIKI_TEST_EMITTER",
    ] {
        cmd.env_remove(key);
    }
    let empty = dir.join("empty");
    assert!(fs::read_dir(&empty).unwrap().next().is_none());
    let output = cmd
        .current_dir(empty)
        .args(args)
        .envs(vars.iter().copied())
        .output()
        .unwrap();
    assert!(!output.stdout.contains(&0x1b), "{args:?}");
    output
}

fn read(dir: &Path, args: &[&str], vars: &[(&str, &str)]) -> String {
    let out = invoke(dir, args, vars);
    assert!(
        out.status.success() && out.stderr.is_empty(),
        "{args:?}: {out:?}"
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn list_help_and_language_precedence() {
    let install = install();
    let dir = install.path();
    let help = read(dir, &["help", "guide"], &[]);
    assert!(help.contains("shiki guide [list|TOPIC] [--lang en|ja]"));
    assert_eq!(help, read(dir, &["guide", "--help"], &[]));
    let en = read(dir, &["guide"], &[]);
    let ja = read(dir, &["guide", "list", "--lang", "ja"], &[]);
    assert!(en.contains("Shiki language guide"));
    assert!(ja.contains("Shiki 言語ガイド"));
    assert_eq!(en, read(dir, &["guide", "list"], &[]));
    for (vars, expected) in [
        (vec![("LANG", "ja_JP.UTF-8")], &ja),
        (vec![("LANG", "POSIX")], &en),
        (vec![("LC_MESSAGES", "ja-JP"), ("LANG", "en")], &ja),
        (vec![("LC_ALL", ""), ("LC_MESSAGES", "ja")], &ja),
        (vec![("LC_ALL", "C"), ("LC_MESSAGES", "ja")], &en),
        (vec![("SHIKI_LANG", "JA"), ("LC_ALL", "en_US")], &ja),
        (vec![("SHIKI_LANG", ""), ("LC_ALL", "ja")], &ja),
        (vec![("SHIKI_LANG", "fr"), ("LANG", "ja")], &en),
        (vec![("LANG", "jargon")], &en),
    ] {
        assert_eq!(&read(dir, &["guide"], &vars), expected, "{vars:?}");
    }
    assert_eq!(
        en,
        read(dir, &["guide", "--lang=en"], &[("SHIKI_LANG", "ja")])
    );
    assert_eq!(
        ja,
        read(
            dir,
            &["guide", "--lang", "ja", "list"],
            &[("SHIKI_LANG", "en")]
        )
    );
    assert_eq!(
        read(dir, &["guide", "effects"], &[("LANG", "ja")]),
        read(dir, &["guide", "effects", "--lang", "ja"], &[])
    );
}

#[test]
fn invalid_inputs_have_actionable_errors() {
    let install = install();
    for (args, hint) in [
        (&["guide", "genrics"][..], "did you mean 'generics'"),
        (&["guide", "not-a-topic"], "shiki guide list"),
        (&["guide", "--lang", "fr"], "'en' or 'ja'"),
        (&["guide", "--lang"], "missing value"),
        (&["guide", "--lang=ja", "--lang=en"], "only once"),
        (&["guide", "--lnag"], "--lang"),
        (&["guide", "testing", "traits"], "one guide topic"),
    ] {
        let out = invoke(install.path(), args, &[]);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(out.stdout.is_empty());
        let err = String::from_utf8(out.stderr).unwrap();
        assert!(err.contains(hint), "{args:?}: {err}");
    }
}

fn sources(lang: &str) -> String {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/src/content/docs");
    let root = if lang == "en" { root.join("en") } else { root };
    let mut sources = String::new();
    for folder in ["guide", "next"] {
        for file in fs::read_dir(root.join(folder)).unwrap() {
            let path = file.unwrap().path();
            if path.extension().is_some_and(|ext| ext == "md") {
                sources.push_str(&fs::read_to_string(path).unwrap());
                sources.push('\n');
            }
        }
    }
    sources.replace("\r\n", "\n")
}

#[test]
fn every_listed_example_matches_the_guide_and_executes() {
    let install = install();
    let dir = install.path();
    for lang in ["en", "ja"] {
        let sources = sources(lang);
        let list = read(dir, &["guide", "list", "--lang", lang], &[]);
        let entries: Vec<_> = list
            .lines()
            .skip(2)
            .map(|line| line.trim().split_once(' ').unwrap())
            .collect();
        assert_eq!(entries.iter().map(|e| e.0).collect::<Vec<_>>(), TOPICS);
        for (name, summary) in entries {
            let summary = summary.trim();
            assert!(!summary.is_empty());
            let page = read(dir, &["guide", "--lang", lang, name], &[]);
            assert!(page.starts_with(&format!("{name}  {summary}\n\n")));
            for link in [
                "shiki doc ",
                "shiki explain ",
                "shiki show ",
                "shiki guide ",
            ] {
                assert!(page.contains(link), "{name}: {page}");
            }
            let intro = page.split("\n\n").nth(1).unwrap();
            let example = page.split_once("(main.shiki)\n\n").unwrap().1;
            let (code, commands) = example.split_once("\n\nshiki ").unwrap();
            let marker = format!("<!-- shiki-guide {name}: {summary} -->");
            let (_, rest) = sources
                .split_once(&marker)
                .unwrap_or_else(|| panic!("missing {lang} {marker}"));
            let (text, block) = rest.trim_start().split_once("\n```shiki").unwrap();
            assert_eq!(intro, text.trim_end().replace('`', ""));
            let body = block.split_once('\n').unwrap().1;
            assert_eq!(code, body.split_once("\n```").unwrap().0);
            let action = if name == "testing" { "test" } else { "run" };
            assert!(commands.starts_with(&format!("{action} main.shiki\n")));
            fs::write(dir.join("main.shiki"), code).unwrap();
            for cmd in ["check", action] {
                let out = Command::new(binary(dir))
                    .current_dir(dir)
                    .env_remove("SHIKI_STAGE2_BIN")
                    .env_remove("SHIKI_TEST_EMITTER")
                    .args([cmd, "main.shiki"])
                    .output()
                    .unwrap();
                assert!(out.status.success(), "{lang} {name} {cmd}: {out:?}");
                if cmd == "test" {
                    assert!(
                        String::from_utf8_lossy(&out.stderr).contains("2 test(s) passed"),
                        "{out:?}"
                    );
                }
            }
        }
    }
}
