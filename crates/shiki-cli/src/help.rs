//! Structured CLI help metadata and rendering (single source of truth).
use std::collections::BTreeSet;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Category {
    Development,
    Verification,
    Packages,
    Interop,
    Tools,
}

impl Category {
    pub(crate) const ALL: &'static [Self] = &[
        Self::Development,
        Self::Verification,
        Self::Packages,
        Self::Interop,
        Self::Tools,
    ];

    pub(crate) const fn heading(self) -> &'static str {
        match self {
            Self::Development => "Development",
            Self::Verification => "Verification & Diagnostics",
            Self::Packages => "Packages & Workspaces",
            Self::Interop => "Interop, Plots & Notebooks",
            Self::Tools => "IDE, Guidance & Maintenance",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct OptionSpec {
    pub(crate) flags: &'static str,
    pub(crate) description: &'static str,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ExtraSection {
    pub(crate) heading: &'static str,
    pub(crate) body: &'static str,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct CommandSpec {
    pub(crate) name: &'static str,
    pub(crate) category: Category,
    pub(crate) summary: &'static str,
    pub(crate) description: &'static str,
    pub(crate) usage: &'static [&'static str],
    pub(crate) options: &'static [OptionSpec],
    pub(crate) examples: &'static [&'static str],
    pub(crate) extra: &'static [ExtraSection],
}

/// Global options accepted before `<COMMAND>` (or standalone).
pub(crate) const GLOBAL_OPTIONS: &[OptionSpec] = &[
    OptionSpec {
        flags: "-h, --help",
        description: "Show this overview (`shiki help --all` for full synopsis)",
    },
    OptionSpec {
        flags: "-V, --version",
        description: "Print version (-v/--verbose, --format json, --json)",
    },
    OptionSpec {
        flags: "--frontend stage0",
        description: "Force the Stage 0 fallback frontend",
    },
];

/// Shared command options passed after `<COMMAND>` across many subcommands.
pub(crate) const COMMON_COMMAND_OPTIONS: &[OptionSpec] = &[
    OptionSpec {
        flags: "--format json, --json",
        description: "Emit machine-readable JSON output",
    },
    OptionSpec {
        flags: "--policy FILE",
        description: "Apply a capability policy file",
    },
    OptionSpec {
        flags: "--no-cache",
        description: "Bypass incremental cache (check/run/test/build/bench/lsp)",
    },
];

/// Version invocation line included in `shiki -h` and `shiki help --all`.
pub(crate) const VERSION_USAGE: &str = "shiki -V|--version [-v|--verbose] [--format json|--json]";

/// Internal or handoff long options parsed in `main.rs` that are not shown in
/// user-facing help output, kept registered for option validation and doc sync.
pub(crate) const EXTRA_PARSED_OPTIONS: &[&str] = &["--emit"];

