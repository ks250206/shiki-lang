# ADR 0274 — `shiki run` と `shiki test` の Cranelift JIT

> JIT のループ内の期限検査については [ADR 0415](0415-native-loop-optimizations.md) で検査間隔を改訂した。

> #475 での拡張と既定切替の判断は [ADR 0277](0277-native-composites-cleanup-and-switchover.md) に記録した。

採用。#455 Phase 2a の #473。ADR 0273 の共通 CLIF 生成器を CLI に組み込み、
`shiki run --target jit` と `shiki test --target jit` で明示的に選べるようにする。
既定の `shiki run` と `shiki test`、`--pipeline auto` の振る舞い、Phase 0 VM の
対象範囲は変えない。既定の切り替えは #475 で評価する。

## 実行前の判定

`--target jit` は型検査の後、何も実行しないうちにプログラム全体を
`lower_checked_to_core_with(Extensions::NATIVE)`、`ir::verify`、
`native_abi` の計画と検証、CLIF 生成、`JITModule` の確定まで進める。どこかで
対象外になれば最初の対象外の構文の位置で `SHK-B001` を返して終了する。
`shiki test` でも全テストをまとめて判定し、一部だけを実行したり、実行して
いないテストを成功に数えたりしない。`--target jit` は明示指定なので
`--pipeline auto` でもインタプリタへ戻らない。`--pipeline legacy` との
組み合わせは `SHK-B001` とする。

`SHIKI_PIPELINE_TRACE` には `target: "jit"` で記録する。実行に入った場合は
`actualRoute: "core"`、対象外は `"unsupported"` と理由 `core_unsupported`、
Cranelift 自体の失敗は `jit_backend_error`（`SHK-B002`）とする。
`--pipeline core` で `SHIKI_TEST_FORCE_LEGACY_FALLBACK=1` を与えると評価器で
実行し、`legacy_fallback` と `forced_legacy_fallback` を記録する（ADR 0262）。
`shiki build --target jit`、`--target jit` での `--coverage-lcov`・`--watch`・
`--policy`・`--stdin`・`--` 以降の引数は使用法の誤りとする。

## 対象範囲の拡張

`ir::Extensions` は lowering が Phase 1b の範囲に加えて受け付けるものを示す。
既定値は従来と同じ範囲で、Phase 0 VM の経路はこれを使う。JIT だけが
`Extensions::NATIVE` を選ぶ。

- `tests`: 属性のない `@test` 関数と、比較でない Bool の `assert cond`。
  `assert` は条件の分岐と、失敗側の `Exit::Trap { code: "SHK-R003",
  message: "assertion failed" }` に変換する。位置は条件式で、評価器と同じ。
  `@test(...)`、ケース、グループ、フック、スナップショット、ghost の条件は
  対象外とする。
- `division`: Int の `/` を CheckedDiv にする。除数ゼロは `SHK-R002`、
  `Int.MIN / -1` は `SHK-R001`、それ以外はゼロ方向への切り捨てで、評価器と同じ。

Core IR には比較演算がないため、`assert a + b == c` のような比較は
`SHK-B001` で拒否する。比較の追加は Phase 1c の Core 命令拡張に残す。
比較の `assert` で評価器が表示する左右の値は、そのとき Trap 記録に値を
載せる方法と合わせて決める。

## 生成器とランタイム

共通生成器は `code == "SHK-R003"` の `Exit::Trap` だけを受け付け、
`TrapCode::Explicit` と Core の静的メッセージで `shiki_rt_trap` を呼ぶ。
ブロック番号が自身以下の辺は必ずすべての循環に含まれるため、そうした
Jump と Branch の直前で `shiki_rt_poll(ctx)` を呼び、非ゼロなら関数を抜ける。
Phase 1b の lowering は循環を作らないが、検証済み IR の循環が締め切りを
越えて回り続けることはない。ABI の記号と配置は ADR 0272 のまま変えない。

`native_codegen::jit` がホスト側ランタイムを持つ。`compile` は上の判定を
行って確定済みのコードを返し、`Jit::call` は引数なしの関数を呼ぶ。
`shiki_rt_enter` は深さ 10,000 で `SHK-R005` を返し、呼び出し元の位置を
積む。`shiki_rt_trap` は `Overflow`・`DivideByZero`・`Explicit` を
`SHK-R001`・`SHK-R002`・`SHK-R003` にし、トラップした関数、呼び出し元の
順で評価器と同じバックトレースを作る。テストの締め切りは関数への入場と
循環の辺で 1,024 回ごとに確かめ、過ぎていれば評価器と同じく
`test timed out after N ms` をテスト関数の位置で返す。実行は CLI の
1 GiB スタックのスレッドで行う。

