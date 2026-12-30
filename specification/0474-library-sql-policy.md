# ADR 0474 — ライブラリの SQL をポリシーから名前で許可する

- **状態** 採択
- **日付** 2026-12-30
- **対象** [ADR 0102](0102-database-trait-and-drivers.md)（ポリシーの `databases`）と [ADR 0210](0210-database-policy-check.md)（`shiki check --policy`）の追補。`shiki.toml` の `[statements]`、`shiki.lock`、`shiki policy bundle`。Issue #1165。言語、`compiler/`、Runtime ABI、Host ABI、Provider ABI は変えない。

## 背景

`Db.*` を使うライブラリは、SQL の本文を利用者のポリシーに書いてもらうしかなかった。`tehai` と `hikyaku` を使う会議室予約の例では、アプリが 20 個以上の SQL を写している。写しは次の問題を生む。

1. ライブラリの更新で SQL が変わっても、アプリの写しは古いままになる。
2. `shiki check --policy` は、アプリが呼ばない関数の SQL まで登録を求める。
3. 人が見るべき「どのライブラリを信頼するか」が、長い SQL の一覧に埋もれる。

## 決定

### 1. ライブラリはドライバーごとの JSON で SQL を配布する

```toml title="tehai/shiki.toml"
[statements]
sqlite = "sql/sqlite.json"
postgres = "sql/postgres.json"
```

```json title="tehai/sql/sqlite.json"
{"tehai_enqueue": "INSERT INTO tehai_jobs(kind, body) VALUES (?1, ?2)"}
```

