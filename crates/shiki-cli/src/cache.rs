//! `shiki cache info` and `shiki cache clean`: inspect and safely reclaim
//! Shiki's separated build, legacy-generation, dependency, and failed-test
//! caches without compromising offline reproducibility or following symlinks.
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    env, fs, io,
    path::{Component, Path, PathBuf},
    process::ExitCode,
};

const CACHE_SCHEMA: u32 = 1;

/// Confirmed retired cache directory names no longer referenced anywhere in `crates/`.
const RETIRED_CACHE_DIRS: &[&str] = &["cargo-v1", "runtime-v1", "native-v1", "incremental-v1"];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Scope {
    Global,
    Workspace,
}

impl Scope {
    fn as_str(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Workspace => "workspace",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Category {
    Build,
    Legacy,
    Deps,
    FailedTests,
}

#[derive(Clone, Debug)]
struct CacheTarget {
    name: String,
    scope: Scope,
    path: PathBuf,
    /// Normalized path used strictly for cross-category overlap/nesting
    /// comparisons without ever following Shiki-managed symlinks.
    match_path: PathBuf,
    /// Shiki-managed path components leading up to (and including) `path` that
    /// must never be symlinks. Ancestors above the cache root (e.g. `/tmp` on
    /// macOS) are intentionally excluded.
    checked_components: Vec<PathBuf>,
    /// Normalized paths of strictly more specific targets nested beneath this
    /// target. Excluded from both measurement and deletion so every file belongs
    /// to at most one target and cleaning an ancestor never deletes an
    /// unselected child category.
    excluded_subtrees: Vec<PathBuf>,
    /// Optional parent directory to `rmdir` if empty after cleaning (e.g.
    /// `<workspace>/.shiki` after removing `<workspace>/.shiki/cache`).
    prune_empty_parent: Option<PathBuf>,
}

impl CacheTarget {
    fn new(
        name: String,
        scope: Scope,
        path: PathBuf,
        checked_components: Vec<PathBuf>,
        prune_empty_parent: Option<PathBuf>,
    ) -> Self {
        let match_path = compute_match_path(&path, &checked_components);
        Self {
            name,
            scope,
            path,
            match_path,
            checked_components,
            excluded_subtrees: Vec::new(),
            prune_empty_parent,
        }
    }
}

#[derive(Default, Clone, Debug)]
struct PathStats {
    exists: bool,
    bytes: u64,
    entries: u64,
    skipped_symlink: bool,
    skipped_symlinks: u64,
    errors: Vec<String>,
}

#[derive(Clone, Debug)]
struct InspectedTarget {
    target: CacheTarget,
    stats: PathStats,
}

#[derive(Default, Clone, Debug)]
struct CleanOutcome {
    removed: bool,
    reclaimed_bytes: u64,
    removed_entries: u64,
    skipped_symlink: bool,
    skipped_symlinks: u64,
    errors: Vec<String>,
}

#[derive(Clone, Debug)]
struct CleanedTarget {
    target: CacheTarget,
    stats: PathStats,
    outcome: CleanOutcome,
}

#[derive(Clone, Debug)]
struct Inventory {
    build_enabled: bool,
    build: Vec<CacheTarget>,
    legacy: Vec<CacheTarget>,
    legacy_errors: Vec<String>,
    deps: Vec<CacheTarget>,
    failed_tests_enabled: bool,
    failed_tests: Vec<CacheTarget>,
}

#[derive(Default, Clone, Copy, Debug)]
struct CleanSelection {
    build: bool,
    legacy: bool,
    deps: bool,
    failed_tests: bool,
}

impl CleanSelection {
    fn default_safe() -> Self {
        Self {
            build: true,
            legacy: true,
            deps: false,
            failed_tests: true,
        }
    }

    fn all() -> Self {
        Self {
            build: true,
            legacy: true,
            deps: true,
            failed_tests: true,
        }
    }

    fn includes(self, category: Category) -> bool {
        match category {
            Category::Build => self.build,
            Category::Legacy => self.legacy,
            Category::Deps => self.deps,
            Category::FailedTests => self.failed_tests,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum RemoveOutcome {
    Removed,
    AlreadyAbsent,
}

#[derive(Debug)]
enum ComponentCheck {
    PresentDir,
    Absent,
    NotADir,
    Symlink,
    Error(String),
}

/// Pre-scan argv to determine whether the caller asked for JSON output so even
/// usage errors (exit code 2) emit valid structured JSON without plain text.
pub(crate) fn wants_json(args: &[String]) -> bool {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--format=json" {
            return true;
        }
        if arg == "--format" && iter.next().is_some_and(|v| v == "json") {
            return true;
        }
    }
    false
}

pub(crate) fn usage_error(message: &str, json_mode: bool) -> ExitCode {
    cache_usage_error(message, json_mode)
}

fn cache_usage_error(message: &str, json_mode: bool) -> ExitCode {
    if json_mode {
        eprintln!(
            "{}",
            json!({
                "schemaVersion": CACHE_SCHEMA,
                "error": "usage",
                "message": message,
            })
        );
        ExitCode::from(2)
    } else {
        crate::usage_error(message)
    }
}

fn cache_invalid_value(
    option: &str,
    value: Option<&str>,
    values: &[&str],
    json_mode: bool,
) -> ExitCode {
    let expected = shiki_syntax::suggest::one_of(values);
    let message = match value {
        Some(v) => format!("invalid value '{v}' for '{option}'; {expected}"),
        None => format!("missing value for '{option}'; {expected}"),
    };
    cache_usage_error(&message, json_mode)
}

pub(crate) fn command(args: &[String]) -> ExitCode {
    let json_hint = wants_json(args);
    let Some((sub, rest)) = args.split_first() else {
        return cache_usage_error(
            "missing subcommand for shiki cache; expected 'info' or 'clean'",
            json_hint,
        );
    };
    match sub.as_str() {
        "info" => run_info(rest),
        "clean" => run_clean(rest),
        other => {
            let hint = shiki_syntax::suggest::did_you_mean(other, ["info", "clean"]);
            cache_usage_error(
                &format!("unknown cache subcommand '{other}'{hint}; expected 'info' or 'clean'"),
                json_hint,
            )
        }
    }
}

fn parse_format_value(value: Option<&str>, json_hint: bool) -> Result<bool, ExitCode> {
    match value {
        Some("json") => Ok(true),
        other => Err(cache_invalid_value("--format", other, &["json"], json_hint)),
    }
}

fn run_info(args: &[String]) -> ExitCode {
    let json_hint = wants_json(args);
    let mut json_output = false;
    let mut format_seen = false;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--format" {
            if format_seen {
                return cache_usage_error("duplicate option '--format'", json_hint);
            }
            format_seen = true;
            match parse_format_value(iter.next().map(String::as_str), json_hint) {
                Ok(j) => json_output = j,
                Err(code) => return code,
            }
        } else if let Some(val) = arg.strip_prefix("--format=") {
            if format_seen {
                return cache_usage_error("duplicate option '--format'", json_hint);
            }
            format_seen = true;
            match parse_format_value(Some(val), json_hint) {
                Ok(j) => json_output = j,
                Err(code) => return code,
            }
        } else if arg.starts_with('-') {
            let hint = shiki_syntax::suggest::did_you_mean(arg, ["--format", "--help"]);
            return cache_usage_error(
                &format!("unexpected option '{arg}' for shiki cache info{hint}"),
                json_hint,
            );
        } else {
            return cache_usage_error(
                &format!("unexpected argument '{arg}' for shiki cache info"),
                json_hint,
            );
        }
    }

    let inventory = discover_inventory();
    let build = inspect_targets(&inventory.build);
    let legacy = inspect_targets(&inventory.legacy);
    let deps = inspect_targets(&inventory.deps);
    let failed_tests = inspect_targets(&inventory.failed_tests);

    let (build_bytes, build_entries, build_errs) = sum_inspected(&build);
    let (legacy_bytes, legacy_entries, legacy_errs) = sum_inspected(&legacy);
    let (deps_bytes, deps_entries, deps_errs) = sum_inspected(&deps);
    let (failed_bytes, failed_entries, failed_errs) = sum_inspected(&failed_tests);

    let mut all_errors = Vec::new();
    all_errors.extend(inventory.legacy_errors);
    all_errors.extend(build_errs);
    all_errors.extend(legacy_errs);
    all_errors.extend(deps_errs);
    all_errors.extend(failed_errs);

    let (limit, invalid_limit) = shiki_compiler::incremental::limit::configured();
    let total_bytes = build_bytes + legacy_bytes + deps_bytes + failed_bytes;
    let total_entries = build_entries + legacy_entries + deps_entries + failed_entries;
    let default_reclaimable_bytes = build_bytes + legacy_bytes + failed_bytes;

    if json_output {
        let deps_global_bytes: u64 = deps
            .iter()
            .filter(|i| i.target.scope == Scope::Global)
            .map(|i| i.stats.bytes)
            .sum();
        let deps_workspace_bytes: u64 = deps
            .iter()
            .filter(|i| i.target.scope == Scope::Workspace)
            .map(|i| i.stats.bytes)
            .sum();
        let mut report = json!({
            "schemaVersion": CACHE_SCHEMA,
            "command": "info",
            "totalBytes": total_bytes,
            "totalHuman": format_bytes(total_bytes),
            "totalEntries": total_entries,
            "defaultReclaimableBytes": default_reclaimable_bytes,
            "defaultReclaimableHuman": format_bytes(default_reclaimable_bytes),
            "categories": {
                "build": {
                    "bytes": build_bytes,
                    "humanSize": format_bytes(build_bytes),
                    "entries": build_entries,
                    "enabled": inventory.build_enabled,
                    "incrementalLimitBytes": limit,
                    "paths": inspected_paths_json(&build),
                },
                "legacy": {
                    "bytes": legacy_bytes,
                    "humanSize": format_bytes(legacy_bytes),
                    "entries": legacy_entries,
                    "paths": inspected_paths_json(&legacy),
                },
                "deps": {
                    "bytes": deps_bytes,
                    "humanSize": format_bytes(deps_bytes),
                    "entries": deps_entries,
                    "globalBytes": deps_global_bytes,
                    "workspaceBytes": deps_workspace_bytes,
                    "paths": inspected_paths_json(&deps),
                },
                "failedTests": {
                    "bytes": failed_bytes,
                    "humanSize": format_bytes(failed_bytes),
                    "entries": failed_entries,
                    "enabled": inventory.failed_tests_enabled,
                    "paths": inspected_paths_json(&failed_tests),
                },
            }
        });
        if !all_errors.is_empty() {
            report["errors"] = json!(all_errors);
        }
        println!("{}", serde_json::to_string_pretty(&report).unwrap());
    } else {
        print_info_category(
            "Build cache",
            build_bytes,
            build_entries,
            Some(inventory.build_enabled),
            &build,
            false,
        );
        let variable = shiki_compiler::incremental::limit::VARIABLE;
        match limit {
            Some(bytes) => println!(
                "  incremental limit: {} ({variable})",
                format_size_with_bytes(bytes)
            ),
            None => println!("  incremental limit: none ({variable})"),
        }
        if let Some(value) = invalid_limit {
            eprintln!(
                "warning: ignoring invalid {variable} {value:?}; expected bytes, a size such as 512M or 2G, or unlimited"
            );
        }
        print_info_category(
            "Legacy generations",
            legacy_bytes,
            legacy_entries,
            None,
            &legacy,
            false,
        );
        print_info_category(
            "Dependency cache",
            deps_bytes,
            deps_entries,
            None,
            &deps,
            true,
        );
        print_info_category(
            "Failed-test records",
            failed_bytes,
            failed_entries,
            Some(inventory.failed_tests_enabled),
            &failed_tests,
            false,
        );
        println!(
            "Total: {}, {} (reclaimable by default clean: {})",
            format_size_with_bytes(total_bytes),
            format_entries(total_entries),
            format_size_with_bytes(default_reclaimable_bytes),
        );
        for err in &all_errors {
            eprintln!("error: {err}");
        }
    }

    if all_errors.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn run_clean(args: &[String]) -> ExitCode {
    const CLEAN_OPTIONS: &[&str] = &[
        "--build",
        "--legacy",
        "--deps",
        "--failed-tests",
        "--all",
        "--dry-run",
        "--format",
        "--help",
    ];
    let json_hint = wants_json(args);
    let mut flag_build = false;
    let mut flag_legacy = false;
    let mut flag_deps = false;
    let mut flag_failed_tests = false;
    let mut flag_all = false;
    let mut dry_run = false;
    let mut json_output = false;
    let mut format_seen = false;

    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--build" => {
                if flag_build {
                    return cache_usage_error("duplicate option '--build'", json_hint);
                }
                flag_build = true;
            }
            "--legacy" => {
                if flag_legacy {
                    return cache_usage_error("duplicate option '--legacy'", json_hint);
                }
                flag_legacy = true;
            }
            "--deps" => {
                if flag_deps {
                    return cache_usage_error("duplicate option '--deps'", json_hint);
                }
                flag_deps = true;
            }
            "--failed-tests" => {
                if flag_failed_tests {
                    return cache_usage_error("duplicate option '--failed-tests'", json_hint);
                }
                flag_failed_tests = true;
            }
            "--all" => {
                if flag_all {
                    return cache_usage_error("duplicate option '--all'", json_hint);
                }
                flag_all = true;
            }
            "--dry-run" => {
                if dry_run {
                    return cache_usage_error("duplicate option '--dry-run'", json_hint);
                }
                dry_run = true;
            }
            "--format" => {
                if format_seen {
                    return cache_usage_error("duplicate option '--format'", json_hint);
                }
                format_seen = true;
                match parse_format_value(iter.next().map(String::as_str), json_hint) {
                    Ok(j) => json_output = j,
                    Err(code) => return code,
                }
            }
            _ if arg.starts_with("--format=") => {
                if format_seen {
                    return cache_usage_error("duplicate option '--format'", json_hint);
                }
                format_seen = true;
                let val = &arg["--format=".len()..];
                match parse_format_value(Some(val), json_hint) {
                    Ok(j) => json_output = j,
                    Err(code) => return code,
                }
            }
            _ if arg.starts_with('-') => {
                let hint = shiki_syntax::suggest::did_you_mean(arg, CLEAN_OPTIONS.iter().copied());
                return cache_usage_error(
                    &format!("unexpected option '{arg}' for shiki cache clean{hint}"),
                    json_hint,
                );
            }
            _ => {
                return cache_usage_error(
                    &format!("unexpected argument '{arg}' for shiki cache clean"),
                    json_hint,
                );
            }
        }
    }

    let any_explicit = flag_build || flag_legacy || flag_deps || flag_failed_tests || flag_all;
    let selection = if flag_all {
        CleanSelection::all()
    } else if any_explicit {
        CleanSelection {
            build: flag_build,
            // --build cleans build cache + legacy generations.
            legacy: flag_legacy || flag_build,
            deps: flag_deps,
            failed_tests: flag_failed_tests,
        }
    } else {
        CleanSelection::default_safe()
    };

    let inventory = discover_inventory();
    let (build, legacy, deps, failed_tests) = clean_inventory(&inventory, selection, dry_run);

    let (build_bytes, build_entries, build_symlinks, build_errs) = sum_cleaned(&build);
    let (legacy_bytes, legacy_entries, legacy_symlinks, legacy_errs) = sum_cleaned(&legacy);
    let (deps_bytes, deps_entries, deps_symlinks, deps_errs) = sum_cleaned(&deps);
    let (failed_bytes, failed_entries, failed_symlinks, failed_errs) = sum_cleaned(&failed_tests);

    let total_reclaimed = build_bytes + legacy_bytes + deps_bytes + failed_bytes;
    let total_entries = build_entries + legacy_entries + deps_entries + failed_entries;
    let total_skipped_symlinks = build_symlinks + legacy_symlinks + deps_symlinks + failed_symlinks;
    let mut all_errors = Vec::new();
    if selection.legacy {
        all_errors.extend(inventory.legacy_errors);
    }
    all_errors.extend(build_errs);
    all_errors.extend(legacy_errs);
    all_errors.extend(deps_errs);
    all_errors.extend(failed_errs);

    let (deps_preserved_bytes, deps_preserved_entries) = if selection.deps {
        (0, 0)
    } else {
        (
            deps.iter().map(|c| c.stats.bytes).sum(),
            deps.iter().map(|c| c.stats.entries).sum(),
        )
    };

    if json_output {
        let mut report = json!({
            "schemaVersion": CACHE_SCHEMA,
            "command": "clean",
            "dryRun": dry_run,
            "reclaimedBytes": total_reclaimed,
            "reclaimedHuman": format_bytes(total_reclaimed),
            "removedEntries": total_entries,
            "skippedSymlinks": total_skipped_symlinks,
            "categories": {
                "build": {
                    "selected": selection.build,
                    "reclaimedBytes": build_bytes,
                    "reclaimedHuman": format_bytes(build_bytes),
                    "removedEntries": build_entries,
                    "skippedSymlinks": build_symlinks,
                    "paths": cleaned_paths_json(&build),
                },
                "legacy": {
                    "selected": selection.legacy,
                    "reclaimedBytes": legacy_bytes,
                    "reclaimedHuman": format_bytes(legacy_bytes),
                    "removedEntries": legacy_entries,
                    "skippedSymlinks": legacy_symlinks,
                    "paths": cleaned_paths_json(&legacy),
                },
                "deps": {
                    "selected": selection.deps,
                    "reclaimedBytes": deps_bytes,
                    "reclaimedHuman": format_bytes(deps_bytes),
                    "removedEntries": deps_entries,
                    "preservedBytes": deps_preserved_bytes,
                    "preservedEntries": deps_preserved_entries,
                    "skippedSymlinks": deps_symlinks,
                    "paths": cleaned_paths_json(&deps),
                },
                "failedTests": {
                    "selected": selection.failed_tests,
                    "reclaimedBytes": failed_bytes,
                    "reclaimedHuman": format_bytes(failed_bytes),
                    "removedEntries": failed_entries,
                    "skippedSymlinks": failed_symlinks,
                    "paths": cleaned_paths_json(&failed_tests),
                },
            }
        });
        if !all_errors.is_empty() {
            report["errors"] = json!(all_errors);
        }
        println!("{}", serde_json::to_string_pretty(&report).unwrap());
    } else {
        let prefix = if dry_run { "[dry-run] " } else { "" };
        let verb = if dry_run { "Would clean" } else { "Cleaned" };

        if selection.build {
            print_clean_category(
                prefix,
                verb,
                "build cache",
                build_bytes,
                build_entries,
                &build,
                dry_run,
            );
        }
        if selection.legacy {
            print_clean_category(
                prefix,
                verb,
                "legacy generations",
                legacy_bytes,
                legacy_entries,
                &legacy,
                dry_run,
            );
        }
        if selection.deps {
            print_clean_category(
                prefix,
                verb,
                "dependency cache",
                deps_bytes,
                deps_entries,
                &deps,
                dry_run,
            );
        }
        if selection.failed_tests {
            print_clean_category(
                prefix,
                verb,
                "failed-test records",
                failed_bytes,
                failed_entries,
                &failed_tests,
                dry_run,
            );
        }
        if !selection.deps {
            let hint = if dry_run {
                ""
            } else {
                " (pass --deps or --all to remove)"
            };
            println!(
                "{prefix}Preserved dependency cache: {}, {}{hint}",
                format_size_with_bytes(deps_preserved_bytes),
                format_entries(deps_preserved_entries),
            );
        }
        if total_skipped_symlinks > 0 {
            println!(
                "{prefix}Skipped {total_skipped_symlinks} symlink(s) without following targets."
            );
        }
        let summary_verb = if dry_run {
            "Would reclaim"
        } else {
            "Reclaimed"
        };
        println!(
            "{prefix}{summary_verb} {} across {}.",
            format_size_with_bytes(total_reclaimed),
            format_entries(total_entries),
        );
        for err in &all_errors {
            eprintln!("error: {err}");
        }
    }

    if all_errors.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(comp);
                }
            }
            other => out.push(other),
        }
    }
    out
}