/// Structured single source of truth for every `shiki` subcommand.
pub(crate) const COMMAND_SPECS: &[CommandSpec] = &[
    // ── Development ──────────────────────────────────────────────────────
    CommandSpec {
        name: "run",
        category: Category::Development,
        summary: "Compile and execute a Shiki program or package",
        description: "Check, compile, and execute a Shiki source file or package. Arguments after `--` are passed to the program.",
        usage: &[
            "shiki run [file.shiki|directory] [--no-dbg] [--policy FILE] [--stdin | --watch] [-- ARG...]",
            "shiki run [file.shiki|directory] [--target interpreter|jit|wasm|wasip2|wasm-gc|native|gpu|js] [--webgpu] [--timeout-ms N]",
            "shiki run [file.shiki|directory] [--profile typed|checked] [--pipeline auto|core|legacy] [--format json]",
            "shiki run -p|--package NAME [directory] [-- ARG...]",
        ],
        options: &[
            OptionSpec {
                flags: "-p, --package NAME",
                description: "Run one member of the current workspace",
            },
            OptionSpec {
                flags: "--target TARGET",
                description: "Execution backend (interpreter, jit, wasm, wasip2, wasm-gc, native, gpu, js)",
            },
            OptionSpec {
                flags: "--webgpu",
                description: "Enable WebGPU execution (--target js|wasm-gc)",
            },
            OptionSpec {
                flags: "--pipeline MODE",
                description: "Compilation pipeline (auto, core, legacy). JavaScript accepts auto and core.",
            },
            OptionSpec {
                flags: "--profile LEVEL",
                description: "Checking profile (typed, checked)",
            },
            OptionSpec {
                flags: "--policy FILE",
                description: "Capability policy JSON file",
            },
            OptionSpec {
                flags: "--stdin",
                description: "Allow the executed program to read standard input (interpreter target only)",
            },
            OptionSpec {
                flags: "--watch",
                description: "Re-run automatically when source files change",
            },
            OptionSpec {
                flags: "--timeout-ms N",
                description: "Execution timeout in milliseconds (--target wasip2)",
            },
            OptionSpec {
                flags: "--no-dbg",
                description: "Suppress dbg!(...) output",
            },
            OptionSpec {
                flags: "--format json, --json",
                description: "Emit machine-readable JSON diagnostics",
            },
            OptionSpec {
                flags: "--no-cache",
                description: "Bypass incremental build/analysis cache",
            },
            OptionSpec {
                flags: "--cache-report[=json]",
                description: "Report Stage 2 incremental cache statistics",
            },
            OptionSpec {
                flags: "--locked",
                description: "Require shiki.lock to be up to date",
            },
            OptionSpec {
                flags: "--offline",
                description: "Do not access network or external registries",
            },
            OptionSpec {
                flags: "--registry DIR",
                description: "Use local package registry directory",
            },
        ],
        examples: &[
            "shiki run src/main.shiki",
            "shiki run app.shiki --target native -- arg1 arg2",
            "shiki run app.shiki --policy policy.json --watch",
        ],
        extra: &[],
    },
    CommandSpec {
        name: "check",
        category: Category::Development,
        summary: "Type-, effect-, contract-, and policy-check sources",
        description: "Statically check types, effects, contracts, and capability policies on a file, directory, package, or workspace without running code.",
        usage: &[
            "shiki check [file.shiki|directory] [--all] [--watch] [--policy FILE] [--profile typed|checked] [--format json]",
            "shiki check [file.shiki|directory] --profile verified|strict [--proof-terms] [--emit-certificate | --certificate FILE] [--format json]",
            "shiki check FILE --profile verified|strict --proof-terms --trust kernel|checked|solver [--solver z3|cvc5|z3,cvc5] [--timeout-ms N]",
        ],
        options: &[
            OptionSpec {
                flags: "--all",
                description: "Check all files including tests and auxiliary modules",
            },
            OptionSpec {
                flags: "--watch",
                description: "Re-check automatically when source files change",
            },
            OptionSpec {
                flags: "--policy FILE",
                description: "Validate against capability policy JSON file",
            },
            OptionSpec {
                flags: "--profile LEVEL",
                description: "Checking profile (typed, checked, verified, strict)",
            },
            OptionSpec {
                flags: "--proof-terms",
                description: "Check verification conditions with proof terms (verified|strict)",
            },
            OptionSpec {
                flags: "--emit-certificate",
                description: "Emit a verifiable proof certificate (verified|strict)",
            },
            OptionSpec {
                flags: "--certificate FILE",
                description: "Independently replay a proof certificate (verified|strict)",
            },
            OptionSpec {
                flags: "--trust LEVEL",
                description: "Minimum proof evidence level (kernel, checked, solver)",
            },
            OptionSpec {
                flags: "--solver LIST",
                description: "SMT solver(s) for proof terms (z3, cvc5, z3,cvc5)",
            },
            OptionSpec {
                flags: "--timeout-ms N",
                description: "SMT solver timeout in milliseconds",
            },
            OptionSpec {
                flags: "--format json, --json",
                description: "Emit machine-readable JSON diagnostics",
            },
            OptionSpec {
                flags: "--no-cache",
                description: "Bypass incremental analysis cache",
            },
            OptionSpec {
                flags: "--cache-report[=json]",
                description: "Report Stage 2 incremental cache statistics",
            },
            OptionSpec {
                flags: "--workspace",
                description: "Check all members of the current workspace",
            },
            OptionSpec {
                flags: "-p, --package NAME",
                description: "Check specific workspace member(s)",
            },
            OptionSpec {
                flags: "--locked",
                description: "Require shiki.lock to be up to date",
            },
            OptionSpec {
                flags: "--offline",
                description: "Do not access network or external registries",
            },
            OptionSpec {
                flags: "--registry DIR",
                description: "Use local package registry directory",
            },
        ],
        examples: &[
            "shiki check",
            "shiki check src/main.shiki --profile verified --format json",
            "shiki check --workspace",
        ],
        extra: &[],
    },
    CommandSpec {
        name: "build",
        category: Category::Development,
        summary: "Compile to native, Wasm, WASI, JS, WIT, or FFI targets",
        description: "Compile a Shiki file, directory, package, or workspace to an executable, Wasm/WASI component, JavaScript/TypeScript module, or FFI library.",
        usage: &[
            "shiki build [file.shiki|directory] [--no-dbg] [--target wasm|wasip2|wasm-gc|native|gpu|js|wit|component|browser|core-ir] [--profile typed|checked] [--pipeline auto|core|legacy] [-o FILE]",
            "shiki build [file.shiki|directory] --target component --wit FILE.wit|directory [--world NAME] [--policy FILE] [-o FILE]",
            "shiki build [file.shiki|directory] --target native [--release] [-o FILE]",
            "shiki build [file.shiki|directory] --target native|wasm --explain [-o FILE]",
            "shiki build [file.shiki|directory] --target js|wasm-gc --webgpu [-o FILE]",
            "shiki build [file.shiki|directory] --target js [--minify] [-o FILE]",
            "shiki build [file.shiki|directory] --target js --bindings typescript -o DIR [--minify]",
            "shiki build [file.shiki|directory] [--target native] --bindings python|rust|csharp [-o FILE]",
        ],
        options: &[
            OptionSpec {
                flags: "--target TARGET",
                description: "Output target (wasm, wasip2, wasm-gc, native, gpu, js, wit, component, browser, core-ir)",
            },
            OptionSpec {
                flags: "-o FILE",
                description: "Output file or directory path (required with --bindings typescript)",
            },
            OptionSpec {
                flags: "--release",
                description: "Enable release optimizations (--target native)",
            },
            OptionSpec {
                flags: "--minify",
                description: "Leave comments and unneeded whitespace out of the module (--target js)",
            },
            OptionSpec {
                flags: "--explain",
                description: "Print notes: the code generator used (SHK-B004), updates that copy (SHK-B005) and checks of refined types (SHK-B008) (--target native or wasm)",
            },
            OptionSpec {
                flags: "--webgpu",
                description: "Enable WebGPU code generation (--target js|wasm-gc)",
            },
            OptionSpec {
                flags: "--bindings LANG",
                description: "Generate bindings (typescript with --target js -o DIR; python, rust, csharp with native)",
            },
            OptionSpec {
                flags: "--wit PATH",
                description: "WIT file or directory (--target component)",
            },
            OptionSpec {
                flags: "--world NAME",
                description: "WIT world name (--target component)",
            },
            OptionSpec {
                flags: "--policy FILE",
                description: "Capability policy JSON file",
            },
            OptionSpec {
                flags: "--profile LEVEL",
                description: "Checking profile (typed, checked)",
            },
            OptionSpec {
                flags: "--pipeline MODE",
                description: "Compilation pipeline (auto, core, legacy). JavaScript accepts auto and core.",
            },
            OptionSpec {
                flags: "--no-dbg",
                description: "Suppress dbg!(...) output",
            },
            OptionSpec {
                flags: "--format json, --json",
                description: "Emit machine-readable JSON diagnostics and artifact metadata",
            },
            OptionSpec {
                flags: "--no-cache",
                description: "Bypass incremental build cache",
            },
            OptionSpec {
                flags: "--workspace",
                description: "Build all members of the current workspace",
            },
            OptionSpec {
                flags: "-p, --package NAME",
                description: "Build specific workspace member(s)",
            },
            OptionSpec {
                flags: "--locked",
                description: "Require shiki.lock to be up to date",
            },
            OptionSpec {
                flags: "--offline",
                description: "Do not access network or external registries",
            },
            OptionSpec {
                flags: "--registry DIR",
                description: "Use local package registry directory",
            },
        ],
        examples: &[
            "shiki build src/main.shiki --target native --release -o app",
            "shiki build app.shiki --target wasm-gc -o app.wasm",
            "shiki build lib.shiki --target js --bindings typescript -o dist",
        ],
        extra: &[],
    },
    CommandSpec {
        name: "test",
        category: Category::Development,
        summary: "Run tests with filters, snapshots, watch, and JUnit/LCOV",
        description: "Discover and execute `@test` functions in a file, directory, package, or workspace.",
        usage: &[
            "shiki test [file.shiki|directory] [--no-dbg] [--filter TEXT] [--list] [--failed] [-u|--update-snapshots] [--timeout-ms N] [--watch] [--coverage-lcov FILE] [--junit FILE] [--no-capture] [--policy FILE] [--format json]",
            "shiki test [file.shiki|directory] --target jit [--pipeline auto|core] [--profile typed|checked]",
            "shiki test [file.shiki|directory] --profile typed|checked",
        ],
        options: &[
            OptionSpec {
                flags: "--filter TEXT",
                description: "Run only tests whose name contains TEXT",
            },
            OptionSpec {
                flags: "--list",
                description: "List discovered tests without executing them",
            },
            OptionSpec {
                flags: "--failed",
                description: "Re-run only tests that failed in the previous run",
            },
            OptionSpec {
                flags: "-u, --update-snapshots",
                description: "Update stored snapshot expectations",
            },
            OptionSpec {
                flags: "--watch",
                description: "Re-run tests automatically when source files change",
            },
            OptionSpec {
                flags: "--timeout-ms N",
                description: "Per-test timeout in milliseconds",
            },
            OptionSpec {
                flags: "--policy FILE",
                description: "Grant host operations to the tests, on the interpreter; all are denied without it",
            },
            OptionSpec {
                flags: "--no-capture",
                description: "Stream test output directly without capturing",
            },
            OptionSpec {
                flags: "--no-dbg",
                description: "Suppress dbg!(...) output",
            },
            OptionSpec {
                flags: "--target TARGET",
                description: "Execution backend (jit)",
            },
            OptionSpec {
                flags: "--pipeline MODE",
                description: "Compilation pipeline with --target jit (auto, core)",
            },
            OptionSpec {
                flags: "--profile LEVEL",
                description: "Checking profile (typed, checked)",
            },
            OptionSpec {
                flags: "--junit FILE",
                description: "Write JUnit XML report to FILE",
            },
            OptionSpec {
                flags: "--coverage-lcov FILE",
                description: "Write LCOV coverage report (with --frontend stage0)",
            },
            OptionSpec {
                flags: "--format json, --json",
                description: "Emit machine-readable JSON test results",
            },
            OptionSpec {
                flags: "--no-cache",
                description: "Bypass incremental analysis cache",
            },
            OptionSpec {
                flags: "--cache-report[=json]",
                description: "Report Stage 2 incremental cache statistics",
            },
            OptionSpec {
                flags: "--workspace",
                description: "Test all members of the current workspace",
            },
            OptionSpec {
                flags: "-p, --package NAME",
                description: "Test specific workspace member(s)",
            },
            OptionSpec {
                flags: "--locked",
                description: "Require shiki.lock to be up to date",
            },
            OptionSpec {
                flags: "--offline",
                description: "Do not access network or external registries",
            },
            OptionSpec {
                flags: "--registry DIR",
                description: "Use local package registry directory",
            },
        ],
        examples: &[
            "shiki test",
            "shiki test --filter parser --no-capture",
            "shiki test tests/foo.shiki",
            "shiki test src/bar.shiki",
            "shiki test tests/ --junit report.xml",
        ],
        extra: &[ExtraSection {
            heading: "Paths inside a package",
            body: "  A file or directory inside a package uses the enclosing shiki.toml and its\n  dependencies. Only tests under that path run. Without a path, or with the\n  package directory, all tests in src/ and tests/ run. If the manifest cannot be\n  used, a file without imports runs on its own. Other paths report the error.",
        }],
    },
    CommandSpec {
        name: "fmt",
        category: Category::Development,
        summary: "Format Shiki source files canonically",
        description: "Format a file, directory, package, workspace, or standard input (`-`) in canonical Shiki style.",
        usage: &[
            "shiki fmt [--check | --stdout] [file.shiki|directory|-]",
            "shiki fmt [--check] [--workspace | -p|--package NAME]",
        ],
        options: &[
            OptionSpec {
                flags: "--check",
                description: "Check formatting without modifying files (exit non-zero on diff)",
            },
            OptionSpec {
                flags: "--stdout",
                description: "Write formatted source to standard output",
            },
            OptionSpec {
                flags: "--format json, --json",
                description: "Emit machine-readable JSON diagnostics",
            },
            OptionSpec {
                flags: "--workspace",
                description: "Format all members of the current workspace",
            },
            OptionSpec {
                flags: "-p, --package NAME",
                description: "Format specific workspace member(s)",
            },
            OptionSpec {
                flags: "--locked",
                description: "Require shiki.lock to be up to date",
            },
            OptionSpec {
                flags: "--offline",
                description: "Do not access network or external registries",
            },
            OptionSpec {
                flags: "--registry DIR",
                description: "Use local package registry directory",
            },
        ],
        examples: &[
            "shiki fmt",
            "shiki fmt --check --workspace",
            "shiki fmt --stdout src/main.shiki",
        ],
        extra: &[],
    },
    CommandSpec {
        name: "lint",
        category: Category::Development,
        summary: "Run static lint rules with optional safe auto-fixes",
        description: "Run static lint checks (`SHK-W*`) honoring `// shiki-allow` and `[lint]` severities, with optional safe auto-fixes.",
        usage: &[
            "shiki lint [file.shiki|directory] [--fix] [--deny-warnings] [--format json]",
            "shiki lint [--fix] [--deny-warnings] [--workspace | -p|--package NAME] [--format json]",
        ],
        options: &[
            OptionSpec {
                flags: "--fix",
                description: "Apply safe automatic fixes in place",
            },
            OptionSpec {
                flags: "--deny-warnings",
                description: "Exit with 1 for every warning, also a formatting difference (SHK-W002)",
            },
            OptionSpec {
                flags: "--format json, --json",
                description: "Emit machine-readable JSON diagnostics",
            },
            OptionSpec {
                flags: "--workspace",
                description: "Lint all members of the current workspace",
            },
            OptionSpec {
                flags: "-p, --package NAME",
                description: "Lint specific workspace member(s)",
            },
            OptionSpec {
                flags: "--locked",
                description: "Require shiki.lock to be up to date",
            },
            OptionSpec {
                flags: "--offline",
                description: "Do not access network or external registries",
            },
            OptionSpec {
                flags: "--registry DIR",
                description: "Use local package registry directory",
            },
        ],
        examples: &[
            "shiki lint src/main.shiki",
            "shiki lint --fix",
            "shiki lint --workspace --format json",
        ],
        extra: &[],
    },
    CommandSpec {
        name: "doc",
        category: Category::Development,
        summary: "Generate Markdown or JSON API documentation",
        description: "Generate API documentation for public declarations, traits, effects, and contracts in a file, package, workspace, or `std.*` module.",
        usage: &[
            "shiki doc [file.shiki|directory|std.module] [--format json]",
            "shiki doc [--workspace | -p|--package NAME] [--format json]",
        ],
        options: &[
            OptionSpec {
                flags: "--format json, --json",
                description: "Emit structured JSON API documentation",
            },
            OptionSpec {
                flags: "--workspace",
                description: "Document all members of the current workspace",
            },
            OptionSpec {
                flags: "-p, --package NAME",
                description: "Document specific workspace member(s)",
            },
            OptionSpec {
                flags: "--locked",
                description: "Require shiki.lock to be up to date",
            },
            OptionSpec {
                flags: "--offline",
                description: "Do not access network or external registries",
            },
            OptionSpec {
                flags: "--registry DIR",
                description: "Use local package registry directory",
            },
        ],
        examples: &[
            "shiki doc std.linalg",
            "shiki doc src/lib.shiki --format json",
        ],
        extra: &[],
    },
    CommandSpec {
        name: "show",
        category: Category::Development,
        summary: "Inspect a type, function, method, or trait and its impls",
        description: "Look up a symbol's signature, location, documentation, and optionally its checked implementations.",
        usage: &["shiki show NAME [--impls] [--json | --format json]"],
        options: &[
            OptionSpec {
                flags: "--impls",
                description: "List checked implementations for a type or trait",
            },
            OptionSpec {
                flags: "--format json, --json",
                description: "Emit schema v1 JSON output",
            },
        ],
        examples: &[
            "shiki show std.linalg.solve",
            "shiki show Array.map",
            "shiki show MyType --impls --json",
        ],
        extra: &[],
    },
    CommandSpec {
        name: "bench",
        category: Category::Development,
        summary: "Run @bench benchmarks and check Native @budget limits",
        description: "Measure mean, median, p95, and throughput for `@bench` functions or built-in benchmark suites across execution targets.",
        usage: &[
            "shiki bench [file.shiki|directory] [--no-dbg] [--filter TEXT] [--warmup N] [--iterations N] [--target TARGETS] [--pipeline auto|core] [--baseline FILE.json] [--policy FILE] [--check-budget] [--json | --format text|json]",
            "shiki bench --suite arrays [--no-dbg] [--iterations N] [--json | --format text|json]",
        ],
        options: &[
            OptionSpec {
                flags: "--suite NAME",
                description: "Run a built-in benchmark suite (arrays; cannot combine with file, --filter, --warmup, --target, --baseline, or --check-budget)",
            },
            OptionSpec {
                flags: "--filter TEXT",
                description: "Run only benchmarks whose name contains TEXT",
            },
            OptionSpec {
                flags: "--warmup N",
                description: "Number of warmup iterations",
            },
            OptionSpec {
                flags: "--iterations N",
                description: "Number of measured iterations",
            },
            OptionSpec {
                flags: "--target LIST",
                description: "Comma-separated targets (cpu, gpu, interpreter, jit, native, wasm, wasip2, wasm-gc, js)",
            },
            OptionSpec {
                flags: "--pipeline MODE",
                description: "Select auto or core when the target list includes js",
            },
            OptionSpec {
                flags: "--baseline FILE.json",
                description: "Compare results against a saved JSON baseline",
            },
            OptionSpec {
                flags: "--check-budget",
                description: "Validate Native @budget limits (Native @bench only)",
            },
            OptionSpec {
                flags: "--policy FILE",
                description: "Capability policy JSON file",
            },
            OptionSpec {
                flags: "--no-dbg",
                description: "Suppress dbg!(...) output",
            },
            OptionSpec {
                flags: "--json",
                description: "Emit machine-readable JSON benchmark report",
            },
            OptionSpec {
                flags: "--format MODE",
                description: "Output format (text, json)",
            },
            OptionSpec {
                flags: "--no-cache",
                description: "Bypass incremental build/analysis cache",
            },
        ],
        examples: &[
            "shiki bench benches/sort.shiki --target native",
            "shiki bench --suite arrays --iterations 20 --json",
            "shiki bench benches/hot.shiki --target native --check-budget",
        ],
        extra: &[],
    },
    // ── Verification & Diagnostics ───────────────────────────────────────
    CommandSpec {
        name: "prove",
        category: Category::Verification,
        summary: "Verify contracts with SMT solvers and proof certificates",
        description: "Generate verification conditions from contracts and verify them via Z3/cvc5, proof certificates, or Lean 4 export.",
        usage: &[
            "shiki prove [file.shiki|directory] [--timeout-ms N] [--format json]",
            "shiki prove [file.shiki|directory] --profile verified|strict [--proof-terms] [--emit-certificate | --certificate FILE]",
            "shiki prove FILE --proof-terms [--certificate FILE] --emit-lean",
            "shiki prove FILE --proof-terms --trust kernel|checked|solver [--solver z3|cvc5|z3,cvc5] [--timeout-ms N]",
        ],
        options: &[
            OptionSpec {
                flags: "--profile LEVEL",
                description: "Verification profile (verified, strict)",
            },
            OptionSpec {
                flags: "--proof-terms",
                description: "Check verification conditions with proof terms",
            },
            OptionSpec {
                flags: "--emit-certificate",
                description: "Emit a verifiable proof certificate",
            },
            OptionSpec {
                flags: "--certificate FILE",
                description: "Independently replay a proof certificate",
            },
            OptionSpec {
                flags: "--emit-lean",
                description: "Export verification conditions and proof terms for Lean 4",
            },
            OptionSpec {
                flags: "--trust LEVEL",
                description: "Minimum proof evidence level (kernel, checked, solver)",
            },
            OptionSpec {
                flags: "--solver LIST",
                description: "SMT solver(s) to invoke (z3, cvc5, z3,cvc5)",
            },
            OptionSpec {
                flags: "--timeout-ms N",
                description: "Solver timeout in milliseconds",
            },
            OptionSpec {
                flags: "--format json, --json",
                description: "Emit machine-readable JSON verification output",
            },
            OptionSpec {
                flags: "--locked",
                description: "Require shiki.lock to be up to date",
            },
            OptionSpec {
                flags: "--offline",
                description: "Do not access network or external registries",
            },
            OptionSpec {
                flags: "--registry DIR",
                description: "Use local package registry directory",
            },
        ],
        examples: &[
            "shiki prove src/math.shiki",
            "shiki prove src/math.shiki --proof-terms --emit-certificate",
            "shiki prove src/math.shiki --proof-terms --trust solver --solver z3",
        ],
        extra: &[],
    },
    CommandSpec {
        name: "policy",
        category: Category::Verification,
        summary: "Inspect required capabilities and validate policy files",
        description: "Statically inspect capabilities required by a program (`explain`) or validate a policy file against target-specific rules (`check`). `bundle` writes a policy together with the SQL statements of the libraries in its `statements_from`, for programs that run without their packages.",
        usage: &[
            "shiki policy explain [file.shiki|directory] [--json | --format json]",
            "shiki policy check [file.shiki|directory] --policy FILE [--target interpreter|native|wasm|wasm-gc|wasip2] [--json | --format json]",
            "shiki policy bundle --policy FILE [-o FILE]",
        ],
        options: &[
            OptionSpec {
                flags: "--policy FILE",
                description: "Capability policy JSON file to validate (`policy check`) or to complete (`policy bundle`)",
            },
            OptionSpec {
                flags: "-o FILE",
                description: "Write the complete policy to FILE instead of standard output (`policy bundle`)",
            },
            OptionSpec {
                flags: "--target TARGET",
                description: "Target validator (interpreter, native, wasm, wasm-gc, wasip2)",
            },
            OptionSpec {
                flags: "--json",
                description: "Emit machine-readable JSON output",
            },
            OptionSpec {
                flags: "--format json",
                description: "Emit machine-readable JSON output",
            },
            OptionSpec {
                flags: "--locked",
                description: "Require shiki.lock to be up to date",
            },
            OptionSpec {
                flags: "--offline",
                description: "Do not access network or external registries",
            },
            OptionSpec {
                flags: "--registry DIR",
                description: "Use local package registry directory",
            },
        ],
        examples: &[
            "shiki policy explain src/main.shiki",
            "shiki policy check src/main.shiki --policy policy.json --target native",
            "shiki policy bundle --policy policy.json -o policy.bundle.json",
        ],
        extra: &[],
    },
    CommandSpec {
        name: "debug",
        category: Category::Verification,
        summary: "Run the step debugger with breakpoints and step limits",
        description: "Execute a Shiki program under the step debugger with line breakpoints, step budgets, or interactive stepping.",
        usage: &[
            "shiki debug [file.shiki|directory] [--break LINE] [--steps N] [--format json]",
            "shiki debug [file.shiki|directory] [--break LINE] [--steps N] --interactive",
        ],
        options: &[
            OptionSpec {
                flags: "--break LINE",
                description: "Pause execution at source line LINE",
            },
            OptionSpec {
                flags: "--steps N",
                description: "Stop after N steps and exit with 0 (without it, SHK-D001 after 10000)",
            },
            OptionSpec {
                flags: "--interactive",
                description: "Start an interactive step-debugging session (cannot combine with --format json)",
            },
            OptionSpec {
                flags: "--format json, --json",
                description: "Emit machine-readable JSON debug trace (cannot combine with --interactive)",
            },
        ],
        examples: &[
            "shiki debug src/main.shiki --break 12 --interactive",
            "shiki debug src/main.shiki --steps 500 --format json",
        ],
        extra: &[],
    },
    CommandSpec {
        name: "fuzz",
        category: Category::Verification,
        summary: "Fuzz parser recovery and source spans",
        description: "Run deterministic fuzzing over parser recovery and source-span invariants.",
        usage: &["shiki fuzz [file.shiki|directory] [--seed N] [--iterations N] [--format json]"],
        options: &[
            OptionSpec {
                flags: "--seed N",
                description: "Deterministic PRNG seed",
            },
            OptionSpec {
                flags: "--iterations N",
                description: "Number of fuzzing iterations",
            },
            OptionSpec {
                flags: "--format json, --json",
                description: "Emit machine-readable JSON fuzzing report",
            },
        ],
        examples: &["shiki fuzz src/main.shiki --seed 42 --iterations 200"],
        extra: &[],
    },
    CommandSpec {
        name: "profile",
        category: Category::Verification,
        summary: "Profile execution time and heap allocations",
        description: "Execute a Shiki file or package and report per-function runtime and heap allocation metrics.",
        usage: &["shiki profile [file.shiki|directory] [--policy FILE] [--loops] [--format json]"],
        options: &[
            OptionSpec {
                flags: "--loops",
                description: "Show loop sites, routes, iterations, inclusive/self time and allocations",
            },
            OptionSpec {
                flags: "--format json, --json",
                description: "Emit JSON (default without --loops, otherwise text)",
            },
            OptionSpec {
                flags: "--policy FILE",
                description: "Capability policy JSON file",
            },
            OptionSpec {
                flags: "--locked",
                description: "Require shiki.lock to be up to date",
            },
            OptionSpec {
                flags: "--offline",
                description: "Do not access network or external registries",
            },
            OptionSpec {
                flags: "--registry DIR",
                description: "Use local package registry directory",
            },
        ],
        examples: &[
            "shiki profile src/main.shiki",
            "shiki profile src/main.shiki --loops --format=json",
            "shiki profile . --policy policy.json",
        ],
        extra: &[],
    },
    CommandSpec {
        name: "science",
        category: Category::Verification,
        summary: "Measure numerical accuracy across tensor operations",
        description: "Run the built-in scientific computing numerical error suite on CPU or GPU.",
        usage: &["shiki science [--seed N] [--target cpu|gpu] [--format json]"],
        options: &[
            OptionSpec {
                flags: "--seed N",
                description: "Deterministic PRNG seed",
            },
            OptionSpec {
                flags: "--target TARGET",
                description: "Execution device (cpu, gpu)",
            },
            OptionSpec {
                flags: "--format json, --json",
                description: "Emit machine-readable JSON accuracy report",
            },
        ],
        examples: &[
            "shiki science --target cpu",
            "shiki science --seed 7 --format json",
        ],
        extra: &[],
    },
    CommandSpec {
        name: "kernel",
        category: Category::Verification,
        summary: "Check dependent equality proofs and certificates",
        description: "Run the dependent equality proof kernel on a file, optionally emitting or replaying a JSON certificate.",
        usage: &["shiki kernel FILE [--emit-certificate | --certificate JSON] [--format json]"],
        options: &[
            OptionSpec {
                flags: "--emit-certificate",
                description: "Emit a JSON proof certificate",
            },
            OptionSpec {
                flags: "--certificate JSON",
                description: "Replay and verify an existing JSON certificate",
            },
            OptionSpec {
                flags: "--format json, --json",
                description: "Emit machine-readable JSON output",
            },
        ],
        examples: &[
            "shiki kernel proof.shiki --emit-certificate",
            "shiki kernel proof.shiki --certificate cert.json",
        ],
        extra: &[],
    },
    CommandSpec {
        name: "model",
        category: Category::Verification,
        summary: "Run the finite-state machine model checker",
        description: "Explore reachable states and verify safety invariants for a finite-state machine JSON specification.",
        usage: &["shiki model MACHINE.json [--format json]"],
        options: &[OptionSpec {
            flags: "--format json, --json",
            description: "Report errors as JSON too (the result is always JSON)",
        }],
        examples: &["shiki model protocol.json"],
        extra: &[ExtraSection {
            heading: "MACHINE.json",
            body: "  {\n    \"schemaVersion\": 1,\n    \"states\": [\"draft\", \"review\", \"published\", \"withdrawn\"],\n    \"initial\": \"draft\",\n    \"transitions\": [[\"draft\", \"review\"], [\"review\", \"published\"]],\n    \"terminal\": [\"published\"],\n    \"forbidden\": [\"withdrawn\"],\n    \"temporal\": [{ \"op\": \"AF\", \"states\": [\"published\"] }]\n  }\n  Only temporal is optional. Its op is AG (always), AF (eventually) or AGAF\n  (always eventually). A transition may also be an object as in std.fsm:\n  { \"from\": \"draft\", \"event\": \"submit\", \"to\": \"review\" }. The event is ignored.",
        }],
    },
    CommandSpec {
        name: "explain",
        category: Category::Verification,
        summary: "Show detailed guidance for a SHK-* diagnostic code",
        description: "Display the cause, example, and fix guidance for a Shiki diagnostic code.",
        usage: &["shiki explain CODE [--format json]"],
        options: &[OptionSpec {
            flags: "--format json, --json",
            description: "Emit diagnostic explanation as JSON",
        }],
        examples: &[
            "shiki explain SHK-T001",
            "shiki explain SHK-E001 --format json",
        ],
        extra: &[],
    },
    // ── Packages & Workspaces ────────────────────────────────────────────
    CommandSpec {
        name: "new",
        category: Category::Packages,
        summary: "Create a new Shiki package in a new directory",
        description: "Create a new directory containing a `shiki.toml` manifest and starter binary or library source file.",
        usage: &["shiki new <directory> [--lib] [--name NAME]"],
        options: &[
            OptionSpec {
                flags: "--lib",
                description: "Create a library package (src/lib.shiki) instead of a binary",
            },
            OptionSpec {
                flags: "--name NAME",
                description: "Set package name in shiki.toml (defaults to directory name)",
            },
        ],
        examples: &["shiki new hello", "shiki new my-lib --lib --name my_lib"],
        extra: &[],
    },
    CommandSpec {
        name: "init",
        category: Category::Packages,
        summary: "Initialize a Shiki package in an existing directory",
        description: "Initialize a `shiki.toml` manifest in the current or specified directory without overwriting existing sources.",
        usage: &["shiki init [directory] [--lib] [--name NAME]"],
        options: &[
            OptionSpec {
                flags: "--lib",
                description: "Initialize as a library package",
            },
            OptionSpec {
                flags: "--name NAME",
                description: "Set package name in shiki.toml (defaults to directory name)",
            },
        ],
        examples: &["shiki init", "shiki init ./pkg --lib"],
        extra: &[],
    },
    CommandSpec {
        name: "add",
        category: Category::Packages,
        summary: "Add a path, registry, or Git dependency to shiki.toml",
        description: "Add a local path, versioned registry, or Git repository dependency under the specified alias in `shiki.toml`.",
        usage: &[
            "shiki add <alias> --path <directory>",
            "shiki add <alias> [--package <NAME>] --version <requirement> [--registry DIR] [--offline]",
            "shiki add <alias> --git <url> [--tag TAG | --rev SHA | --branch NAME | --version REQ] [--subdir PATH] [--offline]",
        ],
        options: &[
            OptionSpec {
                flags: "--path DIR",
                description: "Add a local directory path dependency",
            },
            OptionSpec {
                flags: "--package NAME",
                description: "Registry package name when different from <alias>",
            },
            OptionSpec {
                flags: "--version REQ",
                description: "Semantic version requirement (e.g. '^0.1')",
            },
            OptionSpec {
                flags: "--registry DIR",
                description: "Local package registry directory",
            },
            OptionSpec {
                flags: "--offline",
                description: "Do not access network or remote registries",
            },
            OptionSpec {
                flags: "--git URL",
                description: "Git repository URL",
            },
            OptionSpec {
                flags: "--tag TAG",
                description: "Pin Git dependency to a tag",
            },
            OptionSpec {
                flags: "--rev SHA",
                description: "Pin Git dependency to a commit SHA",
            },
            OptionSpec {
                flags: "--branch NAME",
                description: "Track a Git branch",
            },
            OptionSpec {
                flags: "--subdir PATH",
                description: "Subdirectory inside the Git repository",
            },
        ],
        examples: &[
            "shiki add util --path ../util",
            "shiki add math --version '^0.1' --registry ./registry",
            "shiki add core --git https://example.com/core.git --tag v1.0.0",
        ],
        extra: &[],
    },
    CommandSpec {
        name: "remove",
        category: Category::Packages,
        summary: "Remove a dependency from shiki.toml",
        description: "Remove a dependency alias from `shiki.toml`.",
        usage: &["shiki remove <alias>"],
        options: &[],
        examples: &["shiki remove util"],
        extra: &[],
    },
    CommandSpec {
        name: "lock",
        category: Category::Packages,
        summary: "Resolve and write shiki.lock",
        description: "Resolve package dependencies and write deterministic checksums and locked snapshots to `shiki.lock`.",
        usage: &["shiki lock [directory] [--registry DIR]"],
        options: &[OptionSpec {
            flags: "--registry DIR",
            description: "Local package registry directory",
        }],
        examples: &["shiki lock", "shiki lock . --registry ./registry"],
        extra: &[],
    },
    CommandSpec {
        name: "update",
        category: Category::Packages,
        summary: "Upgrade locked dependency versions",
        description: "Re-resolve compatible dependency versions and refresh `shiki.lock`.",
        usage: &["shiki update [directory] [--registry DIR]"],
        options: &[OptionSpec {
            flags: "--registry DIR",
            description: "Local package registry directory",
        }],
        examples: &["shiki update", "shiki update . --registry ./registry"],
        extra: &[],
    },
    CommandSpec {
        name: "publish",
        category: Category::Packages,
        summary: "Publish a package archive to a local registry",
        description: "Archive and publish the current or specified package to a local registry directory.",
        usage: &["shiki publish [directory] --registry DIR"],
        options: &[OptionSpec {
            flags: "--registry DIR",
            description: "Target local registry directory (required)",
        }],
        examples: &["shiki publish --registry ./registry"],
        extra: &[],
    },
    CommandSpec {
        name: "mirror",
        category: Category::Packages,
        summary: "Verify and mirror a signed package archive",
        description: "Download a package archive from an HTTPS registry base URL (ending in `/`), verify its Ed25519 signature, and mirror it into a local registry.",
        usage: &["shiki mirror URL NAME VERSION ED25519_HEX --registry DIR"],
        options: &[OptionSpec {
            flags: "--registry DIR",
            description: "Target local registry directory (required)",
        }],
        examples: &[
            "shiki mirror https://example.com/registry/ mypkg 0.1.0 <ED25519_HEX> --registry ./registry",
        ],
        extra: &[],
    },
    CommandSpec {
        name: "sbom",
        category: Category::Packages,
        summary: "Generate a CycloneDX software bill of materials",
        description: "Generate a CycloneDX JSON software bill of materials for the package and its resolved dependencies.",
        usage: &["shiki sbom [directory] [--offline] [--format json]"],
        options: &[
            OptionSpec {
                flags: "--locked",
                description: "Require shiki.lock to be up to date",
            },
            OptionSpec {
                flags: "--offline",
                description: "Do not access network or external registries",
            },
            OptionSpec {
                flags: "--registry DIR",
                description: "Local package registry directory",
            },
            OptionSpec {
                flags: "--format json, --json",
                description: "Report errors as JSON too (the bill of materials is always JSON)",
            },
        ],
        examples: &["shiki sbom", "shiki sbom . --offline"],
        extra: &[],
    },
    CommandSpec {
        name: "abi",
        category: Category::Packages,
        summary: "Inspect or verify ABI metadata and artifact hashes",
        description: "Report ABI and pipeline metadata, or verify a compiled artifact against recorded ABI 4 metadata.",
        usage: &["shiki abi [artifact --metadata FILE [--compatible]]"],
        options: &[
            OptionSpec {
                flags: "--metadata FILE",
                description: "ABI metadata JSON file to verify against",
            },
            OptionSpec {
                flags: "--compatible",
                description: "Accept earlier compatible same-major ABI 4 records",
            },
        ],
        examples: &[
            "shiki abi",
            "shiki abi dist/app.wasm --metadata dist/abi.json --compatible",
        ],
        extra: &[],
    },
    // ── Interop, Plots & Notebooks ───────────────────────────────────────
    CommandSpec {
        name: "plot",
        category: Category::Interop,
        summary: "Export a plot.publication figure to SVG/PDF/EPS/PNG/TIFF",
        description: "Run FILE.shiki with the default policy, or read standard input with -, and write its single plot.publication figure to a new file. The output of plot.show and plot.svg is not accepted.",
        usage: &["shiki plot FILE.shiki|- -o FILE.svg|pdf|eps|png|tiff [--dpi N] [--force]"],
        options: &[
            OptionSpec {
                flags: "-o FILE",
                description: "Output path. The extension selects the format; the file must not exist unless --force is given.",
            },
            OptionSpec {
                flags: "--dpi N",
                description: "Resolution for png and tiff, 72..2400 (default 600).",
            },
            OptionSpec {
                flags: "--force",
                description: "Replace an existing regular file at the output path.",
            },
        ],
        examples: &[
            "shiki plot figure.shiki -o figure.svg",
            "shiki plot figure.shiki -o figure.png --dpi 300 --force",
        ],
        extra: &[ExtraSection {
            heading: "External tools",
            body: "  svg              None.\n  pdf, eps, png    Inkscape 1.x as `inkscape` on PATH.\n  tiff             Inkscape 1.x, and ImageMagick as `convert` on PATH.",
        }],
    },
    CommandSpec {
        name: "wit-bindings",
        category: Category::Interop,
        summary: "Generate typed Shiki bindings from WIT definitions",
        description: "Generate typed Shiki wrapper functions from a WIT file or directory to stdout or a new `.shiki` file.",
        usage: &["shiki wit-bindings FILE.wit|directory [--world NAME] [-o FILE.shiki]"],
        options: &[
            OptionSpec {
                flags: "--world NAME",
                description: "Select WIT world when multiple worlds exist",
            },
            OptionSpec {
                flags: "-o FILE.shiki",
                description: "Write generated bindings to FILE.shiki instead of stdout",
            },
        ],
        examples: &[
            "shiki wit-bindings api.wit -o src/api.shiki",
            "shiki wit-bindings wit/ --world host",
        ],
        extra: &[],
    },
    CommandSpec {
        name: "wasm-gc-bundle",
        category: Category::Interop,
        summary: "Package a WasmGC module for browser or Worker deployment",
        description: "Package an emitted WasmGC `.wasm` file into a new directory with `main.wasm`, portable `host.mjs`, `fetch.mjs`, and `manifest.json`.",
        usage: &["shiki wasm-gc-bundle FILE.wasm -o NEW_DIRECTORY"],
        options: &[OptionSpec {
            flags: "-o NEW_DIRECTORY",
            description: "New output directory to create (required)",
        }],
        examples: &["shiki wasm-gc-bundle app.wasm -o dist/bundle"],
        extra: &[],
    },
    CommandSpec {
        name: "notebook",
        category: Category::Interop,
        summary: "Execute, export (HTML/ipynb), or serve reactive notebooks",
        description: "Execute reactive Shiki notebooks, export self-contained HTML or Jupyter `.ipynb`, run JSON-RPC stdio mode, or serve a local interactive web app.",
        usage: &[
            "shiki notebook FILE [--html | --ipynb] [-o FILE] [--modules FILE.json] [--policy FILE] [--approve NAME ...] [--timeout-ms N]",
            "shiki notebook --stdio",
            "shiki notebook serve FILE [--port N] [--app] [--policy FILE] [--approve NAME ...] [--modules FILE.json] [--timeout-ms N]",
        ],
        options: &[
            OptionSpec {
                flags: "--html",
                description: "Export as a self-contained HTML document",
            },
            OptionSpec {
                flags: "--ipynb",
                description: "Export as a Jupyter .ipynb notebook",
            },
            OptionSpec {
                flags: "-o FILE",
                description: "Output file path for exported notebook",
            },
            OptionSpec {
                flags: "--stdio",
                description: "Start JSON-RPC notebook protocol over stdio",
            },
            OptionSpec {
                flags: "--port N",
                description: "Local HTTP port for `notebook serve` (bound to 127.0.0.1)",
            },
            OptionSpec {
                flags: "--app",
                description: "Hide source cells in dashboard mode (`notebook serve`)",
            },
            OptionSpec {
                flags: "--modules FILE.json",
                description: "Additional module map JSON file",
            },
            OptionSpec {
                flags: "--policy FILE",
                description: "Capability policy JSON file",
            },
            OptionSpec {
                flags: "--approve NAME",
                description: "Pre-approve a named cell or capability",
            },
            OptionSpec {
                flags: "--timeout-ms N",
                description: "Cell execution timeout in milliseconds",
            },
        ],
        examples: &[
            "shiki notebook analysis.shiki --html -o report.html",
            "shiki notebook serve analysis.shiki --port 8080",
            "shiki notebook --stdio",
        ],
        extra: &[ExtraSection {
            heading: "Cells",
            body: "  Each function of the file is a cell. It has no parameters, and calls other\n  cells by name to use their values:\n\n    //! # Report\n    fn price() -> Int { 1200 }\n    fn total() -> Int { price() * 3 }\n\n  A //! line is Markdown. const, type and import declarations are shared by all\n  cells. Statements such as `let x = 1` outside a function are not allowed.",
        }],
    },
    CommandSpec {
        name: "compat",
        category: Category::Interop,
        summary: "Snapshot or diff Edition 2026 compatibility",
        description: "Emit an Edition 2026 compatibility snapshot or compare against a recorded baseline snapshot.",
        usage: &["shiki compat [--against FILE] [--format json]"],
        options: &[
            OptionSpec {
                flags: "--against FILE",
                description: "Compare against a baseline compatibility snapshot",
            },
            OptionSpec {
                flags: "--format json, --json",
                description: "Emit machine-readable JSON compatibility report",
            },
        ],
        examples: &[
            "shiki compat --format json",
            "shiki compat --against baseline.json",
        ],
        extra: &[],
    },
    // ── IDE, Guidance & Maintenance ──────────────────────────────────────
    CommandSpec {
        name: "repl",
        category: Category::Tools,
        summary: "Start the interactive Shiki REPL",
        description: "Launch an interactive Read-Eval-Print Loop supporting expressions, declarations, imports, and `:type` queries.",
        usage: &["shiki repl"],
        options: &[],
        examples: &["shiki repl"],
        extra: &[],
    },
    CommandSpec {
        name: "lsp",
        category: Category::Tools,
        summary: "Start the Language Server Protocol server",
        description: "Run the Shiki Language Server Protocol (LSP) server over standard I/O for editors and IDEs.",
        usage: &["shiki lsp [--stdio] [--no-cache]"],
        options: &[
            OptionSpec {
                flags: "--stdio",
                description: "Communicate over standard input/output (default)",
            },
            OptionSpec {
                flags: "--no-cache",
                description: "Bypass incremental analysis cache",
            },
        ],
        examples: &["shiki lsp", "shiki lsp --stdio"],
        extra: &[],
    },
    CommandSpec {
        name: "mcp",
        category: Category::Tools,
        summary: "Start the Model Context Protocol server over stdio",
        description: "Run the Shiki Model Context Protocol (MCP) server over standard I/O.",
        usage: &["shiki mcp [--stdio]"],
        options: &[OptionSpec {
            flags: "--stdio",
            description: "Communicate over standard input/output (default)",
        }],
        examples: &["shiki mcp --stdio"],
        extra: &[],
    },
    CommandSpec {
        name: "inspect",
        category: Category::Tools,
        summary: "Inspect typed holes (?name) and revisions in a file",
        description: "Report the typed holes (`?name`) of a Shiki source file with their positions and expected types, and the revisions that `shiki patch` needs.",
        usage: &["shiki inspect FILE [--format json]"],
        options: &[OptionSpec {
            flags: "--format json, --json",
            description: "Emit the result as JSON, the input for writing a PATCH.json",
        }],
        examples: &[
            "shiki inspect src/main.shiki",
            "shiki inspect src/main.shiki --format json",
        ],
        extra: &[],
    },
    CommandSpec {
        name: "patch",
        category: Category::Tools,
        summary: "Apply and re-check a JSON hole patch",
        description: "Fill every typed hole of a program from a JSON patch, check the result, and print it. The files are not changed.",
        usage: &["shiki patch FILE PATCH.json [--format json]"],
        options: &[OptionSpec {
            flags: "--format json, --json",
            description: "Emit the patched source and errors as JSON",
        }],
        examples: &["shiki patch src/main.shiki patch.json"],
        extra: &[
            ExtraSection {
                heading: "PATCH.json for a program without imports",
                body: "  {\n    \"schemaVersion\": 1,\n    \"revision\": \"sha256:...\",\n    \"hole\": \"factor\",\n    \"replacement\": \"2 + 1\"\n  }\n  The program has exactly one hole, here ?factor. Prints the patched source.",
            },
            ExtraSection {
                heading: "PATCH.json for several holes or files",
                body: "  {\n    \"schemaVersion\": 2,\n    \"revisions\": { \".\": \"sha256:...\", \"calc\": \"sha256:...\" },\n    \"edits\": [\n      { \"file\": \"calc\", \"startByte\": 41, \"hole\": \"factor\", \"replacement\": \"2\" }\n    ]\n  }\n  \".\" is FILE and other names are modules. Give one edit for every hole. Prints\n  JSON with the changed sources and the new revisions.",
            },
            ExtraSection {
                heading: "Values to copy",
                body: "  `shiki inspect FILE --format json` prints revision or revisions, and the file,\n  name (for \"hole\") and startByte of each hole. A revision is the SHA-256 of the\n  source, so a patch for older text is refused (SHK-H002). For a file\n  without imports, use its revision as \".\" of revisions, and \".\" as the file.",
            },
        ],
    },
    CommandSpec {
        name: "cache",
        category: Category::Tools,
        summary: "Inspect or clean build, dependency, and test caches",
        description: "Inspect cache paths and sizes (`info`), or remove build, legacy, dependency, and failed-test caches (`clean`).",
        usage: &[
            "shiki cache info [--format json]",
            "shiki cache clean [--build] [--legacy] [--deps] [--failed-tests] [--all] [--dry-run] [--format json]",
        ],
        options: &[
            OptionSpec {
                flags: "--build",
                description: "Clean incremental build/analysis cache (`cache clean`)",
            },
            OptionSpec {
                flags: "--legacy",
                description: "Clean legacy-generation cache entries (`cache clean`)",
            },
            OptionSpec {
                flags: "--deps",
                description: "Clean dependency caches (`cache clean`)",
            },
            OptionSpec {
                flags: "--failed-tests",
                description: "Clean saved failed-test state (`cache clean`)",
            },
            OptionSpec {
                flags: "--all",
                description: "Clean all cache categories including dependencies (`cache clean`)",
            },
            OptionSpec {
                flags: "--dry-run",
                description: "Preview deletions without removing files (`cache clean`)",
            },
            OptionSpec {
                flags: "--format json, --json",
                description: "Emit machine-readable JSON output",
            },
        ],
        examples: &[
            "shiki cache info",
            "shiki cache clean --build --dry-run",
            "shiki cache clean --all --format json",
        ],
        extra: &[],
    },
    CommandSpec {
        name: "guide",
        category: Category::Tools,
        summary: "Read the built-in English/Japanese language guide",
        description: "Read offline Shiki language guide topics (`generics`, `traits`, `effects`, `contracts`, `testing`, `performance`) in English or Japanese.",
        usage: &["shiki guide [list|TOPIC] [--lang en|ja] [--json | --format json]"],
        options: &[
            OptionSpec {
                flags: "--lang LANG",
                description: "Select output language (en, ja)",
            },
            OptionSpec {
                flags: "--format json, --json",
                description: "Emit topic or topic list as JSON",
            },
        ],
        examples: &[
            "shiki guide list",
            "shiki guide effects --lang en",
            "shiki guide testing --lang ja",
        ],
        extra: &[],
    },
    CommandSpec {
        name: "doctor",
        category: Category::Tools,
        summary: "Check features, Stage 2 status, and external tools",
        description: "Inspect enabled features, Stage 2 embedding status, active pipeline, and external tools (Node.js, Wasmtime, Z3).",
        usage: &["shiki doctor [--format json]"],
        options: &[OptionSpec {
            flags: "--format json, --json",
            description: "Emit machine-readable JSON environment report",
        }],
        examples: &["shiki doctor", "shiki doctor --format json"],
        extra: &[],
    },
    CommandSpec {
        name: "help",
        category: Category::Tools,
        summary: "Show overview, full synopsis (--all), or command help",
        description: "Print the categorized command overview, the full flat synopsis (`--all`), or detailed help for a single command.",
        usage: &["shiki help [COMMAND | --all]"],
        options: &[OptionSpec {
            flags: "--all",
            description: "Print the full synopsis for all commands and options",
        }],
        examples: &["shiki help", "shiki help build", "shiki help --all"],
        extra: &[],
    },
];

