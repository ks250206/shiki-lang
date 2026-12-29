"""Build and package the default CLI from a trusted checkout. Requires Python 3.11+."""

import argparse
from concurrent.futures import ThreadPoolExecutor
import ctypes
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import tomllib
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
EXE = "shiki.exe" if os.name == "nt" else "shiki"
SAMPLES = ("examples/hello.shiki", "examples/database/main.shiki", "examples/database/policy.json", "examples/database/schema.sql",
           "examples/ai-services.shiki", "examples/ai-services-policy.json", "examples/gpu_inference.shiki",
           "examples/interop/csharp/Calibration.csproj", "examples/interop/csharp/Program.cs",
           "examples/bigfloat.shiki", "examples/timeseries.shiki", "examples/hdf5.shiki", "scripts/hdf5.py",
           "examples/gc.shiki", "examples/recursive-adt.shiki", "examples/proof-terms.shiki",
           "examples/generator.shiki", "examples/comptime.shiki", "examples/effects.shiki",
           "examples/javascript/readings.shiki", "examples/javascript/use.mjs",
           "examples/interop/calibration.shiki", "examples/interop/reading.shiki",
           "examples/interop/tensor.shiki", "examples/interop/run_component.py",
           "examples/interop/run_browser.mjs", "examples/interop/run_python.py", "examples/interop/run_rust.rs",
           "examples/type_system.shiki", "examples/strict.shiki", "examples/concurrency.shiki",
           "examples/http-server.shiki", "examples/loopback.json",
           "examples/standard.shiki", "examples/exact.shiki", "examples/environment.shiki",
           "examples/ndarray.shiki", "examples/dataframe.shiki", "examples/columnar.shiki", "scripts/columnar.py",
           "examples/inference/main.shiki", "examples/inference/tiny.safetensors", "examples/inference/policy.json",
           "examples/notebook.shiki", "examples/power.shiki", "examples/resistance.shiki", "examples/transfer.shiki", "examples/precision.shiki", "examples/cycles.shiki",
           "examples/text.shiki", "examples/factorial.shiki", "examples/stdin.shiki", "examples/files.shiki",
           "examples/measurements.shiki", "examples/measurements.csv", "examples/complex.shiki",
           "examples/eis/main.shiki", "examples/eis/spectrum.shiki", "examples/eis/spectrum.csv",
           "examples/account.shiki", "examples/web/notes.shiki",
           "examples/units.shiki", "examples/cli-tool.shiki",
           "examples/current-ramp.shiki", "examples/instrument-csv.shiki",
           "examples/serial.shiki", "examples/typed-channels.shiki", "examples/tcp-chunks.shiki",
           "examples/wit/labels.shiki", "examples/wit/labels.wit", "examples/wit/labels.wat",
           "examples/wit/main.shiki", "examples/wit/policy.json",
           "examples/eis/nonlinear.shiki", "examples/imported-macro/main.shiki", "examples/imported-macro/packing.shiki",
           "examples/interop/observations.shiki", "examples/portable_async.shiki",
           "examples/bounds.shiki", "examples/neutrality.shiki",
           "examples/typestate/main.shiki", "examples/typestate/device.shiki",
           "examples/iterators.shiki", "examples/ordered_data.shiki",
           "examples/dijkstra.shiki", "examples/queues.shiki",
           "examples/fft/main.shiki", "examples/fft/signal.shiki",
           "examples/calibration/main.shiki", "examples/calibration/fit.shiki",
           "examples/autodiff/main.shiki", "examples/autodiff/train.shiki",
           "examples/tensor_grad.shiki",
           "examples/neural/main.shiki", "examples/neural/xor.shiki", "examples/neural/checkpoint.shiki",
           "examples/pde/main.shiki", "examples/pde/diffusion.shiki", "examples/pde/poisson.shiki",
           "examples/plot/publication.shiki", "examples/plot/grid.shiki",
           "examples/cnn.shiki",
           "examples/numerics.shiki",
           "examples/classification.shiki",
           "examples/curvature.shiki",
           "examples/multivariate.shiki",
           "examples/portable.shiki",
           "examples/formats.shiki",
           "examples/daylight.shiki", "examples/clock.shiki",
           "examples/localization.shiki",
           "examples/images.shiki", "examples/thumbnail.shiki",
           "examples/plot/main.shiki", "examples/plot/chart.shiki",
           "examples/plot/save.shiki", "examples/plot/notebook.shiki")
BASELINE = "specification/edition-2026.json"
WASI_PROVIDER_PROFILE = "wasm-release"
WASI_PROVIDER_DOMAINS = (
    ("exact", "exact,wasm-builtins"),
    ("pattern", "pattern,wasm-builtins"),
    ("crypto", "crypto,wasm-builtins"),
    ("compress", "compress,wasm-builtins"),
    ("formats", "formats"),
    ("unicode", "unicode"),
)
WASI_DOMAIN_MODULES = tuple(f"shiki_providers_{domain}.wasm" for domain, _ in WASI_PROVIDER_DOMAINS)
WASI_MODULES = ("shiki_providers.wasm", *WASI_DOMAIN_MODULES, "shiki.wasm")
WASI_PACKAGES = "wasi-packages.json"
NATIVE_PROVIDERS = ("providers", "host_providers", "gpu")
NATIVE_PACKAGES = "native-packages.json"
# Build `shiki-gpu` and the `shiki-cli` host bridge together with `shiki-cli/gpu`
# so Cargo resolves the exact same dependency feature graph (0 diffs) as the final
# `shiki-cli --bin shiki --features gpu` build. `shiki_emit_v1` reaches zero
# `#[cfg(feature = "gpu")]` gates and emits byte-identical Stage 2 outputs.
NATIVE_PROVIDER_PACKAGES = ("shiki-providers", "-p", "shiki-host-providers")
CLI_GPU_BRIDGE_PACKAGES = ("shiki-gpu", "-p", "shiki-cli", "--features", "shiki-cli/gpu")
CLI_BIN_ARGS = ("shiki-cli", "--bin", "shiki", "--features", "gpu")
PACKAGE_FIELDS = ("name", "version", "source")
STAGE2_NATIVE = ("program.o", "runtime.c", "compiler_host.c")
REVISION_FILE = "revision"