/// Normalize `path` for exact overlap/nesting checks without ever following a
/// Shiki-managed symlink. Only the existing ancestor *above* the first
/// Shiki-managed component (e.g. `/var` -> `/private/var` on macOS) may be
/// canonicalized.
fn compute_match_path(path: &Path, checked_components: &[PathBuf]) -> PathBuf {
    if let Some(first_managed) = checked_components.first()
        && let Some(unmanaged_parent) = first_managed.parent()
        && !unmanaged_parent.as_os_str().is_empty()
        && let Ok(canon_parent) = fs::canonicalize(unmanaged_parent)
        && let Ok(rel) = path.strip_prefix(unmanaged_parent)
    {
        return normalize_lexical(&canon_parent.join(rel));
    }
    normalize_lexical(path)
}

fn discover_inventory() -> Inventory {
    let build_base = shiki_compiler::runtime_cache::resolved_base_dir();
    let test_base = crate::testing::cache_base();
    let workspace_root = crate::package::locate_optional();

    // 1. Build cache (active incremental + runtime object cache + runtime locks)
    let mut build = Vec::new();
    if let Some(base) = &build_base {
        for (name, subdir) in [
            ("incremental", shiki_compiler::incremental::CACHE_DIR),
            ("runtime", shiki_compiler::runtime_cache::RUNTIME_CACHE_DIR),
            (
                "runtime-locks",
                shiki_compiler::runtime_cache::RUNTIME_LOCKS_DIR,
            ),
        ] {
            let path = base.join(subdir);
            build.push(CacheTarget::new(
                name.to_owned(),
                Scope::Global,
                path.clone(),
                vec![base.clone(), path],
                None,
            ));
        }
    }

    // 2. Legacy generations (confirmed retired + strictly older versioned dirs)
    let mut legacy = Vec::new();
    let mut legacy_errors = Vec::new();
    let mut seen_legacy_paths = BTreeSet::new();
    if let Some(base) = &build_base {
        scan_legacy_dir(
            base,
            is_legacy_build_entry,
            &mut legacy,
            &mut seen_legacy_paths,
            &mut legacy_errors,
        );
    }
    if let Some(base) = &test_base
        && build_base.as_ref() != Some(base)
    {
        scan_legacy_dir(
            base,
            is_legacy_test_entry,
            &mut legacy,
            &mut seen_legacy_paths,
            &mut legacy_errors,
        );
    }

    // 3. Dependency cache (global Git mirrors/bundles + workspace .shiki/cache)
    let mut deps = Vec::new();
    if let Some(g) = discover_global_git_target() {
        deps.push(g);
    }
    if let Some(root) = &workspace_root {
        let dot_shiki = root.join(".shiki");
        let cache = dot_shiki.join("cache");
        deps.push(CacheTarget::new(
            "packages".to_owned(),
            Scope::Workspace,
            cache.clone(),
            vec![dot_shiki.clone(), cache],
            Some(dot_shiki),
        ));
    }

    // 4. Failed-test records (`test-v1`)
    let mut failed_tests = Vec::new();
    if let Some(base) = &test_base {
        let path = base.join(crate::testing::CACHE_DIR);
        failed_tests.push(CacheTarget::new(
            "failed-tests".to_owned(),
            Scope::Global,
            path.clone(),
            vec![base.clone(), path],
            None,
        ));
    }

    let mut inventory = Inventory {
        build_enabled: build_base.is_some() && !shiki_compiler::incremental::disabled(),
        build,
        legacy,
        legacy_errors,
        deps,
        failed_tests_enabled: test_base.is_some(),
        failed_tests,
    };
    apply_category_isolation(&mut inventory);
    inventory
}

