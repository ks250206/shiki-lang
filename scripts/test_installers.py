"""End-to-end and structural tests for install.sh, install.ps1, and setup-shiki."""

import hashlib
import http.server
import io
import json
import os
import platform
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import textwrap
import threading
import unittest
import zipfile
from pathlib import Path

from test_ci_workflow import _load_yaml

ROOT = Path(__file__).resolve().parents[1]
INSTALL_SH = ROOT / "install.sh"
INSTALL_PS1 = ROOT / "install.ps1"
SETUP_ACTION = ROOT / ".github" / "actions" / "setup-shiki" / "action.yml"
RELEASE_TARGETS = (
    "x86_64-unknown-linux-gnu",
    "aarch64-apple-darwin",
    "x86_64-pc-windows-msvc",
)


def _host_posix_target():
    sys_name = platform.system()
    machine = platform.machine().lower()
    if sys_name == "Linux" and machine in ("x86_64", "amd64"):
        return "x86_64-unknown-linux-gnu"
    if sys_name == "Darwin" and machine in ("arm64", "aarch64"):
        return "aarch64-apple-darwin"
    return None


def _build_synthetic_zip(version, target, *, include_binary=True):
    stem = f"shiki-{version}-{target}"
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w") as zf:
        if include_binary:
            stub = (
                "#!/bin/sh\n"
                'self_dir="$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)"\n'
                'if [ "${1:-}" = "--version" ] && [ "${2:-}" = "--verbose" ]; then\n'
                f'  printf "shiki {version}\\nstage2-embedded: true\\nprimary-pipeline: stage2\\nexe-dir: %s\\n" "$self_dir"\n'
                "  exit 0\n"
                "fi\n"
                'if [ "${1:-}" = "--version" ]; then\n'
                f'  printf "shiki {version}\\n"\n'
                "  exit 0\n"
                "fi\n"
                'printf "args: %s\\n" "$*"\n'
            ).encode("utf-8")
            entry = zipfile.ZipInfo(f"{stem}/shiki")
            entry.create_system = 3
            entry.external_attr = 0o100755 << 16
            zf.writestr(entry, stub, compress_type=zipfile.ZIP_DEFLATED)

        lib_entry = zipfile.ZipInfo(f"{stem}/lib/shiki/{target}/libshiki_gpu.a")
        lib_entry.create_system = 3
        lib_entry.external_attr = 0o100644 << 16
        zf.writestr(lib_entry, b"!<arch>\n", compress_type=zipfile.ZIP_DEFLATED)

        manifest = json.dumps({"version": version, "target": target}, sort_keys=True).encode("utf-8")
        mf_entry = zipfile.ZipInfo(f"{stem}/manifest.json")
        mf_entry.create_system = 3
        mf_entry.external_attr = 0o100644 << 16
        zf.writestr(mf_entry, manifest, compress_type=zipfile.ZIP_DEFLATED)
    return buf.getvalue()


def _make_release_bundle(version, *, corrupt_target=None, omit_target=None, include_binary=True):
    assets = {}
    checksums = {}
    for target in RELEASE_TARGETS:
        name = f"shiki-{version}-{target}.zip"
        payload = _build_synthetic_zip(version, target, include_binary=include_binary)
        digest = hashlib.sha256(payload).hexdigest()
        if corrupt_target == target:
            assets[name] = payload + b"TAMPERED"
        else:
            assets[name] = payload
        if omit_target != target:
            checksums[name] = digest

    vsix_payload = b"synthetic-vsix"
    assets["shiki-lang.vsix"] = vsix_payload
    checksums["shiki-lang.vsix"] = hashlib.sha256(vsix_payload).hexdigest()
    assets["SHA256SUMS.txt"] = "".join(
        f"{checksums[name]}  {name}\n" for name in sorted(checksums)
    ).encode("utf-8")
    return assets


