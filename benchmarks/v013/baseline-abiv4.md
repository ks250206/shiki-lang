# Native ABI v4 baseline · #801

**External 11** 4.12× Go · **LangArena** 14.23× Go (47/50 completed, 3 timeouts).

Stage 2 Native Core, release `fa6a13df6251954636cb64ee6a043391a466f421`. Linux 7.0.0-56-generic (x86_64) glibc 2.43, AMD Ryzen 9 9955HX 16-Core Processor. go version go1.27.5 linux/amd64, rustc 1.101.0 (4fe83d837 2026-12-22), cc (Ubuntu 15.2.0-16ubuntu1) 15.2.0.

See [ADR 0441](../../specification/0441-native-abiv4-baseline-and-perf-attribution.md) for CPU assignment, limitations and reproduction. [JSON samples and counters](baseline-abiv4.json).

## External programs

Reference `5c9e6c6da4d3`. Median of three runs after one warmup. Ratios above 1 favor Go. SciMark uses Go/Shiki MFLOPS. The million-row extension is excluded from the geometric mean.

| Program | Shiki ms | Go ms | Ratio | Allocs | RC ops | CoW bytes | Estimated unexplained |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| wasm/wasm_micro | 130.968 | 34.890 | 3.75× | 18 | 30 | 66 | 99.956% |
| scimark/scimark | 14079.521 | 13352.902 | 4.74× | 9,061,973 | 58,476,523 | 7,201,991,722 | 86.090% |
| scimark/julia_micro | 221.574 | 50.085 | 4.42× | 159,309 | 903,869 | 165 | 91.641% |
| adbench/adbench | 15.684 | 4.704 | 3.33× | 34,782 | 58,706 | 62,917 | 74.429% |
| clbg/pidigits | 1454.504 | 1355.237 | 1.07× | 2,183,969 | 18,027,537 | 18 | 49.581% |
| clbg/fasta | 44.534 | 5.424 | 8.21× | 33,455 | 3,411,945 | 8 | 29.422% |
| clbg/reverse_complement | 66.431 | 6.940 | 9.57× | 83,513 | 3,729,213 | 21 | 40.335% |
| clbg/k_nucleotide | 270.811 | 24.942 | 10.86× | 275,955 | 11,290,603 | 51 | 62.613% |
| clbg/regex_redux | 28.748 | 93.768 | 0.31× | 17,333 | 1,709,307 | 231 | 43.476% |
| db-benchmark/db_benchmark | 1071.075 | 269.698 | 3.97× | 6,000,583 | 12,023,919 | 6,000,688 | 44.828% |
| 1brc/onebrc (100k) | 76.240 | 3.828 | 19.91× | 391,676 | 2,614,506 | 1,383 | 39.397% |
| 1brc/onebrc (1M) | 737.266 | 25.984 | 28.37× | 3,937,976 | 26,072,844 | 1,386 | 37.281% |

### SciMark 2.0

| Kernel | Shiki MFLOPS | Go MFLOPS | Go/Shiki |
| --- | ---: | ---: | ---: |
| FFT | 427.69 | 2636.86 | 6.17× |
| SOR | 980.60 | 1637.61 | 1.67× |
| MonteCarlo | 731.39 | 1757.95 | 2.40× |
| SparseMatMult | 560.10 | 3833.39 | 6.84× |
| LU | 122.49 | 3499.10 | 28.57× |
| Composite | 563.72 | 2672.98 | 4.74× |

## LangArena `run.js`

Reference `d16f6f6902c7`. One checksum-verified internal time per completed task after built-in warmup. Timeout applies to the entire process. Only completed pairs enter the internal-time geometric mean.

Across all 50 tasks, the **process wall time** geometric mean has a lower bound of approximately 17.45× Go. This uses 300 s for each timeout and includes warmup and startup for both languages.

Matmul::Single, T4, T8 and T16 ran sequentially on CPUs 0–15 (approximately 02:42:41–02:43:07 JST, reconstructed from file timestamps and elapsed times). CSV::Parse counter collection occupied CPU 12 throughout. Compress::HuffDecode occupied CPU 13 until about 02:42:53, partway through Single. This left 1–2 of 16 CPUs busy, especially relevant to Matmul::T16.

The ABI v3 column uses a pre-existing compiler binary whose build commit was unrecorded.

