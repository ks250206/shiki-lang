# ADR 0351 — Native Core のコルーチン：async 状態機械と generator

- **状態** 採択
- **日付** 2026-12-22
- **対象** [#588](https://github.com/ks250206/shiki-lang/issues/588)（Epic Phase 13.3）。生存値と所有権は [ADR 0348](0348-liveness-and-ownership.md)（#600）に従う。
- **改訂** 逐次の駆動ループ、論理時計、出力の中継、「拒否と既知の差」の一部は [ADR 0352](0352-native-task-executor.md)（#589）が置き換えた。フレームの形と SSA の修復、generator は本 ADR のままである。Wasm への共有は [ADR 0367](0367-wasm-core-lowering-and-ownership.md) の `coroutines` で選ぶ。

## 目的と境界

Stage 2 の Native AOT（`--target native --pipeline core`）で、中断する `async fn`、
ジェネリックな async trait メソッド、`generator fn` を `lower` が Core を作る段階で
直接状態機械に分割する。旧 `compiler/async_sm.shiki` は Shiki ソースを文字列として
組み立て直し、構文解析と型検査をやり直していた。これを `compiler/async_legacy.shiki`
へ改名し、Channel を含む WasmGC と JIT の部分集合だけに残す（#589 で削除する）。
新しい `compiler/async_sm.shiki` は計画、フレーム形状、SSA 修復、不要引数の除去、
保存状態の報告を持ち、ソースを生成しない。

Core の wire 形式、Runtime ABI 3（`SHIKI_RT_ABI_VERSION == 3`）、Slot ABI 3、
Computational Provider ABI 1 は変更しない。マルチスレッドのスケジューラーと
Channel のキューは #589、通常関数の物理 Slot 圧縮は #609 で扱う。本 ADR の実行器は
`main` から逐次に駆動する論理時計である。

## 対象の決定

`async_sm.plan` はパッケージ全体を 1 度走査する。

- **S（中断する）** `Task.sleep`・`join`・`zip`・`select`・`timeout` を await する関数と、S の関数を await する関数の不動点。メソッドは名前で照合するため、型引数でディスパッチする呼び出しも保守的に含む。
- **Q（静かに走る）** タスク結合子の子として起動され得る関数と、それらが await する関数の閉包。
- **フレームを持つ関数** S ∪ Q。各インスタンス（単相化ジョブ）が固有のフレーム型を持つ。それ以外の `async fn` は従来どおり直接呼び出す。
- **直接の await** コルーチンの中でも、フレームを持たない関数、ホスト操作（`Fs.read_text`・`Io.read`・`Clock.now_millis`・`Cli.args` など）、`Task.all` の await は中断点にならず、その場で直接呼び出す。`Task.all` は逐次の prelude で純粋な worker を走らせる。Q の関数を `Task.all` の関数値や同期の呼び出し側から使うときは、`Start` を作って 1 度だけ poll する。純粋な worker は時計を使えないため 1 度の poll で `Done` になり、そうでなければ SHK-R012 で停止する。
- **generator** `generator` 属性を持ち `Iterator[T]` を返す同期関数。

## フレームと poll の規約

フレームはインスタンスごとの列挙型 `NAME$frame` である。

```text
Done(result) | Gone | Start(params...) | S0(saved...) | S1(saved...) | ...
```

中断する関数 `f` は `f(frame, now, quiet) -> $poll[frame]` になる。`$poll[S]` は
`{ state: S, wake: Int, out: String }` のレコードで、フレーム型より前に 1 度だけ追加する。

- `Start` は呼び出し側が引数を 1 度だけ評価して作り、本体はまだ実行しない。
- `now` は論理時刻（ミリ秒）、または `CANCEL = -1`。`wake` は次に再開すべき最も早い時刻で、待つものがなければ `NEVER = 2^63 - 1`。
- `quiet` が 0 でなければ、`print` と `println` の出力を `out` に入れて返す。0 なら直ちに書き、`out` は常に空になる。`eprintln` は常に直接書く。
- 先頭のブロック 0 は `frame` の状態で分岐する。`Start` は本体へ、`S_k` は再開ブロック `R_k` へ入る。`Done` と `Gone` は取消なら `Gone` を返し（冪等な破棄）、それ以外の再開は SHK-R012 で停止する（二重再開の拒否）。

`main` が中断するときは `main` を駆動ループにし、本体を `main$poll` に置く。駆動ループは
`now = 0` から poll し、保留なら `now = max(now, wake)` として繰り返す。`wake == NEVER`
の保留は全タスクが待機中であり、SHK-R012 で停止する。

## 中断点の分割

コルーチンの本体を変換する間、`cfg.carried` はすべての束縛を合流と再開の辺で運ぶ
（`State.coroutine`）。中断点 k ではすべての束縛（中継中の出力を除く）を `S_k` に詰めて
`$poll` を返し、`R_k` が同じ束縛を新しい値として受け取る。

- **await** 子のフレームを隠し束縛として持ち、ループ先頭で 1 度 poll する。`Done` なら払い出しで続行し、それ以外は子の新しい状態を保存して保留を返す。再開時は取消を先に調べる。
- **Task.sleep(ms)** 期限 `now + ms` を保存して 1 度は必ず中断する。再開時に期限前なら同じ状態で再び保留する。
- **Task.timeout(ms, t)** `ms <= 0` は子を起動せず `Err("timeout")`。期限の判定を子の poll より先に行うため、期限と子の再開時刻が一致すれば子は再開されずに取り消される。完了は `Ok(v)`。
- **join / zip / select** 子ごとにフレームと出力バッファを持ち、先頭 `h` の子だけが出力を流す。子 i の `quiet` は `quiet | (h xor i)`。各 tick で未完了の子を引数順に poll し、先頭のバッファを中継し、完了した先頭は次へ進む。こうして中継される出力は、子を引数順に逐次実行した結果に等しい（ADR 0166）。select は引数順で最初に完了した子が勝ち、他を引数順に取り消してから全バッファを順に中継する。

`match` のガードは中断し、出力を中継し、可変の束縛を書き換えてよい。コルーチンでは腕の本体のブロックがパターンの束縛に続けてすべての束縛を受け取り、ガードを通った後の値で本体を始める。ガードが偽なら、その後の行もガード後の値で調べる。分岐木の兄弟の枝は、それぞれ分岐点の束縛から始める。

Core の値は、式の途中の一時値（`x + await f()` の左辺など）でも中断をまたげる。
`async_sm.repair` は、各 `S_k` の詰め込みが `R_k` へ流れる仮想グラフでは関数が正しい SSA
であることを利用し、実グラフで支配されない使用だけを Braun らのオンデマンド法で修復する。
再開ブロックはその値を新しいフィールドとして受け取り、同じ状態のすべての詰め込みが値を
渡す。合流ブロックには引数を足す。後始末ブロックへ届く一時値は SHK-B001 で拒否する。
続いて `async_sm.prune` が実際の使用、後始末、取消のいずれにも届かない引数とフィールドを
除き、`async_sm.renumber` が値番号を詰める。結果は `verify.verify` と、Native 生成時の
Rust `ir::verify` を通る。

## 生存値と所有権（ADR 0348）

保存集合は、再開後に生存する値と、`defer`・`errdefer`・取消に必要な値の和である。
`defer` だけが使う所有値は後始末ブロックの使用として残り、保存から落ちない。中断前に
しか使わない値（巨大な配列など）は保存しない。各 `S_k` は状態 k で初期化済みの値だけを
持つため、フレームの破棄は初期化済みの所有者をそれぞれ 1 度だけ解放し、未初期化の所有者に
触れない。実行時の `SHIKI_NATIVE_COUNTS=1` は試験したすべての経路で `alloc_count ==
free_count`、`release_count == retain_count + alloc_count` を示す。

`async_corpus.report` は保存状態を `frame NAME state K @SPAN saved [name: Ty, ...] bytes N`
の 1 行で表す。バイト数は ADR 0348 と同じく Slot 語の論理幅の和で、フレームの見出し、
詰め物、ヒープ本体を含まない。生存境界の試験（`compiler/async_corpus.shiki`）では、
中断前だけに使う 1000 要素の配列を保存せず、F64・列挙・クロージャ・Int と `defer` 専用の
資源を保存する。

## #589 への wake・resume・cancel・drop の契約

スケジューラーはフレームを値として排他的に所有し、次を守る。

1. **wake** 保留の `wake` は再 poll してよい最も早い時刻である。それより前の poll は状態を変えずに同じ保留を返す（期限前の sleep は同じ状態を詰め直す）。`NEVER` は時計では起きないことを表す。Channel の待機は #589 で外部の起床を加える。
2. **resume** poll は返されたフレームを使い、時刻は単調に進める。フレームの再開は元の値を書き換えないため、古い値の再 poll はその状態からの再実行になる。スケジューラーはこれをしない。`Done` と `Gone` の再開は SHK-R012。
3. **cancel** `now = CANCEL` の poll は保留中の子を先に（深さ優先、引数順に）取り消し、登録された `defer` と `errdefer` を逆順に 1 度ずつ実行して `Gone` を返す。`Start` の取消は何も実行しない。`Done` と `Gone` の取消は `Gone` を返すだけで、何度行ってもよい。
4. **drop** フレーム値の解放は保存値の参照を戻すだけで、後始末を実行しない。後始末が必要なフレームは解放前に取り消す。
5. **fault** 子の poll がトラップしたときは、同じグループの他の子を（`$polling` の子を除き）取り消してバッファを中継し、親の後始末を経て巻き戻す。select の勝者は、グループの後始末を外してから敗者を取り消す。敗者の後始末がトラップしても、同じ子が 2 度取り消されることはない。
6. **output** `quiet` と `out` による中継はスレッドをまたいでも引数順の出力を保つための規約で、#589 でも維持する。

## generator

`generator fn g(params) -> Iterator[T]` は事前条件を検査し、`Start(params)` を捕捉した
`next` クロージャを持つ prelude の反復子を返す。`next` は同じ分割で本体を実行し、
`yield v` で `Some((v, next の新しい反復子))`、本体の終了で `None` を返す。再開は
フレームを書き換えないため、保持した反復子のスナップショットはそれぞれの状態から再開する。
途中で破棄された反復子はフレームの保存値を解放するだけで、本体の後始末を実行しない。
参照インタプリタと JS は破棄した反復子の `defer` も実行し、`defer { assert false }` は
SHK-R003 で停止する。この差を残さないため、`yield` の時点で `defer` か `errdefer` が
登録されている generator は SHK-B001（`defer across yield in a Native generator`）で
拒否する。Wasm は走査を閉じるときに後始末を実行するので、この制限がない（ADR 0367）。`yield` より後に登録して本体の中で抜ける `defer` は受け付ける。
`Stream[T]` を返す `generator fn` は、自己ホストの型検査が SHK-T001 で拒否する。

## 拒否と既知の差

次は SHK-B001 で拒否する。中断する関数の `ensures` と `local` 引数、`defer` 内の await、
動的な async メソッド、async クロージャ、結合子を直接の子にする結合子
（`Task.timeout(a, Task.join(...))` など）と結合子の子にする `Task.all`、Channel（#589）、
2〜32 個以外の子を持つ結合子、静かに走る子から Console を使う同期関数・同期メソッド・
クロージャの呼び出しと `Stdout` への `Io.write`（その出力はバッファを通らない）、
`yield` をまたぐ `defer` と
`errdefer`、引数を持つ `main`。静かに走る子の `print` と `println` は、`Bytes` を含めて
すべてバッファを通る。

協調的な実行のため、await しない子は最初の poll で完了まで走る。`Task.timeout(30, spin())`
のような無限ループは打ち切れない。バッファ中（先頭でない）の子がトラップすると、その子の
後始末の出力は巻き戻しの時点で書かれ、兄弟の取消の出力より先に出る。参照インタプリタは
兄弟の取消を先に出す。先頭の子の失敗は一致する。

取り消された子の後始末がトラップすると、Native はそのトラップでプログラムを止める
（親の `defer` は 1 度ずつ走る）。参照インタプリタは取消（SHK-R009）を巻き戻しの原因として
保ち、後始末のトラップを捨てて続行する。たとえば敗者が `defer { println("loser defer");
assert false }` を持つ `Task.select` は、どちらでも `loser defer` を 1 度だけ出すが、
Native は SHK-R003 で終了する。

参照インタプリタの待機は実時間で進むため、同じ時刻に起きる兄弟の `Task.select` は
勝者の決まり方が実行ごとに変わりうる。Native の論理時計では引数順に決まる。試料は
同時刻の select を避ける。

## コンパイラ自身のインスタンス数

この変更単独では、`compiler-bootstrap` で自分自身を変換したときの Core 関数は
基準（3d55318）の 4007 から 4043 になる。現在の上限は 8192（ADR 0265・0296）。分岐の腕をクロージャにすると 1 つごとに
インスタンスが増えるため、`lower.shiki` の分岐は `open_arm`・`else_arm`・`join_arms`
の直線的な呼び出しで組み立てる。報告用の `report` は試験専用の `async_corpus.shiki` に置く。

## 試験

- `crates/shiki-cli/tests/selfhost_async.rs` は Stage 1 で各試料を Native に変換し、参照インタプリタと標準出力・標準エラー（位置とエラーコード）・終了コードをバイト単位で比較し、`SHIKI_NATIVE_COUNTS` の均衡を確かめる。試料は F64・構造体・列挙・配列・クロージャ・ジェネリックの値、一時値、ジェネリックな async trait、再帰と入れ子、await をまたぐ `?`、中断をまたぐ `defer` と `errdefer`、再開直前の取消、子の失敗、途中で破棄する generator、生存境界、結合子の子の引数での await、中断して束縛を書き換える `match` のガード、`Bytes` を含む出力の中継、コルーチン内のホスト操作と `Task.all`（`Task.join` の子と共有する関数を含む）、後始末がトラップする select の敗者である。拒否の試験は各形のエラーコード（`Stream` の generator だけ SHK-T001、他は SHK-B001）と理由を確かめる。
- 同じ試料を ASan と UBSan を有効にした実行時ライブラリでも実行する。
- `compiler/async_corpus.shiki` は保存状態の報告と生存集合を固定する。
