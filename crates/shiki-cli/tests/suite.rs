//! Consolidated integration test binary (autotests = false in Cargo.toml).
//! Keeps every test file at its original path while avoiding per-file linking.

#[path = "assist.rs"]
mod assist;
#[path = "bindings_dx_batch.rs"]
mod bindings_dx_batch;
#[path = "cache.rs"]
mod cache;
#[path = "cli.rs"]
mod cli;
#[path = "cli_guide.rs"]
mod cli_guide;
#[path = "cli_tools.rs"]
mod cli_tools;
#[path = "cli_usage.rs"]
mod cli_usage;
#[path = "compatibility.rs"]
mod compatibility;
#[path = "dense.rs"]
mod dense;
#[path = "development.rs"]
mod development;
#[path = "dx_hints.rs"]
mod dx_hints;
#[path = "eis.rs"]
mod eis;
#[path = "eventstore.rs"]
mod eventstore;
#[path = "files.rs"]
mod files;
#[path = "git_dependencies.rs"]
mod git_dependencies;
#[path = "git_patches.rs"]
mod git_patches;
#[path = "images.rs"]
mod images;
#[path = "kernel.rs"]
mod kernel;
#[path = "lang_js_dx_batch.rs"]
mod lang_js_dx_batch;
#[path = "layouts.rs"]
mod layouts;
#[path = "library_sql.rs"]
mod library_sql;
#[path = "local_packages.rs"]
mod local_packages;
#[path = "local_views.rs"]
mod local_views;
#[path = "manifest_lint_caps.rs"]
mod manifest_lint_caps;
#[path = "native_fastpath.rs"]
mod native_fastpath;
#[path = "notebook.rs"]
mod notebook;
#[path = "phase0_combinators.rs"]
mod phase0_combinators;
#[path = "phase0_ergonomics.rs"]
mod phase0_ergonomics;
#[path = "process_start.rs"]
mod process_start;
#[path = "quick_wins_batch1.rs"]
mod quick_wins_batch1;
#[path = "quick_wins_batch2.rs"]
mod quick_wins_batch2;
#[path = "quick_wins_batch3.rs"]
mod quick_wins_batch3;
#[path = "quick_wins_batch4.rs"]
mod quick_wins_batch4;
#[path = "quick_wins_batch5.rs"]
mod quick_wins_batch5;
#[path = "runtime_crypto.rs"]
mod runtime_crypto;
#[path = "stdlib_science_batch.rs"]
mod stdlib_science_batch;
#[path = "tcp_server.rs"]
mod tcp_server;
#[path = "test_runner.rs"]
mod test_runner;
#[path = "tooling.rs"]
mod tooling;
#[path = "webformat_shiki.rs"]
mod webformat_shiki;
#[path = "wit_bindings.rs"]
mod wit_bindings;
#[path = "workspace_batch.rs"]
mod workspace_batch;

#[test]
fn every_test_file_is_registered() {
    let mut registered = std::collections::BTreeSet::new();
    // A file in two binaries runs every test twice (#878).
    let mut register = |stem: &str| {
        assert!(
            registered.insert(stem.to_owned()),
            "{stem}.rs is registered twice"
        );
    };
    for line in include_str!("suite.rs").lines() {
        if let Some(rest) = line.trim().strip_prefix("#[path = \"")
            && let Some(stem) = rest.strip_suffix(".rs\"]")
            && !stem.contains('/')
        {
            register(stem);
        }
    }
    let mut in_test = false;
    for line in include_str!("../Cargo.toml").lines() {
        let trimmed = line.trim();
        if trimmed == "[[test]]" {
            in_test = true;
            continue;
        }
        if trimmed.starts_with('[') {
            in_test = false;
            continue;
        }
        if in_test
            && let Some(rest) = trimmed.strip_prefix("path = \"tests/")
            && let Some(stem) = rest.strip_suffix(".rs\"")
        {
            register(stem);
        }
    }
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let mut actual = std::collections::BTreeSet::new();
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "rs") {
            actual.insert(path.file_stem().unwrap().to_str().unwrap().to_owned());
        }
    }
    assert_eq!(
        actual, registered,
        "tests/*.rs must match tests/suite.rs #[path] modules and Cargo.toml [[test]] entries"
    );
}