`shiki test --target jit` は評価器と同じ選択、`--filter`・`--failed`・
`--junit`、テキストと `--format json` の報告、終了コード、失敗記録を使い、
各テストだけを JIT で呼ぶ。対象範囲の関数は効果を持たないため、標準出力は
常に空である。

## 時間の計測

`SHIKI_JIT_TIMINGS=FILE` を与えると、実行ごとに次の JSON を 1 行追記する。
書けない場合は省略し、標準出力と標準エラーは変えない。

| 項目 | 内容 |
| --- | --- |
| `frontendUs` | 読み込み、構文解析、型検査 |
| `lowerUs` | Core IR への変換と検証 |
| `codegenUs` | ABI 計画、CLIF 生成、Cranelift のコンパイルと確定 |
| `executionUs` | 1 回目の実行（`run` は `main`、`test` は選択した全テスト） |
| `processUs` | `main` 関数の開始から記録まで |
| `iterations`・`iterationMedianUs`・`iterationP95Us` | `SHIKI_JIT_ITERATIONS=N` で同じコードの `main` を再コンパイルせずに N 回追加実行した各回の中央値と p95 |

効果のない範囲なので追加の実行は観測できない。`scripts/bench_jit.py` は
新しいプロセスを毎回起動し、プロセスの起動から終了までの壁時計時間と
上の記録を集めて中央値と p95（最近傍順位）を出す。

## 計測結果

2026-12-19、Apple M4 Max（16 コア、36 GiB）、macOS 27.2.1、rustc 1.100.0、
`cargo build --release -p shiki-cli`。入力は `bench_jit.py` の既定である
深さ 14 の呼び出し木（葉の呼び出し 16,384 回、呼び出しは計 32,767 回、
Checked 加算と分岐だけ）。各 41 プロセス、`run` の反復は 200 回。
計測中は他の作業でマシンの負荷が高く（load average は計測前 21.5、計測後
20.1）、裾の値は負荷の影響を受けている。壁時計時間は計測記録を書かない
実行で測り、各内訳は記録を書く別の 41 回で測った。

| 計測 | `run --target jit` 中央値 | p95 | `test --target jit` 中央値 | p95 |
| --- | ---: | ---: | ---: | ---: |
| プロセス全体の壁時計時間（ms） | 8.686 | 10.891 | 9.514 | 9.817 |
| `main` の開始から記録まで `processUs`（ms） | 2.973 | 3.479 | 5.174 | 7.299 |
| 読み込みと型検査 `frontendUs`（ms） | 0.647 | 0.991 | 0.542 | 0.760 |
| Core IR への変換と検証 `lowerUs`（ms） | 0.086 | 0.092 | 0.081 | 0.089 |
| Cranelift のコンパイルと確定 `codegenUs`（ms） | 1.968 | 2.140 | 1.918 | 2.037 |
| 1 回目の実行 `executionUs`（ms） | 0.127 | 0.134 | 0.139 | 0.143 |
| 反復 1 回（ms、プロセスごとの 200 回の中央値） | 0.121 | 0.124 | — | — |
| 反復 1 回（ms、プロセスごとの 200 回の p95） | 0.126 | 0.147 | — | — |
| 参考: 既定の `shiki run` / `shiki test` のプロセス全体（ms） | 6.230 | 7.262 | 9.182 | 10.382 |

既定の経路とは壁時計時間だけを比べる。この入力は `@test` を含むため、
既定の `shiki run` も Phase 0 VM ではなく評価器で動く。この大きさでは
Cranelift のコンパイル（約 2 ms）が実行（約 0.13 ms）より支配的で、
1 回目の実行と再コンパイルなしの反復はほぼ同じ時間になる。プロセス全体の
残りは起動と終了（`shiki --version` だけで約 5 ms）が占める。`test` の
`processUs` には、テスト計画、報告、キャッシュへの失敗記録の書き込みも
含まれる。

## 再現

リポジトリのルートで次を実行する。

```sh
cargo test -p shiki-interpreter --test native_jit --test native_clif
cargo test -p shiki-cli --test jit
cargo build --release -p shiki-cli
python3 -B scripts/bench_jit.py --runs 41 --iterations 200 --json target/bench-jit.json
```

`native_jit` は評価器とのテスト結果の一致、深さ制限、拒否、循環の締め切りを
確かめる。`jit` は CLI の両コマンドについて、BOM・CRLF・日本語を含む
入力の `SHK-R001`、`SHK-R002`、`SHK-R005`、失敗した `assert` の終了コード、
テキストと JSON の診断（コード、メッセージ、UTF-8 バイト範囲、
バックトレース）がインタプリタとバイト単位で一致すること、実行前の
`SHK-B001`、経路の記録、計測値が有限で非負であることを確かめる。
CI は macOS と Windows でも `native_jit` と `jit` を実行する。
