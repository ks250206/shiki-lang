# 0068 — ファイルアクセスのルートを 1 つに統一する

提案。[0015](0015-file-access.md) と [0065](0065-host-files-process.md) の `read_root`・`create_root`・`modify_root` を、1 つのルートと操作の許可に置き換える。

## 背景

現行は操作ごとに別のルートからパスを解決する。`Fs.exists("sum.csv")` は `read_root`、`Fs.remove("sum.csv")` は `modify_root`、`Fs.write_text("sum.csv", …)` は `create_root` を基準にするため、同じ相対パスが操作によって別のファイルを指す。CLI で「出力が存在すれば `--force` で上書きする」処理を書くと、存在確認と削除と書き込みがすべて別のディレクトリを見てしまう。`write_text` は新規作成のみで、上書きの手段もない。

## 決定

ポリシーに `files` を追加する。

```json
{"files": {"root": "workspace", "allow": ["read", "create", "modify"]}}
```

- すべての `Fs` 操作は `root` 1 つから相対パスを解決する。絶対パス、親要素、NUL、コロン、バックスラッシュの拒否、ディレクトリハンドルからの解決、ルート自体の変更禁止は従来どおり。
- `allow` は `read`（読み取り・一覧・存在確認・メタデータ）、`create`（新規作成・ディレクトリ作成）、`modify`（追記・上書き・名前変更・削除）の部分集合。暗黙の相互許可はない。
- 上書きは新しい `Fs.replace_text(path, text)` と `Fs.replace_bytes(path, data)` で行う。同じディレクトリの一時ファイルに書いてから名前を変えるので、途中で失敗しても元のファイルは残る。対象が存在しなければ `create` も必要。`write_text`・`write_bytes` は従来どおり新規作成のみ（既存なら `Err`）。
- `std.fs` に同名のラッパーを追加する。
- `files` と従来の 3 キーは同時に指定できない（ポリシー読み込みエラー）。従来のキーは Edition 2026 の互換性のため残し、ガイドと例は `files` に移行する。
- `file_limit`（既定 4 MiB）は `replace_*` にも適用する。
- JavaScript 出力のホスト（CLI の `--policy` と、公開関数に渡すホストのオプション）も同じ `files` を受け付ける。JS には変更の操作がないため、`modify` は受け付けるが効果を持たない。

## ADR 0067 との関係

`replace_text(path, text)` は対象のパスを先頭の引数に置き、`write_text` と同じ並びにする。ホスト操作として `Async` と `FileSystem` を宣言し、許可がない場合・存在しない場合・途中で失敗した場合はすべて `Result` の `Err` で返す。`exists` のように該当なしが正常な結果になる操作は `Ok(false)` を返す。

## 検証

同じ相対パスで `exists`・`write_text`・`replace_text`・`remove` が同じファイルを指すこと、`allow` の各組み合わせでの許可と拒否、上書きの途中失敗で元の内容が残ること、従来キーとの併用の拒否、従来キーだけのポリシーが今までどおり動くことを試験する。
