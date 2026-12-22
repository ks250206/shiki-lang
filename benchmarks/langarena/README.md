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
Shiki many benchmarks take tens of seconds on it (see [Status](#status)).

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
  `Task.all`. Native Core builds run them on up to that many worker threads,
  bounded by the CPU count (ADR 0352). With `SHIKI_NATIVE_COUNTS=1` the
  executable reports the peak as `async_workers`.
- Shiki has no mutable references, so pointers become array indices
  (Binarytrees::Arena, Maze, NeuralNet, CacheSimulation, GameOfLife) and
  methods return the updated value. `Map` iterates in key order; no checksum
  depends on the iteration order.
- Compress::BWTEncode sorts suffix ranks with `sort_by_key` on a tuple key
  instead of a comparison function. The order is the same and the comparison
  function is about 20 times slower in the interpreter.

## Status

The current results are in [Phase 12](../native/phase-12.md): since then native
builds use Stage 2 Native Core instead of the full runtime. The numbers and
findings below describe the implementation of 2026-12-17.

All 50 benchmarks match the `test.js` checksums in the interpreter and in the
native build (2026-12-17: about 2.3 s and 0.5 s of measured time, against 5 s
and 13 s before the fixes listed under [Findings](#findings)).

With `run.js`, each benchmark ran on its own with a 300 s limit on a 4-core
machine. The native build finished all 50 with matching checksums (1,768 s of
measured time in total, at most 148 s). For the interpreter, the table
estimates the measured time as one iteration times the iteration count: 47
benchmarks stay within 300 s. Brainfuck::Recursion takes more than 300 s for
its single iteration, Compress::LZWDecode about 475 s and Etc::TextRaytracer
about 300 s. Before these fixes the interpreter finished 20 benchmarks within
the limit. Seconds of measured time:

| Benchmark | Interpreter | Native |
| --- | ---: | ---: |
| Binarytrees::Obj | 262.3 | 55.1 |
| Binarytrees::Arena | 299.3 | 37.4 |
| Brainfuck::Array | 45.4 | 23.5 |
| Brainfuck::Recursion | > 300 | 105.3 |
| Matmul::Single | 120.8 | 47.5 |
| Matmul::T4 | 30.3 | 48.5 |
| Matmul::T8 | 30.0 | 47.8 |
| Matmul::T16 | 30.4 | 48.3 |
| Base64::Encode | 5.0 | 3.4 |
| Base64::Decode | 8.0 | 2.2 |
| Json::Generate | 1.7 | 1.1 |
| Json::ParseDom | 18.9 | 11.4 |
| Json::ParseMapping | 4.1 | 4.1 |
| CSV::Parse | 54.0 | 31.9 |
| Etc::Sieve | 67.8 | 76.1 |
| Etc::TextRaytracer | 301.6 | 142.5 |
| Etc::NeuralNet | 202.3 | 62.1 |
| Etc::CacheSimulation | 50.0 | 20.2 |
| Etc::GameOfLife | 148.0 | 53.5 |
| Etc::Words | 28.4 | 19.0 |
| Etc::LogParser | 3.6 | 2.2 |
| Template::Regex | 39.1 | 37.9 |
| Template::Parse | 178.8 | 23.7 |
| Sort::Quick | 52.8 | 9.1 |
| Sort::Merge | 114.5 | 22.3 |
| Sort::Self | 0.4 | 0.4 |
| Graph::BFS | 25.0 | 14.1 |
| Graph::DFS | 127.3 | 38.7 |
| Graph::AStar | 99.0 | 44.1 |
| Hash::SHA256 | 68.4 | 100.1 |
| Hash::CRC32 | 25.8 | 2.9 |
| Calculator::Ast | 250.9 | 32.6 |
| Calculator::Interpreter | 120.2 | 18.9 |
| Maze::Generator | 172.0 | 37.8 |
| Maze::BFS | 83.9 | 17.4 |
| Maze::AStar | 108.4 | 26.0 |
| CLBG::Fannkuchredux | 22.4 | 18.1 |
| CLBG::Mandelbrot | 15.8 | 2.9 |
| CLBG::Nbody | 180.0 | 91.2 |
| CLBG::Spectralnorm | 26.1 | 25.5 |
| Compress::BWTEncode | 55.5 | 31.0 |
| Compress::BWTDecode | 16.2 | 14.3 |
| Compress::HuffEncode | 29.0 | 9.9 |
| Compress::HuffDecode | 130.2 | 101.4 |
| Compress::ArithEncode | 80.5 | 11.2 |
| Compress::ArithDecode | 132.7 | 19.9 |
| Compress::LZWEncode | 17.3 | 6.1 |
| Compress::LZWDecode | 475.2 | 148.2 |
| Distance::Jaro | 17.9 | 8.6 |
| Distance::NGram | 49.5 | 10.6 |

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
  `-Copt-level=1` (ADR 0231). The loop takes 0.07 s and `test.js` takes about
  0.5 s natively, where no benchmark is slower than in the interpreter. With
  `run.js`, a few are slower natively since ADR 0236 sped up the interpreter:
  Hash::SHA256 (0.086 s against 0.057 s per iteration, mostly entering and
  leaving a small function), Etc::Sieve and Json::ParseMapping (within 25%),
  and Matmul::T4, T8 and T16, whose tasks ran on one thread natively
  (ADR 0181, before ADR 0352) and in parallel in the interpreter. Building `main.shiki` takes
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
  Compress::HuffDecode and 0.42 s instead of 3.9 s for Graph::BFS.
- Recursive calls (Brainfuck::Recursion, Binarytrees, Calculator::Ast) still
  run in the tree-walking evaluator, at about 2 µs per call, as does the
  string-heavy Compress::LZWDecode.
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
