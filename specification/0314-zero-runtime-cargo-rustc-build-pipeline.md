# ADR 0314 — ユーザービルドから Rust ツールチェーンを分離する

- **状態** 実装・検証中
- **対象** [#535](https://github.com/ks250206/shiki-lang/issues/535)（#531 の 7.2）

## 配布境界

Rust ツールチェーンは Shiki 自体のビルドと明示的な相互運用コード生成に使用する。
通常の build、run、test、bench は Rust ソースへの変換、ユーザー環境での
Cargo ビルド、ネットワークからの依存取得を行わない。旧 core_rust エミッタ、
CLI 内の独立した Cargo プロジェクト、runtime fetch コマンドを廃止する。
直接出力できない機能は SHK-B001 で報告する。JIT は実行専用のままとする。

## プロバイダーの準備

候補版の作成時に ADR 0313 の全機能をホストと wasm32-wasip1 向けに
それぞれ一度ビルドする。SHIKI_PROVIDERS_DIR は release と
wasm32-wasip1/release を含む Cargo 出力ディレクトリを指す。
CLI は静的アーカイブとリアクターを埋め込み、配布先への個別の設置を不要にする。
開発時はワークスペースの target 以下に同じ成果物を準備できる。

Core の provider.call はバイト配列を受け取る。分野名、演算名、各引数の順に
リトルエンディアンの 32 ビット長とデータを並べる。各入力の範囲を検査した後に
8 分野の v1 関数へ渡し、先頭にステータスを付けて結果を返す。
戻り値の所有権は呼び出し側に移り、コピー後に同じアロケーターで解放する。

## Native

検証済み Core から Cranelift がオブジェクトを生成し、C ドライバーが C99 の
shiki-rt とリンクする。shiki-rt の外部 Cargo 依存はゼロに保つ。
ユーザー用ランタイムで F64 の算術、数学関数、十進変換を処理し、
main の Err と None は SHK-R011 と終了コード 1 に変換する。
provider.call がある場合にだけアーカイブを渡し、Linux は --gc-sections、
macOS は -dead_strip、MSVC は /OPT:REF を使用する。

## WASI Preview 1

Stage 2 は WasmGC と Preview 1 のモジュールを直接生成する。
プロバイダーのインポートがなければ元のバイト列をそのまま返す。
必要な場合は wasmparser と wasm-encoder で型、関数、テーブル、
メモリ、グローバル、要素、データのインデックスを付け直す。
ゲストはメモリ 0、リアクターはメモリ 1 を所有し、呼び出しごとに
入力と結果をコピーする。内部ハッシュ表の乱数取得時には Preview 1 が
使用するメモリ 0 の作業領域を保存・復元する。外部 wasm-ld を呼ばず、
結合後に検証した単一モジュールを Wasmtime 51 で実行する。

## 検証

backends と portable は各 1 ジョブで配布 CLI を使用する。テストのコンパイル後に
RUSTC と CARGO を存在しないパスに設定する。旧ランタイムキャッシュは使用しない。
conformance の十進変換は interpreter、native、wasm、js で照合する。
プロバイダーの ABI 疎通と利用者向け標準モジュールの対応範囲は別々に検証する。

## 未解決の互換性

- 配布版の Stage 2 は 8 分野のバイト列を転送できる。formats の確認範囲は内部の
  parse 操作までで、型付きの Json.decode、Toml.decode、Yaml.decode には
  型情報と値の相互変換が必要である。examples/formats.shiki で再現する。
- 空のポリシーでの純粋な処理と Cli.exit は確認済み。ファイルや通信などの
  権限を使う処理、並列タスク、標準モジュール内の一部の impl の変換が残る。
- Stage 2 を埋め込まない開発用 CLI は別の入口を持つ。配布版との互換性は
  distribution、selfhost_cli、backends、portable_standard と suite で追跡する。
  これらが通るまでは移行完了としない。
