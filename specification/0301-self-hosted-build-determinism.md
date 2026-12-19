# ADR 0301 — 自己ビルドの再現性を段階ごとに検証する

- 状態　採択・実装済み（Accepted / Implemented）
- 対象　[#502](https://github.com/ks250206/shiki-lang/issues/502)、Epic #455 Phase 5.4
- 前提　ADR 0292、0296、0297

## 比較の単位

同じ Stage 1 が同じ内容の `compiler/main.shiki` と依存モジュールを読み、別々のディレクトリで Stage 2 を生成する。親ディレクトリの深さ、実行時刻、作業場所、出力名、TMPDIR、SOURCE_DATE_EPOCH、SHIKI の最適化指定、CCC_OVERRIDE_OPTIONS を変える。各 Stage 2 で `examples/modules/main.shiki` をビルドし、実行結果が `25\n` になることも確認する。Stage 0 が作る Stage 1 の再現性や異なる SDK 間の一致は対象外とする。

`manifest.json` の `toolchain` は一致が必要な条件である。ターゲット、ABI、プロファイル、最適化設定、ブリッジまたはホストライブラリ、実際のランタイムとプレリュード、C ドライバーとその版、リンカー、Cargo.lock を記録する。macOS では xcrun で SDK の版とシステムのドライバー、リンカーを解決する。`producer.compiler_sha256` は生成した側の実行ファイルの識別情報である。#503 で異なる世代を比較するときは `--ignore-producer` を使える。ツールチェーンと成果物の検査は常に行う。

`artifacts/bridge.sha256` と `toolchain.bridge_sha256` は共有ライブラリの SHA-256 を記録する。Stage 1 では静的リンクする rlib と同じ Cargo ビルドの cdylib を識別子に使い、Stage 2 以降ではコンパイラと同じディレクトリの共有ライブラリを参照する。`--compiler-host` 指定時は出力に同梱する共有ライブラリと、コンパイルに使った `compiler_host.c` のハッシュを記録する。Windows でインポートライブラリを指定した場合はそのハッシュも記録する。

## Core への変換

- 通常のモジュールを import 順に深さ優先で読み、エントリーにはファイル名、他のモジュールにはキーと解決した形式から組み立てた `a/b.shiki` または `a/b/mod.shiki` を使う。Core JSON の sources と実行時のフレーム表に物理パスを渡さない。
- コンパイラのビルドでは `crates/shiki-interpreter/src/ir/prelude.shiki` の原文を `<prelude>` として加える。Map、Set、Iterator はそれぞれ WgMap、WgSet、WgIter に変換する。キーを整列した配列で保持し、検索と反復の順序を固定する。型 ID と関数 ID は宣言と具体化ジョブの配列順で決める。
- Char は Unicode スカラー値としてスロットに格納する。文字列比較は UTF-8 バイト順を使う。Unicode の大文字・小文字変換と文字分類の表は Rust の char から順に生成する。字句解析に必要な浮動小数点の解析・丸めはコンパイラ専用ライブラリで Stage 0 と同じ変換を使う。
- `--profile compiler-bootstrap --compiler-host LIB` を指定した build だけが、直接 await した呼び出しを同期呼び出しに変換する。Task の保持や受け渡しは SHK-B001 で拒否する。通常の user ビルドではコンパイラ用の外部関数やホスト効果を使えない。
- Core JSON に profile、host_abi、optimization を記録する。Rust 側の shiki_emit_v1 は再検証を行い、固定の既定設定で Cranelift に渡す。CLI、ファイル、環境、プロセスの許可した操作は Stage 1 と Stage 2 が同じ Rust 実装を使う。コンパイラのリンク時だけ C アダプターと共有ライブラリを使う。通常のオブジェクトと実行ファイルに shiki_host_* と shiki_emit_* の定義も参照も残らないことを検査する。

## コンパイルとリンク

ビルドごとに非公開の作業ディレクトリを作り、そこで C ランタイムを runtime.o にコンパイルする。ブートストラップ時の翻訳単位は runtime.c を取り込む compiler_host.c とする。次に program.o と runtime.o を相対名で渡して program.exe を作り、指定の出力名へ移す。コンパイラ自身がプロセス環境を許可リストに限定し、ZERO_AR_DATE=1 と SOURCE_DATE_EPOCH=0 を設定する。

macOS では dyld が必要とする LC_UUID を保持し、固定出力名で ad-hoc 署名の識別子をそろえる。Linux は --build-id=none、MSVC は /BREPRO、MinGW は --no-insert-timestamp を使う。リンク時のスタック指定は 16 MiB とする。Linux の `-Wl,-z,stack-size=16777216` は `PT_GNU_STACK` を設定するが、glibc のメインスレッドのスタックは `RLIMIT_STACK` で決まる。両 Python ドライバーは POSIX でハード上限の範囲内でソフト上限を 64 MiB まで引き上げ、子プロセスに継承させる。CI の selfhost ジョブでも `ulimit -s 65536` を試みる。未知のターゲットは拒否する。バイナリからの事後削除は行わない。

## 再現

macOS の例を示す。Linux では共有ライブラリの拡張子を .so に変更する。`--save-temps` が保存する core.json はソース全文を含む。出力と保存先は同じファイルシステムに置く。

```sh
d=$(mktemp -d)
cargo run --locked -p shiki-cli --example stage1 -- "$d/stage1"
cp -R compiler "$d/src"
mkdir -p "$d/longer/nested"
cp -R compiler "$d/longer/nested/src"
lib=target/debug/libshiki_compiler.dylib
python3 scripts/selfhost_determinism.py capture "$d/stage1" "$d/src/main.shiki" "$d/a" --name short --compiler-host "$lib"
sleep 1
python3 scripts/selfhost_determinism.py capture "$d/stage1" "$d/longer/nested/src/main.shiki" "$d/b" --name much_longer_output_binary_name --compiler-host "$lib"
python3 scripts/selfhost_determinism.py compare "$d/a" "$d/b"
python3 scripts/selfhost_determinism.py capture "$d/a/short" examples/modules/main.shiki "$d/user" --name example
"$d/user/example"
cargo test --release --locked -p shiki-cli --test selfhost_determinism -- --nocapture
```

compare は toolchain、ir（core.txt、core.json）、object（program.o）、runtime-object（runtime.o）、link、producer の順に確認する。成果物の不一致では終了値 1 と最初の相違位置、両側のバイト値または EOF、行番号、周辺のバイト列を返す。回帰試験ではファイルの末尾を切り詰めた場合と、後段から順にオフセット 17 のビットを反転した場合を検査する。

## 測定

macOS arm64、Apple clang 21.0.0、SDK 27.2 で、`stage2_self_build` が生成した 2 組の結果を示す。独立したビルドで 5 ファイルすべてがバイト単位で一致した。どちらの Stage 2 もモジュール例をコンパイルし、生成した実行ファイルは `25` と改行を出力した。Linux と Windows では未測定。

| 成果物 | バイト（各ビルド） | SHA-256（両ビルド共通） |
|---|---:|---|
| core.txt | 11604802 | d29dc08cd7b6fbfa5225ed04124d9c8eca5c2dee4c7524c7b08e16cbccc7c781 |
| core.json | 27994496 | 3ce4c38e39e8a7c7b521df46b12d53364f4774d71ce39ba4a5b12c94cadb7cbd |
| program.o | 33200872 | b1071d0981de1ada0b53f7e029737f35048f5a6faab1d7b567ba4214b734d079 |
| runtime.o | 286952 | dfa7503397a46d23a71cb2b7aa583602634885f32d5efc1812577e22a7c4b6ba |
| Stage 2 | 27824568 | 301847705a6184c1263e0d7cfb06724b3a1bd39a1206ade2d59ddd4275094558 |
