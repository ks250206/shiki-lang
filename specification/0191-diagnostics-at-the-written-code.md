# ADR 0191 — 診断を利用者の書いたコードと操作に合わせる

採用。対象は CLI の診断の位置と型検査器・試験の検査の文面。言語の意味、構文、予約語、prelude の名前は変えない（Issue #250）。

## 背景

実際のアプリケーションの開発で、次の診断が書いたコードや操作と食い違っていた。

1. `std.fs` などの組み込みの標準モジュールの中で `shiki build --target native|wasm` が対応していない操作に当たると、SHK-B001 はプロジェクトに存在しない `src/std/fs.shiki:40:9` だけを示し、利用者のどの呼び出しが原因か分からなかった。
2. `m["a"] = 1`（`m: Map[String, Int]`）は配列の添字と見なされ、SHK-T001「expected Int, found String」になった。読み出しの `m["a"]` は既に `.get(key)` を案内している。
3. `Json.encode` に `invariant` 付きの構造体や `newtype` を渡すと、SHK-T011 は「convert a plain record and use try_from to check its invariant」「decode the base value and call the newtype constructor」と読み込み向けの案内をした。
4. `@test async fn f() -> Result[Unit, String]` は SHK-T002「@test requires a parameterless Unit function」になるが、引数がないのに「parameterless」と言われ、`@test(cases = ...)` や `@before_each` の固定値では引数を取れることも示さなかった。

## 決定

- **標準モジュールの中の SHK-B001**: ネイティブ・WASM・JavaScript のビルドで、組み込みの標準モジュール（同名のファイルがディスクにないもの）の中の SHK-B001 は、利用者のコードから標準モジュールの関数への最初の呼び出し（その関数から直接の呼び出しを辿って原因の位置に届くもの）の位置で報告し、文に「(used by std.net.tcp_connect)」を足す。JavaScript ターゲットが既に使っている書き方に合わせる。呼び出しが見つからないときや、ほかの診断が組み込みの標準モジュールを指すときは、パスの代わりに `<std.fs>` と表示する。
- **`Map` と `Set` への添字の代入**: SHK-T001「Map[String, Int] does not support index assignment; insert returns the updated collection: write `m = m.insert(key, value)`」。`Set` は `s = s.insert(item)`、フィールドの中の `Map` は `h.m = h.m.insert(key, value)` と書いた場所の名前で示す。（`Map` は [ADR 0354](0354-map-element-update-syntax.md) で添字の代入に対応したので、この診断は `Set` と `--frontend stage0` にだけ残る。）
- **符号化の SHK-T011**: `Json.encode` などの符号化の呼び出し（`Csv.encode`、`Csv.encode_with`、`Csv.encode_sorted`、`Json.encode_declared`、`Toml.encode` などの構造化形式の encode）では、`newtype` に「a newtype cannot be encoded directly; encode its base value with .value()」と案内する。読み込みの案内は変えない。`invariant` 付きの構造体は、検査済みの値として符号化できる（[ADR 0205](0205-recursive-and-pretty-data.md)）。
- **`@test` の形**: [ADR 0194](0194-try-from-conversion-and-result-tests.md) の「@test requires a parameterless function that returns Unit, Result[Unit, E] or Option[Unit]」を先頭に保ち、合わない部分を続ける。引数がなく戻り値の型が合わなければ「; this one returns Int」のように実際の型を、引数があれば「; parameters receive case values with @test(cases = [...]) or the fixture of an enclosing @before_each」を続ける。（当初は ADR 0087 の文面を先頭にしていたが、#253 で `Result[Unit, E]` と `Option[Unit]` を返すテストを認めたため、ADR 0194 の文面に合わせた。）

## 文書

`docs/src/content/docs/next/traits.md` の「同じ名前のメソッドを宣言する 2 つのトレイトは実装できない」「トレイトのメソッドの型引数と型引数を持つトレイトは今後の拡張」という記述を、現在の動作（[ADR 0160](0160-same-named-trait-methods.md)、[ADR 0161](0161-generic-traits.md)、[ADR 0162](0162-trait-method-type-parameters-and-remaining-limits.md)）に合わせた。`README.md`・`README.ja.md` の `defer` の対象に JavaScript を加えた。

## 互換性

診断の位置と文だけが変わる。受理するプログラムとその意味、終了コードは変わらない。`@test` の文は従来の文を先頭に含むので、従来の文で探す道具はそのまま使える。`shiki compat --against specification/edition-2026.json` の結果は変わらない。

## 試験

- `crates/shiki-cli/tests/backends.rs` の `standard_library_limits_point_at_the_callers_code` が、`std.net.tcp_connect` を使うパッケージのネイティブと WASM のビルドで、SHK-B001 が `src/main.shiki` の呼び出しの行を指すことを確かめる。
- `crates/shiki-interpreter/tests/diagnostics.rs` が `Map`・`Set`・フィールドの中の `Map` への添字の代入と、符号化と読み込みの SHK-T011 の文を、`test_runner.rs` が `@test` の形の文を確かめる。
