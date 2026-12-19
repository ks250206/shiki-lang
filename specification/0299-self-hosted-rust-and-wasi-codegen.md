# ADR 0299 — Shiki で単体実行用 Rust と WASI のソースを生成する

- **状態** 提案
- **日付** 2026-12-19
- **対象** [#500](https://github.com/ks250206/shiki-lang/issues/500)、Epic #455 Phase 5.3

## 決定

`emit-rust` と `emit-wasi` は同じ Rust 2024 ソースを標準出力に書く。ターゲットは rustc が決定する。配布中の CLI の自動選択経路は維持し、実験段階の変換失敗を旧版へのフォールバックで隠さない。

`core_rust.emit` は入口から順にモジュール名、表示パス、本文の組を受け取る。入口の名前は `@`、依存先はドット区切りとする。ADR 0296 の検査と特殊化を使い、入口の main から呼ぶ関数のみを展開する。ダンプ用の lower.core は従来どおり全ての具体的な自由関数を根にする。検証後に宣言、捕捉、ブロック引数、命令を走査し、F64、Char、Handle、Intrinsic、未対応のホスト操作や末尾ジャンプを SHK-B001 で拒否する。全体を生成できるまで出力しない。

## 表現と実行時の境界

ADR 0270 の direct.rs.in と core_rust.rs.in、backend.rs の位置検索、単体実行用 JSON 出力を rust_runtime.shiki に埋め込む。更新は `python3 scripts/embed_rust_runtime.py` で行う。生成器の実行にテンプレートファイルの読み取り権限は不要。ABI は 3。WASI Preview 1 の入口は rustc の main で、深さ超過時の位置を返す shiki_depth_site もエクスポートする。

各コンストラクタのフィールドが 4 個以下ですべて Int、Bool、Unit の場合は値で保持する。再帰型を含む他のユーザー定義型は Rc で共有する。タプルと Option、Result は Rust の対応型を使う。列挙型はタグ順、名前付きレコードの表示はフィールド名順とする。関数値は環境を捕捉し、関数項は転送先を直接呼ぶ。dyn は宣言スロット順に関数を保持する。

各ブロックの実行結果は次のブロック、戻り値、障害のいずれかになる。分岐時に引数を同時代入する。巻き戻し中に別の障害が起きても最初の位置とフレームを保存する。配列の最終使用は例外辺も含む逆向きの生存解析で判定し、更新には Rc のコピーオンライトを使う。Slice と StrView は範囲と所有元を共有する。

呼び出し深さは両方で 10,000、値の深さはネイティブで 100,000、WASI で 10,000 を上限とする。再帰辺とコレクションには構築時の深さを保存し、参照時は定数時間で取得する。WASI には 32 MiB の線形メモリスタックを割り当て、Node のテストではワーカーのホストスタックも確保する。

ファイル番号順の SHIKI_SOURCES は行頭と UTF-8 の追加バイト数を持つ。通常の HIR は既定メソッドの原位置を保持する。移動した本文を渡す場合は emit_shifted で領域と元の開始位置を指定する。SHIKI_RUNTIME_SPANS がある場合は CLI 用のバイト位置と最大 32 フレームを渡す。単体実行では標準エラーに位置付きテキスト、または `--format=json` で診断 JSON を出す。SHIKI_BACKTRACE=1 でフレームを付ける。main の Err と None は SHK-R011 で終了する。

## 再現

リポジトリのルートで以下を実行する。WASI の実行には Node.js 24 以降を使う。

```sh
rustup target add wasm32-wasip1
cargo build --locked -p shiki-cli --bin shiki
target/debug/shiki run compiler/main.shiki --stdin -- emit-rust examples/hello.shiki < examples/hello.shiki > /tmp/hello.rs
target/debug/shiki run compiler/main.shiki --stdin -- emit-wasi examples/hello.shiki < examples/hello.shiki > /tmp/guest.rs
cmp /tmp/hello.rs /tmp/guest.rs
rustc --edition=2024 -Copt-level=2 -Cpanic=abort -Cstrip=symbols /tmp/hello.rs -o /tmp/hello
/tmp/hello
rustc --edition=2024 -Copt-level=2 -Cpanic=abort -Cstrip=symbols --target wasm32-wasip1 -Clink-arg=-zstack-size=33554432 -Clink-arg=--export=__stack_pointer /tmp/guest.rs -o /tmp/hello.wasm
SHIKI_REQUIRE_WASI=1 cargo test --locked -p shiki-cli --test selfhost_rust_wasi -- --nocapture
```

## 計測

aarch64-apple-darwin、rustc 1.100.0、Node.js 26.13.0 で測定。テストでは同一の本文を main.shiki として渡した。表は実行ファイルのバイト数。新しい生成物は単体実行用の JSON フォーマッタも含む。サイズはツールチェーンとパスに依存する。

| 入力 | 旧 native | 新 native | 旧 WASI | 新 WASI |
| --- | ---: | ---: | ---: | ---: |
| hello | 377680 | 377952 | 60953 | 74188 |
| 複数モジュール、総称関数、dyn、クロージャ | 377808 | 378080 | 65701 | 77385 |
| 再帰型、レコード、タプル、配列とビュー | 377904 | 394704 | 79768 | 91282 |

同じ 14 例を両ターゲットでビルドし、計 28 組で旧版の実行結果と一致した。各ターゲットで旧 shiki build の成果物と通常実行を比較し、旧 shiki run --format=json と JSON 実行を比較した。比較対象は標準出力、標準エラー、終了コード。成功 3 例のほか、整数オーバーフロー（依存先を含む）、ゼロ除算と後始末、assert、事前条件、不変条件、呼び出し深さ、添字、Err、None、値の深さを検査した。assert の SHK-R003 は旧版の直接実行と同じく JSON にフレームを付けない。

再帰リストを 100,001 回構築する例は、10,001 回目の構築後に出力を試みる。ネイティブは途中の出力後に、WASI はその前に SHK-R005 になるため、ターゲットごとに同じ上限の旧版と照合する。WASI ターゲットまたは Node がない環境でもネイティブ比較と 2 ステージのソース一致は実行する。CI の backends ジョブは SHIKI_REQUIRE_WASI=1 で WASI 比較を必須にする。
