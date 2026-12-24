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
| Load before and after | 2% busy / 6% busy |
| Peak memory from | PeakWorkingSetSize |
| Compiler `current` | `bc0e2ae121af`, CLI `1cc887bab873`, Stage 2 `8a019186674f` |
| Compiler `control` | `bc0e2ae121af`, CLI `1cc887bab873`, Stage 2 `8a019186674f` |

```sh
python3 -B scripts/bench_regression.py record --cpus 0-15 --revision bc0e2ae121afd07dccdea826ee88c3189cb3bafd --json target/rec/windows-x86_64.json --markdown target/rec/windows-x86_64.md
```

## Native AOT, `main` only: no compilation and no process start

| `main` (ms) | current | control |
| --- | ---: | ---: |
| native/baseline/slots | 0.126 (0.114–0.151) | 0.118 (0.115–0.172) |
| native/baseline/arrays | 0.375 (0.369–0.393) | 0.379 (0.367–0.404) |
| native/baseline/adt | 0.402 (0.395–0.413) | 0.408 (0.391–0.415) |
| native/baseline/parallel | 0.156 (0.147–0.164) | 0.156 (0.147–0.183) |
| native/direct_calls/options | 7.91 (6.02–8.41) | 7.94 (5.93–8.26) |
| native/direct_calls/presence | 52.33 (51.01–53.93) | 52.38 (51.41–53.10) |
| native/direct_calls/scalars | 12.27 (12.05–12.48) | 12.27 (12.04–12.47) |
| native/fixed_adt/trees | 25.12 (24.80–28.31) | 25.31 (24.98–27.48) |
| native/sroa/adt | 1.40 (1.25–1.47) | 1.41 (1.30–1.50) |
| native/sroa/codec | 1.29 (1.15–1.39) | 1.33 (1.18–1.40) |
| native/reuse/ast | 11.56 (11.34–11.78) | 11.51 (11.24–12.02) |
| native/reuse/red_black | 83.70 (82.23–93.82) | 83.59 (82.10–87.88) |
| native/reuse/tree_shared | 136.0 (135.5–143.9) | 136.5 (135.4–143.7) |
| native/reuse/tree_unique | 43.27 (42.71–47.09) | 43.37 (42.42–46.14) |
| native/value_adt | 46.09 (45.65–48.84) | 45.99 (45.53–47.21) |
| native/value_text | 11.03 (10.96–11.23) | 11.07 (10.91–11.32) |
| simd/dot_scalar | 23.24 (22.18–23.95) | 23.20 (22.45–23.58) |
| regression/iterators | 28.76 (28.14–29.83) | 28.71 (28.54–29.22) |
| regression/containers | 23.44 (23.19–24.37) | 23.37 (23.18–23.93) |
| regression/text | 8.63 (8.57–8.85) | 8.65 (8.57–8.75) |
| regression/json | 74.77 (74.33–75.50) | 74.76 (74.45–75.27) |
| arrays/poisson | 880.8 (876.9–890.4) | 882.5 (877.0–889.2) |
| arrays/diffusion | 11.22 (11.05–11.31) | 11.17 (11.06–11.25) |
| arrays/matmul | 7.16 (6.74–7.36) | 6.91 (6.68–7.32) |
| arrays/dijkstra | 105.6 (104.9–107.7) | 105.4 (104.7–106.0) |
| arrays/md | 75.07 (74.11–76.13) | 74.91 (73.35–76.17) |
| collections/map_accumulate | 105.2 (103.9–114.8) | 104.7 (103.8–113.3) |
| collections/map_remove | 304.6 (297.7–357.3) | 312.3 (300.0–364.2) |
| collections/set_update | 306.3 (294.5–319.3) | 305.7 (297.3–331.8) |
| collections/map_nested | 246.0 (239.1–265.1) | 246.7 (241.2–258.1) |

## Native AOT, whole process: no compilation

