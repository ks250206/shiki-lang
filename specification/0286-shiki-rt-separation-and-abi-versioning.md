# 0286 shiki-rt の分離と Native ABI の版管理

決定（#455 Phase 4、#488）。ADR 0275、0277 のホスト用 Object と JIT の
値操作を、外部依存のない no_std クレート `crates/shiki-rt` に集約する。
Cranelift の呼び出し、コード生成、JIT シンボル登録はコンパイラ内に置く。
JIT は build.rs で jit_source() をコンパイルし、wasm ターゲットでは省略する。
開発用 AOT は program.o と c_runtime_source() から作った runtime.o をリンクする。
コンパイラ本体も Rust のオブジェクトリーダーも配布バイナリに含めない。

## 能力と依存関係

CAPABILITIES は下位ビットから次の順。既定は collections と math およびその依存。
ビットは選択した機能を表し、個々の Object が要求する権限を表さない。

| bit | feature | 責務 |
| --- | --- | --- |
| 0 | memory | RC ヘッダー、確保・解放カウンター、値と呼び出しの深さ、Trap と Context |
| 1 | utf8 | 入力の妥当性、検証済み文字列のスカラー数とバイト位置 |
| 2 | collections | memory と utf8 に依存。Array の COW、String、所有者・先頭・長さの Slice/StrView、ADT と環境 |
| 3 | math | memory に依存。符号付き 64 bit の検査付き演算と比較 |
| 4 | io | collections と math に依存。Console、標準エラー、終了処理を含む C99 ソースを提供 |
| 5 | regex | utf8 に依存。プログラム用 manifest の pattern に対応 |
| 6 | crypto | memory に依存。プログラム用 manifest の crypto に対応 |

Regex と暗号はプロバイダー選択用の記述だけを提供する。従来の Rust 経路では
`crates/shiki-cli/runtime/Cargo.toml` が pattern、crypto、files、environment、
entropy 等を個別に選択する。Console のためにこれらを有効にする必要はない。
Core の未対応操作は引き続き SHK-B001 で停止する。

## ABI とリンク手順

* 現在の版は 3。呼び出し規約、レイアウト、操作番号に互換性のない変更を
  加える際は Rust と shiki_rt.h の SHIKI_RT_ABI_VERSION を同時に更新する。
  64 bit ホストで Trap は 40 バイト、Context は 80 バイト。Rust と C99 の
  コンパイル時にサイズとフィールド位置を検査する。
* 従来の shiki_abi_version() を維持し、読み取り専用の
  shiki_program_abi_version を追加する。#490 の生成側も、このシンボルと
  shiki_program_frames の先頭にホストバイト順の u32 で版を格納する。
  CLI は cc 起動前に両方を読み、欠落・切断・不一致を SHK-B002 で拒否する。
  旧 Object は再生成する。dev-rt-v1 のキーには版、C ソース、ホスト、CC を含める。
* FFI では shiki_rt_check_abi(expected) が 1 の場合だけ呼び出せる。
  起動処理も両方の版を順に照合する。不一致なら期待値と実際の値を
  SHK-B002（標準エラー、テキストまたは JSON）で示し、終了コード 1 を返す。
  版の確認にプログラム側の関数を実行しない。版の一致はコードの安全性を保証しない。

## 再現

```sh
cargo tree -p shiki-rt --all-features
cargo check -p shiki-rt -p shiki-interpreter --target wasm32-unknown-unknown
cargo test -p shiki-rt
cargo test -p shiki-cli --test native_object
printf 'fn main() effects { Console } { println(42) }\n' > app.shiki
cargo run -p shiki-cli -- build app.shiki --target native --pipeline core -o app
nm app | grep -Ei 'shiki_program_main|cranelift|shiki_jit'
otool -L app  # Linux: ldd app
```

依存ツリーは shiki-rt のみ。上記の nm 検索では shiki_program_main のみが該当する。
native_object は実物の Object の各版を 99 に変更し、リンク前の拒否を検証する。
別途 cc で版 99 のスタブを直接リンクし、テキストと JSON の両方で
「expected 3, found 99」となり main の出力がないことを確認する。

#488 の検証環境は macOS（arm64）。上記のアプリは 42 を出力し、otool -L で
確認した動的依存は libSystem.B.dylib のみだった。SHIKI_EXPECTED_ABI=99 を
指定した C99 のコンパイルもヘッダーの版検査で失敗した。JIT はコード生成前に
静的リンクしたランタイムの shiki_rt_version() を照合する。
