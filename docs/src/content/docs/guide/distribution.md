---
title: 依存の固定とオフライン実行
description: ライブラリをディレクトリに公開し、バージョンと SHA-256 を固定して別の環境で同じ依存を使います。
---

2 人で同じアプリを開発しているとき、片方だけ新しいライブラリを使うと、同じソースでも結果が変わることがあります。ここでは [CLI](../start/) と空のディレクトリを用意して、どの版を使うかを `shiki.lock` に記録します。

## ライブラリを公開する

```sh
shiki new numbers --lib
shiki new demo
shiki test numbers
shiki publish numbers --registry store
```

`numbers` の初期バージョンは `0.1.0` です。次の関数とテストが生成されます。

```shiki title="numbers/src/lib.shiki"
pub fn double(n: Int) -> Int { n * 2 }

@test fn doubles() { assert double(21) == 42 }
```

`store/numbers/0.1.0.json` ができます。`store` は自分で管理するディレクトリです。`publish` はインターネットに送信しません。ほかの人にも配るときは、`shiki.toml` の全文と `src` 配下のすべての `.shiki` ファイルに秘密情報がないことを確認してください。ライセンスは `[package]` に `license = "MIT"` のように実際の条件に合わせて記載します。

同じ版には上書きできません。変更を公開するときは `version` を更新します。公開するライブラリの依存にはバージョン指定を使います。シンボリックリンクとパス依存を含むライブラリは公開できません。

## アプリで版を選ぶ

```sh
cd demo
shiki add numbers --version '^0.1' --registry ../store
shiki lock --registry ../store
```

`add` はレジストリに条件を満たす版があることを確かめてから、`shiki.toml` に `numbers = "^0.1"` を書き込み、`Added numbers (registry, version ^0.1)` と表示します。版の条件はレジストリなしには解決できないため、`--registry DIR` も環境変数 `SHIKI_REGISTRY` もないときは `no registry configured` で失敗します。`lock` が条件を満たす最新の通常版を選びます。ここでは `0.1.0` 以上、`0.2.0` 未満が対象です。特定の版だけを許すなら `=0.1.0` を使います。公開名にハイフンが入るときは `numbers = { package = "my-numbers", version = "^0.1" }` のように別名を指定できます。

```shiki title="demo/src/main.shiki"
import numbers

fn main() effects { Console } {
  println(numbers.double(21))
}
```

```text title="実行結果"
42
```

```sh
shiki check --locked
shiki run --offline
shiki test --offline
shiki sbom --offline > sbom.json
```

`run` が `42` を表示し、`test` はこのパッケージのテストを実行します。`sbom.json` は CycloneDX 1.6 形式のソフトウェア部品表です。`components` の各依存に、版、SHA-256、宣言されたライセンスや効果を記録します。`dependencies` の参照をたどると間接依存も分かります。

## 別の環境で再現する

`shiki.toml` と `shiki.lock` をソースと一緒に Git にコミットします。`.shiki/cache` は再生成できるので Git の対象から外します。新しい環境では信頼できるレジストリを用意して、次の順で実行します。

```sh
shiki check --locked --registry ../store
shiki run --offline
```

| 操作 | 動作 |
| --- | --- |
| `--locked` | ロックを必須にし、足りないキャッシュだけを指定のレジストリから取得して照合します。 |
| `--offline` | ロックを必須にし、レジストリを参照せずに検査します。キャッシュがなければ失敗します。 |
| `shiki lock` | 依存を再解決します。版やハッシュの差分、追加された効果の警告を確認してからコミットします。 |

`--registry` は実行場所を基準に解釈します。環境変数 `SHIKI_REGISTRY` でも指定できます。ロックがあるプロジェクトでは通常の `run` もその内容を検査します。これらのオプションは**パッケージのディレクトリ**に対して使います。`--offline` が制限する範囲は依存の取得です。プログラムの外部接続には引き続き [ホストの権限設定](../async/) が適用されます。

## ビルドした成果物を配布する

