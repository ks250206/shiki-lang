# ADR 0230 — Cargo の依存を使うプログラムも、依存の組ごとの実行時のライブラリにリンクする

採用。[ADR 0220](0220-optimized-runtime-library.md) の実行時のライブラリを、Cargo の依存を使うプログラム（ファイル、OS の乱数、環境変数、TOML・YAML・正規表現・バイナリデータなど）に広げる。出力、実行時エラーのコード・メッセージ・位置、終了コード、呼び出しと値の深さの上限、ファイルなどの権限の扱い（[ADR 0183](0183-aot-files-and-task-handlers.md)・[ADR 0188](0188-aot-random-bytes-and-uuid.md)・[ADR 0209](0209-native-cli-and-environment.md)）は変えない。

## 背景

ADR 0220 は、Cargo の機能を使うプログラムを対象外にした。そのようなプログラムは従来どおり、実行時とプログラムを 1 つのクレートとして `cargo rustc --frozen` で最適化なしにビルドし、変更のないビルドを省く記録（`native-v1`）も使わない。

ファイルを読むプログラムはすべてこの経路になる。LangArena（`benchmarks/langarena`、`files`・`binary`・`pattern` を使う）の `main.shiki` は、ネイティブのビルドが毎回 15〜25 秒かかり、`test.js` の計測した時間は 12〜13 秒で、インタプリタ（5〜6 秒）より遅かった。

## 決定

### ライブラリの内容とビルド

- ライブラリは、ターゲットと、プログラムの Cargo の機能の組（`runtime_features` の整列した一覧）ごとに 1 つ作る。内容は、ADR 0220 のライブラリの内容に、それらの機能の標準モジュールと、`files`・`entropy`・`environment` の実行時を加えたものである（`compress` は `sciformat` も含む）。機能のないライブラリは ADR 0220 と同じである。
- 機能のあるライブラリは、CLI に同梱した `Cargo.toml` と `Cargo.lock` から、プログラムの `[[bin]]` を `[lib]`（`shiki_runtime`、`runtime.rs`）に置き換えたマニフェストを作り、`[profile.release]` を `opt-level = 2`・`overflow-checks = true`・`panic = "abort"`・`debug = 0` にして、`cargo rustc --frozen --release --lib --target <ターゲット> --features <機能>` でビルドする（`--message-format=json-render-diagnostics` を付ける）。依存は 1 つのクレートのビルドと同じく `shiki runtime fetch` で用意したものだけを使い、ネットワークを使わない。
- ビルドが終わったら、Cargo の `compiler-artifact` メッセージが名指すファイルから、`libshiki_runtime.rlib` と、ターゲットの依存の rlib とホストの手続きマクロのライブラリを取り、依存を `<キー>/deps/`（`0700`）に置き、それぞれの SHA-256 と名前を `<キー>/deps.sha256` に 1 行ずつ書く。プログラムの部分は、照合したライブラリと依存の写しに `--extern shiki_runtime=...` と `-L dependency=...` を付けてコンパイルする。
- キーは ADR 0220 のキーに、機能の一覧、同梱の `Cargo.toml` と `Cargo.lock`、`cargo -V` の出力、環境変数 `CARGO_HOME`・`CARGO_ENCODED_RUSTFLAGS`・`CARGO_BUILD_RUSTFLAGS` を加えたものである。
- 依存がまだ用意されていないとき（`shiki runtime fetch` の前）は、Cargo はどの依存もコンパイルせずに失敗する。このときは `<キー>.failed` を書かず、従来どおり 1 つのクレートのビルドに戻って `SHK-B002` を返す。（依存をコンパイルしたかどうかは `compiler-artifact` メッセージで判断する。Cargo 1.100 から依存は `release/deps` ではなくパッケージごとのディレクトリに置かれるので、置き場所には頼らない。）依存をコンパイルした後で失敗したときは、ADR 0220 と同じく `<キー>.failed` を書き、24 時間は再び試みない。
- プログラムの部分がライブラリとリンクできなかったときも 1 つのクレートのビルドに戻る。このときは `rustc` のメッセージを `<キー>.unlinked` に残し（ビルドは表示しない）、次にリンクできたときに消す。ライブラリを整理するときは、その記録も消す。原因を調べるための記録で、次のビルドはこれを見ずにリンクを試みる。
- ロック、一時ディレクトリ、名前の変更による配置、古いライブラリの削除（ほかの版・ツールチェーン・ターゲット・機能の組のライブラリを新しい順に 8 個まで残す）は ADR 0220 と同じである。

### 信頼の境界

ADR 0220 の条件に次を加える。

