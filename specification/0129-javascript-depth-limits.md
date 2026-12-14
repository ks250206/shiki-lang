# ADR 0129 — JavaScript の呼び出しと値の深さの上限を引き上げる

採用。[ADR 0117](0117-depth-limits.md) の表のうち JavaScript（`--target js`）の行を置き換える。WASM の上限（512）は変えない。上限に達したときに `SHK-R005` で止まるという方針も変えない。

## 背景

JavaScript では呼び出しの深さと値の入れ子の深さがどちらも 512 で、600 要素の連結リストを作るだけ、または 600 段の再帰だけで `SHK-R005` になっていた（インタプリタとネイティブでは 10,000 と 100,000）。生成コードは Shiki の呼び出し 1 回を JavaScript の関数呼び出し 1 回に対応させるので、`node` の既定のスタック（約 1 MB）で単純な再帰は 4,000 段ほど積める。一方で表示・`==`・ハッシュは値の深さだけ再帰し、1 段あたり数個の JavaScript の関数を使うため、深さ 1,800 ほどの値でスタックを使い切る。

## 決定

| ターゲット | 呼び出しの深さ | 値の深さ |
| --- | --- | --- |
| JavaScript（`--target js`） | 10,000（エンジンのスタックが先に尽きることがある） | 1,000 |

- 呼び出しの深さの上限をインタプリタと同じ 10,000 にする。エンジンのスタックが先に尽きて `RangeError` が投げられたときは `SHK-R005`（`call depth limit exceeded`）として報告する。位置は、値の表示（`println` など）と `==` の中で尽きたときはその式、それ以外はその時点でまだ戻っていない最も内側の関数の定義である。生成コードは関数から戻るときにこの位置を呼び出し元のものに戻す。`shiki run --target js` と、`node` で実行したビルド済みモジュール（[ADR 0128](0128-artifact-runtime-error-locations.md)）で同じである。
- エンジンのスタックが尽きる深さはインタプリタの上限と一致しないので、位置はインタプリタと異なることがある。1 つの関数だけの無限の再帰では、どちらもその関数の定義を指す。
- 値の深さの上限を 1,000 にする。表示・比較・ハッシュが既定のスタックに収まる深さで、上限を超える値は従来どおり作った位置で `SHK-R005`（`value depth limit exceeded`）になる。
- 反復子の入れ子の上限（512）は全ターゲットで同じなので変えない。
- WASM は 512 のままにする。WASM の関数呼び出しはホストのエンジンのネイティブスタックに積まれ、線形メモリのスタック（`-zstack-size`）を大きくしても深さは増えない。`node` で `-zstack-size` を 1 GiB にして試すと、direct 経路の単純な再帰も 3,000 段から 5,000 段の間で `RangeError` になった。WASM の中から捕捉する方法もないため、上限を上げるには再帰をヒープ上のフレームに変換する必要がある。

## 影響

4,000 段ほどまでの再帰と 1,000 段未満の値は、JavaScript でもインタプリタと同じ結果になる。それより深い再帰と、深い再帰の中での深い値の表示・比較（例えば 3,000 段の再帰の中で 990 要素の連結リストを表示する）は、インタプリタでは動いても JavaScript では `SHK-R005` で止まることがある。`node --stack-size=4000 app.mjs` のようにスタックを大きくすると、より深く積める。

## 試験

`javascript.rs` の `depth_checks_follow_evaluation_order_and_report_closure_call_sites` で、3,000 段の再帰と 900 要素の連結リストの表示・比較がインタプリタと一致すること、無限の再帰がどちらでも `SHK-R005` になることを確かめる。`exhausted_engine_stack_reports_the_active_expression` は、深い再帰の中の表示と `==` でスタックが尽きたとき、その式の位置で止まることを確かめる。`closure_capture_depth_matches_the_interpreter_at_construction` と `lazy_iterators_retain_the_depth_of_their_source` は新しい上限 1,000 の位置で止まることを確かめる。`backends.rs` の `built_artifacts_report_runtime_errors_with_source_positions` は、無限の再帰についてビルドした各成果物の出力が `shiki run` と一致することを確かめる。
