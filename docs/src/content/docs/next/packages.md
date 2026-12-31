---
title: ローカルパッケージ
description: shiki new と shiki.toml でアプリを作り、隣のディレクトリにあるライブラリを使います。
---

アプリとライブラリを別々のディレクトリに作ります。この章では、[手元にインストールした CLI](../../guide/start/) を使います。開発版の `shiki doctor` で `Packages` が表示されることを確認してください。

## アプリとライブラリを作る

```sh
shiki new demo
shiki new numbers --lib
shiki run demo
shiki test numbers
```

`shiki new` は `created application package 'demo' at demo/` のように作成したパッケージを表示します。`--lib` はディレクトリの前後どちらにも書けます。足りない親ディレクトリも作成します。パッケージ名（ディレクトリ名、または `--name NAME`）は英字で始め、英数字・`-`・`_` だけを使います。生成されるファイルは `shiki fmt --check` と `shiki lint` をそのまま通ります。ビルドの成果物を置く `target/` を除外する `.gitignore` も作ります（すでにあれば変更しません）。`git init` は行いません。

`demo` は `Hello, Shiki!` を表示します。`numbers` は整数を2倍にする関数とテストを持ち、`shiki test numbers` を実行すると1件のテストが通ります。

```shiki title="numbers/src/lib.shiki"
pub fn double(n: Int) -> Int { n * 2 }

@test fn doubles() {
  assert double(21) == 42
}
```

既存のディレクトリを使う場合は、その中で `shiki init` を実行します。ディレクトリ名がパッケージ名に使えない場合（`My Dir` など）は `shiki init --name my_dir` のように指定します。既存の `src/main.shiki` や `src/lib.shiki` は保持され、`src/lib.shiki` だけがあれば `--lib` がなくてもライブラリとして初期化します（`src/main.shiki` は作りません）。`shiki.toml` がすでにあれば `this directory already has a shiki.toml` と示して作成を中止します。

## パスで依存先を登録する

```sh
cd demo
shiki add numbers --path ../numbers
```

`demo/shiki.toml` に次の内容が保存されます。`[dependencies]` の左辺が `import` に使う名前です。保存したパスはこのファイルのあるディレクトリが起点です。

```toml title="demo/shiki.toml"
[package]
name = "demo"
version = "0.1.0"
edition = "2026"

[dependencies]
numbers = { path = "../numbers" }
```

## 関数を呼び出す

`demo/src/main.shiki` を次の内容に置き換えます。

```shiki title="demo/src/main.shiki"
import numbers

fn main() effects { Console } {
  println(numbers.double(21))
}
```

```text title="実行結果"
42
```

`demo` にいる状態で以下を実行します。

```sh
shiki check
shiki run
shiki test
```

ファイルを省略すると、現在のディレクトリから上に向かって最初の `shiki.toml` を探します。`src/main.shiki` があればそこから、なければ `src/lib.shiki` から読み込みます。`check` と `test` は、エントリーが `import` していないものも含めて `src/` の下のすべてのモジュール（`src/util/other.shiki` は `util.other`）を読み込むので、まだ使っていないモジュールの誤りやテストも見落としません。ファイル名がモジュール名として書けないファイル（`bad-name.shiki` など）は対象になりません。

`shiki.toml` と同じ階層の `tests/` に置いたファイルは結合テストとして、`check` と `test` が自動で読み込みます。`tests/` のファイルは自分のパッケージをパッケージ名（`-` は `_` に置き換えた `geo_lib` など）で `import` でき、`import geo_lib` はエントリー（`src/lib.shiki`）を、`import geo_lib.util` は `src/util.shiki` を指します。テスト名は `tests.integ.doubles_twice` のように `tests.` とファイルのパスで始まります。`tests/` があるときはエントリーもほかのモジュールと同じく読み込むため、エントリーのテスト名にもモジュール名が付きます（`lib.doubles`）。

```text title="geo-lib/tests/integ.shiki"
import geo_lib

@test fn doubles_twice() {
  assert geo_lib.double(geo_lib.double(1)) == 4
}
```