- `deps` が `0700` で現在のユーザーが所有するディレクトリで、`deps.sha256` が通常のファイルである。
- `deps.sha256` の各行の名前は、`/`・`\` を含まず `.` で始まらないファイル名で、そのファイルが通常のファイルであり、内容の SHA-256 が行の値と一致する。照合は使うたびに行い、照合したバイト列をビルドの一時ディレクトリに書き出して `rustc` に渡す。

条件を満たさないときの扱いは ADR 0220 と同じで、ビルドを失敗させず、1 つのクレートのビルドに戻るか、ライブラリを作り直す。

### 公開する項目

プログラムの部分が名前で呼ぶ項目を、ADR 0220 と同じくソースで `pub` にする。各標準モジュールの `call`、`std.exact` の `binary`、ファイル・乱数・環境変数の実行時のモジュール（`host`・`entropy`・`environment`）と、その `grant`・`release`・`io`・`fs`・`random`・`host` である。インタプリタではこれらのモジュール自体が非公開なので、公開範囲は変わらない。

### 変更のないビルドを省く

- Cargo の機能を使うネイティブのプログラムも、ライブラリにリンクしたビルドは、機能のないプログラムと同じく `native-v1` の記録を残し、変更のないビルドを省く。記録のキーの最適化の引数は、プログラムの部分の引数（[ADR 0231](0231-full-runtime-scalar-code.md)）にする。
- ライブラリにリンクできずに 1 つのクレートでビルドしたときは、機能の有無によらず記録を残さない。次のビルドでライブラリにリンクできるようになったときに、遅い 1 つのクレートのビルドを使い続けないためである。

### 検討した案

- すべての機能を含む 1 つのライブラリ。ライブラリの組は 1 つで済むが、正規表現だけを使うプログラムの最初のビルドでも、画像・暗号・日付などすべての依存をビルドすることになる。
- 1 つのクレートのビルドの最適化レベルを上げる。依存と実行時を毎回最適化するので、ビルドが長くなる（ADR 0156）。

## 計測

LangArena の `main.shiki`（`files`・`binary`・`pattern`）の `shiki build --target native` の壁時計時間（4 コアの共有の計算機）。プログラムの部分は [ADR 0231](0231-full-runtime-scalar-code.md) のコードを `-Copt-level=1` でコンパイルする。

| | 変更前（1 つのクレート） | 変更後 |
| --- | ---: | ---: |
| 最初のビルド（ライブラリを作る） | 15〜25 秒 | 38 秒 |
| プログラムを変えたビルド | 15〜25 秒 | 8.9〜10.0 秒 |
| 変更のないビルド | 15〜25 秒 | 0.11 秒 |

変更前は記録を使わないので、変更のないビルドも毎回 Cargo でビルドしていた。ライブラリと依存はビルドの記録のディレクトリで 64 MB だった。実行時間は ADR 0231 の計測にある。

## 影響

- Cargo の依存を使うプログラムの、組ごとの最初のビルドは、依存を最適化してビルドするので、1 つのクレートのビルドより長くなる。2 回目以降はプログラムの部分だけをコンパイルし、変更がなければビルドを省く。
- ビルドの記録のディレクトリに、機能の組ごとにライブラリと依存を置く（`files`・`binary`・`pattern` で約 64 MB、最大 8 個）。
- `cargo` を更新するとライブラリを作り直す。

## 試験

- `crates/shiki-cli/tests/backends.rs` の `native_programs_with_cargo_features_link_their_runtime_library`（Unix、`shiki runtime fetch` の依存と `rustc` が要るので `#[ignore]`、CI の `backends` で実行）は、環境変数を使うプログラムで次を確かめる。最初のビルドで Cargo がライブラリを作り、プログラムの部分が `rustc` でリンクすること。出力がインタプリタと 1 つのクレートのビルドと一致すること。`deps` が `0700` で、`deps.sha256` の値が各ファイルの SHA-256 と一致すること。変更のないビルドがコンパイラを呼ばず、変更したプログラムはライブラリを作り直さずにリンクすること。依存の内容を書き換えると、失敗の記録があれば 1 つのクレートでビルドし、なければライブラリを作り直すこと。
- `crates/shiki-interpreter/tests/runtime_library.rs` の `generated_code_can_reach_the_standard_entry_points_of_the_runtime_library` は、すべての依存を含むライブラリで、生成したコードが呼ぶ標準モジュールの入口（`call`、`std.exact` の `binary` と `compare`、`std.formats` の `convert`）が `pub` であることを確かめる。プログラムの部分は別のクレートからこれらを呼ぶので、`pub(crate)` の入口はリンクを失敗させ、ビルドは知らせずに最適化しない 1 つのクレートに戻る。`std.serde` の `call` と `std.exact` の `compare` がこの状態で、`std.serde.parse_json` を使う LangArena は test.js で 6.2 秒かかった（直した後は 1.4 秒）。
- `missing_dependencies_give_an_offline_diagnostic` は、依存のない `CARGO_HOME` で従来どおり `SHK-B002` を返すことを確かめる（キーが `CARGO_HOME` を含むので、ほかの `CARGO_HOME` で作ったライブラリは使わない）。
