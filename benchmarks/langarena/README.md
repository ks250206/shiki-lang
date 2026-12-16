# LangArena in Shiki

A Shiki implementation of [LangArena](https://github.com/kostya/LangArena), a
suite of 50 benchmarks that every participating language implements with the
same algorithms and checks against the same checksums. `test.js` and `run.js`
are copied unchanged from upstream commit `d16f6f6` (2026-12-04) under the MIT
license in `LICENSE.LangArena`. The Shiki code follows the Go and Crystal
reference implementations.

## Running

Build the CLI with `cargo build --release` at the repository root, then run:

```sh
benchmarks/langarena/test                      # native build, small inputs (test.js)
TARGET=interpreter benchmarks/langarena/test   # the same with `shiki run`
benchmarks/langarena/test lzw                  # only names containing "lzw"
benchmarks/langarena/run                       # full inputs (run.js)
```

`SHIKI` selects another CLI. The output has the same lines as the upstream
runners: `Name: OK in 0.123s` per benchmark and
`Summary: <seconds>, <total>, <ok>, <failed>`. The exit code is 1 when a checksum
does not match. The runner reads the configuration through `policy.json`, which
allows reading this directory only.

`run.js` is sized for about a second per benchmark in compiled languages. In
Shiki today many benchmarks take minutes on it (see [Status](#status)).

## Layout

- `main.shiki` loads the configuration, then for each benchmark resets the
  generator, prepares the input, runs the warmup, resets the generator again,
  times the measured iterations and compares the checksum.
- `bench/helper.shiki` has the configuration record, the linear congruential
  generator (`next_int`, `next_float`), the djb2 checksums and the `Bench`
  trait. Go's `uint32` values are kept in `Int` and masked after each step.
- `bench/*.shiki` hold the benchmarks, one module per upstream source file.
  `run` returns the updated benchmark value, and checksums accumulated in `run`
  include the warmup iterations, as upstream.

## Differences from the reference

- Json::ParseDom parses into `std.serde.Value`, Shiki's untyped JSON value.
  Json::ParseMapping and Json::Generate use the typed `Json` codec.
- Matmul::T4, T8 and T16 split the rows into contiguous blocks and run them with
  `Task.all`. Native builds run tasks on one thread, so they measure the task
  overhead rather than parallel speed-up.
- Shiki has no mutable references, so pointers become array indices
  (Binarytrees::Arena, Maze, NeuralNet, CacheSimulation, GameOfLife) and
  methods return the updated value. `Map` iterates in key order; no checksum
  depends on the iteration order.
- Compress::BWTEncode sorts suffix ranks with `sort_by_key` on a tuple key
  instead of a comparison function. The order is the same and the comparison
  function is about 20 times slower in the interpreter.

## Status

All 50 benchmarks match the `test.js` checksums in the interpreter and in the
native build (2026-12-16, about 6 s and 16 s of measured time). With `run.js`,
the interpreter finished 20 benchmarks within 300 s each on a shared, loaded
4-core machine (seconds of measured time):

| Benchmark | s | Benchmark | s |
| --- | ---: | --- | ---: |
| Base64::Encode | 6.3 | Sort::Quick | 162.7 |
| Base64::Decode | 2.4 | Sort::Merge | 146.3 |
| Json::Generate | 3.2 | Sort::Self | 1.2 |
| Json::ParseMapping | 7.0 | Graph::AStar | 158.5 |
| Etc::Sieve | 236.0 | Calculator::Interpreter | 171.1 |
| Etc::CacheSimulation | 79.9 | CLBG::Mandelbrot | 211.5 |
| Etc::Words | 39.0 | Compress::BWTEncode | 172.0 |
| Etc::LogParser | 6.7 | Compress::BWTDecode | 30.5 |
| Template::Regex | 50.0 | Compress::LZWEncode | 41.8 |
| Distance::Jaro | 64.8 | Distance::NGram | 116.1 |

Json::ParseDom and CSV::Parse stopped at standard library input limits; since
ADR 0211 they finish in 18.0 s and 54.6 s (native: 33.5 s and 133.2 s).
The other 28 took longer than 300 s. Their full-size checksums were confirmed
by running single iterations at full size or by comparing medium-size inputs
with the Go implementation.

## Findings

The port ran into these limits of the current implementation. Times are
approximate.

Native code:

- The direct (optimized) native path is chosen for the whole program. A single
  construct outside its subset (async functions, `Option` values, enums, `Map`,
  methods, `Array.filled`, `>>`, `return` inside a loop, and more) moves the
  program to the full runtime, which is compiled with `-Copt-level=0`
  (ADR 0156) and runs up to 30 times slower than the interpreter. A loop of
  10 million integer additions takes 4.6 s there and 0.16 s in the interpreter.
- `Clock.monotonic_nanos` and file reads are available only to async
  functions, so any program that times itself or reads its input is on the full
  runtime.

Interpreter:

- A named function called in a loop is about 30 times slower than the same
  closure (1.00 s and 0.03 s for a million calls).
- Code inside a task is about 18 times slower: a 4-million-step loop takes
  0.07 s when awaited directly and 1.17 s through `Task.all`.
- `match` on integer or character literals is about 14 times slower than an
  `if`/`else` chain; comparing unit enum variants is 10 to 14 times slower than
  comparing `Int`.
- Updating an element of an array held in a struct field is about 15 times
  slower than updating a local array. `p.xs = f(p.xs)` copies the whole array
  on every call, and `--explain` does not report it.
- `<<` and `>>` are missing from the numeric fast paths, `return` inside a
  loop is about 6 times slower than `break`, `F64.to_int()` takes about 400 ns,
  and `sort_by` with a comparison function is about 20 times slower than
  `sort_by_key`. `String.substring` takes time proportional to its start.

Limits and gaps:

- Fixed by ADR 0211: `Array.filled` and `Array.from_fn` stopped at 1,048,576
  elements, `std.bytes.utf8` at 524,288 bytes, `std.serde.parse_json` at
  256 KiB (and took 0.48 s for 193 KB), and `Json`/`Csv` at 4 MiB and 262,144
  values. The limits are now 2^24 elements, 16 MiB per byte array, and 16 MiB
  with 1,048,576 values for JSON and CSV; `parse_json` reads in the host
  (0.03 s for the same 193 KB). The port uses `Array.filled` and one
  `bytes.utf8` call directly. There is still no streaming CSV reader for
  strings; `Csv.records` reads the 7.5 MB of `run.js` at once.
- Fixed by ADR 0212: `std.regex` rejected `{{(.*?)}}` and its error did not
  say why. A `{` that cannot start a counted repetition is now a literal, as in
  RE2, and errors name the parser's reason.
- Fixed by ADR 0213: a closure passed to `Task.all` could not destructure a
  tuple parameter (`fn((a, b)) { work(a, b) }`).
- `--explain` reports copies that do not happen (SHK-B005, for example
  `xs[0] = true` after `let mut xs = Array.filled(n, false)` "shares its value
  with 'n'").
