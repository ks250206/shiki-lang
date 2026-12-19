use shiki_rt::{HEADER, SHIKI_RT_ABI_VERSION, check_abi};

#[test]
fn no_compiler_or_provider_dependencies() {
    let tree = std::process::Command::new(env!("CARGO"))
        .args([
            "tree",
            "--locked",
            "-p",
            "shiki-rt",
            "--all-features",
            "--offline",
        ])
        .output()
        .unwrap();
    assert!(tree.status.success(), "{tree:?}");
    let tree = String::from_utf8(tree.stdout).unwrap();
    assert_eq!(tree.lines().count(), 1, "{tree}");
    let manifest = include_str!("../Cargo.toml");
    assert!(
        manifest
            .lines()
            .any(|line| line == r#"default = ["collections", "math"]"#)
    );
}

#[test]
fn agreement_with_c_header() {
    assert!(check_abi(SHIKI_RT_ABI_VERSION));
    assert!(!check_abi(SHIKI_RT_ABI_VERSION + 1));
    assert!(
        HEADER
            .lines()
            .any(|line| line == format!("#define SHIKI_RT_ABI_VERSION {SHIKI_RT_ABI_VERSION}u"))
    );
    #[cfg(feature = "memory")]
    for (name, value) in [
        ("DEPTH", shiki_rt::memory::CALL_DEPTH_LIMIT),
        ("SHIKI_VALUE_DEPTH", shiki_rt::memory::VALUE_DEPTH_LIMIT),
    ] {
        assert!(
            HEADER
                .lines()
                .any(|line| line == format!("#define {name} {value}"))
        );
    }
}
#[cfg(feature = "utf8")]
#[test]
fn scalar_boundaries() {
    use shiki_rt::utf8::*;
    assert_eq!(scalar_length("a式🙂"), 3);
    assert!(validate(&[0xed, 0xa0, 0x80]).is_err());
    assert_eq!(
        [0, 1, 2, 3, 4].map(|n| scalar_offset("a式🙂", n)),
        [Some(0), Some(1), Some(4), Some(8), None]
    );
}

#[cfg(all(feature = "regex", feature = "crypto", feature = "io"))]
#[test]
fn program_manifest_providers() {
    let manifest = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../shiki-cli/runtime/Cargo.toml"),
    )
    .unwrap();
    for (feature, provider) in [
        (shiki_rt::regex::MANIFEST_FEATURE, "dep:regex"),
        (shiki_rt::crypto::MANIFEST_FEATURE, "dep:aes-gcm"),
    ] {
        assert!(
            manifest
                .lines()
                .any(|line| line.starts_with(&format!("{feature} = [")) && line.contains(provider))
        );
    }
    for feature in shiki_rt::io::MANIFEST_FEATURES {
        assert!(
            manifest
                .lines()
                .any(|line| line.starts_with(&format!("{feature} = [")))
        );
    }
}

#[cfg(unix)]
#[test]
fn formatting_tree_keys_can_exceed_collection_depth() {
    use std::process::Command;
    let exe = std::env::temp_dir().join(format!("shiki-tree-keys-{}", std::process::id()));
    let built = Command::new("cc")
        .args(["-std=c99", "tests/tree_keys.c", "-lm", "-o"])
        .arg(&exe)
        .status()
        .unwrap();
    assert!(built.success());
    let result = Command::new(&exe).status().unwrap();
    std::fs::remove_file(exe).unwrap();
    assert!(result.success());
}

#[cfg(unix)]
#[test]
fn string_growth_and_segmented_frames() {
    use std::process::Command;
    let exe = std::path::Path::new(env!("OUT_DIR")).join("hotpaths");
    let built = Command::new("cc")
        .args([
            "-std=c99",
            "-I",
            env!("OUT_DIR"),
            "tests/hotpaths.c",
            "-lm",
            "-o",
        ])
        .arg(&exe)
        .status()
        .unwrap();
    assert!(built.success());
    assert!(Command::new(exe).status().unwrap().success());
}
