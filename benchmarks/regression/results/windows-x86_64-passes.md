# Native benchmarks on windows-x86_64

Written by `scripts/bench_regression.py`. Medians with minimum and maximum in parentheses.

| | |
| --- | --- |
| CPU | 13th Gen Intel(R) Core(TM) i7-13700KF, 24 logical CPUs |
| System | Windows-11-10.0.26300-SP0 |
| Toolchain | rustc 1.100.1 (20ddd0171 2026-11-25); clang version 22.1.0-rc3 (https://github.com/llvm/llvm-project 8530a2cf135c6091438b92b3778d1f23bf77d905) |
| Profile | release |
| `SHIKI_DATA_THREADS` | 2 |
| CPUs used | 0-15 |
| Load before and after | 7% busy / 7% busy |
| Peak memory from | PeakWorkingSetSize |
| Compiler `current` | `bc0e2ae121af`, CLI `1cc887bab873`, Stage 2 `8a019186674f` |
| Compiler `control` | `bc0e2ae121af`, CLI `1cc887bab873`, Stage 2 `8a019186674f` |
| Compiler `without passes (2)` | `bc0e2ae121af`, CLI `1cc887bab873`, Stage 2 `8a019186674f`, `slot-compression,composite-calls,slot-sync,value-ops,option-repr,escape-analysis,rc-elision,reuse` disabled |

```sh
python3 -B scripts/bench_regression.py record --cpus 0-15 --revision bc0e2ae121afd07dccdea826ee88c3189cb3bafd --case native/ --case practical --build-rounds 1 --without slot-compression,composite-calls,slot-sync,value-ops,option-repr,escape-analysis,rc-elision,reuse --json target/rec/windows-x86_64-passes.json --markdown target/rec/windows-x86_64-passes.md
```

## Native AOT, `main` only: no compilation and no process start

| `main` (ms) | current | control | without passes (2) |
| --- | ---: | ---: | ---: |
| native/baseline/slots | 0.123 (0.116–0.135) | 0.121 (0.113–0.166) | 0.134 (0.119–0.363) |
| native/baseline/arrays | 0.353 (0.340–0.392) | 0.355 (0.341–0.370) | 0.781 (0.767–0.820) |
| native/baseline/adt | 0.397 (0.390–0.443) | 0.400 (0.388–0.418) | 0.432 (0.426–0.462) |
| native/baseline/parallel | 0.147 (0.143–0.609) | 0.141 (0.135–0.151) | 0.647 (0.613–0.747) |
| native/direct_calls/options | 7.87 (7.68–8.12) | 7.89 (7.76–8.04) | 63.11 (62.53–63.95) |
| native/direct_calls/presence | 49.60 (48.54–51.49) | 49.36 (48.40–52.26) | 140.1 (138.2–144.8) |
| native/direct_calls/scalars | 12.17 (11.93–12.29) | 12.24 (12.00–12.33) | 12.55 (12.00–13.01) |
| native/fixed_adt/trees | 26.08 (25.76–26.84) | 26.84 (25.88–29.15) | 31.47 (30.84–34.88) |
| native/sroa/adt | 1.39 (1.31–1.47) | 1.39 (1.25–1.52) | 27.20 (26.86–27.53) |
| native/sroa/codec | 1.31 (1.28–1.39) | 1.29 (1.19–1.38) | 23.54 (23.13–24.58) |
| native/reuse/ast | 11.53 (11.42–13.03) | 11.65 (11.42–13.12) | 25.93 (25.51–29.19) |
| native/reuse/red_black | 85.49 (83.48–94.95) | 84.91 (83.54–90.05) | 142.5 (141.0–148.7) |
| native/reuse/tree_shared | 137.0 (134.1–145.0) | 136.9 (132.5–142.6) | 156.0 (152.5–161.2) |
| native/reuse/tree_unique | 42.67 (41.82–44.26) | 42.75 (41.90–45.84) | 82.41 (81.51–88.38) |
| native/value_adt | 45.71 (44.93–48.01) | 45.98 (44.80–48.44) | 62.18 (61.43–63.50) |
| native/value_text | 11.21 (10.98–11.51) | 11.54 (11.37–11.73) | 16.22 (15.96–16.71) |
| regression/iterators | 29.53 (29.16–32.47) | 29.58 (29.11–32.88) | 40.40 (40.01–42.33) |
| regression/containers | 23.30 (22.98–23.83) | 23.29 (22.92–24.60) | 175.2 (173.1–181.6) |
| regression/text | 8.63 (8.52–8.79) | 8.63 (8.55–8.80) | 10.33 (10.18–10.77) |
| regression/json | 75.64 (74.42–76.86) | 75.72 (74.12–82.13) | 111.9 (110.2–119.6) |

## Native AOT, whole process: no compilation

| `process` (ms) | current | control | without passes (2) |
| --- | ---: | ---: | ---: |
| native/baseline/slots | 4.80 (4.41–6.56) | 4.99 (4.39–6.03) | 5.32 (4.58–6.43) |
| native/baseline/arrays | 4.22 (3.76–4.73) | 4.13 (3.62–4.66) | 4.73 (4.53–5.25) |
| native/baseline/adt | 4.06 (3.75–4.61) | 4.09 (3.88–4.41) | 4.33 (4.10–5.65) |
| native/baseline/parallel | 3.75 (3.59–3.95) | 3.68 (3.41–4.08) | 4.06 (3.79–4.45) |
| native/direct_calls/options | 11.91 (11.76–12.44) | 11.88 (11.65–13.42) | 67.52 (66.66–68.45) |
| native/direct_calls/presence | 53.96 (52.58–55.66) | 53.63 (52.67–57.10) | 144.5 (143.3–149.8) |
| native/direct_calls/scalars | 16.23 (15.94–16.87) | 16.38 (15.75–19.24) | 16.99 (16.06–18.93) |
| native/fixed_adt/trees | 30.66 (30.01–32.30) | 31.30 (30.12–34.80) | 35.96 (35.32–40.12) |
| native/sroa/adt | 5.13 (4.82–9.46) | 5.05 (4.86–5.31) | 31.29 (30.78–31.52) |
| native/sroa/codec | 5.14 (4.94–6.57) | 5.05 (4.86–5.44) | 27.79 (27.37–28.44) |
| native/reuse/ast | 15.64 (15.24–18.12) | 15.92 (15.13–18.21) | 30.56 (29.76–34.37) |
| native/reuse/red_black | 90.12 (88.45–99.35) | 89.48 (87.96–94.58) | 147.2 (145.4–160.6) |
| native/reuse/tree_shared | 141.3 (138.3–149.5) | 141.2 (137.6–146.9) | 160.7 (157.1–165.7) |
| native/reuse/tree_unique | 47.13 (46.18–49.61) | 47.16 (45.88–50.38) | 87.50 (86.04–94.96) |
| native/value_adt | 50.27 (49.44–56.24) | 50.78 (49.83–53.66) | 66.98 (66.01–68.61) |
| native/value_text | 15.66 (15.29–15.93) | 15.87 (15.57–16.12) | 20.87 (20.16–24.45) |
| regression/iterators | 34.05 (33.70–37.42) | 34.05 (33.50–37.73) | 45.23 (44.57–47.29) |
| regression/containers | 27.63 (27.38–38.18) | 27.84 (27.24–29.75) | 179.9 (177.9–188.5) |
| regression/text | 12.90 (12.62–13.29) | 12.91 (12.65–14.37) | 14.66 (14.49–18.07) |
| regression/json | 80.22 (79.46–82.55) | 80.78 (78.56–86.81) | 116.7 (115.1–124.2) |

| `peak_rss` (MiB) | current | control | without passes (2) |
| --- | ---: | ---: | ---: |
| native/baseline/slots | 4.02 (4.02–4.03) | 4.02 (4.02–4.03) | 4.03 (4.03–4.04) |
| native/baseline/arrays | 4.03 (4.02–4.03) | 4.03 (4.02–4.03) | 4.04 (4.04–4.05) |
| native/baseline/adt | 4.01 (4.00–4.01) | 4.01 (4.00–4.01) | 4.02 (4.01–4.02) |
| native/baseline/parallel | 4.13 (4.12–4.16) | 4.13 (4.12–4.13) | 4.16 (4.14–4.16) |
| native/direct_calls/options | 4.03 (4.02–4.03) | 4.02 (4.02–4.03) | 4.03 (4.02–4.03) |
| native/direct_calls/presence | 4.02 (4.02–4.02) | 4.02 (4.02–4.02) | 4.02 (4.02–4.03) |
| native/direct_calls/scalars | 4.01 (4.01–4.01) | 4.01 (4.00–4.01) | 4.01 (4.00–4.01) |
| native/fixed_adt/trees | 5.73 (5.73–5.73) | 5.73 (5.73–5.73) | 5.76 (5.75–5.76) |
| native/sroa/adt | 3.98 (3.98–3.98) | 3.98 (3.98–3.98) | 4.01 (4.00–4.01) |
| native/sroa/codec | 3.99 (3.98–3.99) | 3.99 (3.98–3.99) | 4.02 (4.01–4.02) |
| native/reuse/ast | 4.39 (4.39–4.40) | 4.40 (4.39–4.40) | 4.49 (4.49–4.50) |
| native/reuse/red_black | 11.20 (11.19–11.20) | 11.19 (11.19–11.20) | 11.23 (11.22–11.23) |
| native/reuse/tree_shared | 6.41 (6.41–6.41) | 6.41 (6.41–6.41) | 6.43 (6.42–6.43) |
| native/reuse/tree_unique | 5.01 (5.00–5.01) | 5.01 (5.00–5.01) | 5.01 (5.01–5.02) |
| native/value_adt | 5.48 (5.48–5.48) | 5.48 (5.48–5.48) | 5.52 (5.51–5.52) |
| native/value_text | 4.14 (4.14–4.14) | 4.14 (4.14–4.14) | 4.29 (4.29–4.29) |
| regression/iterators | 16.96 (16.92–17.00) | 16.96 (16.92–17.00) | 15.95 (15.92–15.99) |
| regression/containers | 4.40 (4.40–4.41) | 4.40 (4.40–4.41) | 6.00 (6.00–6.01) |
| regression/text | 4.04 (4.04–4.05) | 4.04 (4.04–4.05) | 4.05 (4.04–4.05) |
| regression/json | 6.33 (6.32–6.33) | 6.33 (6.33–6.33) | 6.35 (6.35–6.36) |

## `shiki build --pipeline core` with an empty cache

| `build` (ms) | current | control | without passes (2) |
| --- | ---: | ---: | ---: |
| native/baseline/slots | 2,963 (n=1) | 2,724 (n=1) | 2,425 (n=1) |
| native/baseline/arrays | 1,727 (n=1) | 1,680 (n=1) | 1,724 (n=1) |
| native/baseline/adt | 1,634 (n=1) | 1,640 (n=1) | 1,642 (n=1) |
| native/baseline/parallel | 1,868 (n=1) | 1,856 (n=1) | 1,862 (n=1) |
| native/direct_calls/options | 1,659 (n=1) | 1,676 (n=1) | 1,647 (n=1) |
| native/direct_calls/presence | 1,647 (n=1) | 1,622 (n=1) | 1,666 (n=1) |
| native/direct_calls/scalars | 1,618 (n=1) | 1,647 (n=1) | 1,645 (n=1) |
| native/fixed_adt/trees | 1,658 (n=1) | 1,642 (n=1) | 1,656 (n=1) |
| native/sroa/adt | 1,668 (n=1) | 1,658 (n=1) | 1,663 (n=1) |
| native/sroa/codec | 1,664 (n=1) | 1,646 (n=1) | 1,650 (n=1) |
| native/reuse/ast | 1,669 (n=1) | 1,657 (n=1) | 1,688 (n=1) |
| native/reuse/red_black | 1,692 (n=1) | 1,704 (n=1) | 1,696 (n=1) |
| native/reuse/tree_shared | 1,656 (n=1) | 1,670 (n=1) | 1,635 (n=1) |
| native/reuse/tree_unique | 1,659 (n=1) | 1,657 (n=1) | 1,638 (n=1) |
| native/value_adt | 1,720 (n=1) | 1,710 (n=1) | 1,719 (n=1) |
| native/value_text | 2,955 (n=1) | 2,960 (n=1) | 2,928 (n=1) |
| regression/iterators | 2,943 (n=1) | 2,895 (n=1) | 2,916 (n=1) |
| regression/containers | 2,957 (n=1) | 2,947 (n=1) | 2,938 (n=1) |
| regression/text | 2,871 (n=1) | 2,903 (n=1) | 2,872 (n=1) |
| regression/json | 5,008 (n=1) | 4,967 (n=1) | 4,998 (n=1) |

## the same build again with its cache

| `build` (ms) | current | control | without passes (2) |
| --- | ---: | ---: | ---: |
| native/baseline/slots | 228.7 (n=1) | 206.0 (n=1) | 167.7 (n=1) |
| native/baseline/arrays | 167.0 (n=1) | 166.7 (n=1) | 177.9 (n=1) |
| native/baseline/adt | 153.3 (n=1) | 193.0 (n=1) | 158.6 (n=1) |
| native/baseline/parallel | 160.9 (n=1) | 155.9 (n=1) | 158.8 (n=1) |
| native/direct_calls/options | 152.6 (n=1) | 170.1 (n=1) | 165.2 (n=1) |
| native/direct_calls/presence | 152.6 (n=1) | 213.7 (n=1) | 152.2 (n=1) |
| native/direct_calls/scalars | 154.2 (n=1) | 149.2 (n=1) | 156.0 (n=1) |
| native/fixed_adt/trees | 152.0 (n=1) | 152.5 (n=1) | 160.5 (n=1) |
| native/sroa/adt | 155.4 (n=1) | 161.8 (n=1) | 154.6 (n=1) |
| native/sroa/codec | 149.4 (n=1) | 167.4 (n=1) | 197.1 (n=1) |
| native/reuse/ast | 153.0 (n=1) | 161.0 (n=1) | 163.4 (n=1) |
| native/reuse/red_black | 171.0 (n=1) | 161.0 (n=1) | 160.7 (n=1) |
| native/reuse/tree_shared | 163.5 (n=1) | 155.0 (n=1) | 180.8 (n=1) |
| native/reuse/tree_unique | 158.1 (n=1) | 166.0 (n=1) | 161.7 (n=1) |
| native/value_adt | 182.9 (n=1) | 170.3 (n=1) | 167.8 (n=1) |
| native/value_text | 181.7 (n=1) | 198.5 (n=1) | 195.0 (n=1) |
| regression/iterators | 173.7 (n=1) | 182.0 (n=1) | 170.5 (n=1) |
| regression/containers | 186.3 (n=1) | 183.5 (n=1) | 183.5 (n=1) |
| regression/text | 179.0 (n=1) | 182.4 (n=1) | 170.2 (n=1) |
| regression/json | 269.6 (n=1) | 284.8 (n=1) | 259.5 (n=1) |

## Two arms of the same compiler

`control` is `current` a second time. The bound is the far end of the 95% interval of their ratio.

| Measurement | Cases | Median of `abs(ratio - 1)` | Median bound | Largest bound | Cases above 15% |
| --- | ---: | ---: | ---: | --- | ---: |
| aot-run `main` | 20 | 0.58% | 2.8% | 8.1% (native/baseline/parallel) | 0 |
| aot-process `process` | 20 | 0.90% | 2.9% | 28.4% (native/sroa/adt) | 1 |
| aot-process `peak_rss` | 20 | 0.00% | 0.1% | 0.3% (regression/iterators) | 0 |

## Structure

Exact values. An empty cell was not stable between two runs or not available.

| Case | Compiler | `alloc_count` | `requested_bytes` | `copy_bytes` | `cow_count` | `retain_count` | `core_functions` | `binary_bytes` |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| native/baseline/slots | current | 3 | 262,688 | 5 | 0 | 2 | 2 | 520,192 |
| native/baseline/slots | without passes (2) | 3 | 262,688 | 5 | 0 | 5 | 2 | 520,192 |
| native/baseline/arrays | current | 3 | 296,008 | 8,192 | 1 | 1 | 1 | 520,192 |
| native/baseline/arrays | without passes (2) | 3 | 296,008 | 8,192 | 1 | 63,074 | 1 | 519,680 |
| native/baseline/adt | current | 3,000 | 630,312 | 3,000 | 0 | 2,000 | 2 | 518,656 |
| native/baseline/adt | without passes (2) | 3,000 | 630,312 | 3,000 | 0 | 6,000 | 2 | 519,168 |
| native/baseline/parallel | current |  |  |  | 0 |  | 3 | 578,048 |
| native/baseline/parallel | without passes (2) |  |  |  | 0 |  | 3 | 578,048 |
| native/direct_calls/options | current | 0 | 262,440 | 0 | 0 | 0 | 4 | 524,800 |
| native/direct_calls/options | without passes (2) | 0 | 524,624 | 0 | 0 | 0 | 4 | 527,872 |
| native/direct_calls/presence | current | 8 | 263,312 | 14 | 0 | 3,000,003 | 3 | 522,240 |
| native/direct_calls/presence | without passes (2) | 8 | 263,312 | 14 | 0 | 6,000,012 | 3 | 522,752 |
| native/direct_calls/scalars | current | 1 | 262,592 | 0 | 0 | 0 | 2 | 517,632 |
| native/direct_calls/scalars | without passes (2) | 1 | 262,592 | 0 | 0 | 0 | 2 | 517,632 |
| native/fixed_adt/trees | current | 196,608 | 31,718,824 | 0 | 0 | 327,632 | 4 | 524,800 |
| native/fixed_adt/trees | without passes (2) | 196,608 | 31,718,824 | 0 | 0 | 982,912 | 4 | 525,312 |
| native/sroa/adt | current | 0 | 262,312 | 0 | 0 | 0 | 2 | 517,632 |
| native/sroa/adt | without passes (2) | 400,000 | 70,662,312 | 0 | 0 | 200,000 | 2 | 518,656 |
| native/sroa/codec | current | 0 | 262,312 | 0 | 0 | 0 | 2 | 518,144 |
| native/sroa/codec | without passes (2) | 400,000 | 80,262,312 | 0 | 0 | 0 | 2 | 519,168 |
| native/reuse/ast | current | 4,989 | 987,064 | 508 | 0 | 4,988 | 4 | 534,528 |
| native/reuse/ast | without passes (2) | 229,039 | 34,583,064 | 508 | 0 | 1,226,350 | 4 | 536,064 |
| native/reuse/red_black | current | 326,453 | 85,259,192 | 0 | 0 | 1,543,686 | 5 | 543,232 |
| native/reuse/red_black | without passes (2) | 640,347 | 166,840,216 | 0 | 0 | 6,350,975 | 5 | 547,840 |
| native/reuse/tree_shared | current | 827,493 | 126,033,976 | 0 | 0 | 1,646,692 | 4 | 524,288 |
| native/reuse/tree_shared | without passes (2) | 827,493 | 126,033,976 | 0 | 0 | 5,775,662 | 4 | 525,312 |
| native/reuse/tree_unique | current | 8,193 | 1,507,576 | 0 | 0 | 8,192 | 4 | 523,776 |
| native/reuse/tree_unique | without passes (2) | 827,493 | 126,033,976 | 0 | 0 | 4,137,364 | 4 | 524,288 |
| native/value_adt | current | 205,578 | 69,399,640 | 4,089,654 | 30,680 | 1,937,840 | 7 | 550,400 |
| native/value_adt | without passes (2) | 207,578 | 69,847,640 | 4,089,654 | 30,680 | 3,435,847 | 7 | 553,472 |
| native/value_text | current | 105,254 | 18,533,434 | 182,216 | 4,411 | 56,034 | 22 | 590,848 |
| native/value_text | without passes (2) | 119,235 | 23,958,346 | 2,788,760 | 13,996 | 586,378 | 22 | 594,944 |
| regression/iterators | current | 10 | 26,249,544 | 0 | 0 | 400,002 | 10 | 557,056 |
| regression/iterators | without passes (2) | 10 | 26,249,544 | 0 | 0 | 1,600,012 | 10 | 557,568 |
| regression/containers | current | 200,555 | 31,848,440 | 155,367 | 0 | 204,292 | 34 | 613,376 |
| regression/containers | without passes (2) | 436,830 | 4,968,373,560 | 4,906,626,839 | 196,314 | 2,479,095 | 34 | 620,544 |
| regression/text | current | 103,567 | 12,741,247 | 694,780 | 0 | 91,564 | 3 | 525,824 |
| regression/text | without passes (2) | 103,567 | 12,741,247 | 694,780 | 0 | 267,805 | 3 | 526,848 |
| regression/json | current | 328,852 | 46,945,755 | 1,329,353 | 0 | 2,071,123 | 93 | 926,208 |
| regression/json | without passes (2) | 569,071 | 112,359,627 | 1,329,353 | 0 | 3,949,393 | 93 | 967,680 |

## Verdicts

The ratio is the current compiler to the other one, above 1 is worse.

| Case | Measurement | Against | Ratio (95% interval) | Threshold | Verdict |
| --- | --- | --- | ---: | ---: | --- |
| native/baseline/adt | aot-process `peak_rss` | without passes (2) | 0.998 (0.997–0.999) | ±5.0% | unchanged: below the smallest absolute difference |
| native/baseline/adt | aot-process `process` | without passes (2) | 0.935 (0.899–0.968) | ±12.5% | unchanged |
| native/baseline/adt | aot-run `main` | without passes (2) | 0.921 (0.890–0.966) | ±5.2% | unchanged: below the smallest absolute difference |
| native/baseline/arrays | aot-process `peak_rss` | without passes (2) | 0.996 (0.995–0.997) | ±5.0% | unchanged: below the smallest absolute difference |
| native/baseline/arrays | aot-process `process` | without passes (2) | 0.877 (0.831–0.908) | ±8.1% | improvement |
| native/baseline/arrays | aot-run `main` | without passes (2) | 0.447 (0.442–0.460) | ±5.0% | improvement |
| native/baseline/parallel | aot-process `peak_rss` | without passes (2) | 0.993 (0.992–0.995) | ±5.0% | unchanged: below the smallest absolute difference |
| native/baseline/parallel | aot-process `process` | without passes (2) | 0.923 (0.892–0.955) | ±10.7% | inconclusive: the interval reaches the threshold |
| native/baseline/parallel | aot-run `main` | without passes (2) | 0.227 (0.215–0.241) | ±16.3% | improvement |
| native/baseline/slots | aot-process `peak_rss` | without passes (2) | 0.997 (0.997–1.000) | ±5.0% | unchanged: below the smallest absolute difference |
| native/baseline/slots | aot-process `process` | without passes (2) | 0.975 (0.925–1.000) | ±9.4% | unchanged |
| native/baseline/slots | aot-run `main` | without passes (2) | 0.943 (0.869–0.997) | ±10.1% | unchanged: below the smallest absolute difference |
| native/direct_calls/options | aot-process `peak_rss` | without passes (2) | 1.000 (1.000–1.001) | ±5.0% | unchanged: below the smallest absolute difference |
| native/direct_calls/options | aot-process `process` | without passes (2) | 0.177 (0.175–0.180) | ±5.7% | improvement |
| native/direct_calls/options | aot-run `main` | without passes (2) | 0.125 (0.124–0.126) | ±5.0% | improvement |
| native/direct_calls/presence | aot-process `peak_rss` | without passes (2) | 0.999 (0.998–1.000) | ±5.0% | unchanged: below the smallest absolute difference |
| native/direct_calls/presence | aot-process `process` | without passes (2) | 0.372 (0.366–0.384) | ±5.0% | improvement |
| native/direct_calls/presence | aot-run `main` | without passes (2) | 0.354 (0.348–0.362) | ±5.9% | improvement |
| native/direct_calls/scalars | aot-process `peak_rss` | without passes (2) | 1.000 (1.000–1.001) | ±5.0% | unchanged: below the smallest absolute difference |
| native/direct_calls/scalars | aot-process `process` | without passes (2) | 0.971 (0.964–0.994) | ±5.0% | unchanged |
| native/direct_calls/scalars | aot-run `main` | without passes (2) | 0.990 (0.970–1.005) | ±5.0% | unchanged: first run: inconclusive, second run: unchanged |
| native/fixed_adt/trees | aot-process `peak_rss` | without passes (2) | 0.995 (0.995–0.996) | ±5.0% | unchanged: below the smallest absolute difference |
| native/fixed_adt/trees | aot-process `process` | without passes (2) | 0.848 (0.837–0.856) | ±7.5% | improvement |
| native/fixed_adt/trees | aot-run `main` | without passes (2) | 0.828 (0.821–0.838) | ±7.9% | improvement |
| native/reuse/ast | aot-process `peak_rss` | without passes (2) | 0.978 (0.977–0.979) | ±5.0% | unchanged: below the smallest absolute difference |
| native/reuse/ast | aot-process `process` | without passes (2) | 0.512 (0.502–0.527) | ±7.3% | improvement |
| native/reuse/ast | aot-run `main` | without passes (2) | 0.444 (0.444–0.451) | ±5.0% | improvement |
| native/reuse/red_black | aot-process `peak_rss` | without passes (2) | 0.997 (0.997–0.997) | ±5.0% | unchanged: below the smallest absolute difference |
| native/reuse/red_black | aot-process `process` | without passes (2) | 0.609 (0.603–0.619) | ±5.1% | improvement |
| native/reuse/red_black | aot-run `main` | without passes (2) | 0.596 (0.589–0.622) | ±6.0% | improvement |
| native/reuse/tree_shared | aot-process `peak_rss` | without passes (2) | 0.998 (0.998–0.998) | ±5.0% | unchanged: below the smallest absolute difference |
| native/reuse/tree_shared | aot-process `process` | without passes (2) | 0.878 (0.862–0.893) | ±5.0% | improvement |
| native/reuse/tree_shared | aot-run `main` | without passes (2) | 0.875 (0.862–0.890) | ±5.0% | improvement |
| native/reuse/tree_unique | aot-process `peak_rss` | without passes (2) | 0.999 (0.998–1.000) | ±5.0% | unchanged: below the smallest absolute difference |
| native/reuse/tree_unique | aot-process `process` | without passes (2) | 0.537 (0.528–0.542) | ±5.0% | improvement |
| native/reuse/tree_unique | aot-run `main` | without passes (2) | 0.515 (0.504–0.520) | ±6.3% | improvement |
| native/sroa/adt | aot-process `peak_rss` | without passes (2) | 0.993 (0.992–0.994) | ±5.0% | unchanged: below the smallest absolute difference |
| native/sroa/adt | aot-process `process` | without passes (2) | 0.165 (0.158–0.218) | ±56.9% | inconclusive: the control arms differ too much |
| native/sroa/adt | aot-run `main` | without passes (2) | 0.052 (0.050–0.053) | ±12.6% | improvement |
| native/sroa/codec | aot-process `peak_rss` | without passes (2) | 0.993 (0.992–0.994) | ±5.0% | unchanged: below the smallest absolute difference |
| native/sroa/codec | aot-process `process` | without passes (2) | 0.186 (0.181–0.188) | ±9.9% | improvement |
| native/sroa/codec | aot-run `main` | without passes (2) | 0.056 (0.055–0.058) | ±13.1% | improvement |
| native/value_adt | aot-process `peak_rss` | without passes (2) | 0.994 (0.993–0.994) | ±5.0% | unchanged: below the smallest absolute difference |
| native/value_adt | aot-process `process` | without passes (2) | 0.753 (0.742–0.767) | ±5.0% | improvement |
| native/value_adt | aot-run `main` | without passes (2) | 0.739 (0.727–0.750) | ±6.2% | improvement |
| native/value_text | aot-process `peak_rss` | without passes (2) | 0.966 (0.965–0.966) | ±5.0% | unchanged: below the smallest absolute difference |
| native/value_text | aot-process `process` | without passes (2) | 0.749 (0.738–0.758) | ±5.8% | improvement |
| native/value_text | aot-run `main` | without passes (2) | 0.689 (0.680–0.697) | ±9.5% | improvement |
| regression/containers | aot-process `peak_rss` | without passes (2) | 0.733 (0.733–0.733) | ±5.0% | improvement |
| regression/containers | aot-process `process` | without passes (2) | 0.153 (0.151–0.154) | ±5.0% | improvement |
| regression/containers | aot-run `main` | without passes (2) | 0.133 (0.131–0.133) | ±5.2% | improvement |
| regression/iterators | aot-process `peak_rss` | without passes (2) | 1.064 (1.062–1.065) | ±5.0% | regression |
| regression/iterators | aot-process `process` | without passes (2) | 0.758 (0.745–0.775) | ±5.3% | improvement |
| regression/iterators | aot-run `main` | without passes (2) | 0.734 (0.728–0.749) | ±5.0% | improvement |
| regression/json | aot-process `peak_rss` | without passes (2) | 0.996 (0.996–0.997) | ±5.0% | unchanged: below the smallest absolute difference |
| regression/json | aot-process `process` | without passes (2) | 0.684 (0.679–0.702) | ±5.0% | improvement |
| regression/json | aot-run `main` | without passes (2) | 0.672 (0.666–0.684) | ±5.0% | improvement |
| regression/text | aot-process `peak_rss` | without passes (2) | 0.999 (0.998–1.000) | ±5.0% | unchanged: below the smallest absolute difference |
| regression/text | aot-process `process` | without passes (2) | 0.873 (0.852–0.894) | ±5.6% | improvement |
| regression/text | aot-run `main` | without passes (2) | 0.839 (0.824–0.844) | ±5.0% | improvement |

40 more comparisons have fewer than 6 pairs and are not judged.

## Not measured

- Explicit `Simd[T, N]` (benchmarks/simd/dot_simd_*.shiki): Native Core refuses the type, so the host route compiles it (#652). It cannot be in a gate for the Core route
- LangArena with the full inputs (`run.js`): minutes per task. Measure it with the commands of benchmarks/native/phase-12.md
- The 11 external programs, Go and CPython: need the pinned checkouts and Unix. Use scripts/bench_external.py
- TechEmpower `/db` and `/fortunes`, and wrk: need a seeded database and wrk. Use scripts/bench_web.py
- WasmGC, WASI Preview 1 and 2: have their own gate and weekly run. Use scripts/bench_wasm.py
- GPU and Tensor kernels: need a device. Use scripts/bench_tensor.py
- Interpreter and JIT: not Native AOT. Use scripts/bench_arrays.py and scripts/bench_jit.py
- `shiki check`: not selected
- Stage 2 -> 3 self-build: not selected
- HTTP in a native executable: not selected
- Peak memory of `shiki build` and `shiki check`: this system reports the memory of the launcher only, not of the Stage 2 that it starts
