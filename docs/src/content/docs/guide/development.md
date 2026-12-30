---
title: CLI で品質と実行を調べる
description: コードの点検、契約を含む API 文書の生成、ベンチマーク、デバッガー、構文解析のファズテストを試します。
---

## 測定値の処理を点検する

次の関数は測定器の出力に補正値を足します。`calibrate.shiki` に保存してください。

```shiki title="calibrate.shiki"
/// 測定値に整数の補正を加える。
pub fn correct(x: Int, offset: Int) -> Int
  requires x >= 0 && offset >= 0
  requires x <= Int.MAX - offset
  ensures result >= x
{
  x + offset
}

fn main() effects { Console } {
  let sample = 40
  println(correct(sample, 2))
}
```

```text title="実行結果"
42
```

```sh
shiki lint calibrate.shiki
shiki doc calibrate.shiki > api.md
shiki doc calibrate.shiki --format json
shiki explain SHK-T001
```

`lint` は未使用引数を `SHK-W001`、整形の差を `SHK-W002`、読まれないローカル変数を `SHK-W003`、再代入されない `let mut` を `SHK-W004`、使われない `import` を `SHK-W005`、どこからも呼ばれない `pub` でない関数を `SHK-W006`（`main` もテストもないファイルでは報告しません）、`return`・`break`・`continue`・`panic` の後の到達しないコードを `SHK-W007`、前の整数の範囲とリテラルがすべての値を覆うため到達しない `match` の腕（`v: U8` に対する `0..=255` の後の `_` など）を `SHK-W009`、`group_by_key` の結果をそのまま `Map` にして同じキーの前の組を失う式を `SHK-W010`、`let _ =` または文として結果を捨てた `Task.sleep` を `SHK-W012`、括弧が要る入れ子の前置 `await`（`await (await f()?).g()?` など）を `SHK-W013` で報告します。`import geo.{Point, Dir}` のように名前を選んだ import は、選んだ名前ごとに使われているかを調べます。`SHK-W003` は `let` のほか、`match` の腕・`let ... else`・`if let`・`for` のパターンと、タプルや構造体の分解で束縛した名前も対象です。`fn f((a, b): (Int, Int))` のように仮引数で分解した名前も、使われていないものだけを `SHK-W003` で報告します。警告は `check` と同じ `calibrate.shiki:2:11: warning[SHK-W001]: unused parameter offset` の形で標準エラーに出ます。ディレクトリを指定すると、パッケージなら `src/` と `tests/` のすべてのモジュール、`shiki.toml` のないディレクトリならその下のすべての `.shiki` ファイルを点検します。試しに本体を `x` に変えると、ここでは契約に `offset` が残っているため未使用にはなりません。契約も外すと警告が出ます。意図的に使わない引数や変数は名前を `_` で始めます。宣言の直前の行で `// shiki-allow SHK-W001 外部の呼び出し規約を維持するため` のように理由を書くと（`let` なら `let` の直前の行にそのコードで書きます）、JSON の `suppressed` で確認できます。理由のない `// shiki-allow SHK-W004` や、存在しないコードを書いた `// shiki-allow` は抑制せず、`SHK-W008` で報告します。JSON の各警告には `line`・`column` のほか、終わりの位置 `endLine`・`endColumn` とバイト位置 `span` が入ります。

