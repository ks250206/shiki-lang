# v0.13.0 final gate

See [ADR 0446](../../specification/0446-v013-final-gate-and-measurements.md) for reproducible commands, gate decisions and interpretation. [Samples and counters](final.json) include cold, first-call and steady timings.

| Measure | #801 | Final | Target | Result |
| --- | ---: | ---: | ---: | --- |
| External 11 vs Go | 4.12× | 3.90× | 2.0–2.3× | Missed |
| LangArena completed vs Go | 14.23× | 12.65× | ≤5× | Missed |
| LangArena timeouts | 3 | 3 | 0 | Missed |
| LangArena same 45 tasks vs Go | 12.77× | 12.30× | — | 45 completed in both |

The host reported a 2.50 GHz maximum with the `powersave` governor. #801 ran with concurrent workloads. Here every task pair ran separately. A change in elapsed time cannot be attributed to the compiler alone.

## External programs

**3.90× Go** across 11 programs, versus 4.12× in #801. Lower ratios favor Shiki. Each time in ms is the median of three whole processes after one warmup. SciMark uses Go/Shiki MFLOPS. Only the 100k input contributes to the mean.

| Program | #801 ms | Final ms | Go ms | #801 / Go | Final / Go | Allocs | RC ops | CoW B |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| wasm/wasm_micro | 130.968 | 231.774 | 61.651 | 3.75× | 3.76× | 15 | 25 | 66 |
| scimark/scimark | 14079.521 | 13807.479 | 11517.303 | 4.74× | 4.13× | 163341 | 13860845 | 81038122 |
| scimark/julia_micro | 221.574 | 404.954 | 94.322 | 4.42× | 4.29× | 159309 | 262255 | 165 |
| adbench/adbench | 15.684 | 28.954 | 8.202 | 3.33× | 3.53× | 34782 | 58634 | 62917 |
| clbg/pidigits | 1454.504 | 2588.934 | 2503.583 | 1.07× | 1.03× | 2183968 | 15414758 | 18 |
| clbg/fasta | 44.534 | 81.425 | 10.413 | 8.21× | 7.82× | 33453 | 100251 | 8 |
| clbg/reverse_complement | 66.431 | 120.722 | 11.877 | 9.57× | 10.16× | 83511 | 384695 | 21 |
| clbg/k_nucleotide | 270.811 | 418.030 | 43.535 | 10.86× | 9.60× | 275954 | 1391932 | 51 |
| clbg/regex_redux | 28.748 | 52.757 | 172.338 | 0.31× | 0.31× | 17323 | 54359 | 231 |
| db-benchmark/db_benchmark | 1071.075 | 1227.846 | 456.261 | 3.97× | 2.69× | 3000426 | 9023290 | 6000688 |
| 1brc/onebrc (100k) | 76.240 | 134.399 | 6.394 | 19.91× | 21.02× | 381260 | 1783780 | 1383 |
| 1brc/onebrc (1M) | 737.266 | 1288.737 | 45.661 | 28.37× | 28.22× | 3872966 | 17877272 | 1386 |

### SciMark throughput

Median MFLOPS. Higher is faster. The composite is the median of per-run composites.

| Kernel | #801 | Final | Go | #801 Go/Shiki | Final Go/Shiki |
| --- | --- | --- | --- | --- | --- |
| FFT | 427.69 | 247.49 | 1516.68 | 6.17× | 6.13× |
| SOR | 980.60 | 646.85 | 926.45 | 1.67× | 1.43× |
| MonteCarlo | 731.39 | 404.51 | 998.97 | 2.40× | 2.47× |
| SparseMatMult | 560.10 | 301.63 | 2199.51 | 6.84× | 7.29× |
| LU | 122.49 | 278.69 | 2093.30 | 28.57× | 7.51× |
| Composite | 563.72 | 374.51 | 1547.94 | 4.74× | 4.13× |

## Cross-target timings

Steady medians in ms. Each cell shows #802 → final. A dash indicates an unavailable reference or target. Each engine ran in a separate process. WASI uses Wasmtime. The HTTP row is the Preview 2 proxy. For async_tasks, WASI advances a logical clock while the other hosts may wait on real timers. Compare that row only within one engine.

