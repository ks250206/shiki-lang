"""ADR 0310: inventory the frozen Rust bootstrap frontend independently of Git."""
import argparse
import hashlib
import json
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
MANIFEST = "specification/stage0-seed.json"
FIXED = ("lexer", "parser", "format", "link", "comptime", "lib", "constant", "instances", "core_types")
SYNTAX = "crates/shiki-syntax/src"
INTERPRETER = "crates/shiki-interpreter/src"


def inventory(root):
    paths = [root / SYNTAX / f"{name}.rs" for name in FIXED]
    paths.extend(root / INTERPRETER / f"{name}.rs" for name in ("check", "types", "uniqueness", "affine"))
    paths.extend((root / INTERPRETER).glob("comptime.rs"))
    for directory in (root / SYNTAX / "parser", root / INTERPRETER / "check", root / INTERPRETER / "types"):
        paths.extend(directory.rglob("*.rs"))
    files = {p.relative_to(root).as_posix(): hashlib.sha256(p.read_bytes().replace(b"\r\n", b"\n")).hexdigest()
             for p in sorted(paths)}
    return {"schemaVersion": 1, "adr": "0310", "files": files}


def verify(root):
    expected = json.loads((root / MANIFEST).read_bytes())
    actual = inventory(root)
    if actual != expected:
        old, new = expected["files"], actual["files"]
        changed = [p for p in sorted(old.keys() | new.keys()) if old.get(p) != new.get(p)]
        raise ValueError("changed seed files: " + (", ".join(changed) or "invalid manifest header"))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--refresh", action="store_true", help="record an approved seed promotion")
    try:
        if parser.parse_args().refresh:
            (ROOT / MANIFEST).write_text(json.dumps(inventory(ROOT), indent=2) + "\n", encoding="utf-8")
        else:
            verify(ROOT)
    except (OSError, ValueError, KeyError, TypeError, AttributeError) as exc:
        raise SystemExit(f"ADR 0310 frozen Stage 0: {exc}. Restore the seed or review an explicit "
                         "refresh with python3 scripts/check_stage0_freeze.py --refresh") from exc
