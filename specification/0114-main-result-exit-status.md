# 0114 — `main` の戻り値と終了コード

採用。対象は型検査器（`main` の戻り値の型）、インタープリター・native・wasm・js の各実行経路、`shiki run` の終了コード。

## 背景

これまで `main` が失敗を伝えられるのは `Result[Unit, String]` の `Err` だけだった。`Result[Unit, Int]`、`Result[Int, String]`、独自の列挙型をエラーに持つ `Result`、`Option[T]` の `None` を返しても、`shiki run` は何も表示せず終了コード `0` で終わり、失敗を見落としやすかった。`fn main() -> Int` も受け付けたが、値は捨てられていた。

## 決定

- `main` の戻り値の型は `Unit`、`Never`、`Result[T, E]`、`Option[T]` のいずれかに限る。それ以外は検査時に `SHK-T002`「main must return Unit, Result[T, E] or Option[T], not …」とする。整数を終了コードとして使う案は採らない。ターゲットごとに終了コードの範囲や意味が異なり、`Cli.exit` がすでに明示的な終了コードの手段を提供しているためである。
- `Result[T, E]` の `Err(e)` は、`E` が何であっても `SHK-R011` で失敗し、終了コードは `1`。メッセージは `e` を `println` と同じ形で表示したもの（`Err(3)` は `3`、`Err(Bad(4))` は `Bad(4)`、`Err("boom")` は `boom`）。
- `Option[T]` の `None` は `SHK-R011`「main returned None」で失敗する。
- `Ok(_)` と `Some(_)` は成功で、中の値は表示しない。
- 同期・非同期の `main` の両方に適用し、インタープリター・native・wasm・js の各ターゲットで同じ診断と終了コードになる。js ターゲットで JavaScript の型に写せない戻り値（独自の列挙型など）を持つ `main` は、実行はできるが ES Module の `main` としては公開しない。

## 互換性

`Result[Unit, String]` の扱いは変わらない。`Err` を返す他の `main` は終了コードが `0` から `1` に変わる。`Unit`・`Result`・`Option` 以外を返す `main` は検査エラーになる。リポジトリ内の例とテストにはそのような `main` はない。