| `process` (ms) | current | control |
| --- | ---: | ---: |
| native/baseline/slots | 4.69 (4.36–5.50) | 4.80 (4.48–5.55) |
| native/baseline/arrays | 4.73 (4.51–4.97) | 4.75 (4.37–5.17) |
| native/baseline/adt | 4.23 (4.00–4.57) | 4.22 (3.79–4.78) |
| native/baseline/parallel | 4.03 (3.85–4.21) | 4.07 (3.90–4.42) |
| native/direct_calls/options | 11.83 (10.15–13.39) | 12.08 (10.06–12.92) |
| native/direct_calls/presence | 56.82 (55.32–58.10) | 57.02 (55.66–57.67) |
| native/direct_calls/scalars | 16.14 (15.79–16.91) | 15.91 (15.77–17.12) |
| native/fixed_adt/trees | 29.16 (28.60–32.88) | 29.48 (28.85–32.46) |
| native/sroa/adt | 5.22 (5.01–14.84) | 5.24 (5.05–5.41) |
| native/sroa/codec | 4.80 (4.54–5.38) | 4.84 (4.66–5.22) |
| native/reuse/ast | 15.30 (14.82–18.01) | 15.26 (14.76–15.57) |
| native/reuse/red_black | 88.09 (86.44–98.27) | 87.97 (86.30–92.08) |
| native/reuse/tree_shared | 140.6 (139.8–150.2) | 141.0 (139.9–148.2) |
| native/reuse/tree_unique | 47.59 (47.11–51.90) | 47.98 (46.82–54.72) |
| native/value_adt | 50.59 (49.98–53.12) | 50.51 (49.86–51.90) |
| native/value_text | 14.71 (14.40–23.22) | 14.78 (14.40–16.89) |
| simd/dot_scalar | 27.03 (25.90–42.85) | 27.20 (26.36–31.58) |
| regression/iterators | 33.18 (32.63–36.58) | 33.33 (33.04–33.82) |
| regression/containers | 27.66 (27.23–31.57) | 27.64 (27.30–36.50) |
| regression/text | 12.54 (12.34–12.85) | 12.62 (12.34–14.50) |
| regression/json | 79.01 (78.53–79.62) | 78.96 (78.45–79.60) |
| arrays/poisson | 885.1 (881.2–894.5) | 886.7 (881.2–896.7) |
| arrays/diffusion | 14.90 (14.65–15.32) | 14.88 (14.61–15.08) |
| arrays/matmul | 10.72 (10.47–11.23) | 10.58 (10.24–11.68) |
| arrays/dijkstra | 109.8 (109.0–111.8) | 109.8 (109.1–110.6) |
| arrays/md | 79.06 (78.19–81.01) | 79.28 (77.51–89.12) |
| collections/map_accumulate | 109.3 (108.1–119.5) | 109.2 (108.3–117.5) |
| collections/map_remove | 309.4 (302.6–362.3) | 320.2 (304.7–369.4) |
| collections/set_update | 310.8 (299.0–324.3) | 310.4 (301.9–336.2) |
| collections/map_nested | 250.6 (243.9–269.8) | 251.3 (246.1–262.7) |

