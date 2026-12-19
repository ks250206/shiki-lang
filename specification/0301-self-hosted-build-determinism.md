# ADR 0301 — Stage 1 の生成物を段階ごとに比較する

- 状態　提案、部分実装。Stage 2 の生成は未達。
- 対象　[#502](https://github.com/ks250206/shiki-lang/issues/502)、Epic #455 Phase 5.4
- 前提　ADR 0292、0296、0297、#498 の a756bfee

## 比較の単位

同じ Stage 1、ホスト CPU、SDK、C ドライバー、リンカーを使い、入力の親ディレクトリ、作業場所、時刻、出力名を変える。Stage 0 が Stage 1 自体を再現可能にビルドすることや、異なる SDK 間の一致は対象外。Cargo の依存は --locked で解決する。capture は実行した Stage 1 と C ドライバー、現在のリポジトリの Cargo.lock、実際に渡した runtime.c の SHA-256、ドライバーの版とドライバーが報告する既定リンカーの SHA-256（解決不能時は null）、ターゲット、ABI 3 と shiki_emit_v1 契約を manifest.json に記録する。ロックファイルのハッシュだけでは既存の Stage 1 の出自を証明できない。SDK とドライバーが選ぶ下位ツールはホスト側で固定する。

Stage 1 build の --save-temps は、同一の検証済みプログラムから dump.core と core_json.request を作る。後者を Rust ブリッジが再検証し、Cranelift が書いた program.o をそのままリンクする。成功時に非公開ディレクトリを指定された未使用名へ移し、最後に実行ファイルを -o へ移す。出力と保存先を同じファイルシステムに置く。最終 rename が失敗した場合は保存先に program.exe が残り得る。core.json はソース全文を含むので、信頼できるローカルディレクトリで扱う。

## 変動要因

- パスはエントリーの親からの相対表記に統一する。読み込みは元のパスを使い、sources とそこから生成するフレーム表には / 区切りの論理名を渡す。作業ディレクトリは毎回新しくし、-g0、-fno-ident、-ffile-prefix-map で OSO、デバッグ情報、識別文字列への混入を抑える。最終バイト列からの事後削除は行わない。
- Stage 1 はリンカーに ZERO_AR_DATE=1 と SOURCE_DATE_EPOCH=0 を渡す。capture は環境変数を限定し、SHIKI_NATIVE_OPT_ENABLE 等の最適化指定と C ドライバーへの暗黙の指定を除く。直接 build を呼ぶ場合は他の環境を継承する。ADR 0292 の単独 link 用の許可リストと引数は変更しない。
- Apple arm64 では -Wl,-no_uuid を試すと一致したが dyld が missing LC_UUID load command で起動を拒否した。標準の UUID を保持する。-o の末尾を program.exe に固定してから rename することで、出力名が ad-hoc 署名の識別子と CodeDirectory のハッシュに影響しない。codesign -dv で Identifier=program.exe を確認した。
- Linux は --build-id=none、MSVC 環境の clang は /BREPRO を指定し /DEBUG は渡さない。ELF の .comment と .symtab、PE の時刻とデバッグディレクトリを含めてファイル全体を比較する。今回この二環境は未測定。
- モジュールは import 順の深さ優先、shapes.collect は位置順に型を予約し ID 順に宣言する。hir はモジュール名で整列し、lower は配列のジョブ順、cfg はブロック追加順を使う。core_json の効果集合と native_clif の生存集合は ir.ascending を通す。Rust native_abi/verify.rs の HashMap と HashSet は型照合と所有権検査用で、シンボル列を生成しない。比較テストの対象外の構文や診断順に対する網羅的保証はない。

## 再現

```sh
d=$(mktemp -d)
cargo run --locked -p shiki-cli --example stage1 -- "$d/stage1"
cp -R examples/modules "$d/src_a"
cp -R examples/modules "$d/src_b"
python3 scripts/selfhost_determinism.py capture "$d/stage1" "$d/src_a/main.shiki" "$d/a" --name out_a
sleep 1
python3 scripts/selfhost_determinism.py capture "$d/stage1" "$d/src_b/main.shiki" "$d/b" --name out_b
python3 scripts/selfhost_determinism.py compare "$d/a" "$d/b"
cmp -l "$d/a/out_a" "$d/b/out_b"
"$d/a/out_a"
"$d/b/out_b"
cargo test --locked -p shiki-cli --test selfhost_determinism -- --nocapture
```

比較は core.txt、core.json、program.o、実行ファイルの順に行う。JSON の ok が true なら各組のサイズと SHA-256 を確認できる。不一致では終了値 1 と最初の stage（ir、object、link）、file、0 起算の offset、両側のバイト値または EOF、1 起算の行番号と前後の 16 進列を返す。成果物が一致しても依存が違えば inputs として失敗する。試験では後段から順にオフセット 17 を反転して後段の差が前段を隠さないことを検査する。

## 測定

Apple clang 21.0.0、arm64-apple-darwin27.2.0、examples/modules。両方の標準出力は 25。capture 内のコンパイラ実行時間は順に 0.8889 秒、0.1540 秒。cmp -l の出力は空だった。

|対象|バイト|SHA-256（両方）|
|---|---:|---|
|core.txt|1547|b240abf6157b678a7f51fc62fe2e41103617ad4b52332495e0468235b3dd8c4d|
|core.json|5047|d69e8725f3aa1120121241c130a34971117b83ceb2c263fdcc1cea69ebbba1a4|
|program.o|6488|9613b3539151e9fa57fb6ba046536bf70ab4921e4163135d736aea3398eeb4db|
|実行ファイル|53384|1d916ec92473791c0e078dc92db6aba811ca480e9a4037ce9b94a4caf8ea0098|

## 未解決の自己ビルド

```sh
"$d/stage1" build compiler/main.shiki -o "$d/stage2"
cargo test --locked -p shiki-cli --test selfhost_determinism stage2_self_build -- --ignored
```

最初の失敗は SHK-B001 2:11214:11223 unsupported Core Map[String, ast.Bitfield]。ast.Program.bitfields の型を shapes.lower が表現できない。Core の Ty に Map、Set、Iterator がなく、コレクションの操作と寿命も定義が必要になる。さらに native_clif が Char を拒否し、shapes.row と lower.function は非同期ホスト効果と extern C を扱えない。

必要な境界は、コンパイラ専用の明示的なリンクでのみ CLI、ファイル、プロセス、環境、shiki_emit_v1 のアダプターを許可し、通常のプログラムは引き続き shiki-rt だけを使う構成である。この境界は未実装。Stage 0 への委譲や Rust への再変換は行わない。上記の自己ビルド試験は既定では無効で、成功条件は独立した二つの Stage 2 の一致と、各 Stage 2 が生成したモジュール例の出力 25。Stage 2 のサイズやハッシュは得られていない。

## モジュール別の切り分け

初回の調査では compiler/*.shiki の 31 ファイルをそれぞれ入口にして `stage1 build FILE --emit core` を実行した。依存先を含む最初のエラーが Map のものは 14 件、Set は 8 件だった。この数は未対応箇所の総数ではない。他の入口では U128、FileMetadata、Array.filled なども検出した。調査時点では Core 出力にもネイティブ ABI 計画が必要で、signatures.shiki は main がないため拒否された。

調査後、Core の表示をネイティブ ABI 計画から分離した。修飾された列挙子、文字列と Char のリテラルパターン、Char.to_int() を Core に変換する。文字列の一致は value.eq、文字コードの取得は char.code を使う。これらの intrinsic のネイティブ実行は未対応である。