ネイティブ実行ファイルや WASI Preview 1 モジュールを渡す場合は、[ビルド経路](../build/)も確認してください。必要な標準ライブラリのプロバイダーは直接出力時にリンクされます。ネイティブ実行ファイルにソース本文は入りません。WASI Preview 1 で実行系を同梱する経路と、非推奨の `--pipeline legacy` では、成果物に**ソース本文と診断用パス**も入ります。WASI で直接出力だけを許可するには `shiki build app.shiki --target wasm --pipeline core` のように指定します。

## 変更が検出されたとき

`SHK-I004` が出たら、マニフェストや [パス依存](../../next/packages/) の変更を確認します。アプリ自身のソースは自由に編集できます。ロックがあるときの `add` と `remove` は、ほかの依存の固定を保ったまま `shiki.lock` も更新します。未固定のレジストリ依存の解決にレジストリが必要なのに指定がない場合は、`shiki lock --registry DIR` を促す注記を表示します。

[パス依存](../../next/packages/) のソースを編集してロックが古くなった場合、`--locked` も `--offline` もない `check`・`run`・`test` などはロックを更新して続行し、`note: refreshed …/shiki.lock for changed path dependencies` を表示します。レジストリ依存や Git 依存、アプリ自身の `shiki.toml` の変更は自動では更新しません。`--locked` を付けると、パス依存の変更でもこれまでどおり失敗します。

ハッシュが一致しない場合は作業を止め、信頼できるロックと配布元を確認します。壊れたキャッシュだけを退避して `--locked --registry ../store` で取り直せます。ハッシュの一致だけでは作者の身元やコードの安全性は確認できません。

## リモートの配布元を検証する

配布者から **別の信頼できる経路で** 入手した Ed25519 公開鍵を `PUBLIC_KEY` に設定します。値は 32 バイトの生の公開鍵を表す 64 桁の 16 進数です。次の URL、パッケージ名、版は例です。

```sh
shiki mirror https://packages.example.org/v1/ numbers 0.1.0 "$PUBLIC_KEY" --registry verified > receipt.json
shiki lock demo --registry verified
shiki run demo --offline
```

`mirror` は指定した版の署名と本体だけを取得し、配布先の URL、名前、版、ファイル全体の SHA-256 に対する署名を確認します。検査に成功するとディレクトリに追加し、署名を含む検証記録を標準出力に書きます。失敗した場合は登録せず、同じ版の異なる内容は上書きしません。

信頼する鍵で検査したパッケージ専用に空のディレクトリを用意してください。依存先も版と鍵を確認して個別に取り込みます。`lock` はディレクトリにある版から選ぶため、別の方法でファイルを追加しないでください。署名は配布者の鍵と内容を結び付けます。コードの権限や安全性は別途確認します。

### 配布者の署名手順

`shiki publish` で作成したファイルに対し、OpenSSL 3 と Ed25519 鍵を使う例です。署名対象の URL は末尾のスラッシュを含む正規化済みの URL とします。

```sh
hash=$(openssl dgst -sha256 -r store/numbers/0.1.0.json | cut -d ' ' -f 1)
printf 'shiki-mirror-v1\n%s\n%s\n%s\n%s\n' https://packages.example.org/v1/ numbers 0.1.0 "$hash" > statement.txt
openssl pkeyutl -sign -inkey publisher.pem -rawin -in statement.txt -out store/numbers/0.1.0.sig
```

配布先には `numbers/0.1.0.json` と `numbers/0.1.0.sig` を置きます。秘密鍵は配布ディレクトリの外で管理します。

## Git / GitHub リポジトリを直接依存にする