/// Enforce strict category isolation across ALL 4 categories:
/// 1. Deduplicate identical normalized paths (protecting `deps` on exact tie).
/// 2. For every target whose normalized path is a strict ancestor of any other
///    target's normalized path (same or different category), add the child
///    path to `excluded_subtrees` so every file/byte is counted in at most one
///    target (most specific wins) and cleaning an ancestor never deletes an
///    unselected child category.
fn apply_category_isolation(inv: &mut Inventory) {
    // Step 1: exact-path deduplication with Deps taking priority so default
    // clean can never delete a shared dependency root.
    let mut claimed = BTreeSet::new();
    for bucket in [
        &mut inv.deps,
        &mut inv.failed_tests,
        &mut inv.build,
        &mut inv.legacy,
    ] {
        bucket.retain(|target| claimed.insert(target.match_path.clone()));
    }

    // Step 2: collect all distinct normalized target paths across all 4 categories.
    let all_paths: Vec<PathBuf> = inv
        .build
        .iter()
        .chain(inv.legacy.iter())
        .chain(inv.deps.iter())
        .chain(inv.failed_tests.iter())
        .map(|t| t.match_path.clone())
        .collect();

    // Step 3: attach minimal strict descendant exclusions to every ancestor target.
    for bucket in [
        &mut inv.build,
        &mut inv.legacy,
        &mut inv.deps,
        &mut inv.failed_tests,
    ] {
        for target in bucket.iter_mut() {
            let mut descendants: Vec<PathBuf> = all_paths
                .iter()
                .filter(|other| {
                    *other != &target.match_path && other.starts_with(&target.match_path)
                })
                .cloned()
                .collect();
            descendants.sort_by(|a, b| {
                a.components()
                    .count()
                    .cmp(&b.components().count())
                    .then_with(|| a.cmp(b))
            });
            let mut minimal: Vec<PathBuf> = Vec::new();
            for cand in descendants {
                if !minimal.iter().any(|m| cand.starts_with(m)) {
                    minimal.push(cand);
                }
            }
            target.excluded_subtrees = minimal;
        }
    }
}