def require(ok, message):
    if not ok:
        raise ValueError(message)


def write_revision(directory, revision):
    require(isinstance(revision, str) and bool(revision.strip()), "missing checkout revision")
    (directory / REVISION_FILE).write_text(revision.strip(), encoding="utf-8")


def verify_revision(directory, expected, label):
    if expected is None:
        return
    path = directory / REVISION_FILE
    require(nonempty(path), f"missing or empty {label} revision: {path}")
    actual = path.read_text(encoding="utf-8").strip()
    require(actual == expected, f"{label} revision mismatch: expected {expected}, got {actual}")


def sha(data):
    return hashlib.sha256(data).hexdigest()


def encode(obj):
    return (json.dumps(obj, indent=2, sort_keys=True) + "\n").encode()


def run(*args, cwd=ROOT):
    return subprocess.run(args, check=True, stdout=subprocess.PIPE, cwd=cwd,
                          encoding="utf-8", timeout=180).stdout


def cargo_artifacts(*args, env=None, profile="release"):
    profile_args = ["--release"] if profile == "release" else ["--profile", profile]
    output = subprocess.run(
        ["cargo", "build", *profile_args, "--locked", "-p", *args, "--message-format=json-render-diagnostics"],
        stdout=subprocess.PIPE, cwd=ROOT, env=env, check=True, timeout=1800,
    )
    return [a for a in map(json.loads, output.stdout.splitlines()) if a["reason"] == "compiler-artifact"]


def cargo_packages():
    metadata = json.loads(run("cargo", "metadata", "--locked", "--format-version", "1"))
    return {p["id"]: p for p in metadata["packages"]}


def strip_wasm_custom_sections(data, drop=("name", "producers")):
    """Drop non-essential custom sections from a core Wasm module without external tools."""
    if not data.startswith(b"\0asm\x01\0\0\0"):
        return data
    out = bytearray(data[:8])
    at, end = 8, len(data)
    while at < end:
        start, kind = at, data[at]
        at += 1
        size = shift = 0
        while True:
            byte = data[at]
            at += 1
            size |= (byte & 0x7f) << shift
            if byte < 0x80:
                break
            shift += 7
        section_end = at + size
        keep = True
        if kind == 0:
            name_len = nshift = 0
            nat = at
            while True:
                byte = data[nat]
                nat += 1
                name_len |= (byte & 0x7f) << nshift
                if byte < 0x80:
                    break
                nshift += 7
            name = data[nat:nat + name_len].decode("utf-8", errors="replace")
            if name in drop:
                keep = False
        if keep:
            out.extend(data[start:section_end])
        at = section_end
    return bytes(out)


def stage_provider_wasm(source, destination):
    destination.parent.mkdir(parents=True, exist_ok=True)
    # Cargo can hard-link profile outputs to its cached build artifacts.
    destination.unlink(missing_ok=True)
    destination.write_bytes(strip_wasm_custom_sections(source.read_bytes()))


def build_wasi(target_dir=None):
    # Reserve enough guest stack for the evaluator before embedding the runner.
    runner_env = dict(os.environ, CARGO_TARGET_WASM32_WASIP1_RUSTFLAGS=
                      "-C link-arg=-zstack-size=33554432 -C strip=symbols")
    if target_dir is None:
        target_dir = ROOT / "target"
    wasm_release = target_dir / "wasm32-wasip1" / WASI_PROVIDER_PROFILE / "shiki_providers.wasm"
    release_dir = target_dir / "wasm32-wasip1/release"
    artifacts = cargo_artifacts(
        "shiki-providers", "--target", "wasm32-wasip1", profile=WASI_PROVIDER_PROFILE
    )
    if wasm_release.is_file():
        stage_provider_wasm(wasm_release, release_dir / "shiki_providers.wasm")
    for domain, features in WASI_PROVIDER_DOMAINS:
        artifacts += cargo_artifacts(
            "shiki-providers", "--target", "wasm32-wasip1",
            "--no-default-features", "--features", features,
            profile=WASI_PROVIDER_PROFILE,
        )
        if wasm_release.is_file():
            stage_provider_wasm(wasm_release, release_dir / f"shiki_providers_{domain}.wasm")
    artifacts += cargo_artifacts("shiki-cli", "--bin", "shiki", "--target", "wasm32-wasip1", env=runner_env)
    return {a["package_id"] for a in artifacts}


def copy_wasi(source, destination):
    destination.mkdir(parents=True, exist_ok=True)
    if source.samefile(destination):
        return
    for name in WASI_MODULES:
        # Cargo can hard-link release outputs to its cached build artifacts.
        (destination / name).unlink(missing_ok=True)
        shutil.copyfile(source / name, destination / name)


def export_wasi(release, directory, revision=None):
    if revision is None:
        revision = run("git", "rev-parse", "HEAD").strip()
    ids = build_wasi(release.parents[1])
    packages = cargo_packages()
    # Workspace IDs contain absolute checkout paths. Only external crates need notices.
    records = [{key: packages[pid][key] for key in PACKAGE_FIELDS}
               for pid in sorted(ids) if packages[pid]["source"] is not None]
    copy_wasi(release, directory)
    (directory / WASI_PACKAGES).write_bytes(encode(records))
    write_revision(directory, revision)


def provider_archive_name(name, host):
    return f"shiki_{name}.lib" if host.endswith("-msvc") else f"libshiki_{name}.a"


def compiler_library_name():
    return {"darwin": "libshiki_compiler.dylib", "win32": "shiki_compiler.dll"}.get(
        sys.platform, "libshiki_compiler.so"
    )


