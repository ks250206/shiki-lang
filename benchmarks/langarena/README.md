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
native build (2026-12-16, about 5 s and 0.5 s of measured time; the native
build took 13 s before ADR 0230 and 0231 and 1.2 s before ADR 0233). With `run.js`,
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
ADR 0221 they finish in 18.0 s and 54.6 s (native: 33.5 s and 133.2 s).
The other 28 took longer than 300 s. Their full-size checksums were confirmed
by running single iterations at full size or by comparing medium-size inputs
with the Go implementation.

## Findings

The port ran into these limits of the current implementation. Times are
approximate.

Native code:

- The direct (optimized) native path is chosen for the whole program, and
  async functions keep a program on the full runtime. `Clock.monotonic_nanos`
  and file reads are available only to async functions, so any program that
  times itself or reads its input is on the full runtime.
- Fixed: the full runtime used to be compiled with `-Copt-level=0` and ran up
  to 30 times slower than the interpreter (a loop of 10 million integer
  additions took 1.9 s natively and 0.14 s interpreted). It now links an
  optimized runtime library also for programs with Cargo features such as
  file reads (ADR 0230), computes `Int`, `F64`, `Bool` and `Char` values and
  scalar array elements unboxed, and compiles the program's own part at
  `-Copt-level=1` (ADR 0231). The loop takes 0.07 s, `test.js` takes about
  1.2 s natively, and every benchmark that finishes in the interpreter is as
  fast or faster natively (with one `run.js` iteration, `Compress::BWTDecode`
  and the 1 ms `Base64::Encode` are equal and the rest are 1.3 to 90 times
  faster). Building `main.shiki` takes
  about 38 s the first time, 9 to 10 s after an edit and 0.1 s when nothing
  changed. `Array.filled`, `<<` and `>>` no longer leave the direct path.
- Fixed: with `run.js`, Etc::TextRaytracer and Etc::NeuralNet took longer
  than 300 s natively and Brainfuck::Recursion about 260 s for its one
  iteration. Struct literals and variants now share their field names and
  tags, fields are read at their slot, places of locals are read through
  borrows and scalar places written in place, and `mut` pattern bindings of
  scalars are unboxed (ADR 0233). With `run.js` they take 118 s, 55 s and
  95 s natively; with one iteration, Etc::NeuralNet is 7 times,
  Etc::TextRaytracer 4 times and Binarytrees, Etc::GameOfLife, Graph::DFS
  and Calculator::Ast 2 to 4 times faster than before.

Interpreter:

- Fixed by ADR 0236: comparing or matching unit enum variants was about 10
  times slower than comparing `Int`, and structs in hot loops (CLBG::Nbody's
  planets, the `Pair` queue of Graph::BFS and Graph::DFS) kept loops in the
  tree-walking evaluator at 0.3 to 1 µs per operation. The numeric fast path
  now also takes structs, enums, options, tuples, arrays of them and their
  methods. One `run.js` iteration takes 0.007 s instead of 0.039 s for
  CLBG::Nbody, 0.094 s instead of 0.48 s for Etc::NeuralNet, 2.3 s instead of
  11.9 s for Etc::TextRaytracer, 0.28 s instead of 2.4 s for
  Compress::HuffDecode and 0.42 s instead of 3.9 s for Graph::BFS (the
  Status table above predates this).
- Recursive calls (Brainfuck::Recursion, Binarytrees, Calculator::Ast) still
  run in the tree-walking evaluator, at about 2 µs per call.
- `sort_by` with a comparison function is about 20 times slower than
  `sort_by_key`, and `chars().map(..)` with a closure is slow: the library
  calls the closure through the evaluator for each element.

Limits and gaps:

- Fixed by ADR 0221: `Array.filled` and `Array.from_fn` stopped at 1,048,576
  elements, `std.bytes.utf8` at 524,288 bytes, `std.serde.parse_json` at
  256 KiB (and took 0.48 s for 193 KB), and `Json`/`Csv` at 4 MiB and 262,144
  values. The limits are now 2^24 elements, 16 MiB per byte array, and 16 MiB
  with 1,048,576 values for JSON and CSV; `parse_json` reads in the host
  (0.03 s for the same 193 KB). The port uses `Array.filled` and one
  `bytes.utf8` call directly. `Csv.records` reads the 7.5 MB of `run.js` at
  once, as Go's `ReadAll` does; ADR 0241 added `csv.open_text` and
  `csv.next_text`, which read a string one record at a time.
- Fixed by ADR 0222: `std.regex` rejected `{{(.*?)}}` and its error did not
  say why. A `{` that cannot start a counted repetition is now a literal, as in
  RE2, and errors name the parser's reason.
- Fixed by ADR 0223: a closure passed to `Task.all` could not destructure a
  tuple parameter (`fn((a, b)) { work(a, b) }`).
- Fixed by ADR 0232: `--explain` reported copies that do not happen (SHK-B005,
  for example `xs[0] = true` after `let mut xs = Array.filled(n, false)`
  "shares its value with 'n'") and line numbers of other files without the
  file. The notes for `main.shiki` dropped from 131 to 20.
- Fixed by ADR 0239: the two `push` notes in `matmul.shiki` were false
  positives (a pushed row may share storage with a row of `a`, but the array
  being pushed to does not), as were four scalar field updates of
  `BitInputStream` in `compress.shiki` and three `Cell.set` calls in
  `helper.shiki`. A note now needs the shared part to be one the update
  writes. The notes dropped from 31 to 22.
- Fixed by ADR 0240: `nn = connect(nn, r, nn.input_layer, nn.hidden_layer)`
  copied the network because `nn` was read before the later arguments. A call
  of a program function now reads plain variable arguments after the others,
  so `nn` moves into the call; the notes dropped to 19. `connect` runs only
  while the network is built, so `Etc::NeuralNet` takes the same time. One
  note in `sort.shiki` (line 65) remains a false positive: `let (a2, t2) =
  merge_sort_helper(a1, t1, ..)` assumes each element of the result may share
  every argument.