/// Every command name derived at compile time from `COMMAND_SPECS`.
pub(crate) const COMMANDS: [&str; COMMAND_SPECS.len()] = {
    let mut names = [""; COMMAND_SPECS.len()];
    let mut i = 0;
    while i < COMMAND_SPECS.len() {
        names[i] = COMMAND_SPECS[i].name;
        i += 1;
    }
    names
};

pub(crate) fn find_command(name: &str) -> Option<&'static CommandSpec> {
    COMMAND_SPECS.iter().find(|spec| spec.name == name)
}

pub(crate) fn is_command(name: &str) -> bool {
    find_command(name).is_some()
}

/// Concise categorized overview for `shiki -h`, `shiki --help`, `shiki help`,
/// and bare `shiki`.
pub(crate) fn render_overview() -> String {
    let mut out = String::new();
    out.push_str("Shiki — typed, effect-checked systems and scientific language\n");
    out.push_str("Usage: shiki [--frontend stage0] <COMMAND> [ARGS]...\n");
    out.push_str(&format!("       {VERSION_USAGE}\n\n"));
    let opt_width = GLOBAL_OPTIONS
        .iter()
        .chain(COMMON_COMMAND_OPTIONS.iter())
        .map(|o| o.flags.len())
        .max()
        .unwrap_or(0);
    out.push_str("Global options:\n");
    for opt in GLOBAL_OPTIONS {
        out.push_str(&format!(
            "  {:<width$}  {}\n",
            opt.flags,
            opt.description,
            width = opt_width
        ));
    }
    out.push_str("\nCommon command options (pass after <COMMAND>):\n");
    for opt in COMMON_COMMAND_OPTIONS {
        out.push_str(&format!(
            "  {:<width$}  {}\n",
            opt.flags,
            opt.description,
            width = opt_width
        ));
    }
    let cmd_width = COMMAND_SPECS
        .iter()
        .map(|c| c.name.len())
        .max()
        .unwrap_or(0)
        .max(opt_width);
    for &category in Category::ALL {
        out.push('\n');
        out.push_str(category.heading());
        out.push_str(":\n");
        for spec in COMMAND_SPECS.iter().filter(|s| s.category == category) {
            out.push_str(&format!(
                "  {:<width$}  {}\n",
                spec.name,
                spec.summary,
                width = cmd_width
            ));
        }
    }
    out.push_str(
        "\nRun `shiki <COMMAND> --help` or `shiki help <COMMAND>` for options and examples.\nRun `shiki help --all` for the complete command synopsis.",
    );
    out
}