def read_native_archive(directory, name, host):
    archive = provider_archive_name(name, host)
    path = directory / archive
    require(nonempty(path), f"missing or empty native provider archive: {path}")
    data = path.read_bytes()
    require(data.startswith(b"!<arch>\n"), f"invalid native provider archive: {archive}")
    return archive, data


def build_native_deps():
    """Build native provider archives and compiler bridge with the CLI's GPU feature graph."""
    artifacts = cargo_artifacts(*NATIVE_PROVIDER_PACKAGES)
    artifacts += cargo_artifacts(*CLI_GPU_BRIDGE_PACKAGES, "--lib")
    return {a["package_id"] for a in artifacts}


def resolve_package_records(records_path, packages, label, fetch_target=None):
    records = json.loads(records_path.read_bytes())
    require(isinstance(records, list) and records, f"expected a non-empty {label} list")
    by_key = {tuple(p[k] for k in PACKAGE_FIELDS): pid for pid, p in packages.items()
              if p["source"] is not None}
    ids = set()
    for record in records:
        require(isinstance(record, dict) and record.keys() == set(PACKAGE_FIELDS)
                and all(isinstance(v, str) and v for v in record.values()), f"invalid {label} record")
        key = tuple(record[k] for k in PACKAGE_FIELDS)
        require(key in by_key, f"{label} missing from locked metadata: {key}")
        ids.add(by_key[key])
    # notices() reads license files from the local registry, even for prebuilt-only crates.
    directories = {Path(packages[pid]["manifest_path"]).parent for pid in ids}
    if any(not path.is_dir() for path in directories):
        cmd = ["cargo", "fetch", "--locked"]
        if fetch_target:
            cmd.extend(["--target", fetch_target])
        run(*cmd)
        for path in directories:
            require(path.is_dir(), f"missing {label} directory: {path}")
    return ids


def stage_wasi(directory, release, packages, revision=None):
    verify_revision(directory, revision, "WASI bundle")
    for name in (*WASI_MODULES, WASI_PACKAGES):
        path = directory / name
        require(path.is_file() and path.stat().st_size, f"missing or empty WASI artifact: {path}")
    ids = resolve_package_records(directory / WASI_PACKAGES, packages, "WASI package", "wasm32-wasip1")
    copy_wasi(directory, release)
    return ids


def export_prepared(target_dir, host, directory, revision=None):
    if revision is None:
        revision = run("git", "rev-parse", "HEAD").strip()
    ids = build_native_deps()
    packages = cargo_packages()
    records = [{key: packages[pid][key] for key in PACKAGE_FIELDS}
               for pid in sorted(ids) if packages[pid]["source"] is not None]
    release = target_dir / "release"
    directory.mkdir(parents=True, exist_ok=True)
    for name in NATIVE_PROVIDERS:
        archive, data = read_native_archive(release, name, host)
        dest = directory / archive
        dest.unlink(missing_ok=True)
        dest.write_bytes(data)
    bridge_name = compiler_library_name()
    bridge_src = release / bridge_name
    require(nonempty(bridge_src), f"missing or empty compiler bridge: {bridge_src}")
    (directory / bridge_name).unlink(missing_ok=True)
    shutil.copyfile(bridge_src, directory / bridge_name)
    if host.endswith("-msvc"):
        implib = release / "shiki_compiler.dll.lib"
        if nonempty(implib):
            (directory / implib.name).unlink(missing_ok=True)
            shutil.copyfile(implib, directory / implib.name)
    (directory / "host").write_text(host, encoding="utf-8")
    (directory / NATIVE_PACKAGES).write_bytes(encode(records))
    write_revision(directory, revision)


def stage_prepared(directory, providers_release, host, packages, revision=None):
    verify_revision(directory, revision, "prepared bundle")
    host_file = directory / "host"
    require(nonempty(host_file) and host_file.read_text(encoding="utf-8").strip() == host,
            f"prepared bundle host mismatch: {host_file}")
    records_path = directory / NATIVE_PACKAGES
    require(nonempty(records_path), f"missing or empty native package list: {records_path}")
    bridge = directory / compiler_library_name()
    require(nonempty(bridge), f"missing or empty compiler bridge: {bridge}")
    archives = {}
    for name in NATIVE_PROVIDERS:
        archive, data = read_native_archive(directory, name, host)
        archives[archive] = data
    ids = resolve_package_records(records_path, packages, "native package")
    providers_release.mkdir(parents=True, exist_ok=True)
    for archive, data in archives.items():
        dest = providers_release / archive
        dest.unlink(missing_ok=True)
        dest.write_bytes(data)
    return {f"lib/shiki/{host}/{archive}": data for archive, data in archives.items()}, ids, bridge


def build(target, provider_ids=(), packages=None):
    """Cargo metadata alone unifies features from the workspace's dev dependencies."""
    artifacts = cargo_artifacts(*CLI_BIN_ARGS)
    built = {a["package_id"] for a in artifacts}
    built.update(provider_ids)
    executables = [Path(a["executable"]) for a in artifacts if a.get("executable")]
    require(len(executables) == 1 and executables[0].name == EXE, "expected a single CLI")
    if packages is None:
        packages = cargo_packages()
    dependencies = [packages[p] for p in sorted(built) if packages[p]["source"]]
    return executables[0], dependencies


LLVM_EXCEPTION = "Apache-2.0 WITH LLVM-exception"
LLVM_EXCEPTION_TEXT = """--- LLVM Exceptions to the Apache 2.0 License ----

As an exception, if, as a result of your compiling your source code, portions
of this Software are embedded into an Object form of such source code, you
may redistribute such embedded portions in such Object form without complying
with the conditions of Sections 4(a), 4(b) and 4(d) of the License.

In addition, if you combine or link compiled forms of this Software with
software that is licensed under the GPLv2 ("Combined Software") and if a
court of competent jurisdiction determines that the patent provision (Section
3), the indemnity provision (Section 9) or other Section of the License
conflicts with the conditions of the GPLv2, you may retroactively and
prospectively choose to deem waived or otherwise exclude such Section(s) of
the License, but only in their entirety and only with respect to the Combined
Software.
"""


