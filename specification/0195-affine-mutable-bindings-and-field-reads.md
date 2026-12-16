# ADR 0195 — アフィンな値を `let mut` に置いてループで更新し、複製できるフィールドを読む

採用。対象は型検査器のアフィンな値の検査（[ADR 0020](0020-affine.md)）。実行時の値の表現と、インタープリター、ネイティブ AOT、WASM AOT、JavaScript の生成規則は変えない。新しい構文、予約語、prelude の名前は追加しない。末尾呼び出しの最適化は導入しない。Issue #255 に対応する。

```shiki
newtype Authed = Unit

affine struct Session[State] { id: Int, seq: Int }

fn login(id: Int) -> Session[Authed] { Session { id: id, seq: 0 } }

fn send(s: Session[Authed], msg: String) -> Result[(Session[Authed], Int), String] {
  if msg == "" {
    return Err(format("session {} refused message {}", s.id, s.seq))
  }
  Ok((Session { seq: s.seq + 1, ..s }, msg.len()))
}

fn send_batch(initial: Session[Authed], payloads: Array[String]) -> Result[(Session[Authed], Int), String] {
  let mut s = initial
  let mut bytes = 0
  for msg in payloads {
    let (next, n) = send(s, msg)?
    s = next
    bytes += n
  }
  Ok((s, bytes))
}

fn close(s: Session[Authed]) -> Int { s.seq }

fn main() effects { Console } {
  let mut payloads = []
  for i in 0..<100000 {
    payloads = payloads.push(i.to_string())
  }
  match send_batch(login(7), payloads) {
    Ok((s, bytes)) => println((s.id, bytes, close(s))),
    Err(e) => println(e),
  }
  match send_batch(login(8), ["a", "", "c"]) {
    Ok((s, _)) => println(close(s)),
    Err(e) => println(e),
  }
}
```

```text title="実行結果"
(7, 488890, 100000)
session 8 refused message 1
```

## 背景

ADR 0020 はアフィンな値を `let mut` に置くことを禁じ（SHK-T013「mutable bindings must be copyable」）、ループの外のハンドルをループの中で消費することも禁じていた。ハンドルを使い回す手段は再帰だけで、末尾呼び出しを最適化しないため、深さ 10,000 の SHK-R005 を超える件数（1 つのセッションで 10,001 件以上のメッセージ）を処理できなかった。また、フィールドの読み取りは値全体を消費したため、`Conn { seq: c.seq + 1, ..c }` は `c.seq` を読んだ時点で `c` が移動済みになり SHK-T013 だった。すべてのフィールドが整数でも、先に `let Conn { id, seq } = c` で分解する必要があった。

## 決定

### `let mut` の束縛

- `let mut` の変数（パターンの `mut` を含む）はアフィンな値を持てる。変数を値として読む（引数に渡す、別の変数に束縛する、照合する、表示する）と、従来どおり値は移動し、変数は移動済みになる。
- 移動済みの変数に `s = value` で値全体を代入すると、再び使えるようになる。値を持っている変数に代入した場合、前の値は捨てられる（アフィンな値は捨ててよい、ADR 0020）。`s.seq = 1` や `s.seq += 1` のようなフィールドへの代入は値を移動しないが、移動済みの変数には使えない（SHK-T013「value already moved」）。
- 分岐は従来どおり合流する。いずれかの続く経路で移動済みのままなら、合流の後は移動済み。`return`・`break`・`continue` で抜ける分岐や `match` の腕は合流に含めない。

### ループ

- ループの外で宣言した `let mut` の変数は、ループの中で移動してよい。ただし、反復の終わりと `continue` の時点で、反復の始めに使えた変数は再び代入されていなければならない。そうでなければ SHK-T013「's' is moved in an iteration of this loop but not assigned again before the next one; assign it a new value (`s = ...`) after the move, or leave the loop with break」とする。分岐の片方だけで代入する場合も、その分岐を通らない反復で使えなくなるため拒否する。
- `break` で抜ける時点では代入しなくてよい。ループの後では、ループに入った時点（`for` が一度も反復しない場合、`while` では最後の条件の評価の後）と各 `break` の時点のいずれかで移動済みなら移動済みとする。`return` と `?` による脱出は合流に含めない。
- `let mut` でない外側のハンドルをループ・`while` の条件・`match` のガードで消費することは従来どおり拒否する。ループでは「a loop cannot consume an outer handle; declare it with `let mut` and assign it again in each iteration」と、直し方を示す文面にした。ガードの中での消費は `let mut` でも拒否する（「a loop or guard cannot consume an outer handle」、ガードが偽になった後の腕で値が残っている必要があるため）。
- この検査は反復の回数によらないので、ハンドルを持つ状態でいくらでも長く繰り返せる。実行時の負担は通常の変数の更新と同じ。

### 複製できるフィールドの読み取り

- アフィンな構造体の値を持つ変数（引数、`let`、`let mut`）から、型が複製できる（アフィンでない）フィールドを `c.seq` のように読んでも、`c` は移動しない。読む時点で `c` が移動済みなら従来どおり SHK-T013。`c.inner` のようにフィールドの型がアフィンなら、従来どおり `c` 全体を移動する。
- これにより `Conn { seq: c.seq + 1, ..c }` は `c.seq` を読んでから `..c` で `c` を一度だけ消費する。`format("{} {}", s.id, s.seq)` のような複数のフィールドの読み取りもできる。
- 契約（`requires`・`ensures`）の中の読み取り、クロージャーによる捕捉、利用者の総称関数へのアフィンな値の受け渡しは、従来どおり扱いを変えない。

## 互換性

以前は SHK-T013 だったプログラムが通る。拒否していた操作を許すだけで、通っていたプログラムの型と動作は変わらない。ループの中で外側のハンドルを消費したときの文面と、`let mut` のアフィンな変数の誤りの文面が変わる（コードは SHK-T013 のまま）。ADR 0020 の「This subset excludes mutable handles」と「Reject consumption of outer handles in repeated conditions, bodies and guards」は、`let mut` の変数について本 ADR で置き換える。保証は従来どおり検査した束縛ごとで、同じ値を二度使うことと移動の後に使うことを型検査で拒否する。

## 試験

`tests/conformance/affine-loops.shiki` で、10,001 件のメッセージを 1 つのセッションで送る `for` ループ、`?` による途中の脱出、`match` の腕の `return` を含む `while` ループ、複製できるフィールドの読み取りと `..s` の更新を、インタープリター、ネイティブ、WASM（`backends.rs`）と JavaScript（`javascript.rs`）で照合する。10 万件でも 4 つのターゲットで同じ結果になることを手元で確かめた。`crates/shiki-interpreter/tests/affine.rs` の `mutable_affine_bindings_are_assigned_again_after_each_move` と `copyable_fields_are_read_without_moving_the_record` が許す場合と拒否する場合（代入しない反復、片方の分岐だけの代入、`break` の後の使用、移動後のフィールドへの代入、ガードでの消費）を、`tests/compile-fail/affine_loop_move.shiki` と `affine_field_after_move.shiki` が診断を確かめる。
