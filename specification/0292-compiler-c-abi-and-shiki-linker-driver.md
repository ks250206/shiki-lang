# 0292 コンパイラの C ABI と Shiki のリンクドライバー

決定（#455 Phase 4、#490）。ホストの `shiki-cli` にコンパイラ専用の
`shiki_compiler` cdylib を設ける。ADR 0286 の `shiki-rt` はこのライブラリに
依存しない。ドライバーは `compiler/main.shiki` の `link` サブコマンドから
`compiler/link.shiki` を呼び出す。Wasm ではエントリポイントを定義しない。

## C ABI v1

```c
#include <stdint.h>
#include <stddef.h>
int64_t shiki_emit_v1(const int64_t *directory, size_t n);
```

Issue #257 の FFI 仕様の `Array[Int]` 1 引数と `Int` 戻り値に対応する。
作業ディレクトリのパスは終端なしの Unicode スカラー列（1〜4095 要素、NUL 不可）。
呼び出し中は整列済みの読み取り可能な領域を変更せず保持する。ポインターを保存せず、所有権を移さない。
Rust の unwind は境界で捕捉する。プロセスの abort やメモリ枯渇は対象外。

作業ディレクトリの `core.json` は UTF-8。JSON のトップレベルは `abi`（ランタイム版、現在 3）、`sources`（file ID 順の
[パス, 本文] の配列）、`core`（同じ版の `ir::Program<ir::core::Function>` の
Serde JSON 表現）。ホスト ISA 固定。ID は整数、enum は外部タグ、span は
file, start, end のバイト位置。完全な入力例は
[minimal.json](../crates/shiki-cli/tests/selfhost_link/minimal.json)。
ソース本文を含めることで診断の行と列を復元する。ADR 0261 の表示用
`shiki-core v1` とは別の、同一リビジョン内で交換する形式とする。

| 戻り値 | 意味 | ドライバーの診断 |
| --- | --- | --- |
| 0 | 成功 | なし |
| 1 | 配列または JSON の不正 | SHK-B001 |
| 2 | ソース数不一致または Core 検証失敗 | SHK-B001 |
| 3 | Object 生成失敗 | SHK-B001 |
| 4 | 要求版または Object の ABI 不一致 | SHK-B002 |
| 5 | 作業ファイルの読み書き失敗 | SHK-B002 |
| 6 | コンパイラ内部の panic | SHK-B002 |

`ir::verify` の成功時だけ `native_codegen::verified_object` に渡す。
`shiki build` と同じフレーム表を生成し、Object の定義済みグローバル
`shiki_program_abi_version` と `shiki_program_frames` の先頭語を照合する。
指定ディレクトリに `program.o` と `shiki_rt::c_runtime_source()` の
`runtime.c` を新規作成する。両者を C99 ドライバーに渡し、コンパイル時にも
SHIKI_EXPECTED_ABI を検査する。失敗時に残った作業ファイルは呼び出し側が破棄する。

## 権限と公開

信頼するチェックアウト、ライブラリ、Core 生成元、出力先の親ディレクトリと
ツールチェーンでのみ使用する。Unsafe の許可はプロセス内の任意コード実行と
同等で、ファイル権限では制限できない。一般のゲストには許可しない。
Shiki が `Fs.create_temp_dir` で出力先に作業領域を確保し、`Fs.write_text`
で入力を書く。FFI の 65536 要素制限は JSON にかからない。失敗時はパスが有効で
書き込める場合に `error.txt` に理由を新規作成し、Shiki が診断に加える。

`shiki run compiler/main.shiki --stdin --policy POLICY -- link OUTPUT CC TARGET PREFIX`
の作業ディレクトリと files.root を出力先にそろえ、files.temp は `.` とする。
4 MiB を超える場合は --stdin を外し、PREFIX の後に入力の相対パスを指定する。
開発用の [ポリシー生成例](../crates/shiki-cli/examples/link_core/policy.rs) は
file_limit を 64 MiB に設定し、出力名の後にこの入力パスを受け取る。
実行ごとの PREFIX と最初の連番 1 から spawns の引数を固定する。
CC は単一の実行ファイル（既定は cc、Windows は clang）を絶対パスに解決する。
環境は PATH、テンポラリ変数、macOS の SDKROOT、Windows の SDK と MSVC の
関連変数に限定し、Env.list と process.with_env で許可値を渡す。
MSVC ではスタックを 16 MiB に設定する。

従来の `Process.run` は stderr を破棄し終了コードを失うので、Shiki 側では
構造化版の `std.process.run`（内部で `Process.spawn`）を使う。既存の
processes 権限を拡張しない。起動失敗、または非ゼロの終了コードと stderr は
SHK-B002 として JSON で標準エラーに出力し、再実行しない。成功したときだけ
Shiki が空でない通常ファイルをリンカーの実行権限を保って Fs.rename で公開する。出力のシンボリックリンク、
.shiki、ディレクトリを拒否する。作業領域は defer の Fs.remove_temp で成功・失敗とも破棄する。

## 再現と測定

```sh
cargo build -p shiki-cli
cargo run -p shiki-cli --example link_core -- ./demo < crates/shiki-cli/tests/selfhost_link/minimal.json
./demo
wc -c ./demo
cargo test -p shiki-cli --test selfhost_link -- --nocapture
```

macOS arm64、debug ビルド、システム cc で上記の最小例は 52,616 byte、
終了コード 0。macOS は libshiki_compiler.dylib、Linux は libshiki_compiler.so、Windows は shiki_compiler.dll を使用する。
テストは配列と Console を含む例、SHK-R001、SHK-R002、SHK-R005 を
`shiki build --pipeline core` と比較し、各実行ファイルのシンボル表を調べる。
