---
title: Build & Multi-Target Execution
description: Compile and run Shiki programs on Interpreter, Native AOT, WASI Preview 1 WebAssembly, JavaScript/TypeScript, Browser, Component Model, and FFI targets.
---

Once the ZIP and local dependencies are in place, you can build and run Shiki programs offline without an internet connection or a Rust toolchain (`rustc`, `cargo`, `rustup`). This covers Native, JIT (run only), WASI, WasmGC and JS. The release includes extended standard library providers and typed Serde for Native and WASI. Native linking needs a C toolchain and system SDK. Install Wasmtime 51 for `shiki run --target wasm` and Node.js 24.2+ for JS and WasmGC. The CLI embeds the native v1 computational provider archive, WASI reactor and WASI runner at release time. CI extracts the ZIP outside the checkout and checks the resulting binaries against fixed outputs.

Shiki compiles the same checked source code to multiple targets with identical overflow checks, contract checks, and structured error reporting (`file:line:column: error[CODE]: message`).

## Standalone native and WASI programs

The release CLI uses the self-hosted Stage 2 compiler for native builds. For development and debugging, `shiki run` defaults to the reference Rust interpreter with full host I/O subject to policy. Run `@test` functions with `shiki test` and check proof obligations with `shiki prove`.

```text
.shiki
├─ shiki run → Rust interpreter
└─ shiki build (Stage 2)
   ├─ Core IR
   │  ├─ native  → Cranelift → object + shiki-rt → executable
   │  ├─ wasm    → WASI Preview 1 module (default)
   │  ├─ wasip2  → WASI Preview 2 component
   │  └─ wasm-gc → WasmGC module
   └─ js → transpile → standalone ES module (+ optional WebGPU)
```