def target_dependencies(target):
    """Preview CLI notices without cross-compiling. Releases use build artifacts."""
    tree = run("cargo", "tree", "--locked", "-p", "shiki-cli", "--features", "gpu", "--target", target,
               "--edges", "normal,build", "--prefix", "none", "--format", "{p}")
    for crate in ("shiki-gpu", "shiki-host-providers"):
        tree += run("cargo", "tree", "--locked", "-p", crate, "--target", target,
                    "--edges", "normal,build", "--prefix", "none", "--format", "{p}")
    tree += run("cargo", "tree", "--locked", "-p", "shiki-cli", "--target", "wasm32-wasip1",
                "--edges", "normal,build", "--prefix", "none", "--format", "{p}")
    for platform in (target, "wasm32-wasip1"):
        tree += run("cargo", "tree", "--locked", "-p", "shiki-providers", "--target", platform,
                    "--edges", "normal,build", "--prefix", "none", "--format", "{p}")
    # Include host build dependencies even when previewing a different target.
    metadata = json.loads(run("cargo", "metadata", "--locked", "--format-version", "1"))
    packages = {(p["name"], "v" + p["version"]): p for p in metadata["packages"]}
    keys = {tuple(line.split()[:2]) for line in tree.splitlines()}
    return [packages[key] for key in sorted(keys) if packages[key]["source"]]


# These crates omit the license file from the published tarball. Match
# the locked version, repository and SPDX identifier before using a copy.
EXTRA_NOTICES = {
    ("hexf-parse", "0.2.1", "https://github.com/lifthrasiir/hexf", "CC0-1.0"): "CC0-1.0.txt",
    **{(name, version, "https://github.com/madsmtm/objc2", "MIT"): "objc2-MIT.txt"
       for name, version in (("block2", "0.6.2"), ("objc2", "0.6.5"),
                             ("objc2-encode", "4.1.0"), ("objc2-foundation", "0.3.2"))},
}


def notices(dependencies):
    if isinstance(dependencies, str):
        dependencies = target_dependencies(dependencies)
    rust = Path(run("rustc", "--print", "sysroot").strip()) / "share/doc/rust"
    lock = tomllib.loads((ROOT / "Cargo.lock").read_text(encoding="utf-8"))
    checksums = {(p["name"], p["version"], p["source"]): p["checksum"]
                 for p in lock["package"] if "checksum" in p}
    inventory, texts = [], []
    for dep in dependencies:
        name, version = dep["name"], dep["version"]
        item = {k: dep[k] for k in ("name", "version", "license", "repository", "source")}
        item["checksum"] = checksums[name, version, dep["source"]]
        inventory.append(item)
        directory = Path(dep["manifest_path"]).parent
        texts.append(f"\n=== {name} {version} ({dep['license']}) ===\n")
        paths = sorted(p for p in directory.iterdir()
                       if p.is_file() and p.name.upper().startswith(("LICENSE", "NOTICE", "COPYING")))
        extra = EXTRA_NOTICES.get((name, version, dep["repository"], dep["license"]))
        if not paths and extra:
            paths.append(ROOT / "specification/licenses" / extra)
        if not paths:
            # Some crates declare Apache-2.0 in Cargo.toml but omit the text from the crate.
            choices = [c.strip() for c in dep["license"].replace("/", " OR ").split(" OR ")]
            if "Apache-2.0" in choices:
                texts.append(f"{dep['repository']}\nDistributed under Apache-2.0, see Apache-2.0.txt.\n")
            else:
                require(LLVM_EXCEPTION in choices, f"missing license text for {name}")
                texts.append(f"{dep['repository']}\nDistributed under {LLVM_EXCEPTION}, "
                             f"see Apache-2.0.txt and the exception below.\n\n{LLVM_EXCEPTION_TEXT}")
        for path in paths:
            texts.append(path.read_text(encoding="utf-8"))
    require(inventory, "empty dependency list")
    texts.append("\n=== wasi-libc (wasm32-wasip1 runtime and providers) ===\n"
                 "https://github.com/WebAssembly/wasi-libc\n"
                 "MIT / Apache-2.0 WITH LLVM-exception / BSD-2-Clause\n"
                 "See https://github.com/WebAssembly/wasi-libc/blob/main/LICENSE")
    texts.extend(["\n=== Plate Sans Regular and Bold (Liberation Fonts, SIL OFL 1.1) ===\n",
                  (ROOT / "crates/shiki-syntax/std/plot/FONT-LICENSE.txt").read_text(encoding="utf-8")])
    texts.extend(["\n=== Unicode CLDR 46 ===\n", (ROOT / "specification/CLDR-LICENSE.txt").read_text(encoding="utf-8")])
    return {
        "dependencies.json": encode(inventory),
        "THIRD-PARTY.txt": "\n".join(texts).encode(),
        "Apache-2.0.txt": (rust / "licenses/Apache-2.0.txt").read_bytes(),
        "COPYRIGHT-library.html": (rust / "COPYRIGHT-library.html").read_bytes(),
    }


def pack(path, files):
    with zipfile.ZipFile(path, "w") as archive:
        for name, data in sorted(files.items()):
            entry = zipfile.ZipInfo(f"{path.stem}/{name}")
            entry.create_system = 3
            entry.external_attr = (0o100755 if name == EXE else 0o100644) << 16
            archive.writestr(entry, data, compress_type=zipfile.ZIP_DEFLATED)


