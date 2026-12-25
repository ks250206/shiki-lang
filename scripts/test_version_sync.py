"""Exercise the release labels without modifying the checkout."""
import hashlib
import json
import shutil
import tempfile
import tomllib
import unittest
import zipfile
from pathlib import Path

from release_tag import (
    RELEASE_TARGETS,
    VSIX_NAME,
    resolve_release_context,
    stage_release_assets,
    validate_tag_ref,
)
from update_readme import VERSION_LABELS, check_versions, root


class VersionSync(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.base = Path(temp.name)
        for name in ["Cargo.toml", "capabilities.json", "editors/vscode/package.json",
                     "crates/shiki-cli/Cargo.toml", "compiler/main.shiki",
                     "crates/shiki-cli/src/compiler_host.rs", *VERSION_LABELS]:
            (self.base / name).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(root / name, self.base / name)
        self.version = tomllib.loads((root / "Cargo.toml").read_text())["workspace"]["package"]["version"]
        check_versions(self.base)

    def mismatch(self, name, old, new):
        path = self.base / name
        original = path.read_text(encoding="utf-8")
        path.write_text(original.replace(old, new, 1), encoding="utf-8")
        with self.assertRaises(ValueError) as error:
            check_versions(self.base)
        self.assertIn(name, str(error.exception))
        path.write_text(original, encoding="utf-8")

    def test_development_version(self):
        for name in ["Cargo.toml", "capabilities.json", "editors/vscode/package.json", *VERSION_LABELS]:
            path = self.base / name
            source = path.read_text(encoding="utf-8")
            path.write_text(source.replace(self.version, "0.12.3-dev"), encoding="utf-8")
        check_versions(self.base)

    def test_sources(self):
        for invalid in ["1.44.0-dev", "0.06.0", "0.6.00", "0.6", "0.6.0-rc"]:
            self.mismatch("Cargo.toml", self.version, invalid)
        self.mismatch("capabilities.json", self.version, "0.99.1")
        self.mismatch("editors/vscode/package.json", self.version, "0.99.1")
        self.mismatch("crates/shiki-cli/Cargo.toml", "version.workspace = true", 'version = "0.1.0"')

    def test_stage2_query(self):
        self.mismatch("compiler/main.shiki", r'Fs.read_text("\0version")', '"0.1.0"')
        self.mismatch("crates/shiki-cli/src/compiler_host.rs", 'env!("CARGO_PKG_VERSION")', '"0.1.0"')

    def test_each_active_label(self):
        for name, labels in VERSION_LABELS.items():
            for label in labels:
                with self.subTest(name=name, label=label):
                    self.mismatch(name, label.format(self.version), label.format("0.99.1"))


class ReleaseTagTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.base = Path(temp.name)
        for name in ["Cargo.toml", "capabilities.json", "editors/vscode/package.json",
                     "crates/shiki-cli/Cargo.toml", "compiler/main.shiki",
                     "crates/shiki-cli/src/compiler_host.rs", *VERSION_LABELS]:
            (self.base / name).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(root / name, self.base / name)
        self.version = tomllib.loads((root / "Cargo.toml").read_text())["workspace"]["package"]["version"]

    def test_tag_matches_workspace_version(self):
        tag, ver = validate_tag_ref(f"refs/tags/v{self.version}", self.base)
        self.assertEqual((tag, ver), (f"v{self.version}", self.version))
        ctx = resolve_release_context(f"refs/tags/v{self.version}", "push", self.base)
        self.assertEqual(ctx, {"tag": f"v{self.version}", "version": self.version, "should_publish": "true"})

    def test_workflow_dispatch_is_dry_run(self):
        ctx = resolve_release_context("refs/heads/main", "workflow_dispatch", self.base)
        self.assertEqual(ctx, {"tag": f"v{self.version}", "version": self.version, "should_publish": "false"})

    def test_rejects_mismatched_or_invalid_tags(self):
        for bad in (
            "refs/tags/v0.99.9",
            f"refs/tags/v{self.version}-dev",
            f"refs/tags/{self.version}",
            "refs/tags/v0.09.0",
            "refs/heads/main",
            "",
        ):
            with self.subTest(ref=bad), self.assertRaises(ValueError):
                validate_tag_ref(bad, self.base)

    def _write_vsix(self, path, version=None, *, include_manifest=True):
        with zipfile.ZipFile(path, "w") as archive:
            if include_manifest:
                archive.writestr(
                    "extension/package.json",
                    json.dumps({"name": "shiki-lang", "version": version or self.version}),
                )

    def test_stage_release_assets_requires_all_four_targets_matching_revision_and_vsix(self):
        self.assertIn("aarch64-unknown-linux-gnu", RELEASE_TARGETS)
        self.assertEqual(len(RELEASE_TARGETS), 4)
        candidates = self.base / "candidates"
        candidates.mkdir()
        vsix = self.base / "shiki-lang.vsix"
        self._write_vsix(vsix, self.version)
        revision = "a" * 40

        for target in RELEASE_TARGETS:
            stem = f"shiki-{self.version}-{target}"
            payload = f"zip-{target}".encode()
            digest = hashlib.sha256(payload).hexdigest()
            (candidates / f"{stem}.zip").write_bytes(payload)
            (candidates / f"{stem}.zip.sha256").write_text(f"{digest}  {stem}.zip\n", encoding="utf-8")
            (candidates / f"{stem}.json").write_text(
                json.dumps({
                    "status": "passed",
                    "version": self.version,
                    "target": target,
                    "revision": revision,
                    "file": f"{stem}.zip",
                    "sha256": digest,
                }),
                encoding="utf-8",
            )

        out = self.base / "staged"
        summary = stage_release_assets(candidates, vsix, out, self.version, revision)
        self.assertEqual(summary["targets"], list(RELEASE_TARGETS))
        self.assertTrue((out / VSIX_NAME).is_file())
        sums = (out / "SHA256SUMS.txt").read_text(encoding="utf-8").splitlines()
        self.assertEqual(len(sums), 5)
        self.assertEqual(
            [line.split("  ", 1)[1] for line in sums],
            sorted([*(f"shiki-{self.version}-{t}.zip" for t in RELEASE_TARGETS), VSIX_NAME]),
        )

        # Mismatched revision on one OS must fail (all-or-nothing)
        meta_path = candidates / f"shiki-{self.version}-{RELEASE_TARGETS[0]}.json"
        meta = json.loads(meta_path.read_text(encoding="utf-8"))
        meta["revision"] = "b" * 40
        meta_path.write_text(json.dumps(meta), encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "revision mismatch"):
            stage_release_assets(candidates, vsix, self.base / "staged-bad-rev", self.version, revision)
        meta["revision"] = revision
        meta_path.write_text(json.dumps(meta), encoding="utf-8")

        # Invalid commit SHA formats must fail strictly (40-char lowercase hex only)
        for bad_rev in ("", "abc123", "g" * 40, "A" * 40, "a" * 39 + " "):
            with self.subTest(bad_rev=bad_rev), self.assertRaisesRegex(ValueError, "40-char lowercase hex"):
                stage_release_assets(candidates, vsix, self.base / "staged-bad-sha", self.version, bad_rev)

        # Mismatched, missing-manifest, or corrupt VSIX must fail closed.
        bad_vsix = self.base / "bad-version.vsix"
        self._write_vsix(bad_vsix, "9.9.9")
        with self.assertRaisesRegex(ValueError, "version mismatch"):
            stage_release_assets(candidates, bad_vsix, self.base / "staged-bad-vsix-ver", self.version, revision)

        no_manifest_vsix = self.base / "no-manifest.vsix"
        self._write_vsix(no_manifest_vsix, include_manifest=False)
        with self.assertRaisesRegex(ValueError, "missing extension/package.json"):
            stage_release_assets(candidates, no_manifest_vsix, self.base / "staged-no-manifest", self.version, revision)

        corrupt_vsix = self.base / "corrupt.vsix"
        corrupt_vsix.write_bytes(b"not-a-zip")
        with self.assertRaisesRegex(ValueError, "invalid VSIX zip archive"):
            stage_release_assets(candidates, corrupt_vsix, self.base / "staged-corrupt-vsix", self.version, revision)

        # Missing OS archive must fail (no partial release)
        (candidates / f"shiki-{self.version}-{RELEASE_TARGETS[1]}.zip").unlink()
        with self.assertRaisesRegex(ValueError, "missing release artifact"):
            stage_release_assets(candidates, vsix, self.base / "staged-missing", self.version, revision)


if __name__ == "__main__":
    unittest.main()
