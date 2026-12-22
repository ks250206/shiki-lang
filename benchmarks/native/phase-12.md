# Phase 12: Stage 2 Native Core on the external benchmarks

[日本語](phase-12.ja.md)

Final measurements of [Phase 12](https://github.com/ks250206/shiki-lang/issues/567) for issue #580, taken on 2026-12-22. All 12 programs build and run on Stage 2 Native Core, with `--pipeline auto` as well as with `--pipeline core`.

- Against the last commit before Phase 12, nine programs finish sooner and SciMark reaches 2.7 times the MFLOPS. K-Nucleotide takes 3% longer and PiDigits 2.3 times as long.
- The first target of every measured goal is met except K-Nucleotide. Most second targets are not, and neither are the goals relative to CPython and Go.
- On the full LangArena inputs (`run.js`), Core is faster on 25 of 50 tasks but slower in total: 2,374 s against 1,666 s. CSV and JSON account for most of the difference.

## Setup

| Item | Value |
|---|---|
| Machine | Apple M4 Max, 14 cores, 36 GB |
| OS | macOS 27.2.1 (26B131) |
| Shiki | `093331c3`, release build. Stage 2 SHA-256 `92d1eef7fdfc…` |
| Before | `ece3ba4` (2026-12-21), release build, default route |
| Toolchain | rustc 1.100.0, Apple clang 21.0.0 |
| References | Go 1.27.5, CPython 3.14.0 |
| Other tools | Z3 5.5.0, wrk 4.2.0 |
| Programs | [benchmarks-shiki `5c9e6c6`](https://github.com/ks250206/benchmarks-shiki/tree/5c9e6c6), [LangArena `d16f6f6`](https://github.com/kostya/LangArena/tree/d16f6f6), unmodified |

Every program ran once as a warmup and then five times. The order of the implementations was reversed on every other round. Tables show the median, with the minimum and maximum in parentheses. Compilation is excluded. Each timed output was compared with the expected one. `SHIKI_DATA_THREADS=2` was set throughout.

The columns are:

- **Core**: this revision, `--pipeline core`
- **Runner**: this revision, `--pipeline legacy`, which bundles the interpreter
- **Before**: `ece3ba4`. It fell back to the bundled interpreter for all 12 programs (`legacy_fallback`, `core_unsupported`)

The machine was in normal use with other sessions and endpoint security software running. The one-minute load average was 3.4 before the external programs and 5.2 after them.

## Reproduce

```sh
cargo build --release --locked -p shiki-cli
python3 scripts/selfhost_bootstrap.py --release --keep-stage2-standalone target/selfhost-bootstrap/standalone
export SHIKI_STAGE2_BIN=$PWD/target/selfhost-bootstrap/standalone/stage2 SHIKI_DATA_THREADS=2

# Routes and outputs, then failure messages, then timings
python3 scripts/bench_external.py --external EXTERNAL --check
python3 scripts/bench_external.py --external EXTERNAL --diagnostics
python3 scripts/bench_external.py --external EXTERNAL --langarena LANGARENA \
  --baseline-cli BEFORE/target/release/shiki --stage0 --warmup 1 --iterations 5 --json report.json

# One run.js task: task.js is a JSON array with only its entry, next to policy.json
target/release/shiki build benchmarks/langarena/main.shiki --target native --pipeline core -o langarena
(cd benchmarks/langarena && ../../langarena --policy policy.json -- task.js)

# Web, after `python3 seed.py` in EXTERNAL/techempower
python3 scripts/bench_web.py --external EXTERNAL --wrk wrk --rounds 5 --duration 2 --json web.json \
  --server "shiki=$PWD/target/release/shiki run server.shiki --policy policy.json" \
  --server "baseline=BEFORE/target/release/shiki run server.shiki --policy policy.json" \
  --server "go=PATH/TO/techserver" --server "python=python3 -B python/server.py"
```

## Wall time

Milliseconds for the whole process, including startup.

| Program | Core | Runner | Before | Go | CPython |
|---|---:|---:|---:|---:|---:|
| LangArena | 1,212 (1,200–1,225) | 1,438 (1,423–1,445) | 1,436 (1,418–1,450) | 91.2 (89.1–95.4) | 987 (955–992) |
| Wasm Micro | 154 (152–157) | 502 (500–505) | 505 (500–510) | 33.9 (32.8–35.8) | 979 (972–991) |
| SciMark | 13,564 (13,416–13,708) | 13,176 (13,088–13,485) | 13,192 (13,017–13,307) | 13,084 (11,345–15,105) | 14,846 (14,835–14,901) |
| Julia Micro | 218 (217–219) | 743 (741–755) | 718 (717–724) | 52.3 (51.6–54.8) | 1,932 (1,913–1,935) |
| ADBench | 28.4 (27.6–30.0) | 56.7 (55.8–60.1) | 55.5 (54.9–56.8) | 9.3 (8.2–10.9) | 82.4 (80.5–86.0) |
| PiDigits | 4,951 (4,911–5,097) | 2,139 (2,111–2,178) | 2,144 (2,118–2,200) | 892 (850–928) | 4,614 (4,538–4,671) |
| FASTA | 48.1 (47.7–49.0) | 66.1 (65.6–71.1) | 67.6 (65.3–69.6) | 12.2 (11.7–12.5) | 75.3 (71.2–76.8) |
| Reverse-Complement | 81.1 (80.5–82.4) | 85.9 (85.1–86.5) | 86.9 (86.4–87.9) | 11.4 (11.0–12.7) | 73.8 (72.6–76.9) |
| K-Nucleotide | 562 (554–581) | 547 (542–549) | 546 (542–568) | 28.4 (26.1–28.6) | 119 (116–122) |
| Regex-Redux | 31.9 (30.9–32.4) | 44.0 (42.2–44.4) | 44.8 (43.8–46.0) | 92.2 (90.3–95.8) | 85.7 (77.5–91.1) |
| DB Benchmark (1M) | 857 (856–875) | 2,418 (2,387–2,442) | 2,427 (2,404–2,501) | 204 (194–210) | 1,529 (1,481–1,538) |
| 1BRC (100k) | 131 (129–133) | 71.9 (70.7–77.2) | 670 (663–677) | 11.2 (11.0–12.5) | 46.0 (44.4–48.4) |

1BRC is an exception among the columns: Phase 12 also sped up the interpreter for it (#581), so the runner is faster than Core there.

SciMark runs for a fixed time, so compare its MFLOPS instead:

| | Core | Runner | Before | Go | CPython |
|---|---:|---:|---:|---:|---:|
| MFLOPS | 359.9 (357.2–365.7) | 133.2 (130.6–133.8) | 132.8 (131.2–134.4) | 3,753.2 (3,638.1–3,787.1) | 71.3 (70.5–71.7) |

Go may fuse `x*y+z` on arm64, which changes the last bits that SciMark and Julia Micro assert. The Go programs were therefore built with `-gcflags=all=-d=fmahash=n`. This can make Go slower than its default build.

## Routes and memory

`=` means that `auto` and `core` produced the same binary, which was timed once. The other three pairs were timed separately.

| Program | `auto` route | `core` route | `auto` wall ms | Peak RSS MiB: Core / Before / Go / CPython |
|---|---|---|---:|---:|
| LangArena | stage2 `core` | stage2 `core` | 1,211 (1,199–1,260) | 14 / 38 / 16 / 44 |
| Wasm Micro | stage2 `core` | stage2 `core` | = | 6 / 27 / 6 / 31 |
| SciMark | stage2 `core` | stage2 `core` | = | 3 / 21 / 11 / 19 |
| Julia Micro | stage2 `core` | stage2 `core` | = | 4 / 14 / 11 / 21 |
| ADBench | stage2 `core` | stage2 `core` | = | 4 / 14 / 13 / 23 |
| PiDigits | stage2 `core` | stage2 `core` | 4,993 (4,888–5,073) | 9 / 18 / 12 / 21 |
| FASTA | stage2 `core` | stage2 `core` | = | 4 / 18 / 5 / 19 |
| Reverse-Complement | stage2 `core` | stage2 `core` | = | 10 / 24 / 9 / 22 |
| K-Nucleotide | stage2 `core` | stage2 `core` | = | 45 / 56 / 18 / 44 |
| Regex-Redux | stage2 `core` | stage2 `core` | 32.1 (31.9–35.9) | 6 / 18 / 10 / 21 |
| DB Benchmark (1M) | stage2 `core` | stage2 `core` | = | 568 / 411 / 305 / 423 |
| 1BRC (100k) | stage2 `core` | stage2 `core` | = | 4 / 18 / 6 / 17 |

## LangArena

The runner's own timing excludes startup and input preparation. Seconds for all 50 tasks with `test.js`:

| | Core | Runner | Before | Go | CPython |
|---|---:|---:|---:|---:|---:|
| Total | 0.744 (0.738–0.756) | 0.605 (0.600–0.609) | 0.609 (0.600–0.616) | 0.033 (0.032–0.035) | 0.460 (0.454–0.465) |

By this measure Core is 22% slower than before. Its process is still faster because it does not start the 60 MB bundled interpreter.

The `test.js` columns below are milliseconds from the same five runs. The runner prints whole milliseconds, so 0 means less than about half a millisecond. The `run.js` columns are seconds from **one** run per task, in separate processes, three at a time, so treat small differences there as noise. CPython was not measured with `run.js`. Every checksum matched. The ratio is Core divided by Before.

| Task | `test.js` Core | Before | Go | CPython | `run.js` Core | Before | Go | Ratio |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Binarytrees::Obj | 0 (0–0) | 0 | 0 | 0 | 11.46 | 28.02 | 0.65 | 0.41 |
| Binarytrees::Arena | 0 (0–0) | 0 | 0 | 0 | 18.69 | 34.82 | 0.21 | 0.54 |
| Brainfuck::Array | 1 (1–1) | 0 | 0 | 0 | 14.83 | 30.32 | 1.21 | 0.49 |
| Brainfuck::Recursion | 1 (1–1) | 0 | 0 | 0 | 76.90 | 130.49 | 1.07 | 0.59 |
| Matmul::Single | 1 (1–1) | 2 | 0 | 4 | 5.42 | 58.85 | 4.99 | 0.09 |
| Matmul::T4 | 1 (1–1) | 1 | 0 | 5 | 5.37 | 16.13 | 1.44 | 0.33 |
| Matmul::T8 | 1 (1–1) | 1 | 0 | 5 | 6.37 | 9.90 | 0.99 | 0.64 |
| Matmul::T16 | 1 (1–1) | 1 | 0 | 6 | 6.97 | 8.41 | 0.92 | 0.83 |
| Base64::Encode | 24 (24–25) | 8 | 0 | 1 | 15.44 | 1.64 | 1.04 | 9.40 |
| Base64::Decode | 18 (17–18) | 9 | 0 | 1 | 0.73 | 0.52 | 0.71 | 1.41 |
| Json::Generate | 0 (0–0) | 0 | 0 | 0 | 22.99 | 0.63 | 0.93 | 36.49 |
| Json::ParseDom | 2 (2–3) | 0 | 0 | 0 | 80.13 | 6.68 | 0.65 | 12.00 |
| Json::ParseMapping | 3 (3–3) | 0 | 0 | 0 | 202.41 | 1.48 | 0.96 | 136.85 |
| CSV::Parse | 2 (2–2) | 0 | 0 | 0 | 364.04 | 15.09 | 1.59 | 24.12 |
| Etc::Sieve | 0 (0–0) | 0 | 0 | 0 | 28.57 | 21.55 | 1.06 | 1.33 |
| Etc::TextRaytracer | 36 (36–39) | 62 | 0 | 46 | 77.94 | 137.46 | 0.73 | 0.57 |
| Etc::NeuralNet | 218 (217–230) | 116 | 1 | 43 | 190.59 | 102.42 | 0.94 | 1.86 |
| Etc::CacheSimulation | 19 (19–19) | 11 | 0 | 1 | 98.64 | 29.97 | 0.81 | 3.29 |
| Etc::GameOfLife | 0 (0–0) | 0 | 0 | 0 | 44.23 | 36.24 | 0.52 | 1.22 |
| Etc::Words | 2 (2–2) | 1 | 0 | 0 | 28.59 | 7.97 | 0.76 | 3.59 |
| Etc::LogParser | 2 (2–2) | 0 | 0 | 0 | 1.95 | 1.10 | 1.06 | 1.77 |
| Template::Regex | 0 (0–0) | 0 | 0 | 0 | 28.93 | 8.96 | 6.83 | 3.23 |
| Template::Parse | 2 (2–2) | 1 | 0 | 0 | 179.34 | 82.52 | 0.58 | 2.17 |
| Sort::Quick | 52 (50–52) | 82 | 9 | 105 | 5.42 | 8.70 | 1.03 | 0.62 |
| Sort::Merge | 181 (180–184) | 205 | 11 | 180 | 20.61 | 22.47 | 1.22 | 0.92 |
| Sort::Self | 132 (131–132) | 2 | 9 | 17 | 15.29 | 0.19 | 1.07 | 81.33 |
| Graph::BFS | 0 (0–0) | 0 | 0 | 0 | 19.32 | 8.93 | 0.67 | 2.16 |
| Graph::DFS | 0 (0–0) | 0 | 0 | 0 | 32.75 | 61.02 | 0.73 | 0.54 |
| Graph::AStar | 0 (0–0) | 0 | 0 | 0 | 36.41 | 41.84 | 2.14 | 0.87 |
| Hash::SHA256 | 0 (0–0) | 0 | 0 | 1 | 25.30 | 31.10 | 0.86 | 0.81 |
| Hash::CRC32 | 0 (0–0) | 0 | 0 | 2 | 4.08 | 13.26 | 2.49 | 0.31 |
| Calculator::Ast | 1 (1–1) | 2 | 0 | 0 | 59.76 | 114.19 | 0.24 | 0.52 |
| Calculator::Interpreter | 4 (4–4) | 12 | 0 | 4 | 11.68 | 32.78 | 0.39 | 0.36 |
| Maze::Generator | 10 (10–10) | 29 | 0 | 8 | 19.31 | 88.53 | 0.51 | 0.22 |
| Maze::BFS | 3 (3–3) | 18 | 0 | 3 | 9.37 | 38.72 | 0.54 | 0.24 |
| Maze::AStar | 8 (8–9) | 26 | 0 | 5 | 22.90 | 49.91 | 1.14 | 0.46 |
| CLBG::Fannkuchredux | 0 (0–0) | 0 | 0 | 0 | 14.42 | 13.41 | 0.72 | 1.08 |
| CLBG::Mandelbrot | 1 (1–1) | 2 | 0 | 4 | 5.52 | 9.49 | 0.60 | 0.58 |
| CLBG::Nbody | 13 (13–14) | 9 | 0 | 5 | 138.12 | 92.12 | 1.39 | 1.50 |
| CLBG::Spectralnorm | 1 (1–1) | 2 | 0 | 6 | 6.70 | 16.25 | 0.73 | 0.41 |
| Compress::BWTEncode | 1 (1–1) | 0 | 0 | 0 | 169.65 | 23.26 | 0.97 | 7.29 |
| Compress::BWTDecode | 0 (0–0) | 0 | 0 | 0 | 12.47 | 6.92 | 0.80 | 1.80 |
| Compress::HuffEncode | 0 (0–0) | 0 | 0 | 0 | 16.48 | 13.43 | 0.78 | 1.23 |
| Compress::HuffDecode | 0 (0–0) | 0 | 0 | 0 | 83.16 | 70.27 | 0.68 | 1.18 |
| Compress::ArithEncode | 0 (0–0) | 0 | 0 | 0 | 31.84 | 17.83 | 0.73 | 1.79 |
| Compress::ArithDecode | 0 (0–0) | 0 | 0 | 0 | 32.90 | 74.03 | 0.61 | 0.44 |
| Compress::LZWEncode | 1 (1–1) | 0 | 0 | 0 | 5.14 | 8.34 | 0.66 | 0.62 |
| Compress::LZWDecode | 0 (0–0) | 0 | 0 | 0 | 40.51 | 12.95 | 0.63 | 3.13 |
| Distance::Jaro | 0 (0–0) | 0 | 0 | 0 | 14.54 | 10.16 | 0.64 | 1.43 |
| Distance::NGram | 1 (1–1) | 1 | 0 | 0 | 10.24 | 14.51 | 0.44 | 0.71 |

With `run.js`, the geometric mean of Core divided by Before is 1.35, and of Core divided by Go 25.7. Four tasks stay within three times Go: Matmul::Single, Base64::Decode, Etc::LogParser and Hash::CRC32.

## Web

Native output cannot serve HTTP yet: `Http.listen` requires the interpreter, so Shiki was measured with `shiki run`. These numbers say nothing about Native Core. Five rounds of 2 s after a 1 s warmup, with 4 threads and 32 connections, on the same machine as the load generator.

| Endpoint | Server | req/s | p50 ms | p99 ms |
|---|---|---:|---:|---:|
| /plaintext | Shiki | 94,682 (93,919–95,515) | 0.338 | 0.460 |
| /plaintext | Shiki ece3ba4 | 61,684 (58,782–63,096) | 0.508 | 0.661 |
| /plaintext | Go | 137,742 (136,569–138,030) | 0.163 | 0.555 |
| /plaintext | CPython | 36,882 (34,484–41,622) | 0.825 | 3.220 |
| /json | Shiki | 92,552 (90,290–99,574) | 0.347 | 0.473 |
| /json | Shiki ece3ba4 | 59,449 (59,058–60,813) | 0.529 | 0.671 |
| /json | Go | 136,404 (135,874–138,535) | 0.163 | 0.544 |
| /json | CPython | 34,623 (34,419–34,921) | 0.880 | 3.350 |
| /db | Shiki | 3,503 (3,233–3,762) | 8.960 | 11.620 |
| /db | Shiki ece3ba4 | 3,563 (3,157–3,683) | 8.760 | 10.700 |
| /db | Go | 111,072 (110,495–111,525) | 0.220 | 0.811 |
| /db | CPython | 13,785 (13,642–13,860) | 2.190 | 5.710 |
| /fortunes | Shiki | 3,429 (2,997–3,508) | 9.090 | 13.540 |
| /fortunes | Shiki ece3ba4 | 2,290 (1,306–2,418) | 11.450 | 34.900 |
| /fortunes | Go | 34,313 (33,800–35,071) | 0.900 | 2.130 |
| /fortunes | CPython | 3,275 (3,112–3,360) | 9.550 | 16.600 |

## Correctness

- LangArena: 50 of 50 checksums, with both `test.js` and `run.js`
- External programs: 11 of 11 outputs, on `auto` and `core`
- Failure messages: each of the 17 assertions was negated in turn. The native binary failed exactly like the interpreter
- PiDigits: 10,000 digits equal an independent Machin formula
- FASTA and Reverse-Complement: full output equals the Python references
- 1BRC: all 164 stations equal exact rational arithmetic, for 100,000 and 1,000,000 rows
- DB Benchmark: the full result for 1,000,000 rows (25,723,753 bytes) is identical in the interpreter and natively with one and four threads
- Web: all four endpoints pass the checks of the benchmark repository
- VerifyThis: all six programs pass `shiki test` and `shiki prove`. The proofs trust Z3

## Targets

| Program | Core | First target | Second target |
|---|---:|---|---|
| LangArena `test.js`, total | 0.744 s | 0.8 s, met | 0.2 s, not met |
| Wasm Micro | 0.154 s | 0.3 s, met | 0.1 s, not met |
| SciMark | 360 MFLOPS | 300, met | 1,000, not met |
| Julia Micro | 0.218 s | 0.5 s, met | 0.2 s, not met |
| 1BRC, 100,000 rows | 0.131 s | 0.5 s, met | 0.05 s, not met |
| K-Nucleotide | 0.562 s | 0.3 s, not met | 0.1 s, not met |
| DB Benchmark, 1,000,000 rows | 0.857 s | 2.5 s, met | 1 s, met |

Two relative goals are not met. The LangArena total stays above CPython (0.460 s), and most compute tasks take more than three times as long as Go.

## Where Core is still slower

Before Phase 12 these programs ran in the interpreter, whose built-in functions are written in Rust. On Core the same functions are compiled Shiki code, with a cost per operation.

- **JSON, CSV and text**: Json::ParseMapping (137 times), Json::Generate (36), CSV::Parse (24) and Json::ParseDom (12) are the largest regressions with `run.js`.
- **Sort::Self, Base64::Encode and Compress::BWTEncode**: sorting and encoding used Rust built-ins.
- **PiDigits**: each big integer operation copies its operands to and from the provider.
- **Nested arrays**: `a[i].xs[j] = v` and `a[i][j] = v` copy the inner array on every write.

Phase 14 (#597) covers slot allocation, runtime calls, array loops and reference counting. #644 plans static JSON and CSV codecs shared with Wasm.

The interpreter's regex limits now also apply natively: 1,048,576 matches instead of 65,536, with at most 256 MiB of match positions (ADR 0313).

## Not measured

- Native Web throughput, which needs native `Http.listen` (#590)
- `run.js` with CPython, and repeated `run.js` runs
- Linux, Windows and x86-64
