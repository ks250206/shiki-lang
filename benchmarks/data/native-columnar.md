# Stage 2 Native Core and ADR 0329

Issue #578 uses the [pinned db-benchmark workload](https://github.com/ks250206/benchmarks-shiki/blob/5c9e6c6/db-benchmark/db_benchmark.shiki). It contains Q1–Q4, J1–J2 and F1. The input has three String keys, an Int measure and a nullable F64 measure with 5% missing values. The generator produces the same keys and measures for every run.

## Reproduce

Use a release host CLI and a Stage 2 compiler with its matching compiler host library. From the repository root, run

```sh
python3 scripts/bench_columnar.py /path/to/db_benchmark.shiki --stage2 /path/to/stage2/shiki
SHIKI_PACKED_STAGE2=/path/to/stage2/shiki cargo test --locked --release -p shiki-cli --test numeric_targets native_columnar_matches_interpreter
```

The original async driver uses Clock, which Native Core rejects. The script verifies the input digest and replaces the clock reads with console markers, retaining the data generator, queries and assertions. It times receipt of those markers in Python. Very short phases include pipe and scheduling noise. The host runs the legacy evaluator with its ADR 0329 kernels. The two native runs use the same executable built with `--pipeline core --target native --explain`. Compilation is excluded. Process totals include startup and cleanup. The script repeats the run separately with extra output for an exact comparison of group keys, aggregates, sorted results, both joined measures and the filtered integer column.

## Execution

The Cranelift bridge recognizes closed signatures of the private std.data functions. The C99 runtime receives ordinary ABI 3 callee slots through the packed kernel entry. No per-cell wire encoding or interpreter calls are involved. The Shiki layer still decides schema, duplicate column errors, join caps and output names. The native prelude supplies Array.from_fn for generated input columns.

Numeric options have one 64-bit word per row and one validity bit. Required string columns retain their original array. A dense string gather can share a checked index vector across columns. Tiny selections and repeated selections materialize ordinary options to avoid chains of retained data. Array mutations preserve copy-on-write behavior.

Integer keys 0–255 use direct addressing. Other keys use open addressing. Short string keys include all bytes and a length sentinel. Long keys check the original bytes on a hash match. Contiguous partitions build independent dictionaries, then merge in row order. Join probes share a read-only right index. The caller counts matches before materializing output, expanding duplicate chains in original right order. Only counts combine independent partial aggregates. Checked sums and floating reductions retain row order.

On POSIX native builds, `SHIKI_DATA_THREADS=N` caps workers including the caller. An operation uses at most four, and shares the thread budget of the array operations (ADR 0327). JIT and Windows execute these kernels serially. `SHIKI_DATA_TRACE=1` reports the operation, lane, partition count and status on stderr. `SHIKI_NATIVE_COUNTS=1` reports tracked runtime allocations and frees. The regression test requires all 18 dispatches and no fallback.

A local crossover probe used 100 recurring Int keys, a forced four-way split and 100 repetitions for small sizes. Serial and parallel times were 43 and 56 µs at 8,192 rows, 73 and 67 µs at 16,384, and 116 and 78 µs at 32,768. Grouping starts at 32,768 rows with at least 16,384 rows per partition. Counts start at 131,072 rows. Join probes did too until issue #614 measured 247 and 137 µs at 32,768 rows and 507 and 225 µs at 65,536 rows with one and four threads. They now start where grouping does. Counts also bound partial table space by requiring at most one group per eight rows for parallel execution.

## MacBook Pro M4 Max, 1,000,000 rows

Medians of three runs on macOS arm64. Each operation is in milliseconds. Individual phase medians do not sum to process time. Group timings include partitioning, lookup, remapping and result construction. Q3 has 10,000 groups, Q1 and Q2 have 100. The filter retained 600,380 rows.

| Phase | Interpreter | Native 1 | Native 4 |
| --- | ---: | ---: | ---: |
| Build input arrays | 2190.88 | 715.70 | 701.31 |
| Wrap, pack, validate and build dimensions | 3.73 | 10.62 | 11.01 |
| Count nulls | 0.68 | 0.80 | 0.79 |
| Q1 group | 13.53 | 9.84 | 3.19 |
| Q1 sum | 1.91 | 2.13 | 2.11 |
| Q2 group | 13.45 | 9.35 | 3.28 |
| Q2 nullable mean | 3.87 | 2.86 | 2.85 |
| Q3 group | 17.00 | 15.68 | 5.47 |
| Q3 sum | 2.58 | 2.09 | 2.01 |
| Q3 mean | 4.41 | 3.61 | 3.11 |
| Q3 count | 0.33 | 1.34 | 0.45 |
| Q4 max and descending sort | 3.19 | 3.02 | 3.06 |
| J1 inner join | 29.73 | 11.58 | 6.80 |
| J2 left join | 54.56 | 22.68 | 13.72 |
| F1 extract Int values | 0.01 | 1.35 | 1.37 |
| F1 build mask | 9.23 | 22.39 | 22.61 |
| F1 gather | 32.28 | 7.64 | 7.43 |
| F1 group and mean | 22.41 | 7.14 | 3.31 |
| Process time | 2431.02 | 984.48 | 930.89 |
| Peak RSS (MiB) | 411.38 | 529.06 | 528.48 |

The main remaining cost is string generation. Native peak RSS is higher. Each of the three source string arrays uses 48-byte slots plus individual text allocations. Packing temporarily overlaps the input with the word and bitmap buffers (8,125,000 bytes per million numeric options). Extracting non-null integers copies the words. A million-row group vector occupies 8 MB. The filtered text columns share a single index vector instead of retaining 1,801,140 strings separately.

The three verification runs printed identical 25,723,753-byte streams with SHA-256 `020a39008bd2dfd40982409ab48b0b686942d6f1698d2856cfc4efacaa629f07`. The differential fixture additionally checks missing keys, duplicate matches, row limits, invalid schemas, overflow, copy-on-write views, and order across worker boundaries.

The separately instrumented native process tracked 6,000,956 allocations and the same number of frees. Both the 1M workload and differential fixture passed with their C runtimes compiled under ASan + UBSan and separately under TSan. The generated Cranelift object itself is outside that instrumentation. The JavaScript group-count smoke test printed 200000. WasmGC printed 1 for a nullable series with one missing value. Both the baseline and updated WasmGC paths rejected a minimal DataFrame grouping program at the unsupported value.cmp intrinsic.
