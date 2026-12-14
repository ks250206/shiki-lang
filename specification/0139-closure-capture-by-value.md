# ADR 0139 — クロージャーによる可変変数の値の捕捉

採用。対象は型検査器と JavaScript の出力（インタープリター、ネイティブ AOT、WASM AOT はもともと値を複製して捕捉する）。新しい予約語、演算子、prelude の名前は追加しない。Issue #217 に対応する。

```shiki
fn main() effects { Console } {
  let mut rate = 3
  let scale = fn(x: Int) -> Int { x * rate }
  rate = 10
  println((scale(2), rate))
  let mut acc = 0
  for i in 0..<3 {
    let show = fn(k: Int) -> Int { acc * 10 + k }
    acc += i
    println(show(i))
  }
}
```

```text title="実行結果"
(6, 10)
0
1
12
```

## 背景

これまで `let mut` の変数をクロージャーの中で読むと SHK-T006「cannot capture a mutable variable; bind an immutable snapshot first」になった。利用者は `let snapshot = x` と書き直す必要があったが、言語の値はすべて値の意味論（配列や Map も複製として振る舞う）なので、作成時の値を写すこと以外に意味のある解釈はほとんどない。

候補は 2 つあった。

1. **作成時の値で捕捉する**。クロージャーを作った時点の変数の値を写す。後から外側で代入しても、クロージャーの中の値は変わらない。
2. **`Cell[T]` のような共有される可変の箱を加える**。外側とクロージャーが同じ記憶域を見る。

## 決定

1 を採る。

- クロージャーは捕捉する変数を、`let` か `let mut` かにかかわらず、作成時の値として捕捉する。SHK-T006 は出さない。
- クロージャーの中から捕捉した変数（そのフィールドや要素を含む）へ代入すると SHK-T004 とし、「a closure captures 'x' by value when it is created, so it cannot assign to it; return the new value from the closure and assign it outside (`x = f(x)`), or use a for loop」と案内する。代入を許すと、外側の変数が変わったように見えて変わらないため、黙って受け付けない。
- クロージャーの中で宣言した `let mut` は従来どおり書き換えられる。
- ループの中で作るクロージャーは、その反復の時点の値を捕捉する。
- `Cell[T]` は加えない。共有される可変状態は、値の意味論、エフェクトの検査、ネイティブの一意性の推論（[ADR 0105](0105-uniqueness-inference.md)）の前提を崩す。集計は `fold` や `for` ループで書く。

インタープリター、ネイティブ AOT、WASM AOT は捕捉の時点で値を写していたので、結果は変わらない。JavaScript の出力は `let mut` の局所変数をその場で書き換える（[ADR 0113](0113-javascript-in-place-updates.md)）ため、クロージャーを作るときに捕捉する可変の局所変数を `share` で写し、クロージャーの本体はその写しを読む。

## 見送った項目

- 外側の変数を更新するクロージャー（`xs.iter().for_each(fn(x) { total += x })`）。共有される可変状態を導入しない限り書けないので、`fold` か `for` を使う。

## 互換性

SHK-T006 になっていたプログラムが通る。`tests/compile-fail/capture.shiki` はクロージャーの中での代入（SHK-T004）を確かめる内容に変えた。

## 試験

`tests/conformance/closure-mutable-captures.shiki` をインタープリター、ネイティブ、WASM（`backends.rs`）と JavaScript（`javascript.rs`）で照合する。`crates/shiki-interpreter/tests/diagnostics.rs` の `closures_capture_mutable_variables_by_value` が代入の拒否と案内を確かめる。
