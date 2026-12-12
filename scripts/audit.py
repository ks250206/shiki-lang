"""Check all lockfiles and record the scope of a successful scan."""
import hashlib
import json
import os
import subprocess
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def scan(cwd, *args):
    result = subprocess.run([*args, "--json"], stdout=subprocess.PIPE, cwd=cwd, timeout=300)
    if result.returncode:
        sys.stderr.buffer.write(result.stdout)
        result.check_returncode()
    return json.loads(result.stdout)


def lock(path, count, vulnerabilities):
    if vulnerabilities != 0 or count <= 0:
        raise ValueError(f"failed scan of {path}")
    return {"dependencies": count, "vulnerabilities": vulnerabilities,
            "sha256": hashlib.sha256((ROOT / path).read_bytes()).hexdigest()}


def pins(path):
    packages = tomllib.loads((ROOT / path).read_text(encoding="utf-8"))["package"]
    return {(p["name"], p["version"], p["source"], p["checksum"])
            for p in packages if "source" in p}


def main():
    rust = scan(ROOT, "cargo", "audit", "--deny", "warnings")
    if rust["warnings"] or rust["settings"]["ignore"] or not rust["database"]["last-commit"]:
        raise ValueError("RustSec scan is incomplete or has warnings")
    files = {"Cargo.lock": lock("Cargo.lock", rust["lockfile"]["dependency-count"],
                                rust["vulnerabilities"]["count"])}
    # Generated programs use a frozen subset of the audited workspace.
    runtime = "crates/shiki-cli/runtime/Cargo.lock"
    subset = pins(runtime)
    if not subset.issubset(pins("Cargo.lock")):
        raise ValueError("Standalone runtime dependency outside audited workspace")
    files[runtime] = lock(runtime, len(subset), 0)
    for directory in ("docs", "editors/vscode"):
        audit = scan(ROOT / directory, "npm", "audit", "--package-lock-only",
                     "--include=dev", "--audit-level=low")
        path = f"{directory}/package-lock.json"
        meta = audit["metadata"]
        files[path] = lock(path, meta["dependencies"]["total"], meta["vulnerabilities"]["total"])
    print(json.dumps({"schemaVersion": 1, "revision": os.environ.get("GITHUB_SHA"),
                      "rustsec": rust["database"], "lockfiles": files}, indent=2))


if __name__ == "__main__":
    main()