def unpack(path, files, work):
    """Only write known paths and require byte equality to the trusted build inputs."""
    with zipfile.ZipFile(path) as archive:
        expected = [f"{path.stem}/{name}" for name in sorted(files)]
        require(archive.namelist() == expected, "archive member mismatch")
        for name, member in zip(sorted(files), expected):
            data = archive.read(member)
            require(data == files[name], f"content mismatch for {name}")
            mode = archive.getinfo(member).external_attr >> 16
            require(mode == (0o100755 if name == EXE else 0o100644), f"wrong mode for {name}")
            dest = work / name
            dest.parent.mkdir(parents=True, exist_ok=True)
            dest.write_bytes(data)
            dest.chmod(mode & 0o777)


def smoke(work, version, target, revision=None):
    def cli(*args):
        return run(work / EXE, *args, cwd=work)

    require(cli("--version").strip() == f"shiki {version}", "wrong CLI version")
    version_meta = json.loads(cli("--version", "--json"))
    require(
        version_meta["version"] == version
        and version_meta["stage2Embedded"] is True
        and version_meta["primaryPipeline"] == "stage2"
        and version_meta["target"] == target
        and (revision is None or version_meta["commit"] == revision),
        f"version metadata mismatch: {version_meta}",
    )
    # Only the unpacked distribution is available here, without the guide sources.
    listing = cli("guide", "list")
    require("generics" in listing and "\x1b" not in listing, "invalid offline guide list")
    for lang, label in (("en", "Example"), ("ja", "例")):
        page = cli("guide", "generics", "--lang", lang)
        require(f"{label} (main.shiki)" in page and "fn main()" in page
                and "shiki run main.shiki" in page and "\x1b" not in page,
                f"invalid offline guide for {lang}")
    doctor = json.loads(cli("doctor", "--format=json"))
    require(
        doctor["version"] == version
        and doctor["primaryPipeline"] == "stage2"
        and doctor.get("stage2Embedded") is True
        and not doctor.get("warnings"),
        "doctor mismatch",
    )
    require(json.loads(cli("--frontend", "stage0", "abi"))["primaryPipeline"] == "stage0",
            "bootstrap recovery unavailable")
    abi = json.loads(cli("abi"))
    require(abi["primaryPipeline"] == "stage2", "missing embedded Stage 2")
    require(abi["targets"]["native"] == target and abi["compilerVersion"] == version, "wrong build")
    require(json.loads(cli("compat", "--against", BASELINE))["compatible"], "edition mismatch")
    # Exercise the linked compiler and its separate JIT trap context. A binary
    # that merely advertises Stage 2 cannot satisfy the --emit core probe.
    probe = work / "probe.shiki"
    probe.write_text("fn main() effects { Console } { println(1 / 0) }", encoding="utf-8")
    require("shiki-core" in cli("build", probe.name, "--emit", "core"), "missing Stage 2 Core")
    trap = subprocess.run([work / EXE, "run", probe.name, "--target", "jit", "--format=json"],
                          cwd=work, capture_output=True, timeout=30)
    require(trap.returncode == 1 and json.loads(trap.stderr)["code"] == "SHK-R002",
            "JIT trap used the wrong runtime")
    # Exercise the embedded proof host without requiring Z3 in the package.
    probe.write_text("import std.bytes\nimport std.fs\n"
                     "theorem imports_ok(n: Nat): n == n by { simp }\n", encoding="utf-8")
    result = cli("prove", probe.name, "--filter", "imports_ok", "--format=json")
    require(json.loads(result)["status"] == "kernel_checked", "stdlib proof check failed")
    # Each task owns its subprocess. Join before writing shared fixtures.
    checks = [
        "examples/text.shiki",
        "examples/eis/nonlinear.shiki",
        "examples/interop/observations.shiki",
        "examples/portable_async.shiki",
        "examples/typed-channels.shiki",
        "examples/serial.shiki",
        "examples/instrument-csv.shiki",
        "examples/web/notes.shiki",
        "examples/account.shiki",
        "examples/units.shiki",
        "examples/cli-tool.shiki",
        "examples/dijkstra.shiki",
        "examples/queues.shiki",
        "examples/tcp-chunks.shiki",
        "examples/wit/main.shiki",
        "examples/database/main.shiki",
        "examples/ai-services.shiki",
        "examples/hdf5.shiki",
        "examples/recursive-adt.shiki",
        "examples/stdin.shiki",
        "examples/files.shiki",
        "examples/pde/main.shiki",
        "examples/plot/publication.shiki",
    ]
    runs = [
        ("examples/hello.shiki", "Hello, Shiki!\n"),
        ("examples/current-ramp.shiki", "2.00 µA/s\n6.00 µC\n"),
        ("examples/imported-macro/main.shiki", "40\n8\n7\n"),
        ("examples/gpu_inference.shiki", "16\n式言語。\n式言語。\n"),
        ("examples/gc.shiki", "(\"batch\", 42)\n2\n(1, 0, 4, 2)\n"),
        ("examples/bigfloat.shiki", "Ok(\"0\")\nOk(\"1\")\n"),
        ("examples/timeseries.shiki", "[Some(0), Some(1), None, Some(4)]\n[Some(-1), None, None, Some(1)]\n"),
        ("examples/resistance.shiki", "2.5 Ohm\n"),
        ("examples/transfer.shiki", "5000\n3300\n"),
        ("examples/ordered_data.shiki", "[\"b\", \"a\", \"c\"]\nSome(Point { current: 2.5, sample: \"a\" })\n6\n[(2.5, 1), (1, 2.5)]\n"),
        ("examples/generator.shiki", "[1, 4, 9, 16, 25]\nSome(1)\ndone\n"),
        ("examples/comptime.shiki", "40\n12\n9\n"),
        ("examples/effects.shiki", "step 40\nstep 41\n42\n"),
        ("examples/complex.shiki", "1000 Hertz\n5 Ohm\n5 Ohm\n"),
        ("examples/bounds.shiki", "13\n"),
        ("examples/neutrality.shiki", "true\n(10, 1, 2, 12)\nErr(\"Composition invariant failed\")\n"),
        ("examples/typestate/main.shiki", "Ok(70)\nErr(\"invalid device id\")\n"),
        ("examples/iterators.shiki", "[12, 18, 24]\nSome(18)\nSome(54)\nErr(\"invalid reading: missing\")\n"),
        ("examples/fft/main.shiki", "8 Hz  1.00 V\n24 Hz  0.50 V\n"),
        ("examples/calibration/main.shiki", "2 points  50.00 Ohm  0.120 V  RMS 25.82 mV\n6 points  50.00 Ohm  0.100 V  RMS 16.33 mV\n"),
        ("examples/autodiff/main.shiki", "Ok((38, [37, 24]))\n50.00 Ohm\n0.100 V\n"),
        ("examples/tensor_grad.shiki", "112.75\n[2.5, 3.5, 9.5, 5.5, 8, 21.5]\nOk([8, 12, 8, 12])\n"),
        ("examples/neural/main.shiki", "Ok(\"1.30915 -> 0.00002\")\n"),
        ("examples/cnn.shiki", "1\n"),
        ("examples/numerics.shiki", "Ok(\"0.367879\")\n"),
        ("examples/classification.shiki", "Ok((1, 1))\n"),
        ("examples/curvature.shiki", "Ok(12)\nOk([2, 2])\nOk(Tensor[F64, 1, 2] [2.0, -2.0])\n"),
        ("examples/multivariate.shiki", "Ok((2, [0, 1, 2]))\n"),
        ("examples/portable.shiki", "Ok(\"2026年01月01日 09:00:00+09:00\")\n"),
        ("examples/formats.shiki", "Ok(\"A 1.25 V\")\n"),
        ("examples/daylight.shiki", "Ok(3600000)\n"),
        ("examples/localization.shiki", "Ok(\"2024年02月29日 12:00:00+09:00  2件  1,234.50 V\")\nOk(\"02/29/2024 12:00:00 PM +09:00  2 readings  1,234.50 V\")\n"),
        ("examples/images.shiki", "Ok([1, 0, 0, 0, 1, 0, 0, 0, 1, 1, 1, 1])\n"),
        ("examples/exact.shiki", "Ok(\"340282366920938463463374607431768211456 0.333333 6.65\")\n"),
        ("examples/type_system.shiki", "[7, 16]\n[2, 1]\n"),
        ("examples/ndarray.shiki", "[-1, 3]\n[3, 2]\n[13, 26, 12, 25, 11, 24]\n"),
        ("examples/dataframe.shiki", "[Some(\"海\"), Some(\"山\")]\n[Some(15), None]\n"),
        ("examples/power.shiki", "10 Watt\n"),
        ("examples/precision.shiki", "None\n255\n[2, 4]\n"),
        ("examples/cycles.shiki", "Ok([\"A\", \"B\"])\nOk([\"A\", \"B\", \"C\", \"D\"])\nOk([])\nErr(\"graph index out of range\")\n"),
    ]

    def verify_run(path, expected):
        require(cli("run", path) == expected, f"incorrect {path} result")

    def proof():
        result = cli("prove", "examples/proof-terms.shiki", "--profile", "strict",
                     "--proof-terms", "--format", "json")
        require(json.loads(result)["status"] == "kernel_checked", "linear proof-term check failed")

    def notebook():
        cells = json.loads(cli("notebook", "examples/notebook.shiki", "--approve", "show"))["cells"]
        require(any(c["name"] == "show" and c["stdout"] == "42\n" for c in cells), "wrong notebook output")

    def docs():
        data = json.loads(cli("doc", "examples/strict.shiki", "--format=json"))
        require(data["theorems"][0]["status"] == "kernel_checked", "missing dependent proof")

    def plot():
        chart = json.loads(cli("run", "examples/plot/main.shiki"))
        require(chart["shiki_plot"] == 1 and len(chart["panels"]) == 2 and
                chart["panels"][1]["y"]["label"] == "残差 (Volt)", "wrong plot output")

    def plot_notebook():
        html = cli("notebook", "examples/plot/notebook.shiki", "--html")
        require("renderNotebook" in html and "histogram" in html, "missing notebook plot")

    with ThreadPoolExecutor(max_workers=min(8, (os.cpu_count() or 4) * 2)) as pool:
        tasks = [pool.submit(cli, "check", path) for path in checks]
        tasks.extend(pool.submit(verify_run, path, expected) for path, expected in runs)
        tasks.extend(pool.submit(test) for test in (proof, notebook, docs, plot, plot_notebook))
        for task in tasks:
            task.result()

    (work / "reports").mkdir()
    (work / "files.json").write_text('{"read_root":"examples","create_root":"reports"}', encoding="utf-8")
    output = cli("run", "examples/measurements.shiki", "--policy", "files.json", "--",
                 "measurements.csv", "report.json")
    expected = {"count": 3, "min_w": 5.0, "mean_w": 6.0, "max_w": 7.0}
    require(json.loads(output) == expected and json.loads((work / "reports/report.json").read_bytes()) == expected,
            "wrong measurement report")
    report = json.loads(cli("run", "examples/eis/main.shiki", "--policy", "files.json", "--",
                            "eis/spectrum.csv", "eis.json", "--fit-rc"))
    fit = report["fit"]
    require(report == json.loads((work / "reports/eis.json").read_bytes()) and len(report["points"]) == 13
            and abs(fit["series_ohm"] - 2) < 1e-10 and abs(fit["parallel_ohm"] - 8) < 1e-10
            and abs(fit["peak_hz"] - 100) < 1e-10 and fit["rms_ohm"] < 1e-10, "EIS fit mismatch")
    tests = subprocess.run([work / EXE, "test", "examples/factorial.shiki", "--format=json"], cwd=work,
                           check=True, capture_output=True, timeout=30)
    summary = json.loads(tests.stderr)
    require(
        summary.get("schemaVersion") == 1
        and summary.get("passed") == 1
        and summary.get("skipped") == 0
        and "failed" not in summary
        and len(summary.get("tests", [])) == 1
        and summary["tests"][0].get("status") == "passed",
        "test discovery failed",
    )
    for backend in ("interpreter", "native"):
        output = cli("run", "examples/text.shiki", "--target", backend)
        require(output == "Some(42)\nNone\nNone\n", f"wrong {backend} result")


