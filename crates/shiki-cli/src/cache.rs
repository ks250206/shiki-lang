//! `shiki cache info` and `shiki cache clean`: inspect and safely reclaim
//! Shiki's separated build, legacy-generation, dependency, and failed-test
//! caches without compromising offline reproducibility or following symlinks.
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    env, fs, io,
    path::{Path, PathBuf},
    process::ExitCode,
};

const CACHE_SCHEMA: u32 = 1;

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

#[derive(Clone, Debug)]
struct CacheTarget {
    name: String,
    scope: Scope,
    path: PathBuf,
    /// Shiki-managed path components leading up to (and including) `path` that
    /// must never be symlinks. Ancestors above the cache root (e.g. `/tmp` on
    /// macOS) are intentionally excluded.
    checked_components: Vec<PathBuf>,
    /// Optional parent directory to `rmdir` if empty after cleaning (e.g.
    /// `<workspace>/.shiki` after removing `<workspace>/.shiki/cache`).
    prune_empty_parent: Option<PathBuf>,
}

#[derive(Default, Clone, Debug)]
struct PathStats {
    exists: bool,
    bytes: u64,
    entries: u64,
    skipped_symlink: bool,
    skipped_symlinks: u64,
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
}

pub(crate) fn command(args: &[String]) -> ExitCode {
    let Some((sub, rest)) = args.split_first() else {
        return crate::usage_error(
            "missing subcommand for shiki cache; expected 'info' or 'clean'",
        );
    };
    match sub.as_str() {
        "info" => run_info(rest),
        "clean" => run_clean(rest),
        other => {
            let hint = shiki_syntax::suggest::did_you_mean(other, ["info", "clean"]);
            crate::usage_error(&format!(
                "unknown cache subcommand '{other}'{hint}; expected 'info' or 'clean'"
            ))
        }
    }
}

fn parse_format_value(value: Option<&str>) -> Result<bool, ExitCode> {
    match value {
        Some("json") => Ok(true),
        other => Err(crate::invalid_value("--format", other, &["json"])),
    }
}