| Task | ABI v3 s (subset) | ABI v4 s | Go s | v4 / Go | v4 peak MiB |
| --- | ---: | ---: | ---: | ---: | ---: |
| Binarytrees::Obj | — | 23.963 | 1.051 | 22.80× | 452.9 |
| Binarytrees::Arena | 34.935 | 12.976 | 0.362 | 35.85× | 53.2 |
| Brainfuck::Array | — | 7.442 | 0.947 | 7.86× | 5.8 |
| Brainfuck::Recursion | — | 64.472 | 1.191 | 54.13× | 5.8 |
| Matmul::Single | — | 10.637 | 2.944 | 3.61× | 34.5 |
| Matmul::T4 | — | 2.947 | 0.777 | 3.79× | 54.2 |
| Matmul::T8 | — | 1.795 | 0.424 | 4.23× | 55.2 |
| Matmul::T16 | — | 1.388 | 0.284 | 4.89× | 81.2 |
| Base64::Encode | — | 12.960 | 1.447 | 8.96× | 7.9 |
| Base64::Decode | — | 1.092 | 1.064 | 1.03× | 8.1 |
| Json::Generate | — | 15.613 | 1.196 | 13.05× | 57.6 |
| Json::ParseDom | — | 42.739 | 0.817 | 52.31× | 84.6 |
| Json::ParseMapping | — | 16.970 | 1.010 | 16.80× | 60.3 |
| CSV::Parse | — | 183.404 | 1.804 | 101.67× | 119.6 |
| Etc::Sieve | — | 35.365 | 1.001 | 35.33× | 28.6 |
| Etc::TextRaytracer | 115.889 | 90.253 | 0.998 | 90.43× | 5.7 |
| Etc::NeuralNet | TIMEOUT (300 s) | TIMEOUT (300 s) | 1.125 | — | — |
| Etc::CacheSimulation | TIMEOUT (300 s) | TIMEOUT (300 s) | 0.930 | — | — |
| Etc::GameOfLife | — | 44.938 | 0.623 | 72.13× | 83.1 |
| Etc::Words | — | 31.758 | 0.852 | 37.27× | 35.0 |
| Etc::LogParser | — | 2.759 | 0.377 | 7.32× | 34.0 |
| Template::Regex | — | 48.345 | 6.541 | 7.39× | 112.0 |
| Template::Parse | — | 49.882 | 0.549 | 90.86× | 387.7 |
| Sort::Quick | — | 3.227 | 1.191 | 2.71× | 11.6 |
| Sort::Merge | — | 15.618 | 1.373 | 11.38× | 14.7 |
| Sort::Self | — | 0.147 | 1.163 | 0.13× | 23.8 |
| Graph::BFS | — | 7.871 | 1.974 | 3.99× | 210.8 |
| Graph::DFS | — | 35.659 | 1.413 | 25.24× | 203.7 |
| Graph::AStar | — | 106.914 | 2.051 | 52.13× | 210.9 |
| Hash::SHA256 | — | 24.371 | 0.920 | 26.49× | 13.9 |
| Hash::CRC32 | — | 3.598 | 2.596 | 1.39× | 14.5 |
| Calculator::Ast | — | 55.210 | 0.326 | 169.36× | 81.9 |
| Calculator::Interpreter | — | 13.926 | 0.480 | 29.01× | 168.6 |
| Maze::Generator | TIMEOUT (300 s) | TIMEOUT (300 s) | 1.093 | — | — |
| Maze::BFS | — | 11.066 | 1.613 | 6.86× | 461.4 |
| Maze::AStar | — | 39.888 | 3.950 | 10.10× | 522.0 |
| CLBG::Fannkuchredux | — | 3.884 | 1.107 | 3.51× | 5.7 |
| CLBG::Mandelbrot | — | 1.404 | 0.703 | 2.00× | 23.8 |
| CLBG::Nbody | 137.861 | 43.816 | 1.024 | 42.79× | 5.6 |
| CLBG::Spectralnorm | — | 3.340 | 0.648 | 5.15× | 5.8 |
| Compress::BWTEncode | — | 79.943 | 1.245 | 64.21× | 41.1 |
| Compress::BWTDecode | — | 8.129 | 0.345 | 23.56× | 342.1 |
| Compress::HuffEncode | — | 18.195 | 0.538 | 33.82× | 17.2 |
| Compress::HuffDecode | — | 152.142 | 0.580 | 262.31× | 30.2 |
| Compress::ArithEncode | — | 15.268 | 0.858 | 17.79× | 6.2 |
| Compress::ArithDecode | — | 34.352 | 0.721 | 47.64× | 8.0 |
| Compress::LZWEncode | — | 3.559 | 0.726 | 4.90× | 7.7 |
| Compress::LZWDecode | — | 22.793 | 0.809 | 28.17× | 30.5 |
| Distance::Jaro | — | 3.876 | 0.862 | 4.50× | 6.1 |
| Distance::NGram | — | 5.746 | 0.451 | 12.74× | 6.3 |

### Comparison with [v0.12 baseline A](../v012/baseline-a.md)

Across the 47 tasks completed in both runs, the internal-time geometric mean changed from 14.87× to 14.23× Go. The all-50 process wall-time lower bound changed from 17.52× to 17.45× Go.

