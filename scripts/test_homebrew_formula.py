"""Unit and Ruby syntax tests for scripts/homebrew_formula.py."""

import hashlib
import io
import json
import shutil
import subprocess
import tempfile
import unittest
import zipfile
from contextlib import redirect_stdout
from pathlib import Path

import homebrew_formula as hf
import release_tag


MAC_ARM_SHA = "1" * 64
LINUX_X64_SHA = "2" * 64
LINUX_ARM_SHA = "3" * 64
WIN_X64_SHA = "4" * 64
VSIX_SHA = "5" * 64


def _sample_checksums_text(version="0.11.0", *, uppercase=False, reversed_order=False):
    entries = [
        (MAC_ARM_SHA, f"shiki-{version}-aarch64-apple-darwin.zip"),
        (LINUX_ARM_SHA, f"shiki-{version}-aarch64-unknown-linux-gnu.zip"),
        (LINUX_X64_SHA, f"shiki-{version}-x86_64-unknown-linux-gnu.zip"),
        (WIN_X64_SHA, f"shiki-{version}-x86_64-pc-windows-msvc.zip"),
        (VSIX_SHA, "shiki-lang.vsix"),
    ]
    if reversed_order:
        entries = list(reversed(entries))
    lines = []
    for digest, name in entries:
        d = digest.upper() if uppercase else digest
        lines.append(f"{d}  {name}\n")
    return "".join(lines)