| `peak_rss` (MiB) | current | control |
| --- | ---: | ---: |
| native/baseline/slots | 4.03 (4.02–4.03) | 4.02 (4.02–4.03) |
| native/baseline/arrays | 4.03 (4.02–4.03) | 4.03 (4.02–4.03) |
| native/baseline/adt | 4.01 (4.00–4.01) | 4.01 (4.00–4.01) |
| native/baseline/parallel | 4.13 (4.12–4.13) | 4.13 (4.12–4.13) |
| native/direct_calls/options | 4.03 (4.02–4.03) | 4.03 (4.02–4.03) |
| native/direct_calls/presence | 4.02 (4.02–4.02) | 4.02 (4.02–4.02) |
| native/direct_calls/scalars | 4.01 (4.00–4.01) | 4.01 (4.00–4.01) |
| native/fixed_adt/trees | 5.73 (5.73–5.73) | 5.73 (5.73–5.73) |
| native/sroa/adt | 3.98 (3.98–3.98) | 3.98 (3.98–3.98) |
| native/sroa/codec | 3.99 (3.98–3.99) | 3.99 (3.98–3.99) |
| native/reuse/ast | 4.39 (4.39–4.40) | 4.40 (4.39–4.40) |
| native/reuse/red_black | 11.20 (11.19–11.20) | 11.20 (11.19–11.20) |
| native/reuse/tree_shared | 6.41 (6.41–6.41) | 6.41 (6.41–6.41) |
| native/reuse/tree_unique | 5.01 (5.01–5.01) | 5.01 (5.01–5.01) |
| native/value_adt | 5.48 (5.48–5.48) | 5.48 (5.48–5.48) |
| native/value_text | 4.14 (4.14–4.14) | 4.14 (4.13–4.14) |
| simd/dot_scalar | 4.05 (4.05–4.05) | 4.05 (4.04–4.05) |
| regression/iterators | 16.96 (16.92–17.00) | 16.98 (16.95–17.02) |
| regression/containers | 4.40 (4.40–4.41) | 4.40 (4.40–4.41) |
| regression/text | 4.04 (4.04–4.05) | 4.04 (4.04–4.05) |
| regression/json | 6.33 (6.32–6.33) | 6.33 (6.32–6.33) |
| arrays/poisson | 4.06 (4.05–4.06) | 4.06 (4.05–4.06) |
| arrays/diffusion | 4.07 (4.07–4.07) | 4.07 (4.07–4.07) |
| arrays/matmul | 4.05 (4.04–4.05) | 4.05 (4.04–4.05) |
| arrays/dijkstra | 4.02 (4.02–4.02) | 4.02 (4.02–4.02) |
| arrays/md | 4.07 (4.07–4.07) | 4.07 (4.06–4.07) |
| collections/map_accumulate | 4.26 (4.26–4.27) | 4.26 (4.26–4.27) |
| collections/map_remove | 152.8 (152.8–152.8) | 152.8 (152.8–152.8) |
| collections/set_update | 152.7 (152.7–152.7) | 152.7 (152.7–152.7) |
| collections/map_nested | 89.72 (89.71–89.72) | 89.72 (89.71–89.72) |

## `shiki build --pipeline core` with an empty cache

| `build` (ms) | current | control |
| --- | ---: | ---: |
| native/baseline/slots | 1,948 (1,865–2,030) | 2,207 (2,203–2,212) |
| native/baseline/arrays | 1,886 (1,867–1,904) | 2,116 (1,997–2,235) |
| native/baseline/adt | 1,703 (1,676–1,730) | 1,682 (1,670–1,694) |
| native/baseline/parallel | 1,949 (1,940–1,958) | 1,938 (1,928–1,948) |
| native/direct_calls/options | 1,696 (1,691–1,701) | 1,694 (1,692–1,697) |
| native/direct_calls/presence | 1,718 (1,707–1,728) | 1,703 (1,688–1,717) |
| native/direct_calls/scalars | 1,649 (1,637–1,660) | 1,683 (1,680–1,686) |
| native/fixed_adt/trees | 1,679 (1,655–1,703) | 1,683 (1,680–1,686) |
| native/sroa/adt | 1,646 (1,622–1,671) | 1,655 (1,641–1,669) |
| native/sroa/codec | 1,649 (1,614–1,684) | 1,655 (1,636–1,674) |
| native/reuse/ast | 1,656 (1,622–1,691) | 1,653 (1,649–1,657) |
| native/reuse/red_black | 1,653 (1,647–1,660) | 1,654 (1,652–1,656) |
| native/reuse/tree_shared | 1,729 (1,721–1,737) | 1,715 (1,712–1,719) |
| native/reuse/tree_unique | 1,701 (1,690–1,712) | 1,725 (1,712–1,739) |
| native/value_adt | 1,731 (1,731–1,732) | 1,723 (1,699–1,747) |
| native/value_text | 2,893 (2,880–2,907) | 2,886 (2,881–2,891) |
| simd/dot_scalar | 1,645 (1,638–1,653) | 1,628 (1,617–1,640) |
| regression/iterators | 2,843 (2,828–2,858) | 2,806 (2,804–2,807) |
| regression/containers | 2,876 (2,864–2,889) | 2,888 (2,876–2,900) |
| regression/text | 2,810 (2,806–2,815) | 2,829 (2,813–2,845) |
| regression/json | 4,847 (4,841–4,853) | 4,845 (4,815–4,876) |
| arrays/poisson | 2,838 (2,832–2,845) | 2,833 (2,829–2,837) |
| arrays/diffusion | 2,811 (2,778–2,844) | 2,776 (2,763–2,789) |
| arrays/matmul | 2,852 (2,786–2,919) | 2,786 (2,764–2,809) |
| arrays/dijkstra | 2,791 (2,791–2,791) | 2,919 (2,873–2,965) |
| arrays/md | 2,847 (2,826–2,868) | 2,870 (2,858–2,883) |
| collections/map_accumulate | 2,803 (2,788–2,819) | 2,805 (2,803–2,807) |
| collections/map_remove | 2,811 (2,788–2,835) | 2,813 (2,806–2,819) |
| collections/set_update | 2,808 (2,802–2,814) | 2,816 (2,792–2,840) |
| collections/map_nested | 2,835 (2,834–2,836) | 2,834 (2,824–2,844) |