class _MockReleaseServer:
    def __init__(self, target):
        self.target = target
        self.requests = []
        self.routes = {}
        self.redirects = {
            "/releases/latest": "/releases/tag/v0.10.0",
            "/bad-latest/latest": "/bad-latest/tag/not-a-semver",
        }
        bundles = {
            "v0.10.0": _make_release_bundle("0.10.0"),
            "v0.11.0": _make_release_bundle("0.11.0"),
            "v0.11.1": _make_release_bundle("0.11.1", corrupt_target=target),
            "v0.11.2": _make_release_bundle("0.11.2", omit_target=target),
            "v0.11.3": _make_release_bundle("0.11.3", include_binary=False),
        }
        for tag, assets in bundles.items():
            for filename, payload in assets.items():
                self.routes[f"/releases/download/{tag}/{filename}"] = payload

        parent = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                parent.requests.append((self.path, self.headers.get("Authorization")))
                if self.path in parent.redirects:
                    self.send_response(302)
                    self.send_header("Location", parent.redirects[self.path])
                    self.end_headers()
                    return
                if self.path.startswith("/releases/tag/") or self.path.startswith("/bad-latest/tag/"):
                    body = b"release page"
                    self.send_response(200)
                    self.send_header("Content-Length", str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)
                    return
                if self.path in parent.routes:
                    body = parent.routes[self.path]
                    self.send_response(200)
                    self.send_header("Content-Length", str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)
                    return
                self.send_response(404)
                self.end_headers()

            def log_message(self, fmt, *args):
                pass

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.port = self.server.server_address[1]
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)

    def start(self):
        self.thread.start()

    def stop(self):
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=5)

    @property
    def base_url(self):
        return f"http://127.0.0.1:{self.port}/releases"

    @property
    def bad_latest_url(self):
        return f"http://127.0.0.1:{self.port}/bad-latest"


class PosixInstallerTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.target = _host_posix_target()
        if cls.target is not None:
            cls.mock = _MockReleaseServer(cls.target)
            cls.mock.start()
        else:
            cls.mock = None

    @classmethod
    def tearDownClass(cls):
        if cls.mock is not None:
            cls.mock.stop()

    def setUp(self):
        if self.mock is not None:
            self.mock.requests.clear()

    def _run_installer(self, args, *, shell="sh", env_overrides=None):
        env = dict(os.environ)
        for key in (
            "SHIKI_VERSION",
            "SHIKI_INSTALL_DIR",
            "SHIKI_BIN_DIR",
            "SHIKI_NO_SHIM",
            "SHIKI_VERIFY_ATTESTATION",
            "SHIKI_RELEASE_BASE_URL",
            "SHIKI_REPO",
            "GITHUB_TOKEN",
            "GH_TOKEN",
        ):
            env.pop(key, None)
        if env_overrides:
            env.update(env_overrides)
        return subprocess.run(
            [shell, str(INSTALL_SH), *args],
            capture_output=True,
            text=True,
            env=env,
            timeout=30,
        )

    def test_shell_syntax_sh_and_bash(self):
        self.assertTrue(INSTALL_SH.is_file())
        mode = INSTALL_SH.stat().st_mode
        self.assertTrue(mode & stat.S_IXUSR, "install.sh must be executable")
        for shell in ("sh", "bash"):
            res = subprocess.run([shell, "-n", str(INSTALL_SH)], capture_output=True, text=True)
            self.assertEqual(res.returncode, 0, f"{shell} -n failed: {res.stderr}")

    def test_fresh_install_explicit_version_and_shim_execution(self):
        if self.target is None:
            self.skipTest("POSIX installer execution tests run on Linux x86_64 or macOS arm64")

        for shell in ("sh", "bash"):
            with self.subTest(shell=shell), tempfile.TemporaryDirectory() as tmp:
                tmp_path = Path(tmp)
                install_dir = tmp_path / "share" / "shiki"
                bin_dir = tmp_path / "bin"

                res = self._run_installer(
                    [
                        "--version",
                        "v0.10.0",
                        "--base-url",
                        self.mock.base_url,
                        "--dir",
                        str(install_dir),
                        "--bin-dir",
                        str(bin_dir),
                    ],
                    shell=shell,
                )
                self.assertEqual(res.returncode, 0, res.stderr)
                self.assertIn("Verified SHA-256 checksum:", res.stdout)
                self.assertIn("export PATH=", res.stdout)

                binary = install_dir / "shiki"
                shim = bin_dir / "shiki"
                self.assertTrue(binary.is_file() and os.access(binary, os.X_OK))
                self.assertTrue(shim.is_file() and os.access(shim, os.X_OK))
                self.assertTrue((install_dir / "lib" / "shiki" / self.target / "libshiki_gpu.a").is_file())

                out = subprocess.check_output([str(shim), "--version", "--verbose"], text=True)
                self.assertIn("shiki 0.10.0\n", out)
                self.assertIn("stage2-embedded: true\n", out)
                exe_line = next(line for line in out.splitlines() if line.startswith("exe-dir: "))
                self.assertEqual(Path(exe_line.removeprefix("exe-dir: ")).resolve(), install_dir.resolve())

                # No leftover staging/backup/shim temp entries.
                leftovers = [p.name for p in (tmp_path / "share").iterdir() if p.name.startswith(".shiki-")]
                self.assertEqual(leftovers, [])
                bin_leftovers = [p.name for p in bin_dir.iterdir() if p.name.startswith(".shiki-")]
                self.assertEqual(bin_leftovers, [])

                # When bin_dir IS on PATH, PATH instructions are omitted.
                res2 = self._run_installer(
                    [
                        "--version",
                        "v0.10.0",
                        "--base-url",
                        self.mock.base_url,
                        "--dir",
                        str(install_dir),
                        "--bin-dir",
                        str(bin_dir),
                    ],
                    shell=shell,
                    env_overrides={"PATH": f"{bin_dir}:{os.environ['PATH']}"},
                )
                self.assertEqual(res2.returncode, 0, res2.stderr)
                self.assertNotIn("export PATH=", res2.stdout)

    def test_latest_redirect_resolution_and_token_header(self):
        if self.target is None:
            self.skipTest("POSIX installer execution tests run on Linux x86_64 or macOS arm64")

        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            install_dir = tmp_path / "shiki"
            bin_dir = tmp_path / "bin"
            res = self._run_installer(
                ["--base-url", self.mock.base_url, "--dir", str(install_dir), "--bin-dir", str(bin_dir)],
                env_overrides={"GITHUB_TOKEN": "test-secret-token"},
            )
            self.assertEqual(res.returncode, 0, res.stderr)
            out = subprocess.check_output([str(bin_dir / "shiki"), "--version"], text=True)
            self.assertEqual(out, "shiki 0.10.0\n")
            self.assertTrue(
                any(path == "/releases/latest" and auth == "Bearer test-secret-token" for path, auth in self.mock.requests),
                self.mock.requests,
            )

    def test_upgrade_atomic_swap_and_corrupted_upgrade_preserves_existing(self):
        if self.target is None:
            self.skipTest("POSIX installer execution tests run on Linux x86_64 or macOS arm64")

        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            install_dir = tmp_path / "shiki"
            bin_dir = tmp_path / "bin"

            r1 = self._run_installer(
                ["--version", "v0.10.0", "--base-url", self.mock.base_url, "--dir", str(install_dir), "--bin-dir", str(bin_dir)]
            )
            self.assertEqual(r1.returncode, 0, r1.stderr)
            self.assertEqual(subprocess.check_output([str(bin_dir / "shiki"), "--version"], text=True), "shiki 0.10.0\n")

            # Clean atomic upgrade v0.10.0 -> v0.11.0
            r2 = self._run_installer(
                ["--version", "0.11.0", "--base-url", self.mock.base_url, "--dir", str(install_dir), "--bin-dir", str(bin_dir)]
            )
            self.assertEqual(r2.returncode, 0, r2.stderr)
            self.assertEqual(subprocess.check_output([str(bin_dir / "shiki"), "--version"], text=True), "shiki 0.11.0\n")
            self.assertEqual([p.name for p in tmp_path.iterdir() if p.name.startswith(".shiki-")], [])

            # Corrupted ZIP (v0.11.1): must fail closed and preserve v0.11.0 untouched.
            r_corrupt = self._run_installer(
                ["--version", "v0.11.1", "--base-url", self.mock.base_url, "--dir", str(install_dir), "--bin-dir", str(bin_dir)]
            )
            self.assertNotEqual(r_corrupt.returncode, 0)
            self.assertIn("SHA-256 mismatch", r_corrupt.stderr)
            self.assertEqual(subprocess.check_output([str(bin_dir / "shiki"), "--version"], text=True), "shiki 0.11.0\n")
            self.assertEqual([p.name for p in tmp_path.iterdir() if p.name.startswith(".shiki-")], [])

            # Missing SHA256SUMS entry (v0.11.2): must fail closed and preserve v0.11.0.
            r_missing_sum = self._run_installer(
                ["--version", "v0.11.2", "--base-url", self.mock.base_url, "--dir", str(install_dir), "--bin-dir", str(bin_dir)]
            )
            self.assertNotEqual(r_missing_sum.returncode, 0)
            self.assertIn("missing or ambiguous SHA-256", r_missing_sum.stderr)
            self.assertEqual(subprocess.check_output([str(bin_dir / "shiki"), "--version"], text=True), "shiki 0.11.0\n")

            # Archive missing shiki binary (v0.11.3): must fail closed and preserve v0.11.0.
            r_missing_bin = self._run_installer(
                ["--version", "v0.11.3", "--base-url", self.mock.base_url, "--dir", str(install_dir), "--bin-dir", str(bin_dir)]
            )
            self.assertNotEqual(r_missing_bin.returncode, 0)
            self.assertIn("missing executable binary", r_missing_bin.stderr)
            self.assertEqual(subprocess.check_output([str(bin_dir / "shiki"), "--version"], text=True), "shiki 0.11.0\n")

    def test_rejects_malformed_versions_and_repo_without_network(self):
        if self.target is None:
            self.skipTest("POSIX installer execution tests run on Linux x86_64 or macOS arm64")

        with tempfile.TemporaryDirectory() as tmp:
            bad_versions = [
                "../v0.10.0",
                "v0.09.0",
                "v0.10.0;id",
                "v0.10.0\n0.10.0",
                "0.10",
                "0.10.0.",
                ".0.10.0",
                "0..10.0",
                "v0.10.0-rc1",
                "vv0.10.0",
                "v0.10.0/foo",
                "",
            ]
            for bad in bad_versions:
                with self.subTest(version=bad):
                    res = self._run_installer(
                        ["--version", bad, "--base-url", self.mock.base_url, "--dir", f"{tmp}/d", "--bin-dir", f"{tmp}/b"]
                    )
                    self.assertNotEqual(res.returncode, 0)
                    self.assertIn("invalid version", res.stderr)
            for bad_repo in ("../bad", "onlyone", "a/b/c", "bad/repo;id", "./repo"):
                with self.subTest(repo=bad_repo):
                    res = self._run_installer(
                        ["--version", "v0.10.0", "--repo", bad_repo, "--base-url", self.mock.base_url, "--dir", f"{tmp}/d"]
                    )
                    self.assertNotEqual(res.returncode, 0)
                    self.assertIn("invalid --repo", res.stderr)
            self.assertEqual(self.mock.requests, [], "malformed inputs must fail before any HTTP request")

    def test_rejects_bad_latest_redirect_tag(self):
        if self.target is None:
            self.skipTest("POSIX installer execution tests run on Linux x86_64 or macOS arm64")

        with tempfile.TemporaryDirectory() as tmp:
            res = self._run_installer(
                ["--base-url", self.mock.bad_latest_url, "--dir", f"{tmp}/shiki", "--bin-dir", f"{tmp}/bin"]
            )
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("not a valid stable release tag", res.stderr)

    def test_unsupported_os_or_arch_fails_closed(self):
        if self.target is None:
            self.skipTest("POSIX installer execution tests run on Linux x86_64 or macOS arm64")

        for os_name, arch_name in (("Linux", "aarch64"), ("Darwin", "x86_64"), ("FreeBSD", "amd64")):
            with self.subTest(os=os_name, arch=arch_name), tempfile.TemporaryDirectory() as tmp:
                fake_bin = Path(tmp) / "fake-bin"
                fake_bin.mkdir()
                uname = fake_bin / "uname"
                uname.write_text(
                    f'#!/bin/sh\nif [ "$1" = "-s" ]; then echo "{os_name}"; else echo "{arch_name}"; fi\n',
                    encoding="utf-8",
                )
                uname.chmod(0o755)
                res = self._run_installer(
                    ["--version", "v0.10.0", "--base-url", self.mock.base_url, "--dir", f"{tmp}/shiki"],
                    env_overrides={"PATH": f"{fake_bin}:{os.environ['PATH']}"},
                )
                self.assertNotEqual(res.returncode, 0)
                self.assertIn("unsupported platform", res.stderr)

    def test_no_shim_same_dir_and_special_chars_in_path(self):
        if self.target is None:
            self.skipTest("POSIX installer execution tests run on Linux x86_64 or macOS arm64")

        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            # Path with spaces and a single quote
            install_dir = tmp_path / "shiki 'dir' with space"
            bin_dir = tmp_path / "bin 'dir' with space"
            res = self._run_installer(
                ["--version", "v0.10.0", "--base-url", self.mock.base_url, "--dir", str(install_dir), "--bin-dir", str(bin_dir)]
            )
            self.assertEqual(res.returncode, 0, res.stderr)
            out = subprocess.check_output([str(bin_dir / "shiki"), "--version"], text=True)
            self.assertEqual(out, "shiki 0.10.0\n")

            # Same --dir and --bin-dir must NOT overwrite shiki with a shim
            same_dir = tmp_path / "direct"
            res2 = self._run_installer(
                ["--version", "v0.10.0", "--base-url", self.mock.base_url, "--dir", str(same_dir), "--bin-dir", str(same_dir)]
            )
            self.assertEqual(res2.returncode, 0, res2.stderr)
            self.assertNotIn("exec '", (same_dir / "shiki").read_text(encoding="utf-8"))
            self.assertEqual(subprocess.check_output([str(same_dir / "shiki"), "--version"], text=True), "shiki 0.10.0\n")

    def test_verify_attestation_fail_closed_and_mock_gh_args(self):
        if self.target is None:
            self.skipTest("POSIX installer execution tests run on Linux x86_64 or macOS arm64")

        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            # Construct a minimal PATH containing system tools but definitely NOT gh.
            clean_bin = tmp_path / "clean-bin"
            clean_bin.mkdir()
            for tool in ("sh", "curl", "awk", "sed", "tr", "mkdir", "rm", "mv", "cp", "chmod", "mktemp", "uname", "dirname", "basename", "unzip", "sha256sum", "shasum", "openssl"):
                found = shutil.which(tool)
                if found:
                    (clean_bin / tool).symlink_to(found)

            res_no_gh = self._run_installer(
                ["--version", "v0.10.0", "--base-url", self.mock.base_url, "--dir", str(tmp_path / "s1"), "--verify-attestation"],
                env_overrides={"PATH": str(clean_bin)},
            )
            self.assertNotEqual(res_no_gh.returncode, 0)
            self.assertIn("gh", res_no_gh.stderr)
            self.assertFalse((tmp_path / "s1").exists())

            # Typoed boolean env var must fail closed.
            res_bad_bool = self._run_installer(
                ["--version", "v0.10.0", "--base-url", self.mock.base_url, "--dir", str(tmp_path / "s0")],
                env_overrides={"SHIKI_VERIFY_ATTESTATION": "ture"},
            )
            self.assertNotEqual(res_bad_bool.returncode, 0)
            self.assertIn("invalid boolean", res_bad_bool.stderr)

            # Mock gh that fails -> must fail closed before installing
            gh_log = tmp_path / "gh.log"
            mock_gh = clean_bin / "gh"
            mock_gh.write_text(f'#!/bin/sh\nprintf "%s\\n" "$@" > "{gh_log}"\nexit 1\n', encoding="utf-8")
            mock_gh.chmod(0o755)
            res_bad_gh = self._run_installer(
                ["--version", "v0.10.0", "--base-url", self.mock.base_url, "--dir", str(tmp_path / "s2"), "--verify-attestation"],
                env_overrides={"PATH": str(clean_bin)},
            )
            self.assertNotEqual(res_bad_gh.returncode, 0)
            self.assertFalse((tmp_path / "s2").exists())

            # Mock gh that succeeds -> verify exact arguments passed
            mock_gh.write_text(f'#!/bin/sh\nprintf "%s\\n" "$@" > "{gh_log}"\nexit 0\n', encoding="utf-8")
            mock_gh.chmod(0o755)
            res_ok_gh = self._run_installer(
                ["--version", "v0.10.0", "--base-url", self.mock.base_url, "--dir", str(tmp_path / "s3"), "--bin-dir", str(tmp_path / "b3"), "--verify-attestation"],
                env_overrides={"PATH": str(clean_bin)},
            )
            self.assertEqual(res_ok_gh.returncode, 0, res_ok_gh.stderr)
            recorded = gh_log.read_text(encoding="utf-8").splitlines()
            self.assertEqual(recorded[:2], ["attestation", "verify"])
            self.assertTrue(recorded[2].endswith(f"shiki-0.10.0-{self.target}.zip"), recorded)
            self.assertEqual(
                recorded[3:],
                [
                    "--repo",
                    "ks250206/shiki-lang",
                    "--signer-workflow",
                    "ks250206/shiki-lang/.github/workflows/release.yml",
                    "--source-ref",
                    "refs/tags/v0.10.0",
                ],
            )