fn run_info(args: &[String]) -> ExitCode {
    let mut json_output = false;
    let mut format_seen = false;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--format" {
            if format_seen {
                return crate::usage_error("duplicate option '--format'");
            }
            format_seen = true;
            match parse_format_value(iter.next().map(String::as_str)) {
                Ok(j) => json_output = j,
                Err(code) => return code,
            }
        } else if let Some(val) = arg.strip_prefix("--format=") {
            if format_seen {
                return crate::usage_error("duplicate option '--format'");
            }
            format_seen = true;
            match parse_format_value(Some(val)) {
                Ok(j) => json_output = j,
                Err(code) => return code,
            }
        } else if arg.starts_with('-') {
            let hint = shiki_syntax::suggest::did_you_mean(arg, ["--format", "--help"]);
            return crate::usage_error(&format!(
                "unexpected option '{arg}' for shiki cache info{hint}"
            ));
        } else {
            return crate::usage_error(&format!(
                "unexpected argument '{arg}' for shiki cache info"
            ));
        }
    }

    let inventory = discover_inventory();
    let build = inspect_targets(&inventory.build);
    let legacy = inspect_targets(&inventory.legacy);
    let deps = inspect_targets(&inventory.deps);
    let failed_tests = inspect_targets(&inventory.failed_tests);

    let (build_bytes, build_entries) = sum_inspected(&build);
    let (legacy_bytes, legacy_entries) = sum_inspected(&legacy);
    let (deps_bytes, deps_entries) = sum_inspected(&deps);
    let (failed_bytes, failed_entries) = sum_inspected(&failed_tests);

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
        let report = json!({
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
    }

    ExitCode::SUCCESS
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
                    return crate::usage_error("duplicate option '--build'");
                }
                flag_build = true;
            }
            "--legacy" => {
                if flag_legacy {
                    return crate::usage_error("duplicate option '--legacy'");
                }
                flag_legacy = true;
            }
            "--deps" => {
                if flag_deps {
                    return crate::usage_error("duplicate option '--deps'");
                }
                flag_deps = true;
            }
            "--failed-tests" => {
                if flag_failed_tests {
                    return crate::usage_error("duplicate option '--failed-tests'");
                }
                flag_failed_tests = true;
            }
            "--all" => {
                if flag_all {
                    return crate::usage_error("duplicate option '--all'");
                }
                flag_all = true;
            }
            "--dry-run" => {
                if dry_run {
                    return crate::usage_error("duplicate option '--dry-run'");
                }
                dry_run = true;
            }
            "--format" => {
                if format_seen {
                    return crate::usage_error("duplicate option '--format'");
                }
                format_seen = true;
                match parse_format_value(iter.next().map(String::as_str)) {
                    Ok(j) => json_output = j,
                    Err(code) => return code,
                }
            }
            _ if arg.starts_with("--format=") => {
                if format_seen {
                    return crate::usage_error("duplicate option '--format'");
                }
                format_seen = true;
                let val = &arg["--format=".len()..];
                match parse_format_value(Some(val)) {
                    Ok(j) => json_output = j,
                    Err(code) => return code,
                }
            }
            _ if arg.starts_with('-') => {
                let hint = shiki_syntax::suggest::did_you_mean(arg, CLEAN_OPTIONS.iter().copied());
                return crate::usage_error(&format!(
                    "unexpected option '{arg}' for shiki cache clean{hint}"
                ));
            }
            _ => {
                return crate::usage_error(&format!(
                    "unexpected argument '{arg}' for shiki cache clean"
                ));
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
    let build = clean_targets(&inventory.build, selection.build, dry_run);
    let legacy = clean_targets(&inventory.legacy, selection.legacy, dry_run);
    let deps = clean_targets(&inventory.deps, selection.deps, dry_run);
    let failed_tests = clean_targets(&inventory.failed_tests, selection.failed_tests, dry_run);

    let (build_bytes, build_entries, build_symlinks, build_errs) = sum_cleaned(&build);
    let (legacy_bytes, legacy_entries, legacy_symlinks, legacy_errs) = sum_cleaned(&legacy);
    let (deps_bytes, deps_entries, deps_symlinks, deps_errs) = sum_cleaned(&deps);
    let (failed_bytes, failed_entries, failed_symlinks, failed_errs) = sum_cleaned(&failed_tests);

    let total_reclaimed = build_bytes + legacy_bytes + deps_bytes + failed_bytes;
    let total_entries = build_entries + legacy_entries + deps_entries + failed_entries;
    let total_skipped_symlinks = build_symlinks + legacy_symlinks + deps_symlinks + failed_symlinks;
    let mut all_errors = Vec::new();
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
            build.push(CacheTarget {
                name: name.to_owned(),
                scope: Scope::Global,
                checked_components: vec![base.clone(), path.clone()],
                path,
                prune_empty_parent: None,
            });
        }
    }

    // 2. Legacy generations (obsolete versioned directories outside active constants)
    let mut legacy = Vec::new();
    let mut seen_legacy_paths = BTreeSet::new();
    if let Some(base) = &build_base {
        scan_legacy_dir(
            base,
            is_legacy_build_entry,
            &mut legacy,
            &mut seen_legacy_paths,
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
        );
    }

    // 3. Dependency cache (global Git mirrors/bundles + workspace .shiki/cache)
    let mut deps = Vec::new();
    let global_git = discover_global_git_target();
    let workspace_cache = workspace_root.as_ref().map(|root| {
        let dot_shiki = root.join(".shiki");
        let cache = dot_shiki.join("cache");
        CacheTarget {
            name: "packages".to_owned(),
            scope: Scope::Workspace,
            checked_components: vec![dot_shiki.clone(), cache.clone()],
            path: cache,
            prune_empty_parent: Some(dot_shiki),
        }
    });

    match (global_git, workspace_cache) {
        (Some(g), Some(w)) => {
            // Avoid double counting or deleting overlapping paths if SHIKI_CACHE_DIR
            // was explicitly pointed inside or above the workspace cache.
            if g.path == w.path || g.path.starts_with(&w.path) {
                deps.push(w);
            } else if w.path.starts_with(&g.path) {
                deps.push(g);
            } else {
                deps.push(g);
                deps.push(w);
            }
        }
        (Some(g), None) => deps.push(g),
        (None, Some(w)) => deps.push(w),
        (None, None) => {}
    }

    // 4. Failed-test records (`test-v1`)
    let mut failed_tests = Vec::new();
    if let Some(base) = &test_base {
        let path = base.join(crate::testing::CACHE_DIR);
        failed_tests.push(CacheTarget {
            name: "failed-tests".to_owned(),
            scope: Scope::Global,
            checked_components: vec![base.clone(), path.clone()],
            path,
            prune_empty_parent: None,
        });
    }

    Inventory {
        build_enabled: build_base.is_some(),
        build,
        legacy,
        deps,
        failed_tests_enabled: test_base.is_some(),
        failed_tests,
    }
}

