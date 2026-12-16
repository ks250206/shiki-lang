# ADR 0194 — `?` は `From` で誤りを変換し、`@test` は `Result` と `Option` を返せる

採用。対象は型検査器（`?` の書き換え、`@test` の署名の検査）とテストの実行器。変換は型検査器が通常の式に書き換えるので、インタープリター、ネイティブ AOT、WASM AOT、JavaScript は同じ書き換えた式を実行する。新しい構文、予約語、prelude の名前は追加しない。Issue #253 に対応する。

```shiki
enum AppError { Io(String), Code(Int) }

impl From[String] for AppError {
  fn from(s: String) -> AppError { Io(s) }
}

impl From[Int] for AppError {
  fn from(n: Int) -> AppError { Code(n) }
}

fn read(fail: Bool) -> Result[Int, String] { if fail { Err("boom") } else { Ok(1) } }

fn code(fail: Bool) -> Result[Int, Int] { if fail { Err(7) } else { Ok(2) } }

fn run(a: Bool, b: Bool) -> Result[Int, AppError] {
  let x = read(a)?
  Ok(x + code(b)?)
}

fn main() effects { Console } {
  println(run(false, false))
  println(run(true, false))
  println(run(false, true))
}

@test
fn reads() -> Result[Unit, AppError] {
  assert run(false, false)? == 3
  Ok(())
}
```

```text title="実行結果"
Ok(3)
Err(Io("boom"))
Err(Code(7))
```

## 背景

`?` は `Result[T, E]` の `Err(e)` をそのまま返すため、関数の誤りの型 `E2` と `?` を付けた値の誤りの型 `E1` が一致しなければ SHK-T001「expected MyErr, found String」だった。`impl From[String] for MyErr` を書いても使われず、呼び出しごとに `.map_err(...)` が必要になり、利用者が誤りの型を `String` にそろえがちだった。`@test` 関数は `Unit` だけを返せたため（[ADR 0087](0087-test-runner.md)）、`main` が [ADR 0114](0114-main-result-exit-status.md) で得た `?` をテストでは使えず、`.unwrap()` が並んだ。

## 決定

### `?` の誤りの変換

- 戻り値の型が `Result[U, E2]` の関数（クロージャーと非同期関数を含む）の中で `Result[T, E1]` の値に `?` を付け、`E1` と `E2` がどちらも決まっていて異なるとき、`impl From[E1] for E2` があれば `Err(e)` を `Err(E2.from(e))` に変換して返す。型検査器は `value?` を `(match value { Err(e) => Err(E2.from(e)), r => r })?` と同じ式に書き換える。`From` の実装は、メソッドの呼び出しと同じ規則で探す。
- `E1` と `E2` が同じとき、またはどちらかがまだ推論で決まっていないときは、従来どおり両者を同じ型として扱い、変換しない。`Option` に対する `?` は変えない。
- 実装がなければ SHK-T001「'?' cannot convert the error Bool to AppError: implement From[Bool] for AppError, or convert it with .map_err(...)」とする。従来の「expected AppError, found Bool」より、直し方が分かる文面にした。
- [ADR 0104](0104-standard-traits-and-derive.md) の「`?` は `From` で変換しない」は、この決定で置き換える。ADR 0104 が挙げた懸念のうち「どの `From` が呼ばれたか」は、変換元と変換先の型がどちらも具体的に決まっている場合だけ変換するので、`From[E1] for E2` の 1 つに定まる。誤りの型を変えたときに別の実装が黙って選ばれる懸念は残るが、変換先は関数の宣言した戻り値の型に限られ、実装がなければ誤りになる。呼び出しごとの `.map_err` が利用者に誤りの型を `String` にそろえさせる弊害の方が大きいと判断した。
- 誤りの型の変換は `?` に限る。`return Err(e)` や `Err(e)` の値を `E2` の位置に書く場合は従来どおり型が一致する必要がある。暗黙の変換を広げると、どの値が変換されたかが読み手に分からなくなるため。

### `@test` の戻り値

- `@test` 関数（同期・非同期、パラメーター化を含む）は、`Unit` に加えて `Result[Unit, E]` と `Option[Unit]` を返せる。`E` は表示できる任意の型。本体で `?` を使える。
- `Err(e)` を返したテストは SHK-R011「the test returned Err(…)」、`None` を返したテストは SHK-R011「the test returned None」で失敗する。値は入れ子の表示（[ADR 0121](0121-nested-string-display.md)）で示すので、`Err("bad")` は `Err("bad")` と表示する。`Ok(())` と `Some(())` は成功。失敗の位置はテスト関数の名前。
- 署名の誤りの文面は、受け付ける型を示すように変える。引数を取らない `@test` が `Unit` 以外を返すと「@test requires a parameterless function that returns Unit, Result[Unit, E] or Option[Unit]」、パラメーター化したテストでは「@test must return Unit, Result[Unit, E] or Option[Unit]」。ADR 0087 の「誤りの文面も `@test requires a parameterless Unit function` のまま」は、この決定で置き換える。`Result[Int, E]` のように `Unit` 以外の成功値を返す署名は従来どおり拒否する（成功値を捨てることになるため）。

## 互換性

以前は型エラーだったプログラムとテストが通る。`?` の書き換えは誤りの型が異なり、従来は SHK-T001 になっていた場合だけに起こるので、通っていたプログラムの動作は変わらない。`@test` の署名の誤りの文面と、`?` で誤りの型が一致しないときの文面が変わる（コードは SHK-T001 と SHK-T002 のまま）。`shiki compat --against specification/edition-2026.json` の結果は変わらない。

## 試験

`tests/conformance/error-conversion.shiki` で、2 つの `From` の実装による変換、同じ誤りの型の `?`、クロージャーの中の `?`、構造体への変換、非同期関数の `await f()?` を、インタープリター、ネイティブ、WASM（`backends.rs`）と JavaScript（`javascript.rs`）で照合する。`crates/shiki-interpreter/tests/standard_traits.rs` の `try_converts_errors_with_from` が変換と誤りの文面を、`tests/compile-fail/try_without_from.shiki` が実装のない変換を、`crates/shiki-interpreter/tests/test_runner.rs` の `tests_returning_result_or_option_fail_on_err_and_none` が同期・非同期のテストの成功と失敗と表示を、`signatures_are_checked_against_their_scope` が署名の文面を確かめる。