class WindowsInstallerTests(unittest.TestCase):
    def test_powershell_static_invariants(self):
        text = INSTALL_PS1.read_text(encoding="utf-8")
        self.assertIn("Set-StrictMode -Version Latest", text)
        self.assertIn("$ErrorActionPreference = 'Stop'", text)
        self.assertIn("Get-FileHash -Path $archivePath -Algorithm SHA256", text)
        self.assertIn("SHA256SUMS.txt", text)
        self.assertIn("x86_64-pc-windows-msvc", text)
        self.assertIn("SHIKI_RELEASE_BASE_URL", text)
        self.assertIn("SHIKI_INSTALL_DIR", text)
        self.assertIn("SHIKI_VERSION", text)
        self.assertIn("[switch]$NoModifyPath", text)
        self.assertIn("[switch]$VerifyAttestation", text)
        self.assertIn("[string]$BaseUrl", text)
        self.assertIn("gh attestation verify", text)
        self.assertIn("try {", text)
        self.assertIn("finally {", text)
        # Must update User PATH only — never require Administrator / Machine PATH.
        self.assertIn("[Environment]::SetEnvironmentVariable('Path', $updated, 'User')", text)
        self.assertNotIn("'Machine'", text)
        self.assertNotIn('"Machine"', text)
        # Strict anchored regex (\A...\z prevents .NET trailing-newline bypass).
        self.assertIn(r"\Av?((?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*))\z", text)
        # SHA-256 verification must occur BEFORE Expand-Archive.
        self.assertLess(text.index("Get-FileHash"), text.index("Expand-Archive"))
        # Atomic swap + rollback.
        self.assertIn(".shiki-backup-", text)
        self.assertIn(".shiki-install-", text)

    def test_powershell_syntax_when_pwsh_available(self):
        pwsh = shutil.which("pwsh")
        if not pwsh:
            return
        cmd = (
            "$errs = $null; "
            f"[void][System.Management.Automation.Language.Parser]::ParseFile('{INSTALL_PS1}', [ref]$null, [ref]$errs); "
            "if ($errs.Count -gt 0) { $errs | ForEach-Object { Write-Error $_ }; exit 1 }"
        )
        res = subprocess.run([pwsh, "-NoProfile", "-Command", cmd], capture_output=True, text=True, timeout=30)
        self.assertEqual(res.returncode, 0, res.stderr)