中央レジストリを用意せずに、GitHub・GitLab・社内 Git サーバー・ローカルの `file://` リポジトリから直接パッケージを取り込めます（[ADR 0098](https://github.com/ks250206/shiki-lang/blob/main/specification/0098-git-dependencies.md)）。

```sh
shiki add math --git github.com/owner/shiki-math --tag v1.2.0
shiki add math --git github.com/owner/shiki-math --version '^1.2'
shiki add dev  --git https://gitlab.com/org/repo --branch main
shiki add pin  --git https://github.com/owner/repo --rev a1b2c3d4e5f6
shiki add sub  --git github.com/owner/monorepo --tag v1.2.0 --subdir packages/sub
```

- `shiki add` は取得したパッケージ（および間接依存）の宣言された `effects` と `[capabilities]` / `[permissions]` の要約を表示し、`shiki.toml` と `shiki.lock` を更新します。なお、`[capabilities]` / `[permissions]` は**自己申告のメタデータ専用**であり、**実行時権限を一切付与しません**（実行時のアクセス制御は厳密に `--policy` だけで行われます）。
- `shiki.lock` には解決された **40 桁のコミットハッシュ (`rev`)** と **パッケージ内容の SHA-256 (`sha256`)** の両方を記録します。リモート側でタグが強制移動（リタグ）された場合、`shiki check --locked` や `shiki lock` は改ざんとして即座に拒否します。
- URL の末尾の `.git` や `/`、ホスト名の大文字と小文字だけが違う依存は、同じリポジトリとして扱います。同じコミットなら 1 つのパッケージにまとまり、互いの型をそのまま受け渡せます。以前の `shiki.lock` に別々に記録されている場合は、`shiki lock` を実行するとまとまります。
- ローカルキャッシュ（`$SHIKI_CACHE_DIR/git`、未指定時は `~/.shiki/cache/git`）にベアミラーと検証済みバンドルを保存するため、`shiki run --offline` はネットワークやリモート Git へ一切接続せずに実行できます。
- プライベートな GitHub リポジトリは `GITHUB_TOKEN`（または利用可能な場合の `gh auth token`）を Git の環境変数スコープ付きヘッダーで認証します。トークンは `shiki.toml`・`shiki.lock`・キャッシュ・ログへ一切書き出されません。GitHub がトークンを拒否したときは、トークンなしで 1 回だけ試し直すので、期限切れの値が環境に残っていても公開リポジトリは取得できます。それでも拒否されれば、使ったトークンの出どころ（`GITHUB_TOKEN`・`GH_TOKEN`・`gh`）をエラーに示します。
- 中央レジストリなしでのパッケージ発見には、GitHub リポジトリトピック `shiki-package` の付与を推奨します。

### 依存の版の衝突を `[patch]` で解決する

アプリとライブラリが同じ Git パッケージの別のコミットを求めると、`shiki lock` は `conflicting versions` で止まり、どのパッケージがどのコミットを求めたかを示します。アプリの `shiki.toml` に `[patch]` を書くと、依存全体で使うものを 1 つに決められます（[ADR 0480](https://github.com/ks250206/shiki-lang/blob/main/specification/0480-package-patches-and-token-fallback.md)）。

```toml title="shiki.toml"
[patch]
miyabi = { git = "https://github.com/ks250206/miyabi.git", rev = "b9395723ea9080012eb9f8e4540300d9a6005951" }
```

手元の変更を試すときは、作業中のディレクトリを指定します。ライブラリ側の書き換えはいりません。

```toml title="shiki.toml"
[patch]
miyabi = { path = "../miyabi" }
```

- 左辺は置き換えるパッケージの `package.name` です。`[dependencies]` で付けた別名ではありません。値には Git 依存とパス依存の書き方がそのまま使えます。
- 間接的な依存も含めて、その名前のパッケージを求めるすべての箇所が同じものを使います。求められた版と互換性のない版に替えると、`shiki lock` が警告します。
- 効くのは最上位のパッケージだけで、依存先の `shiki.toml` にある `[patch]` は無視します。[ワークスペース](../../next/packages/#ワークスペース一括実行workspace) のルートに書いた `[patch]` は、全メンバーに効きます（メンバー自身の指定が優先）。
- `shiki.lock` は、そのパッケージの `patched` に元の版とコミットを記録します。`[patch]` を変えたら `shiki lock` を実行してください。
- 新しくロックを作るときは、名前を調べるために元のコミットも取得します。