fn discover_global_git_target() -> Option<CacheTarget> {
    if let Some(dir) = env::var_os("SHIKI_CACHE_DIR").filter(|v| !v.is_empty()) {
        let base = PathBuf::from(dir);
        let path = base.join("git");
        return Some(CacheTarget::new(
            "git".to_owned(),
            Scope::Global,
            path.clone(),
            vec![base, path],
            None,
        ));
    }
    let path = crate::package::global_git_cache_root()?;
    let cache = path.parent()?.to_owned();
    let dot_shiki = cache.parent()?.to_owned();
    Some(CacheTarget::new(
        "git".to_owned(),
        Scope::Global,
        path.clone(),
        vec![dot_shiki, cache, path],
        None,
    ))
}

fn scan_legacy_dir(
    base: &Path,
    predicate: fn(&str) -> bool,
    out: &mut Vec<CacheTarget>,
    seen: &mut BTreeSet<PathBuf>,
    errors: &mut Vec<String>,
) {
    let base_meta = match fs::symlink_metadata(base) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return,
        Err(e) => {
            errors.push(format!("{}: {e}", base.display()));
            return;
        }
    };
    if base_meta.file_type().is_symlink() || !base_meta.is_dir() {
        return;
    }
    let read_dir = match fs::read_dir(base) {
        Ok(rd) => rd,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return,
        Err(e) => {
            errors.push(format!("{}: {e}", base.display()));
            return;
        }
    };
    let mut names = Vec::new();
    for entry in read_dir {
        let entry = match entry {
            Ok(entry) => entry,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => {
                errors.push(format!("{}: {e}", base.display()));
                continue;
            }
        };
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if predicate(&name) {
            names.push(name);
        }
    }
    names.sort();
    for name in names {
        let path = base.join(&name);
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => {
                errors.push(format!("{}: {e}", path.display()));
                continue;
            }
        };
        // Include both real legacy directories and planted symlinks so symlink
        // roots are visibly detected and safely refused rather than silently ignored.
        if !meta.is_dir() && !meta.file_type().is_symlink() {
            continue;
        }
        let target = CacheTarget::new(
            name,
            Scope::Global,
            path.clone(),
            vec![base.to_owned(), path],
            None,
        );
        if seen.insert(target.match_path.clone()) {
            out.push(target);
        }
    }
}

fn parse_versioned_name(name: &str, prefix: &str) -> Option<u64> {
    let rest = name.strip_prefix(prefix)?;
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    rest.parse::<u64>().ok()
}

fn is_strictly_older_generation(name: &str, active_name: &str, prefix: &str) -> bool {
    let Some(active_ver) = parse_versioned_name(active_name, prefix) else {
        return false;
    };
    let Some(candidate_ver) = parse_versioned_name(name, prefix) else {
        return false;
    };
    candidate_ver < active_ver
}

