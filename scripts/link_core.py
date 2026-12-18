"""Trusted host for compiler/main.shiki link (ADR 0292). Read Core JSON on stdin."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]


def build(cli, library, output):
    if (output.name.rstrip(" .").lower().endswith(".shiki") or output.is_symlink()
            or (output.exists() and not output.is_file())):
        raise ValueError("refusing source, symlink or non-file output")
    cc = os.environ.get("CC") or ("clang" if os.name == "nt" else "cc")
    resolved = shutil.which(cc)
    if resolved is None and not os.path.isabs(cc):
        raise ValueError(f"cannot run {cc}")
    cc = os.path.abspath(resolved or cc)
    with tempfile.TemporaryDirectory(dir=output.absolute().parent) as tmp:
        # Exact argv, including the private directory. No shell or wildcard.
        flags = ["-std=c99", "-DSHIKI_EXPECTED_ABI=3", tmp + "/program.o",
                 tmp + "/runtime.c", "-o", tmp + "/program.exe"]
        target = "msvc" if os.name == "nt" and "mingw" not in cc.lower() else "host"
        if target == "msvc":
            flags.append("-Wl,/STACK:16777216")
        policy = Path(tmp) / "policy.json"
        policy.write_text(json.dumps({
            "c_functions": {"shiki_emit_v1": {
                "library": str(library.resolve()),
                "params": ["Array[Int]", "Array[Int]"], "result": "Int"}},
            "spawns": [{"argv": [cc, *flags]}],
        }), encoding="utf-8")
        result = subprocess.run([cli, "run", ROOT / "compiler/main.shiki", "--stdin",
                                 "--policy", policy, "--", "link", tmp, cc, target])
        if result.returncode:
            return 1
        exe = Path(tmp) / "program.exe"
        if exe.is_symlink() or not exe.is_file() or not exe.stat().st_size:
            raise ValueError("missing linker output")
        os.replace(exe, output)
    return 0


if __name__ == "__main__":
    if len(sys.argv) != 4:
        sys.exit("usage: link_core.py SHIKI COMPILER_LIBRARY OUTPUT < core.json")
    try:
        sys.exit(build(*map(Path, sys.argv[1:])))
    except (OSError, ValueError) as error:
        sys.exit(json.dumps({"code": "SHK-B002", "message": str(error)}))