`test` はこのパッケージのテストだけを実行します。依存先のテストは、依存先のディレクトリで `shiki test` を実行して確かめます。

`tests/` のファイルは自分のパッケージをパッケージ名で読み込みます。`src/report.shiki` は `import report` ではなく `import demo.report` と書きます。

パッケージで `-o` を付けずに `shiki build` を実行すると、成果物を `src/` ではなく `shiki.toml` と同じ階層の `target/` に書きます（`target/main.wasm`、`--target js` なら `target/lib.js` と `target/lib.js.map` など）。`-o` を付けるとそのパスに書きます。

## 名前の解決と削除

- `import numbers` は依存先の `src/lib.shiki` を、`import numbers.math` は依存先の `src/math.shiki` を読み込みます。依存名で始まらないパスは自パッケージの `src` から解決します。
- ライブラリの `src/lib.shiki` に `pub import math.{mean}` のような [再公開](../../next/modules/#選んだ名前を再公開する) を書くと、利用者は `import numbers.{mean}` や `numbers.mean` で下位のモジュールの名前を使えます。
- `shiki run src/main.shiki` のようにファイルを明示すると、[単体ファイルのモジュール規則](../../next/modules/) が適用されます。`shiki.toml` の依存を使う場合はファイルを省略するかパッケージのディレクトリを指定します。
- `shiki remove numbers` はマニフェストの登録を削除し、`Removed numbers` と表示します。ライブラリのファイルは残ります。アプリ側の `import` と関数の呼び出しも忘れずに整理してください。

無効なマニフェストや依存の循環は `SHK-I004` で報告されます。特定の版を共有する方法は [依存の固定とオフライン実行](../../guide/distribution/) を参照してください。

## マニフェストの検証・最小 Shiki バージョン・`[lint]`・`[capabilities]`

- **未知のセクション・キーの検証**: `shiki.toml` の未知のトップレベルセクション（例: `[dev-dependencies]`）や `[package]`・`[workspace]`・`[build]`・`[capabilities]`・`[permissions]`・`[lint]` 内の未知のキーは、マニフェストのパスとセクション・キー名を含む警告として標準エラーに出力されます（`--format json` 時は JSON 出力を汚さないよう抑制）。一方、`[dependencies]` エントリ内の未知のフィールドや競合するセレクタは [ADR 0098](https://github.com/ks250206/shiki-lang/blob/main/specification/0098-git-dependencies.md) に従い `SHK-I004` エラーとして拒否されます。
- **最小 Shiki バージョン宣言（`[package].shiki`）**: `[package]` に `shiki = ">=0.11"` のような SemVer 条件を書くと、実行中の `shiki` CLI が条件を満たさない場合にパッケージ名・要求条件・現在の CLI バージョンを示してエラー（`SHK-I004`）で停止します。
- **`[lint]` によるルール別重大度設定**: `[lint]` にルールコード（`SHK-W001`〜`SHK-W010`）またはルール名（`unused_parameter`、`formatting`、`unused_variable`、`unused_mut`、`unused_import`、`dead_function`、`unreachable_code`、`invalid_allow`、`unreachable_arm`、`lost_groups`）をキーとして `"allow"`（抑制）・`"warn"`（警告出力のみで終了コード 0）・`"deny"`（エラー出力で終了コード 1）を指定できます。`shiki lint --deny-warnings` は、残った警告が `"warn"` でも終了コード 1 にします。
- **`[capabilities]` / `[permissions]` は自己申告メタデータ専用**: マニフェスト内の `[capabilities]` や `[permissions]` は `shiki add` での確認用に表示される**自己申告のメタデータのみ**であり、**実行時権限を一切付与しません**。ファイル・ネットワーク・データベース・プロセスなどの実行時権限は、必ず `--policy`（[エフェクト・権限リファレンス](../../reference/effects/)）で明示的に許可してください。
- **`[statements]` でライブラリの SQL を配布**: `sqlite`・`postgres` をキーに、パッケージ内の JSON ファイル（文の名前から SQL へのオブジェクト）を指定します。内容はパッケージの SHA-256 に含まれ、`shiki.lock` が固定します。宣言だけでは権限を与えません。利用するアプリがポリシーの `statements_from` に名前を書いたときだけ許可されます（[データベースのガイド](../../guide/database/)）。パッケージの外を指すパス、シンボリックリンク、重複した名前は `SHK-I004` で拒否します。
- **`[patch]` で依存の取得元を 1 つに揃える**: 最上位の `shiki.toml` に `miyabi = { path = "../miyabi" }` や `miyabi = { git = "...", rev = "..." }` と書くと、間接的な依存も含めて、その名前のパッケージをすべて置き換えます。依存先に書かれた `[patch]` は無視します（[版の衝突の解決](../../guide/distribution/#依存の版の衝突を-patch-で解決する)）。

## ワークスペース一括実行（`[workspace]`）

リポジトリルートの `shiki.toml` に `[workspace]` と `members` を記述すると、複数パッケージをまとめて検査・整形・テスト・ビルドできます。`[package]` を持たない仮想ワークスペースルートと、`[package]` を併記したハイブリッドルートの両方に対応します。

```toml title="shiki.toml"
[workspace]
members = ["libs/core-lib", "apps/cli-app"]
```

```sh
shiki fmt --workspace --check
shiki check --workspace --locked --offline
shiki lint --workspace --fix
shiki test --workspace
shiki doc --workspace --format json
shiki build --workspace --target js

# 特定メンバーのみ実行（複数指定・カンマ区切り可）
shiki test -p core-lib
shiki check -p core-lib -p cli-app
shiki run -p cli-app                      # 1 つのメンバーを実行する
shiki check --workspace -p core-lib       # --workspace と -p の併用時は指定メンバーに絞り込む
shiki check --workspace ./path/to/ws      # DIRECTORY からワークスペースを探索する
```

- **対応コマンドと既定動作**: `fmt`・`check`・`lint`・`test`・`doc`・`build` の 6 コマンドが `--workspace` および `-p <member>` / `--package <member>` に対応します。仮想ワークスペースルートでパスを省略して実行すると、既定でワークスペース全体を実行します。`run` は `-p` で選んだ 1 メンバーだけを実行し、`--workspace` には対応しません。非対応コマンドへの `--workspace` / `-p` 指定は終了コード 2 で拒否されます。
- **フラグとパスの組み合わせ規則**:
  - `--workspace -p a`（または `--workspace --package=a`）: ワークスペースモードで対象をメンバー `a` に絞り込みます。
  - `--workspace DIRECTORY` / `-p a DIRECTORY`: `DIRECTORY`（およびその親ディレクトリ）からワークスペースルートを探索します。
  - 明示的なファイルパスとの併用（例: `shiki check --workspace src/main.shiki`）は終了コード 2 で拒否されます。
  - 複数メンバー選択時は単一ファイル出力オプション（`build` の `-o`、`test` の `--junit`・`--coverage-lcov`）を終了コード 2 で拒否します（`-p <member>` で 1 メンバーのみ選択した場合は利用可能です）。
- **決定的な実行順序と厳格な検証**: メンバー間のパス依存を解析して依存先→依存元のトポロジカル順（同順位はパッケージ名・正規化相対パスの辞書順）で実行します。空の `members = []`（ハイブリッドルート含む）・ワークスペース外へのパス脱出（`..` やシンボリックリンク）・重複パス・パッケージ名衝突・ネストした `[workspace]`・直接および間接のメンバー間循環依存はエラーで拒否されます。
- **メンバーごとの独立 `shiki.lock` とバージョンずれ警告**: 各メンバーはそれぞれ独立した `shiki.lock`（スキーマ 1）を保持し、`--locked`・`--offline` などのフラグは選択された全メンバーに伝播します。`--format json` 時は 6 コマンドすべてが標準出力に単一の有効な JSON ドキュメントを出力し、標準エラーを汚しません。複数メンバーが同じ外部依存（レジストリまたは Git）を異なるバージョン・コミット SHA の集合へ解決している場合は（既存の `shiki.lock` またはロック未作成メンバーの非永続解決を通じて）、標準エラー（`--format json` 時は `versionDrift` フィールド）に明確な警告を出力します。