/// Full synopsis of every command and shared option group (`shiki help --all`).
pub(crate) fn render_all() -> String {
    let mut out = String::new();
    out.push_str("Shiki CLI — complete command synopsis\n");
    out.push_str("Usage: shiki [--frontend stage0] <COMMAND> [ARGS]...\n\n");
    out.push_str("Global & Version:\n");
    out.push_str(&format!("  {VERSION_USAGE}\n"));
    let opt_width = GLOBAL_OPTIONS
        .iter()
        .chain(COMMON_COMMAND_OPTIONS.iter())
        .map(|o| o.flags.len())
        .max()
        .unwrap_or(0);
    for opt in GLOBAL_OPTIONS {
        out.push_str(&format!(
            "  {:<width$}  {}\n",
            opt.flags,
            opt.description,
            width = opt_width
        ));
    }
    out.push_str("\nCommon command options (pass after <COMMAND>):\n");
    for opt in COMMON_COMMAND_OPTIONS {
        out.push_str(&format!(
            "  {:<width$}  {}\n",
            opt.flags,
            opt.description,
            width = opt_width
        ));
    }
    for &category in Category::ALL {
        out.push('\n');
        out.push_str(category.heading());
        out.push_str(":\n");
        for spec in COMMAND_SPECS.iter().filter(|s| s.category == category) {
            for line in spec.usage {
                out.push_str("  ");
                out.push_str(line);
                out.push('\n');
            }
        }
    }
    out.push_str("\nShared Options:\n");
    out.push_str("  Cache (check/run/test/build/bench/lsp): --no-cache\n");
    out.push_str("  Cache report (check/test/run):          --cache-report[=json]\n");
    out.push_str("  Project (check/run/test/build/prove/profile/sbom/policy/fmt/lint/doc): --locked --offline --registry DIR\n");
    out.push_str("  Workspace (fmt/check/lint/test/doc/build): --workspace -p|--package NAME\n");
    out.push_str("  Workspace (run):                           -p|--package NAME (one member)\n");
    out.push_str("\nRun `shiki <COMMAND> --help` or `shiki help <COMMAND>` for detailed options and examples.");
    out
}

