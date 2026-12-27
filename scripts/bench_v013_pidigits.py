"""ADR 0446 supplement to the V8-only external suite. Check all 10,000 digits."""
import argparse
import json
import tempfile
from pathlib import Path

import bench_external
import bench_wasm as wasm
import bench_wasm_cross as cross
from native_measure import ROOT, digest, file_digest, observed

# ADR 0440 oracle, including the final LF.
EXPECTED = "54aa8ea267186b61d0b5c7b73934b5075e180b3bff5dd021f04625f94f73f1db"
JS = """let q = 1n, r = 0n, t = 1n, k = 1n, n = 3n, l = 3n, digits = "";
while (digits.length < 10000) {
  if (4n * q + r - t < n * t) {
    digits += n;
    [q, r, n] = [10n * q, 10n * (r - n * t), (3n * q + r) * 10n / t - 10n * n];
  } else {
    n = (q * 7n * k + 2n + r * l) / (t * l);
    r = (q + q + r) * l;
    q *= k;
    t *= l;
    l += 2n;
    k++;
  }
}
console.log(digits);
"""


def commands(cli, external, tmp):
    fixture = ROOT / "crates/shiki-cli/tests/fixtures/pidigits.shiki"
    source = fixture.read_text().replace("pidigits(30)", "pidigits(10000)")
    commands = {}
    for target in ("wasm-gc", "wasm", "wasip2", "native"):
        out = cross.build(cli, "pidigits", source, target, tmp / target)
        if target == "wasm-gc":
            command = wasm.module_command(target, out, tmp / "node.json")
        elif target == "native":
            command = [out]
        else:
            command = cross.wasi_command(out, "copying")
        commands[target] = command

    # Replace only the CLI wrapper of the pinned Go implementation. All
    # processes print the complete result, without a self-test or inner timer.
    go = (external / "clbg/go/pidigits/main.go").read_text().split("func main()")[0]
    go = go.replace('"time"', '') + "func main() { fmt.Println(pidigits(10000)) }\n"
    (tmp / "main.go").write_text(go)
    wasm.succeed(["go", "build", "-buildvcs=false", "-o", tmp / "go", tmp / "main.go"])
    commands["go"] = [tmp / "go"]
    (tmp / "main.mjs").write_text(JS)
    commands["js"] = ["node", tmp / "main.mjs"]
    return commands, dict(shiki=digest(source.encode()), go=digest(go.encode()), js=digest(JS.encode()))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", type=Path, default=ROOT / "target/release/shiki")
    parser.add_argument("--external", type=Path, required=True)
    parser.add_argument("--json", type=Path, required=True)
    args = parser.parse_args()
    cli = args.cli.resolve()
    external = args.external.resolve()
    revision = bench_external.pinned(external, bench_external.EXTERNAL_SHA)
    report = dict(provenance=wasm.provenance(cli), externalSha=revision, outputSha256=EXPECTED,
                  collector="copying", rounds=3, timeoutSeconds=300, cold={})
    report["provenance"]["harnessSha256"][Path(__file__).name] = file_digest(Path(__file__))
    with tempfile.TemporaryDirectory() as directory:
        jobs, report["inputs"] = commands(cli, external, Path(directory))
        samples = {target: [] for target in jobs}
        for i in range(report["rounds"]):
            for target in reversed(jobs) if i % 2 else jobs:
                result, _, wall, _ = observed(list(map(str, jobs[target])), wasm.clean_env(),
                                               report["timeoutSeconds"])
                if result.returncode or result.stderr or digest(result.stdout) != EXPECTED:
                    raise wasm.Failure(f"{target} status {result.returncode}: {wasm.tail(result.stderr)} "
                                       f"output digest {digest(result.stdout)}")
                samples[target].append(wall)
                print(target, wall, flush=True)
        report["cold"] = {target: wasm.stats(times) for target, times in samples.items()}
    args.json.write_text(json.dumps(report, indent=2) + "\n")


if __name__ == "__main__":
    main()
