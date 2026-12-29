from concurrent.futures import ThreadPoolExecutor
import ctypes
import json
import os
import tempfile
import threading
import unittest
import zipfile
from pathlib import Path
from unittest.mock import call, patch

from candidate import (CLI_BIN_ARGS, CLI_GPU_BRIDGE_PACKAGES, EXE, NATIVE_PROVIDER_PACKAGES, ROOT,
                       SAMPLES, WASI_DOMAIN_MODULES, WASI_PROVIDER_DOMAINS, WASI_PROVIDER_PROFILE,
                       build, main, notices, pack, prepare_stage2, reuse_stage2, smoke,
                       stage_prepared, stage_wasi, strip_wasm_custom_sections, target_dependencies,
                       unpack)


class CandidateTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.work = Path(tmp.name)
        self.zip = self.work / "test.zip"
        self.files = {EXE: b"cli", "examples/sample": b"example"}
        pack(self.zip, self.files)

    @patch("candidate.run")
    @patch("candidate.subprocess.run")
    def test_inventory_uses_built_packages_only(self, cargo, metadata):
        cargo.return_value.stdout = b"\n".join(json.dumps(a).encode() for a in [
            {"reason": "compiler-artifact", "package_id": "cli", "executable": EXE},
            {"reason": "compiler-artifact", "package_id": "normal"},
            {"reason": "compiler-artifact", "package_id": "normal"},
            {"reason": "build-finished", "success": True},
        ])
        metadata.return_value = json.dumps({"packages": [
            {"id": "cli", "source": None},
            {"id": "normal", "source": "registry"},
            {"id": "dev-only", "source": "registry"},
            {"id": "provider-only", "source": "registry"},
        ]})
        cli, dependencies = build("host", {"normal", "provider-only"})
        self.assertEqual(
            cargo.call_args.args[0],
            ["cargo", "build", "--release", "--locked", "-p", *CLI_BIN_ARGS,
             "--message-format=json-render-diagnostics"],
        )
        self.assertEqual(cli, Path(EXE))
        self.assertEqual([p["id"] for p in dependencies], ["normal", "provider-only"])

    @patch("candidate.run")
    def test_locked_gpu_notices_cover_crates_without_packaged_text(self, run):
        rust = self.work / "share/doc/rust"
        (rust / "licenses").mkdir(parents=True)
        (rust / "licenses/Apache-2.0.txt").touch()
        (rust / "COPYRIGHT-library.html").touch()
        run.return_value = str(self.work)
        deps = [
            dict(name="hexf-parse", version="0.2.1", license="CC0-1.0", repository="https://github.com/lifthrasiir/hexf"),
            dict(name="objc2", version="0.6.5", license="MIT", repository="https://github.com/madsmtm/objc2"),
        ]
        for dep in deps:
            dep.update(source="registry+https://github.com/rust-lang/crates.io-index",
                       manifest_path=str(self.work / "Cargo.toml"))
        text = notices(deps)["THIRD-PARTY.txt"]
        self.assertIn(b"Plate Sans Regular and Bold", text)
        self.assertIn(b"SIL OPEN FONT LICENSE Version 1.1", text)
        self.assertIn(b"CC0 1.0 Universal", text)
        self.assertIn(b"Permission is hereby granted", text)
        deps[1]["repository"] = "unrelated"
        with self.assertRaisesRegex(ValueError, "missing license text"):
            notices(deps)

    @patch("candidate.run")
    def test_preview_covers_runner_and_both_providers(self, cargo):
        packages = []
        def output(*args):
            if args[1] == "metadata":
                return json.dumps({"packages": packages})
            name = args[args.index("-p") + 1] + "-" + args[args.index("--target") + 1]
            packages.append({"name": name, "version": "1", "source": "registry"})
            return name + " v1\n"
        cargo.side_effect = output
        self.assertEqual({p["name"] for p in target_dependencies("host")},
                         {f"{crate}-{target}" for crate in ("shiki-cli", "shiki-providers")
                          for target in ("host", "wasm32-wasip1")}
                         | {"shiki-gpu-host", "shiki-host-providers-host"})

    @patch("selfhost_determinism.raise_stack_limit")
    @patch("selfhost_determinism.capture")
    @patch("candidate.run")
    @patch("candidate.subprocess.run")
    def test_prepare_stage2_builds_only_library_and_example(self, run, metadata, capture, stack):
        metadata.return_value = json.dumps({"target_directory": str(self.work)})
        self.assertEqual(prepare_stage2(self.work), self.work / "stage2/artifacts")
        stage1 = "stage1" + Path(EXE).suffix
        self.assertEqual([c.args[0] for c in run.call_args_list], [
            ["cargo", "build", "--release", "--locked", "-p", "shiki-cli", "--features", "gpu", "--lib", "--example", "stage1"],
            [self.work / "release/examples" / stage1, self.work / stage1],
        ])
        self.assertEqual(capture.call_args.args[0].compiler, self.work / stage1)

    @patch("candidate.ThreadPoolExecutor", wraps=ThreadPoolExecutor)
    @patch("candidate.os.cpu_count", return_value=4)
    @patch("candidate.subprocess.run")
    @patch("candidate.run")
    def test_smoke_joins_parallel_checks_before_writing_reports(self, run, trap, cpu, pool):
        trap.return_value.returncode = 1
        trap.return_value.stderr = b'{"code":"SHK-R002"}'
        pair = threading.Barrier(2, timeout=5)
        completed = threading.Event()

        def probe(exe, command, *args, cwd):
            if command == "guide":
                if args == ("list",):
                    return "generics\n"
                label = {"en": "Example", "ja": "例"}[args[-1]]
                return f"{label} (main.shiki)\n\nfn main() {{}}\n\nshiki run main.shiki\n"
            if command == "check" and args[0] in {"examples/text.shiki", "examples/eis/nonlinear.shiki"}:
                self.assertTrue((cwd / "probe.shiki").exists())
                self.assertFalse((cwd / "reports").exists())
                pair.wait()
                if args[0] == "examples/text.shiki":
                    raise ValueError("parallel check failed")
                completed.set()
            if command == "prove" and args[0] == "probe.shiki":
                source = (cwd / args[0]).read_text(encoding="utf-8")
                self.assertIn("import std.bytes", source)
                self.assertIn("import std.fs", source)
                return '{"status":"kernel_checked"}'
            if command == "abi":
                return json.dumps({"primaryPipeline": "stage2",
                                   "targets": {"native": "host"}, "compilerVersion": "1"})
            if command == "--version" and args == ("--json",):
                return json.dumps({
                    "version": "1",
                    "commit": "rev",
                    "stage2Embedded": True,
                    "primaryPipeline": "stage2",
                    "target": "host",
                })
            return {"--version": "shiki 1",
                    "doctor": '{"version":"1","primaryPipeline":"stage2","stage2Embedded":true,"warnings":[]}',
                    "--frontend": '{"primaryPipeline":"stage0"}', "compat": '{"compatible":true}',
                    "build": "shiki-core"}.get(command, "")

        run.side_effect = probe
        with self.assertRaisesRegex(ValueError, "parallel check failed"):
            smoke(self.work, "1", "host")
        run.assert_has_calls([
            call(self.work / EXE, "guide", "list", cwd=self.work),
            call(self.work / EXE, "guide", "generics", "--lang", "en", cwd=self.work),
            call(self.work / EXE, "guide", "generics", "--lang", "ja", cwd=self.work),
        ])
        run.assert_any_call(self.work / EXE, "prove", "probe.shiki", "--filter", "imports_ok",
                            "--format=json", cwd=self.work)
        pool.assert_called_once_with(max_workers=8)
        self.assertTrue(completed.is_set())
        self.assertFalse((self.work / "reports").exists())

    def test_deterministic_order_and_roundtrip(self):
        expected = self.zip.read_bytes()
        pack(self.zip, dict(reversed(list(self.files.items()))))
        self.assertEqual(self.zip.read_bytes(), expected)
        unpack(self.zip, self.files, self.work)
        self.assertEqual((self.work / EXE).read_bytes(), b"cli")

    def test_reject_changed_executable(self):
        pack(self.zip, {**self.files, EXE: b"changed"})
        with self.assertRaisesRegex(ValueError, "content mismatch"):
            unpack(self.zip, self.files, self.work)
        self.assertFalse((self.work / EXE).exists())

    def test_reject_missing_file(self):
        pack(self.zip, {EXE: b"cli"})
        with self.assertRaisesRegex(ValueError, "member mismatch"):
            unpack(self.zip, self.files, self.work)

    def test_reject_unexpected_path_before_writing(self):
        with zipfile.ZipFile(self.zip, "a") as archive:
            archive.writestr("../outside", b"unexpected")
        with self.assertRaisesRegex(ValueError, "member mismatch"):
            unpack(self.zip, self.files, self.work)
        self.assertFalse((self.work / EXE).exists())

    def test_quickstart_hello_example_is_packaged(self):
        self.assertIn("examples/hello.shiki", SAMPLES)
        self.assertTrue((ROOT / "examples/hello.shiki").is_file())