/// Dedicated structured help for a single command (`shiki <CMD> --help`,
/// `shiki <CMD> -h`, `shiki help <CMD>`).
pub(crate) fn render_command(name: &str) -> Option<String> {
    let spec = find_command(name)?;
    let mut out = String::new();
    out.push_str("Usage:\n");
    for line in spec.usage {
        out.push_str("  ");
        out.push_str(line);
        out.push('\n');
    }
    out.push('\n');
    out.push_str(spec.description);
    out.push('\n');

    let help_opt = OptionSpec {
        flags: "-h, --help",
        description: "Show help for this command",
    };
    let width = spec
        .options
        .iter()
        .chain(std::iter::once(&help_opt))
        .map(|o| o.flags.len())
        .max()
        .unwrap_or(0);
    out.push_str("\nOptions:\n");
    for opt in spec.options.iter().chain(std::iter::once(&help_opt)) {
        out.push_str(&format!(
            "  {:<width$}  {}\n",
            opt.flags,
            opt.description,
            width = width
        ));
    }

    for section in spec.extra {
        out.push('\n');
        out.push_str(section.heading);
        out.push_str(":\n");
        out.push_str(section.body);
        out.push('\n');
    }

    if !spec.examples.is_empty() {
        out.push_str("\nExamples:\n");
        for example in spec.examples {
            out.push_str("  ");
            out.push_str(example);
            out.push('\n');
        }
    }
    // Trim trailing newline because callers print with `println!`.
    if out.ends_with('\n') {
        out.pop();
    }
    Some(out)
}