fn discover_global_git_target() -> Option<CacheTarget> {
    if let Some(dir) = env::var_os("SHIKI_CACHE_DIR").filter(|v| !v.is_empty()) {
        let base = PathBuf::from(dir);
        let path = base.join("git");
        return Some(CacheTarget {
            name: "git".to_owned(),
            scope: Scope::Global,
            checked_components: vec![base, path.clone()],
            path,
            prune_empty_parent: None,
        });
    }
    let path = crate::package::global_git_cache_root()?;
    let cache = path.parent()?.to_owned();
    let dot_shiki = cache.parent()?.to_owned();
    Some(CacheTarget {
        name: "git".to_owned(),
        scope: Scope::Global,
        checked_components: vec![dot_shiki, cache, path.clone()],
        path,
        prune_empty_parent: None,
    })
}

fn scan_legacy_dir(
    base: &Path,
    predicate: fn(&str) -> bool,
    out: &mut Vec<CacheTarget>,
    seen: &mut BTreeSet<PathBuf>,
) {
    let Ok(base_meta) = fs::symlink_metadata(base) else {
        return;
    };
    if base_meta.file_type().is_symlink() || !base_meta.is_dir() {
        return;
    }
    let Ok(read_dir) = fs::read_dir(base) else {
        return;
    };
    let mut names = Vec::new();
    for entry in read_dir.flatten() {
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
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        // Include both real legacy directories and planted symlinks so symlink
        // roots are visibly detected and safely refused rather than silently ignored.
        if !meta.is_dir() && !meta.file_type().is_symlink() {
            continue;
        }
        if seen.insert(path.clone()) {
            out.push(CacheTarget {
                name,
                scope: Scope::Global,
                checked_components: vec![base.to_owned(), path.clone()],
                path,
                prune_empty_parent: None,
            });
        }
    }
}

fn has_version_suffix(name: &str, prefix: &str) -> bool {
    name.strip_prefix(prefix)
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
}

fn is_legacy_build_entry(name: &str) -> bool {
    // Retired cache families no longer referenced anywhere in crates/
    if ["cargo-v", "runtime-v", "native-v", "incremental-v"]
        .iter()
        .any(|prefix| has_version_suffix(name, prefix))
    {
        return true;
    }
    // Older/other versioned generations outside active directory constants
    let active_incremental = shiki_compiler::incremental::CACHE_DIR;
    let active_runtime = shiki_compiler::runtime_cache::RUNTIME_CACHE_DIR;
    let active_test = crate::testing::CACHE_DIR;
    (has_version_suffix(name, "stage2-v") && name != active_incremental)
        || (has_version_suffix(name, "dev-rt-v") && name != active_runtime)
        || (has_version_suffix(name, "test-v") && name != active_test)
}

fn is_legacy_test_entry(name: &str) -> bool {
    has_version_suffix(name, "test-v") && name != crate::testing::CACHE_DIR
}

/// Check every Shiki-managed component in `components` using `symlink_metadata`.
/// Returns `Ok(true)` if the final target exists as a non-symlink directory,
/// `Ok(false)` if any component does not exist yet, or `Err(true)` if any
/// component is a symlink (must refuse/skip without following!).
fn check_managed_components(components: &[PathBuf]) -> Result<bool, bool> {
    for (idx, comp) in components.iter().enumerate() {
        let is_last = idx + 1 == components.len();
        match fs::symlink_metadata(comp) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(true);
                }
                if !meta.is_dir() {
                    return Ok(false);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(_) if is_last => return Ok(false),
            Err(_) => return Ok(false),
        }
    }
    Ok(!components.is_empty())
}