def prepare_stage2(work):
    """Use the parity gate's exact Stage 1 producer and verified object capture."""
    from selfhost_determinism import capture, raise_stack_limit

    raise_stack_limit()
    cargo = ["cargo", "build", "--release", "--locked", "-p", "shiki-cli", "--features", "gpu"]
    subprocess.run([*cargo, "--lib", "--example", "stage1"], cwd=ROOT, check=True)
    base = Path(json.loads(run("cargo", "metadata", "--no-deps", "--locked",
                               "--format-version", "1"))["target_directory"]) / "release"
    suffix = Path(EXE).suffix
    stage1 = work / ("stage1" + suffix)
    subprocess.run([base / "examples" / stage1.name, stage1], cwd=ROOT, check=True)
    library = {"darwin": "libshiki_compiler.dylib", "win32": "shiki_compiler.dll.lib"}.get(
        sys.platform, "libshiki_compiler.so")
    capture(argparse.Namespace(directory=work / "stage2", compiler=stage1,
                               compiler_host=base / library, entry=ROOT / "compiler/main.shiki",
                               cc="clang" if suffix else "cc", name="shiki" + suffix))
    return work / "stage2/artifacts"


def rust_host():
    return next(s.removeprefix("host: ") for s in run("rustc", "-vV").splitlines()
                if s.startswith("host: "))