/// Compact usage lines for invalid-argument errors (`usage()`).
/// Whether the command has `--format json`, and `--json` as its short form.
pub(crate) fn accepts_format_json(name: &str) -> bool {
    find_command(name).is_some_and(|spec| spec.options.iter().any(|o| o.flags.contains("--format")))
}

pub(crate) fn command_usage(name: &str) -> String {
    let Some(spec) = find_command(name) else {
        return String::new();
    };
    spec.usage
        .iter()
        .map(|line| format!("  {line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn is_flag_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_'
}

fn collect_long_and_p_flags(text: &'static str, out: &mut BTreeSet<&'static str>) {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        let prev_ok = i == 0 || !is_flag_byte(bytes[i - 1]);
        if prev_ok && bytes[i] == b'-' {
            if i + 2 < bytes.len() && bytes[i + 1] == b'-' && bytes[i + 2].is_ascii_lowercase() {
                let mut j = i + 2;
                while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'-') {
                    j += 1;
                }
                if j == bytes.len() || !is_flag_byte(bytes[j]) {
                    out.insert(&text[i..j]);
                }
                i = j;
                continue;
            }
            if bytes[i + 1] == b'p' && (i + 2 == bytes.len() || !is_flag_byte(bytes[i + 2])) {
                out.insert(&text[i..i + 2]);
                i += 2;
                continue;
            }
        }
        i += 1;
    }
}