- キーは ADR 0102 のドライバー名（`sqlite`、`postgres`）だけを認める。ほかは `SHK-I004` のエラー。
- 値はパッケージ内の `.json` ファイル。`/` 区切りの普通の名前だけを並べる。絶対パス、`.`、`..`、空の要素、`\`、`:`、制御文字は拒否する。途中のディレクトリもファイルもシンボリックリンクであってはならない。Git 依存では、コミット内の通常ファイルだけを読む。
- ファイルは文の名前から SQL への 1 つのオブジェクト。同じ名前が 2 回あればエラー。各 SQL には、アプリのポリシーに書く文と同じ規則（先頭がデータ操作の語であること）を適用する。
- SQL の本文は、パッケージの配布物（バンドル）に含める。したがって `shiki.lock` の `sha256` が SQL も固定する。`[statements]` のないパッケージのバイト列とハッシュは変わらない。

`[statements]` は配布する SQL の宣言であり、実行時の権限を何も与えない。

### 2. アプリがライブラリの名前で許可する

```json title="policy.json"
{"databases": {"app": {
  "driver": "sqlite", "path": "app.sqlite3",
  "statements": {"rooms": "SELECT id, name FROM rooms"},
  "statements_from": ["tehai", "hikyaku"]
}}}
```

- 名前は、ポリシーファイルを含むパッケージ（上位で最も近い `shiki.toml`）の `[dependencies]` の別名。依存の依存は名前を書いても使えない。必要ならアプリが直接の依存に加える。
- 名前を書かないライブラリの SQL は、依存に入っていても拒否する。
- 許可するのは、そのデータベースの `driver` の SQL だけ。ライブラリがそのドライバーの SQL を持たなければエラー。
- 文の名前の衝突は、アプリの `statements` とも、ほかのライブラリとも、SQL が同じであってもエラー。どちらの文を許可したのかがポリシーから分からなくなるためである。名前の重複を避けるため、ライブラリの文の名前にはパッケージ名を付けることを勧める。
- `statements_from` があれば `statements` は省略できる。両方なければ何も許可しない。

ポリシーを読むとき、すべてのパッケージを `shiki.lock` と照合する。ネットワークには接続せず、何も書き込まない。`shiki.lock` がない、内容が一致しない、パッケージの外にポリシーがある、のいずれもエラー（`SHK-I005`）とする。

### 3. 実行ファイルには解決済みのポリシーを渡す

ネイティブの実行ファイルなどは、実行時にパッケージを持たない。そこで次のコマンドが 1 つの完結したポリシーを書く。

```sh
shiki policy bundle --policy policy.json -o policy.bundle.json
```

出力では `statements_from` が消え、すべての文が `statements` に入る。ほかの項目はそのまま残る。形式は従来のポリシーと同じなので、実行環境に新しい読み取り処理は要らない。`-o` を省くと標準出力に書く。元のポリシーは上書きしない。相対パスはポリシーファイルの場所から数えるので、別のディレクトリに書くときは注意を表示する。

| 読む側 | `statements_from` |
| --- | --- |
| `shiki run`（インタープリター）、`shiki profile`、`shiki notebook`、`shiki check --policy`、`shiki policy check --target interpreter` | その場で解決する |
| ネイティブの実行と単体の実行ファイル、JavaScript、`shiki policy check --target native` | 拒否し、`shiki policy bundle` を案内する |

実行環境が未解決の項目を黙って無視すると、足りない許可の理由が分からない。そのため必ずエラーにする。

### 4. SQL の変更を黙って受け入れない

`shiki.lock` は、文ごとの SHA-256 も `statements` に記録する。

- `shiki lock` と `shiki update` は、追加・変更・削除された文の名前を警告に出す。`shiki.lock` の差分にも同じ名前が現れる。
- パス依存のソースが変わると、`shiki run` などは `shiki.lock` を自動で更新する。ただし SQL が変わったときは更新せずエラーにする。`shiki lock` を実行した人だけが新しい SQL を受け入れる。
- `shiki.lock` の文ごとの値がパッケージの内容と違えばエラー。

### 5. `shiki check --policy` は `main` から届く関数だけを照合する

ADR 0210 は、すべての関数とメソッドの `Db.*` を照合していた。これを `main` から呼ばれうるものに限る。`main` のないプログラム（ライブラリ）では、従来どおりすべてを照合する。

到達の判定は多めに見積もる。関数は名前が現れれば、メソッドは同じ名前の呼び出しがあれば型もトレイトも問わず、呼ばれるものとみなす。同じ名前の関数があっても、メソッドを候補から外さない。標準トレイトの実装は、演算子や変換から名前なしで呼ばれるので常に含める。実行時の許可の検査は変わらないので、判定の誤りが権限を広げることはない。

`shiki policy explain` と `shiki policy check` は、依存パッケージを含む全体を調べる従来の範囲を保つ。`policy check` は、1 つの文も使われないライブラリを `databases[app].statements_from[tehai]` として未使用の許可に挙げる。使われるライブラリの個々の未使用の文は挙げない。

## 採らなかった案

- **依存に入れたライブラリの SQL を自動で許可する。** 依存の追加がデータベースへの権限の追加になる。
- **ポリシーに SQL のハッシュを書く。** 更新のたびに書き換えが要る。`shiki.lock` が同じ役目を果たし、レビューの場所も 1 つで済む。
- **実行環境が `shiki.lock` とパッケージを読む。** 配布物が増え、ポリシーの読み取りがファイルの配置に依存する。
- **名前が衝突したらアプリの文を優先する。** ライブラリが期待する SQL と違うものが、気付かれずに動く。

## 互換性

既存のポリシー、マニフェスト、ロックの意味は変わらない。`shiki check --policy` が報告する `SHK-I006` は、`main` から届かない関数の分だけ減る。古い `shiki` は `statements_from` を未知の項目として拒否する。

## 試験

- `crates/shiki-cli/tests/library_sql.rs`：許可と拒否、依存の依存、名前の衝突、ロックの欠落と不一致、パスとシンボリックリンク、レジストリと Git、`policy bundle`、`policy check`、更新の警告。
- `crates/shiki-interpreter/tests/db.rs`：`a_policy_takes_the_statements_of_the_libraries_it_names`、`check_databases_follows_the_calls_of_main`。
- `crates/shiki-host-providers/src/host/db.rs`：`a_policy_that_names_libraries_is_refused`。
