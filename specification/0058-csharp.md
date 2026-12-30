# ADR 0058 — C# バインディングとネイティブライブラリの所有権

採用。v1.44 開発版で [§10.3](../SPECIFICATION.md#103-abiffi) の C# 連携を [ADR 0040](0040-interop.md) のネイティブ出力に追加する。確認対象は Linux x86-64 の .NET 8。コマンドの ABI 3 から独立した C# 用ライブラリ ABI 1 を定める。

## 生成と読み込み

`shiki build input.shiki [--target native] --bindings csharp [-o FILE]` は既定で `input.cs` と同じ場所に `shiki-<SHA-256>.<拡張子>` を書き出す。拡張子はホストの共有ライブラリ形式に従う。生成物の保存と JSON 報告は ADR 0040 に従う。対象は入口モジュールの公開関数で、同期的、効果なし、単相のものに限る。公開型を検査し、未対応なら出力を書き換える前に `SHK-B001` で拒否する。依存モジュールを含めて非同期関数や追加の Cargo 実行時機能を必要とするものは扱わない。

出力ファイル名から最後の拡張子を取り、ASCII 英数字以外で語に分け、各語の先頭を英大文字にしてつなぎ、`Shiki` を前置した静的クラスを生成する（issue #1139）。`api_bind.cs` と `api-bind.cs` はどちらも `ShikiApiBind` になる。数字どうしが並ぶ境目には `_` を残し、`v1_2.cs` と `v12.cs` を区別する。語が残らない名前は `ShikiApi` とする。複数のラッパーを一緒にコンパイルする場合はクラス名が重ならない出力名を選ぶ。メソッド名は Shiki 名の前に C# の識別子用の `@` を付ける。通常の名前は呼び出し側で `@` を省略できる。

ラッパーは `AppContext.BaseDirectory` と生成時のファイル名から絶対パスを組み立てる。ファイルの SHA-256 が一致した場合にだけ `NativeLibrary.Load` を使う。続いて `shiki_cs_abi(version, pointerSize, bufferSize)` に 3 つの `uint32` を渡し、バージョン 1、ポインター幅、バッファ構造体のサイズ（いずれもバイト数）の一致を `uint8` の 1 で確認する。不一致時は初期化を中断する。正常に読み込んだライブラリはプロセス終了まで保持する。ハッシュ検査はファイルの取り違えを検出するためのもの。配布元と配置先の信頼性はホストが管理する。

## 呼び出し規約

エクスポート順の `shiki_cs_call_0` などに対し、同じ検査済みの型から Rust の `extern "C"` 関数と C# の `CallingConvention.Cdecl` デリゲートを組み立てる。引数を宣言順に並べ、末尾に戻り値の書き込み先を 1 つ渡す。C の戻り値はエラー文字列へのポインターである。

| Shiki | C# | ABI |
| --- | --- | --- |
| `Int`、`I64` | `long` | 符号付き 64 ビット整数 |
| `F32`、`F64` | `float`、`double` | 32、64 ビット浮動小数点 |
| `Bool` | `bool` | `uint8` の 0 または 1 |
| `Char` | `System.Text.Rune` | Unicode スカラー値を表す `uint32` |
| `String` | `string` | UTF-8 バイト列 |
| 上表の整数または浮動小数点の 1 次元 `Array` | `long[]`、`float[]`、`double[]` | 対応するスカラーの連続領域 |
| `Unit`（単独の戻り値） | `void` | 書き込み値は `uint8` の 0 |
| 構造体・列挙型 | `record` とケース別の派生 `record` | [複合値のバイト列](0040-interop.md#composite-input-checks) |
| `Option`・`Result`・上記以外の配列 | `Option<T>`・`Result<T,E>`・`T[]` | 同上 |

複合値ではバイト数を長さとし、出力をコピーしたら `shiki_cs_free_bytes` で解放する。入れ子の `Unit` は空の `record struct Unit` とする。Shiki 側に渡す前に構造体の不変条件と篩型の述語を検査する。違反時は契約と同じ `SHK-R004` を返す。

1. 文字列と配列の入力は、先頭ポインターと要素数（`size_t`）を別々に渡す。文字列は UTF-8 バイト数を用い、埋め込まれた NUL を保持する。C# 側で `null` と不正な UTF-16 を拒否する。ネイティブ側でも UTF-8、真偽値、Unicode スカラー値を検査する。
2. 同期呼び出し中は入力を読み取り専用で借用し、Shiki の値に変換する前にコピーする。長さ 0 ならポインターを読み出さない。ホストは呼び出し中に配列を書き換えない。生の ABI は正しい寿命、配置、長さ、書き込み先を保証する信頼された呼び出し元専用とする。
3. 成功時はエラーポインターが NULL で、戻り値用の領域が初期化される。文字列と配列の戻り値は `repr(C)` の先頭ポインターと要素数の組。ネイティブ側の所有するスライスを C# が新しい配列にコピーし、`finally` で要素型に対応する `shiki_cs_free_bytes`、`shiki_cs_free_i64`、`shiki_cs_free_f32`、`shiki_cs_free_f64` のいずれかを正確に 1 回呼ぶ。空配列にも適用する。解放後にネイティブへの参照を残さない。
4. 失敗時は返された NUL 終端 UTF-8 のエラーメッセージだけを読み、`finally` で `shiki_free_error` を 1 回呼び、生成クラスの `CallException` に変換する。契約違反やオーバーフローでは診断コードを保持する。Rust の巻き戻しはライブラリ内で捕捉し、そのスレッドの停止性検査の状態を消去する。エラー領域は呼び出しごとに独立する。

## 確認

[実行例](../examples/interop/csharp/Program.cs)の手順は [C# ガイド](../docs/src/content/docs/guide/csharp.md)に記す。[統合試験](../crates/shiki-cli/tests/csharp.rs)で公開範囲、未対応の型、ファイル保護、実際の .NET からの全型の呼び出し、非 BMP 文字、空配列、数値の境界、GC 後の所有権、並行呼び出し、契約違反からの回復、ABI とファイルの不一致を検査する。

```sh
cargo test --locked -p shiki-cli --test csharp -- --include-ignored
```