def nonempty(path):
    return path.is_file() and path.stat().st_size > 0


def export_stage2(directory, revision=None):
    if revision is None:
        revision = run("git", "rev-parse", "HEAD").strip()
    with tempfile.TemporaryDirectory(prefix="shiki-bootstrap-") as tmp:
        artifacts = prepare_stage2(Path(tmp))
        directory.mkdir(parents=True, exist_ok=True)
        for name in ("core.json", "target", *STAGE2_NATIVE):
            require(nonempty(artifacts / name), f"missing or empty Stage 2 artifact: {name}")
            shutil.copyfile(artifacts / name, directory / name)
        # The bridge's target label alone does not distinguish CPU architectures.
        (directory / "host").write_text(rust_host(), encoding="utf-8")
        write_revision(directory, revision)


def emit_stage2(artifacts, target_dir, bridge=None):
    if bridge is None:
        subprocess.run(
            ["cargo", "build", "--release", "--locked", "-p", *CLI_GPU_BRIDGE_PACKAGES, "--lib"],
            cwd=ROOT, check=True,
        )
        bridge = target_dir / "release" / compiler_library_name()
    # Match the binary bridge's --save-temps invocation, using its captured JSON as input.
    (artifacts / "deterministic").touch()
    scalars = [ord(c) for c in str(artifacts)]
    path = (ctypes.c_int64 * len(scalars))(*scalars)
    lib = ctypes.CDLL(str(bridge))
    try:
        emit = lib.shiki_emit_v1
        emit.argtypes = [ctypes.POINTER(ctypes.c_int64), ctypes.c_size_t]
        emit.restype = ctypes.c_int64
        status = emit(path, len(path))
    finally:
        if os.name == "nt":
            # The subsequent GPU build must be able to replace this DLL.
            import _ctypes
            _ctypes.FreeLibrary(lib._handle)
    if status:
        error = artifacts / "error.txt"
        detail = error.read_text(encoding="utf-8", errors="replace") if error.is_file() else "no diagnostic"
        raise ValueError(f"shiki_emit_v1 failed ({status}): {detail}")


def validate_stage2_core(core):
    def invalid_number(value):
        raise ValueError(f"invalid number: {value}")

    require(nonempty(core), f"missing or empty Stage 2 artifact: {core}")
    try:
        request = json.loads(core.read_bytes(), parse_constant=invalid_number)
    except ValueError as exc:
        raise ValueError(f"invalid Stage 2 core.json: {exc}") from exc
    require(isinstance(request, dict) and request.get("profile") == "compiler-bootstrap"
            and type(request.get("host_abi")) is int and request["host_abi"] == 1,
            "expected compiler-bootstrap core.json with host_abi 1")


def reuse_stage2(directory, work, target_dir, host, bridge=None, revision=None):
    verify_revision(directory, revision, "Stage 2 bundle")
    core = directory / "core.json"
    validate_stage2_core(core)
    if host.endswith("-msvc"):
        expected = "msvc"
    elif host.endswith("-windows-gnu"):
        expected = "mingw"
    else:
        expected = "macos" if sys.platform == "darwin" else sys.platform
    target = directory / "target"
    producer = directory / "host"
    artifacts = work / "stage2/artifacts"
    artifacts.mkdir(parents=True)
    if (target.is_file() and target.read_text(encoding="utf-8").strip() == expected
            and (not producer.exists() or producer.read_text(encoding="utf-8").strip() == host)
            and all(nonempty(directory / name) for name in STAGE2_NATIVE)):
        for name in STAGE2_NATIVE:
            shutil.copyfile(directory / name, artifacts / name)
    else:
        shutil.copyfile(core, artifacts / "core.json")
        emit_stage2(artifacts, target_dir, bridge=bridge)
    for name in STAGE2_NATIVE:
        require(nonempty(artifacts / name), f"missing or empty Stage 2 artifact: {name}")
    return artifacts


