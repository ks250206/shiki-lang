# ADR 0175 — JavaScript で、誰も持たなくなったチャネルを所有関係から外す

採用。対象は JavaScript の出力（`shiki run --target js` と `shiki build --target js` のモジュール）のチャネル（[ADR 0172](0172-javascript-tasks-codecs-and-channels.md)）と、非同期関数の生成コード。新しい構文、予約語、演算子、prelude の名前は追加しない。

```shiki
enum Link { End, Next(Channel[Link]) }

async fn main() -> Result[Unit, String] effects { Async, Console } {
  let mut current = (await Channel.new[Link](1))?
  let mut sent = 0
  for i in 0..<200 {
    let next = (await Channel.new[Link](1))?
    let r = await Channel.send(current, Next(next))
    if r.is_err() {
      println((i, r))
      break
    }
    sent = sent + 1
    current = next
  }
  println(sent)
  Ok(())
}
```

```text title="実行結果"
200
```

## 背景

チャネルは、待ち行列にあるメッセージが運ぶチャネルとの所有関係を記録し、循環と深さ 512 を超える関係を `Err("cyclic resource ownership")`・`Err("resource ownership is too deep")` で拒む（`host/sync/storage.rs`）。インタプリタでは、誰も参照しなくなったチャネルは `Node::drop` で待ち行列ごと消え、その関係も外れる。上の例では古い `current` を捨てるたびに鎖が切れるので、200 回すべて送れる。

JavaScript の `sync.mjs` は関係を `sync.edges` に記録し、外すのはメッセージを受け取ったときだけだった。捨てたチャネルの関係が残り続けるため、上の例は 56 回目（深さ 9 × 57 > 512）で `Err("resource ownership is too deep")` になった（issue #244）。

JavaScript にはチャネルが捨てられた瞬間を知る手段がない。分かるのはガベージコレクターが回収した後だけである。さらに、生成コードが二つの理由で捨てたはずのチャネルを到達可能なままにしていた。

1. 生成コードは式の途中の値を一時変数（`const v2 = …`）に置く。非同期関数は `await` で中断するとき、フレームの変数をすべて保存する。`let mut current = (await Channel.new(1))?` の `Result` と中身の一時変数が関数の終わりまで最初のチャネルを持ち、そこから鎖全体が到達可能だった。
2. V8 の最適化コード（TurboFan）は、中断のときに以後読む変数だけを保存する。最適化の前に中断した時点で保存された変数の値は、その変数が以後読まれなければ上書きされない。`await Channel.send(current, Next(next))` の引数の一時変数は、最適化前の中断でチャネルを保存したまま残り、最適化後の数十回の送信の後で同じ誤りになった（2 万回の送信で 4,800 回目前後）。

## 決定

### 回収されたチャネルの関係を外す

- 関係を持つチャネルごとに `WeakRef` を `sync.refs` に置き、`FinalizationRegistry` に登録する。ホストがチャネルを回収したと知らせたら、その関係を外す。
- 送信が深さの上限を超えるときは、ホストのガベージコレクターを一度だけ動かし（新しいジョブで、送り手のそのジョブの参照を数えないように）、回収済みのチャネルの関係を外してから、同じ送信をもう一度確かめる。それでも超えるなら従来どおり `Err("resource ownership is too deep")` を返す。
- 循環は回収で解けない。新しい関係は生きている送り手から出るので、循環は必ず生きているチャネルだけを通る。循環の誤りでは回収せず、そのまま返す。
- ガベージコレクターは、ホストがすでに公開している `gc`、Bun の `Bun.gc(true)`、Node.js では `node:v8` の `setFlagsFromString("--expose-gc")` と `node:vm` で得た `gc` を使う。`shiki run --target js` と、`shiki build --target js` で作ったモジュールを `node` で直接動かす場合のどちらも Node.js の方法で回収する。

### 回収を求められないホスト

ブラウザなど、プログラムからガベージコレクターを動かせないホストでは、上限を超えた送信は待たずに従来どおり誤りを返す。回収済みのチャネルの関係は `FinalizationRegistry` の通知が来た時点で外れるので、同じ送信を後でやり直すと成功することがある。回収の時期はホストが決めるため、こうしたホストでは、インタプリタなら成功する送信が上限の誤りになりうる。回収の通知を待つ（上限を報告する前に一定時間待つ）方式は、通知が来る保証がなく、待ち時間だけ遅くなるので採らない。

### 一時変数を残さない

非同期関数の生成コードで、値を保持する一時変数を、使い終わったら `undefined` にする。

- 文が終わったら、その文が同じブロックに宣言した一時変数を消す。束縛がまだ読む一時変数（パターンの束縛が `v5.fields[0]` として参照するものなど）と、クロージャを含む文の一時変数（クロージャの本体が後で読む）は残す。残した一時変数は、外側の文が終わったときにもう一度判断する。
- `await` する呼び出しは、呼び出しの直後、中断する前に引数の一時変数を消す（`await promised(call(a, b), a = b = undefined)`）。最適化前の中断でも引数の変数には `undefined` が保存されるので、最適化後にチャネルが残らない。
- 数値・真偽値・文字・文字列・`()` の一時変数と同期関数の一時変数はチャネルを持たないので、従来どおり `const` のまま消さない。同期関数は中断しないため、フレームが長く残らない。

到達可能性の正確さは JavaScript エンジンの実装に依存する。この ADR が保証するのは、生成コードとランタイムが捨てたチャネルを持ち続けないことまでである。

## 結果

- 上の例と issue #244 のプログラムは、インタプリタと同じく 200 回すべて送れる。2 万回でも同じである。
- 生きている鎖（配列に保持したチャネルなど）は、従来どおり 56 回目で `Err("resource ownership is too deep")` になる。
- 深さの上限に達した送信は、Node.js で全体のガベージコレクションを 1 回動かす（小さなプログラムで 2〜5 ミリ秒）。上の例のように捨てたチャネルで鎖を伸ばし続けると、ホストが自分で回収するまで 56 回の送信ごとに 1 回動く（送信 1 回あたり 0.1 ミリ秒未満）。上限に達しないプログラムの速度は変わらない。
- 非同期関数の中の繰り返し（300 万回、構造体・タプル・`Option` の一時変数あり）の実行時間は、変更前と区別できない（計測のばらつき 2% 程度の範囲内）。

## 試験

- `crates/shiki-cli/tests/fixtures/channel-chain.shiki`: issue の例（200 回と 2,000 回）、`std.sync` と構造体を通した同じ鎖、保持したままの鎖の上限の誤りを、インタプリタと JavaScript で照合する（`javascript.rs` の `compare_execution_and_trap_spans`）。チャネルはネイティブと WASI にないため、この 2 つだけで照合する。
- `javascript.rs` の `built_module_forgets_dropped_channels`: 同じプログラムを `shiki build --target js` で作り、`node` で直接動かした出力がインタプリタと一致することと、`await promised(` を出力することを確かめる。
