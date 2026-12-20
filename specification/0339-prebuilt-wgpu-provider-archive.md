# ADR 0339 — 固定 WGSL カーネルの事前ビルドと GPU 単体実行ファイル

- 状態　採用
- 対象　[#552](https://github.com/ks250206/shiki-lang/issues/552)（#550 の 10.1、v0.8.0 向け）
- 関連　[ADR 0313](0313-prebuilt-stdlib-provider-archives.md)、[ADR 0314](0314-zero-runtime-cargo-rustc-build-pipeline.md)、[ADR 0315](0315-offline-rustless-cleanroom-e2e-gate.md)、[ADR 0338](0338-core-ir-tensor-autodiff-and-stage2-gpu.md)

## 利用者から見た変更

`shiki build model.shiki --target gpu -o model` はホスト用の実行ファイルを作る。
出力先を省略すると Native と同じ規則で命名する。Windows では拡張子を
`.exe` とする。ADR 0338 で定めた GPU ビルドの Core テキスト出力を置き換える。
ビルドには C コンパイラとホスト SDK が必要で、デバイスの取得とゲストの実行は
生成物の起動時に行う。利用者の環境で Cargo や rustc を起動しない。

配布 CLI は GPU 機能を有効にしてビルドする。`run --target gpu` と
`science --target gpu` はプロセス内で実行する。`build` と `science` の GPU
経路は `--pipeline legacy` を SHK-B001 で拒否し、経路記録には
`unsupported` を残す。フラグは環境変数 `SHIKI_PIPELINE` に優先する。

## プロバイダと ABI

[shiki-gpu](../crates/shiki-gpu/src/lib.rs) は staticlib と rlib を生成する。
[公開ヘッダ](../crates/shiki-gpu/include/shiki_gpu.h) の ABI は 1。
shiki-rt の ABI 3、コンパイラホスト ABI 1、Stage 0 の凍結範囲は変えない。

1. Stage 2 は SHKC-1 の通常ユーザー用 Core をホストに渡す。Stage 0 は同じ
   検証・最適化処理に直接入る。どちらも全関数の VM 変換と main の引数を検査する。
2. Cranelift は `shiki_program_main` と読み取り専用のプログラムデータを含む
   オブジェクトを生成する。データは境界検査省略の設定と最適化済み Core の組を
   JSON として直列化したもの（最大 256 MiB）。ソース一式、アダプターの識別子、
   ホストのメモリアドレスを保存しない。データ形式は同じ配布版内で使う。
3. C99 の shiki-rt が起動時に ABI とスロット版を照合する。生成した入口から
   C の橋渡し関数を通して `shiki_gpu_v1_run(image, len, json)` を呼ぶ。
   呼び出し元は有効な読み取り専用領域を呼び出し中だけ貸し出す。
   終了値は成功 0、失敗 1。診断は標準エラーへ出力する。
4. プロバイダは Core を再検証し、一つのデバイスセッションで実行する。
   ホスト側の制御フローと微分テープは Core VM が担当し、テンソル計算は wgpu
   に渡す。すべての命令を機械語へ変換する方式ではない。生成物は CLI、元の
   ソース、プロバイダのファイルを実行時に読み込まない。

### デバイス境界と診断

CLI と静的ライブラリは [同じ固定カーネル](../crates/shiki-interpreter/src/gpu.rs)
を使う。行列積、要素演算、活性化、行別集約、F64 の exp と log、注意機構、
量子化推論、逆伝播を含む。WGSL の生成に使うのは閉じた演算種別、固定の断片、
型と検査済みの整数寸法だけである。ゲストの文字列、ポインタ、関数本体は
シェーダーに補間しない。入力バッファと出力領域のサイズと整列、ディスパッチ数を
デバイスの上限と照合する。セッション外へデバイスハンドルを渡さない。

F16・BF16 と未対応の演算は SHK-B001。アダプターが見つからない場合と、
F64 カーネルに必要な SHADER_F64 がない場合は SHK-B002。精度の切り下げや
CPU での再実行をしない。`SHIKI_DISABLE_GPU_ADAPTER=1` と
`SHIKI_GPU_DISABLE_F64=1` でそれぞれの失敗を再現できる。

## リンクと配布

[リンク処理](../compiler/link.shiki) は専用の一時ディレクトリにオブジェクト、
ランタイム、アーカイブを用意し、リンク成功後に実行ファイルを移動する。
[ホスト](../crates/shiki-cli/src/gpu_link.rs) が両フロントエンドで同一の
ライブラリ一覧を与える。配布版では CLI の隣の `lib/shiki/<host>/` から
アーカイブを取得する。開発時は事前に `cargo build --release --locked -p shiki-gpu`
を実行してから CLI を `--features gpu` 付きでビルドする。

| ホスト | アーカイブとリンク |
| --- | --- |
| macOS | libshiki_gpu.a、Metal、QuartzCore、Foundation、CoreFoundation、CoreGraphics、IOKit、AppKit、Objective-C、C++、iconv |
| Linux | libshiki_gpu.a、dl、pthread、rt、util、m。ash が Vulkan ローダーを動的に開く |
| Windows MSVC | shiki_gpu.lib、動的 CRT、D3D12、DXGI、COM、Windows SDK のシステムライブラリ |

`scripts/candidate.py` は標準プロバイダと GPU の両アーカイブを ZIP に格納する。
CLI、両アーカイブ、WASI の Cargo ビルド結果の和集合を依存監査に使う。
許諾文を配布クレートに収録していない一部の依存には、クレート名、版、
リポジトリ、ライセンスが一致した場合だけ [objc2 の許諾文](licenses/objc2-MIT.txt)
と [CC0 1.0](licenses/CC0-1.0.txt) を使う。

## 配布試験

`scripts/cleanroom_e2e.py` は Rust を PATH から外した環境で、アダプターを
無効にしたまま `examples/tensor_grad.shiki` をビルドする。実行ファイル形式を
調べ、入力を削除してから単体で起動する。アダプターがある場合は CLI と生成物の
出力を CPU 参照値と比較し、science の結果も検査する。ヘッドレス環境では
アダプター未検出を示す SHK-B002 と終了値 1 に限り許容する。Linux CI は
Lavapipe を導入し `SHIKI_REQUIRE_GPU=1` で実行成功を必須にする。全環境で
アダプター無効化時の終了値と診断も確認する。