| Case | V8 | P1 copying | P2 copying | Native | Go | JS |
| --- | --- | --- | --- | --- | --- | --- |
| hello | 0.00437 → 0.00598 | 0.00116 → 0.00187 | 0.00152 → 0.00192 | 0.00072 → 0.00093 | — | — |
| numeric | 1.12029 → 1.44372 | 1.14919 → 1.45107 | 1.14892 → 1.44755 | 1.10390 → 1.74304 | — | — |
| strings | 0.19295 → 0.30976 | 0.08346 → 0.15745 | 0.08528 → 0.15866 | 0.23133 → 0.39328 | — | — |
| adt | 0.47495 → 0.21968 | 0.22195 → 0.42908 | 0.21990 → 0.41529 | 2.14318 → 3.67872 | — | — |
| tak | 1.84687 → 0.27616 | 0.33204 → 0.63587 | 0.30879 → 0.64915 | 0.20984 → 0.23827 | 0.05914 → 0.11222 | 0.11161 → 0.22843 |
| map | 4.30276 → 1.97163 | 2.59867 → 5.20047 | 2.59741 → 5.26184 | 1.03777 → 1.97705 | 0.06906 → 0.12708 | 0.06861 → 0.13108 |
| bigint | 6.67863 → 0.12423 | 0.57799 → 1.09003 | 0.58175 → 1.11435 | 0.32066 → 0.59749 | 0.00562 → 0.01072 | 0.02265 → 0.04082 |
| db | 1.14732 → 0.76766 | 0.65317 → 1.31134 | 0.68512 → 1.30963 | 0.41857 → 0.62868 | 0.02603 → 0.04995 | 0.20278 → 0.40680 |
| async_direct | 2.63469 → 0.79996 | 0.80750 → 1.62551 | 0.83910 → 1.65015 | 0.56847 → 0.59020 | — | — |
| async_tasks | 25.49302 → 27.56531 | 0.00381 → 0.00725 | 0.00473 → 0.00879 | 25.57690 → 26.27684 | — | — |
| http | — | — | 0.14018 → 0.11228 | — | — | — |

### Full pidigits output

Cold process median in ms across three launches per target. All 10,000 digits and the final LF matched ADR 0440. This supplement has no six-target #802 baseline.

| V8 | P1 copying | P2 copying | Native | Go | JS |
| --- | --- | --- | --- | --- | --- |
| 10373.952 | 66354.911 | 66196.783 | 2574.746 | 2614.806 | 10764.510 |

### Wasmtime collectors

Steady medians in ms. Ratios above one favor copying.

| Case | P1 copying | P1 DRC | DRC/copying | P2 copying | P2 DRC | DRC/copying |
| --- | --- | --- | --- | --- | --- | --- |
| hello | 0.00187 | 0.00150 | 0.80× | 0.00192 | 0.00193 | 1.01× |
| numeric | 1.45107 | 1.45796 | 1.00× | 1.44755 | 1.44775 | 1.00× |
| strings | 0.15745 | 0.47938 | 3.04× | 0.15866 | 0.49706 | 3.13× |
| adt | 0.42908 | 8.20383 | 19.12× | 0.41529 | 8.37286 | 20.16× |
| tak | 0.63587 | 0.66353 | 1.04× | 0.64915 | 0.69963 | 1.08× |
| map | 5.20047 | 41.80442 | 8.04× | 5.26184 | 42.65011 | 8.11× |
| bigint | 1.09003 | 3.34644 | 3.07× | 1.11435 | 3.47353 | 3.12× |
| db | 1.31134 | 6.35746 | 4.85× | 1.30963 | 6.39749 | 4.88× |
| async_direct | 1.62551 | 1.64429 | 1.01× | 1.65015 | 1.68005 | 1.02× |
| async_tasks | 0.00725 | 0.00834 | 1.15× | 0.00879 | 0.00993 | 1.13× |
| http | — | — | — | 0.11228 | 0.11323 | 1.01× |

### External WasmGC on V8

Steady medians in ms for the pinned external programs. #802 skipped pidigits. The portable host lacks the filesystem and arguments needed for 1BRC. SciMark selects iteration counts dynamically, so compare scores.

| Program | #802 ms | Final ms | #802 / final |
| --- | --- | --- | --- |
| wasm/wasm_micro | 117.60434 | 96.09558 | 1.22× |
| scimark/scimark | 13730.76074 | 14421.60062 | — |
| scimark/julia_micro | 212.14179 | 376.93673 | 0.56× |
| adbench/adbench | 6.86918 | 12.06278 | 0.57× |
| clbg/pidigits | — | 10266.87987 | — |
| clbg/fasta | 16.62607 | 31.26299 | 0.53× |
| clbg/reverse_complement | 33.63821 | 42.63956 | 0.79× |
| clbg/k_nucleotide | 1256.82810 | 853.36378 | 1.47× |
| clbg/regex_redux | 119.62965 | 107.08664 | 1.12× |
| db-benchmark/db_benchmark | 2655.85266 | 2549.80215 | 1.04× |

#802 SciMark scored 1044.54 MFLOPS.
Final SciMark scored 541.60 MFLOPS.

## LangArena run.js

**47/50 completed**, 3 timed out. Internal seconds after built-in warmup. The 300 s deadline covers the entire process. The geometric mean of the checksum-verified internal time ratios was 12.65× Go. On the 45 common tasks, #801 averaged 12.77× and the final run averaged 12.30×. Across all tasks, the geometric mean of process wall-time ratios is at least 14.98× Go with 300 s substituted for timeouts.

Of #801’s 47 completed pairs, 45 completed again. For the original 47 the final internal-time mean is unavailable because CSV::Parse and Compress::HuffDecode timed out. Using whole processes including warmup for both languages, the corresponding geometric mean was 14.81× in #801 and at least 14.11× in this run.

