mod host_v2;

use std::process::Command;

fn checked(cmd: &mut Command) -> String {
    let output = cmd.output().unwrap_or_else(|e| panic!("{cmd:?}: {e}"));
    assert!(
        output.status.success(),
        "{cmd:?}: {}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn cargo() -> Command {
    Command::new(env!("CARGO"))
}

#[test]
fn runtime_is_standalone() {
    let tree = checked(cargo().args(["tree", "--locked", "-p", "shiki-rt", "--prefix", "none"]));
    assert!(
        tree.starts_with("shiki-rt ") && tree.lines().count() == 1,
        "{tree}"
    );
}

fn archive() -> Command {
    let mut cmd = cargo();
    cmd.args([
        "build",
        "--release",
        "--locked",
        "-p",
        "shiki-providers",
        "--all-features",
    ]);
    cmd
}

#[test]
fn wasi_archive() {
    let Ok(targets) = Command::new("rustup")
        .args(["target", "list", "--installed"])
        .output()
    else {
        return;
    };
    if String::from_utf8_lossy(&targets.stdout)
        .lines()
        .any(|line| line == "wasm32-wasip1")
    {
        checked(archive().args(["--target", "wasm32-wasip1"]));
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn c99_and_dead_strip() {
    use std::{fs, path::Path};
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| root.join("../../target"));
    checked(archive().arg("--target-dir").arg(&target));
    let lib = target.join("release/libshiki_providers.a");
    let dir = target.join(format!("provider-test-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("pure.c"), "int main(void) { return 0; }\n").unwrap();
    let link = |source: &Path, name: &str, with_archive: bool| {
        let exe = dir.join(name);
        let mut cc = Command::new("cc");
        cc.args(["-std=c99", "-Wall", "-Wextra", "-Werror", "-I"])
            .arg(root.join("include"))
            .arg(source);
        if with_archive {
            cc.arg(&lib);
        }
        if cfg!(target_os = "macos") {
            cc.arg("-Wl,-dead_strip");
        } else {
            cc.args(["-Wl,--gc-sections", "-ldl", "-lpthread", "-lm"]);
        }
        checked(cc.arg("-o").arg(&exe));
        checked(&mut Command::new(&exe));
        exe
    };
    link(&root.join("tests/client.c"), "client", true);
    fs::write(
        dir.join("one.c"),
        r#"
#include "shiki_providers.h"
int main(void) {
    ShikiProviderBuffer out;
    return shiki_provider_v1_binary(NULL, 0, &out) != SHIKI_PROVIDER_ERROR;
}
"#,
    )
    .unwrap();
    let one = link(&dir.join("one.c"), "one", true);
    let symbols = checked(Command::new("nm").arg(one));
    assert!(symbols.contains("shiki_provider_v1_binary"));
    assert!(!symbols.contains("shiki_host_v2_"));
    for domain in [
        "crypto", "calendar", "pattern", "formats", "compress", "raster", "exact", "science",
        "stream",
        "unicode",
    ] {
        assert!(
            !symbols.contains(&format!("shiki_provider_v1_{domain}")),
            "retained {domain}"
        );
    }
    fs::write(dir.join("packet.c"),r#"
#include "shiki_providers.h"
extern uint32_t shiki_provider_v1_packet_pattern(const unsigned char *, size_t, ShikiProviderBuffer *);
static uint32_t shiki_provider_v1_packet(const unsigned char *p, size_t n, ShikiProviderBuffer *out) {
    return shiki_provider_v1_packet_pattern(p,n,out);
}
int main(void) {
    ShikiProviderBuffer out;
    const unsigned char invalid[] = {7,0,0,0,'p','a','t','t','e','r','n'};
    return !shiki_provider_v1_packet(invalid,sizeof invalid,&out);
}
"#).unwrap();
    let symbols = checked(Command::new("nm").arg(link(&dir.join("packet.c"), "packet", true)));
    assert!(symbols.contains("shiki_provider_v1_packet_pattern"));
    assert!(!symbols.contains("shiki_host_v2_"));
    for domain in [
        "crypto", "calendar", "formats", "compress", "binary", "raster", "exact", "science",
        "unicode",
    ] {
        assert!(
            !symbols.contains(&format!("shiki_provider_v1_packet_{domain}")),
            "retained {domain}"
        );
        assert!(
            !symbols.contains(&format!("shiki_provider_v1_{domain}")),
            "retained {domain}"
        );
    }
    let baseline = link(&dir.join("pure.c"), "baseline", false);
    let symbols = checked(Command::new("nm").arg(&baseline));
    assert!(!symbols.contains("shiki_provider_v1_"));
    assert!(!symbols.contains("shiki_host_v2_"));
    let pure = link(&dir.join("pure.c"), "pure", true);
    let symbols = checked(Command::new("nm").arg(&pure));
    assert!(!symbols.contains("shiki_provider_v1_"));
    let a = fs::metadata(baseline).unwrap().len();
    let b = fs::metadata(pure).unwrap().len();
    eprintln!("pure C99: {a} bytes, linked: {b} bytes");
    assert!(a.abs_diff(b) <= 4096);
    fs::remove_dir_all(dir).unwrap();
}