fn is_legacy_build_entry(name: &str) -> bool {
    if RETIRED_CACHE_DIRS.contains(&name) {
        return true;
    }
    is_strictly_older_generation(name, shiki_compiler::incremental::CACHE_DIR, "stage2-v")
        || is_strictly_older_generation(
            name,
            shiki_compiler::runtime_cache::RUNTIME_CACHE_DIR,
            "dev-rt-v",
        )
        || is_strictly_older_generation(name, crate::testing::CACHE_DIR, "test-v")
}

fn is_legacy_test_entry(name: &str) -> bool {
    is_strictly_older_generation(name, crate::testing::CACHE_DIR, "test-v")
}

fn is_excluded(match_path: &Path, excluded: &[PathBuf]) -> bool {
    excluded
        .iter()
        .any(|ex| match_path == ex || match_path.starts_with(ex))
}

fn has_excluded_descendant(dir_match: &Path, excluded: &[PathBuf]) -> bool {
    excluded
        .iter()
        .any(|ex| ex != dir_match && ex.starts_with(dir_match))
}

/// Check every Shiki-managed component in `components` using `symlink_metadata`,
/// distinguishing `NotFound` from real I/O errors and symlinks.
fn check_managed_components(components: &[PathBuf]) -> ComponentCheck {
    if components.is_empty() {
        return ComponentCheck::Absent;
    }
    for comp in components {
        match fs::symlink_metadata(comp) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return ComponentCheck::Symlink;
                }
                if !meta.is_dir() {
                    return ComponentCheck::NotADir;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => return ComponentCheck::Absent,
            Err(e) => return ComponentCheck::Error(format!("{}: {e}", comp.display())),
        }
    }
    ComponentCheck::PresentDir
}

fn inspect_target(target: &CacheTarget) -> PathStats {
    match check_managed_components(&target.checked_components) {
        ComponentCheck::Symlink => {
            return PathStats {
                exists: true,
                bytes: 0,
                entries: 0,
                skipped_symlink: true,
                skipped_symlinks: 1,
                errors: Vec::new(),
            };
        }
        ComponentCheck::Absent | ComponentCheck::NotADir => return PathStats::default(),
        ComponentCheck::Error(err) => {
            return PathStats {
                exists: false,
                errors: vec![err],
                ..Default::default()
            };
        }
        ComponentCheck::PresentDir => {}
    }

    let mut stats = PathStats {
        exists: true,
        ..Default::default()
    };
    let mut stack = vec![(target.path.clone(), target.match_path.clone())];
    while let Some((dir, dir_match)) = stack.pop() {
        let meta = match fs::symlink_metadata(&dir) {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => {
                stats.errors.push(format!("{}: {e}", dir.display()));
                continue;
            }
        };
        if meta.file_type().is_symlink() {
            stats.skipped_symlinks += 1;
            continue;
        }
        if !meta.is_dir() {
            continue;
        }
        let read_dir = match fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => {
                stats.errors.push(format!("{}: {e}", dir.display()));
                continue;
            }
        };
        for entry in read_dir {
            let entry = match entry {
                Ok(entry) => entry,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => {
                    stats.errors.push(format!("{}: {e}", dir.display()));
                    continue;
                }
            };
            let child = entry.path();
            let child_match = dir_match.join(entry.file_name());
            if is_excluded(&child_match, &target.excluded_subtrees) {
                continue;
            }
            let child_meta = match fs::symlink_metadata(&child) {
                Ok(meta) => meta,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => {
                    stats.errors.push(format!("{}: {e}", child.display()));
                    continue;
                }
            };
            if child_meta.file_type().is_symlink() {
                stats.skipped_symlinks += 1;
            } else if child_meta.is_dir() {
                stack.push((child, child_match));
            } else if child_meta.is_file() {
                stats.bytes = stats.bytes.saturating_add(child_meta.len());
                stats.entries = stats.entries.saturating_add(1);
            }
        }
    }
    stats
}

fn inspect_targets(targets: &[CacheTarget]) -> Vec<InspectedTarget> {
    targets
        .iter()
        .map(|target| InspectedTarget {
            target: target.clone(),
            stats: inspect_target(target),
        })
        .collect()
}

/// Clean selected targets in deepest-first order across all categories so that
/// when both a nested child target and its ancestor are selected (e.g. `--all`
/// with overlapping roots), child subtrees are removed before the ancestor
/// removes its remaining files and prunes the now-empty root directory.
fn clean_inventory(
    inventory: &Inventory,
    selection: CleanSelection,
    dry_run: bool,
) -> (
    Vec<CleanedTarget>,
    Vec<CleanedTarget>,
    Vec<CleanedTarget>,
    Vec<CleanedTarget>,
) {
    let mut build: Vec<CleanedTarget> = inventory
        .build
        .iter()
        .map(|t| CleanedTarget {
            target: t.clone(),
            stats: inspect_target(t),
            outcome: CleanOutcome::default(),
        })
        .collect();
    let mut legacy: Vec<CleanedTarget> = inventory
        .legacy
        .iter()
        .map(|t| CleanedTarget {
            target: t.clone(),
            stats: inspect_target(t),
            outcome: CleanOutcome::default(),
        })
        .collect();
    let mut deps: Vec<CleanedTarget> = inventory
        .deps
        .iter()
        .map(|t| CleanedTarget {
            target: t.clone(),
            stats: inspect_target(t),
            outcome: CleanOutcome::default(),
        })
        .collect();
    let mut failed_tests: Vec<CleanedTarget> = inventory
        .failed_tests
        .iter()
        .map(|t| CleanedTarget {
            target: t.clone(),
            stats: inspect_target(t),
            outcome: CleanOutcome::default(),
        })
        .collect();

    let mut work: Vec<(Category, usize, usize, PathBuf)> = Vec::new();
    for (cat, list) in [
        (Category::Build, &build),
        (Category::Legacy, &legacy),
        (Category::Deps, &deps),
        (Category::FailedTests, &failed_tests),
    ] {
        if !selection.includes(cat) {
            continue;
        }
        for (idx, item) in list.iter().enumerate() {
            work.push((
                cat,
                idx,
                item.target.match_path.components().count(),
                item.target.match_path.clone(),
            ));
        }
    }
    work.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.3.cmp(&b.3)));

    for (cat, idx, _, _) in work {
        let item = match cat {
            Category::Build => &mut build[idx],
            Category::Legacy => &mut legacy[idx],
            Category::Deps => &mut deps[idx],
            Category::FailedTests => &mut failed_tests[idx],
        };
        item.outcome = if dry_run {
            CleanOutcome {
                removed: item.stats.exists
                    && !item.stats.skipped_symlink
                    && item.stats.errors.is_empty()
                    && (item.stats.entries > 0 || item.target.excluded_subtrees.is_empty()),
                reclaimed_bytes: if item.stats.skipped_symlink {
                    0
                } else {
                    item.stats.bytes
                },
                removed_entries: if item.stats.skipped_symlink {
                    0
                } else {
                    item.stats.entries
                },
                skipped_symlink: item.stats.skipped_symlink,
                skipped_symlinks: item.stats.skipped_symlinks,
                errors: item.stats.errors.clone(),
            }
        } else {
            safe_remove_target(&item.target)
        };
    }

    (build, legacy, deps, failed_tests)
}

