# ADR 0275 — Cranelift の Object 出力と開発用リンク

> #475 での拡張と既定切替の判断は [ADR 0277](0277-native-composites-cleanup-and-switchover.md) に記録した。

採用。#455 Phase 2a、#474。ADR 0272 の ABI と ADR 0273 の共通生成器を使う。

## 選択と境界

`shiki build app.shiki --target native --pipeline core -o app` で明示的に選ぶ。
`-o app.o` または `-o app.obj` ならリンクせずホスト用の PIC オブジェクトを保存する。
`auto` の既定切替は #475 に残す。従来の native ビルドは Rust/LLVM のままで、
新設の `--release` も同じ経路と最適化規則を使う。WASI と run は変更しない。

引数なしの main を持つ純粋な Int、Bool、Unit のプログラムが対象。
分岐、直接呼び出し、再帰、局所変数、検査付き加算と整数除算を扱う。
整数の / を HIR から既存の CheckedDiv に下げる。VM の対応範囲は変えない。
未対応の構文・効果や core と release、policy、explain の併用では出力を変更せず
SHK-B001 と unsupported を記録する。Object 生成が成功した経路は core と記録する。
CC の失敗は SHK-B002 で、別のバックエンドを試さない。

## オブジェクトと実行時

shiki_fn_* はローカル。公開するのは shiki_program_main(ctx, scratch)、
shiki_abi_version() と読み取り専用の shiki_program_frames だけ。
C の main がバージョンを照合し、ゼロ初期化した RtContext と戻り値用の
8 バイトを渡す。成功時は 0、トラップ時は標準エラーに診断を出して 1 を返す。

表はホストのバイト順で u32 の ABI、フレーム数、演算位置数に続き、
関数、呼び出し元、演算位置の順に各 11 語を置く。ファイル番号、UTF-8 の
開始・終了バイト、開始・終了の行と列、パスと関数名の通常表記と JSON 表記の
オフセットを格納する。オフセットは表の先頭からのバイト数。末尾の文字列は
NUL 終端で、ソース本文を含まない。ビルド時のパスは成果物に残る。
SHK-R001、SHK-R002、SHK-R005 では巻き戻し前にフレームを読み、
SHIKI_BACKTRACE=full で省略数を含めて表示する。実行ファイルの
--format=json または SHIKI_DIAGNOSTIC_FORMAT=json で JSON を選ぶ。
ソース行の抜粋は表示しない。深い再帰はホストのスタック容量にも依存する。

## ツールとキャッシュ

Linux は cc (GCC または Clang)、システムリンカ、libc 開発ファイル、
macOS は Xcode Command Line Tools の cc (Apple Clang)、ld、SDK を使う。
Windows MSVC は clang.exe の GCC 互換ドライバ、Visual Studio の link.exe、
CRT と Windows SDK を使い、スタックを 16 MiB 確保する。CC でドライバの
実行ファイルを指定できる。cl.exe のオプション形式やクロスリンクは対象外。

空キャッシュでは組み込み C99 ランタイムを一度コンパイルしてからリンクする。
絶対パスの SHIKI_CACHE_DIR、未指定時は既存の SHIKI_BUILD_CACHE 規則に従う。
dev-rt-v1 以下でソース（ABI と上限値を含む）、ホスト、CC 名をキーにし、
所有者・権限を確認したディレクトリに runtime.o と SHA-256 をまとめて公開する。
一致するバイト列の作業用コピーだけをリンクする。無効なキャッシュでは再コンパイルする。
同じ CC 名で SDK やコンパイラを変更した場合は空のディレクトリを指定できる。
再利用時もプログラムの検査、Object 生成、リンクは毎回行う。どちらも rustc と Cargo は不要。

## 再現と検証

```sh
cargo build --release -p shiki-cli
python3 -B scripts/bench_native_object.py
cargo test -p shiki-cli --test native_object -- --include-ignored
cargo test -p shiki-cli --test suite pipeline_fallback
cargo test -p shiki-interpreter --test native_abi --test native_clif --test guide --test ir_vm
python3 -B scripts/test_conformance_fallback.py
```

Unix の計測スクリプトは cc、as、ld、clang、xcrun だけの PATH で rustc が
見つからないことを確認する。choose(false, Int.MAX, 1) を含む小規模例で、
毎組新しいキャッシュを使い、空と再利用を 25 組測る。各回のプロセス起動から
構文解析、型検査、Core、CLIF、リンク、終了までを含める。実行確認と成果物削除は
計測外。OS のページキャッシュは消去しない。p95 は昇順の 24 番目。

Apple M4 Max、macOS 27.2.1、Apple Clang 21.0.0、release ビルドの CLI での結果。

| ランタイムキャッシュ | 中央値 | p95 |
| --- | ---: | ---: |
| 空 | 99.5 ms | 163.0 ms |
| 再利用 | 64.1 ms | 123.3 ms |

この例では両方の p95 が 0.1 秒台に収まった。ほかのホストや大きな入力での保証はしない。

macOS で正常分岐、再帰、変数の隠蔽と上記 3 診断の終了値、テキスト、
JSON、バイト範囲、バックトレースをインタプリタと照合した。通常のテストでは
再利用時の C 再コンパイルも Unix で禁止する。include-ignored は別途 rustc、
wasm32-wasip1、Node.js を使って従来の release と WASI 成果物を検査する。
Linux は workspace、macOS と Windows は gpu-check の CI で通常テストを行う。