class Stage2Test(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.bundle = self.root / "bundle"
        self.bundle.mkdir()
        self.target = self.root / "cargo"
        self.host = "x86_64-unknown-linux-gnu"
        self.native = {"program.o": b"object", "runtime.c": b"runtime", "compiler_host.c": b"host"}
        self.core = self.bundle / "core.json"
        self.core.write_bytes(b'{"profile":"compiler-bootstrap","host_abi":1}')
        (self.bundle / "target").write_bytes(b"linux")
        for name, data in self.native.items():
            (self.bundle / name).write_bytes(data)
        self.enterContext(patch.dict(os.environ, GITHUB_SHA="revision"))

    @patch("candidate.run")
    @patch("candidate.prepare_stage2")
    def test_export_copies_only_core_and_native_inputs(self, prepare, run):
        prepare.return_value = self.bundle
        (self.bundle / "core.txt").write_bytes(b"dump")
        run.side_effect = ["revision", "host: " + self.host]
        output = self.root / "dist/stage2"
        with patch("sys.argv", ["candidate.py", "--export-stage2-dir", str(output)]):
            main()
        prepare.assert_called_once()
        self.assertEqual({p.name: p.read_bytes() for p in output.iterdir()},
                         {**self.native, "core.json": self.core.read_bytes(), "target": b"linux",
                          "host": self.host.encode(), "revision": b"revision"})

    @patch("sys.stderr")
    def test_reuse_flags_require_target(self, stderr):
        for flags in (["--stage2-dir", "in"], ["--wasi-dir", "in"], ["--prepared-dir", "in"],
                      ["--prepare"], ["--target", "host"], ["--export-wasi-dir", "out"]):
            with self.subTest(flags=flags), patch("sys.argv", ["candidate.py", "--export-stage2-dir", "out",
                                                               *flags]), self.assertRaises(SystemExit):
                main()
        for conflict in (["--wasi-dir", "in"], ["--stage2-dir", "in"], ["--prepared-dir", "in"]):
            with self.subTest(conflict=conflict), patch(
                "sys.argv", ["candidate.py", "--target", "host", "--prepare", *conflict]
            ), self.assertRaises(SystemExit):
                main()

    @patch("candidate.emit_stage2")
    def test_reuse_matching_target_without_building(self, emit):
        for platform, host, label in (("linux", self.host, "linux"),
                                      ("linux", "aarch64-unknown-linux-gnu", "linux"),
                                      ("darwin", "aarch64-apple-darwin", "macos"),
                                      ("win32", "x86_64-pc-windows-msvc", "msvc"),
                                      ("win32", "x86_64-pc-windows-gnu", "mingw")):
            with self.subTest(host=host), patch("sys.platform", platform):
                (self.bundle / "target").write_bytes(label.encode())
                (self.bundle / "host").write_bytes(host.encode())
                output = reuse_stage2(self.bundle, self.root / f"{label}-{host}", self.target, host)
                self.assertEqual(output, self.root / f"{label}-{host}" / "stage2/artifacts")
                self.assertEqual({p.name: p.read_bytes() for p in output.iterdir()}, self.native)
        emit.assert_not_called()

    @patch("candidate.ctypes.CDLL")
    @patch("candidate.subprocess.run")
    def test_foreign_target_emits_from_json_with_deterministic_marker(self, cargo, load):
        if os.name == "nt":
            self.enterContext(patch("_ctypes.FreeLibrary"))

        def emit(path, length):
            output = Path("".join(chr(path[i]) for i in range(length)))
            self.assertEqual((output / "core.json").read_bytes(), self.core.read_bytes())
            self.assertEqual((output / "deterministic").read_bytes(), b"")
            for name, data in self.native.items():
                self.assertFalse((output / name).exists())
                (output / name).write_bytes(b"native-" + data)
            return 0

        fn = load.return_value.shiki_emit_v1
        fn.side_effect = emit
        for platform, host, library in (("darwin", "aarch64-apple-darwin", "libshiki_compiler.dylib"),
                                        ("win32", "x86_64-pc-windows-msvc", "shiki_compiler.dll"),
                                        ("linux", "aarch64-unknown-linux-gnu", "libshiki_compiler.so")):
            with self.subTest(host=host), patch("sys.platform", platform):
                (self.bundle / "host").write_bytes(self.host.encode())
                output = reuse_stage2(self.bundle, self.root / "式 🧪" / platform, self.target, host)
                self.assertEqual(cargo.call_args.args[0],
                                 ["cargo", "build", "--release", "--locked", "-p", *CLI_GPU_BRIDGE_PACKAGES, "--lib"])
                load.assert_called_with(str(self.target / "release" / library))
                self.assertEqual(fn.argtypes, [ctypes.POINTER(ctypes.c_int64), ctypes.c_size_t])
                self.assertEqual(fn.restype, ctypes.c_int64)
                for name, data in self.native.items():
                    self.assertEqual((output / name).read_bytes(), b"native-" + data)

    @patch("candidate.emit_stage2")
    def test_rejects_invalid_core_before_reuse_or_emission(self, emit):
        self.core.unlink()
        for data in (None, b"", b"{", b"[]", b"{}", b'{"profile":"user","host_abi":1}',
                     b'{"profile":"compiler-bootstrap","host_abi":true}',
                     b'{"profile":"compiler-bootstrap","host_abi":2}',
                     b'{"profile":"compiler-bootstrap","host_abi":1,"x":NaN}'):
            if data is not None:
                self.core.write_bytes(data)
            with self.subTest(data=data), self.assertRaisesRegex(ValueError, "core.json"):
                reuse_stage2(self.bundle, self.root, self.target, self.host)
        emit.assert_not_called()

    @patch("sys.platform", "linux")
    @patch("candidate.ctypes.CDLL")
    @patch("candidate.subprocess.run")
    def test_incomplete_bundle_reemits_and_checks_status_and_outputs(self, cargo, load):
        if os.name == "nt":
            self.enterContext(patch("_ctypes.FreeLibrary"))
        (self.bundle / "program.o").write_bytes(b"")
        def fail(path, length):
            (self.root / "stage2/artifacts/error.txt").write_bytes(b"Core verification failed")
            return 2
        fn = load.return_value.shiki_emit_v1
        fn.side_effect = fail
        with self.assertRaisesRegex(ValueError, "shiki_emit_v1.*2.*Core verification failed"):
            reuse_stage2(self.bundle, self.root, self.target, self.host)
        fn.side_effect = None
        fn.return_value = 0
        with self.assertRaisesRegex(ValueError, "program.o"):
            reuse_stage2(self.bundle, self.root / "retry", self.target, self.host)

    @patch("candidate.emit_stage2")
    def test_reuse_stage2_rejects_missing_or_mismatched_revision(self, emit):
        with self.assertRaisesRegex(ValueError, "missing or empty Stage 2 bundle revision"):
            reuse_stage2(self.bundle, self.root / "missing", self.target, self.host, revision="expected-sha")
        (self.bundle / "revision").write_text("stale-sha", encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "Stage 2 bundle revision mismatch"):
            reuse_stage2(self.bundle, self.root / "stale", self.target, self.host, revision="expected-sha")
        emit.assert_not_called()
        (self.bundle / "revision").write_text("expected-sha", encoding="utf-8")
        with patch("sys.platform", "linux"):
            output = reuse_stage2(self.bundle, self.root / "ok", self.target, self.host, revision="expected-sha")
        self.assertEqual({p.name: p.read_bytes() for p in output.iterdir()}, self.native)
        emit.assert_not_called()


class WasiTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.target = self.root / "custom-target"
        self.release = self.target / "wasm32-wasip1/release"
        self.bundle = self.root / "wasi"
        self.modules = {
            "shiki.wasm": b"runner",
            "shiki_providers.wasm": b"providers",
            **{name: f"domain:{name}".encode() for name in WASI_DOMAIN_MODULES},
        }
        self.record = dict(name="guest", version="1", source="registry")
        self.cache = self.root / "registry/guest"
        self.package = dict(self.record, license="MIT", repository=None,
                            manifest_path=str(self.cache / "Cargo.toml"))
        self.enterContext(patch.dict(os.environ, GITHUB_SHA="revision", SHIKI_PREBUILT_WASI_DIR="",
                                     SHIKI_PREBUILT_STAGE2_DIR="", SHIKI_PREBUILT_NATIVE_DIR=""))

    def write_bundle(self):
        self.bundle.mkdir()
        for name, data in self.modules.items():
            (self.bundle / name).write_bytes(data)
        (self.bundle / "wasi-packages.json").write_text(json.dumps([self.record]), encoding="utf-8")
        (self.bundle / "revision").write_text("revision", encoding="utf-8")

    @patch("candidate.cargo_artifacts")
    @patch("candidate.run")
    def test_export_builds_both_modules_and_only_records_external_artifacts(self, run, artifacts):
        self.release.mkdir(parents=True)
        for name, data in self.modules.items():
            (self.release / name).write_bytes(data)
        workspace = "path+file:///home/runner/work/shiki#shiki-cli@1"
        runner = dict(self.record, name="runner")
        run.side_effect = ["revision", json.dumps({"target_directory": str(self.target)}),
                           json.dumps({"packages": [{"id": workspace, "source": None},
                                                    dict(self.record, id="linux-guest"),
                                                    dict(runner, id="linux-runner"),
                                                    dict(self.record, id="dev", name="dev")]})]
        artifacts.side_effect = [
            [{"package_id": "linux-guest"}],
            *([[{"package_id": "linux-guest"}]] * len(WASI_PROVIDER_DOMAINS)),
            [{"package_id": workspace}, {"package_id": "linux-guest"},
             {"package_id": "linux-runner"}],
        ]
        with patch("sys.argv", ["candidate.py", "--export-wasi-dir", str(self.bundle)]):
            main()
        provider_call = artifacts.call_args_list[0]
        domain_calls = artifacts.call_args_list[1:-1]
        runner_call = artifacts.call_args_list[-1]
        self.assertEqual(
            provider_call,
            call("shiki-providers", "--target", "wasm32-wasip1", profile=WASI_PROVIDER_PROFILE),
        )
        self.assertEqual(
            domain_calls,
            [
                call("shiki-providers", "--target", "wasm32-wasip1",
                     "--no-default-features", "--features", features,
                     profile=WASI_PROVIDER_PROFILE)
                for _, features in WASI_PROVIDER_DOMAINS
            ],
        )
        self.assertEqual(runner_call.args, ("shiki-cli", "--bin", "shiki", "--target", "wasm32-wasip1"))
        self.assertEqual(runner_call.kwargs["env"]["CARGO_TARGET_WASM32_WASIP1_RUSTFLAGS"],
                         "-C link-arg=-zstack-size=33554432 -C strip=symbols")
        self.assertEqual(json.loads((self.bundle / "wasi-packages.json").read_bytes()), [self.record, runner])
        for name, data in self.modules.items():
            self.assertEqual((self.bundle / name).read_bytes(), data)
        self.assertEqual((self.bundle / "revision").read_text(encoding="utf-8"), "revision")

    def test_strip_wasm_custom_sections_drops_name_and_producers_only(self):
        def custom(name, payload):
            raw_name = name.encode()
            body = bytes([len(raw_name)]) + raw_name + payload
            return bytes([0, len(body)]) + body

        header = b"\0asm\x01\0\0\0"
        type_section = b"\x01\x01\x00"
        keep_custom = custom("shiki.meta", b"ok")
        wasm = header + type_section + custom("name", b"syms") + custom("producers", b"rustc") + keep_custom
        self.assertEqual(strip_wasm_custom_sections(wasm), header + type_section + keep_custom)
        self.assertEqual(strip_wasm_custom_sections(b"not-wasm"), b"not-wasm")

    def prepare_checkout(self):
        (self.target / "release").mkdir(parents=True)
        for name in ("gpu", "host_providers", "providers"):
            (self.target / "release" / f"libshiki_{name}.a").write_bytes(b"!<arch>\n" + name.encode())
        (self.root / EXE).write_bytes(b"binary")
        (self.root / "LICENSE").write_bytes(b"license")
        (self.root / "capabilities.json").write_bytes(b'{"version":"1"}')
        (self.root / "Cargo.lock").write_bytes(b'[[package]]\nname="guest"\nversion="1"\n'
                                              b'source="registry"\nchecksum="locked"\n')
        for path in ("specification/edition-2026.json", "specification/CLDR-LICENSE.txt",
                     "crates/shiki-syntax/std/plot/FONT-LICENSE.txt",
                     "share/doc/rust/COPYRIGHT-library.html", "share/doc/rust/licenses/Apache-2.0.txt"):
            (self.root / path).parent.mkdir(parents=True, exist_ok=True)
            (self.root / path).write_bytes(b"fixture")

        self.enterContext(patch("candidate.ROOT", self.root))
        self.enterContext(patch("candidate.SAMPLES", ()))
        self.prepare = self.enterContext(patch("candidate.prepare_stage2", return_value=self.root / "stage2"))
        self.enterContext(patch("candidate.smoke"))
        self.enterContext(patch("builtins.print"))

    @patch("candidate.cargo_artifacts")
    @patch("candidate.run")
    def test_prebuilt_resolves_local_ids_and_packages_licenses(self, run, artifacts):
        self.prepare_checkout()
        self.write_bundle()
        workspace = "path+file:///D:/a/shiki#shiki-cli@1"
        packages = [{"id": workspace, "source": None}, dict(self.package, id="windows-guest"),
                    dict(self.package, id="other-source", source="other")]

        def command(*args):
            if args[:2] == ("cargo", "metadata"):
                return json.dumps({"target_directory": str(self.target), "packages": packages})
            if args[:2] == ("cargo", "fetch"):
                self.cache.mkdir(parents=True)
                (self.cache / "LICENSE").write_bytes(b"Guest license text")
                return ""
            return {("git", "rev-parse", "HEAD"): "revision", ("rustc", "-vV"): "host: host",
                    ("rustc", "--version"): "rustc 1", ("rustc", "--print", "sysroot"): str(self.root)}[args]

        run.side_effect = command
        argv = ["candidate.py", "--target", "host", "--output", str(self.root)]
        stage2 = self.root / "stage2"
        flags = ["--wasi-dir", str(self.bundle), "--stage2-dir", str(stage2)]
        for options, wasi_default, stage2_default in [(flags, "ignored", "ignored"), ([], str(self.bundle), str(stage2))]:
            with self.subTest(flags=options), patch("sys.argv", argv + options), \
                    patch.dict(os.environ, SHIKI_PREBUILT_WASI_DIR=wasi_default,
                               SHIKI_PREBUILT_STAGE2_DIR=stage2_default), \
                    patch("candidate.reuse_stage2", return_value=stage2) as reuse:
                artifacts.reset_mock()
                artifacts.side_effect = [[{"package_id": workspace}],
                                         [{"package_id": "windows-guest"}],
                                         [{"package_id": workspace, "executable": str(self.root / EXE)}]]
                main()
                self.prepare.assert_not_called()
                self.assertEqual(reuse.call_args.args[0], stage2)
                self.assertEqual(artifacts.call_args_list, [
                    call(*NATIVE_PROVIDER_PACKAGES),
                    call(*CLI_GPU_BRIDGE_PACKAGES, "--lib"),
                    call(*CLI_BIN_ARGS)])
                self.assertEqual(os.environ["SHIKI_PROVIDERS_DIR"], str(self.target))
                for name, data in self.modules.items():
                    self.assertEqual((self.release / name).read_bytes(), data)
                with zipfile.ZipFile(self.root / "shiki-1-host.zip") as archive:
                    for name in ("gpu", "host_providers", "providers"):
                        data = archive.read(f"shiki-1-host/lib/shiki/host/libshiki_{name}.a")
                        self.assertEqual(data, b"!<arch>\n" + name.encode())
                    inventory = json.loads(archive.read("shiki-1-host/dependencies.json"))
                    self.assertEqual(inventory, [dict(self.record, license="MIT", repository=None, checksum="locked")])
                    self.assertIn(b"Guest license text", archive.read("shiki-1-host/THIRD-PARTY.txt"))
        self.assertEqual([c for c in run.call_args_list if c.args[:2] == ("cargo", "fetch")],
                         [call("cargo", "fetch", "--locked", "--target", "wasm32-wasip1")])

    @patch("candidate.cargo_artifacts")
    @patch("candidate.run")
    def test_default_build_compiles_wasi_locally(self, run, artifacts):
        self.prepare_checkout()
        self.cache.mkdir(parents=True)
        (self.cache / "LICENSE").write_bytes(b"Guest license text")
        packages = [dict(self.package, id="guest"), {"id": "cli", "source": None}]
        metadata = json.dumps({"target_directory": str(self.target), "packages": packages})
        run.side_effect = ["revision", metadata, "host: host", metadata, str(self.root), "rustc 1"]
        artifacts.side_effect = [[], *([[]] * len(WASI_PROVIDER_DOMAINS)), [], [], [{"package_id": "guest"}],
                                 [{"package_id": "cli", "executable": str(self.root / EXE)}]]
        with patch("sys.argv", ["candidate.py", "--target", "host", "--output", str(self.root)]):
            main()
        self.prepare.assert_called_once()
        self.assertEqual([c.args for c in artifacts.call_args_list if "--target" in c.args], [
            ("shiki-providers", "--target", "wasm32-wasip1"),
            *[("shiki-providers", "--target", "wasm32-wasip1", "--no-default-features", "--features", features)
              for _, features in WASI_PROVIDER_DOMAINS],
            ("shiki-cli", "--bin", "shiki", "--target", "wasm32-wasip1"),
        ])
        self.assertEqual([c.args for c in artifacts.call_args_list if "--target" not in c.args], [
            NATIVE_PROVIDER_PACKAGES,
            (*CLI_GPU_BRIDGE_PACKAGES, "--lib"),
            CLI_BIN_ARGS,
        ])

    @patch("candidate.cargo_artifacts")
    @patch("candidate.run")
    def test_prepare_exports_unified_native_bundle_and_prepared_dir_skips_rebuild(self, run, artifacts):
        self.prepare_checkout()
        self.write_bundle()
        self.cache.mkdir(parents=True)
        (self.cache / "LICENSE").write_bytes(b"Guest license text")
        bridge_name = {"darwin": "libshiki_compiler.dylib", "win32": "shiki_compiler.dll"}.get(
            os.sys.platform, "libshiki_compiler.so"
        )
        (self.target / "release" / bridge_name).write_bytes(b"bridge-so")
        workspace = "path+file:///work/shiki#shiki-cli@1"
        packages = [{"id": workspace, "source": None}, dict(self.package, id="native-guest")]

        def command(*args):
            if args[:2] == ("cargo", "metadata"):
                return json.dumps({"target_directory": str(self.target), "packages": packages})
            return {("git", "rev-parse", "HEAD"): "revision", ("rustc", "-vV"): "host: host",
                    ("rustc", "--version"): "rustc 1", ("rustc", "--print", "sysroot"): str(self.root)}[args]

        run.side_effect = command
        prepared = self.root / "dist/prepared"
        artifacts.side_effect = [[{"package_id": workspace}], [{"package_id": "native-guest"}]]
        with patch("sys.argv", ["candidate.py", "--prepare", "--target", "host", "--output", str(prepared)]):
            main()
        self.assertEqual(artifacts.call_args_list, [
            call(*NATIVE_PROVIDER_PACKAGES),
            call(*CLI_GPU_BRIDGE_PACKAGES, "--lib"),
        ])
        self.assertEqual((prepared / "host").read_text(encoding="utf-8"), "host")
        self.assertEqual((prepared / "revision").read_text(encoding="utf-8"), "revision")
        self.assertEqual((prepared / bridge_name).read_bytes(), b"bridge-so")
        self.assertEqual(json.loads((prepared / "native-packages.json").read_bytes()), [self.record])

        # Now package using --prepared-dir: only the single final shiki-cli --bin shiki build runs,
        # never rebuilding shiki-providers, shiki-host-providers, shiki-gpu, or --lib.
        artifacts.reset_mock()
        seen_env = {}

        def capture_final(*args, **kwargs):
            seen_env["SHIKI_PROVIDERS_DIR"] = os.environ.get("SHIKI_PROVIDERS_DIR")
            seen_env["SHIKI_STAGE2_DIR"] = os.environ.get("SHIKI_STAGE2_DIR")
            providers_dir = Path(seen_env["SHIKI_PROVIDERS_DIR"])
            for name in ("providers", "host_providers", "gpu"):
                self.assertEqual(
                    (providers_dir / "release" / f"libshiki_{name}.a").read_bytes(),
                    b"!<arch>\n" + name.encode(),
                )
            for name, data in self.modules.items():
                self.assertEqual((providers_dir / "wasm32-wasip1/release" / name).read_bytes(), data)
            return [{"package_id": workspace, "executable": str(self.root / EXE)}]

        artifacts.side_effect = capture_final
        stage2 = self.root / "stage2"
        with patch("sys.argv", [
            "candidate.py", "--target", "host",
            "--wasi-dir", str(self.bundle),
            "--stage2-dir", str(stage2),
            "--prepared-dir", str(prepared),
            "--output", str(self.root),
        ]), patch("candidate.reuse_stage2", return_value=stage2) as reuse:
            main()
        self.assertEqual(artifacts.call_args_list, [call("shiki-cli", "--bin", "shiki", "--features", "gpu")])
        for forbidden in ("shiki-providers", "shiki-host-providers", "shiki-gpu", "--lib"):
            self.assertNotIn(forbidden, artifacts.call_args.args)
        self.assertEqual(reuse.call_args.kwargs["bridge"], prepared / bridge_name)
        self.assertNotEqual(seen_env["SHIKI_PROVIDERS_DIR"], str(self.target))
        self.assertEqual(seen_env["SHIKI_STAGE2_DIR"], str(stage2))
        self.assertNotIn("SHIKI_PROVIDERS_DIR", os.environ)
        self.assertNotIn("SHIKI_STAGE2_DIR", os.environ)

    @patch("candidate.ctypes.CDLL")
    @patch("candidate.subprocess.run")
    def test_reuse_stage2_with_prebuilt_bridge_skips_cargo_build(self, cargo, load):
        if os.name == "nt":
            self.enterContext(patch("_ctypes.FreeLibrary"))
        bundle = self.root / "stage2-foreign"
        bundle.mkdir()
        (bundle / "core.json").write_bytes(b'{"profile":"compiler-bootstrap","host_abi":1}')
        (bundle / "target").write_bytes(b"linux")
        (bundle / "host").write_bytes(b"x86_64-unknown-linux-gnu")
        prebuilt = self.root / "prepared/shiki_compiler.dll"
        prebuilt.parent.mkdir(parents=True)
        prebuilt.write_bytes(b"bridge")

        def emit(path, length):
            output = Path("".join(chr(path[i]) for i in range(length)))
            for name in ("program.o", "runtime.c", "compiler_host.c"):
                (output / name).write_bytes(b"emitted-" + name.encode())
            return 0

        load.return_value.shiki_emit_v1.side_effect = emit
        with patch("sys.platform", "win32"):
            reuse_stage2(bundle, self.root / "work", self.target, "x86_64-pc-windows-msvc", bridge=prebuilt)
        cargo.assert_not_called()
        load.assert_called_once_with(str(prebuilt))

    def test_stage_prepared_rejects_mismatched_host_or_invalid_artifacts(self):
        prepared = self.root / "bad-prepared"
        prepared.mkdir()
        (prepared / "host").write_text("other-host", encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "host mismatch"):
            stage_prepared(prepared, self.root / "out", "host", {})
        (prepared / "host").write_text("host", encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "native package list"):
            stage_prepared(prepared, self.root / "out", "host", {})
        (prepared / "native-packages.json").write_text(json.dumps([self.record]), encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "compiler bridge"):
            stage_prepared(prepared, self.root / "out", "host", {})
        bridge_name = {"darwin": "libshiki_compiler.dylib", "win32": "shiki_compiler.dll"}.get(
            os.sys.platform, "libshiki_compiler.so"
        )
        (prepared / bridge_name).write_bytes(b"bridge")
        with self.assertRaisesRegex(ValueError, "native provider archive"):
            stage_prepared(prepared, self.root / "out", "host", {})
        with self.assertRaisesRegex(ValueError, "missing or empty prepared bundle revision"):
            stage_prepared(prepared, self.root / "out", "host", {}, revision="expected-sha")
        (prepared / "revision").write_text("other-sha", encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "prepared bundle revision mismatch"):
            stage_prepared(prepared, self.root / "out", "host", {}, revision="expected-sha")

    def test_stage_wasi_rejects_missing_or_mismatched_revision(self):
        self.write_bundle()
        (self.bundle / "revision").unlink()
        with self.assertRaisesRegex(ValueError, "missing or empty WASI bundle revision"):
            stage_wasi(self.bundle, self.release, {}, revision="expected-sha")
        (self.bundle / "revision").write_text("other-sha", encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "WASI bundle revision mismatch"):
            stage_wasi(self.bundle, self.release, {}, revision="expected-sha")
        self.assertFalse(self.release.exists())

    def test_rejects_incomplete_or_unmatched_bundle_before_staging(self):
        self.write_bundle()
        for name in (*self.modules, "wasi-packages.json"):
            path = self.bundle / name
            data = path.read_bytes()
            path.unlink()
            for missing in (True, False):
                if not missing:
                    path.touch()
                with self.subTest(name=name, missing=missing), self.assertRaisesRegex(ValueError, name):
                    stage_wasi(self.bundle, self.release, {})
            path.write_bytes(data)
        for field in self.record:
            packages = {"local": dict(self.package, **{field: "different"})}
            with self.subTest(field=field), self.assertRaisesRegex(ValueError, "locked metadata"):
                stage_wasi(self.bundle, self.release, packages)
        for invalid in ([], [None], [dict(self.record, id="linux-guest")], [dict(self.record, source=None)]):
            (self.bundle / "wasi-packages.json").write_text(json.dumps(invalid), encoding="utf-8")
            with self.subTest(invalid=invalid), self.assertRaisesRegex(ValueError, "WASI package"):
                stage_wasi(self.bundle, self.release, {})
        self.assertFalse(self.release.exists())


if __name__ == "__main__":
    unittest.main()
