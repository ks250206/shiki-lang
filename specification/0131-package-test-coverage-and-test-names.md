# ADR 0131 — パッケージの検査とテストは src/ のすべてのモジュールを対象にし、テスト名と出力、成果物の置き場所をそろえる

採用。対象は `shiki check`・`shiki test` のパッケージとディレクトリの扱い、テスト名、テストの出力、JUnit XML、`--failed` の記録、パッケージの `shiki build` の出力先と `shiki new` が作るファイル、TypeScript の型宣言。言語の構文、型検査、実行時の意味は変えない。

```text
my-lib/
  shiki.toml
  src/lib.shiki          # import しない
  src/util/other.shiki   # @test fn counts() { ... }
tests/account/deposit.shiki  # @describe("account") { @test(cases = [...]) fn keeps_balance ... }
```

```text title="実行結果"
$ shiki check            # my-lib で実行
src/util/other.shiki:1:20: error[SHK-T001]: expected Int, found String
$ shiki test tests/account/deposit.shiki
1 test(s) passed, 1 failed: account/keeps_balance[1]
$ shiki test tests
1 test(s) passed, 1 failed: account.deposit.account/keeps_balance[1]
```

## 背景

- パッケージの `shiki check` と `shiki test` はエントリー（`src/main.shiki`、なければ `src/lib.shiki`）から `import` でたどれるモジュールだけを読み込んでいた。まだどこからも使っていないモジュールの型の誤りや `@test` は、`shiki check` が成功し `shiki test` が数えないまま見落とされた（#209）。
- テスト名は `グループ/モジュール.関数` の順に組み立てていたため、同じテストがファイル指定では `account/keeps_balance[1]`、ディレクトリ指定では `account/account.deposit.keeps_balance[1]` になった。ファイル指定で使える `--filter account/keeps` がディレクトリ指定では一致せず、JUnit の `classname` はファイル名とグループ（`deposit.account`）、`name` はモジュール付きの関数名で、どちらとも食い違っていた（#212）。
- 成功したテストの `println` もそのまま表示され、多数のテストの出力に失敗の診断が埋もれた（#224）。
- パッケージの `shiki build` は成果物を `src/main.wasm` や `src/lib.js` のようにソースの隣に書き、ソースの木を汚した。`shiki new` は `.gitignore` を作らなかった。`--bindings typescript` の `index.d.ts` は引数名が `arg0`・`arg1`、`///` の説明がなく、`package.json` の名前は常に `shiki-lib` だった（#224）。
- `shiki.toml` のないディレクトリのテストは、記録のキーに実在しないエントリーのパス（`DIR/(directory)`）を正規化しようとして失敗し、`--failed` が「キャッシュの場所がない」という誤った理由で止まった（#210）。

## 決定

- **src/ のすべてのモジュール**: パッケージで `shiki check` と `shiki test` を実行すると、エントリーがたどるモジュールに加えて、`src/` の下にある `.shiki` ファイルのうちエントリー以外をすべて読み込む（ディレクトリ指定と同じく `src/util/other.shiki` は `util.other`）。ファイル名がモジュール名として書けない（`bad-name.shiki` など）ファイルは `import` できないため対象にしない。`shiki run`・`build` などはこれまでどおりエントリーがたどるものだけを読み込み、使っていないモジュールの誤りで実行を妨げない。
- **テスト名**: テスト名は `モジュール.グループ/関数[ケース]` とする。エントリーのファイルのテストにはモジュールを付けない。グループのないテストは従来どおり `other.fails`、グループのあるテストは `account.deposit.account/keeps_balance[1]` となり、モジュール以外の部分はファイルを直接テストしたときと同じになる。スナップショットのキー（ファイルの中での名前）は変えない。
- **JUnit**: `testcase` の `classname` は宣言したモジュール（エントリーではファイル名から拡張子を除いたもの）とグループを `.` でつないだもの、`name` は関数名とケース番号とする。
- **`--failed` の記録**: エントリーのファイルがない場合は、親のディレクトリを正規化してファイル名をつないだパスを記録のキーにする。`shiki.toml` のないディレクトリでも失敗したテストを記録し、`--failed` で再実行できる。

