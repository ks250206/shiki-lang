#[path = "src/backend/wasip2/exit.rs"]
mod exit;

fn main() {
    emit_guide();
    // Assemble both command adapters once when building the host CLI.
    if std::env::var("CARGO_CFG_TARGET_FAMILY").as_deref() != Ok("wasm") {
        let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
        println!("cargo:rerun-if-changed=src/backend/wasip2/adapter.wat");
        let source = include_str!("src/backend/wasip2/adapter.wat");
        for (name, wat) in [
            ("command", source.to_owned()),
            ("run", exit::numeric(source)),
        ] {
            let wasm = wat::parse_str(wat).expect("invalid WASI command adapter");
            std::fs::write(out.join(format!("{name}.wasm")), wasm).unwrap();
        }
    }
    println!("cargo:rerun-if-env-changed=SHIKI_PROVIDERS_DIR");
    println!("cargo:rustc-check-cfg=cfg(shiki_providers)");
    const WASI_DOMAINS: [(&str, &str); 6] = [
        ("exact", "EXACT"),
        ("pattern", "PATTERN"),
        ("crypto", "CRYPTO"),
        ("compress", "COMPRESS"),
        ("formats", "FORMATS"),
        ("unicode", "UNICODE"),
    ];
    for (domain, _) in WASI_DOMAINS {
        println!("cargo:rustc-check-cfg=cfg(shiki_provider_domain_{domain})");
    }
    if let Some(dir) = std::env::var_os("SHIKI_PROVIDERS_DIR") {
        let dir = std::path::absolute(dir).unwrap();
        let msvc = std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
        let archive = |name: &str| {
            dir.join("release").join(if msvc {
                format!("{name}.lib")
            } else {
                format!("lib{name}.a")
            })
        };
        for (key, file) in [
            ("RUNNER", dir.join("wasm32-wasip1/release/shiki.wasm")),
            ("NATIVE", archive("shiki_providers")),
            ("HOST", archive("shiki_host_providers")),
            (
                "WASI",
                dir.join("wasm32-wasip1/release/shiki_providers.wasm"),
            ),
        ] {
            println!("cargo:rerun-if-changed={}", file.display());
            println!("cargo:rustc-env=SHIKI_PROVIDER_{key}={}", file.display());
        }
        for (domain, env_suffix) in WASI_DOMAINS {
            let file = dir.join(format!(
                "wasm32-wasip1/release/shiki_providers_{domain}.wasm"
            ));
            println!("cargo:rerun-if-changed={}", file.display());
            if file.is_file() {
                println!(
                    "cargo:rustc-env=SHIKI_PROVIDER_WASI_{env_suffix}={}",
                    file.display()
                );
                println!("cargo:rustc-cfg=shiki_provider_domain_{domain}");
            }
        }
        println!("cargo:rustc-cfg=shiki_providers");
    }
    println!("cargo:rustc-check-cfg=cfg(shiki_embedded_stage2)");
    println!("cargo:rerun-if-env-changed=SHIKI_STAGE2_DIR");
    if let Some(dir) = std::env::var_os("SHIKI_STAGE2_DIR") {
        let dir = std::path::absolute(dir).unwrap();
        for name in ["compiler_host.c", "runtime.c", "program.o"] {
            println!("cargo:rerun-if-changed={}", dir.join(name).display());
        }
        // compiler_host.c includes runtime.c with the bootstrap number hooks.
        let msvc = std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
        let mut build = cc::Build::new();
        if !msvc {
            build.std("c11");
        }
        build
            .cargo_metadata(false)
            .warnings(false)
            .define("NDEBUG", None)
            .define("SHIKI_EXPECTED_ABI", "4")
            .define("SHIKI_EMBEDDED_STAGE2", None)
            .file(dir.join("compiler_host.c"))
            .compile("stage2");
        let archive = if msvc { "stage2.lib" } else { "libstage2.a" };
        let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
        let mut program = dir.join("program.o");
        if msvc {
            // Preserve the capture's portable filename, but give link.exe a native object path.
            let obj = out.join("stage2_program.obj");
            std::fs::copy(program, &obj).expect("copy Stage 2 object for MSVC");
            program = obj;
        }
        for path in [program, out.join(archive)] {
            println!("cargo:rustc-link-arg-bin=shiki={}", path.display());
        }
        println!("cargo:rustc-cfg=shiki_embedded_stage2");
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!(
            "cargo:rustc-cdylib-link-arg=-Wl,-install_name,@loader_path/libshiki_compiler.dylib"
        );
    }
    println!(
        "cargo:rustc-env=SHIKI_TARGET={}",
        std::env::var("TARGET").unwrap()
    );
    emit_git_commit();
}