- `Etc::NeuralNet` completed in 290.402 s on the Ryzen 7 8745H in v0.12 but hit the 300 s process limit under both ABI v3 and ABI v4 on this host.
- `Etc::CacheSimulation` completed in 268.063 s on the Ryzen 7 8745H in v0.12 but hit the 300 s process limit under both ABI v3 and ABI v4 on this host.

Baseline A ran unpinned. This run used six workers pinned to CPU pairs on a different host. The comparison cannot isolate the effect of the ABI.

### Timed-out cases on smaller inputs

Diagnostic `test.js` medians of three internal times. Excluded from all ratios above.

The ABI v3/v4 diagnostic runs shared CPUs 0–5 with active LangArena `run.js` tasks. Treat small-input differences as provisional.

| Task | ABI v3 s | ABI v4 s |
| --- | ---: | ---: |
| Maze::Generator | 0.443 | 0.437 |
| Etc::CacheSimulation | 0.036 | 0.041 |
| Etc::NeuralNet | 0.320 | 0.401 |

## Top 15 · runtime counter estimates

Timeouts first, then descending slowdown. Shares use matching uninstrumented process wall time. The unexplained share includes computation and any uncounted cost. A capped row exceeded the wall budget before scaling. Smaller inputs are labeled.

| # | Task | Input | Allocs | RC ops | CoW bytes | Heap | RC | Copy | Frame | Opcode/sync | Unexplained | Capped |
| ---: | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| 1 | Etc::NeuralNet | test.js | 132,270 | 12,326,714 | 1,190 | 0.96% | 13.37% | 0.62% | 3.69% | 8.55% | 72.81% | no |
| 2 | Etc::CacheSimulation | test.js | 21,649 | 6,915,555 | 107,351,956 | 3.59% | 79.25% | 13.70% | 1.47% | 1.99% | 0.00% | yes |
| 3 | Maze::Generator | test.js | 102,090 | 833,420 | 1,910,273,599 | 11.44% | 1.17% | 27.96% | 0.63% | 0.60% | 58.20% | no |
| 4 | Compress::HuffDecode | run.js | 14,796 | 6,189,548,400 | 36 | 0.05% | 20.11% | 0.00% | 0.00% | 3.54% | 76.31% | no |
| 5 | Calculator::Ast | run.js | 290,852,492 | 1,856,532,702 | 100,898 | 18.50% | 16.84% | 0.16% | 11.92% | 6.55% | 46.03% | no |
| 6 | CSV::Parse | run.js | 270,201,803 | 9,073,449,755 | 900,026 | 4.95% | 24.40% | 0.03% | 23.55% | 11.80% | 35.27% | no |
| 7 | Template::Parse | run.js | 408,423,442 | 626,025,326 | 4,050,031 | 28.80% | 6.27% | 0.09% | 20.63% | 11.46% | 32.74% | no |
| 8 | Etc::TextRaytracer | run.js | 790,932,155 | 3,917,792,293 | 34 | 29.19% | 21.65% | 0.67% | 24.26% | 12.81% | 11.42% | no |
| 9 | Etc::GameOfLife | run.js | 1,000,640 | 2,403,154,174 | 31 | 0.08% | 26.93% | 1.40% | 0.02% | 8.45% | 63.12% | no |
| 10 | Compress::BWTEncode | run.js | 61,206,125 | 795,607,989 | 35 | 7.22% | 4.89% | 0.00% | 1.32% | 2.63% | 83.94% | no |
| 11 | Brainfuck::Recursion | run.js | 577,814,709 | 1,271,186,613 | 36 | 35.68% | 11.77% | 0.00% | 14.71% | 8.92% | 28.92% | no |
| 12 | Json::ParseDom | run.js | 347,244,145 | 641,002,215 | 100,038 | 28.65% | 7.50% | 0.03% | 18.13% | 13.26% | 32.42% | no |
| 13 | Graph::AStar | run.js | 630,619,736 | 4,702,261,756 | 28 | 19.63% | 21.60% | 0.57% | 21.68% | 8.77% | 27.74% | no |
| 14 | Compress::ArithDecode | run.js | 127,718,698 | 1,077,014,858 | 37 | 12.72% | 15.67% | 0.00% | 26.71% | 13.70% | 31.20% | no |
| 15 | CLBG::Nbody | run.js | 120,000,048 | 120,000,220 | 27 | 9.13% | 1.37% | 1.60% | 12.33% | 35.62% | 39.94% | no |

## Hardware profiles · `perf record`

perf version 7.0.14, `perf_event_paranoid=4`. Only measured self samples appear here.

All 15 profiles unavailable (cycles:u access denied). No hot symbols measured.
