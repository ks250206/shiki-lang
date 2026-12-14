# ADR 0131 — パッケージの検査とテストは src/ のすべてのモジュールを対象にし、テスト名をそろえる

採用。対象は `shiki check`・`shiki test` のパッケージとディレクトリの扱い、テスト名、JUnit XML、`--failed` の記録。言語の構文、型検査、実行時の意味は変えない。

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
- `shiki.toml` のないディレクトリのテストは、記録のキーに実在しないエントリーのパス（`DIR/(directory)`）を正規化しようとして失敗し、`--failed` が「キャッシュの場所がない」という誤った理由で止まった（#210）。

## 決定

- **src/ のすべてのモジュール**: パッケージで `shiki check` と `shiki test` を実行すると、エントリーがたどるモジュールに加えて、`src/` の下にある `.shiki` ファイルのうちエントリー以外をすべて読み込む（ディレクトリ指定と同じく `src/util/other.shiki` は `util.other`）。ファイル名がモジュール名として書けない（`bad-name.shiki` など）ファイルは `import` できないため対象にしない。`shiki run`・`build` などはこれまでどおりエントリーがたどるものだけを読み込み、使っていないモジュールの誤りで実行を妨げない。
- **テスト名**: テスト名は `モジュール.グループ/関数[ケース]` とする。エントリーのファイルのテストにはモジュールを付けない。グループのないテストは従来どおり `other.fails`、グループのあるテストは `account.deposit.account/keeps_balance[1]` となり、モジュール以外の部分はファイルを直接テストしたときと同じになる。スナップショットのキー（ファイルの中での名前）は変えない。
- **JUnit**: `testcase` の `classname` は宣言したモジュール（エントリーではファイル名から拡張子を除いたもの）とグループを `.` でつないだもの、`name` は関数名とケース番号とする。
- **`--failed` の記録**: エントリーのファイルがない場合は、親のディレクトリを正規化してファイル名をつないだパスを記録のキーにする。`shiki.toml` のないディレクトリでも失敗したテストを記録し、`--failed` で再実行できる。

## 互換性

- これまで成功していたパッケージの `shiki check` が、使っていないモジュールの誤りで失敗するようになりうる。誤りを直すか、ファイルを `src/` の外に移す。
- グループの中にあるテストを `import` 経由（ディレクトリやパッケージ）で実行したときの名前が変わる。`--failed` の記録にある旧名は一致しないため、最初の 1 回は記録がない場合と同じく何も実行しない。JUnit を読む CI の `classname` と `name` も変わる。

## 検討した代案

- **`shiki check --all` だけで全モジュールを読む**: 既定の `shiki check` が見落としを続けるため採らない。
- **モジュールを `/` で区切る（`account.deposit/account/keeps_balance[1]`）**: グループのないテストの名前（`other.fails`）も変わり、既存の `--filter` や記録への影響が大きいため採らない。