#[cfg(windows)]
#[allow(clippy::permissions_set_readonly_false)] // Windows read-only attribute.
fn clear_readonly_regular_file(path: &Path) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return;
    }
    let mut perms = meta.permissions();
    if perms.readonly() {
        #[expect(
            clippy::permissions_set_readonly_false,
            reason = "Windows read-only attribute"
        )]
        perms.set_readonly(false);
        let _ = fs::set_permissions(path, perms);
    }
}

fn unlink_symlink_only(path: &Path) -> io::Result<RemoveOutcome> {
    match fs::remove_file(path) {
        Ok(()) => Ok(RemoveOutcome::Removed),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(RemoveOutcome::AlreadyAbsent),
        #[cfg(windows)]
        Err(_) => {
            // Directory symlinks / junctions on Windows are removed via remove_dir,
            // which removes only the reparse point and never its target.
            match fs::remove_dir(path) {
                Ok(()) => Ok(RemoveOutcome::Removed),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(RemoveOutcome::AlreadyAbsent),
                Err(e) => Err(e),
            }
        }
        #[cfg(not(windows))]
        Err(e) => Err(e),
    }
}

fn remove_regular_file(path: &Path) -> io::Result<RemoveOutcome> {
    match fs::remove_file(path) {
        Ok(()) => Ok(RemoveOutcome::Removed),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(RemoveOutcome::AlreadyAbsent),
        #[cfg(windows)]
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            clear_readonly_regular_file(path);
            match fs::remove_file(path) {
                Ok(()) => Ok(RemoveOutcome::Removed),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(RemoveOutcome::AlreadyAbsent),
                Err(e) => Err(e),
            }
        }
        Err(e) => Err(e),
    }
}

fn remove_empty_dir(path: &Path) -> io::Result<RemoveOutcome> {
    match fs::remove_dir(path) {
        Ok(()) => Ok(RemoveOutcome::Removed),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(RemoveOutcome::AlreadyAbsent),
        Err(e) => Err(e),
    }
}

fn dir_has_any_entry(path: &Path) -> bool {
    fs::read_dir(path).is_ok_and(|mut rd| rd.next().is_some())
}

fn safe_remove_target(target: &CacheTarget) -> CleanOutcome {
    let mut outcome = CleanOutcome::default();
    match check_managed_components(&target.checked_components) {
        ComponentCheck::Symlink => {
            outcome.skipped_symlink = true;
            outcome.skipped_symlinks = 1;
            return outcome;
        }
        ComponentCheck::Absent | ComponentCheck::NotADir => return outcome,
        ComponentCheck::Error(err) => {
            outcome.errors.push(err);
            return outcome;
        }
        ComponentCheck::PresentDir => {}
    }

    let mut root_removed = false;
    let mut stack: Vec<(PathBuf, PathBuf, bool)> =
        vec![(target.path.clone(), target.match_path.clone(), false)];
    while let Some((dir, dir_match, expanded)) = stack.pop() {
        if expanded {
            match remove_empty_dir(&dir) {
                Ok(RemoveOutcome::Removed) => {
                    if dir_match == target.match_path {
                        root_removed = true;
                    }
                }
                Ok(RemoveOutcome::AlreadyAbsent) => {}
                Err(e) => {
                    if has_excluded_descendant(&dir_match, &target.excluded_subtrees)
                        && dir_has_any_entry(&dir)
                    {
                        // Preserved unselected child category still resides under `dir`.
                    } else {
                        outcome.errors.push(format!("{}: {e}", dir.display()));
                    }
                }
            }
            continue;
        }
        let meta = match fs::symlink_metadata(&dir) {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => {
                outcome.errors.push(format!("{}: {e}", dir.display()));
                continue;
            }
        };
        if meta.file_type().is_symlink() {
            outcome.skipped_symlinks += 1;
            continue;
        }
        if !meta.is_dir() {
            continue;
        }
        let entries = match fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => {
                outcome.errors.push(format!("{}: {e}", dir.display()));
                continue;
            }
        };
        stack.push((dir.clone(), dir_match.clone(), true));
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => {
                    outcome.errors.push(format!("{}: {e}", dir.display()));
                    continue;
                }
            };
            let child = entry.path();
            let child_match = dir_match.join(entry.file_name());
            if is_excluded(&child_match, &target.excluded_subtrees) {
                continue;
            }
            let child_meta = match fs::symlink_metadata(&child) {
                Ok(m) => m,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => {
                    outcome.errors.push(format!("{}: {e}", child.display()));
                    continue;
                }
            };
            if child_meta.file_type().is_symlink() {
                // Never follow symlinks into arbitrary targets: unlink only the
                // symlink entry itself so the target outside cache is untouched.
                outcome.skipped_symlinks += 1;
                if let Err(e) = unlink_symlink_only(&child) {
                    outcome.errors.push(format!("{}: {e}", child.display()));
                }
            } else if child_meta.is_dir() {
                stack.push((child, child_match, false));
            } else {
                let len = if child_meta.is_file() {
                    child_meta.len()
                } else {
                    0
                };
                match remove_regular_file(&child) {
                    Ok(RemoveOutcome::Removed) => {
                        outcome.reclaimed_bytes = outcome.reclaimed_bytes.saturating_add(len);
                        outcome.removed_entries = outcome.removed_entries.saturating_add(1);
                    }
                    Ok(RemoveOutcome::AlreadyAbsent) => {}
                    Err(e) => {
                        outcome.errors.push(format!("{}: {e}", child.display()));
                    }
                }
            }
        }
    }

    if outcome.errors.is_empty() && (root_removed || outcome.removed_entries > 0) {
        outcome.removed = true;
    }
    if root_removed
        && outcome.errors.is_empty()
        && let Some(parent) = &target.prune_empty_parent
        && fs::symlink_metadata(parent).is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir())
    {
        // Only removes an empty directory; harmlessly ignored if non-empty.
        let _ = fs::remove_dir(parent);
    }

    outcome
}

fn sum_inspected(items: &[InspectedTarget]) -> (u64, u64, Vec<String>) {
    let bytes = items.iter().map(|i| i.stats.bytes).sum();
    let entries = items.iter().map(|i| i.stats.entries).sum();
    let errors = items
        .iter()
        .flat_map(|i| i.stats.errors.iter().cloned())
        .collect();
    (bytes, entries, errors)
}

fn sum_cleaned(items: &[CleanedTarget]) -> (u64, u64, u64, Vec<String>) {
    let bytes = items.iter().map(|i| i.outcome.reclaimed_bytes).sum();
    let entries = items.iter().map(|i| i.outcome.removed_entries).sum();
    let symlinks = items.iter().map(|i| i.outcome.skipped_symlinks).sum();
    let errors = items
        .iter()
        .flat_map(|i| i.outcome.errors.iter().cloned())
        .collect();
    (bytes, entries, symlinks, errors)
}

