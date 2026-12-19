"""Exercise the release labels without modifying the checkout."""
import shutil
import tempfile
import tomllib
import unittest
from pathlib import Path

from update_readme import VERSION_LABELS, check_versions, root


class VersionSync(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.base = Path(temp.name)
        for name in ["Cargo.toml", "capabilities.json", "crates/shiki-cli/Cargo.toml",
                     "compiler/main.shiki", "crates/shiki-cli/src/compiler_host.rs", *VERSION_LABELS]:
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
        for name in ["Cargo.toml", "capabilities.json", *VERSION_LABELS]:
            path = self.base / name
            source = path.read_text(encoding="utf-8")
            path.write_text(source.replace(self.version, "0.12.3-dev"), encoding="utf-8")
        check_versions(self.base)

    def test_sources(self):
        for invalid in ["1.44.0-dev", "0.06.0", "0.6.00", "0.6", "0.6.0-rc"]:
            self.mismatch("Cargo.toml", self.version, invalid)
        self.mismatch("capabilities.json", self.version, "0.99.1")
        self.mismatch("crates/shiki-cli/Cargo.toml", "version.workspace = true", 'version = "0.1.0"')

    def test_stage2_query(self):
        self.mismatch("compiler/main.shiki", r'Fs.read_text("\0version")', '"0.1.0"')
        self.mismatch("crates/shiki-cli/src/compiler_host.rs", 'env!("CARGO_PKG_VERSION")', '"0.1.0"')

    def test_each_active_label(self):
        for name, labels in VERSION_LABELS.items():
            for label in labels:
                with self.subTest(name=name, label=label):
                    self.mismatch(name, label.format(self.version), label.format("0.99.1"))


if __name__ == "__main__":
    unittest.main()
