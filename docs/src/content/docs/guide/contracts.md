---
title: 契約とテスト
description: requires、ensures、assert と @test の実行タイミングを学びます。
---

## 呼び出しの前後で条件を確認する

<!-- shiki-guide contracts: 呼び出しの前後で条件を検査する -->

`requires` は関数の本体を実行する前、`ensures` は正常に戻るときに検査します。各条件は真偽値を返す式で、行ごとにひとつずつ書けます。

```shiki title="contracts.shiki"
fn divide(a: Int, b: Int) -> Int
  requires b != 0
  requires !(a == Int.MIN && b == -1)
  ensures result == a / b
{
  a / b
}

fn main() effects { Console } {
  println(divide(84, 2))
}
```

```text title="実行結果"
42
```

`result` は戻り値を表し、事後条件の中だけで使えます。`return` や `?` で関数を早く抜けるときも事後条件を検査します。契約の中では `Console` を使う関数の呼び出し、`return`、`?` は使えません。

:::caution[検査の範囲]
`shiki check` は条件式の型と副作用を確認します。条件が実際に成立するかは `run` や `test` でその関数を呼んだときに検査します。整数・真偽値や列挙型を使う一部のプログラムでは、[Z3 を使った静的検証](../proof/)もできます。
:::

## 実行例をテストにする

<!-- shiki-guide testing: @test と assert で動作を確かめる -->

`assert` はその行で条件を確認します。ここでは引数を取らず `Unit` を返す関数に `@test` を付け、`shiki test` で実行します。`main` は不要です。

```shiki title="arithmetic.shiki"
fn square(x: Int) -> Int { x * x }

@test
fn negative_input() {
  assert square(-3) == 9
}

@test
fn zero_input() {
  assert square(0) == 0
}
```

```sh
shiki test arithmetic.shiki
```

