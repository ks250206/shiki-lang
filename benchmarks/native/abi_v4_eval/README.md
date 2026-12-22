# ABI v4 評価用の試作と計測（Issue #618）

[ADR 0353](../../../specification/0353-abi-v4-evaluation.md) の根拠を再現する。
**出荷する Runtime ABI v3 は変えない。** ここの C は `shiki-rt` に含まれず、
実プログラムの計測もビルドが書き出した `runtime.c` の写しだけを書き換える。

| ファイル | 役割 |
| --- | --- |
| `layout.h`、`objects.h`、`structures.h` | 5 案の配置、Descriptor、構築・射影・解放、文字列・配列・Map |
| `proto.c`、`checks.h` | 試作の計測と不変条件の検査 |
| `run.py` | 5 案を同一入力で比べる（時間・実割り当て・RSS・複写・RC） |
| `shipped_layout.c` | 出荷する Header・Slot のオフセットを印字し、試作の v3 と一致するか検査する |
| `live_tree.shiki` | 小さい配置に有利な補助入力（大きな木を保持する） |
| `variants.py`、`real_programs.py` | 実プログラムのランタイムだけを差し替えて、配置の寄与を測る |
| `typed_codegen.patch` | 型別 payload の模擬に要る codegen の変更（作業用の複製にだけ適用する） |
| `sampler.c` | `perf` が使えない環境向けの CPU 時間サンプラ |
| `results/` | ADR に載せた計測値の原本 |

## 案

| `DESIGN` | 名前 | Header | payload | 割り当て |
| ---: | --- | ---: | --- | --- |
| 1 | `v3-separate` | 80 B | 48 B の `Slot` 列 | 2 回（#606 より前） |
| 2 | `v3-inline` | 80 B | 48 B の `Slot` 列 | 1 回（#606、比較の基点） |
| 3 | `typed80` | 80 B | 型別 | 1 回 |
| 4 | `typed40` | 40 B | 型別 | 1 回 |
| 5 | `slots40` | 40 B | 48 B の `Slot` 列 | 1 回（要因分離だけに使う） |

## 再現

リポジトリの最上位で実行する。

```sh
umask 022
export TMPDIR=$HOME/.cache/shiki-tmp CARGO_BUILD_JOBS=3 RAYON_NUM_THREADS=2 SHIKI_DATA_THREADS=2
D=benchmarks/native/abi_v4_eval

# 不変条件（ASan・UBSan・漏れ検査を含む）と出荷配置の監査
cargo test -p shiki-rt --test abi_v4_eval -- --test-threads=1

# 試作。glibc と jemalloc
python3 $D/run.py --rounds 15 --json glibc.json
python3 $D/run.py --rounds 15 --preload /usr/lib/x86_64-linux-gnu/libjemalloc.so.2 --json jemalloc.json

# 実プログラム。Header の大きさだけを変える
cargo build --release --locked -p shiki-cli --bin shiki --example stage1
python3 $D/real_programs.py --inputs trees,adt,live

# 型別 payload の模擬は、変更した codegen で program.o を作り直す
git worktree add --detach ../shiki-618-typed 249e265
git -C ../shiki-618-typed apply "$PWD/$D/typed_codegen.patch"
(cd ../shiki-618-typed && cargo build --release --locked -p shiki-cli --lib &&
 cargo build --release --locked -p shiki-cli --bin shiki)
python3 $D/real_programs.py --inputs trees,adt,live --rounds 15 --typed ../shiki-618-typed/target/release

# Stage 2 コンパイラ自身の check
target/release/examples/stage1 stage1
python3 scripts/selfhost_determinism.py capture ./stage1 compiler/main.shiki s2 \
  --compiler-host target/release/libshiki_compiler.so
T=../shiki-618-typed/target/release
# ピーク RSS。1 回 2 分ほどかかるので 3 変種ずつ並行する
python3 $D/real_programs.py --stage2 s2/artifacts --typed $T --jobs 3 --rounds 4 \
  --variants h80,h72,h112,codegen-h80,packed-h80,packed-h72
# 時間。小さい入力を 1 変種ずつ
python3 $D/real_programs.py --stage2 s2/artifacts --typed $T --rounds 20 \
  --source compiler/native_abi.shiki --variants h80,h72,codegen-h80,packed-h80,packed-h72
```

`run.py` は全案の検算値の一致、`real_programs.py` は全変種の標準出力の一致を確かめ、
違えば失敗する。案の順は毎回回転させ、中央値と最小値を出す。時計は 2 種類ある。

| 値 | 時計 | 範囲 |
| --- | --- | --- |
| `run.py` の時間 | `CLOCK_PROCESS_CPUTIME_ID` | 構築・使用・解放だけ |
| `real_programs.py` の `mainNs` | `CLOCK_MONOTONIC`（**経過時間**） | `main` の中 |
| `real_programs.py` の `cpuNs` | `wait4` の user + system（**CPU 時間**） | 起動と終了を含むプロセス全体 |

`--jobs` で並行に走らせた回の時間は、どちらの時計でも比較に使えない。RSS だけを見る。
試作の時間は、前後の 1 分間の負荷平均が 8 以下（12 論理コア）の回だけを採用する。

## 必要な環境

- 試作は GCC か Clang と Unix を前提にする。`-std=c99` で通るが、`__builtin_clzll` などの組み込み関数、
  `__attribute__((noinline))`、`malloc_usable_size`（macOS は `malloc_size`）、POSIX の時計と
  スレッドを使うので、厳密な ISO C99 ではない。
- `real_programs.py` は出荷時と違い、写したランタイムを `-std=gnu11 -fno-strict-aliasing` で組む。
  変種の Header が無名の共用体を使い、`packed-` が同じ領域を `Slot` と 8 B の語の両方で読むため。
  全変種に同じフラグを使うので、変種間の比較には影響しない。
- `--preload` と RSS は glibc の Linux で確かめた。

## 模擬の限界

- `packed-` の変種は、部品の種別を Header の空き領域に置いて実行時に読む。本物の
  Descriptor より構築と動的射影が少し重く、codegen は構築を直接書かない。
  割り当て量と RSS は型別 payload の値として扱えるが、時間は悲観側の見積もりになる。
- `h48` と `packed-h48` は CLIF が読む Header のオフセットを動かすので、配列を直接読まない
  `trees.shiki` にだけ使える。