fn inspected_paths_json(items: &[InspectedTarget]) -> Vec<Value> {
    items
        .iter()
        .map(|item| {
            let mut obj = json!({
                "name": item.target.name,
                "scope": item.target.scope.as_str(),
                "path": item.target.path.display().to_string(),
                "exists": item.stats.exists,
                "bytes": item.stats.bytes,
                "humanSize": format_bytes(item.stats.bytes),
                "entries": item.stats.entries,
                "skippedSymlink": item.stats.skipped_symlink,
                "skippedSymlinks": item.stats.skipped_symlinks,
            });
            if !item.stats.errors.is_empty() {
                obj["errors"] = json!(item.stats.errors);
            }
            obj
        })
        .collect()
}

fn cleaned_paths_json(items: &[CleanedTarget]) -> Vec<Value> {
    items
        .iter()
        .map(|item| {
            let mut obj = json!({
                "name": item.target.name,
                "scope": item.target.scope.as_str(),
                "path": item.target.path.display().to_string(),
                "removed": item.outcome.removed,
                "reclaimedBytes": item.outcome.reclaimed_bytes,
                "reclaimedHuman": format_bytes(item.outcome.reclaimed_bytes),
                "removedEntries": item.outcome.removed_entries,
                "skippedSymlink": item.outcome.skipped_symlink,
                "skippedSymlinks": item.outcome.skipped_symlinks,
            });
            if !item.outcome.errors.is_empty() {
                obj["errors"] = json!(item.outcome.errors);
            }
            obj
        })
        .collect()
}

fn print_info_category(
    title: &str,
    bytes: u64,
    entries: u64,
    enabled: Option<bool>,
    items: &[InspectedTarget],
    show_scope: bool,
) {
    let suffix = match enabled {
        Some(false) => " (disabled)",
        _ => "",
    };
    println!(
        "{title}: {}, {}{suffix}",
        format_size_with_bytes(bytes),
        format_entries(entries),
    );
    if items.is_empty() {
        println!("  (none)");
        return;
    }
    for item in items {
        let label = if show_scope {
            format!("{} ({})", item.target.scope.as_str(), item.target.name)
        } else {
            item.target.name.clone()
        };
        let status = if item.stats.skipped_symlink {
            " [skipped: symlink]"
        } else if !item.stats.errors.is_empty() {
            " [error]"
        } else if !item.stats.exists {
            " [not present]"
        } else {
            ""
        };
        println!(
            "  {label}: {} ({}, {}){status}",
            item.target.path.display(),
            format_size_with_bytes(item.stats.bytes),
            format_entries(item.stats.entries),
        );
    }
}

fn print_clean_category(
    prefix: &str,
    verb: &str,
    label: &str,
    bytes: u64,
    entries: u64,
    items: &[CleanedTarget],
    dry_run: bool,
) {
    println!(
        "{prefix}{verb} {label}: {}, {}",
        format_size_with_bytes(bytes),
        format_entries(entries),
    );
    for item in items {
        if item.outcome.skipped_symlink {
            println!("  skipped symlink root: {}", item.target.path.display());
        } else if dry_run && item.stats.exists {
            println!(
                "  {} ({}, {})",
                item.target.path.display(),
                format_size_with_bytes(item.outcome.reclaimed_bytes),
                format_entries(item.outcome.removed_entries),
            );
        }
    }
}

fn format_bytes(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * KIB;
    const GIB: u64 = 1024 * MIB;
    if bytes < KIB {
        format!("{bytes} B")
    } else if bytes < MIB {
        format!("{:.1} KiB", bytes as f64 / KIB as f64)
    } else if bytes < GIB {
        format!("{:.1} MiB", bytes as f64 / MIB as f64)
    } else {
        format!("{:.1} GiB", bytes as f64 / GIB as f64)
    }
}

fn format_size_with_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else {
        format!("{} ({bytes} B)", format_bytes(bytes))
    }
}