パッケージの中では、`shiki test tests/foo.shiki` や `shiki test tests/` のようにパスを渡して、[一部のテストだけを実行](../../reference/cli/#パッケージの一部をテストする)できます。依存は上位の `shiki.toml` から解決します。

`?` を使うテストは後述の `Result[Unit, E]` や `Option[Unit]` も返せます。

宣言順にテストが実行され、成功した数が標準エラーに `2 test(s) passed` のように表示されます。テストが `println` などで出力した内容は、テストが成功すれば表示せず、失敗したときだけそのテストの診断の前に標準出力へ出します。`--no-capture` を付けると、成功したテストの出力も表示します。`--junit` の記録には成否によらず出力が入ります。失敗したテストがあっても残りのテストを続けて実行し、失敗ごとにテスト名と診断を、最後に件数と失敗したテスト名をまとめて表示します。終了コードは `1` です。次の出力は `zero_input` の期待値を `1` に書き換えた場合です。

```text
test 'zero_input' failed
arithmetic.shiki:10:10: error[SHK-R003]: assertion failed: left == right; left: 0, right: 1
1 test(s) passed, 1 failed: zero_input
```

`assert` の条件が `==`、`!=`、`<`、`<=`、`>`、`>=` の比較なら、診断に左辺と右辺の値を `println` と同じ形式で表示します。長い配列や文字列は各 80 文字で切り、`...` を付けます。比較以外の条件では従来どおり `assertion failed` だけを表示します。この表示はインタプリタ、ネイティブ、Wasm、JavaScript のどの実行先でも同じです。

テストの中で `?` を使うときは、`Result[Unit, E]` か `Option[Unit]` を返します。`Ok(())` と `Some(())` は成功、`Err(e)` と `None` は失敗で、返した値を `SHK-R011` の診断に表示します。非同期のテストやパラメーター化したテストでも同じです。

```shiki title="parse_test.shiki"
fn parse(s: String) -> Result[Int, String] {
  match s.to_int() {
    Some(n) => Ok(n),
    None => Err("not a number: " + s),
  }
}

@test
fn parses() -> Result[Unit, String] {
  assert parse("42")? == 42
  Ok(())
}

@test
fn finds_first() -> Option[Unit] {
  let first = [3, 4].first()?
  assert first == 3
  Some(())
}
```

`parses` の `"42"` を `"x"` に書き換えると、次のように失敗します。

```text
test 'parses' failed
parse_test.shiki:9:4: error[SHK-R011]: the test returned Err("not a number: x")
1 test(s) passed, 1 failed: parses
```

`--format json` では、失敗ごとに診断の JSON に `"test"` を加えた行を標準エラーに出力し、最後に要約を標準出力に 1 行で出力します。要約には成功・失敗・スキップの件数と、テストごとの名前・ファイル・行・結果・所要時間を並べた `"tests"` が入ります。`"failed"` と `"failures"` は失敗があるときだけ出力します。

```json
{"failed":1,"failures":["zero_input"],"passed":1,"schemaVersion":1,"skipped":0,"tests":[{"durationMs":0.073,"file":"arithmetic.shiki","line":4,"name":"negative_input","status":"passed"},{"durationMs":0.012,"file":"arithmetic.shiki","line":9,"name":"zero_input","status":"failed"}]}
```

## テストを選んで実行する

Stage 2 は宣言順にケースを展開して `TestPlan`（`schemaVersion: 1`）を作ります。`--list` は実行せずに一覧を表示します。`--format json` を併用すると、選択前に割り当てた ID、名前、ソース位置、前後処理、引数、スナップショット指定、タイムアウトを確認できます。`@test(ignore)` と `@test(skip)` は一覧に残り、実行時はスキップされます。

```sh
shiki test . --list --format json
shiki test . --filter account --timeout-ms 30000 --format json --junit results.xml
shiki test . --failed
```

選択したケース用にディスパッチャーを 1 回だけリンクし、同じ実行ファイルをケース ID ごとに別の子プロセスで起動します。失敗しても後続のケースを実行し、実行開始後に Stage 0 で最初からやり直すことはありません。失敗の診断は標準エラーに 1 行ずつ出力し、最後の `summary` イベントは標準出力に出力します。`shiki test . --format json | jq .` のように集計だけを渡せます。`summary` の `tests` 配列には、宣言順の `test` イベントが入ります。実行したケースには所要時間、標準出力、標準エラーも含まれます。

`--filter TEXT` は名前に `TEXT` を含むテストだけを実行し、残りはスキップとして数えます。どのテストにも一致しない場合は誤りとして終了コード `1` を返します。`--failed` は前回の `shiki test` で失敗したテストだけを実行します。失敗の記録はソースのディレクトリではなく、ユーザーのキャッシュ（`$XDG_CACHE_HOME/shiki/test-v1`、未設定なら `~/.cache/shiki/test-v1`、Windows では `%LOCALAPPDATA%\shiki\test-v1`）に、対象のファイルまたはディレクトリごとに保存します。`shiki.toml` のないディレクトリでも記録します。環境変数 `SHIKI_TEST_CACHE` を設定すると `$SHIKI_TEST_CACHE/test-v1` を使い、相対パス（たとえば `off`）を指定すると記録しません。記録がなければ何も実行しません。

```sh
shiki test --filter account/ tests/
shiki test --failed tests/
```

`--watch` はファイルの内容を 200 ミリ秒ごとに比べ、変更があるたびにプロジェクトを読み込み直してテストを実行します。パッケージでは `shiki.toml` と `shiki.lock` も監視するので、ロックしたローカル依存を書き換えたあと `shiki lock` を実行すると再実行されます。構文の誤りがあっても監視を続けます。

## グループと前後処理

`@describe("名前") { ... }` はテストをグループにまとめ、テスト名を `グループ/関数名` にします。ディレクトリやパッケージをテストしたときは、エントリー以外のファイルのテストの前に宣言したモジュールが付き、`tests/account/deposit.shiki` のテストは `account.deposit.account/keeps_balance[1]` のようになります。モジュール名はグループの前に付くので、ファイルを直接テストしたときに `--filter account/keeps` で選べるテストはディレクトリでも同じ指定で選べます。グループの中の関数もモジュールの関数であることに変わりはないため、グループの外や別のグループの関数と同じ名前は付けられません（`SHK-N002 duplicate name`）。グループには `@test`、`@before_each`、`@after_each` と入れ子の `@describe` だけを書けます。`@before_each` は各テストの前、`@after_each` は各テストの後に実行します。前後処理はグローバルな状態を書き換えるのではなく、値を受け渡します。`@before_each` が `Unit` 以外を返すと、その値（フィクスチャ）をそのグループのテストと `@after_each` が最初の引数として受け取ります。同じ値を複数の関数が受け取るため、フィクスチャには[一度だけ使える値](../typestate/)（`affine` な型）を使えません。

```shiki title="account.shiki"
struct Account { balance: Int }

fn deposit(a: Account, amount: Int) -> Account {
  Account { balance: a.balance + amount }
}

@describe("account") {
  @before_each
  fn open() -> Account effects { Console } {
    println("open")
    Account { balance: 100 }
  }

  @after_each
  fn close(a: Account) effects { Console } {
    println("close " + a.balance.to_string())
  }

  @test
  fn deposits(a: Account) {
    assert deposit(a, 50).balance == 150
  }

  @test(cases = [(0, 100), (-30, 70)])
  fn keeps_balance(a: Account, amount: Int, expected: Int) {
    assert deposit(a, amount).balance == expected
  }
}
```

```text title="実行結果"
open
close 100
open
close 100
open
close 100
```

これは `shiki test --no-capture account.shiki` で表示される出力です。`--no-capture` がなければ、すべて成功するので何も表示しません。

前後処理は `defer` と同じ規則で動きます。各テストは `{ let a = open(); defer close(a); テスト(a) }` のように実行され、テストが失敗しても `@after_each` は必ず実行されます。`@before_each` が失敗すると内側の前後処理とテストは実行せず、すでに実行した外側の `@after_each` だけを内側から順に実行します。最初に起きた失敗をそのテストの結果にし、`@after_each` の失敗は成功したテストも失敗にします。グループごとに `@before_each` と `@after_each` はひとつずつまで書けます。入れ子のグループでは、内側の `@before_each` が外側のフィクスチャを受け取って新しいフィクスチャを返せます。

## パラメーター化テスト

`@test(cases = [...])` はケースごとにテストを実行し、名前に `[0]`、`[1]` のような番号を付けます。ケースはリテラル（整数・浮動小数点数・文字列・文字・真偽値）とそのタプル・配列だけで、関数呼び出しや変数は書けません。ケースの値を受け取る引数（フィクスチャを除く）が 2 個以上なら、各ケースは同じ個数のタプルで、要素を順に引数として渡します。引数が 1 個ならケースの値をそのまま渡し、タプルのケースもタプルのまま受け取ります。ケースと引数の型は `shiki check` が検査します。失敗した場合は `test 'account/keeps_balance[1]' failed for case (-30, 70)` のように引数を表示します。

## スナップショットテスト

`@test(snapshot)` は `String` を返す関数に付けます。初回の実行で戻り値をソースと同じディレクトリの `__snapshots__/<ファイル名>.snap.json` に保存し、以降は保存した内容と比較して、異なれば行単位の差分を表示して失敗します。記録のキーはソースファイルの中でのテスト名なので、ファイルを直接テストしても、別のファイルから `import` してテストしても同じ記録と比較します。

```shiki title="report.shiki"
fn render(names: Array[String], counts: Array[Int]) -> String {
  let mut text = ""
  for i in 0..<names.len() {
    text = text + names[i] + ": " + counts[i].to_string() + "\n"
  }
  text
}

@test(snapshot)
fn inventory_report() -> String {
  render(["apple", "pear"], [3, 0])
}
```

初回の実行では記録を書き出して `1 test(s) passed; 1 snapshot(s) written` と表示します。その後 `[3, 0]` を `[3, 1]` に書き換えると、次のように失敗します。

```text
test 'inventory_report' failed
report.shiki:10:4: error[SHK-R003]: snapshot 'inventory_report' does not match __snapshots__/report.snap.json; run with --update-snapshots to accept the new text
    apple: 3
  - pear: 0
  + pear: 1

0 test(s) passed, 1 failed: inventory_report
```

`-u`（`--update-snapshots`）を付けると、一致しないスナップショットを新しい内容で書き換えます。`--filter` や `--failed` を付けずに実行した場合は、宣言から消えたテストの記録も取り除き、記録が残らないファイルは削除します。失敗したテストやタイムアウトしたテストも宣言されている限り記録を残します。ファイルは同じディレクトリの一時ファイルから置き換えるので、書き込みの途中で中断しても元の内容は失われません。読み取れないスナップショットのファイル、シンボリックリンクや通常のファイルでないものは読み書きせず、そのファイルを使うテストを失敗にします。

## 非同期テストとタイムアウト

`@test async fn` は非同期のテストです。`--timeout-ms N`（1 以上）はすべてのテストと前後処理に、`@test(timeout_ms = N)` はそのテストに実行時間の上限を設けます。どちらも指定しない場合の上限は 10000 ms（10 秒）で、終わらないテストが実行全体を止めることはありません。それより長いテストには `--timeout-ms` か `@test(timeout_ms = N)` で上限を延ばします。Stage 2 では前後処理を含む子プロセス全体が対象で、属性がコマンドライン指定に優先します。超過時はプロセスツリーを終了し、`SHK-R009` を報告します。強制終了時の後始末は保証されません。Stage 0 のインタプリタでは上限を超えると協調的に中止し、`defer` と `@after_each` を実行してから `SHK-R009 test timed out after N ms` として失敗にします。`defer` の後始末が長引いて上限を過ぎてから戻った場合も、同じく失敗にします。タイムアウトの計測はネイティブの CLI でだけ使えます。

```shiki title="timeout.shiki"
async fn fetch(x: Int) -> Int effects { Async, Clock } {
  let _ = await Task.sleep(10)
  x * 2
}

@test(timeout_ms = 500)
async fn answers_in_time() effects { Async, Clock } {
  assert await fetch(21) == 42
}
```

## データベースや通信を使うテスト

テストからホストの操作は使えません。たとえば `Db.query` は `Err("permission denied: Db.query")` を返します。必要な操作は `--policy` にポリシーを渡して許可します。読み方は `shiki run` と同じです。

```shiki policy title="jobs.shiki"
struct Job { name: String }

@before_each
async fn clear() effects { Async, Database } {
  let cleared = await Db.execute("app", "clear", ())
  assert cleared.is_ok()
}

@test
async fn stores_a_job_once() effects { Async, Database } {
  assert await Db.execute("app", "add", "mail") == Ok(1)
  assert (await Db.execute("app", "add", "mail")).is_err()
  let jobs: Result[Array[Job], String] = await Db.query("app", "all", ())
  assert jobs == Ok([Job { name: "mail" }])
}
```

```json title="test-policy.json"
{
  "databases": {
    "app": {
      "driver": "sqlite",
      "path": "test.db",
      "statements": {
        "clear": "DELETE FROM job",
        "add": "INSERT INTO job VALUES (?)",
        "all": "SELECT name FROM job"
      }
    }
  }
}
```

```sh
python3 -c 'import sqlite3; sqlite3.connect("test.db").execute("CREATE TABLE job (name TEXT PRIMARY KEY)")'
shiki test jobs.shiki --policy test-policy.json
```

```text title="実行結果"
1 test(s) passed
```

- テストは書いた順に 1 つずつ実行します。データベースやファイルに残した内容は次のテストからも見えるので、`@before_each` で空にしてください。テスト専用のデータベースを使います。
- `Fs.create_temp_file` や `Fs.create_temp_dir` で作った一時項目は、`@before_each` で作ったものも含めて、そのテストの `@after_each` が終わるまで残ります。
- `--workspace` では、すべてのメンバーに同じポリシーを使います。メンバーごとに変えるときは `-p NAME` で 1 つずつ実行します。
- ポリシーを渡したテストはインタプリタで実行します。`--target jit` とは併用できません。`--filter`、`--failed`、`--watch`、`--junit` はそのまま使えます。

## カバレッジと CI 向けの出力

Stage 2 はケースごとに標準出力と標準エラーをそれぞれ最大 1 MiB 記録します。上限を超えると先頭と末尾を残し、省略した箇所に印を付けます。スナップショットの値が欠けた場合は、保存済みの値を上書きせずに失敗を報告します。失敗したケースは JUnit やスナップショットの書き出しより先に記録するため、書き出しに失敗しても `--failed` で再実行できます。

Stage 2 は行単位の計測に対応していないため、`--coverage`、`--lcov`、`--coverage-lcov` を指定すると実行前に `SHK-B001` で終了します。Stage 0 で扱えるソースでは、`--frontend stage0 --coverage-lcov FILE` で実行した行を LCOV 形式で書き出します。行ごとに最初の式を数え、関数は宣言の行、`defer` は登録した時点で実行したものとします。ディスク上のソースファイルだけを対象にします。`--junit FILE` は JUnit XML を書き出し、ソースファイルごとに `testsuite`、テストごとに `testcase` を作り、失敗の診断に加え、Stage 2 では標準出力と標準エラーも記録します。`testcase` の `classname` は宣言したモジュール（エントリーのファイルではファイル名から拡張子を除いたもの）とグループを `.` でつないだもの、`name` は関数名とケース番号（`keeps_balance[1]`）です。どちらも `--format json` と同時に使え、要約はすべてのファイルを書き終えてから出力します。

```sh
shiki test tests/ --junit junit.xml --format json
shiki test tests/ --frontend stage0 --coverage-lcov coverage.info
```

設計の詳細は [ADR 0087](https://github.com/ks250206/shiki-lang/blob/main/specification/0087-test-runner.md) にあります。
