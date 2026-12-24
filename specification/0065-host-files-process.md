# 0065 ディレクトリの変更と子プロセスの入出力

対象はネイティブ CLI の標準インタプリタ。呼び出しは `Async` と該当エフェクトを必要とし、`await` 後の型は `Result[T, String]`。実行権限は既定で拒否する。ホストの許可は引き続きポリシーファイルから与える。

## FileSystem

| 呼び出し | T | 必要なキー |
| --- | --- | --- |
| `Fs.exists(path: String)` | `Bool` | `read_root` |
| `Fs.metadata(path: String)` | `FileMetadata` | `read_root` |
| `Fs.append_text(path: String, text: String)` | `Unit` | `modify_root` |
| `Fs.rename(src: String, dst: String)` | `Unit` | `modify_root` |
| `Fs.remove(path: String)` | `Unit` | `modify_root` |

ルートはポリシーの親ディレクトリを基準に一度だけ開く。すべてのパスを対応するディレクトリハンドルから解決し、絶対パス、親要素、NUL、コロン、バックスラッシュを拒否する。`create_root` の新規作成、`modify_root` の既存項目の変更、`read_root` の読み取りに暗黙の相互許可はない。

`exists` は未発見なら `Ok(false)`、権限不足などの失敗なら `Err`。末尾のシンボリックリンクをたどらず、`metadata` は対象自体の `kind: String`（`file`、`directory`、`symlink`、`other`）、`size: Int`（バイト）、`modified_ms: Int`（Unix ミリ秒）を持つレコードを返す。

変更対象は通常ファイルまたはディレクトリで、ルート自体を除く。追記は既存の通常ファイルを追記専用で開き、書き込み前に現在のサイズとの合計が [file_limit](0015-file-access.md)（既定 4 MiB）以内であることを確認する。並行する別書き込みとのトランザクションは提供しない。名前変更は同じ `modify_root` 内で、移動先の置換はホスト OS の rename 規則に従う。ディレクトリ削除は空の場合のみ。

## Process

`Process.spawn(path: String, args: Array[String], stdin: String, env: Array[(String, String)], cwd: String)` の成功値は `ProcessOutput`。通常終了なら終了コードにかかわらず、`code: Int`、`stdout: String`、`stderr: String` を返す。出力は UTF-8。許可の不一致、起動失敗、終了コードのない終了、UTF-8 エラー、期限またはサイズの超過は `Err`。

`spawns` は許可の配列。1 件の許可に含まれる `argv` の先頭は実行ファイルの絶対パス、以降は全引数である。`env` は名前から値へのオブジェクト（既定は空）、`cwd` は絶対パスか現在のディレクトリを表す空文字（既定）。この 3 項目を完全一致で照合する。ゲスト側の環境キーの重複を拒否する。親の環境は継承せず、シェルは介さない。`stdin` が true の場合のみ空でない標準入力を許可する。入力は最大 64 KiB。

パイプは 3 本を同時に処理し、書き込み後に標準入力を閉じる。失敗時は直接起動した子プロセスを停止して回収する。子プロセス自身の OS 権限や、その子孫を隔離する仕組みは提供しない。

終了を待たない起動、512 KiB を超える出力、ディレクトリ単位の許可、10 分を超える期限は `starts` で別に許可する（[ADR 0376](0376-process-long-running-and-scoped-policy.md)）。`spawns` の規則は変わらない。

`Process.run` は従来の `processes` だけに従い、標準入力・標準エラーを無効にし、非ゼロ終了で失敗する。`std.columnar` と `std.hdf5` は `std.process.checked` を通じて新しい API を使う。`spawn` が起動前に権限を拒否した場合にだけ、同じパスと引数で旧 API の許可を調べる。起動済みのコマンドを再実行しない。

## ホストの制限

ポリシーの `timeout_ms` は 1〜600000（既定 10000）、`receive_limit` は 1〜524288 バイト（既定 65536）の整数。範囲外はポリシー読み込みエラー。通信と子プロセスの待機にはタイムアウトとタスク側のキャンセルの両方を適用する。受信量は TCP の読み取り、HTTP 本文、WebSocket メッセージ、子プロセスの出力ストリームごとに適用する。プロトコルのヘッダー、送信、ファイル、データ形式ごとの独立した制限は維持する。