class HomebrewFormulaTests(unittest.TestCase):
    def test_renders_all_three_targets_deterministically_and_passes_ruby_syntax(self):
        sums_a = hf.parse_sha256sums(_sample_checksums_text("0.11.0"))
        sums_b = hf.parse_sha256sums(
            _sample_checksums_text("0.11.0", uppercase=True, reversed_order=True)
        )
        formula_a = hf.render_formula("v0.11.0", sums_a)
        formula_b = hf.render_formula("v0.11.0", sums_b)
        self.assertEqual(formula_a, formula_b, "formula rendering must be deterministic")

        self.assertIn("class Shiki < Formula\n", formula_a)
        self.assertIn('  homepage "https://github.com/ks250206/shiki-lang"\n', formula_a)
        self.assertIn('  version "0.11.0"\n', formula_a)
        self.assertIn('  license "MIT"\n', formula_a)

        # macOS arm64
        self.assertIn(
            'url "https://github.com/ks250206/shiki-lang/releases/download/v0.11.0/shiki-0.11.0-aarch64-apple-darwin.zip"',
            formula_a,
        )
        self.assertIn(f'sha256 "{MAC_ARM_SHA}"', formula_a)
        # Linux x86_64
        self.assertIn(
            'url "https://github.com/ks250206/shiki-lang/releases/download/v0.11.0/shiki-0.11.0-x86_64-unknown-linux-gnu.zip"',
            formula_a,
        )
        self.assertIn(f'sha256 "{LINUX_X64_SHA}"', formula_a)
        # Linux arm64
        self.assertIn(
            'url "https://github.com/ks250206/shiki-lang/releases/download/v0.11.0/shiki-0.11.0-aarch64-unknown-linux-gnu.zip"',
            formula_a,
        )
        self.assertIn(f'sha256 "{LINUX_ARM_SHA}"', formula_a)
        # Windows ZIP and VSIX must not leak into Homebrew formula
        self.assertNotIn("windows-msvc", formula_a)
        self.assertNotIn("shiki-lang.vsix", formula_a)

        # Bundle installation & exec wrapper preserving sibling lib/shiki/ resolution
        self.assertIn('libexec.install Dir["*"]', formula_a)
        self.assertIn('bin.write_exec_script libexec/"shiki"', formula_a)
        self.assertIn("shiki --version", formula_a)
        self.assertIn("shiki run", formula_a)

        ruby = shutil.which("ruby")
        if ruby:
            with tempfile.TemporaryDirectory() as tmp:
                rb = Path(tmp) / "shiki.rb"
                rb.write_text(formula_a, encoding="utf-8")
                res = subprocess.run([ruby, "-c", str(rb)], capture_output=True, text=True, timeout=15)
                self.assertEqual(res.returncode, 0, f"ruby -c failed: {res.stderr}")
                self.assertIn("Syntax OK", res.stdout)

    def test_cli_output_and_check_roundtrip(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            sums_path = tmp_path / "SHA256SUMS.txt"
            sums_path.write_text(_sample_checksums_text("0.11.0"), encoding="utf-8")
            formula_path = tmp_path / "Formula" / "shiki.rb"

            rc = hf.main(["--tag", "v0.11.0", "--checksums", str(sums_path), "--output", str(formula_path)])
            self.assertEqual(rc, 0)
            self.assertTrue(formula_path.is_file())

            rc_check = hf.main(["--tag", "v0.11.0", "--checksums", str(sums_path), "--check", str(formula_path)])
            self.assertEqual(rc_check, 0)

            formula_path.write_text(formula_path.read_text(encoding="utf-8") + "# tampered\n", encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "does not match expected Homebrew formula"):
                hf.main(["--tag", "v0.11.0", "--checksums", str(sums_path), "--check", str(formula_path)])

    def test_rejects_invalid_tags_and_injection_attempts(self):
        sums = hf.parse_sha256sums(_sample_checksums_text("0.11.0"))
        for bad_tag in (
            "",
            "0.11.0",
            "v0.11",
            "v0.011.0",
            "v0.11.0-rc1",
            "v0.11.0-dev",
            'v0.11.0"#{system("id")}',
            "v0.11.0\nputs 1",
            "refs/tags/v0.11.0",
        ):
            with self.subTest(tag=bad_tag), self.assertRaisesRegex(ValueError, "invalid release tag|non-empty"):
                hf.render_formula(bad_tag, sums)

    def test_rejects_invalid_repo_names(self):
        sums = hf.parse_sha256sums(_sample_checksums_text("0.11.0"))
        for bad_repo in (
            "",
            "onlyone",
            "a/b/c",
            "../escape",
            "owner/..",
            "./repo",
            'ks250206/shiki"#{id}',
            "ks250206/shiki\nlang",
        ):
            with self.subTest(repo=bad_repo), self.assertRaisesRegex(ValueError, "invalid GitHub repo"):
                hf.render_formula("v0.11.0", sums, repo=bad_repo)

    def test_rejects_invalid_or_duplicate_checksums_and_missing_targets(self):
        for bad_text in (
            "",
            "   \n",
            "not-a-hash  shiki-0.11.0-aarch64-apple-darwin.zip\n",
            f"{'g' * 64}  shiki-0.11.0-aarch64-apple-darwin.zip\n",
            f"{'a' * 63}  shiki-0.11.0-aarch64-apple-darwin.zip\n",
            f"{MAC_ARM_SHA}  shiki-0.11.0-aarch64-apple-darwin.zip\n{MAC_ARM_SHA}  shiki-0.11.0-aarch64-apple-darwin.zip\n",
        ):
            with self.subTest(text=bad_text), self.assertRaises(ValueError):
                hf.parse_sha256sums(bad_text)

        base_sums = hf.parse_sha256sums(_sample_checksums_text("0.11.0"))
        for target in hf.HOMEBREW_TARGETS:
            archive_name = f"shiki-0.11.0-{target}.zip"
            incomplete = dict(base_sums)
            del incomplete[archive_name]
            with self.subTest(missing_target=target), self.assertRaisesRegex(ValueError, "missing SHA-256 checksum"):
                hf.render_formula("v0.11.0", incomplete)

            bad_hash = dict(base_sums)
            bad_hash[archive_name] = 'deadbeef"#{system("id")}'
            with self.subTest(bad_hash_target=target), self.assertRaisesRegex(ValueError, "invalid SHA-256 digest"):
                hf.render_formula("v0.11.0", bad_hash)

    def test_end_to_end_stage_to_homebrew_formula_integration(self):
        version = "0.11.0"
        tag = f"v{version}"
        revision = "c" * 40
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            candidates = tmp_path / "candidates"
            candidates.mkdir()
            vsix = tmp_path / "shiki-lang.vsix"
            with zipfile.ZipFile(vsix, "w") as archive:
                archive.writestr(
                    "extension/package.json",
                    json.dumps({"name": "shiki-lang", "version": version}),
                )

            expected_hashes = {}
            for target in release_tag.RELEASE_TARGETS:
                stem = f"shiki-{version}-{target}"
                payload = f"archive-payload-{target}".encode("utf-8")
                digest = hashlib.sha256(payload).hexdigest()
                expected_hashes[target] = digest
                (candidates / f"{stem}.zip").write_bytes(payload)
                (candidates / f"{stem}.zip.sha256").write_text(f"{digest}  {stem}.zip\n", encoding="utf-8")
                (candidates / f"{stem}.json").write_text(
                    json.dumps({
                        "status": "passed",
                        "version": version,
                        "target": target,
                        "revision": revision,
                        "file": f"{stem}.zip",
                        "sha256": digest,
                    }),
                    encoding="utf-8",
                )

            staged = tmp_path / "release"
            release_tag.stage_release_assets(candidates, vsix, staged, version, revision)
            formula_path = tmp_path / "homebrew" / "Formula" / "shiki.rb"
            rc = hf.main([
                "--tag",
                tag,
                "--checksums",
                str(staged / "SHA256SUMS.txt"),
                "--output",
                str(formula_path),
            ])
            self.assertEqual(rc, 0)
            rendered = formula_path.read_text(encoding="utf-8")
            for target in hf.HOMEBREW_TARGETS:
                self.assertIn(f'sha256 "{expected_hashes[target]}"', rendered)
            self.assertEqual(
                hf.main([
                    "--tag",
                    tag,
                    "--checksums",
                    str(staged / "SHA256SUMS.txt"),
                    "--check",
                    str(formula_path),
                ]),
                0,
            )
            ruby = shutil.which("ruby")
            if ruby:
                res = subprocess.run([ruby, "-c", str(formula_path)], capture_output=True, text=True, timeout=15)
                self.assertEqual(res.returncode, 0, res.stderr)

    def test_semver_precedence_and_validation(self):
        ordered = [
            "0.10.0",
            "0.11.0-1",
            "0.11.0-alpha",
            "0.11.0-alpha.1",
            "0.11.0-alpha.beta",
            "0.11.0-beta",
            "0.11.0-beta.2",
            "0.11.0-beta.11",
            "0.11.0-rc.1",
            "0.11.0",
            "0.11.1",
            "0.12.0-rc.1",
            "0.12.0",
        ]
        for i in range(len(ordered)):
            self.assertEqual(hf.compare_semver(ordered[i], ordered[i]), 0)
            for j in range(i + 1, len(ordered)):
                self.assertEqual(hf.compare_semver(ordered[i], ordered[j]), -1, (ordered[i], ordered[j]))
                self.assertEqual(hf.compare_semver(ordered[j], ordered[i]), 1, (ordered[j], ordered[i]))
        self.assertEqual(hf.compare_semver("0.11.0+build.1", "0.11.0+build.2"), 0)
        for bad in ("", "0.11", "0.011.0", "0.11.0-01", "v0.11.0", "0.11.0-"):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                hf.parse_semver(bad)

    def test_monotonic_update_handles_missing_newer_identical_downgrade_and_prerelease(self):
        sums_0110 = hf.parse_sha256sums(_sample_checksums_text("0.11.0"))
        sums_0111 = hf.parse_sha256sums(_sample_checksums_text("0.11.1"))
        sums_0100 = hf.parse_sha256sums(_sample_checksums_text("0.10.0"))
        formula_0110 = hf.render_formula("v0.11.0", sums_0110)
        formula_0111 = hf.render_formula("v0.11.1", sums_0111)
        formula_0100 = hf.render_formula("v0.10.0", sums_0100)
        formula_0110_rc1 = formula_0110.replace('version "0.11.0"', 'version "0.11.0-rc.1"')
        formula_0120_rc1 = formula_0110.replace('version "0.11.0"', 'version "0.12.0-rc.1"')

        with tempfile.TemporaryDirectory() as tmp:
            formula_path = Path(tmp) / "Formula" / "shiki.rb"

            # 1. Missing existing formula -> creates/writes it.
            status, _ = hf.update_formula_monotonic(formula_path, "0.11.0", formula_0110)
            self.assertEqual(status, "updated")
            self.assertEqual(formula_path.read_text(encoding="utf-8"), formula_0110)

            # 2. Identical version & identical content -> no-op skip.
            status, _ = hf.update_formula_monotonic(formula_path, "0.11.0", formula_0110)
            self.assertEqual(status, "skipped_identical")
            self.assertEqual(formula_path.read_text(encoding="utf-8"), formula_0110)

            # 3. Newer incoming version (0.11.0 -> 0.11.1) -> updates.
            status, _ = hf.update_formula_monotonic(formula_path, "0.11.1", formula_0111)
            self.assertEqual(status, "updated")
            self.assertEqual(formula_path.read_text(encoding="utf-8"), formula_0111)

            # 4. Older incoming version (0.11.1 present, incoming 0.11.0 or 0.10.0) -> skips & leaves untouched.
            for older_ver, older_body in (("0.11.0", formula_0110), ("0.10.0", formula_0100)):
                with self.subTest(older=older_ver):
                    status, _ = hf.update_formula_monotonic(formula_path, older_ver, older_body)
                    self.assertEqual(status, "skipped_downgrade")
                    self.assertEqual(formula_path.read_text(encoding="utf-8"), formula_0111)

            # 5. Pre-release cannot replace a stable release (same base OR higher base).
            formula_path.write_text(formula_0110, encoding="utf-8")
            for pre_ver, pre_body in (("0.11.0-rc.1", formula_0110_rc1), ("0.12.0-rc.1", formula_0120_rc1)):
                with self.subTest(prerelease=pre_ver):
                    status, _ = hf.update_formula_monotonic(formula_path, pre_ver, pre_body)
                    self.assertEqual(status, "skipped_prerelease")
                    self.assertEqual(formula_path.read_text(encoding="utf-8"), formula_0110)

            # 6. Pre-release present (0.11.0-rc.1), incoming stable 0.11.0 -> updates!
            formula_path.write_text(formula_0110_rc1, encoding="utf-8")
            status, _ = hf.update_formula_monotonic(formula_path, "0.11.0", formula_0110)
            self.assertEqual(status, "updated")
            self.assertEqual(formula_path.read_text(encoding="utf-8"), formula_0110)

            # 7. CLI --update-existing skips downgrade cleanly (exit 0) and preserves newer formula.
            sums_file_0110 = Path(tmp) / "SHA256SUMS-0.11.0.txt"
            sums_file_0110.write_text(_sample_checksums_text("0.11.0"), encoding="utf-8")
            sums_file_0111 = Path(tmp) / "SHA256SUMS-0.11.1.txt"
            sums_file_0111.write_text(_sample_checksums_text("0.11.1"), encoding="utf-8")

            out_buf = io.StringIO()
            with redirect_stdout(out_buf):
                rc = hf.main(["--tag", "v0.11.1", "--checksums", str(sums_file_0111), "--update-existing", str(formula_path)])
            self.assertEqual(rc, 0)
            self.assertTrue(out_buf.getvalue().startswith("updated:"))
            self.assertEqual(formula_path.read_text(encoding="utf-8"), formula_0111)

            out_buf = io.StringIO()
            with redirect_stdout(out_buf):
                rc = hf.main(["--tag", "v0.11.0", "--checksums", str(sums_file_0110), "--update-existing", str(formula_path)])
            self.assertEqual(rc, 0)
            self.assertTrue(out_buf.getvalue().startswith("skipped_downgrade:"))
            self.assertEqual(formula_path.read_text(encoding="utf-8"), formula_0111)


if __name__ == "__main__":
    unittest.main()