## the same build again with its cache

| `build` (ms) | current | control |
| --- | ---: | ---: |
| native/baseline/slots | 214.0 (203.2–224.8) | 196.0 (191.6–200.3) |
| native/baseline/arrays | 175.5 (163.2–187.8) | 185.3 (181.7–189.0) |
| native/baseline/adt | 161.6 (159.6–163.6) | 176.7 (166.2–187.2) |
| native/baseline/parallel | 172.4 (170.0–174.9) | 169.6 (165.0–174.2) |
| native/direct_calls/options | 178.7 (173.2–184.2) | 169.0 (161.5–176.5) |
| native/direct_calls/presence | 180.3 (163.8–196.8) | 165.1 (164.1–166.0) |
| native/direct_calls/scalars | 168.4 (160.3–176.6) | 167.5 (162.3–172.8) |
| native/fixed_adt/trees | 160.3 (156.9–163.7) | 161.3 (156.3–166.3) |
| native/sroa/adt | 157.3 (156.3–158.4) | 150.7 (150.4–150.9) |
| native/sroa/codec | 162.8 (153.7–171.9) | 169.0 (164.2–173.7) |
| native/reuse/ast | 157.4 (156.9–158.0) | 165.3 (162.8–167.9) |
| native/reuse/red_black | 168.2 (165.9–170.5) | 164.0 (157.1–170.8) |
| native/reuse/tree_shared | 179.7 (159.4–199.9) | 162.5 (160.1–164.9) |
| native/reuse/tree_unique | 161.5 (159.6–163.4) | 161.1 (158.8–163.5) |
| native/value_adt | 173.1 (171.5–174.6) | 169.4 (166.6–172.2) |
| native/value_text | 170.7 (169.9–171.5) | 178.4 (175.4–181.4) |
| simd/dot_scalar | 155.5 (154.5–156.4) | 185.7 (160.4–211.0) |
| regression/iterators | 172.4 (169.6–175.1) | 172.3 (171.5–173.2) |
| regression/containers | 183.2 (178.1–188.3) | 193.2 (186.8–199.5) |
| regression/text | 161.5 (153.5–169.4) | 176.3 (166.6–185.9) |
| regression/json | 256.6 (255.5–257.7) | 255.4 (253.4–257.4) |
| arrays/poisson | 177.8 (163.1–192.5) | 167.0 (155.0–178.9) |
| arrays/diffusion | 160.1 (159.8–160.4) | 186.4 (172.0–200.7) |
| arrays/matmul | 156.5 (150.9–162.2) | 154.1 (151.8–156.4) |
| arrays/dijkstra | 168.9 (159.7–178.2) | 158.7 (156.9–160.6) |
| arrays/md | 167.0 (161.0–172.9) | 170.9 (166.6–175.2) |
| collections/map_accumulate | 168.0 (157.1–178.9) | 177.0 (167.1–187.0) |
| collections/map_remove | 181.4 (162.1–200.8) | 165.3 (164.3–166.3) |
| collections/set_update | 166.1 (164.4–167.9) | 177.4 (170.9–184.0) |
| collections/map_nested | 165.9 (160.7–171.0) | 169.6 (166.2–173.0) |

## Native AOT, `main` only: no compilation and no process start — reduced inputs

| `main` (ms) | current | control |
| --- | ---: | ---: |
| langarena/main | 974.2 (965.0–1,067.1) | 989.1 (964.7–1,062.4) |

## Native AOT, whole process: no compilation — reduced inputs

| `process` (ms) | current | control |
| --- | ---: | ---: |
| langarena/main | 979.9 (970.4–1,072.5) | 995.1 (970.5–1,068.2) |

