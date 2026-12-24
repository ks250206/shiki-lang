# 0289 — async・await と Channel の状態機械

採択（#455 Phase 3c、#487）。[0280](0280-effect-handler-suspension-cleanup-and-stack-switching.md) の一回再開規約を、静的に展開できる構造化タスクに適用する。実行先は明示的な Core VM と WasmGC。インタープリターの auto は実時間とポリシーを維持するため従来の評価器に残す。

## 変換と境界

型検査済みの async main を根に、呼び出しごとに別のフレームを割り当てる。コンパイラーが生成する同期 Shiki のループを再度構文・型検査し、通常の HIR、単相化、Core 検査を通す。実行時にソースを解釈する処理や JS のスケジューラはない。PC と生存値はループのブロック引数になり、VM のレジスターと WasmGC のローカルに残る。生存区間の最小化はせず、不変の親引数を共有する。既存の IrTy、Op、Exit、ダンプ、ViolationKind で表現できるため、セルフホストの形式とコーパスは変わらない。

- 直線的な async 関数、直接 await、Task.join、Task.select、Task.timeout、Task.sleep、Channel の生成・送受信・close、Console、単純な let、結果の `?`、関数スコープの defer / errdefer を対象とする。子の起動は構造化呼び出しの一部。独立した Task.spawn や任意のハンドルを介したキャンセルは現行の呼び出し規則にない。
- 引数と送信値は束縛済みの値またはリテラル。Unit、Bool、Int、String とその Option、Result（エラーは String）、配列、2 要素組をスロットに保存できる。Channel は `let q = (await Channel.new[Int](1))?` のような固定容量（1〜1024）の生成場所で識別する。`Channel.new(0)` は言語としては値をためないランデブーで、範囲は 0〜1024 である（[0181](0181-aot-channels.md)）。この変換は容量 1 以上のリングバッファだけを生成するため、0 は対象外とする。明示的な Core VM と WasmGC では実行前に拒否し、auto では従来の評価器がランデブーとして実行する。`Semaphore.new` と `Broadcast.new` の範囲は 1〜1024 で、0 は常にエラーになる。
- 最大 32 フレーム、補助スロット 128 個。再帰、ループをまたぐ await、非同期クロージャ、local 引数、任意の効果ハンドラー、動的な容量や期限は対象外。対応外は実行前に拒否する。生成された命令のトラップ位置は async main に集約される。各中断点への位置対応、起動数に応じた動的割り当ては今後の課題。直接受け渡しの判定数は同じチャネルの送信箇所数と受信箇所数の積に比例する。
- タイマーは 0〜600000 の整数リテラル。実行可能な遷移がなくなったときだけ最小期限へ論理時刻を進める。期限 0 の子は起動しない。実行可能な遷移も期限もなければ待機中の通信にデッドロックの Err を返す。
- async main の結果は評価器と同じく報告する（[0114](0114-main-result-exit-status.md)）。Err(e) は main の名前の位置で SHK-R011 と e、None は `main returned None` で終了コード 1。Core のトラップ文は静的で、Core は文字列を比較できない。そこで e の候補（スケジューラーの 3 種、Err のリテラル引数、名前を介した Err があれば全文字列リテラル）を静的に列挙し、`(byte_len, len)` で識別する。生成ループは終了番号を返し、番号 k の事前条件付き補助関数のトラップを下げた後に SHK-R011 と候補 k の文へ書き換える。計算した文字列（`+`）を含むか、候補の長さの組が衝突する場合は実行前に拒否する。

## 所有権と競合

I1–I3 に従い、子は親の動的なマスクや借用を持ち出さない。対応表が必要な async 呼び出しは展開しない。静的なフレーム ID はホストスタック位置に依存せず、親の保存領域は全子の完了・取り消しまで残る。同期 Handle の探索規則は 0280 のまま。

I4 の所有権は PC 自体で表す。0 は未起動、正値は実行可能、−1 は終了、−k（k ≥ 2）は再開先 k の待機。待ち行列は各中断点の PC 判定を静的に列挙したもので、別に古い通知を保持しない。単一実行者が次の順序で処理する。