- **出力の捕捉**: テストの実行中の出力は既定で捕捉し、成功したテストの出力は表示しない。失敗したテストの出力は、その診断の前に標準出力へ出す。`--no-capture` で従来どおり実行しながら表示する。`--junit` の `system-out` には成否によらず出力を記録する。
- **成果物の出力先**: パッケージ（`shiki.toml` があり、ファイルを指定しない場合）で `-o` を付けずに `shiki build` を実行すると、成果物を `shiki.toml` と同じ階層の `target/` に、エントリーと同じ名前で書く（`target/main.wasm`、`target/lib.js` と `target/lib.js.map`）。`target/` がなければ作る。`-o` を付けたときと単体ファイルは従来どおり。
- **結合テスト**: パッケージの `check` と `test` は、`shiki.toml` と同じ階層の `tests/` の下の `.shiki` ファイルも読み込む。`tests/` のファイルは内部のパッケージとして扱い、自分のパッケージに名前（`-` を `_` に置き換えたもの）で依存する。`import geo_lib` はエントリーのモジュール、`import geo_lib.util` は `src/util.shiki` で、`src/` から読み込むものと同じモジュールを共有する（二重に読み込まない）。`tests/` があるときはエントリーも生成したルートから `import` して 1 回だけ読み込むため、エントリーのテスト名にもモジュール名が付く（`lib.doubles`）。`tests/` のテスト名は `tests.ファイル.関数` となる。依存に `tests` という別名がある場合は従来どおり読み込まない。アプリケーション（`src/main.shiki`）のパッケージ名での `import` は `src/lib.shiki` を指すため、`src/lib.shiki` がなければ解決できない。
- **`--watch`**: `shiki test` に加えて `shiki check` と、インタプリタで実行する `shiki run` も `--watch` で変更を監視して再実行する。`check` は成功すると `checked FILE` を標準エラーに出す。`run --target wasm` などのビルドを伴う実行と `--stdin` は対象外（使い方の誤り）。監視するのは実行が読んだソースファイル（`tests/` を実行するために生成した入口はファイルではないので除くが、パッケージ自身の入口のファイルは含む）と、パッケージなら `shiki.toml`・`shiki.lock`。
- **`.gitignore`**: `shiki new` と `shiki init` は `/target/` を書いた `.gitignore` を作る。すでにあれば変更しない。`git init` は行わない。
- **TypeScript の型宣言**: `index.d.ts` の引数名は Shiki の引数名とする。TypeScript・JavaScript の予約語（と `host` 引数との衝突を避けるため `host`）や ASCII の識別子でない名前は従来どおり `arg0` のような位置の名前にする。関数の直前の `///` コメントは JSDoc（`/** ... */`）にする。パッケージでは `package.json` の `name` を `shiki.toml` のパッケージ名にする。

## 互換性

- 成功したテストの出力を見ていた利用者は `--no-capture` を付ける。
- パッケージの成果物を `src/` から読んでいたスクリプトは `target/` を読むか、`-o` で場所を指定する。

- これまで成功していたパッケージの `shiki check` が、使っていないモジュールの誤りで失敗するようになりうる。誤りを直すか、ファイルを `src/` の外に移す。
- グループの中にあるテストを `import` 経由（ディレクトリやパッケージ）で実行したときの名前が変わる。`--failed` の記録にある旧名は一致しないため、最初の 1 回は記録がない場合と同じく何も実行しない。JUnit を読む CI の `classname` と `name` も変わる。

## 検討した代案

- **`shiki check --all` だけで全モジュールを読む**: 既定の `shiki check` が見落としを続けるため採らない。
- **モジュールを `/` で区切る（`account.deposit/account/keeps_balance[1]`）**: グループのないテストの名前（`other.fails`）も変わり、既存の `--filter` や記録への影響が大きいため採らない。