| `peak_rss` (MiB) | current | control |
| --- | ---: | ---: |
| langarena/main | 13.93 (13.33–14.44) | 13.97 (13.46–14.42) |

## `shiki build --pipeline core` with an empty cache — reduced inputs

| `build` (ms) | current | control |
| --- | ---: | ---: |
| langarena/main | 14,301 (14,290–14,312) | 14,209 (14,186–14,232) |

## the same build again with its cache — reduced inputs

| `build` (ms) | current | control |
| --- | ---: | ---: |
| langarena/main | 1,322 (1,311–1,332) | 1,304 (1,294–1,314) |

## `shiki check compiler/main.shiki`

| `check` (ms) | current | control |
| --- | ---: | ---: |
| compiler/main.shiki | 32,736 (32,697–32,774) | 32,584 (32,455–32,712) |

## Stage 2 compiles Stage 3, verified byte for byte

| `self_build` (ms) | current | control |
| --- | ---: | ---: |
| compiler/main.shiki | 84,271 (81,656–86,887) | 81,889 (80,909–82,869) |

| `peak_rss` (MiB) | current | control |
| --- | ---: | ---: |
| compiler/main.shiki | 1,795 (1,794–1,796) | 1,797 (1,795–1,799) |

## HTTP server in a native executable, load generator on the same machine

| `throughput` (req/s) | current | control |
| --- | ---: | ---: |
| regression/web /plaintext | 15,941 (15,643–16,249) | 15,872 (15,517–16,870) |
| regression/web /json | 15,726 (15,383–16,206) | 15,847 (15,542–16,854) |

| `p50` (ms) | current | control |
| --- | ---: | ---: |
| regression/web /plaintext | 0.229 (0.225–0.232) | 0.229 (0.219–0.234) |
| regression/web /json | 0.232 (0.227–0.237) | 0.230 (0.218–0.235) |

| `p99` (ms) | current | control |
| --- | ---: | ---: |
| regression/web /plaintext | 0.543 (0.527–0.558) | 0.556 (0.513–0.560) |
| regression/web /json | 0.554 (0.527–0.577) | 0.549 (0.504–0.559) |

| `error_rate` (%) | current | control |
| --- | ---: | ---: |
| regression/web /plaintext | 0.000 (0.000–0.000) | 0.000 (0.000–0.000) |
| regression/web /json | 0.000 (0.000–0.000) | 0.000 (0.000–0.000) |

## Two arms of the same compiler

`control` is `current` a second time. The bound is the far end of the 95% interval of their ratio.

| Measurement | Cases | Median of `abs(ratio - 1)` | Median bound | Largest bound | Cases above 15% |
| --- | ---: | ---: | ---: | --- | ---: |
| aot-run `main` | 31 | 0.31% | 1.7% | 18.9% (native/baseline/slots) | 1 |
| aot-process `process` | 31 | 0.33% | 2.3% | 14.4% (native/baseline/slots) | 0 |
| aot-process `peak_rss` | 31 | 0.00% | 0.1% | 5.1% (langarena/main) | 0 |
| web `throughput` | 2 | 0.85% | 3.9% | 4.0% (regression/web /json) | 0 |
| web `p50` | 2 | 0.73% | 3.4% | 4.0% (regression/web /json) | 0 |
| web `p99` | 2 | 1.87% | 4.0% | 4.9% (regression/web /json) | 0 |

## Structure

Exact values. An empty cell was not stable between two runs or not available.