def main():
    parser = argparse.ArgumentParser()
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--target")
    mode.add_argument("--export-wasi-dir", type=Path, help="build only the portable WASI artifacts")
    mode.add_argument("--export-stage2-dir", type=Path, help="capture Stage 2 Core and native artifacts")
    parser.add_argument("--prepare", action="store_true",
                        help="pre-build native provider archives and compiler bridge into --output")
    parser.add_argument("--wasi-dir", type=Path, help="reuse WASI artifacts (default: SHIKI_PREBUILT_WASI_DIR)")
    parser.add_argument("--stage2-dir", type=Path, help="reuse Stage 2 Core (default: SHIKI_PREBUILT_STAGE2_DIR)")
    parser.add_argument("--prepared-dir", type=Path,
                        help="reuse pre-built native providers and bridge (default: SHIKI_PREBUILT_NATIVE_DIR)")
    parser.add_argument("--output", type=Path, default=ROOT / "target/candidate")
    args = parser.parse_args()
    if not args.target and args.prepare:
        parser.error("--prepare requires --target")
    if not args.target and args.wasi_dir:
        parser.error("--wasi-dir requires --target")
    if not args.target and args.stage2_dir:
        parser.error("--stage2-dir requires --target")
    if not args.target and args.prepared_dir:
        parser.error("--prepared-dir requires --target")
    if args.prepare and (args.wasi_dir or args.stage2_dir or args.prepared_dir):
        parser.error("--prepare cannot be combined with --wasi-dir, --stage2-dir, or --prepared-dir")
    revision = run("git", "rev-parse", "HEAD").strip()
    require(os.environ.get("GITHUB_SHA", revision) == revision, "unexpected checkout")
    os.environ.pop("SHIKI_STAGE2_DIR", None)
    os.environ.pop("SHIKI_PROVIDERS_DIR", None)
    if args.export_stage2_dir:
        export_stage2(args.export_stage2_dir, revision=revision)
        return
    target_dir = Path(json.loads(run("cargo", "metadata", "--locked", "--no-deps",
                                     "--format-version", "1"))["target_directory"])
    release = target_dir / "wasm32-wasip1/release"
    if args.export_wasi_dir:
        export_wasi(release, args.export_wasi_dir, revision=revision)
        return

    host = rust_host()
    require(host == args.target, f"expected {args.target}, got {host}")
    if args.prepare:
        export_prepared(target_dir, host, args.output, revision=revision)
        return

    version = json.loads((ROOT / "capabilities.json").read_bytes())["version"]
    files = {p: (ROOT / p).read_bytes() for p in (*SAMPLES, BASELINE, "LICENSE")}
    wasi_dir = args.wasi_dir or os.environ.get("SHIKI_PREBUILT_WASI_DIR")
    stage2_dir = args.stage2_dir or os.environ.get("SHIKI_PREBUILT_STAGE2_DIR")
    prepared_dir = args.prepared_dir or os.environ.get("SHIKI_PREBUILT_NATIVE_DIR")
    packages = cargo_packages() if (wasi_dir or prepared_dir) else None
    with tempfile.TemporaryDirectory(prefix="shiki-bootstrap-") as tmp:
        tmp_path = Path(tmp)
        if prepared_dir:
            providers_root = tmp_path / "providers"
            wasi_release = providers_root / "wasm32-wasip1/release"
            if wasi_dir:
                provider_ids = stage_wasi(Path(wasi_dir), wasi_release, packages, revision=revision)
            else:
                provider_ids = build_wasi(target_dir)
                copy_wasi(release, wasi_release)
            native_files, native_ids, bridge = stage_prepared(
                Path(prepared_dir), providers_root / "release", host, packages, revision=revision
            )
            provider_ids.update(native_ids)
            files.update(native_files)
            providers_dir = providers_root
        else:
            provider_ids = (stage_wasi(Path(wasi_dir), release, packages, revision=revision)
                            if wasi_dir else build_wasi(target_dir))
            provider_ids.update(build_native_deps())
            for name in NATIVE_PROVIDERS:
                archive, data = read_native_archive(target_dir / "release", name, host)
                files[f"lib/shiki/{host}/{archive}"] = data
            candidate_bridge = target_dir / "release" / compiler_library_name()
            bridge = candidate_bridge if nonempty(candidate_bridge) else None
            providers_dir = target_dir

        artifacts = (reuse_stage2(Path(stage2_dir), tmp_path, target_dir, host,
                                  bridge=bridge, revision=revision)
                     if stage2_dir else prepare_stage2(tmp_path))
        os.environ["SHIKI_PROVIDERS_DIR"] = str(providers_dir)
        os.environ["SHIKI_STAGE2_DIR"] = str(artifacts)
        try:
            cli, dependencies = build(host, provider_ids, packages)
        finally:
            del os.environ["SHIKI_STAGE2_DIR"]
            if prepared_dir:
                del os.environ["SHIKI_PROVIDERS_DIR"]
    files[EXE] = cli.read_bytes()
    files.update(notices(dependencies))
    info = {"schemaVersion": 1, "version": version, "target": host, "revision": revision,
            "rustc": run("rustc", "--version").strip(), "cliSha256": sha(files[EXE])}
    files["manifest.json"] = encode({**info, "files": {k: sha(v) for k, v in files.items()}})
    args.output.mkdir(parents=True, exist_ok=True)
    path = args.output / f"shiki-{version}-{host}.zip"
    pack(path, files)
    with tempfile.TemporaryDirectory(prefix="shiki rc ") as tmp:
        unpack(path, files, Path(tmp))
        smoke(Path(tmp), version, host, revision=revision)
    checksum = sha(path.read_bytes())
    path.with_suffix(".zip.sha256").write_bytes(f"{checksum}  {path.name}\n".encode())
    path.with_suffix(".json").write_bytes(encode({
        **info, "file": path.name, "sha256": checksum, "bytes": path.stat().st_size,
        "status": "passed",
    }))
    print(checksum, path.name)


if __name__ == "__main__":
    main()
