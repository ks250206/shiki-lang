# ADR 0315 — 配布 ZIP を Rust のないオフライン環境で検査する

- 状態　採用
- 対象　[#536](https://github.com/ks250206/shiki-lang/issues/536)（#531 の 7.2）
- 関連　[プロバイダー](0313-prebuilt-stdlib-provider-archives.md)、[配布境界](0314-zero-runtime-cargo-rustc-build-pipeline.md)

## 決定

Linux x86-64、macOS arm64、Windows x64 の候補版ジョブは ZIP 作成後、
アップロード前に次の検査を必須とする。対象トリプルを省略してもバージョンを
capabilities.json と照合する。展開前にメンバー一覧、SHA-256、実行ビットを検査する。
対象は CI が直前に生成した信頼済みの ZIP に限る。内部の manifest は署名ではない。

```sh
python3 -B scripts/test_cleanroom_e2e.py
python3 scripts/cleanroom_e2e.py --zip target/candidate/shiki-*.zip --target aarch64-apple-darwin
```

## 隔離の範囲

ビルド用 Rust、Node.js 24、Wasmtime 51、C コンパイラと SDK は検査開始前に準備する。
リポジトリ外の空白を含む一時ディレクトリに ZIP と入力だけを置き、作業場所、
HOME、キャッシュ、子プロセスの一時ファイルをそこに限定する。CLI は展開先の絶対パスで起動する。
POSIX では許可したツールのシンボリックリンクを置く。Windows では DLL と SDK を
解決できるよう Rust がないツールディレクトリを残し、混在時は実行ファイルだけをコピーする。
rustc、cargo、rustup が PATH から解決できた場合は開始前に失敗する。
RUSTC、CARGO、RUSTUP_HOME、CARGO_HOME は /nonexistent 以下を指す。

HTTP_PROXY、HTTPS_PROXY、ALL_PROXY と小文字の同名変数をループバックのポート 1 に向け、
NO_PROXY は空にする。CARGO_NET_OFFLINE=true と SHIKI_OFFLINE=1 を設定する。
パッケージの取得は行わない。依存パッケージは事前に用意する。
Linux CI は空のネットワーク名前空間で実行し、名前空間作成後に元の UID と GID に戻す。
macOS CI は sandbox-exec でネットワークを禁止する。Windows と単独の Python 実行では
プロキシを無視する直接通信を OS 側で遮断しない。いずれもホストにある Rust の
絶対パスでの直接起動までは禁止しない。

## 実行と判定

| 対象 | 検査 |
| --- | --- |
| Native | build 後に生成ファイルを直接起動し、run と出力を比較 |
| JIT | run のみ |
| WASI Preview 1 | build 後に Node の node:wasi と Wasmtime の両方で起動し、run も検査 |
| WasmGC | build 後に Node の WebAssembly.Module で検証し、run でホストを含めて実行 |
| JS | build 後に Node で .mjs を直接実行し、run も検査 |

各実行の終了コードと標準出力を固定値と照合する。Native と WASI ではさらに
SHA-256、HMAC-SHA256、AES-256-GCM、Ed25519、正規表現の検索・置換・キャプチャ、
日付加算と東京時刻への変換、gzip・Zstandard の往復、PNG、BigInt、Decimal、
フィールド名を変更した型付き JSON・TOML・YAML の往復を検査する。
Zstandard は両経路に組み込んだ ruzstd で単一フレームを処理し、展開量を制限する。
JS と WasmGC にはこの拡張機能一式を要求しない。

CLI の版、check の正常系と SHK-T001、test と bench の JSON、fmt による書き換えと
再検査、LSP の initialize 応答（ホバー、定義、補完、整形）、shutdown 応答と exit の
正常終了も判定する。失敗時も一時ディレクトリを破棄する。

## ライセンスと監査

候補版ではホスト CLI、ホスト静的ライブラリ、WASI プロバイダー、WASI 実行系の
Cargo compiler-artifact の package_id の和集合を metadata で解決する。
外部クレートのチェックサムを dependencies.json に、許諾文を THIRD-PARTY.txt に収録し、
Rust 標準ライブラリの著作権表示も添付する。事前確認用 cargo tree も両ターゲットを辿る。
audit.py はルートの Cargo.lock を RustSec で検査し、shiki-providers を含む
全ワークスペースメンバーの収録を確認する。ドキュメントとエディターの npm 監査も行う。