fn inspect_target(target: &CacheTarget) -> PathStats {
    match check_managed_components(&target.checked_components) {
        Err(true) => {
            return PathStats {
                exists: true,
                bytes: 0,
                entries: 0,
                skipped_symlink: true,
                skipped_symlinks: 1,
            };
        }
        Ok(false) => return PathStats::default(),
        Ok(true) | Err(false) => {}
    }

    let mut stats = PathStats {
        exists: true,
        ..Default::default()
    };
    let mut stack = vec![target.path.clone()];
    while let Some(dir) = stack.pop() {
        let Ok(meta) = fs::symlink_metadata(&dir) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            stats.skipped_symlinks += 1;
            continue;
        }
        if !meta.is_dir() {
            continue;
        }
        let Ok(read_dir) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in read_dir.flatten() {
            let child = entry.path();
            let Ok(child_meta) = fs::symlink_metadata(&child) else {
                continue;
            };
            if child_meta.file_type().is_symlink() {
                stats.skipped_symlinks += 1;
            } else if child_meta.is_dir() {
                stack.push(child);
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

fn clean_targets(targets: &[CacheTarget], selected: bool, dry_run: bool) -> Vec<CleanedTarget> {
    targets
        .iter()
        .map(|target| {
            let stats = inspect_target(target);
            let outcome = if !selected {
                CleanOutcome::default()
            } else if dry_run {
                CleanOutcome {
                    removed: stats.exists && !stats.skipped_symlink,
                    reclaimed_bytes: if stats.skipped_symlink {
                        0
                    } else {
                        stats.bytes
                    },
                    removed_entries: if stats.skipped_symlink {
                        0
                    } else {
                        stats.entries
                    },
                    skipped_symlink: stats.skipped_symlink,
                    skipped_symlinks: stats.skipped_symlinks,
                    errors: Vec::new(),
                }
            } else {
                safe_remove_target(target)
            };
            CleanedTarget {
                target: target.clone(),
                stats,
                outcome,
            }
        })
        .collect()
}

fn make_writable_non_symlink(path: &Path, is_dir: bool) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if meta.file_type().is_symlink() {
        return;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = meta.permissions().mode();
        let next = if is_dir { mode | 0o700 } else { mode | 0o600 };
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(next));
    }
    #[cfg(not(unix))]
    {
        let _ = is_dir;
        let mut perms = meta.permissions();
        if perms.readonly() {
            perms.set_readonly(false);
            let _ = fs::set_permissions(path, perms);
        }
    }
}

fn unlink_symlink_only(path: &Path, parent_dir: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            make_writable_non_symlink(parent_dir, true);
            match fs::remove_file(path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                #[cfg(windows)]
                Err(_) => match fs::remove_dir(path) {
                    Ok(()) => Ok(()),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                    Err(e) => Err(e),
                },
                Err(e) => Err(e),
            }
        }
        #[cfg(windows)]
        Err(_) => {
            // Directory symlinks / junctions on Windows are removed via remove_dir,
            // which removes only the reparse point and never its target.
            match fs::remove_dir(path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(e),
            }
        }
        Err(e) => Err(e),
    }
}

fn remove_regular_file(path: &Path, parent_dir: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            make_writable_non_symlink(parent_dir, true);
            make_writable_non_symlink(path, false);
            match fs::remove_file(path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(e),
            }
        }
        Err(e) => Err(e),
    }
}

fn remove_empty_dir(path: &Path, root: &Path) -> io::Result<()> {
    match fs::remove_dir(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            if path != root
                && let Some(parent) = path.parent()
            {
                make_writable_non_symlink(parent, true);
            }
            make_writable_non_symlink(path, true);
            match fs::remove_dir(path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(e),
            }
        }
        Err(e) => Err(e),
    }
}

fn safe_remove_target(target: &CacheTarget) -> CleanOutcome {
    let mut outcome = CleanOutcome::default();
    match check_managed_components(&target.checked_components) {
        Err(true) => {
            outcome.skipped_symlink = true;
            outcome.skipped_symlinks = 1;
            return outcome;
        }
        Ok(false) => return outcome,
        Ok(true) | Err(false) => {}
    }

    let mut stack: Vec<(PathBuf, bool)> = vec![(target.path.clone(), false)];
    while let Some((dir, expanded)) = stack.pop() {
        if expanded {
            if let Err(e) = remove_empty_dir(&dir, &target.path) {
                outcome.errors.push(format!("{}: {e}", dir.display()));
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
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                make_writable_non_symlink(&dir, true);
                match fs::read_dir(&dir) {
                    Ok(rd) => rd,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                    Err(e) => {
                        outcome.errors.push(format!("{}: {e}", dir.display()));
                        continue;
                    }
                }
            }
            Err(e) => {
                outcome.errors.push(format!("{}: {e}", dir.display()));
                continue;
            }
        };
        stack.push((dir.clone(), true));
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
                if let Err(e) = unlink_symlink_only(&child, &dir) {
                    outcome.errors.push(format!("{}: {e}", child.display()));
                }
            } else if child_meta.is_dir() {
                stack.push((child, false));
            } else {
                let len = if child_meta.is_file() {
                    child_meta.len()
                } else {
                    0
                };
                match remove_regular_file(&child, &dir) {
                    Ok(()) => {
                        outcome.reclaimed_bytes = outcome.reclaimed_bytes.saturating_add(len);
                        outcome.removed_entries = outcome.removed_entries.saturating_add(1);
                    }
                    Err(e) => {
                        outcome.errors.push(format!("{}: {e}", child.display()));
                    }
                }
            }
        }
    }

    if outcome.errors.is_empty() {
        outcome.removed = true;
        if let Some(parent) = &target.prune_empty_parent
            && fs::symlink_metadata(parent).is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir())
        {
            // Only removes an empty directory; harmlessly ignored if non-empty.
            let _ = fs::remove_dir(parent);
        }
    }

    outcome
}