1. 親から順に実行可能なフレームを次の中断または終了まで進める。確定済みの転送はこの段階で双方が受け取る。
2. 子から親へ完了と期限を処理する。join は引数順で結果を集め、select は同時完了時に引数順で選ぶ。敗者と期限切れの部分木は PC を −1 にして登録済みの後始末を消費する。順序はフレームの後順で、子は親より先、兄弟は引数順。評価器が group の出力を引数順に中継する順序（ADR 0166）と一致する。各フレーム内は登録の逆順。正常時は errdefer を飛ばし、Err・取り消し・トラップでは両種を実行する。算術や添字のトラップでは Core の unwind 経路から登録フラグ付きの関数を同じ後順で呼ぶ。待機前のフレームは登録を持たない。
3. 1 と 2 が不動点に達した巡でだけ、一件の通信を確定する。入れ子の勝者が呼び出し元へ完了を伝えている途中では、select がまだ敗者を取り消していない。ここで通信を確定すると、敗者の受信がバッファの値を落とすか、敗者の送信が値を追加してしまう。子の ID は親より大きいので、新しい子は親と同じ走査で最初の待機まで進む。空で開いているキューで送信と受信が待っていれば、バッファを介さず受信値と送信確認を書き、両 PC を正にする。ほかはリングバッファを FIFO 順に使う。close 後も既存の値を先に読み、空なら None、送信には Err を返す。

取り消しが先なら PC が一致せず、受信は値を消費せず送信も値を追加しない。転送が先ならその途中に取り消しや別の選択は入らず、次の取り消し判定より先に再開先が走る。これが単一実行者での不可分な遷移である。並列ホストから直接 PC を変更することは想定しない。

## 提案との対応

| 提案 | この変換で実行可能 | 残る変更と接続点 |
| --- | --- | --- |
| #328 | timeout の内側の直接呼び出し、join、select。子孫の一括取り消し | さらに深い直接合成の型検査、Mutex.with の許可解放を後始末に登録、Clock.handle の環境を期限に関連付ける。 |
| #329 | Console と論理時刻上の sleep / timeout | JS・WasmGC の組み込みホスト効果の配線と Clock.handle の共有タイマー。通知は待機 ID を実行者へ渡し、同じ PC 判定で消費する。 |
| #330 | await の PC とローカル値の保存 | 効果付き Stream と明示カーソル .next() の構文・型検査。yield でフレームをカーソルに預け、次の要求または破棄で一度消費する。 |
| #445 | FIFO、直接転送、Task.select の敗者取り消し | 非ブロッキング操作は待機登録前に判定し、公平な select は探索開始点を保存する。Channel.select、Watch[T]、Broadcast[T] はこの変換の対象外。購読ごとの世代や読取位置を追加できる。 |

## 再現とサイズ

Node 26.13.0。examples/concurrency.shiki の WasmGC 出力と共通ホストを別々に計測した。単位はバイト。ビルドは .wasm のみを出力し、.wasmgc.js 欄は CLI に埋め込む wasmgc.js の実ファイルを示す。

| 対象 | raw | gzip -9 |
| --- | ---: | ---: |
| concurrency.wasm | 62384 | 19809 |
| .wasmgc.js 共通ホスト | 2359 | 1085 |

```sh
cargo build --locked -p shiki-cli
target/debug/shiki run examples/concurrency.shiki --pipeline core
target/debug/shiki run examples/concurrency.shiki --target wasm-gc
target/debug/shiki build examples/concurrency.shiki --target wasm-gc -o /tmp/concurrency.wasm
python3 - <<'PY'
from pathlib import Path
import gzip
for name in ["/tmp/concurrency.wasm", "crates/shiki-cli/src/backend/wasmgc.js"]:
    data = Path(name).read_bytes()
    print(name, len(data), len(gzip.compress(data, compresslevel=9, mtime=0)))
PY
cargo test -p shiki-interpreter --test wasmgc --test ir_effects --test guide
cargo test -p shiki-cli --test wasmgc --test selfhost_ir
cargo test -p shiki-cli --test selfhost_ir -- --ignored
```

CLI テストは両ターゲットで標準出力を期待値と比較する。満杯での送信取り消し、空での受信取り消し、2件の同時受信候補、直接転送直後の敗者取り消し、期限 5 に対する時刻 4 と 5 の送信、join 全体の期限切れ、兄弟のトラップを固定した順序で検査する。入れ子の勝者に対する敗者の受信・送信、Err とデッドロックによる SHK-R011、引数順の後始末、await の文、対応外（容量 0、再帰、ループ内の await、33 フレーム、長さが衝突するエラー文）の実行前拒否と auto での従来評価器への切り替えも検査する。決定的な場合は従来の評価器と出力を比較する。評価器のスレッドが競合する場合（入れ子の受信同士、先頭引数のトラップ時に兄弟が起動済みか）は、評価器が取りうる結果の一つに固定する。実時間の sleep や確率的な反復には依存しない。