class SetupShikiActionTests(unittest.TestCase):
    def setUp(self):
        self.action = _load_yaml(SETUP_ACTION)

    def test_composite_action_structure_and_security(self):
        self.assertEqual(self.action["runs"]["using"], "composite")
        inputs = self.action["inputs"]
        for key in ("version", "token", "verify-attestation", "cache", "base-url", "repo"):
            self.assertIn(key, inputs, f"missing input {key}")
        self.assertEqual(inputs["token"]["default"], "${{ github.token }}")

        outputs = self.action["outputs"]
        for key in ("version", "shiki-path", "bin-dir"):
            self.assertIn(key, outputs, f"missing output {key}")

        steps = self.action["runs"]["steps"]
        sha_pin = re.compile(r"^[^/]+/[^@]+@[0-9a-f]{40}$")
        has_posix = False
        has_windows = False
        for idx, step in enumerate(steps):
            uses = step.get("uses")
            if uses and not uses.startswith("./"):
                self.assertRegex(uses, sha_pin, f"step {idx}: unpinned action {uses!r}")
            run = step.get("run", "")
            # Zero raw ${{ ... }} interpolation inside shell run blocks.
            self.assertNotIn("${{", run, f"step {idx} must pass expressions via env:")
            if step.get("id") == "install-posix":
                has_posix = True
                self.assertEqual(step.get("shell"), "bash")
                self.assertIn("install.sh", run)
                self.assertIn("GITHUB_PATH", run)
                self.assertIn("GITHUB_OUTPUT", run)
            if step.get("id") == "install-windows":
                has_windows = True
                self.assertEqual(step.get("shell"), "pwsh")
                self.assertIn("install.ps1", run)
                self.assertIn("GITHUB_PATH", run)
                self.assertIn("GITHUB_OUTPUT", run)

        self.assertTrue(has_posix, "missing POSIX install step")
        self.assertTrue(has_windows, "missing Windows install step")
        all_runs = "\n".join(s.get("run", "") for s in steps)
        self.assertIn("shiki --version --verbose", all_runs)

    def test_execute_posix_action_steps_end_to_end(self):
        target = _host_posix_target()
        if target is None:
            self.skipTest("POSIX composite action simulation runs on Linux x86_64 or macOS arm64")

        mock = _MockReleaseServer(target)
        mock.start()
        try:
            steps = self.action["runs"]["steps"]
            install_step = next(s for s in steps if s.get("id") == "install-posix")
            verify_step = next(
                s for s in steps if "Verify Shiki CLI on PATH (Linux / macOS)" == s.get("name")
            )

            with tempfile.TemporaryDirectory() as tmp:
                tmp_path = Path(tmp)
                gh_path = tmp_path / "github_path"
                gh_output = tmp_path / "github_output"
                gh_path.touch()
                gh_output.touch()
                runner_temp = tmp_path / "runner_temp"
                runner_temp.mkdir()

                env = dict(os.environ)
                env.update(
                    {
                        "RUNNER_TEMP": str(runner_temp),
                        "GITHUB_PATH": str(gh_path),
                        "GITHUB_OUTPUT": str(gh_output),
                        "ACTION_PATH": str(SETUP_ACTION.parent),
                        "SHIKI_INPUT_VERSION": "latest",
                        "SHIKI_INPUT_TOKEN": "",
                        "SHIKI_INPUT_VERIFY_ATTESTATION": "false",
                        "SHIKI_INPUT_BASE_URL": mock.base_url,
                        "SHIKI_INPUT_REPO": "ks250206/shiki-lang",
                        "SHIKI_CACHE_HIT": "",
                    }
                )
                res = subprocess.run(
                    ["bash", "-c", install_step["run"]],
                    capture_output=True,
                    text=True,
                    env=env,
                    timeout=30,
                )
                self.assertEqual(res.returncode, 0, res.stderr)

                added_paths = gh_path.read_text(encoding="utf-8").splitlines()
                self.assertEqual(len(added_paths), 1)
                bin_dir = added_paths[0]

                outputs = dict(
                    line.split("=", 1)
                    for line in gh_output.read_text(encoding="utf-8").splitlines()
                    if "=" in line
                )
                self.assertEqual(outputs["version"], "v0.10.0")
                self.assertEqual(outputs["bin-dir"], bin_dir)
                self.assertEqual(outputs["shiki-path"], str(Path(bin_dir) / "shiki"))

                verify_env = dict(os.environ)
                verify_env["PATH"] = f"{bin_dir}:{os.environ['PATH']}"
                vres = subprocess.run(
                    ["bash", "-c", verify_step["run"]],
                    capture_output=True,
                    text=True,
                    env=verify_env,
                    timeout=30,
                )
                self.assertEqual(vres.returncode, 0, vres.stderr)
                self.assertIn("shiki 0.10.0", vres.stdout)
                self.assertIn("stage2-embedded: true", vres.stdout)
        finally:
            mock.stop()