fn format_entries(entries: u64) -> String {
    if entries == 1 {
        "1 entry".to_owned()
    } else {
        format!("{entries} entries")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_human_and_exact_bytes() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1024), "1.0 KiB");
        assert_eq!(format_bytes(1536), "1.5 KiB");
        assert_eq!(format_bytes(1024 * 1024), "1.0 MiB");
        assert_eq!(format_bytes(1024 * 1024 * 1024), "1.0 GiB");
        assert_eq!(format_size_with_bytes(0), "0 B");
        assert_eq!(format_size_with_bytes(42), "42 B");
        assert_eq!(format_size_with_bytes(1536), "1.5 KiB (1536 B)");
    }

    #[test]
    fn classifies_only_retired_and_strictly_older_generations_as_legacy() {
        for legacy in [
            "cargo-v1",
            "runtime-v1",
            "native-v1",
            "incremental-v1",
            "stage2-v0",
            "dev-rt-v0",
            "test-v0",
        ] {
            assert!(is_legacy_build_entry(legacy), "expected legacy: {legacy}");
        }
        // Active, future (v2+), and unrelated directories must NEVER be classified as legacy.
        for preserved in [
            shiki_compiler::incremental::CACHE_DIR,
            shiki_compiler::runtime_cache::RUNTIME_CACHE_DIR,
            shiki_compiler::runtime_cache::RUNTIME_LOCKS_DIR,
            crate::testing::CACHE_DIR,
            "stage2-v2",
            "stage2-v99",
            "dev-rt-v2",
            "test-v2",
            "cargo-v2",
            "runtime-v2",
            "native-v2",
            "incremental-v2",
            "toolchain",
            "git",
            "runtime-v",
            "cargo-v1-backup",
            "custom-user-dir",
        ] {
            assert!(
                !is_legacy_build_entry(preserved),
                "must NOT classify as legacy: {preserved}"
            );
        }
        assert!(is_legacy_test_entry("test-v0"));
        assert!(!is_legacy_test_entry(crate::testing::CACHE_DIR));
        assert!(!is_legacy_test_entry("test-v2"));
        assert!(!is_legacy_test_entry("cargo-v1"));
        assert!(!is_legacy_test_entry("toolchain"));
    }

    #[test]
    fn remove_helpers_distinguish_removed_from_already_absent() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("item.bin");
        fs::write(&file, b"payload").unwrap();
        assert_eq!(remove_regular_file(&file).unwrap(), RemoveOutcome::Removed);
        assert_eq!(
            remove_regular_file(&file).unwrap(),
            RemoveOutcome::AlreadyAbsent
        );

        let sub = dir.path().join("empty");
        fs::create_dir(&sub).unwrap();
        assert_eq!(remove_empty_dir(&sub).unwrap(), RemoveOutcome::Removed);
        assert_eq!(
            remove_empty_dir(&sub).unwrap(),
            RemoveOutcome::AlreadyAbsent
        );
    }

    #[test]
    fn inspect_and_clean_handle_missing_and_readonly_files() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("cache");
        let missing = CacheTarget::new(
            "incremental".into(),
            Scope::Global,
            base.join("stage2-v1"),
            vec![base.clone(), base.join("stage2-v1")],
            None,
        );
        let stats = inspect_target(&missing);
        assert!(!stats.exists);
        assert_eq!(stats.bytes, 0);
        assert_eq!(stats.entries, 0);
        assert!(stats.errors.is_empty());
        assert!(!base.exists(), "inspect must not create directories");

        let outcome = safe_remove_target(&missing);
        assert!(!outcome.removed);
        assert!(outcome.errors.is_empty());

        // Populate with a read-only file (simulating Git bare mirror objects)
        let sub = base.join("git/repos/abc.git/objects/00");
        fs::create_dir_all(&sub).unwrap();
        let obj = sub.join("deadbeef");
        fs::write(&obj, b"immutable-git-object").unwrap();
        let mut perms = fs::metadata(&obj).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&obj, perms).unwrap();

        let git_target = CacheTarget::new(
            "git".into(),
            Scope::Global,
            base.join("git"),
            vec![base.clone(), base.join("git")],
            None,
        );
        let stats = inspect_target(&git_target);
        assert!(stats.exists);
        assert_eq!(stats.entries, 1);
        assert_eq!(stats.bytes, 20);
        assert!(stats.errors.is_empty());

        let outcome = safe_remove_target(&git_target);
        assert!(outcome.removed, "{:?}", outcome.errors);
        assert_eq!(outcome.reclaimed_bytes, 20);
        assert_eq!(outcome.removed_entries, 1);
        assert!(!base.join("git").exists());
    }

    #[test]
    fn category_isolation_prevents_double_counting_and_accidental_deletion() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("pkg");
        let shared = ws.join(".shiki/cache");
        fs::create_dir_all(shared.join("stage2-v1")).unwrap();
        fs::create_dir_all(shared.join("git/bundles")).unwrap();
        fs::create_dir_all(shared.join("test-v1")).unwrap();
        fs::write(shared.join("pkg.json"), [b'w'; 300]).unwrap();
        fs::write(shared.join("stage2-v1/a"), [b'b'; 120]).unwrap();
        fs::write(shared.join("git/bundles/g.json"), [b'g'; 200]).unwrap();
        fs::write(shared.join("test-v1/00.json"), [b't'; 50]).unwrap();

        let mut inv = Inventory {
            build_enabled: true,
            build: vec![CacheTarget::new(
                "incremental".into(),
                Scope::Global,
                shared.join("stage2-v1"),
                vec![shared.clone(), shared.join("stage2-v1")],
                None,
            )],
            legacy: vec![],
            legacy_errors: vec![],
            deps: vec![
                CacheTarget::new(
                    "git".into(),
                    Scope::Global,
                    shared.join("git"),
                    vec![shared.clone(), shared.join("git")],
                    None,
                ),
                CacheTarget::new(
                    "packages".into(),
                    Scope::Workspace,
                    shared.clone(),
                    vec![ws.join(".shiki"), shared.clone()],
                    Some(ws.join(".shiki")),
                ),
            ],
            failed_tests_enabled: true,
            failed_tests: vec![CacheTarget::new(
                "failed-tests".into(),
                Scope::Global,
                shared.join("test-v1"),
                vec![shared.clone(), shared.join("test-v1")],
                None,
            )],
        };
        apply_category_isolation(&mut inv);

        // Single-counting check: each file is counted in at most ONE target.
        let build = inspect_targets(&inv.build);
        let deps = inspect_targets(&inv.deps);
        let failed = inspect_targets(&inv.failed_tests);
        assert_eq!(build[0].stats.bytes, 120);
        assert_eq!(deps[0].stats.bytes, 200); // git
        assert_eq!(deps[1].stats.bytes, 300); // workspace .shiki/cache (excludes git, stage2-v1, test-v1)
        assert_eq!(failed[0].stats.bytes, 50);

        // Cleaning ONLY --deps must remove pkg.json + git/, while preserving stage2-v1 and test-v1!
        let (_, _, cleaned_deps, _) = clean_inventory(
            &inv,
            CleanSelection {
                deps: true,
                ..Default::default()
            },
            false,
        );
        let (reclaimed, entries, _, errs) = sum_cleaned(&cleaned_deps);
        assert!(errs.is_empty(), "{errs:?}");
        assert_eq!(reclaimed, 500);
        assert_eq!(entries, 2);
        assert!(!shared.join("pkg.json").exists());
        assert!(!shared.join("git").exists());
        assert!(shared.join("stage2-v1/a").is_file());
        assert!(shared.join("test-v1/00.json").is_file());

        // Cleaning --all removes remaining build + failed-tests and prunes now-empty .shiki/cache!
        let (cb, _, cd, cf) = clean_inventory(&inv, CleanSelection::all(), false);
        assert!(sum_cleaned(&cb).3.is_empty());
        assert!(sum_cleaned(&cd).3.is_empty());
        assert!(sum_cleaned(&cf).3.is_empty());
        assert!(!shared.exists());
        assert!(!ws.join(".shiki").exists());
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_root_and_interior_symlinks_never_delete_outside_targets() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("cache");
        let outside_dir = dir.path().join("outside-dir");
        let outside_file = dir.path().join("outside-file.txt");
        fs::create_dir_all(&base).unwrap();
        fs::create_dir_all(&outside_dir).unwrap();
        fs::write(outside_dir.join("keep.txt"), b"must-survive").unwrap();
        fs::write(&outside_file, b"precious").unwrap();

        // 1. Symlinked root: stage2-v1 -> outside-dir
        let link_root = base.join("stage2-v1");
        symlink(&outside_dir, &link_root).unwrap();
        let root_target = CacheTarget::new(
            "incremental".into(),
            Scope::Global,
            link_root.clone(),
            vec![base.clone(), link_root],
            None,
        );
        let stats = inspect_target(&root_target);
        assert!(stats.skipped_symlink);
        assert_eq!(stats.bytes, 0);
        assert_eq!(stats.entries, 0);
        let outcome = safe_remove_target(&root_target);
        assert!(outcome.skipped_symlink);
        assert!(!outcome.removed);
        assert!(outside_dir.join("keep.txt").is_file());
        assert_eq!(
            fs::read(outside_dir.join("keep.txt")).unwrap(),
            b"must-survive"
        );

        // 2. Interior symlinks inside a real cache directory
        let real_dir = base.join("dev-rt-v1");
        fs::create_dir_all(&real_dir).unwrap();
        fs::write(real_dir.join("real.o"), b"12345").unwrap();
        symlink(&outside_dir, real_dir.join("dir-link")).unwrap();
        symlink(&outside_file, real_dir.join("file-link")).unwrap();
        let interior_target = CacheTarget::new(
            "runtime".into(),
            Scope::Global,
            real_dir.clone(),
            vec![base, real_dir.clone()],
            None,
        );
        let stats = inspect_target(&interior_target);
        assert!(!stats.skipped_symlink);
        assert_eq!(stats.skipped_symlinks, 2);
        assert_eq!(stats.bytes, 5);
        assert_eq!(stats.entries, 1);

        let outcome = safe_remove_target(&interior_target);
        assert!(outcome.removed, "{:?}", outcome.errors);
        assert_eq!(outcome.reclaimed_bytes, 5);
        assert_eq!(outcome.removed_entries, 1);
        assert_eq!(outcome.skipped_symlinks, 2);
        assert!(!real_dir.exists());
        assert_eq!(
            fs::read(outside_dir.join("keep.txt")).unwrap(),
            b"must-survive"
        );
        assert_eq!(fs::read(&outside_file).unwrap(), b"precious");
    }
}