/// All recognized CLI option names derived directly from the structured help
/// metadata plus `EXTRA_PARSED_OPTIONS`, used for typo suggestions and validation.
pub(crate) fn options() -> &'static [&'static str] {
    static CACHE: OnceLock<Vec<&'static str>> = OnceLock::new();
    CACHE
        .get_or_init(|| {
            let mut set = BTreeSet::new();
            collect_long_and_p_flags(VERSION_USAGE, &mut set);
            for opt in GLOBAL_OPTIONS.iter().chain(COMMON_COMMAND_OPTIONS.iter()) {
                collect_long_and_p_flags(opt.flags, &mut set);
                collect_long_and_p_flags(opt.description, &mut set);
            }
            for spec in COMMAND_SPECS {
                for line in spec.usage {
                    collect_long_and_p_flags(line, &mut set);
                }
                for opt in spec.options {
                    collect_long_and_p_flags(opt.flags, &mut set);
                }
            }
            for &extra in EXTRA_PARSED_OPTIONS {
                set.insert(extra);
            }
            set.into_iter().collect()
        })
        .as_slice()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn extract_long_flags_owned(text: &str) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        let bytes = text.as_bytes();
        let mut i = 0;
        while i + 2 < bytes.len() {
            let prev_ok = i == 0 || !is_flag_byte(bytes[i - 1]);
            if prev_ok
                && bytes[i] == b'-'
                && bytes[i + 1] == b'-'
                && bytes[i + 2].is_ascii_lowercase()
            {
                let mut j = i + 2;
                while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'-') {
                    j += 1;
                }
                if j == bytes.len() || !is_flag_byte(bytes[j]) {
                    out.insert(text[i..j].to_owned());
                }
                i = j;
                continue;
            }
            i += 1;
        }
        out
    }

    #[test]
    fn specs_are_unique_complete_and_internally_consistent() {
        let mut seen = BTreeSet::new();
        for spec in COMMAND_SPECS {
            assert!(
                seen.insert(spec.name),
                "duplicate command spec '{}'",
                spec.name
            );
            assert!(
                !spec.summary.is_empty(),
                "empty summary for '{}'",
                spec.name
            );
            assert!(
                !spec.description.is_empty(),
                "empty description for '{}'",
                spec.name
            );
            assert!(!spec.usage.is_empty(), "empty usage for '{}'", spec.name);
            assert!(
                !spec.examples.is_empty(),
                "empty examples for '{}'",
                spec.name
            );

            // Every usage line must start with `shiki <name>`.
            for &line in spec.usage {
                assert!(
                    line == format!("shiki {}", spec.name)
                        || line.starts_with(&format!("shiki {} ", spec.name)),
                    "usage line for '{}' must start with `shiki {}`: {line}",
                    spec.name,
                    spec.name
                );
            }

            // Every long flag in a command's usage lines must also be described in its Options list.
            let mut documented = BTreeSet::new();
            for opt in spec.options {
                documented.extend(extract_long_flags_owned(opt.flags));
            }
            for line in spec.usage {
                for flag in extract_long_flags_owned(line) {
                    assert!(
                        documented.contains(&flag),
                        "command '{}' usage mentions {flag} which is missing from its Options list",
                        spec.name
                    );
                }
            }

            // Rendered per-command help must contain Usage, Options, and Examples.
            let rendered = render_command(spec.name).unwrap();
            assert!(rendered.starts_with("Usage:\n"), "{}", spec.name);
            assert!(rendered.contains("\nOptions:\n"), "{}", spec.name);
            assert!(rendered.contains("\nExamples:\n"), "{}", spec.name);
        }
        assert_eq!(seen.len(), COMMANDS.len());
    }

    #[test]
    fn overview_lists_every_command_once_and_stays_concise() {
        let overview = render_overview();
        assert!(overview.contains("Usage: shiki [--frontend stage0] <COMMAND> [ARGS]..."));
        assert!(overview.contains("Global options:\n"));
        assert!(overview.contains("Common command options (pass after <COMMAND>):\n"));
        for &cmd in &COMMANDS {
            let prefix = format!("  {cmd} ");
            let count = overview
                .lines()
                .filter(|line| line.starts_with(&prefix))
                .count();
            assert_eq!(
                count, 1,
                "expected command '{cmd}' exactly once in overview, found {count}"
            );
        }
        for &category in Category::ALL {
            assert!(
                overview.contains(&format!("{}:", category.heading())),
                "missing category {}",
                category.heading()
            );
        }
        assert!(overview.contains("shiki <COMMAND> --help"));
        assert!(overview.contains("shiki help --all"));
    }
}
