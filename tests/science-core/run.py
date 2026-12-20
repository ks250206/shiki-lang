"""Run the same science regressions on Stage 0 and the embedded Stage 2."""
from concurrent.futures import ThreadPoolExecutor
import os
from pathlib import Path
import subprocess
import sys

TARGETS = ("interpreter", "native", "js", "wasm-gc", "wasm")
ROOT = Path(__file__).resolve().parent


def run(case):
    fixture, target = case
    env = dict(os.environ, RUSTC="/nonexistent/rustc", CARGO="/nonexistent/cargo")
    env.pop("SHIKI_STAGE2_BIN", None)
    env.pop("SHIKI_FRONTEND", None)
    if target == "interpreter":
        env["SHIKI_FRONTEND"] = "stage0"
    cmd = [os.environ.get("SHIKI", "shiki"), "run", str(fixture),
           "--target", target, "--no-cache"]
    try:
        result = subprocess.run(cmd, env=env, capture_output=True, text=True, timeout=600)
    except subprocess.TimeoutExpired:
        print(f"{fixture.stem} {target} FAILED after 600 seconds", flush=True)
        return False
    ok = result.returncode == 0 and result.stdout == "ok\n"
    print(f"{fixture.stem} {target} {'ok' if ok else 'FAILED'}",
          "" if ok else result.stdout + result.stderr, flush=True)
    return ok


if __name__ == "__main__":
    fixtures = sorted(ROOT.glob("*.shiki"))
    if sys.argv[1:]:
        fixtures = [ROOT / (name + ".shiki") for name in sys.argv[1:]]
    if not fixtures or any(not f.is_file() for f in fixtures):
        sys.exit("Expected existing science fixture names without the .shiki extension")
    cases = [(f, t) for f in fixtures for t in TARGETS]
    with ThreadPoolExecutor(max_workers=4) as pool:
        results = list(pool.map(run, cases))
    for target in TARGETS:
        failed = [f.stem for (f, t), ok in zip(cases, results) if t == target and not ok]
        print(f"{target} passed {len(fixtures) - len(failed)}/{len(fixtures)}",
              *failed)
    print(f"Passed {sum(results)}/{len(results)}")
    sys.exit(0 if all(results) else 1)
