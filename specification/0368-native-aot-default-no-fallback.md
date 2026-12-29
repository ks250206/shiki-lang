# ADR 0368 — 既定の Native ビルドを機械語だけにする

- **状態** 採択
- **日付** 2026-12-23
- **対象** [#591](https://github.com/ks250206/shiki-lang/issues/591)（Phase 13.4、[#582](https://github.com/ks250206/shiki-lang/issues/582)）
- **改訂する ADR** [0314](0314-zero-runtime-cargo-rustc-build-pipeline.md) のうち、Native の `auto` が実行系の同梱に切り替わる規則。[0362](0362-native-basic-operations.md) のうち、`Map`・`Set` のキーの順序

## 背景

`shiki build --target native` の `auto` は、Stage 2 が変換できないプログラムを、インタプリタとソース本文を
まとめた実行ファイルにしていた。ビルドは成功し、標準出力にも標準エラーにも何も出ない。速度、大きさ、
配布物にソースが入ることのどれもが、利用者の知らないうちに変わる。

例えば、次のプログラムは変更前（`a76c152b`）の既定のビルドで終了コード 0 になり、同梱した実行ファイルを作った。

```shiki
fn main() effects { Console } {
  let x: I128 = 5i128
  println(x)
}
```

```text
$ SHIKI_PIPELINE_TRACE=routes.jsonl shiki build wide.shiki --target native; echo $?
0
$ cat routes.jsonl
{…"actualRoute":"legacy_fallback","fallbackReason":"core_unsupported"…}
```

## 決定

### 経路

| 指定 | 変換できるとき | 変換できないとき |
| --- | --- | --- |
| `auto`（既定） | Stage 2 の Core IR から機械語 | 位置付きの `SHK-B001`。ファイルを書かない |
| `core` | 同上 | 同上 |
| `legacy` | インタプリタを同梱し、警告 `SHK-B007` を出す | 同左 |

- `auto` と `core` の違いは、記録に残る `requested` と、拒否したときに添える案内だけである。同じ入力からは同じ機械語ができる。
- 変更後の経路は、必ず `frontend=stage2` と、`actualRoute` の `core` か `unsupported` になる。Native で `legacy_fallback` を記録する正常な経路はない。
- `--target wasm`（Preview 1）の `auto` は変えない。`bundle.rs`、`shiki.wasm` の同梱、`shiki run`、`shiki test`、`shiki prove` も変えない。

### 利用者の誤りと未対応の区別

Stage 2 が `SHK-B001` で止まったとき、原因が未対応の機能とは限らない。Stage 2 の検査器がまだ見つけない
誤りを、変換の途中で踏んだだけかもしれない。そこで `auto` は、`SHK-B001` のときに限り、同じソースを
Stage 0 の検査器にも掛ける。Stage 0 が誤りを見つければ、`shiki check` と同じ診断を出す。見つけなければ
Stage 2 の `SHK-B001` をそのまま出す。どちらの場合もファイルは書かない。

Stage 2 が最後まで変換したプログラムを、もう一度検査することはない。

プレリュードを足した 2 度目の変換も `SHK-B001` で止まり、最初の理由がプレリュードの不足でなければ、最初の
`SHK-B001` を出す。2 度目が不正な Core IR を作ったとき（`SHK-B006`）は、コンパイラの誤りなので隠さない。

失敗したビルドは、`-o` の場所に以前からあるファイルを変えない。

### 非推奨の `--pipeline legacy`

`legacy` は 1 回の版の間だけ残す。`--pipeline legacy` と `SHIKI_PIPELINE=legacy` のどちらでも、
Native ビルドのたびに警告 `SHK-B007` を標準エラーに出し、移行の方法を示す。終了コードは変えない。
実装の削除は別の Issue で行う。

### 役割の分担

| コマンド | 実行の方法 | 用途 |
| --- | --- | --- |
| `shiki run`・`shiki test` | 参照実装のインタプリタ | 開発、`@test`、動作の基準 |
| `shiki prove` | Z3 と証明検査器 | 証明。実行ファイルは作らない |
| `shiki build --target native` | Stage 2 → Core IR → Cranelift | 配布 |

`SHK-B001` になるプログラムも `shiki run` では動く。証明が通ることと、実行ファイルができることは別であり、
検査でも別々に数える。

## トレイトの既定の本体と包括実装

Stage 2 は式の型をソース上の位置で引くため、1 つの本体を複数の実体に使えない。Native ビルドでは、
`parser.instantiated` が次の 2 つについて実装ごとの写しを作る。

- 型引数を持つトレイトの既定メソッド。継承する `impl` ごとに 1 つ。
- `impl[T: Bound] Trait for T` のような包括実装。境界を満たす具体的な型ごとに 1 つ。明示した実装と衝突するときは作らない。

写しは元のソースの後ろに足すので、元の位置は変わらない。写しの前には目印の行を置き、元の実装と、写しの各部分が
元のソースのどのバイト範囲に当たるかを書く。型引数を置き換えた部分と補った部分も区別して書くので、置き換えで
行の長さが変わっても、1 行に書いた本体でも、診断と Core IR の位置は元の行と列に戻る。利用者が写しを見ることはない。

写しは構文の検査より先に作る。`impl[T:] B for T` のように境界が欠けた実装は写さず、構文の誤りとして報告させる。

`Map` と `Set` のキーは、列挙型ならバリアント名、構造体ならフィールド名の順で比べる。評価器と同じ順になる。

## 標準トレイトと値

既定のビルドで動かないと困る基本の操作のうち、残っていたものを Stage 2 に足した。

- `Iterator`・`IntoIterator`・`Index`・`Error`・`Parse` を実装した利用者の型。`for`、`zip`、`x[i]`、`source()`、`text.parse[T]()` から使える。
- `@derive(Hash)` の `hash()`。評価器と同じ正規形の文字列から、同じ値を作る。
- `F16`・`BF16` の表示。Core では `F64` なので、これまでは `50000.0.to_f16()` を `49984` と表示していた。その幅で元に戻る最短の 10 進数にする。
- 変換できない理由の文面にかかわらず、`SHK-B001` を出す前に必ずプレリュードを足して変換し直す。これまでは `"42".parse[Int]()` だけのプログラムを拒否していた。

## 検証

`scripts/native_aot.py` が、入力ごとに `--pipeline core` と既定の `auto` でビルドし、経路、終了コード、
標準出力、標準エラー、診断の位置を JSON に残す。記録には対象の SHA、実行したコマンド、入力の SHA-256 が入る。

```sh
cargo build --release --locked -p shiki-cli -p shiki-providers -p shiki-host-providers
export SHIKI_STAGE2_BIN=$PWD/target/selfhost-bootstrap/standalone/stage2 SHIKI_DATA_THREADS=2
python3 -B scripts/native_aot.py --jobs 4
# 外部のプログラムを加えるとき
python3 -B scripts/native_aot.py --jobs 4 --external PATH/TO/benchmarks-shiki
```

次のどれかがあれば失敗する。

- 経路の記録がない。`actualRoute` が `legacy_fallback` である。`frontend` が `stage2` でない。経路がなくてよいのは、経路を選ぶ前に見つけた利用者の誤りだけである。
- 成功したビルドの報告が、できたファイルの SHA-256 や、検査した機械のターゲットと合わない。ファイルが空である。
- 拒否したのにファイルができた。`SHK-B001` に位置がない。`core` と `auto` で、未対応の機能か位置が違う。
- ビルド、評価器、実行ファイルのどれかが、シグナル、パニック、時間切れで終わった。両方が同じように落ちても合格にしない。
- 評価器の結果が基準にならない。例えば、停止を確かめる入力が、位置付きの実行時の診断で終わらない。
- 1 つの実行で多くの項目を調べる LangArena では、終了コードか最後の集計が正しくなければ、50 項目すべてを失敗とする。
- 証明では、名前を挙げた関数が証明できない。`overflow.shiki` では、決まった位置の桁あふれと、その反例 `x = 9223372036854775807` 以外の理由で失敗した。
- 入力の記録が欠けている、または重複している。検査する入力が 1 つもない。
- `scripts/native_coverage.json` と `scripts/native_aot.json` にない失敗がある。逆に、表にある失敗が直っている。

`core` と `auto` の実行ファイルが 1 バイトでも違えば、両方を実行してそれぞれの出力を調べる。プロバイダーを
リンクすると、macOS では記号表に一時ディレクトリーのパスが残り、その分だけ違う。機械語は同じである。

初めの 5 つは、表に載せても許されない。JSON の表に同じキーが 2 回あれば、それも誤りにする。ターゲットと
ファイルの SHA-256 は機械ごとに違うので、表には書かず、できたファイルと直接比べる。

表にある未対応は、合格に数えない。CI は Stage 2 のジョブで、この検査を証明も含めて 4 つに分けて実行し、
最後に `--combine` で、4 つの記録を合わせると入力の全体（1,004 件）になることを確かめる。`benchmarks-shiki` の
外部プログラムと VerifyThis は別のリポジトリにあるため、CI では実行しない。`--external` を付けて手元で確かめる。

### 標準モジュールの数

#591 は 112 個と書いているが、112 個だったコミットはない。`crates/shiki-syntax/std/` の `.shiki` は、
107 個から 109 個（`fdc6e52f`）、110 個（`87e78e75`）、123 個（`d3b86853`）と増えた。このほかに
フォントのライセンス文が 1 つある。検査はディレクトリーを直接読み、対応する入力がないモジュールが
あれば失敗する。入力は、そのモジュールの関数か型を実際に使うものに限る。

### 結果

`eeae264e` に [#591](https://github.com/ks250206/shiki-lang/issues/591) のレビューへの修正を加えた作業木を、
1 回だけ作った Stage 2（SHA-256 `4c1a12e5…`、Core の実体 3,676 個で上限は 8,192 個、macOS arm64）で検査した。
CI と同じ 4 つの分割と `--combine`、それに `--external` の実行を合わせた 1,027 件の記録のうち、問題は 0 件、
`legacy_fallback` は 0 件だった。

| 入力 | 合格 | 未対応として記録 | 内訳 |
| --- | ---: | ---: | --- |
| 標準モジュール | 123 | 0 | 123 個すべて。通常のプログラム 122、停止を確かめるもの 1 |
| ガイドの例 | 346 | 37 | このほかに、`main` のない断片など、検査だけのもの 63 |
| 適合テスト | 124 | 21 | |
| 実行時の停止 | 147 | 0 | 終了コードと診断の位置を評価器と比べる |
| 意図した診断 | 79 | 7 | 実行ファイルを作らないことが合格の条件 |
| 証明 | 8 | 0 | `prove` の結果。VerifyThis の 6 問を含む |
| 証明の入力の実行ファイル | 7 | 0 | 証明とは別に数える。VerifyThis の 6 問を含む |
| LangArena | 50 | 0 | 1 つの実行プログラムの 50 項目 |
| 外部プログラム | 11 | 0 | `benchmarks-shiki` の `5c9e6c6` |
| TechEmpower | 4 | 0 | 4 種類の応答 |

`auto` の経路は `core` が 817 件、`unsupported` が 57 件だった。残りの 81 件は、変換の前に利用者の誤りを報告した。

変更前の `a76c152b` では、ガイドと適合テストのうち 95 件が表に載っていた。このうち 92 件は `core` が
拒否し、`auto` では評価器を同梱する対象だった。変更後は 58 件に減り、拒否する 57 件はどれも `SHK-B001` で止まる。

## 比較

2026-12-24、macOS arm64、Go 1.27.5、CPython 3.14.0。計測中、同じ機械で別の作業のテストが動いていた。
そのため絶対値には余裕を見る必要がある。同じ表の中の比較には使える。

### 大きさ・起動・ビルド

`fn main() effects { Console } { println("Hello") }` と、同じことをする Go・Python のプログラムを比べた。
時間は中央値で、括弧の中は最小値。起動は 200 回、ビルドは 10 回測った。

| | 大きさ | 起動 | ビルド（キャッシュなし） |
| --- | ---: | ---: | ---: |
| 既定（機械語） | 336,936 B | 2.5 ms（2.3） | 1,447 ms（1,386） |
| `--pipeline legacy` | 64,444,160 B | 5.9 ms（4.4） | 373 ms（360） |
| Go | 2,429,714 B | 4.7 ms（3.4） | 171 ms（166） |
| CPython | — | 22.8 ms（18.4） | — |
| `shiki run`（Stage 0） | — | 6.8 ms（4.8） | — |

既定のビルドは、同梱の約 4 倍の時間がかかる。同梱は変換をせず、ソースを実行系に付けるだけだからである。
Go の値は標準ライブラリがビルド済みのときのもので、すべて作り直すと 2,382 ms かかる。

```sh
export SHIKI_STAGE2_BIN=$PWD/target/selfhost-bootstrap/standalone/stage2 SHIKI_NO_CACHE=1 SHIKI_DATA_THREADS=2
shiki build hello.shiki --target native -o hello-aot
shiki build hello.shiki --target native --pipeline legacy -o hello-legacy
go build -o hello-go hello.go
wc -c hello-aot hello-legacy hello-go
hyperfine -N --warmup 20 --runs 200 ./hello-aot ./hello-legacy ./hello-go "python3 hello.py" "shiki run hello.shiki --frontend stage0"
hyperfine -N --warmup 1 --runs 10 "shiki build hello.shiki --target native -o b1" "shiki build hello.shiki --target native --pipeline legacy -o b2"
```

### 実行時間

LangArena と外部の 11 プログラムを、1 回の準備のあと 3 回ずつ測った。単位は ms、値は中央値。
出力はどの実装も期待値と一致した。LangArena の Go と Python は、参照元を用意しなかったので測っていない。

| プログラム | 既定（機械語） | `legacy` | Go | CPython |
| --- | ---: | ---: | ---: | ---: |
| langarena/main | 824.4 | 1,473.7 | — | — |
| wasm/wasm_micro | 139.3 | 491.2 | 36.5 | 979.5 |
| scimark/scimark | 16,939.5 | 14,384.7 | 13,422.8 | 14,868.8 |
| scimark/julia_micro | 212.2 | 778.4 | 56.3 | 2,020.7 |
| adbench/adbench | 26.5 | 56.4 | 10.1 | 82.8 |
| clbg/pidigits | 4,752.2 | 2,167.5 | 922.5 | 4,642.4 |
| clbg/fasta | 36.7 | 66.5 | 11.7 | 76.4 |
| clbg/reverse_complement | 59.8 | 85.9 | 12.9 | 78.3 |
| clbg/k_nucleotide | 468.2 | 549.1 | 29.0 | 109.4 |
| clbg/regex_redux | 26.2 | 44.6 | 93.8 | 94.0 |
| db-benchmark/db_benchmark | 856.6 | 2,550.0 | 200.2 | 1,564.9 |
| 1brc/onebrc | 107.2 | 72.7 | 10.9 | 48.8 |

12 個のうち 9 個は同梱より速い。`scimark`・`pidigits`・`onebrc` は同梱より遅い。この 3 つは変更前の `auto` でも
Stage 2 の経路を通っていたので、この ADR による後退ではない。改善は別の Issue で扱う。

```sh
SHIKI_DATA_THREADS=2 python3 -B scripts/bench_external.py --external PATH/TO/benchmarks-shiki --stage0 --warmup 1 --iterations 3 --json report.json
```

## 未対応の範囲

次の機能を使うと、既定の Native ビルドは `SHK-B001` で止まる。どれも `shiki run` では動く。
入力ごとの位置と理由は `scripts/native_coverage.json` にある。

| 分野 | 未対応のもの |
| --- | --- |
| 整数 | `I128`・`U128` |
| データの配置 | `Vector`・`Soa`・`Simd`・`GcHeap`・`EnumSet`・`EnumMap` |
| テンソル | `Tensor.map`・`tanh`・`exp`・`softmax`、行ごとの集約（`row_sum`・`row_mean`・`row_max`）、`solve`・`inverse`・`eigh`・`svd`、CSV の読み書き |
| 自動微分 | テンソル演算を含む関数の微分、`second_derivative`、`stop_gradient`、微分の入れ子（後に #918・#988 で対応） |
| エフェクト | ホスト操作の差し替え（`Console.capture`・`Console.handle`・`Fs.handle_read`・`Http.handle`・`Db.handle`・`Random.handle`）、`await` を囲むハンドラー |
| 非同期 | `dyn` を通した非同期メソッドの呼び出し、HTTP サーバー、`Fs.lines` |
| ライブラリ | `Plot.paper` と `coordinates`、`std.cli.parse`、`Bytes.utf8` の直接の呼び出し |
| その他 | リテラルでない書式文字列、同じトレイトの 2 つの実体を求める境界の関連型 |

検査器の違いも残る。`tests/compile-fail` の 86 件のうち 79 件は、既定の Native ビルドでも同じ診断になる。
残る 7 件は `scripts/native_aot.json` の `gaps` に記録した。

- 誤りを見つけず、ビルドが成功する: `builtin_trait_indistinct`、`derive_ord_float`、`discarded_push`、`no_alloc_callee`、`no_alloc_concat`。Stage 2 が最後まで変換するので、Stage 0 の検査は動かない。`shiki check` は 5 件とも報告する。
- 診断が違う: `hole`、`unknown_label`。どちらもビルドは止まる。

**追記（v0.11.0、#718、[ADR 0389](0389-requires-stage2-routing-and-diagnostics.md)）**: `discarded_push`、`no_alloc_callee`、`no_alloc_concat`、`hole` は Stage 2 も同じ診断を出すようになり、`gaps` から外した。残りは `builtin_trait_indistinct`、`derive_ord_float`、`unknown_label` の 3 件で、86 件のうち 83 件が一致する。`@describe` のテストグループを使う文書の例（`guide/contracts.md`）も Stage 2 の検査を通るので、`scripts/native_coverage.json` から外した。

この検査の対象の外でも、Stage 2 の次の違いを見つけた。どれも変更前からあり、この ADR では直さない。

- `0.1f16`・`2.0bf16` のリテラルを変換できない（`to_f16()` は使える）。
- `3 == 3 == 3` のような比較の連鎖、括弧で囲んだ関数型、`use n <- await …` を構文または型の誤りにする。
- 型引数を持つトレイトの既定の本体が `self.name()` と呼び、その型に `name` を持つ実装が 2 つ以上あると、写しの中では呼び先が決まらず、正しいプログラムでも `SHK-T007` で止まる。同じトレイトの `Get[Int]` と `Get[String]` を 1 つの型に実装した場合も同じである。

## 見送った案

- **警告を出して同梱を続ける。** 警告は CI のログに埋もれ、配布物にソースとインタプリタが入ることは変わらない。
- **Stage 0 の検査を必ず先に行う。** 正しいプログラムのビルドも遅くなる。`SHK-B001` のときだけなら、成功するビルドの時間は変わらない。
- **`bundle.rs` をすぐに消す。** 書き換えの時間がなくなる。Preview 1 の同梱も同じ実装を使う。