`lint --fix` は整形に加えて、未使用の名前への `_` の付加、不要な `mut` の削除、未使用の `import` の削除、無言破棄された `Result` への `let _ = ` 付与、入れ子の前置 `await` から[後置の `.await`](../async/#後置の-await-でつなぐ) への書き換えを適用し、型検査後にファイルを書き換えます。`_` を付けた名前が同じ関数の中ですでに使われているときは、参照先が変わるおそれがあるので、警告だけを出して名前は変えません。また、マクロ展開などの合成スパン（`synthetic`）や構文変換を経た非厳密スパン（`transformed`）、UTF-8 文字境界外・オフセット不一致のスパンに対しては、ファイルを破損させないよう `--fix` を安全に拒否し、テキスト出力の `note[lint-fix-skipped]` または JSON 出力の `skippedFixes` で理由を報告します（同じファイル内の厳密な自筆スパンへの修正は安全に適用されます）。警告が残ると終了コードは 1 です。整形の差（`SHK-W002`）だけが残ったときは 0 です。CI で整形の差も失敗にするには `--deny-warnings` を付けるか、`shiki fmt --check` を使います。

パッケージの `shiki.toml` に `[lint]` セクションを書くと、ルールコード（`SHK-W001`〜`SHK-W013`）またはルール名（`unused_parameter`、`formatting`、`unused_variable`、`unused_mut`、`unused_import`、`dead_function`、`unreachable_code`、`invalid_allow`、`unreachable_arm`、`lost_groups`、`unused_result`、`discarded_sleep`、`nested_await`）ごとに重大度を設定できます。`"allow"` は診断を抑制し、`"warn"` は警告を表示しつつ終了コード 0 を維持し、`"deny"` はエラーとして終了コード 1 で失敗させます。`"allow"`・`"warn"`・`"deny"` 以外の値はマニフェストエラー（`SHK-I004`）になります。配布版 CLI（Stage 2）では `affine struct ... invariant`・`local` 非移動借用・`const N: Nat`・`dyn Generic[Int]` などの Phase 17 構文もそのまま `shiki lint` で検査できます（Stage 0 のみビルドでは `SHK-B002` で終了します）。

`doc` は配布版 CLI（Stage 2）の問い合わせ API を通じて `pub` の関数、構造体（`affine struct` や `invariant` を含む）、列挙型、トレイト（ジェネリックトレイトを含む）、エフェクト、型の別名、定数、再公開（`pub import`）、公開された型のメソッドについて `///` コメント、宣言、結果型、副作用、契約（`requires`・`ensures`・`invariant`）を Markdown または JSON に出力します。`pub` でない項目は含みません。`pub` でない型のメソッドや関連関数は、`pub fn` でも含みません。メソッドと `self` を取らない関連関数は `P.get`・`P.make` のように型の名前を付けて、構造体形式の列挙子は `Shape.Rect` のように列挙型の名前を付けて（JSON の `kind` は `variant`）出力します。構造体の宣言には `pub` のフィールドだけを書き、残りは `/* private fields */` にまとめます。JSON では各項目の `name`・`module`・`qualifiedName` がモジュールの数によらず同じ形です（[CLI リファレンス](../../reference/cli/#shiki-doc---format-json-の項目)）。関数が `functions`、型が `types`（不変条件がある構造体は `invariants` 付き）、定数が `constants`、定理が `theorems`、再公開が `reexports` に入ります。パッケージのディレクトリを指定すると `src/` のすべてのモジュールを `# Module` ごとにまとめます。型検査済みの関数は `typed`、カーネルで検査した定理は `kernel_checked`、公理に依存する定理は `assumed` です。Stage 0 のみビルドで Phase 17 構文を含むパッケージに `shiki doc` を実行すると `SHK-B002` で終了します。関数の事後条件を確かめるには [prove](../proof/) を使います。

## 途中の値を追う

```sh
shiki debug calibrate.shiki --interactive --break 12
shiki debug calibrate.shiki --steps 100 --format json
```

行番号は 1 から始まります。停止するのはその行の式を評価する直前です。対話モードで 12 行目に到達すると、11 行目で束縛した `sample` の値が表示されます（11 行目で止めると、まだ `sample` は束縛されていません）。ファイルの行数を超える行を指定すると `SHK-D002` で終了します。`s` は次の式、`c` は次の停止位置まで進み、`q` で終了します。行番号を省くと最初の式から確認できます。文字列や、配列・構造体などの複合値は先頭 120 文字まで表示されます。

JSON では、評価直前のファイル、行、バイト位置、呼び出しの深さ、ローカル変数を 1 行に 1 件ずつ出力します。配列とタプルは JSON の配列、構造体と `Map` はオブジェクト、列挙型は `{"Circle":[2]}` や `{"Dot":[]}` のような形です。長い値や深い値は途中で省き、省いた数を `{"@omitted":3}` と記録します。指定した行だけを記録するには `--break` を併用します。`--steps N` を付けると N ステップで止まり、最後に `{"event":"stopped","reason":"steps","steps":100}` を出力して終了コード 0 で終わります。付けないときの上限は 10,000 で、超えると `SHK-D001` で終了します。

## 実行時間を測る

```sh
shiki bench calibrate.shiki --iterations 30 --format json
```

型検査したプログラムを 1 回予備実行し、指定回数だけ `main` を繰り返して、最小値、中央値、最大値をナノ秒で返します。計測範囲はインタプリタでの実行です。読み込みと型検査は計測に含みません。`bench` と `debug` は既定の権限で実行し、プログラムの標準出力を捨てます。ファイルやネットワークの権限は追加しません。

## パーサーに変更を加えたとき

```sh
shiki fuzz calibrate.shiki --seed 42 --iterations 500 --format json
```

入力の文字を挿入・削除・置換し、構文エラーから復帰した後も構文木から元の文字列が復元できること、診断の位置が UTF-8 境界に収まることを確認します。変更後のコードは実行しません。構文エラーの件数が `rejected` です。同じ入力とシードで変異を再現できます。

## コンパイラーの中間表現を確かめる

インタプリタ本体へ手を入れる人向けの内部 API です。`shiki-interpreter` の `ir::verify` は
型付きの Core IR（[ADR 0258](https://github.com/ks250206/shiki-lang/blob/main/specification/0258-two-stage-typed-ir.md)）を
実行や出力の前に検査し、成功したときだけ `Verified` を返します。
未定義の値、支配されない使用、ブロック引数と辺の個数・型の不一致、
分岐条件や戻り値の型、Switch の重複や網羅漏れ、終端の欠落、入口への辺を
`(関数, ブロック, 命令)` の順に並べた `Violation` の一覧で報告します。

`ir::dump_core` は同じプログラムから毎回同じ文字列を作ります。1 行目は形式の版です。

```text
  b1 @2:50..70
    v4: Int = checked_add v1, v2 [trap] @2:59..64
    jump b3(v4) @2:66..67
```

`[trap]` は失敗し得る命令、`@2:59..64` はソースファイル 2 のバイト範囲です。
形式の詳細は [ADR 0261](https://github.com/ks250206/shiki-lang/blob/main/specification/0261-core-ir-verifier-and-deterministic-dump.md) を参照してください。
CLI からは `shiki build app.shiki --target core-ir` で、Core の範囲に収まるプログラムの同じダンプを実行せずに出力できます（[ADR 0263](https://github.com/ks250206/shiki-lang/blob/main/specification/0263-executing-verified-core-ir-on-phase0-vm.md)）。

エディターから呼び出す機能は [言語サーバー](../lsp/)、依存関係の更新は [パッケージ配布](../distribution/) を参照してください。

## 関数ごとの実行時間を比較する

引数なしで Unit を返す関数に `@bench` を付けます。`--filter TEXT` は修飾名の部分一致です。入力と結果を `bench.black_box` に通して、定数畳み込みや未使用の計算の削除を抑えます。

例を `main.shiki` に保存し、最初のコマンドで基準値を記録します。関数を変更したら同じマシンで比較し、ターゲットごとに中央値の変化を確認します。ばらつきが大きい場合は再計測します。最後のコマンドは反復回数を固定する例です。

```shiki
import std.bench

@bench fn lookup() {
  let x = bench.black_box(41)
  let _ = bench.black_box(x + 1)
}
```

```sh
shiki bench main.shiki --filter lookup --target interpreter,jit --format json > base.json
shiki bench main.shiki --target interpreter,jit --baseline base.json
shiki bench main.shiki --target native --warmup 5 --iterations 100
shiki bench benchmarks/gpu/mlp.shiki --target gpu
shiki bench benchmarks/gpu/chain.shiki --target cpu,gpu --format json
```

v0.8.0 の `cpu` は CPU 上の Core VM を指定します。GPU 対応の Stage 2 CLI では `gpu` と `cpu,gpu` をオフラインで測定できます。結果を `bench.black_box` に渡すだけでも、各反復の終了時に GPU の完了を待ちます。`SHIKI_OPT_DISABLE=tensor_fusion` で融合を無効化できます。比較には全対象が扱えるコードを使ってください。GPU アダプタがなければ `SHK-B002` を返します。

Stage 1/2 は既定で native を同一プロセス内で反復します。単体の Stage では native、cpu、gpu、cpu と gpu の比較以外に Rust 版 `shiki` を隣に置くか、`SHIKI_BENCH_DRIVER` にそのパスを設定します。

### Native の割り当て回数とコピー量を検査する

Stage 2 版の CLI で、同期・単一スレッドの関数を検査できます。次の例を `scalar.shiki` に保存します。上限は片方だけでも指定できます。

- `allocs` は新しい所有オブジェクトのヘッダーごとに 1 回と数えます。本体の領域を別に確保しても 1 回です。HAMT の表とノードは各 1 回です。`realloc` による既存領域の拡張、参照の保持、フレームや作業領域の確保、`Map` の順序索引と文字列のランク索引の作成は含めません。
- `copy_bytes` はランタイムの明示的なバッファ転送のバイト数です。文字列の生成と拡張、整形・ソート用バッファの転送、ネットワーク境界での引数のバイト列化と結果の複製を含みます。配列の範囲実体化・更新・追加・平坦化、HAMT ノードの複製は転送先の幅で数えます。共有解除のコピーは二重に数えません。`StrFromBytes` と `DensePack` は書き出す 1 バイトにつき 1、既存のバイト配列を共有するときは 0 です。
- SIMD のロード・ストアでパックされた数値配列に複製するときは転送先のレーン幅で数えます。通常の Slot 間の SIMD 転送とスカラーの書き込みは含めません。新しい配列に引き継ぐ未変更の要素は転送先幅（Slot なら 48 バイト）で数えます。
- `Map` のキー・値の列挙と `std.data` の列の抽出・詰め替えは要素の複製に含めません。順序索引のソートなどのバッファ転送は別途数えます。`realloc` 内部の移動、ゼロ初期化、ビット変換、通常の Slot 代入、ソート・反転や数値演算の結果生成、ホスト・プロバイダ・外部ライブラリ内部の転送は対象外です。

```shiki stage2
@bench
@budget(allocs = 0, copy_bytes = 0)
fn scalar() { assert 6 * 7 == 42 }
```

```sh
shiki bench scalar.shiki --target native --check-budget
shiki bench scalar.shiki --target native --check-budget --json
```

`--check-budget` はウォームアップ、自動反復数の決定、時間計測の後に、カウンターを毎回リセットして関数をさらに 10 回呼びます。繰り返し使える固定入力を用意してください。各指標について 1 回分の最大値と、その値を記録した回を表示します。上限と同じなら合格し、1 回でも 1 バイトでも超えると終了コード 1 を返します。フラグを省くと時間だけを測ります。`@no_alloc` の静的検査は独立して行います。

## 使用中のコンパイラを確認する

配布版の `shiki` は単一の実行ファイルに Stage 2 を組み込みます。`shiki doctor --format=json` または `shiki abi` の `primaryPipeline` で確認できます。通常の Cargo ビルドでは Stage 0 を使います。復旧時は `shiki --frontend stage0 check app.shiki` または `SHIKI_FRONTEND=stage0` を指定します。開発時は `SHIKI_STAGE2_BIN` で信頼できる外部 Stage 2 を選べます。

Stage 2 がソースを検査した後、既定のインタープリター実行、パイプライン指定と記録、ポリシー、監視、厳密な証明、言語バインディング、拡張ランタイムは Rust の Host Bridge が担当します。この経路では Rust 側でも再検査することがあります。パッケージ編集、ノートブック、環境確認はホストが直接処理します。単体の Stage 2 は既定でネイティブ実行します。

### 凍結したブートストラップ種を更新する

1. ブートストラップを阻む不具合、または明示的に種を更新する理由を記録します。新しい言語機能は `compiler/*.shiki` に実装します。
2. Rust の変更を必要最小限に絞り、`python3 scripts/check_stage0_freeze.py --refresh` を実行して `specification/stage0-seed.json` の SHA-256 差分を確認します。
3. `python3 -B scripts/test_stage0_freeze.py`、`python3 scripts/check_stage0_freeze.py`、`python3 scripts/selfhost_bootstrap.py --release` を実行します。全段の適合試験、バイト一致、配布候補の動作を確認し、コードとマニフェストを一緒にコミットします。

[ADR 0310](https://github.com/ks250206/shiki-lang/blob/main/specification/0310-stage2-primary-pipeline-and-frozen-stage0-seed.md)
