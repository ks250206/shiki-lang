"""Build and import the public JS fixtures supported before the Core cutover."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
# Standalone files with public functions that produced a TypeScript package
# before the cutover. Keep the baseline explicit so failures cannot shrink it.
PACKAGES = """
benchmarks/component_helper_eval/fixtures/shapes.shiki
benchmarks/wasm/http.shiki
crates/shiki-cli/tests/codecs/packages/modules/a.shiki
crates/shiki-cli/tests/codecs/packages/modules/b.shiki
crates/shiki-cli/tests/codecs/packages/numeric/a.shiki
crates/shiki-cli/tests/codecs/packages/numeric/b.shiki
crates/shiki-cli/tests/codecs/packages/objects/other.shiki
crates/shiki-cli/tests/codecs/packages/prelude/a.shiki
crates/shiki-cli/tests/codecs/packages/prelude/b.shiki
crates/shiki-cli/tests/fixtures/core-js-choices.shiki
crates/shiki-cli/tests/fixtures/core-js-loops.shiki
crates/shiki-cli/tests/fixtures/core_features/std_csv.shiki
crates/shiki-cli/tests/fixtures/core_verify/constructors.shiki
crates/shiki-cli/tests/fixtures/js_core/async.shiki
crates/shiki-cli/tests/fixtures/js_core/boundary.shiki
crates/shiki-cli/tests/fixtures/js_core/exports.shiki
crates/shiki-cli/tests/fixtures/soa-consuming.shiki
crates/shiki-cli/tests/fixtures/wasm_opt/updates.shiki
crates/shiki-cli/tests/interop/contract/app.shiki
crates/shiki-cli/tests/interop/contract/area_v1_0_0.shiki
crates/shiki-cli/tests/interop/contract/area_v2_0_0.shiki
crates/shiki-cli/tests/interop/contract/impls/ops.shiki
crates/shiki-cli/tests/interop/matrix.shiki
crates/shiki-cli/tests/interop/trees.shiki
crates/shiki-component-helper/tests/fixtures/shapes.shiki
examples/autodiff/train.shiki
examples/calibration/fit.shiki
examples/constants/limits.shiki
examples/eis/spectrum.shiki
examples/fft/signal.shiki
examples/interop/calibration.shiki
examples/interop/observations.shiki
examples/interop/reading.shiki
examples/interop/tensor.shiki
examples/javascript/readings.shiki
examples/modules/math/geometry.shiki
examples/neural/xor.shiki
examples/reexports/shapes.shiki
examples/reexports/shapes/core.shiki
tests/packed-numeric/shadow.shiki
tests/wasm-matrix/http/echo.shiki
tests/wasm-matrix/http/file-access.shiki
tests/wasm-matrix/http/json.shiki
tests/wasm-matrix/http/result-error.shiki
tests/wasm-matrix/http/router.shiki
tests/wasm-matrix/http/upstream.shiki
""".split()
PROGRAMS = ["examples/fft/main.shiki", "crates/shiki-cli/tests/fixtures/native_basic/parse.shiki"]


def check(shiki, source):
    with tempfile.TemporaryDirectory() as tmp:
        out = Path(tmp)
        build = [shiki, "build", source, "--target", "js", "--pipeline", "core"]
        for flags in (["-o", out / "lib.mjs"], ["--bindings", "typescript", "-o", out / "pkg"]):
            subprocess.run(build + flags, cwd=ROOT, check=True, stdout=subprocess.DEVNULL)
        for file in [out / "lib.mjs", out / "pkg/index.js"]:
            mapping = json.loads(Path(str(file) + ".map").read_text(encoding="utf-8"))
            if mapping["file"] != file.name or mapping["version"] != 3:
                raise ValueError(f"invalid source map for {source}")
        subprocess.run(["node", "--input-type=module", "-e", r"""
            import assert from 'node:assert/strict'
            import { readFileSync } from 'node:fs'
            import * as lib from './lib.mjs'
            import * as pkg from './pkg/index.js'
            assert.ok(Object.keys(lib).length)
            assert.deepEqual(Object.keys(pkg), Object.keys(lib))
            const types = readFileSync('./pkg/index.d.ts', 'utf8')
            const names = Array.from(types.matchAll(/^export \{ \$api\d+ as (".*") \};$/gm),
                                     match => JSON.parse(match[1]))
            assert.deepEqual(names.sort(), Object.keys(pkg))
        """], cwd=out, check=True)
    print(f"ok {source}", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("shiki", type=Path)
    parser.add_argument("--jobs", type=int, default=4)
    args = parser.parse_args()
    shiki = args.shiki.resolve()
    with ThreadPoolExecutor(args.jobs) as pool:
        results = [pool.submit(check, shiki, source) for source in PACKAGES + PROGRAMS]
        for result in results:
            result.result()
    print(f"{len(PACKAGES)} public fixtures and {len(PROGRAMS)} programs passed as modules and packages")


if __name__ == "__main__":
    main()