For native AOT, the system linker combines Cranelift objects with the C99 runtime `shiki-rt`. When a program needs extended standard library providers, the CLI links `libshiki_providers.a` on Unix or `shiki_providers.lib` on MSVC. For direct Preview 1 output it links the `shiki_providers.wasm` reactor into the module as needed. These [prebuilt providers](https://github.com/ks250206/shiki-lang/blob/main/specification/0313-prebuilt-stdlib-provider-archives.md) ship with the CLI. Direct Preview 1 modules require Wasmtime 51+ with GC, function references and exceptions enabled.

[Host Provider ABI v2](https://github.com/ks250206/shiki-lang/blob/main/specification/0349-host-provider-abi-v2.md) defines how native code owns and closes resources such as file readers. The C99 runtime applies the same rules to files, streams and child processes. Only programs with tasks or synchronization types such as `Channel` and `Mutex` link the [task executor](https://github.com/ks250206/shiki-lang/blob/main/specification/0352-native-task-executor.md) archive, `libshiki_host_providers.a` (`shiki_host_providers.lib` on MSVC). Pure computation and programs using only the v1 computational providers do not need it.

Stage 2 expands a `pub macro` in its defining module’s scope. Use `p.round_up!(37, 8)` after `import packing as p`, or `round_up!(37, 8)` after `import packing.{round_up}`. You cannot re-export a macro with `pub import`. Changing only a private helper macro in the defining module also invalidates cached builds of its callers.

From the repository root, run `shiki build examples/imported-macro/main.shiki --target native --pipeline core -o round-up`. The resulting program prints `40`, `8` and `7` on separate lines.

Native AOT links the `F64` methods `tan`, `asin`, `acos`, `atan`, `sinh`, `cosh`, `tanh` and `cbrt` directly. They use the same operation order as the interpreter under [ADR 0135](https://github.com/ks250206/shiki-lang/blob/main/specification/0135-shared-transcendental-functions.md).

### Check which route a build took

```sh
shiki build app.shiki --target native --pipeline auto --explain
SHIKI_PIPELINE_TRACE=routes.jsonl shiki build app.shiki --target native --pipeline core
```

By default, `shiki build --target native` writes an executable of machine code only. It contains neither the interpreter nor your source text. If a program is outside the range of the direct emitter, the build stops with a positioned `SHK-B001` and writes no executable. ([ADR 0368](https://github.com/ks250206/shiki-lang/blob/main/specification/0368-native-aot-default-no-fallback.md)) Errors in the program itself, such as type errors, also stop the build. `--pipeline core` names the same route explicitly. `--explain` prints the route, and `SHIKI_PIPELINE_TRACE` appends a JSON record of it to the named file. The trace works for every target and never changes the build.

```text title="Outside the supported range"
$ shiki build wide.shiki --target native
wide.shiki:2:17: error[SHK-B001]: stage2 unsupported: unsupported native build: unsupported Core literal; `shiki run` can still run this program
```

A failed build leaves an executable from an earlier build at the `-o` path as it was. Check the exit code, not whether the file exists, to know if the build succeeded.

Native builds use the Stage 2 checker. It reports most errors as `shiki check` does, but some have another message or position, and it does not find every error yet, such as a violation of `@no_alloc`. Run `shiki check` as well before you distribute a program. ADR 0368 lists the differences.

Keep using `shiki run` and `shiki test` for development runs and `@test` functions. Both use the reference interpreter, so they also accept programs that report `SHK-B001`. `shiki prove` checks proofs with a solver such as Z3 and does not run the program.

For Preview 1 modules (`--target wasm`, as well as `shiki build` when `--target` is omitted), `auto` also emits direct Wasm only and never falls back automatically to bundling the interpreter ([ADR 0373](https://github.com/ks250206/shiki-lang/blob/main/specification/0373-phase15-no-wasip1-fallback.md)). Unsupported features and single functions exceeding 50,000 expressions fail cleanly with a positioned `SHK-B001` and leave no stale previous `.wasm` artifact behind. `core` names the same direct route explicitly, while only explicit `--pipeline legacy` bundles the [ADR 0314 runner](https://github.com/ks250206/shiki-lang/blob/main/specification/0314-zero-runtime-cargo-rustc-build-pipeline.md).

Native Core specializes functions with explicit `const N: Nat` arguments and keeps distinct tensor dimensions. In Stage 2, free functions, `impl[const N: Nat]` blocks, and inherent `impl` methods (including their contracts and closures) can also read `const N: Nat` directly as a read-only `Int` value ([ADR 0394](https://github.com/ks250206/shiki-lang/blob/main/specification/0394-const-nat-value-reference.md)); `const N: Nat` on `trait` headers or `trait` methods remains out of scope (`SHK-P001`). Each monomorphized specialization substitutes the concrete `Nat` directly as an `Int` literal with zero runtime argument overhead, and distinct values (such as `size[3]()` and `size[5]()`) always specialize separately across Native Core, WasmGC, WASI, JS Core, and the Core VM. Reassignment (`N = 1`, `N += 1`) is rejected with `SHK-T004`, while lexical shadowing works as usual (the `const N: Nat` parameter shadows a module-level `const N`, and a local `let N = ...` shadows the parameter). For `a ?? b`, it evaluates `a` once and runs `b` only for `None`. If both operands have type `Option[Int]`, the result keeps that type. If `a` is `Some(None)` of type `Option[Option[Int]]` and `b` has type `Option[Int]`, the result is `None` and `b` does not run. String prefixes, structs and named enum variants can be matched with guards. A false guard continues at the next arm without evaluating the subject again.

The explicit `--pipeline legacy` Preview 1 runner uses `shiki.wasm`. Before packaging, `check_bundle(wasm=true)` rejects reachable host calls such as `Fs`, `Http` and `Sql` that the program does not handle itself. Direct Preview 1 output can use granted directories. [Preview 2 and WasmGC](../../reference/targets/) are AOT-only and reject `--pipeline legacy`.

When distributing a runner bundle created with explicit `--pipeline legacy`, remember that it contains **source text and diagnostic paths**. You can move it without the project directory. The WASI snapshot is limited to 16 MiB including its length. Running a direct Preview 1 module requires Wasmtime 51+ with GC, function references and exceptions enabled (`wasmtime run -W gc=y,function-references=y,exceptions=y app.wasm`). For WASI 0.2 commands use `--target wasip2`. To expose pure public functions as a typed library use `--target component`. Both use direct code generation.

### Arithmetic on `const N: Nat`

Stage 2 accepts linear expressions such as `N + M`, `2 * N` and `N - 1` wherever a type or call takes a `const` argument ([ADR 0402](https://github.com/ks250206/shiki-lang/blob/main/specification/0402-const-nat-linear-arithmetic.md)). A subtraction needs a `where` clause that shows it cannot be negative.

```text title="Stage 2 example"
fn size[const N: Nat]() -> Int {
  N
}

fn join[const N: Nat, const M: Nat](
  a: Vector[Int, N],
  b: Vector[Int, M],
  out: Vector[Int, N + M]
) -> Vector[Int, M + N] {
  let len = N + M
  let mut joined = out
  for i in 0..<len {
    joined[i] = if i < N { a[i] } else { b[i - N] }
  }
  joined
}

fn tail[const N: Nat](v: Vector[Int, N], out: Vector[Int, N - 1]) -> Vector[Int, N - 1]
  where N >= 1
{
  let mut rest = out
  for i in 0..<N - 1 {
    rest[i] = v[i + 1]
  }
  rest
}

fn main() effects { Console } {
  let a: Vector[Int, 2] = [1, 2]
  let b: Vector[Int, 3] = [3, 4, 5]
  println(join(a, b, [0, 0, 0, 0, 0]))
  println(tail(b, a))
  println(size[2 * 3 + 1]())
}
```

```text title="Output"
[1, 2, 3, 4, 5]
[4, 5]
7
```

The compiler compares expressions in the form `constant + coefficient * parameter + …`. `N + M` and `M + N` are the same type, as are `N + N` and `2 * N`, and `(N + 1) - 1` and `N`.

A `where` clause joins comparisons (`>=`, `>`, `<=`, `<`, `==`) with `,` or `&&`. Functions with a body and inherent `impl` methods can declare one. Every caller has to satisfy it:

| Call | Result |
| --- | --- |
| `tail[3](b, a)` | Accepted |
| `tail[0](…)` | `SHK-T009`: `N >= 1` does not hold |
| `tail[1](…)` | `SHK-T009`: `N >= 1` holds, but the result would be `Vector[Int, 0]` |
| `tail[K](…)` in a function with `where K >= 2` | Accepted |
| `tail[K](…)` in a function without `where` | `SHK-T009`, naming the missing constraint |

The compiler also checks the limits once the values are known. A `Nat` is between 0 and 4294967295. Each dimension of a `Vector`, `Matrix` or `Tensor` is at least 1, and the whole value has at most 1,048,576 elements. `Vector[Int, N + M]` with `N = 1000000` and `M = 100000` fails with `SHK-T009`.

These forms are rejected:

- Products of two parameters such as `N * M`, and `/` or `%` (`SHK-T002`).
- Solving a sum for its terms. Passing a value of length 5 as `Vector[Int, N + 1]` does not determine `N` (`SHK-T003`); write `f[4](v)`.
- `.item()` and `.reshape(…)` on a tensor with an unknown dimension, such as `Tensor[F64, N + 1]` (`SHK-T009`).
- Arithmetic in a tensor constructor. Write `Tensor[F64, 3].zeros()`, not `Tensor[F64, 2 + 1].zeros()`.
- Changing a `const` argument on the way around a recursion. A call from `f[N]` that returns to `f[N - 1]` or `f[N + 1]` is `SHK-T002`, even through other functions. If the call goes through a trait bound, `run` and `build` report it and `shiki check` does not. Recursion from `f[N]` to `f[N]` works. Pass a value that changes as an `Int` parameter.

### Bundling the interpreter is deprecated

`shiki build --target native --pipeline legacy` and `shiki build --target wasm --pipeline legacy` (including omitted `--target`) pack the interpreter and your source text into one artifact, as earlier versions did. Because bundling is scheduled for removal, every such build prints the warning `SHK-B007` to stderr. The same applies when `SHIKI_PIPELINE=legacy` is set ([ADR 0368](https://github.com/ks250206/shiki-lang/blob/main/specification/0368-native-aot-default-no-fallback.md), [ADR 0373](https://github.com/ks250206/shiki-lang/blob/main/specification/0373-phase15-no-wasip1-fallback.md)).

If a build now stops with `SHK-B001`:

1. Update the code or target based on the diagnostic. For example, switch WASI networking programs from `--target wasm` to `--target wasip2`. For functions exceeding 50,000 expressions, split the work into smaller helpers or move large tables into external files.
2. If you do not need to distribute the program, run it with `shiki run` (`shiki run`, `shiki test`, and `shiki prove` are unchanged).
3. Only if you cannot change the program yet, add `--pipeline legacy` and [open an issue](https://github.com/ks250206/shiki-lang/issues) for the feature you need.

Native and bundled executables both accept `--policy FILE`, `--format=json` and program arguments after `--`.

[Phase 12](https://github.com/ks250206/shiki-lang/issues/567) made Stage 2 the primary native build path and tuned its performance. The [measurements](https://github.com/ks250206/shiki-lang/blob/main/benchmarks/native/phase-12.md) compare it with the previous path, Go and CPython, and list what is still slower. [Phase 13](https://github.com/ks250206/shiki-lang/issues/582) removed the automatic switch to the interpreter from default native builds. [ADR 0368](https://github.com/ks250206/shiki-lang/blob/main/specification/0368-native-aot-default-no-fallback.md) compares executable size, startup, build time and run time.

## Serve an HTTP handler with Wasmtime

Define a public `handle` and omit `main`. Wasmtime 51 accepts connections and passes requests to the component. The guest needs no listen permission. The distributed CLI builds it without a Rust toolchain.

```shiki title="handler.shiki"
import std.http

pub fn handle(req: http.Request) -> http.Response {
  if req.method == "POST" && req.path == "/echo" {
    return http.Response { status: 201, headers: [("x-mode", "echo")], body: req.body }
  }
  http.empty(404)
}
```

```sh
shiki build handler.shiki --target wasip2 -o handler.wasm
wasmtime serve -S cli=n --addr 127.0.0.1:8080 handler.wasm
```

In another terminal run `curl -i --data-binary '雪' http://127.0.0.1:8080/echo`. Expect status 201, the header `x-mode: echo` and the body `雪`. The path includes the query, so `/echo?x=1` returns 404 in this example. See [HTTP handlers and outbound grants](../../reference/http/#wasi-02-http-handlers) to forward a request.

## GPU and WebGPU

Keep the ZIP directory structure intact so the linker can find the GPU provider. Use `shiki build model.shiki --target gpu -o model` for a standalone executable. For the browser, choose [WebGPU](../../reference/targets/#webgpu) with `--target js --webgpu` or `--target wasm-gc --webgpu`. Compare annotated benchmarks with `shiki bench model.shiki --target cpu,gpu`.

## Running Across Four Core Targets

```sh
shiki run app.shiki                  # Interpreter (default)
shiki run app.shiki --target native  # Native AOT binary
shiki run app.shiki --target wasm    # WASI Preview 1 WebAssembly
shiki run app.shiki --target js      # JavaScript (Node.js 24.2+)
```

### Selecting the JavaScript pipeline

Use `shiki run app.shiki --target js --pipeline core` to run verified Core IR. The same option works for `build` and TypeScript packages. The default `auto` checks the whole program before execution. Programs using F64, automatic differentiation or other features outside Core use the legacy generator. In that case `core` stops with `SHK-B001` before execution or file output. Use `--pipeline legacy` for comparison.

Importing the ES module leaves `main` idle. Call `main()` explicitly or run a standalone build directly with Node.js. Source map columns use UTF-16 units. JSON diagnostic spans use the original UTF-8 byte offsets.

## Saving Build Artifacts

```sh
shiki build app.shiki --target native -o app
shiki build app.shiki --target wasm -o app.wasm
shiki build app.shiki --target js -o app.mjs
shiki build lib.shiki --target js --bindings typescript -o pkg
shiki build lib.shiki --target browser -o web.mjs
shiki build lib.shiki --target component -o comp.component.wasm
shiki build app.shiki --target core-ir
```

## Build a development executable with Cranelift

```sh
shiki build app.shiki --target native --pipeline core -o app
shiki build app.shiki --target native --pipeline core -o app.o
```

The JIT and development object generator support checked Int arithmetic, comparisons and assertions, records, enums, guarded matches, closures, dynamic calls, arrays, strings, views, contracts, `?`, `defer`, `errdefer` and Console output within Core IR. ([ADR 0277](https://github.com/ks250206/shiki-lang/blob/main/specification/0277-native-composites-cleanup-and-switchover.md)) Unsupported programs report SHK-B001. An `.o` or `.obj` output always needs Cranelift. An output ending in `.o` or `.obj` skips linking. Artifacts contain diagnostic file paths. Pass `--format=json` to the executable for JSON diagnostics.

In native builds, Stage 2 also compiles these basic operations. Results, the order of a `Map` or `Set`, and diagnostics with their positions match the interpreter. ([ADR 0362](https://github.com/ks250206/shiki-lang/blob/main/specification/0362-native-basic-operations.md))

- `**`, `gcd`, `clamp` and the `checked_*` methods of `Int`, and the mathematical functions of `F64`.
- Range-checked arithmetic on `U8` through `U128`, `I8` through `I32`, and `I128`.
- Arithmetic on quantities and complex numbers, and the operators of `std.exact`.
- `cmp`, `min`, `max` and sorting, which also follow your own `Ord` implementations.
- `Array` and `Iterator` operations such as `sum`, `scan`, `windows`, `chunks`, `partition` and `group_by_key`.
- `Map.from`, `Set.from`, `EnumMap`, `Deque`, `BinaryHeap`, `SortedMap` and `SortedSet`.
- Format specifiers such as `{:>8.2f}`, and `panic`, `todo` and `unreachable`.

Native and JIT support `grad`, `value_and_grad` and `hvp` on `F64`, `Array[F64]`, F64 and F32 tensors, and tuples and records of these types. You can nest first derivatives up to second order, call `F64.second_derivative`, and use `stop_gradient()` on scalars and tensors. Tensor operations such as elementwise arithmetic, `sum` and `matmul` record individual scalar operations. Large matrix products can reach the gradient tape limit.

Native and `--target jit`, for both `shiki run` and `shiki test`, support matrix factorizations, `solve` and `least_squares` on F32 and F64 tensors.

Row reductions, `softmax` and test handlers are not supported. [`scripts/native_coverage.json`](https://github.com/ks250206/shiki-lang/blob/main/scripts/native_coverage.json) lists every documented example that does not run, with the reason.

When an `assert` comparison of arrays, records, enums or maps fails, native AOT reports both values at the original comparison. Each preview shows up to 80 Unicode characters followed by `...` if truncated. The program evaluates each operand once, from left to right, and formats the values only on failure.

Development executables link the C99 runtime from `shiki-rt`. Only the compiler uses Cranelift. Console output requires no Regex or crypto libraries. The linker wrapper and executable startup both check the ABI version. If you see `SHK-B002` reporting an ABI mismatch, rebuild older objects with the same compiler. Pass `--format=json` to the executable for a JSON startup diagnostic. ([ADR 0286](https://github.com/ks250206/shiki-lang/blob/main/specification/0286-shiki-rt-separation-and-abi-versioning.md))

The first build compiles the bundled C99 runtime. Subsequent builds reuse its object. Neither needs rustc or Cargo. Linux requires cc (GCC or Clang), a linker and libc development files. Install Xcode Command Line Tools on macOS. Windows requires clang.exe, MSVC link.exe, the CRT and Windows SDK. Set `CC` to the driver executable and `SHIKI_CACHE_DIR` to an absolute cache path to override the defaults.

On Linux, a program that works mostly on strings or a `Map` can run faster if you build it with `--cc clang`. With Clang 18 instead of GCC 13, [k_nucleotide and 1brc](https://github.com/ks250206/benchmarks-shiki) took 30 to 40% less time. The results are the same.

Native and JIT use Cranelift’s `speed` setting by default. For comparisons, set `SHIKI_CRANELIFT_OPT_LEVEL` to `none` or `speed_and_size`. Compiler bootstraps and `--save-temps` use the default for reproducibility.

The C runtime is compiled with `-O3`. Changes to the source (including standard library provider definitions), target, C driver or compile flags invalidate the cached object. Builds continue if the cache is unavailable. Even on a runtime cache hit, `--save-temps` saves both `runtime.c` and `runtime.o`.

Set `SHIKI_CACHE_TRACE=1` to see which modules Stage 2 reuses. For comparison, run `shiki build square.shiki --no-cache` to bypass both caches. See the [CLI reference](../../reference/cli/#incremental-builds) for storage options.

On an Apple M4 Max running macOS 27.2.1, 25 builds per condition of a small example took a median of 99.5 ms (p95 163.0 ms) with an empty runtime cache and 64.1 ms (p95 123.3 ms) with reuse, including CLI startup and linking. See [ADR 0275](https://github.com/ks250206/shiki-lang/blob/main/specification/0275-cranelift-object-emission-and-dev-linking.md) for reproduction steps.

### Link Core from Shiki

The developer example prepares a one-use policy and launches the Shiki `link` stage. Shiki writes `core.json`, passes only the staging directory to `shiki_emit_v1`, runs the C99 linker driver, then atomically replaces the output on success. Python is unnecessary. Use a trusted checkout, output directory and compiler library (`libshiki_compiler.dylib` on macOS, `libshiki_compiler.so` on Linux, `shiki_compiler.dll` on Windows). Set `CC` to a single executable, defaulting to `cc` or Windows `clang`. Use `demo.exe` on Windows. Core failures report `SHK-B001`, ABI, linker and filesystem failures report `SHK-B002`. ([ADR 0292](https://github.com/ks250206/shiki-lang/blob/main/specification/0292-compiler-c-abi-and-shiki-linker-driver.md))

```sh
cargo build -p shiki-cli
cargo run -p shiki-cli --example link_core -- ./demo < crates/shiki-cli/tests/selfhost_link/minimal.json
./demo
```

## Host operations and policies

Stage 2 native builds support files, streams, environment variables, child processes, OS randomness, host facts and signals. Results, error messages and cleanup order match the interpreter. Grants are never part of the build. Pass them with `--policy` on every run.

```shiki
// report.shiki
import std.process as process

async fn report() -> Result[Unit, String] effects { Async, Console, Environment, FileSystem, Process } {
  let dir = await Fs.create_temp_dir("report-")?
  let out = await Fs.create_writer(dir + "/lines.txt")?
  defer { println(await Io.close(out)) }
  let lines = await Fs.lines("input.txt")?
  while true {
    match await Fs.next(lines)? {
      Some(line) => await Io.write(out, line.trim() + "\n")?,
      None => break,
    }
  }
  await Io.flush(out)?
  await Fs.replace_text("report.txt", await Fs.read_text(dir + "/lines.txt")?)?
  println(await Env.get("REPORT_NAME")?)
  println(await process.run(process.command("/bin/echo").with_args(["done"]))?.stdout)
  Ok(())
}

async fn main() effects { Async, Console, Environment, FileSystem, Process } {
  println(await report())
}
```

```text title="Output"
Err("permission denied: Fs.create_temp_dir")
```

Without a policy the first operation fails and no file changes. Save the grants as `policy.json` and run the program again.

```json
{
  "files": {"root": "data", "allow": ["read", "create", "modify"], "temp": "tmp"},
  "environment": ["REPORT_NAME"],
  "spawns": [{"argv": ["/bin/echo", "done"]}]
}
```

```sh
mkdir -p data/tmp && printf ' a \n b\n' > data/input.txt
shiki build report.shiki --target native --pipeline core -o report
REPORT_NAME=daily ./report --policy policy.json
```

```text
Some("daily")
done

Ok(())
Ok(())
```

The run writes `data/report.txt` and removes the temporary directory on exit.

| Policy key | Allows |
| --- | --- |
| `files`, or `read_root`, `create_root` and `modify_root` | `Fs`, and `Io` on streams opened by `Fs`. Temporary entries also need `files.temp` |
| `file_limit` | Maximum bytes for one read or write, 4 MiB by default |
| `environment` | Variable names visible to `Env.get` and `Env.list` |
| `processes`, `spawns` | `Process.run` and `Process.spawn`. The full argument list, environment, working directory and use of standard input must match |
| `starts` | [`start` of `std.process`](../process/): grants per directory, output to files and deadlines of up to 7 days |
| `timeout_ms` | Time to wait for a child process, and the longest `Task.sleep` if it exceeds 10 seconds |
| `system`, `signals` | Individual `Sys.*` facts, and signals delivered after `Signal.listen` |
| `random` | `Random.bytes` and the generators of `std.uuid`, `std.ulid` and `std.nanoid` |
| `clock` | `false` rejects clock reads |
| `c_functions` | Calls to [`extern "C"` functions](../async/). `array_limit` caps the array elements per function |

Relative paths start at the directory of the policy file. An unknown key or invalid value stops the program with status 2 before `main` starts.

Copies of a handle such as `FileReader`, `FileWriter` or `FileLines` share one position, and closing one closes all of them. Open handles and temporary entries are released whether the program ends with `Err`, a trap or `Cli.exit`. Handles have no equality.

- Windows Native Core supports `Fs` operations, including `fs.write_at`, temporary entries and file-backed compression and archive streams, as well as `Env.get`, `Env.list`, `Random.bytes`, `Uuid.v4` and `Sys.*`. Grant access with `--policy`. Read-only roots must be on local NTFS or ReFS volumes. Creating or modifying files and using temporary entries require local NTFS. `Process.*` and `Signal.*` still report `SHK-B001` for Core builds and object output.
- `std.cli.parse` derives a static schema on Native, WASI Preview 1 and 2 commands, and Node.js. Help and version exit with 0. Invalid arguments go to stderr and exit with 2. Typed Preview 2 commands require `wasi:cli/exit@0.2.12`. Wasm-GC and HTTP proxies reject typed parsing with `SHK-B001`.
- Both `shiki run --target js` and `node tool.mjs -- ARGS` pass through stdin and the program's exit status. Importing the module leaves the command idle. An embedded typed command needs explicit `args`, `stdout`, `stderr` and `exit`.
- `Cli.stdin`, `Cli.read_frame`, `Fs.lines` with an encoding, `std.sys.with_temp_dir` and test handlers are not available. With `--pipeline core` they report `SHK-B001`.
- Native file operations never follow symbolic links. `cpu_count` is the number of usable CPUs and ignores cgroup quotas. On Windows it counts active logical processors across all processor groups.
- `std.parquet`, `std.netcdf`, `std.tiff`, `std.zarr` and `std.random` compute through the prebuilt providers. So do `inspect` and `decode` of `std.hdf5`. `std.columnar` and the `Bridge` of `std.hdf5` still run their Python scripts as child processes.

## Native servers and databases

`Tcp`, `Udp`, `Dns`, `Http`, `Https`, `WebSocket`, `Sql` and `Db`, and the modules `std.net`, `std.http`, `std.web`, `std.sql` and `std.db` built on them, run in standalone executables on Linux, macOS and Windows. The Windows tests cover loopback connections and local databases. CI does not yet run a dedicated `selfhost_net` job on macOS. The executable contains SQLite and the TLS implementation, so the target machine needs no other library.

```shiki title="server.shiki"
module main

import std.http
import std.web

struct Note { id: Int, title: String }

async fn handle(req: http.Request) -> Result[http.Response, String] effects { Async, Database } {
  if req.path != "/notes" {
    return http.text(404, "not found")
  }
  let rows: Array[Note] = await Sql.transaction("notes", [[]])?
  http.json(200, Json.encode(rows)?)
}

async fn serve() -> Result[Unit, String] effects { Async, Database, Network } {
  let server = await Http.listen("127.0.0.1:18082")?
  await web.serve_async(server, handle, 0)
}

async fn main() effects { Async, Console, Database, Network } {
  println(await serve())
}
```

```json title="policy.json"
{
  "listen": ["127.0.0.1:18082"],
  "database": {
    "path": "notes.sqlite3",
    "transactions": {"notes": ["SELECT id, title FROM note ORDER BY id"]}
  }
}
```

```sh
python3 - <<'PY'
import sqlite3
with sqlite3.connect("notes.sqlite3") as db:
    db.executescript("""CREATE TABLE note(id INTEGER PRIMARY KEY, title TEXT NOT NULL);
INSERT INTO note(title) VALUES ('first'), ('second');""")
PY
shiki build server.shiki --target native --pipeline core -o server
./server --policy policy.json
```

From another terminal, `curl http://127.0.0.1:18082/notes` returns both notes as JSON.

```json
[{"id":1,"title":"first"},{"id":2,"title":"second"}]
```

Without a policy `Http.listen` returns `Err("permission denied: Http.listen")` and opens no port. The keys and their checks are those of the interpreter.

| Policy key | Allows |
| --- | --- |
| `network` | Peers as `IP:port` for `Tcp`, `Http` and `WebSocket` clients |
| `listen`, `http_clients` | Addresses to listen on, and the clients they accept |
| `tcp_listen` | Addresses for `Tcp.listen`, the clients they accept and the number of open connections |
| `tls`, `tls_listen` | Name and certificate of a TLS peer, certificate and key of a server |
| `dns`, `udp` | Names to look up. UDP addresses and their peers |
| `body_limit`, `receive_limit`, `timeout_ms` | Maximum size of a sent and a received body, and the time for one operation |
| `stream_limit`, `idle_timeout_ms` | Total size of a [streamed HTTP body](../http-streaming/), and the wait for its next bytes |
| `sqlite`, `database` | In-memory queries and the registered operations of `Sql` |
| `databases` | Connections and statements of `Db`. With `statements_from`, pass the output of `shiki policy bundle` |
| `http3` | QUIC addresses for `Http3`, together with `network` and `tls` |
| `smtp` | Mail servers for `std.email`, their security and the environment variables of the credentials. The address must also be in `network` |
| `event_store` | The one file of `std.eventstore` |
| `serial_ports` | Device paths for `Serial`, `std.modbus` and `std.scpi` |
| `webrtc` | Pairs of loopback addresses for `WebRtc` |
| `ai`, `ai_embed`, `ai_rerank`, `ai_stream`, `ai_tools` | Address and model of each kind of `Ai` call, and the tools it may run |

- The linker keeps only what a program uses. An HTTP server contains neither SQLite nor TLS. [ADR 0349](https://github.com/ks250206/shiki-lang/blob/main/specification/0349-host-provider-abi-v2.md) lists the sizes.
- A task that waits with `await` releases its thread. `Sql`, `Db`, `EventStore` and `Serial`, and `Io` on a `TcpStream`, keep it until they finish.
- `Task.timeout` ends cancelled I/O at once and frees its buffers. A socket closes with its last reference, and an unfinished `Db` transaction rolls back.
- `std.email`, `std.eventstore`, `std.mqtt`, `std.modbus`, `std.opcua`, `std.scpi` and `std.ai` work in the same way, as do `Http2`, `Http3`, `Rpc` and `WebRtc`.
- `Http.serve_once`, and the replacements for tests such as `Http.handle` and `Db.handle`, report `SHK-B001` with `--pipeline core`. Use `web.serve_async` for a server, and run tests that replace operations with the interpreter.

## Native and WASI tool requirements

Use the distributed Stage 2 CLI. Native builds emit a Cranelift object and link the bundled C99 runtime with the system C driver. `--target wasm` emits a Preview 1 module and `--target wasip2` emits a WASI 0.2 component. Run it with Wasmtime using GC, function references and exceptions.

~~~sh
shiki build hello.shiki --target wasm -o hello.wasm
wasmtime run -W gc=y,function-references=y,exceptions=y hello.wasm
~~~

For sustained WASI workloads, add `-C collector=copying` to `wasmtime run`. Compare with the default `drc` on your workload, especially when startup time matters.

For deep recursion, raise the engine stack and state it to the module: add `max-wasm-stack=268435456` to `-W` and pass `--env SHIKI_WASM_STACK=268435456`. See [Wasm engines and stacks](../../reference/targets/#wasm-engines-and-stacks).

Direct Wasm builds generate typed JSON, CSV, TOML and YAML codecs. To build a `wasi:http` handler, select `wasip2`.

For `wasm`, `wasip2` and `wasm-gc`, Stage 2 reads the current sources on every build. A matching graph entry skips code generation and compute library checking. Preview 2 still assembles the component. Set `SHIKI_CACHE_TRACE=1` to see hits and misses. Use `--no-cache` to reproduce the same bytes without reading or writing the cache. See [incremental builds](../../reference/cli/#incremental-builds).

## Where updates copy

Arrays, structs and Maps are values, so an update never changes another variable.
On the native Core pipeline, an update of a value that nothing else holds does not copy its
elements, even inside a struct with other fields, a tuple, an `Option`, another
array or a `Map`: `s = St { xs: s.xs.push(i), ..s }`, `grid[r][c] = v`,
`m[k] .= push(x)`, `g.nodes[u].edges .= push(e)`, `a = a.swap(i, j)`, `a = a.take(n)`. It copies when another
variable still holds the value, or when a `defer` or an effect handler can read the
value from before the update. `shiki build --explain` lists copies as `SHK-B005`
and removed type checks as [`SHK-B008`](../data/#checks-the-compiler-removes). A note
names the expression that still holds the value and the line that uses it again, also
for an array element such as `rs[0].items` ([ADR 0486](https://github.com/ks250206/shiki-lang/blob/main/specification/0486-native-fma-row-updates-and-scale-free-rank.md)).
JavaScript Core can still copy the array on each `push`. Update a `Cell` with
`c.update(fn(xs) { xs.push(x) })`: `c.set(c.get().push(x))` copies. See
[ADR 0348](https://github.com/ks250206/shiki-lang/blob/main/specification/0348-liveness-and-ownership.md).

On `wasm`, `wasip2` and `wasm-gc`, a loop such as `xs = xs.push(x)` can reuse
a buffer when the previous value is dead. With `array-growth` enabled, each
push then takes amortized O(1) time up to 2²⁴ elements. Keeping a snapshot
or view can force another copy. Repeated appends above that limit allocate
the exact length each time. See [Wasm collections and strings](../../reference/targets/#standard-library-on-wasm).

## Native ABI under development

The Cranelift JIT and object backends share a Native pass that assigns layouts and cleanup steps after Core IR verification. The caller keeps borrowed arguments alive. The callee takes responsibility for transferred arguments even on failure. Current build commands and execution paths are unchanged. Run `cargo test -p shiki-interpreter --test native_abi` from the repository root to check the sharing and early failure examples in [ADR 0272](https://github.com/ks250206/shiki-lang/blob/main/specification/0272-native-abi-and-ownership-conventions.md).

The shared generator in [ADR 0273](https://github.com/ks250206/shiki-lang/blob/main/specification/0273-shared-cranelift-clif-generator.md) originally translated functions over Int, Bool and Unit to Cranelift IR (CLIF). Run `cargo test -p shiki-interpreter --test native_clif` on the host to check JIT results and error locations alongside object symbols and relocations for the same programs. `shiki run --target jit` and `shiki test --target jit` compile with this generator in-process and run the result ([ADR 0274](https://github.com/ks250206/shiki-lang/blob/main/specification/0274-cranelift-jit-for-run-and-test.md), [CLI reference](../../reference/cli/#cranelift-jit)). `shiki build --target native --pipeline core` emits a host object with the same generator and links it against the cached C99 development runtime ([ADR 0275](https://github.com/ks250206/shiki-lang/blob/main/specification/0275-cranelift-object-emission-and-dev-linking.md), [Build a development executable with Cranelift](#build-a-development-executable-with-cranelift)). Playground wasm builds exclude Cranelift.

### Frame reuse for self tail recursion

Stage 2 first looks for finite self-tail recursion, such as a pure function that increments an integer toward a fixed bound. On Native, Core JS, Wasm-GC and direct WASI, it can turn this into an ordinary loop. Even 15,000 iterations then count as one activation in the backtrace. The tree-walking interpreter counts each call.

For remaining self calls, `shiki build --target native` can turn a function that calls itself last and returns the result unchanged into a loop that reuses one native frame, such as `fn sum(n: Int, acc: Int) -> Int { if n <= 0 { acc } else { sum(n - 1, acc + n) } }`. Calls are still counted logically. The depth limit (10,000), the `SHK-R005` location, trap backtraces, and cancellation and timeout checks match ordinary calls. Only physical stack use changes: it stays constant regardless of the iteration count.

The rewrite applies to functions without other calls, performed effects (such as `println`) or `defer`. Other recursion, mutual recursion and calls through closures keep ordinary calls. Set `SHIKI_OPT_DISABLE=tail-rec` to keep every call. [ADR 0281](https://github.com/ks250206/shiki-lang/blob/main/specification/0281-core-ir-inlining-and-tail-recursion.md) has the full rules.

## WasmGC (experimental)

```sh
echo 'fn main() effects { Console } { println(6 * 7) }' > scalar.shiki
shiki build scalar.shiki --target wasm-gc -o scalar.wasm
shiki run scalar.shiki --target wasm-gc --pipeline core
```

The program prints `42`. The compiler encodes verified Core directly. The WebAssembly engine validates the module when it loads it. Run executes through a portable, zero-Node-API ES module host (`shiki:host` plus capability-gated `shiki:json`, `shiki:regex`, and `shiki:crypto`) that works in Node.js 24.2+, modern browsers, Cloudflare Workers, Deno, and Bun. Neither command requires rustc or WASI. The module exports `main`, and `main() -> Result[T, E]` or `Option[T]` returning `Err`/`None` reports `SHK-R011` (exit code `1`) matching the interpreter.

Verified Core supports checked integers (including bitwise operations), `F64`, `Char`, booleans, Unit, loops, recursion, contracts, structs, tuples, enums (including Option and Result), guarded matches, arrays, UTF-8 strings, views, closures, `dyn` calls, cleanup handlers and Console. Updates preserve existing aliases and views. String ranges count Unicode scalars. On all three Wasm targets, `run` and `build` link a built-in prelude implementing `Map`, `Set`, `Deque`, `BinaryHeap`, iterators, ranges, units of measure, `Bytes.utf8`/`from_utf8`, string/number/collection methods, and the `Json`/`Regex`/`Crypto` host boundaries. Unmodified programs using `std.geometry`, `std.graph`, `std.units`, `std.fsm`, `std.markdown`, `std.schema`, `std.serde` (dynamic `Value`), `std.regex`, and `std.crypto` therefore run with the same output and diagnostics as the interpreter ([ADR 0288](https://github.com/ks250206/shiki-lang/blob/main/specification/0288-wasmgc-pure-standard-library.md), [ADR 0290](https://github.com/ks250206/shiki-lang/blob/main/specification/0290-wasmgc-browser-and-edge-host-interop.md)):

```sh
shiki run examples/units.shiki --target wasm-gc
```

A regular `wasm-gc` build writes the module alone. The CLI supplies `host.mjs` at run time. In an async function with `Async` and `Clock`, use `await Clock.monotonic_nanos()?` for elapsed time. An embedded host needs explicit permissions. See [WasmGC clocks and async programs](../../reference/targets/#wasmgc-clocks-and-async-programs).

Automatic differentiation (`grad`, `value_and_grad`, `hvp` and `second_derivative`) compiles directly to `wasm-gc`, `wasm` and `wasip2`. A differentiated function can use `F64` and `F32` or `F64` tensors. `solve`, `least_squares` and F16 or BF16 tensors in it stop the build with `SHK-B001`. Tensor operations outside of a derivative follow the support of the target ([ADR 0370](https://github.com/ks250206/shiki-lang/blob/main/specification/0370-wasm-automatic-differentiation.md)).

Only what `main` reaches must be supported. The direct Stage 2 emitter uses a portable UTF-8 bridge. For modules that import `wasm:js-string`, the host detects native support and supplies a JavaScript polyfill if necessary. `shiki:host.math`, `shiki:json`, `shiki:regex`, `shiki:crypto`, and `shiki:formats` are imported only when reached, and denying a required capability fails deterministically with `SHK-B002` before `main` runs. Note that `Regex` on `wasm-gc` delegates to host JS `RegExp` for fast-path patterns, which uses backtracking execution and does not share Rust `regex`'s linear-time worst-case complexity guarantee on untrusted patterns. Typed `Json`, `Csv`, `Toml`, and `Yaml` codecs are generated per type; only `Toml` and `Yaml` use `shiki:formats`, for their grammar ([ADR 0371](https://github.com/ks250206/shiki-lang/blob/main/specification/0371-wasm-static-codecs.md)). Unsupported features such as OS I/O are rejected before execution with `SHK-B001`. There is no legacy route. Choose distinct output names when building both WASI and WasmGC because both default to `.wasm`.

## Which compiler runs?

The distributed `shiki` embeds Stage 2 in one executable. Check `primaryPipeline` with `shiki doctor --format=json` or `shiki abi`. A plain Cargo build starts with Stage 0. For recovery use `shiki --frontend stage0 check app.shiki` or set `SHIKI_FRONTEND=stage0`. Developers can select a trusted external Stage 2 with `SHIKI_STAGE2_BIN`.

Stage 2 checks source before the Rust Host Bridge handles the default interpreter, policy, watch, strict proofs, bindings and extended runtime operations. These paths can repeat checking in Rust. Package editing, notebooks and environment commands run on the host. Standalone Stage 2 defaults to native execution.

### Updating the frozen bootstrap seed

1. Document a bootstrap blocker or an explicit seed promotion. Implement new language features in `compiler/*.shiki`.
2. Review the minimal Rust fix, run `python3 scripts/check_stage0_freeze.py --refresh` and review the SHA-256 changes in `specification/stage0-seed.json`.
3. Run `python3 -B scripts/test_stage0_freeze.py`, `python3 scripts/check_stage0_freeze.py` and `python3 scripts/selfhost_bootstrap.py --release`. Verify all stages, byte parity and candidate conformance. Commit the manifest with the reviewed code.

[ADR 0310](https://github.com/ks250206/shiki-lang/blob/main/specification/0310-stage2-primary-pipeline-and-frozen-stage0-seed.md)