// Embed just the marked paragraph and runnable fence, not whole manuals.
// The same fences are executed by shiki-interpreter's guide test.
fn emit_guide() {
    use std::fmt::Write;

    fn page(file: &str, topic: &str) -> String {
        let path = format!("../../docs/src/content/docs/{file}.md");
        println!("cargo:rerun-if-changed={path}");
        let markdown = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("{path}: {e}"))
            .replace("\r\n", "\n");
        let marker = format!("<!-- shiki-guide {topic}: ");
        let excerpt = markdown
            .split_once(&marker)
            .unwrap_or_else(|| panic!("{path}: missing {marker}"))
            .1;
        assert!(
            !excerpt.contains(&marker),
            "{path}: duplicate shiki-guide marker for {topic}"
        );
        let (summary, rest) = excerpt.split_once(" -->\n").expect("guide summary");
        let (intro, fence) = rest
            .trim_start()
            .split_once("\n\n")
            .expect("guide paragraph");
        let (opener, rest) = fence.split_once('\n').expect("guide example");
        assert!(
            opener == "```shiki" || opener.starts_with("```shiki title="),
            "{path}: expected runnable {topic} example"
        );
        let code = rest
            .split_once("\n```\n")
            .expect("unclosed guide example")
            .0;
        let intro = intro.replace('`', "");
        format!("Page {{ summary: {summary:?}, intro: {intro:?}, code: {code:?} }}")
    }

    let mut data = String::from("&[\n");
    for (name, related, english, japanese) in [
        ("values", "text", "guide/values", "guide/values"),
        ("text", "views", "guide/text", "guide/text"),
        ("errors", "contracts", "guide/errors", "guide/errors"),
        ("generics", "traits", "guide/values", "next/functions"),
        ("traits", "generics", "next/traits", "next/traits"),
        ("effects", "testing", "guide/effects", "guide/effects"),
        ("contracts", "testing", "guide/errors", "guide/contracts"),
        ("testing", "contracts", "guide/tools", "guide/contracts"),
        ("async", "files", "guide/async", "guide/async"),
        ("files", "async", "guide/files", "guide/files"),
        (
            "views",
            "performance",
            "guide/local-views",
            "guide/local-views",
        ),
        (
            "performance",
            "contracts",
            "guide/no-alloc",
            "guide/no-alloc",
        ),
        ("science", "values", "guide/science", "guide/science"),
    ] {
        let en = page(&format!("en/{english}"), name);
        let ja = page(japanese, name);
        writeln!(
            data,
            "Topic {{ name: {name:?}, related: {related:?}, en: {en}, ja: {ja} }},"
        )
        .unwrap();
    }
    data.push(']');
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    std::fs::write(out.join("guide.rs"), data).unwrap();
}

fn emit_git_commit() {
    println!("cargo:rerun-if-env-changed=SHIKI_GIT_COMMIT");
    println!("cargo:rerun-if-env-changed=GITHUB_SHA");
    if let Some(commit) = non_empty_env("SHIKI_GIT_COMMIT") {
        if is_valid_commit_sha(&commit) {
            println!("cargo:rustc-env=SHIKI_GIT_COMMIT={commit}");
        } else {
            println!(
                "cargo:warning=ignoring invalid SHIKI_GIT_COMMIT (expected 40-character lowercase hex SHA)"
            );
            println!("cargo:rustc-env=SHIKI_GIT_COMMIT=unknown");
        }
        return;
    }
    let manifest_dir = std::env::var_os("CARGO_MANIFEST_DIR");
    let git_output = |args: &[&str]| -> Option<String> {
        let mut cmd = std::process::Command::new("git");
        if let Some(dir) = &manifest_dir {
            cmd.current_dir(dir);
        }
        let output = cmd.args(args).output().ok()?;
        if !output.status.success() {
            return None;
        }
        let value = String::from_utf8(output.stdout).ok()?.trim().to_owned();
        (!value.is_empty()).then_some(value)
    };
    if let Some(commit) = git_output(&["rev-parse", "HEAD"]).filter(|c| is_valid_commit_sha(c)) {
        // Track HEAD, the loose ref path (even before it exists so packed->loose creation
        // triggers a rebuild), its parent directory, and packed-refs.
        if let Some(head_path) = git_output(&["rev-parse", "--git-path", "HEAD"]) {
            let head = resolve_git_path(&manifest_dir, &head_path);
            println!("cargo:rerun-if-changed={}", head.display());
            if let Ok(contents) = std::fs::read_to_string(&head)
                && let Some(reference) = contents.trim().strip_prefix("ref:")
            {
                let reference = reference.trim();
                if let Some(ref_path) = git_output(&["rev-parse", "--git-path", reference]) {
                    let resolved = resolve_git_path(&manifest_dir, &ref_path);
                    println!("cargo:rerun-if-changed={}", resolved.display());
                    if let Some(parent) = resolved.parent()
                        && parent.is_dir()
                    {
                        println!("cargo:rerun-if-changed={}", parent.display());
                    }
                }
                if let Some(packed) = git_output(&["rev-parse", "--git-path", "packed-refs"]) {
                    let resolved = resolve_git_path(&manifest_dir, &packed);
                    println!("cargo:rerun-if-changed={}", resolved.display());
                }
            }
        }
        println!("cargo:rustc-env=SHIKI_GIT_COMMIT={commit}");
        return;
    }
    let fallback = non_empty_env("GITHUB_SHA")
        .filter(|c| is_valid_commit_sha(c))
        .unwrap_or_else(|| "unknown".to_owned());
    println!("cargo:rustc-env=SHIKI_GIT_COMMIT={fallback}");
}

fn is_valid_commit_sha(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn non_empty_env(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
}

fn resolve_git_path(manifest_dir: &Option<std::ffi::OsString>, raw: &str) -> std::path::PathBuf {
    let path = std::path::PathBuf::from(raw);
    if path.is_absolute() {
        path
    } else if let Some(dir) = manifest_dir {
        std::path::Path::new(dir).join(path)
    } else {
        path
    }
}
