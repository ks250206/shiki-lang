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
import warnings
import zipfile
from pathlib import Path

from test_ci_workflow import _load_yaml, _load_yaml_stdlib

ROOT = Path(__file__).resolve().parents[1]
INSTALL_SH = ROOT / "install.sh"
INSTALL_PS1 = ROOT / "install.ps1"
SETUP_ACTION = ROOT / ".github" / "actions" / "setup-shiki" / "action.yml"
RELEASE_TARGETS = (
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
    "aarch64-apple-darwin",
    "x86_64-pc-windows-msvc",
)


def _host_posix_target():
    sys_name = platform.system()
    machine = platform.machine().lower()
    if sys_name == "Linux" and machine in ("x86_64", "amd64"):
        return "x86_64-unknown-linux-gnu"
    if sys_name == "Linux" and machine in ("aarch64", "arm64"):
        return "aarch64-unknown-linux-gnu"
    if sys_name == "Darwin" and machine in ("arm64", "aarch64"):
        return "aarch64-apple-darwin"
    return None


def _host_target():
    posix = _host_posix_target()
    if posix is not None:
        return posix
    if platform.system() == "Windows" and platform.machine().lower() in ("amd64", "x86_64", "x64"):
        return "x86_64-pc-windows-msvc"
    return None


def _build_synthetic_zip(
    version,
    target,
    *,
    include_binary=True,
    extra_entries=(),
    fail_if_token_env=False,
):
    stem = f"shiki-{version}-{target}"
    is_win = target.endswith("-windows-msvc")
    exe_name = "shiki.exe" if is_win else "shiki"
    lib_name = "shiki_gpu.lib" if is_win else "libshiki_gpu.a"

    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w") as zf:
        if include_binary:
            if is_win:
                payload = f"MZ-SYNTHETIC-SHIKI-{version}\n".encode("utf-8")
            else:
                token_guard = ""
                if fail_if_token_env:
                    token_guard = (
                        'if [ -n "${GITHUB_TOKEN:-}" ] || [ -n "${GH_TOKEN:-}" ]; then\n'
                        '  echo "TOKEN_LEAKED_TO_CLI" >&2\n'
                        "  exit 99\n"
                        "fi\n"
                    )
                payload = (
                    "#!/bin/sh\n"
                    + token_guard
                    + 'self_dir="$(CDPATH= cd -- "$(dirname -- "$0")" && pwd -P)"\n'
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
            entry = zipfile.ZipInfo(f"{stem}/{exe_name}")
            entry.create_system = 3
            entry.external_attr = 0o100755 << 16
            zf.writestr(entry, payload, compress_type=zipfile.ZIP_DEFLATED)

        lib_entry = zipfile.ZipInfo(f"{stem}/lib/shiki/{target}/{lib_name}")
        lib_entry.create_system = 3
        lib_entry.external_attr = 0o100644 << 16
        zf.writestr(lib_entry, b"!<arch>\n", compress_type=zipfile.ZIP_DEFLATED)

        manifest = json.dumps({"version": version, "target": target}, sort_keys=True).encode("utf-8")
        mf_entry = zipfile.ZipInfo(f"{stem}/manifest.json")
        mf_entry.create_system = 3
        mf_entry.external_attr = 0o100644 << 16
        zf.writestr(mf_entry, manifest, compress_type=zipfile.ZIP_DEFLATED)

        for entry_name, entry_data, unix_mode in extra_entries:
            extra = zipfile.ZipInfo(entry_name)
            extra.create_system = 3
            extra.external_attr = unix_mode << 16
            with warnings.catch_warnings():
                warnings.simplefilter("ignore", UserWarning)
                zf.writestr(extra, entry_data, compress_type=zipfile.ZIP_DEFLATED)
    return buf.getvalue()


def _make_release_bundle(
    version,
    *,
    corrupt_target=None,
    omit_target=None,
    duplicate_checksum_target=None,
    include_binary=True,
    extra_entries_by_target=None,
    fail_if_token_env=False,
):
    assets = {}
    checksums = {}
    extra_entries_by_target = extra_entries_by_target or {}
    for target in RELEASE_TARGETS:
        name = f"shiki-{version}-{target}.zip"
        payload = _build_synthetic_zip(
            version,
            target,
            include_binary=include_binary,
            extra_entries=extra_entries_by_target.get(target, ()),
            fail_if_token_env=fail_if_token_env,
        )
        digest = hashlib.sha256(payload).hexdigest()
        assets[name] = payload + b"TAMPERED" if corrupt_target == target else payload
        if omit_target != target:
            checksums[name] = digest

    vsix_payload = b"synthetic-vsix"
    assets["shiki-lang.vsix"] = vsix_payload
    checksums["shiki-lang.vsix"] = hashlib.sha256(vsix_payload).hexdigest()
    lines = [f"{checksums[name]}  {name}\n" for name in sorted(checksums)]
    if duplicate_checksum_target:
        dup_name = f"shiki-{version}-{duplicate_checksum_target}.zip"
        lines.append(f"{'0' * 64}  {dup_name}\n")
    assets["SHA256SUMS.txt"] = "".join(lines).encode("utf-8")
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
            "v0.10.0": _make_release_bundle("0.10.0", fail_if_token_env=True),
            "v0.11.0": _make_release_bundle("0.11.0", fail_if_token_env=True),
            "v0.11.1": _make_release_bundle("0.11.1", corrupt_target=target),
            "v0.11.2": _make_release_bundle("0.11.2", omit_target=target),
            "v0.11.3": _make_release_bundle("0.11.3", include_binary=False),
            "v0.11.4": _make_release_bundle("0.11.4", duplicate_checksum_target=target),
            "v0.11.5": _make_release_bundle(
                "0.11.5",
                extra_entries_by_target={
                    target: ((f"shiki-0.11.5-{target}/evil-link", b"/etc/passwd", 0o120777),)
                },
            ),
            "v0.11.6": _make_release_bundle(
                "0.11.6",
                extra_entries_by_target={
                    target: ((f"shiki-0.11.6-{target}/../escape.txt", b"escape", 0o100644),)
                },
            ),
            "v0.11.7": _make_release_bundle(
                "0.11.7",
                extra_entries_by_target={
                    target: (("unexpected-root/payload.txt", b"bad-root", 0o100644),)
                },
            ),
            "v0.11.8": _make_release_bundle(
                "0.11.8",
                extra_entries_by_target={
                    target: ((f"shiki-0.11.8-{target}/manifest.json", b"{}", 0o100644),)
                },
            ),
        }
        for tag, assets in bundles.items():
            for filename, payload in assets.items():
                self.routes[f"/releases/download/{tag}/{filename}"] = payload

        parent = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def _handle(self, send_body):
                parent.requests.append((self.command, self.path, self.headers.get("Authorization")))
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
                    if send_body:
                        self.wfile.write(body)
                    return
                if self.path in parent.routes:
                    body = parent.routes[self.path]
                    self.send_response(200)
                    self.send_header("Content-Length", str(len(body)))
                    self.end_headers()
                    if send_body:
                        self.wfile.write(body)
                    return
                self.send_response(404)
                self.end_headers()

            def do_GET(self):
                self._handle(True)

            def do_HEAD(self):
                self._handle(False)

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


