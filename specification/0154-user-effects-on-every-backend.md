# ADR 0154 — 独自の操作を全バックエンドで動かす

採用。[ADR 0060](0060-host-effects.md) の「独自の操作宣言を含むプログラムの native・Wasm・JavaScript へのコンパイルは対象外とし、バックエンドで診断する」を置き換える。操作の型・効果行・処理と転送の規則は変えない。

## 背景

`effect Price(item: String) -> Result[Int, String]` のような独自の操作を宣言したプログラムは、インタプリタでしか動かず、`--target native`・`wasm`・`js` ではプログラムの先頭で `SHK-B001`（`user effects require the interpreter` など）になっていた（#221）。同期の処理（`Op.handle(body, handler)`）は継続を取り出さず、ADR 0060 の手順 2 のとおり「最も内側のハンドラーを、その対応だけ外して呼ぶ」だけなので、どのバックエンドでも動的スコープの表で実装できる。

## 決定

- 同期の `Op.handle(body, handler)` と、操作 `Op` の呼び出し・関数値としての `Op` を、ネイティブ・WASM（完全な実行時の経路）と JavaScript で実行する。結果、出力、ハンドラーの入れ子と転送、早期リターンや `?`・トラップの後に対応が戻ることは、インタプリタと同じである。
- ネイティブと WASM の実行時は、スレッドごとに `(操作名, ハンドラー)` のスタックを持つ。`Op.handle` は対応を積んで本体を呼び、本体がどう終わっても元の長さに戻す。`Op(...)` は最も内側の同じ操作の対応をスタックから一時的に外してハンドラーを呼び、戻した後に元の位置へ入れ直す。ハンドラーがなければ `SHK-E001`（`unhandled operation Op`）で止まる。型検査が未処理の操作を拒むので、通常は起きない。
- JavaScript では、呼び出しごとの文脈（`$ctx`）に操作からハンドラーへの表を持たせ、関数の呼び出しで引き継ぐ。`Op.handle` は表に対応を加えた文脈で本体を呼び、`Op(...)` は自身の対応を外側の対応に戻した文脈でハンドラーを呼ぶ。
- 操作を使う関数は直接経路に入らない（`--explain` は完全な実行時の経路を示す）。
- タスクを囲む `await Op.handle(task, handler)`、`Clock.handle` などのホスト操作の代替は、従来どおりインタプリタだけで動き、ほかのターゲットではその位置の `SHK-B001` になる。

## 影響

`examples/price.shiki` などの独自の操作を使うプログラムが `shiki run --target native|wasm|js` と `shiki build` で動く。従来 `SHK-B001` で止まっていたプログラムが通るだけで、すでに動いていたプログラムの結果は変わらない。

## 試験

`tests/conformance/user-effects.shiki` は、`Result` を返す操作、クロージャのハンドラー、外側への転送、関数値としての操作、ループ中の操作、異なる操作の入れ子、`?` による早期終了の後の対応の復元を調べる。差分テスト（`backends.rs` の `differential_execution`）と `javascript.rs` の比較で、ネイティブ・WASM・JavaScript の出力がインタプリタと一致することを確かめる。`examples/price.shiki` も JavaScript の比較に加えた。