| Case | Compiler | `alloc_count` | `requested_bytes` | `copy_bytes` | `cow_count` | `retain_count` | `core_functions` | `binary_bytes` |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| native/baseline/slots | current | 3 | 262,688 | 5 | 0 | 2 | 2 | 520,192 |
| native/baseline/arrays | current | 3 | 296,008 | 8,192 | 1 | 1 | 1 | 520,192 |
| native/baseline/adt | current | 3,000 | 630,312 | 3,000 | 0 | 2,000 | 2 | 518,656 |
| native/baseline/parallel | current |  |  |  | 0 |  | 3 | 578,048 |
| native/direct_calls/options | current | 0 | 262,440 | 0 | 0 | 0 | 4 | 524,800 |
| native/direct_calls/presence | current | 8 | 263,312 | 14 | 0 | 3,000,003 | 3 | 522,240 |
| native/direct_calls/scalars | current | 1 | 262,592 | 0 | 0 | 0 | 2 | 517,632 |
| native/fixed_adt/trees | current | 196,608 | 31,718,824 | 0 | 0 | 327,632 | 4 | 524,800 |
| native/sroa/adt | current | 0 | 262,312 | 0 | 0 | 0 | 2 | 517,632 |
| native/sroa/codec | current | 0 | 262,312 | 0 | 0 | 0 | 2 | 518,144 |
| native/reuse/ast | current | 4,989 | 987,064 | 508 | 0 | 4,988 | 4 | 534,528 |
| native/reuse/red_black | current | 326,453 | 85,259,192 | 0 | 0 | 1,543,686 | 5 | 543,232 |
| native/reuse/tree_shared | current | 827,493 | 126,033,976 | 0 | 0 | 1,646,692 | 4 | 524,288 |
| native/reuse/tree_unique | current | 8,193 | 1,507,576 | 0 | 0 | 8,192 | 4 | 523,776 |
| native/value_adt | current | 205,578 | 69,399,640 | 4,089,654 | 30,680 | 1,937,840 | 7 | 550,400 |
| native/value_text | current | 105,254 | 18,533,434 | 182,216 | 4,411 | 56,034 | 22 | 590,848 |
| simd/dot_scalar | current | 4 | 391,760 | 0 | 0 | 0 | 3 | 523,264 |
| regression/iterators | current | 10 | 26,249,544 | 0 | 0 | 400,002 | 10 | 557,056 |
| regression/containers | current | 200,555 | 31,848,440 | 155,367 | 0 | 204,292 | 34 | 613,376 |
| regression/text | current | 103,567 | 12,741,247 | 694,780 | 0 | 91,564 | 3 | 525,824 |
| regression/json | current | 328,852 | 46,945,755 | 1,329,353 | 0 | 2,071,123 | 93 | 926,208 |
| arrays/poisson | current | 7,508 | 613,232,074 | 612,223,335 | 7,502 | 7,502 | 3 | 528,384 |
| arrays/diffusion | current | 5,003 | 8,705,792 | 8,040,804 | 5,000 | 5,000 | 1 | 522,240 |
| arrays/matmul | current | 6 | 917,620 | 0 | 0 | 0 | 1 | 526,336 |
| arrays/dijkstra | current | 4 | 359,361 | 0 | 0 | 0 | 1 | 527,360 |
| arrays/md | current | 487,861 | 51,319,576 | 112,490 | 0 | 0 | 2 | 552,960 |
| collections/map_accumulate | current | 801,509 | 103,030,344 | 212,592 | 0 | 1,199,999 | 13 | 550,400 |
| collections/map_remove | current | 1,677,379 | 311,407,768 | 123,469,344 | 81,183 | 2,065,895 | 17 | 559,104 |
| collections/set_update | current | 1,599,551 | 300,451,192 | 114,019,872 | 69,611 | 2,304,811 | 12 | 551,936 |
| collections/map_nested | current | 1,662,622 | 232,680,808 | 49,621,152 | 0 | 1,900,002 | 17 | 560,640 |
| langarena/main | current | 1,964,019 | 2,428,092,624 | 2,000,728,274 | 8,913 | 11,364,630 | 761 | 8,842,752 |

## Not measured

- Explicit `Simd[T, N]` (benchmarks/simd/dot_simd_*.shiki): Native Core refuses the type, so the host route compiles it (#652). It cannot be in a gate for the Core route
- LangArena with the full inputs (`run.js`): minutes per task. Measure it with the commands of benchmarks/native/phase-12.md
- The 11 external programs, Go and CPython: need the pinned checkouts and Unix. Use scripts/bench_external.py
- TechEmpower `/db` and `/fortunes`, and wrk: need a seeded database and wrk. Use scripts/bench_web.py
- WasmGC, WASI Preview 1 and 2: have their own gate and weekly run. Use scripts/bench_wasm.py
- GPU and Tensor kernels: need a device. Use scripts/bench_tensor.py
- Interpreter and JIT: not Native AOT. Use scripts/bench_arrays.py and scripts/bench_jit.py
- Peak memory of `shiki build` and `shiki check`: this system reports the memory of the launcher only, not of the Stage 2 that it starts
- Change from an earlier revision: no --baseline-cli or --without