def _make_minimal_posix_bin(dest, tools, *, exclude=()):
    dest.mkdir(parents=True, exist_ok=True)
    for tool in tools:
        if tool in exclude:
            continue
        found = shutil.which(tool)
        if found:
            (dest / tool).symlink_to(found)
    return dest


_CORE_POSIX_TOOLS = (
    "sh",
    "curl",
    "awk",
    "sed",
    "tr",
    "mkdir",
    "rm",
    "mv",
    "cp",
    "chmod",
    "mktemp",
    "uname",
    "dirname",
    "basename",
    "unzip",
    "find",
    "head",
    "ls",
    "grep",
    "sha256sum",
    "shasum",
    "openssl",
    "python3",
)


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
        if platform.system() == "Windows":
            self.skipTest("POSIX syntax check runs on Linux/macOS")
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
                self.assertIn(f"export PATH='{bin_dir.resolve()}':\"$PATH\"", res.stdout)

                binary = install_dir / "shiki"
                shim = bin_dir / "shiki"
                self.assertTrue(binary.is_file() and os.access(binary, os.X_OK))
                self.assertTrue((install_dir / ".shiki-managed").is_file())
                self.assertTrue(shim.is_file() and os.access(shim, os.X_OK))
                self.assertIn("# shiki-installer-shim", shim.read_text(encoding="utf-8"))
                self.assertTrue((install_dir / "lib" / "shiki" / self.target / "libshiki_gpu.a").is_file())

                out = subprocess.check_output([str(shim), "--version", "--verbose"], text=True)
                self.assertIn("shiki 0.10.0\n", out)
                self.assertIn("stage2-embedded: true\n", out)
                exe_line = next(line for line in out.splitlines() if line.startswith("exe-dir: "))
                self.assertEqual(Path(exe_line.removeprefix("exe-dir: ")).resolve(), install_dir.resolve())

                self.assertEqual([p.name for p in (tmp_path / "share").iterdir() if p.name.startswith(".shiki-")], [])
                self.assertEqual([p.name for p in bin_dir.iterdir() if p.name.startswith(".shiki-")], [])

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
                    env_overrides={"PATH": f"{bin_dir.resolve()}:{os.environ['PATH']}"},
                )
                self.assertEqual(res2.returncode, 0, res2.stderr)
                self.assertNotIn("export PATH=", res2.stdout)

    def test_latest_redirect_and_custom_base_url_never_receives_github_token(self):
        if self.target is None:
            self.skipTest("POSIX installer execution tests run on Linux x86_64 or macOS arm64")

        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            install_dir = tmp_path / "shiki"
            bin_dir = tmp_path / "bin"
            res = self._run_installer(
                ["--base-url", self.mock.base_url, "--dir", str(install_dir), "--bin-dir", str(bin_dir)],
                env_overrides={"GITHUB_TOKEN": "top-secret-token-must-not-leak"},
            )
            self.assertEqual(res.returncode, 0, res.stderr)
            out = subprocess.check_output([str(bin_dir / "shiki"), "--version"], text=True)
            self.assertEqual(out, "shiki 0.10.0\n")
            self.assertTrue(any(path == "/releases/latest" for _, path, _ in self.mock.requests))
            # Custom non-GitHub origin must NEVER receive GITHUB_TOKEN!
            for method, path, auth in self.mock.requests:
                self.assertIsNone(auth, f"GITHUB_TOKEN leaked to custom base-url on {method} {path}")

    def test_upgrade_atomic_swap_and_corrupted_or_duplicate_checksums_preserve_existing(self):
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

            # Missing SHA256SUMS entry (v0.11.2): must fail closed and preserve v0.11.0.
            r_missing_sum = self._run_installer(
                ["--version", "v0.11.2", "--base-url", self.mock.base_url, "--dir", str(install_dir), "--bin-dir", str(bin_dir)]
            )
            self.assertNotEqual(r_missing_sum.returncode, 0)
            self.assertIn("missing or ambiguous SHA-256", r_missing_sum.stderr)
            self.assertEqual(subprocess.check_output([str(bin_dir / "shiki"), "--version"], text=True), "shiki 0.11.0\n")

            # Duplicate checksum entry (v0.11.4): must fail closed and preserve v0.11.0.
            r_dup_sum = self._run_installer(
                ["--version", "v0.11.4", "--base-url", self.mock.base_url, "--dir", str(install_dir), "--bin-dir", str(bin_dir)]
            )
            self.assertNotEqual(r_dup_sum.returncode, 0)
            self.assertIn("missing or ambiguous SHA-256", r_dup_sum.stderr)
            self.assertEqual(subprocess.check_output([str(bin_dir / "shiki"), "--version"], text=True), "shiki 0.11.0\n")

            # Archive missing shiki binary (v0.11.3): must fail closed and preserve v0.11.0.
            r_missing_bin = self._run_installer(
                ["--version", "v0.11.3", "--base-url", self.mock.base_url, "--dir", str(install_dir), "--bin-dir", str(bin_dir)]
            )
            self.assertNotEqual(r_missing_bin.returncode, 0)
            self.assertEqual(subprocess.check_output([str(bin_dir / "shiki"), "--version"], text=True), "shiki 0.11.0\n")

    def test_refuses_to_overwrite_unrelated_dir_or_unmanaged_shim(self):
        if self.target is None:
            self.skipTest("POSIX installer execution tests run on Linux x86_64 or macOS arm64")

        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            unrelated_dir = tmp_path / "important-data"
            unrelated_dir.mkdir()
            (unrelated_dir / "notes.txt").write_text("keep me", encoding="utf-8")

            res = self._run_installer(
                ["--version", "v0.10.0", "--base-url", self.mock.base_url, "--dir", str(unrelated_dir), "--bin-dir", str(tmp_path / "bin")]
            )
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("refusing to overwrite non-empty directory", res.stderr)
            self.assertEqual((unrelated_dir / "notes.txt").read_text(encoding="utf-8"), "keep me")
            self.assertEqual(self.mock.requests, [], "ownership check must fail before network download")

            # Unmanaged file at shim path must also be refused.
            bin_dir = tmp_path / "bin-conflict"
            bin_dir.mkdir()
            unrelated_shim = bin_dir / "shiki"
            unrelated_shim.write_text("#!/bin/sh\necho custom-tool\n", encoding="utf-8")
            unrelated_shim.chmod(0o755)
            res_shim = self._run_installer(
                ["--version", "v0.10.0", "--base-url", self.mock.base_url, "--dir", str(tmp_path / "ok-dir"), "--bin-dir", str(bin_dir)]
            )
            self.assertNotEqual(res_shim.returncode, 0)
            self.assertIn("refusing to overwrite existing unmanaged file", res_shim.stderr)
            self.assertIn("custom-tool", unrelated_shim.read_text(encoding="utf-8"))

            # Recognizable legacy Shiki bundle (shiki + lib/shiki/ without .shiki-managed) IS allowed to upgrade.
            legacy_dir = tmp_path / "legacy-shiki"
            (legacy_dir / "lib" / "shiki").mkdir(parents=True)
            (legacy_dir / "shiki").write_text("#!/bin/sh\necho shiki 0.9.0\n", encoding="utf-8")
            res_legacy = self._run_installer(
                ["--version", "v0.10.0", "--base-url", self.mock.base_url, "--dir", str(legacy_dir), "--no-shim"]
            )
            self.assertEqual(res_legacy.returncode, 0, res_legacy.stderr)
            self.assertTrue((legacy_dir / ".shiki-managed").is_file())

    def test_transactional_rollback_and_failed_rollback_retains_backup(self):
        if self.target is None:
            self.skipTest("POSIX installer execution tests run on Linux x86_64 or macOS arm64")

        real_mv = shutil.which("mv")
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            install_dir = tmp_path / "shiki"
            bin_dir = tmp_path / "bin"

            # Install v0.10.0 cleanly first.
            r0 = self._run_installer(
                ["--version", "v0.10.0", "--base-url", self.mock.base_url, "--dir", str(install_dir), "--bin-dir", str(bin_dir)]
            )
            self.assertEqual(r0.returncode, 0, r0.stderr)

            # Case 1: 2nd mv (swap stage -> install_dir) fails, 3rd mv (rollback) succeeds.
            fake_bin1 = tmp_path / "fake-mv-1"
            fake_bin1.mkdir()
            count_file1 = tmp_path / "mv_count_1"
            (fake_bin1 / "mv").write_text(
                f"#!/bin/sh\n"
                f'n=0; [ -f "{count_file1}" ] && n="$(cat "{count_file1}")"\n'
                f'n=$((n + 1)); echo "$n" > "{count_file1}"\n'
                f'if [ "$n" -eq 2 ]; then exit 1; fi\n'
                f'exec "{real_mv}" "$@"\n',
                encoding="utf-8",
            )
            (fake_bin1 / "mv").chmod(0o755)
            r_rb = self._run_installer(
                ["--version", "v0.11.0", "--base-url", self.mock.base_url, "--dir", str(install_dir), "--bin-dir", str(bin_dir)],
                env_overrides={"PATH": f"{fake_bin1}:{os.environ['PATH']}"},
            )
            self.assertNotEqual(r_rb.returncode, 0)
            self.assertIn("restored previous Shiki installation", r_rb.stderr)
            self.assertEqual(subprocess.check_output([str(install_dir / "shiki"), "--version"], text=True), "shiki 0.10.0\n")
            self.assertEqual([p.name for p in tmp_path.iterdir() if p.name.startswith(".shiki-backup.")], [])

            # Case 2: Both swap mv (2nd) AND rollback mv (3rd) fail -> backup MUST be preserved and path printed.
            fake_bin2 = tmp_path / "fake-mv-2"
            fake_bin2.mkdir()
            count_file2 = tmp_path / "mv_count_2"
            (fake_bin2 / "mv").write_text(
                f"#!/bin/sh\n"
                f'n=0; [ -f "{count_file2}" ] && n="$(cat "{count_file2}")"\n'
                f'n=$((n + 1)); echo "$n" > "{count_file2}"\n'
                f'if [ "$n" -ge 2 ]; then exit 1; fi\n'
                f'exec "{real_mv}" "$@"\n',
                encoding="utf-8",
            )
            (fake_bin2 / "mv").chmod(0o755)
            r_fail_rb = self._run_installer(
                ["--version", "v0.11.0", "--base-url", self.mock.base_url, "--dir", str(install_dir), "--bin-dir", str(bin_dir)],
                env_overrides={"PATH": f"{fake_bin2}:{os.environ['PATH']}"},
            )
            self.assertNotEqual(r_fail_rb.returncode, 0)
            self.assertIn("CRITICAL:", r_fail_rb.stderr)
            self.assertIn("backup preserved at", r_fail_rb.stderr)
            backups = [p for p in tmp_path.iterdir() if p.name.startswith(".shiki-backup.")]
            self.assertEqual(len(backups), 1, f"expected retained backup dir, got {backups}")
            self.assertEqual(
                subprocess.check_output([str(backups[0] / "old" / "shiki"), "--version"], text=True),
                "shiki 0.10.0\n",
            )

    def test_archive_member_validation_rejects_symlink_traversal_root_and_duplicates(self):
        if self.target is None:
            self.skipTest("POSIX installer execution tests run on Linux x86_64 or macOS arm64")

        bad_cases = (
            ("v0.11.5", "symlink"),
            ("v0.11.6", "traversal"),
            ("v0.11.7", "unexpected archive root"),
            ("v0.11.8", "duplicate archive member"),
        )
        # Test both with python3 validator AND with unzip -Z fallback (no python3 on PATH).
        # Wrap unzip in unzip-only mode to prove extraction is NEVER invoked on rejected archives.
        real_unzip = shutil.which("unzip")
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            no_py_bin = _make_minimal_posix_bin(tmp_path / "no-py-bin", _CORE_POSIX_TOOLS, exclude=("python3", "unzip"))
            extract_sentinel = tmp_path / "unzip-extracted.sentinel"
            wrapped_unzip = no_py_bin / "unzip"
            wrapped_unzip.write_text(
                f"#!/bin/sh\n"
                f'case "${{1:-}}" in\n'
                f'  -Z*) exec "{real_unzip}" "$@" ;;\n'
                f'  *) echo "$*" >> "{extract_sentinel}"; exec "{real_unzip}" "$@" ;;\n'
                f"esac\n",
                encoding="utf-8",
            )
            wrapped_unzip.chmod(0o755)
            for mode_name, path_val in (("with-python3", os.environ["PATH"]), ("unzip-only", str(no_py_bin))):
                for ver, label in bad_cases:
                    with self.subTest(mode=mode_name, version=ver, case=label):
                        if extract_sentinel.exists():
                            extract_sentinel.unlink()
                        dest = tmp_path / f"dest-{mode_name}-{ver}"
                        res = self._run_installer(
                            ["--version", ver, "--base-url", self.mock.base_url, "--dir", str(dest), "--no-shim"],
                            env_overrides={"PATH": path_val},
                        )
                        self.assertNotEqual(res.returncode, 0, f"{mode_name}/{label} unexpectedly succeeded")
                        self.assertFalse(dest.exists(), f"{mode_name}/{label} must not create install dir")
                        if mode_name == "unzip-only":
                            self.assertFalse(
                                extract_sentinel.exists(),
                                f"unzip extraction ran before pre-extraction validation rejected {label}",
                            )

    def test_shasum_fallback_when_sha256sum_absent(self):
        if self.target is None:
            self.skipTest("POSIX installer execution tests run on Linux x86_64 or macOS arm64")
        if not shutil.which("shasum"):
            self.skipTest("shasum not installed on this host")

        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            no_sha256sum = _make_minimal_posix_bin(tmp_path / "shasum-bin", _CORE_POSIX_TOOLS, exclude=("sha256sum",))
            dest = tmp_path / "shiki"
            res = self._run_installer(
                ["--version", "v0.10.0", "--base-url", self.mock.base_url, "--dir", str(dest), "--no-shim"],
                env_overrides={"PATH": str(no_sha256sum)},
            )
            self.assertEqual(res.returncode, 0, res.stderr)
            self.assertIn("Verified SHA-256 checksum:", res.stdout)
            self.assertEqual(subprocess.check_output([str(dest / "shiki"), "--version"], text=True), "shiki 0.10.0\n")

    def test_rejects_malformed_versions_repo_and_base_url_without_network(self):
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
            for bad_url in (
                "http://example.com/releases",
                "file:///etc/passwd",
                "https://user:pass@github.com/ks250206/shiki-lang/releases",
                "https://github.com/ks250206/shiki-lang/releases evil",
            ):
                with self.subTest(base_url=bad_url):
                    res = self._run_installer(
                        ["--version", "v0.10.0", "--base-url", bad_url, "--dir", f"{tmp}/d"]
                    )
                    self.assertNotEqual(res.returncode, 0)
                    self.assertIn("invalid --base-url", res.stderr)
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

    def test_linux_arm64_target_detection_and_install(self):
        if self.target is None:
            self.skipTest("POSIX installer execution tests run on Linux or macOS")

        for arch_name in ("aarch64", "arm64"):
            with self.subTest(arch=arch_name), tempfile.TemporaryDirectory() as tmp:
                tmp_path = Path(tmp)
                fake_bin = tmp_path / "fake-bin"
                fake_bin.mkdir()
                uname = fake_bin / "uname"
                uname.write_text(
                    f'#!/bin/sh\nif [ "$1" = "-s" ]; then echo "Linux"; else echo "{arch_name}"; fi\n',
                    encoding="utf-8",
                )
                uname.chmod(0o755)
                install_dir = tmp_path / "shiki-arm64"
                bin_dir = tmp_path / "bin-arm64"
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
                    env_overrides={"PATH": f"{fake_bin}:{os.environ['PATH']}"},
                )
                self.assertEqual(res.returncode, 0, res.stderr)
                self.assertIn("Downloading Shiki v0.10.0 (aarch64-unknown-linux-gnu)...", res.stdout)
                self.assertIn(
                    "target=aarch64-unknown-linux-gnu\n",
                    (install_dir / ".shiki-managed").read_text(encoding="utf-8"),
                )
                self.assertTrue(
                    (install_dir / "lib" / "shiki" / "aarch64-unknown-linux-gnu" / "libshiki_gpu.a").is_file()
                )
                out = subprocess.check_output([str(bin_dir / "shiki"), "--version"], text=True)
                self.assertEqual(out, "shiki 0.10.0\n")

    def test_unsupported_os_or_arch_fails_closed(self):
        if self.target is None:
            self.skipTest("POSIX installer execution tests run on Linux or macOS")

        for os_name, arch_name in (("Linux", "riscv64"), ("Linux", "armv7l"), ("Darwin", "x86_64"), ("FreeBSD", "amd64")):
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

    def test_no_shim_same_physical_dir_and_special_chars_in_path(self):
        if self.target is None:
            self.skipTest("POSIX installer execution tests run on Linux x86_64 or macOS arm64")

        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            # Path with spaces and single quotes
            install_dir = tmp_path / "shiki 'dir' with space"
            bin_dir = tmp_path / "bin 'dir' with space"
            res = self._run_installer(
                ["--version", "v0.10.0", "--base-url", self.mock.base_url, "--dir", str(install_dir), "--bin-dir", str(bin_dir)]
            )
            self.assertEqual(res.returncode, 0, res.stderr)
            self.assertIn("export PATH='", res.stdout)
            out = subprocess.check_output([str(bin_dir / "shiki"), "--version"], text=True)
            self.assertEqual(out, "shiki 0.10.0\n")

            # Symlink alias pointing to same physical directory must NOT clobber shiki with a shim.
            real_dir = tmp_path / "direct-real"
            real_dir.mkdir()
            alias_dir = tmp_path / "direct-alias"
            alias_dir.symlink_to(real_dir)
            res2 = self._run_installer(
                ["--version", "v0.10.0", "--base-url", self.mock.base_url, "--dir", str(real_dir), "--bin-dir", str(alias_dir)]
            )
            self.assertEqual(res2.returncode, 0, res2.stderr)
            self.assertNotIn("# shiki-installer-shim", (real_dir / "shiki").read_text(encoding="utf-8"))
            self.assertEqual(subprocess.check_output([str(real_dir / "shiki"), "--version"], text=True), "shiki 0.10.0\n")

    def test_verify_attestation_fail_closed_and_mock_gh_args(self):
        if self.target is None:
            self.skipTest("POSIX installer execution tests run on Linux x86_64 or macOS arm64")

        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            clean_bin = _make_minimal_posix_bin(tmp_path / "clean-bin", _CORE_POSIX_TOOLS)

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
        # Separate Windows toolchain dir from %LOCALAPPDATA%\Shiki runtime caches.
        self.assertIn("Join-Path (Join-Path $env:LOCALAPPDATA 'Shiki') 'toolchain'", text)
        # Ownership marker & guard.
        self.assertIn(".shiki-managed", text)
        self.assertIn("Assert-SafeInstallDir", text)
        # Archive pre-extraction inspection via ZipFile::OpenRead without Int32->uint32 overflow.
        self.assertIn("[System.IO.Compression.ZipFile]::OpenRead($ArchivePath)", text)
        self.assertIn("($entry.ExternalAttributes -shr 28) -band 15", text)
        self.assertNotIn("[uint32]$entry.ExternalAttributes", text)
        self.assertLess(text.index("Assert-SafeZipArchive"), text.index("Expand-Archive"))
        # Strict trusted-origin credential scoping.
        self.assertIn("Test-TrustedGitHubOrigin", text)
        self.assertIn("Test-ValidBaseUrl", text)
        # Must update User PATH only — never require Administrator / Machine PATH.
        self.assertIn("[Environment]::SetEnvironmentVariable('Path', $updated, 'User')", text)
        self.assertNotIn("'Machine'", text)
        self.assertNotIn('"Machine"', text)
        # Strict anchored regex (\A...\z prevents .NET trailing-newline bypass).
        self.assertIn(r"\Av?((?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*))\z", text)
        # Verify Windows synthetic ZIP has Unix regular-file high-bit external_attr (0o100755/0o100644 << 16).
        win_zip_bytes = _build_synthetic_zip("0.10.0", "x86_64-pc-windows-msvc")
        with zipfile.ZipFile(io.BytesIO(win_zip_bytes), "r") as zf:
            exe_info = zf.getinfo("shiki-0.10.0-x86_64-pc-windows-msvc/shiki.exe")
            mf_info = zf.getinfo("shiki-0.10.0-x86_64-pc-windows-msvc/manifest.json")
            self.assertEqual(exe_info.external_attr, 0o100755 << 16)
            self.assertEqual(mf_info.external_attr, 0o100644 << 16)
            for attr in (exe_info.external_attr, mf_info.external_attr):
                signed = attr - (1 << 32) if attr >= (1 << 31) else attr
                self.assertLess(signed, 0)
                self.assertEqual((signed >> 28) & 15, 8)
        # SHA-256 verification must occur BEFORE Expand-Archive.
        self.assertLess(text.index("Get-FileHash"), text.index("Expand-Archive"))
        # Transactional rollback state machine.
        self.assertIn("Invoke-RollbackSwap", text)
        self.assertIn("$swapState = 'backed_up'", text)
        self.assertIn(".shiki-backup-", text)
        self.assertIn(".shiki-install-", text)

    def test_powershell_syntax_and_live_execution_on_windows(self):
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

        if platform.system() != "Windows":
            return

        target = "x86_64-pc-windows-msvc"
        mock = _MockReleaseServer(target)
        mock.start()
        try:
            with tempfile.TemporaryDirectory() as tmp:
                tmp_path = Path(tmp)
                install_dir = tmp_path / "toolchain"

                # Fresh install + ensure GITHUB_TOKEN is NOT sent to custom localhost base URL.
                env = dict(os.environ)
                env["GITHUB_TOKEN"] = "win-secret-must-not-leak"
                r1 = subprocess.run(
                    [
                        pwsh,
                        "-NoProfile",
                        "-File",
                        str(INSTALL_PS1),
                        "-Version",
                        "v0.10.0",
                        "-BaseUrl",
                        mock.base_url,
                        "-InstallDir",
                        str(install_dir),
                        "-NoModifyPath",
                    ],
                    capture_output=True,
                    text=True,
                    env=env,
                    timeout=30,
                )
                self.assertEqual(r1.returncode, 0, r1.stderr)
                self.assertTrue((install_dir / "shiki.exe").is_file())
                self.assertTrue((install_dir / ".shiki-managed").is_file())
                self.assertIn("0.10.0", (install_dir / "shiki.exe").read_text(encoding="utf-8"))
                for _, path, auth in mock.requests:
                    self.assertIsNone(auth, f"GITHUB_TOKEN leaked to {path}")

                # Upgrade v0.10.0 -> v0.11.0
                r2 = subprocess.run(
                    [
                        pwsh,
                        "-NoProfile",
                        "-File",
                        str(INSTALL_PS1),
                        "-Version",
                        "v0.11.0",
                        "-BaseUrl",
                        mock.base_url,
                        "-InstallDir",
                        str(install_dir),
                        "-NoModifyPath",
                    ],
                    capture_output=True,
                    text=True,
                    timeout=30,
                )
                self.assertEqual(r2.returncode, 0, r2.stderr)
                self.assertIn("0.11.0", (install_dir / "shiki.exe").read_text(encoding="utf-8"))

                # Corrupted ZIP fails closed without modifying v0.11.0
                r_bad = subprocess.run(
                    [
                        pwsh,
                        "-NoProfile",
                        "-File",
                        str(INSTALL_PS1),
                        "-Version",
                        "v0.11.1",
                        "-BaseUrl",
                        mock.base_url,
                        "-InstallDir",
                        str(install_dir),
                        "-NoModifyPath",
                    ],
                    capture_output=True,
                    text=True,
                    timeout=30,
                )
                self.assertNotEqual(r_bad.returncode, 0)
                self.assertIn("0.11.0", (install_dir / "shiki.exe").read_text(encoding="utf-8"))

                # Refuse to overwrite unrelated non-empty dir
                unrelated = tmp_path / "unrelated"
                unrelated.mkdir()
                (unrelated / "keep.txt").write_text("keep", encoding="utf-8")
                r_unrel = subprocess.run(
                    [
                        pwsh,
                        "-NoProfile",
                        "-File",
                        str(INSTALL_PS1),
                        "-Version",
                        "v0.10.0",
                        "-BaseUrl",
                        mock.base_url,
                        "-InstallDir",
                        str(unrelated),
                        "-NoModifyPath",
                    ],
                    capture_output=True,
                    text=True,
                    timeout=30,
                )
                self.assertNotEqual(r_unrel.returncode, 0)
                self.assertEqual((unrelated / "keep.txt").read_text(encoding="utf-8"), "keep")

                # Reject symlink / traversal / bad-root archives
                for bad_ver in ("v0.11.5", "v0.11.6", "v0.11.7"):
                    r_arch = subprocess.run(
                        [
                            pwsh,
                            "-NoProfile",
                            "-File",
                            str(INSTALL_PS1),
                            "-Version",
                            bad_ver,
                            "-BaseUrl",
                            mock.base_url,
                            "-InstallDir",
                            str(tmp_path / f"bad-{bad_ver}"),
                            "-NoModifyPath",
                        ],
                        capture_output=True,
                        text=True,
                        timeout=30,
                    )
                    self.assertNotEqual(r_arch.returncode, 0, bad_ver)
        finally:
            mock.stop()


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
        step_ids = [s.get("id") for s in steps]
        self.assertIn("prepare-posix", step_ids)
        self.assertIn("prepare-windows", step_ids)
        self.assertIn("cache", step_ids)
        self.assertLess(step_ids.index("prepare-posix"), step_ids.index("cache"))
        self.assertLess(step_ids.index("prepare-windows"), step_ids.index("cache"))

        sha_pin = re.compile(r"^[^/]+/[^@]+@[0-9a-f]{40}$")
        has_posix = False
        has_windows = False
        for idx, step in enumerate(steps):
            uses = step.get("uses")
            if uses and not uses.startswith("./"):
                self.assertRegex(uses, sha_pin, f"step {idx}: unpinned action {uses!r}")
            run = step.get("run", "")
            self.assertNotIn("${{", run, f"step {idx} must pass expressions via env:")
            if step.get("id") == "install-posix":
                has_posix = True
                self.assertEqual(step.get("shell"), "bash")
                self.assertIn("install.sh", run)
                self.assertIn("-u SHIKI_RELEASE_BASE_URL", run)
                self.assertIn("env -u GITHUB_TOKEN -u GH_TOKEN", run)
                self.assertIn("GITHUB_PATH", run)
                self.assertIn("GITHUB_OUTPUT", run)
            if step.get("id") == "prepare-windows":
                self.assertEqual(step.get("shell"), "pwsh")
                self.assertIn("$env:SHIKI_INPUT_VERIFY_ATTESTATION -cnotin @('true', 'false')", run)
                self.assertIn("$env:SHIKI_INPUT_CACHE -cnotin @('true', 'false')", run)
                self.assertNotIn("SHIKI_INPUT_VERIFY_ATTESTATION -notin", run)
                self.assertNotIn("SHIKI_INPUT_CACHE -notin", run)
            if step.get("id") == "install-windows":
                has_windows = True
                self.assertEqual(step.get("shell"), "pwsh")
                self.assertIn("install.ps1", run)
                self.assertIn("SHIKI_RELEASE_BASE_URL", run)
                self.assertIn("GITHUB_PATH", run)
                self.assertIn("GITHUB_OUTPUT", run)

        self.assertTrue(has_posix, "missing POSIX install step")
        self.assertTrue(has_windows, "missing Windows install step")
        all_runs = "\n".join(s.get("run", "") for s in steps)
        self.assertIn("shiki --version --verbose", all_runs)

    def _run_posix_action_flow(self, runner_temp, *, version, base_url, cache_hit="", token="ghp_test", ambient_base_url=None):
        steps = self.action["runs"]["steps"]
        prep_step = next(s for s in steps if s.get("id") == "prepare-posix")
        install_step = next(s for s in steps if s.get("id") == "install-posix")
        verify_step = next(s for s in steps if s.get("name") == "Verify Shiki CLI on PATH (Linux / macOS)")

        prep_out = runner_temp / f"prep-{version}-{os.urandom(3).hex()}"
        inst_out = runner_temp / f"inst-{version}-{os.urandom(3).hex()}"
        gh_path = runner_temp / f"path-{version}-{os.urandom(3).hex()}"
        for p in (prep_out, inst_out, gh_path):
            p.touch()

        env = dict(os.environ)
        env.update(
            {
                "RUNNER_TEMP": str(runner_temp),
                "GITHUB_OUTPUT": str(prep_out),
                "SHIKI_INPUT_VERSION": version,
                "SHIKI_INPUT_VERIFY_ATTESTATION": "false",
                "SHIKI_INPUT_CACHE": "true",
                "SHIKI_INPUT_BASE_URL": base_url,
                "SHIKI_INPUT_REPO": "ks250206/shiki-lang",
            }
        )
        pres = subprocess.run(["bash", "-c", prep_step["run"]], capture_output=True, text=True, env=env, timeout=30)
        self.assertEqual(pres.returncode, 0, pres.stderr)
        p_outputs = dict(line.split("=", 1) for line in prep_out.read_text(encoding="utf-8").splitlines() if "=" in line)

        inst_env = dict(os.environ)
        if ambient_base_url is not None:
            inst_env["SHIKI_RELEASE_BASE_URL"] = ambient_base_url
        inst_env.update(
            {
                "RUNNER_TEMP": str(runner_temp),
                "GITHUB_PATH": str(gh_path),
                "GITHUB_OUTPUT": str(inst_out),
                "ACTION_PATH": str(SETUP_ACTION.parent),
                "SHIKI_NORM_VERSION": p_outputs["normalized-version"],
                "SHIKI_EXPECTED_CLI_VERSION": p_outputs["expected-cli-version"],
                "SHIKI_INSTALL_TARGET_DIR": p_outputs["install-dir"],
                "SHIKI_INPUT_TOKEN": token,
                "SHIKI_INPUT_VERIFY_ATTESTATION": "false",
                "SHIKI_INPUT_BASE_URL": base_url,
                "SHIKI_INPUT_REPO": "ks250206/shiki-lang",
                "SHIKI_CACHE_HIT": cache_hit,
                "GITHUB_TOKEN": token,
                "GH_TOKEN": token,
            }
        )
        ires = subprocess.run(["bash", "-c", install_step["run"]], capture_output=True, text=True, env=inst_env, timeout=30)
        self.assertEqual(ires.returncode, 0, ires.stderr)
        i_outputs = dict(line.split("=", 1) for line in inst_out.read_text(encoding="utf-8").splitlines() if "=" in line)

        bin_dir = gh_path.read_text(encoding="utf-8").splitlines()[0]
        verify_env = dict(os.environ)
        verify_env["PATH"] = f"{bin_dir}:{os.environ['PATH']}"
        verify_env["GITHUB_TOKEN"] = token
        verify_env["GH_TOKEN"] = token
        vres = subprocess.run(["bash", "-c", verify_step["run"]], capture_output=True, text=True, env=verify_env, timeout=30)
        self.assertEqual(vres.returncode, 0, vres.stderr)
        return p_outputs, i_outputs, vres.stdout

    def test_setup_shiki_prepare_posix_supports_linux_arm64(self):
        if platform.system() == "Windows":
            self.skipTest("POSIX composite action simulation runs on Linux/macOS")
        prep_step = next(s for s in self.action["runs"]["steps"] if s.get("id") == "prepare-posix")
        for arch_name in ("aarch64", "arm64"):
            with self.subTest(arch=arch_name), tempfile.TemporaryDirectory() as tmp:
                tmp_path = Path(tmp)
                fake_bin = tmp_path / "fake-bin"
                fake_bin.mkdir()
                uname = fake_bin / "uname"
                uname.write_text(
                    f'#!/bin/sh\nif [ "$1" = "-s" ]; then echo "Linux"; else echo "{arch_name}"; fi\n',
                    encoding="utf-8",
                )
                uname.chmod(0o755)
                out_file = tmp_path / "github-output"
                out_file.touch()
                env = dict(os.environ)
                env.update(
                    {
                        "PATH": f"{fake_bin}:{os.environ['PATH']}",
                        "RUNNER_TEMP": str(tmp_path),
                        "GITHUB_OUTPUT": str(out_file),
                        "SHIKI_INPUT_VERSION": "v0.11.0",
                        "SHIKI_INPUT_VERIFY_ATTESTATION": "false",
                        "SHIKI_INPUT_CACHE": "true",
                        "SHIKI_INPUT_BASE_URL": "",
                        "SHIKI_INPUT_REPO": "ks250206/shiki-lang",
                    }
                )
                res = subprocess.run(["bash", "-c", prep_step["run"]], capture_output=True, text=True, env=env, timeout=30)
                self.assertEqual(res.returncode, 0, res.stderr)
                outputs = dict(line.split("=", 1) for line in out_file.read_text(encoding="utf-8").splitlines() if "=" in line)
                self.assertEqual(outputs["target"], "aarch64-unknown-linux-gnu")
                self.assertEqual(outputs["normalized-version"], "v0.11.0")
                self.assertEqual(outputs["cache-enabled"], "true")
                self.assertIn("aarch64-unknown-linux-gnu", outputs["cache-key"])

    def test_posix_action_multi_version_isolation_cache_hit_and_no_token_leak(self):
        target = _host_posix_target()
        if target is None:
            self.skipTest("POSIX composite action simulation runs on Linux x86_64 or macOS arm64")

        mock = _MockReleaseServer(target)
        mock.start()
        try:
            with tempfile.TemporaryDirectory() as tmp:
                runner_temp = Path(tmp)

                # 1. Fresh install v0.10.0 with ambient hijacked SHIKI_RELEASE_BASE_URL & GITHUB_TOKEN set.
                # Synthetic stub fails with exit 99 if GITHUB_TOKEN/GH_TOKEN reaches shiki!
                p1, i1, v1 = self._run_posix_action_flow(
                    runner_temp,
                    version="0.10.0",
                    base_url=mock.base_url,
                    ambient_base_url="http://127.0.0.1:1/hijacked",
                )
                self.assertEqual(p1["normalized-version"], "v0.10.0")
                self.assertEqual(i1["version"], "v0.10.0")
                self.assertIn("shiki 0.10.0", v1)

                # 2. Fresh install v0.11.0 into SAME runner_temp -> must use a DISTINCT directory (no clobber!).
                p2, i2, v2 = self._run_posix_action_flow(runner_temp, version="v0.11.0", base_url=mock.base_url)
                self.assertEqual(i2["version"], "v0.11.0")
                self.assertIn("shiki 0.11.0", v2)
                self.assertNotEqual(i1["bin-dir"], i2["bin-dir"])
                # Original v0.10.0 binary must remain intact in its isolated directory!
                self.assertEqual(
                    subprocess.check_output([i1["shiki-path"], "--version"], text=True),
                    "shiki 0.10.0\n",
                )

                # 3. Cache-hit on v0.10.0 -> must verify version and make ZERO HTTP requests!
                mock.requests.clear()
                _, i3, _ = self._run_posix_action_flow(
                    runner_temp, version="v0.10.0", base_url=mock.base_url, cache_hit="true"
                )
                self.assertEqual(i3["version"], "v0.10.0")
                self.assertEqual(mock.requests, [], "verified cache hit must not re-download")

                # 4. Cache-hit with MISMATCHED binary version -> must fall back to clean reinstall!
                shutil.copy2(i1["shiki-path"], i2["shiki-path"])  # plant v0.10.0 inside v0.11.0 cache dir
                mock.requests.clear()
                _, i4, v4 = self._run_posix_action_flow(
                    runner_temp, version="v0.11.0", base_url=mock.base_url, cache_hit="true"
                )
                self.assertEqual(i4["version"], "v0.11.0")
                self.assertIn("shiki 0.11.0", v4)
                self.assertTrue(len(mock.requests) >= 2, "mismatched cache must trigger fresh download")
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
            self.assertIn("brew install ks250206/tap/shiki", text, f"{path} must document Homebrew install")
            self.assertTrue(
                "arm64" in text or "aarch64-unknown-linux-gnu" in text,
                f"{path} must document Linux arm64 support",
            )

            for match in re.finditer(r"^[ \t]*(?:```|~~~)ya?ml[^\n]*\n(.*?)\n[ \t]*(?:```|~~~)[ \t]*$", text, re.S | re.M):
                snippet = textwrap.dedent(match.group(1))
                if "setup-shiki" not in snippet:
                    continue
                doc = _load_yaml_stdlib(snippet)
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


if __name__ == "__main__":
    unittest.main()