class DocsAndConsumerWorkflowTests(unittest.TestCase):
    DOC_FILES = (
        ROOT / "README.md",
        ROOT / "README.ja.md",
        ROOT / "docs/src/content/docs/guide/getting-started.mdx",
        ROOT / "docs/src/content/docs/en/guide/getting-started.mdx",
        ROOT / "docs/src/content/docs/guide/rc.mdx",
        ROOT / "docs/src/content/docs/en/guide/rc.mdx",
    )

    def test_docs_document_installers_and_valid_setup_shiki_workflow(self):
        workflow_snippets_found = 0
        step_snippets_found = 0
        for path in self.DOC_FILES:
            text = path.read_text(encoding="utf-8")
            self.assertIn("install.sh", text, f"{path} must document install.sh")
            self.assertIn("install.ps1", text, f"{path} must document install.ps1")
            self.assertIn("setup-shiki", text, f"{path} must document setup-shiki")

            for match in re.finditer(r"^[ \t]*(?:```|~~~)ya?ml[^\n]*\n(.*?)\n[ \t]*(?:```|~~~)[ \t]*$", text, re.S | re.M):
                snippet = textwrap.dedent(match.group(1))
                if "setup-shiki" not in snippet:
                    continue
                doc = _load_yaml_text(snippet)
                if isinstance(doc, dict):
                    self.assertIn("jobs", doc, f"consumer workflow snippet in {path} missing jobs")
                    workflow_snippets_found += 1
                elif isinstance(doc, list):
                    self.assertTrue(
                        any("setup-shiki" in str(item.get("uses", "")) for item in doc if isinstance(item, dict)),
                        f"step snippet in {path} missing setup-shiki uses",
                    )
                    step_snippets_found += 1
                else:
                    self.fail(f"unexpected YAML snippet type in {path}: {type(doc)}")

        self.assertGreaterEqual(workflow_snippets_found, 2, "expected JP and EN full setup-shiki workflow examples")
        self.assertGreaterEqual(step_snippets_found, 2, "expected JP and EN README setup-shiki step snippets")


def _load_yaml_text(text):
    from test_ci_workflow import _load_yaml_stdlib

    return _load_yaml_stdlib(text)


if __name__ == "__main__":
    unittest.main()
