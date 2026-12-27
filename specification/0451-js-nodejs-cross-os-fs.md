# ADR 0451 — Node.js の FileSystem で親ディレクトリを固定する条件

2026-12-27 · [#823](https://github.com/ks250206/shiki-lang/issues/823) · v0.14.0 / 14.2b · 承認済み

## 判断

[親 Epic #818 の判断 2](https://github.com/ks250206/shiki-lang/issues/818) に従い、
生成した ESM が標準の Node.js 24 以上だけで実行でき、各操作が開いた親ディレクトリを
基準に完結する場合に限り、実ファイルへのアクセスを許可する。判定は ESM の実行時に行う。

| 実行環境 | 許可する操作 | 根拠 |
| --- | --- | --- |
| Linux、信頼できる procfs の `/proc/self/fd` が利用可能 | 従来の 8 操作に `Fs.exists` を追加 | 開いている親の fd から一要素ずつ解決できる |
| macOS（APFS を含む） | ファイル権限の付与を拒否 | `/.vol` は改名後も使えたが、名前空間を再探索する |
| Windows | ファイル権限の付与を拒否 | Node の公開 API では親ハンドルを指定して子を解決できない |
| その他の OS、Node のない環境、必要な procfs が使えない Linux | 同じ拒否 | 代替のパス探索に切り替えない |

拒否はホストのファイル権限に限る。権限なしの実行、スコープ内の代替ハンドラ、
他のホスト操作、ESM の import は引き続き利用できる。ネイティブアドオン、外部コマンド、
プロセス全体の作業ディレクトリの変更には依存しない。`process.chdir` は並行する呼び出しを
巻き込むため採用しない。Node 26 の実験的な `node:ffi` は Node 24 LTS にないため対象外とする。

## 保証の単位と Linux の基準

ホストがポリシーのルートとそのオープン時の名前解決、マウントと procfs を管理する。
保証の起点は開いたルート。ゲストが指定するその下の名前は並行して変わり得る。
親を検査してからフルパスを開き直すと、その間の改名やリンクへの変更で別の親を参照し得る。
これは `realpath` でルート配下と判定した場合も同じで、作成・切り詰め後の照合では
副作用を取り消せない。末尾も `lstat` 後の通常の open でリンクをたどり得る。

[host.mjs](../crates/shiki-cli/src/backend/javascript/host.mjs) の `fileOp` と `replaceFile` は
[procfs の fd 参照](https://man7.org/linux/man-pages/man5/proc_pid_fd.5.html) に
検証済みの一要素だけを足す。各中間ディレクトリを
[`O_RDONLY | O_DIRECTORY | O_NOFOLLOW`](https://man7.org/linux/man-pages/man2/open.2.html)
で開き、操作が完了するまで fd を保持する。従って元の親の名前を再利用しても、
次の探索は開いたディレクトリから始まる。`fd/N/link/item` をまとめて開くと
`O_NOFOLLOW` が効くのは末尾だけで、途中のリンクをたどる。保留中のパス操作がすべて
終わるまで fd を閉じない。番号が再利用されると別のディレクトリを指すためである。
読み取り権限のない検索専用ディレクトリ（`--x`）では、通常権限の `O_RDONLY` が
`EACCES` となる。移動したディレクトリの現在の絶対位置、
ハードリンク先の由来、同時更新に対するスナップショットは保証の範囲外とする。

| 操作 | 末尾での処理 |
| --- | --- |
| `Fs.read_text`, `Fs.read_bytes` | `O_NOFOLLOW \| O_NONBLOCK` で読み取り用に開き、同じ fd で通常ファイルの確認と読み取りを行う |
| `Fs.list` | 対象ディレクトリまで固定し、その fd 経由で列挙する |
| `Fs.write_text`, `Fs.write_bytes` | `O_CREAT \| O_EXCL \| O_NOFOLLOW` で新規作成し、その fd に書く |
| `Fs.create_dir` | 固定した親の下に一要素だけ `mkdir` する。既存のリンクも作成失敗になる |
| `Fs.replace_text`, `Fs.replace_bytes` | 同じ親に一時ファイルを排他的に作成し、書き込み・同期後に両名を同じ親から `rename` する。失敗時の `unlink` も同じ親を使う |
| `Fs.exists` | 固定した親で末尾を一度だけ `lstat` する。結果を後続操作の許可に使わない |

[ADR 0178](0178-javascript-formats-time-and-replace.md) の置換では末尾のリンクを事前に拒否する。
検査後に宛先がリンクになっても、rename はリンクの指すファイルへ書き込まない。
一方、検査時の宛先の存続やモード、rename 元や失敗時の削除対象が作成時と同じ inode であることは
保証できない。例えば検査後に宛先が消えると、rename はその名前を新たに作り得る。
既存項目だけの変更や一時ファイルの所有を厳密に要求する運用では、他の書き手による
同じ名前の変更を排除する必要がある。親の固定だけから置換全体の原子性を推論しない。

## macOS での実測

macOS 27.2.1（26B131、Darwin 27.2.0、arm64）、APFS、Node.js **v24.22.0** と
**v26.13.0**（ともに arm64、libuv 1.52.1）で同じ結果を得た。
各試行で `/tmp` の下に専用ディレクトリを作り、通常ファイルと相対リンクを用意した。
フラグ比較の起点は一時ディレクトリの実パスとし、`/tmp` 自体のリンクの影響を分離した。
終了時に全 fd を閉じて試験用ツリーを削除し、消失を確認した。

| 試験 | 両バージョンの結果 |
| --- | --- |
| `openSync` でディレクトリを `O_RDONLY`、次に `O_RDONLY \| O_DIRECTORY \| O_NOFOLLOW` で開く | どちらも `fstatSync().isDirectory()` が真。後者はディレクトリへのリンクで `ENOTDIR`。Promise 版も実ディレクトリを開けた |
| `O_NOFOLLOW`（0x100）で読み取り | 末尾のリンクは `ELOOP`。親だけがリンクなら読み取り成功 |
| SDK の `sys/fcntl.h` にある `O_NOFOLLOW_ANY`（0x20000000）を数値で渡す | 通常パスは成功。親・末尾の各リンクと `/tmp` 経由は `ELOOP`。Node の定数にはない |
| `O_RDWR \| O_CREAT \| O_EXCL \| O_NOFOLLOW` | 新規作成成功。既存ファイルとリンクはともに `EEXIST` |
| 作成した fd で `writeSync`、`ftruncateSync`、`fstatSync`、`readSync` | `abc` の 3 バイトを書き、2 バイトに短縮。サイズ 2、読み出しは `ab` |
| ディレクトリ fd からの子の open | `/proc/self/fd/<fd>/item` と `/dev/fd/<fd>/item` は `ENOENT`。`/dev/fd/<fd>` の列挙は `ENOTDIR` |
| `node:fs`、`node:fs/promises`、`FileHandle` の公開 API | `openat`、`fstatat`、`mkdirat`、`renameat`、`unlinkat`、`fdopendir`、`fcntl`、`fchdir` は未提供。`F_GETPATH` 定数も未公開 |

`fstatSync(fd, {bigint:true})` の `dev` と `ino` を十進で連結した `/.vol/<dev>/<ino>`
では、ディレクトリの ID が一致し、子の読み出しと列挙に成功した。親を改名して元の名前に
別のディレクトリを置くと、通常パスは新しい内容、`/.vol` は元の内容を返した。
元の fd を閉じた後も同じ ID で読み出せた。子の open に数値の `O_NOFOLLOW_ANY` を加えても成功し、
末尾のリンクに対する `lstat` はリンクを返し、`O_NOFOLLOW` の open は `ELOOP` になった。
改名後の `/.vol` 経由の新規作成、`mkdir`、`rename`、`unlink` は同期版・Promise 版とも成功した。

この逐次試験で分かるのは改名**後**の解決までである。Apple の公開 XNU では
[`vfs_getrealpath` が ID からパスを組み立て](https://github.com/apple-oss-distributions/xnu/blob/f6217f891ac0bb64f3d375211650a4c1ff8ca1ea/bsd/vfs/vfs_lookup.c#L2330-L2455)、
[`namei` がその文字列に切り替え](https://github.com/apple-oss-distributions/xnu/blob/f6217f891ac0bb64f3d375211650a4c1ff8ca1ea/bsd/vfs/vfs_lookup.c#L373-L447)、
[再探索での ENOENT を再試行する](https://github.com/apple-oss-distributions/xnu/blob/f6217f891ac0bb64f3d375211650a4c1ff8ca1ea/bsd/vfs/vfs_lookup.c#L706-L741)。
別の公開版 [xnu-12377.121.6 の照合](https://github.com/apple-oss-distributions/xnu/blob/xnu-12377.121.6/bsd/vfs/vfs_lookup.c#L752-L759)
は変換先の vnode を比較するが、[ID に子要素が続く場合](https://github.com/apple-oss-distributions/xnu/blob/xnu-12377.121.6/bsd/vfs/vfs_lookup.c#L2555-L2572)
は比較元を解放する。従って `/.vol/<dev>/<ino>/child` にこの照合は及ばない。
試験機で親のさらに上のディレクトリを一時的にモード 000 にすると、開いた親の fstat は成功し、
`/.vol` 経由の子の stat は `EACCES` となった。公開版と試験機のビルドは同一とは限らない。
変換と再探索の間に別の実ディレクトリが同名で存在すれば、リンクも ENOENT も生じない
可能性がある。これはソースからの推論で、競合による誤参照を実測したわけではない。

追加試験では、Node 24 から絶対パスに `/.nofollow` または `/.resolve/1` を付けると
mkdir、rename、unlink でも途中のリンクを `ELOOP` で拒否できた。
Node 26 で `/.resolve/512/.vol/<dev>/<ino>/…` は基点を越える `..` を拒否したが、
基点内の `dir/../item` とリンクを許した。`513` はリンクも拒否し、`515` は内部の `..` も拒否した。
[RESOLVE_* の定義](https://github.com/apple-oss-distributions/xnu/blob/xnu-12377.121.6/bsd/sys/paths.h#L36-L54)
は Apple の非公開 API 用で、この版には 512 自体がない。これらの制限や `O_NOFOLLOW_ANY` では
実ディレクトリの同一性を保証できず、`F_GETPATH` もパスを返すだけである。
一要素でもルートの再探索を排除できる公開契約がない。

## Windows の判定（公開 API とソースの調査、実機未測定）

[Node.js 24 の fs API](https://nodejs.org/docs/latest-v24.x/api/fs.html) では、既に開いたファイルでの
stat、読み書き、短縮はできる。子の open、列挙、名前の変更には親ハンドルを渡せない。
[同梱 libuv の Windows 定義](https://github.com/nodejs/node/blob/v24.22.0/deps/uv/include/uv/win.h#L677-L697)
では `UV_FS_O_NOFOLLOW` と `UV_FS_O_DIRECTORY` は 0 である。
[Windows 実装](https://github.com/nodejs/node/blob/v24.22.0/deps/uv/src/win/fs.c) は
パスで `CreateFileW`、`CreateDirectoryW`、`MoveFileExW` を呼ぶ。
削除時に再解析ポイント自体を開く処理でも、その名前までの親をパスで解決する。

親のジャンクションや他の[再解析ポイント](https://learn.microsoft.com/en-us/windows/win32/fileio/reparse-points-and-file-operations)
が検査後に変わると、次の open や mkdir、rename の片側、削除の対象が別の親に移り得る。
末尾だけの排他的作成は親を限定せず、既存ファイルの読み取りで末尾をたどらない保証にもならない。
[NT のハンドル相対オープン](https://learn.microsoft.com/en-us/windows/win32/api/winternl/nf-winternl-ntcreatefile)
と各要素の再解析制御を使う Native 側の検討（#822）は、標準の Node.js に適用できない。

## 実装と診断

1. [lower.rs](../crates/shiki-cli/src/backend/javascript/lower.rs) の `hostTask` の列挙に
   `Fs.exists` を加える。ファイル処理は `host.mjs` にあり、独立した `fs.mjs` はない。
   `fileOp` で読み取り権限に分類し、作成処理に進む前に真偽値を返す。
   [ADR 0065](0065-host-files-process.md) と [インタプリタ](../crates/shiki-interpreter/src/host/files.rs)
   に合わせ、`read_root` または `files.allow` の `read` を要求する。欠如は
   `Err("permission denied: Fs.exists")`。空文字、絶対パス、親要素、NUL、コロン、
   バックスラッシュは `Err("expected a relative path inside the granted directory")`。
2. `.` と `./` は開いたルートで真。重複区切りと途中の `.` を除く前に末尾の `/` と
   `/.` を記録し、ディレクトリを要求する場合は最後までリンク禁止でディレクトリを開く。
   通常の末尾は壊れたリンクも含め、項目自体があれば真。親または末尾の探索の
   `ENOENT` だけを `Ok(false)` にする。`ENOTDIR` は `Err("not a directory: <guest>")`、
   `EACCES` と `EPERM` は `Err("permission denied: <guest>")`。他は既存の `hostTask` の
   エラー変換に渡す。ディレクトリを要求するリンクも拒否する点は、ルート内のリンクを
   たどり得るインタプリタより厳しい。`existsSync` や包括的な例外の握り潰しは使わない。
3. 変更前の `runHost` は有効なルート指定がある非 Linux 環境で、コードを持たない
   `Error` を投げる。両版の Node で変更前のランタイムの `expose` 経由でも確認した。
   メッセージを **`FileSystem requires Node.js on Linux with /proc/self/fd`**
   に保ち、CLI と直接実行は `fail("0:0:0", "SHK-B002", message)`、非ゼロ終了、
   ESM は同じ本文と `code: "SHK-B002"` を持つ Error で Promise を拒否する。
   [ADR 0448](0448-js-host-runtime-error-elimination.md) のポリシー検証後、ゲスト実行前に判定する。
   CLI 用の呼び出しを [bindings.rs](../crates/shiki-cli/src/backend/javascript/bindings.rs) で区別し、
   不正な CLI ポリシーの `SHK-I005`、権限なしの操作の `Err` と分ける。
4. Linux ではルートを開いた時点で fd の stat と procfs 経由の stat の `dev`・`ino` を
   BigInt で照合する。procfs が使えない場合は上記の起動エラーとする。
   `exists` の ENOENT でも親の fd 参照が有効であることを確かめ、参照が消失した場合は
   同じ本文の Shiki の `Err` を返す。削除後もリンク数が正の共有ファイルシステムが
   あるため、リンク数 0 に加え、procfs の fd 参照に付く ` (deleted)` も確認する。
   文字列は再探索に使わない。実名がこの接尾辞で終わる場合も判別できないため、
   その親での不在判定とルート自体の存在確認は安全側に倒して `Err` とする。
   統一ルートは許可ごとに開き直さず、一つのハンドルを
   共有する。各操作の中間 fd と実行単位のルートを各々の `finally` で一度だけ閉じる。

[インタプリタの Fs 一覧](../crates/shiki-interpreter/src/host.rs) の 29 操作のうち、残る 20 操作の
`metadata`、`append_text`、`rename`、`remove`、`create_temp_dir`、`create_temp_file`、
`remove_temp`、`lines`、`next`、`close`、`csv`、`next_record`、`close_records`、
`open_reader`、`create_writer`、`append_writer`、`read_at`、`seek`、`position`、`write_at`
は今回追加しない。到達する未対応呼び出しはビルド時に `SHK-B001`
（直接呼び出しの例は `unsupported on the js target: Fs.metadata`）とする。
`std.fs.exists` が動いても、`metadata` を使う `std.fs.is_file` と `is_dir` は未対応のままである。

## 検証と文書

- [JavaScript 統合試験](../crates/shiki-cli/tests/javascript.rs) で Linux の既存の権限、
  統一ルート、置換試験を維持する。直接呼び出しと `std.fs.exists`、CLI と ESM、
  通常ファイル、ディレクトリ、欠けた親と末尾、末尾リンク、末尾区切り、不正パス、
  読み取り権限の有無を検証する。親を開いた後に試験用の同期点で改名し、同名の
  別ディレクトリを置いても元の親だけを参照することを確認する。外向きリンクを
  途中に含む操作は失敗し、外部の試験用ファイルと一覧が変わらないことを確認する。
  procfs 参照失敗はテスト内の代替 fs で再現する。
- macOS と Windows では `filesystem_rejects_unsupported_platform` を追加する。
  有効な `files` および各従来ルートで、`shiki run --target js`、生成 ESM の直接実行と
  import 後の呼び出しが上記の診断でゲスト実行前に失敗することを確認する。
  ルートやスタックの非表示、ファイルの不変、権限なしの `Err`、代替ハンドラの成功も調べる。
  [既存の拒否試験](../crates/shiki-cli/tests/quick_wins_batch2.rs) の文言を保つ。
- [CI](../.github/workflows/ci.yml) の Node 24 で Linux は
  `cargo test --locked -p shiki-cli --test javascript -- --ignored` を実行する。
  `platform-native` の macOS と Windows にも
  `cargo test --locked -p shiki-cli --test javascript filesystem_rejects_unsupported_platform -- --ignored --exact`
  を追加し、成功件数が 1 以上であることも検査する。[ADR 0039](0039-javascript.md) と
  [日本語](../docs/src/content/docs/guide/javascript.md)・[英語](../docs/src/content/docs/en/guide/javascript.md)
  のガイドに対応操作、拒否環境、診断、リンクの扱いを反映する。
- Wave 2 統合時に Wave 1 の検査器と合わせて `docs/src/target-support.mjs` の JS で
  `Fs.exists` を対応済みに更新する。このブランチでは同ファイルを変更しない。
- Stage 2 の `compiler/*.shiki` は無変更（Core 増減 0）。Stage 0 凍結 33 ファイル、
  `specification/stage0-seed.json`、ルートの `Cargo.lock` と各 ABI を維持する。
  個人のホスト名・ユーザー名・ローカルパス・メールアドレスを記録しない。