| Task | #801 s | Final s | Go s | #801 / Go | Final / Go |
| --- | --- | --- | --- | --- | --- |
| Binarytrees::Obj | 23.963 | 36.068 | 1.783 | 22.80× | 20.23× |
| Binarytrees::Arena | 12.976 | 20.836 | 0.510 | 35.85× | 40.85× |
| Brainfuck::Array | 7.442 | 14.145 | 1.815 | 7.86× | 7.79× |
| Brainfuck::Recursion | 64.472 | 117.144 | 2.106 | 54.13× | 55.62× |
| Matmul::Single | 10.637 | 21.399 | 5.932 | 3.61× | 3.61× |
| Matmul::T4 | 2.947 | 5.770 | 1.538 | 3.79× | 3.75× |
| Matmul::T8 | 1.795 | 3.212 | 0.823 | 4.23× | 3.90× |
| Matmul::T16 | 1.388 | 2.049 | 0.461 | 4.89× | 4.44× |
| Base64::Encode | 12.960 | 23.659 | 2.669 | 8.96× | 8.86× |
| Base64::Decode | 1.092 | 1.958 | 1.923 | 1.03× | 1.02× |
| Json::Generate | 15.613 | 25.606 | 2.175 | 13.05× | 11.77× |
| Json::ParseDom | 42.739 | 74.348 | 1.458 | 52.31× | 50.99× |
| Json::ParseMapping | 16.970 | 26.669 | 1.726 | 16.80× | 15.45× |
| CSV::Parse | 183.404 | timeout | 2.948 | 101.67× | — |
| Etc::Sieve | 35.365 | 61.396 | 1.698 | 35.33× | 36.16× |
| Etc::TextRaytracer | 90.253 | 148.905 | 1.966 | 90.43× | 75.74× |
| Etc::NeuralNet | timeout | timeout | 2.230 | — | — |
| Etc::CacheSimulation | timeout | 31.408 | 1.788 | — | 17.57× |
| Etc::GameOfLife | 44.938 | 81.805 | 0.727 | 72.13× | 112.52× |
| Etc::Words | 31.758 | 57.060 | 1.484 | 37.27× | 38.45× |
| Etc::LogParser | 2.759 | 5.303 | 0.711 | 7.32× | 7.46× |
| Template::Regex | 48.345 | 79.180 | 11.658 | 7.39× | 6.79× |
| Template::Parse | 49.882 | 85.786 | 0.941 | 90.86× | 91.16× |
| Sort::Quick | 3.227 | 6.429 | 2.299 | 2.71× | 2.80× |
| Sort::Merge | 15.618 | 28.342 | 2.606 | 11.38× | 10.88× |
| Sort::Self | 0.147 | 0.255 | 2.165 | 0.13× | 0.12× |
| Graph::BFS | 7.871 | 10.995 | 2.549 | 3.99× | 4.31× |
| Graph::DFS | 35.659 | 59.240 | 1.967 | 25.24× | 30.12× |
| Graph::AStar | 106.914 | 224.553 | 3.622 | 52.13× | 62.00× |
| Hash::SHA256 | 24.371 | 42.722 | 1.658 | 26.49× | 25.77× |
| Hash::CRC32 | 3.598 | 6.892 | 5.127 | 1.39× | 1.34× |
| Calculator::Ast | 55.210 | 96.387 | 0.564 | 169.36× | 170.90× |
| Calculator::Interpreter | 13.926 | 19.663 | 0.833 | 29.01× | 23.61× |
| Maze::Generator | timeout | 43.640 | 1.347 | — | 32.40× |
| Maze::BFS | 11.066 | 15.688 | 2.109 | 6.86× | 7.44× |
| Maze::AStar | 39.888 | 67.789 | 4.403 | 10.10× | 15.40× |
| CLBG::Fannkuchredux | 3.884 | 5.778 | 1.952 | 3.51× | 2.96× |
| CLBG::Mandelbrot | 1.404 | 2.694 | 1.375 | 2.00× | 1.96× |
| CLBG::Nbody | 43.816 | 34.158 | 1.780 | 42.79× | 19.19× |
| CLBG::Spectralnorm | 3.340 | 6.199 | 1.240 | 5.15× | 5.00× |
| Compress::BWTEncode | 79.943 | 113.331 | 2.083 | 64.21× | 54.41× |
| Compress::BWTDecode | 8.129 | 17.324 | 0.695 | 23.56× | 24.93× |
| Compress::HuffEncode | 18.195 | 23.619 | 1.068 | 33.82× | 22.12× |
| Compress::HuffDecode | 152.142 | timeout | 1.116 | 262.31× | — |
| Compress::ArithEncode | 15.268 | 30.009 | 1.644 | 17.79× | 18.25× |
| Compress::ArithDecode | 34.352 | 65.642 | 1.319 | 47.64× | 49.77× |
| Compress::LZWEncode | 3.559 | 3.761 | 1.321 | 4.90× | 2.85× |
| Compress::LZWDecode | 22.793 | 39.383 | 1.358 | 28.17× | 29.00× |
| Distance::Jaro | 3.876 | 7.073 | 1.548 | 4.50× | 4.57× |
| Distance::NGram | 5.746 | 8.898 | 0.809 | 12.74× | 11.00× |