fn sum_inspected(items: &[InspectedTarget]) -> (u64, u64) {
    let bytes = items.iter().map(|i| i.stats.bytes).sum();
    let entries = items.iter().map(|i| i.stats.entries).sum();
    (bytes, entries)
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
            json!({
                "name": item.target.name,
                "scope": item.target.scope.as_str(),
                "path": item.target.path.display().to_string(),
                "exists": item.stats.exists,
                "bytes": item.stats.bytes,
                "humanSize": format_bytes(item.stats.bytes),
                "entries": item.stats.entries,
                "skippedSymlink": item.stats.skipped_symlink,
                "skippedSymlinks": item.stats.skipped_symlinks,
            })
        })
        .collect()
}

fn cleaned_paths_json(items: &[CleanedTarget]) -> Vec<Value> {
    items
        .iter()
        .map(|item| {
            json!({
                "name": item.target.name,
                "scope": item.target.scope.as_str(),
                "path": item.target.path.display().to_string(),
                "removed": item.outcome.removed,
                "reclaimedBytes": item.outcome.reclaimed_bytes,
                "reclaimedHuman": format_bytes(item.outcome.reclaimed_bytes),
                "removedEntries": item.outcome.removed_entries,
                "skippedSymlink": item.outcome.skipped_symlink,
                "skippedSymlinks": item.outcome.skipped_symlinks,
            })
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
    fn classifies_active_and_legacy_generations_accurately() {
        for legacy in [
            "cargo-v1",
            "cargo-v2",
            "runtime-v1",
            "runtime-v2",
            "native-v1",
            "incremental-v1",
            "stage2-v0",
            "stage2-v2",
            "dev-rt-v0",
            "dev-rt-v2",
            "test-v0",
            "test-v2",
        ] {
            assert!(is_legacy_build_entry(legacy), "expected legacy: {legacy}");
        }
        for active_or_other in [
            shiki_compiler::incremental::CACHE_DIR,
            shiki_compiler::runtime_cache::RUNTIME_CACHE_DIR,
            shiki_compiler::runtime_cache::RUNTIME_LOCKS_DIR,
            crate::testing::CACHE_DIR,
            "git",
            "runtime-v",
            "cargo-v1-backup",
            "custom-user-dir",
        ] {
            assert!(
                !is_legacy_build_entry(active_or_other),
                "must not classify as legacy: {active_or_other}"
            );
        }
        assert!(is_legacy_test_entry("test-v0"));
        assert!(!is_legacy_test_entry(crate::testing::CACHE_DIR));
        assert!(!is_legacy_test_entry("cargo-v1"));
    }

    #[test]
    fn inspect_and_clean_handle_missing_and_readonly_files() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("cache");
        let missing = CacheTarget {
            name: "incremental".into(),
            scope: Scope::Global,
            checked_components: vec![base.clone(), base.join("stage2-v1")],
            path: base.join("stage2-v1"),
            prune_empty_parent: None,
        };
        let stats = inspect_target(&missing);
        assert!(!stats.exists);
        assert_eq!(stats.bytes, 0);
        assert_eq!(stats.entries, 0);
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

        let git_target = CacheTarget {
            name: "git".into(),
            scope: Scope::Global,
            checked_components: vec![base.clone(), base.join("git")],
            path: base.join("git"),
            prune_empty_parent: None,
        };
        let stats = inspect_target(&git_target);
        assert!(stats.exists);
        assert_eq!(stats.entries, 1);
        assert_eq!(stats.bytes, 20);

        let outcome = safe_remove_target(&git_target);
        assert!(outcome.removed, "{:?}", outcome.errors);
        assert_eq!(outcome.reclaimed_bytes, 20);
        assert_eq!(outcome.removed_entries, 1);
        assert!(!base.join("git").exists());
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
        let root_target = CacheTarget {
            name: "incremental".into(),
            scope: Scope::Global,
            checked_components: vec![base.clone(), link_root.clone()],
            path: link_root.clone(),
            prune_empty_parent: None,
        };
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
        let interior_target = CacheTarget {
            name: "runtime".into(),
            scope: Scope::Global,
            checked_components: vec![base.clone(), real_dir.clone()],
            path: real_dir.clone(),
            prune_empty_parent: None,
        };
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
