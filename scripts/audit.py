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


def main():
    rust = scan(ROOT, "cargo", "audit", "--deny", "warnings")
    if rust["warnings"] or rust["settings"]["ignore"] or not rust["database"]["last-commit"]:
        raise ValueError("RustSec scan is incomplete or has warnings")
    files = {"Cargo.lock": lock("Cargo.lock", rust["lockfile"]["dependency-count"],
                                rust["vulnerabilities"]["count"])}
    packages = {p["name"]: p for p in tomllib.loads((ROOT / "Cargo.lock").read_text())["package"]}
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--offline", "--no-deps", "--format-version", "1"],
        cwd=ROOT, timeout=60))
    members = {p["name"] for p in metadata["packages"] if p["id"] in metadata["workspace_members"]}
    if missing := members - packages.keys():
        raise ValueError(f"Workspace crates missing from audited lockfile: {sorted(missing)}")
    if not {"shiki-providers", "shiki-host-providers", "shiki-gpu"} <= members or packages["shiki-rt"].get("dependencies"):
        raise ValueError("Missing providers or unexpected shiki-rt dependencies")
    # Separate workspaces, each with its own dependency resolution.
    for name in ("shiki-component-helper", "shiki-wasip2-https-test-host"):
        helper = f"crates/{name}/Cargo.lock"
        scanned = scan(ROOT / Path(helper).parent, "cargo", "audit", "--deny", "warnings")
        if scanned["warnings"] or scanned["settings"]["ignore"] or not scanned["database"]["last-commit"]:
            raise ValueError(f"RustSec scan of {name} is incomplete or has warnings")
        files[helper] = lock(helper, scanned["lockfile"]["dependency-count"],
                             scanned["vulnerabilities"]["count"])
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
