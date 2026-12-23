# ADR 0374 — `std.optimize` の段階実行と効果のある目的関数

採用。Issue #683（親 #682）。L-BFGS-B を、評価を呼び出し側が行う形でも使えるようにする。既存の関数のシグネチャと結果は変えない。

## 背景

`bfgs`・`lbfgsb`・`lbfgsb_with_grad`（[ADR 0097](0097-linalg-sparse-direct-and-constrained-opt.md)）は純粋な関数だけを受け取る。目的関数の評価が外部プログラム、通信、測定になると、次の 4 点が問題になる。

- 効果のある関数や `async fn` を渡せない。
- 値と勾配を別の関数で受け取るため、両方を同時に計算する目的関数では同じ点を 2 回評価する。
- `max_iter` に達すると `Err` だけを返し、途中の解を失う。
- 途中で保存し、後で再開する方法がない。

## 決定

### API

| 名前 | 役割 |
| --- | --- |
| `lbfgsb_start(x0, lower, upper, opts) -> Result[LbfgsbState, String]` | 入力を検査して状態を作る。何も評価しない |
| `state.point() -> Array[F64]` | 次に評価する点 |
| `lbfgsb_advance(state, value, grad) -> Result[LbfgsbStep, String]` | その点の値と勾配を渡して進める |
| `LbfgsbStep` | `Evaluate(x, state)`、`Converged(outcome)`、`Stopped(outcome, reason)` |
| `state.stop(reason) -> Option[LbfgsbOutcome]` | 呼び出し側の都合で終え、最後の解を取り出す。最初の評価の前は `None` |
| `state.save() -> LbfgsbSnapshot`、`lbfgsb_restore(saved) -> Result[LbfgsbState, String]` | 保存と再開 |
| `lbfgsb_with_value_and_grad(f, x0, lower, upper, opts) -> Result[LbfgsbOutcome, String]` | 値と勾配を同時に返すコールバックを受け取る入口 |
| `LbfgsbOutcome` | `x`、`value`、`grad_norm`、`iterations`、`evaluations`、`stop_reason`。`converged()` は `stop_reason` が `None` のとき真 |

`lbfgsb_with_value_and_grad` のコールバックは `fn(Array[F64]) -> Result[(F64, Array[F64]), String] effects { | e }` で、関数全体の効果も `e` になる。中身は状態を進めるループだけである。`async fn` の目的関数には専用の入口を設けない。`async fn` の中で同じループを書き、評価を `await` すればよい。

状態は普通の値で、`lbfgsb_advance` は純粋な関数である。同じ状態を 2 回進めても同じ結果になるので、失敗した評価は元の状態からやり直せる。

原子座標やセルなど、分野固有の型は入れない。

### 経路と評価回数

各反復の計算（有効制約の判定、2 ループ再帰、射影付き Armijo 後退、Wolfe 条件による伸長と二分）は `lbfgsb_with_grad` と同じである。方向の計算は同じ関数を共有する。`f` が決定的で勾配が有限なら、反復ごとの点は `lbfgsb_with_grad` とビット単位で一致する。次の場合だけは異なる。

- 伸長と二分の途中で、十分に下がった点の勾配が非有限のとき、`lbfgsb_with_grad` はその点を捨てて続けるが、段階実行は `Stopped` で終える。続けると同じ点を再び求めることがある。
- 計算が `F64` の範囲を超えるとき。段階実行は非有限の点を求めず、刻みを縮める。1 次の変化量が無限大になる刻みも、有限の値では受け入れられないので求めない。準ニュートン方向が無限大になれば最急降下に切り替える。

評価回数について次を守る。

1. 1 回の `lbfgsb_advance` が使う評価は 1 回で、値と勾配を同じ点から取る。受け入れた点の勾配は次の反復へ引き継ぎ、再評価しない。
2. 結果が分かっている点は求めない。降下しない点と、同じ直線探索で既に退けた点がこれに当たる。範囲で切り詰めると、刻みを半分にしても同じ点になることがある。
3. 以前の反復で評価した点も、値が今の最良値より大きければ受け入れることはないので求めない。覚えておく点は、変数の数を n として 4,096 / n 個（最少 10、最多 512）までとする。
4. 値が最良値と**等しい**点は再び求めることがある。必要な減少量が丸めで 0 になると受け入れられるためで、省くと経路が変わる。主に、丸め誤差の水準まで `tol` を下げたときに起こる。

`evaluations` は `lbfgsb_advance` が受け付けた評価の数である。`lbfgsb_advance` が `Err` を返すと状態は変わらず、数も増えない。`lbfgsb_with_value_and_grad` では、コールバックが `Ok` を返した回数に等しい。勾配の長さが違う `Ok` も数え、`Err` は数えない。

### 終わり方

| 状況 | 結果 |
| --- | --- |
| 射影勾配の最大値が `tol` 以下 | `Converged` |
| 直線探索が進まず、射影勾配が `10 * tol` 以下 | `Converged`（`lbfgsb` と同じ判定。`grad_norm` で区別できる） |
| 直線探索が進まない | `Stopped`、`line search found no lower value` |
| `max_iter` に達した | `Stopped`、`max_iter reached` |
| 十分に下がった点の勾配が非有限（伸長と二分の途中も含む） | `Stopped`、`non-finite gradient` |
| 値が非有限 | 終わらない。その点を退けて刻みを縮める。勾配は読まないので `[]` でよい |
| 最初の点の値か勾配が非有限、勾配の長さが違う | `lbfgsb_advance` が `Err`。渡した状態はそのまま使える |
| コールバックが `Err`、または勾配の長さが違う（`lbfgsb_with_value_and_grad`） | 最初の評価なら `Err`。それ以降は `Ok` で、`stop_reason` がその理由 |

値は受け入れるたびに下がるか等しいので、最後に受け入れた点は、受け入れた点の中で最も値が低い。退けた点の値がそれより低いことはある。値は下がったが、必要な減少量に届かなかった場合である。`Stopped` と `stop` は、伸長の途中でもその点を返す。

`lbfgsb` は未収束を `Err` にするが、`lbfgsb_with_value_and_grad` は `Ok` にする。評価に費用がかかる用途では、途中の解のほうが重要なためである。呼び出し側は `converged()` を確かめる。

コールバックの `Err` で刻みを縮める案は採らない。通信の失敗を関数の定義域の外と取り違え、失敗する呼び出しを何十回も繰り返すおそれがある。定義域の外は非有限の値で表す。

### 保存

`LbfgsbSnapshot` は `counts: Array[Int]` と `numbers: Array[F64]` だけを持つ。数値はすべて有限で、無限大の範囲は `counts` の印で表す。`Int` と `F64` を正確に保つ形式ならどれでも使え、`Json.encode(state.save())` はそのまま動く。`LbfgsbState` のフィールドは公開しない。

実行が届く状態は必ず復元できる。そのため `lbfgsb_start` は有限の `tol` だけを受け付け、点、方向、`grad_norm` は `F64` の範囲を超えないようにする。`lbfgsb` と `lbfgsb_with_grad` は、これまでどおり無限大の `tol` も受け付ける。

`counts` の先頭 2 個は形式と版の番号である。`lbfgsb_restore` は次を検査し、合わなければ `Err` にする。

- 番号、長さ、すべての数値が有限であること、範囲制約。
- 最初の評価の前の状態は、`lbfgsb_start` が作る状態と一致すること。
- それ以降は、反復、評価、履歴、評価済みの点の数が互いに矛盾しないこと。評価回数は 1 + 136 × 反復回数を超えないので、復元後に数えても `Int` があふれない。136 は 1 反復の評価の最大数（54 × 2 + 16 + 12）である。
- 刻みと挟み込みの区間が、直線探索の段階と試した回数に合うこと。
- 評価を待つ点が、保存した開始点、方向、刻みから計算し直した点と一致すること。範囲内にあることもこれで決まる。

ただし、履歴や勾配を有限の別の値に書き換えた場合のように、あり得る状態への改変は検出しない。

F64 をビット列の整数で保存する案は採らない。Native Core が `U64` と `Int` の変換に対応しておらず、利用者が中身を読むこともできない。

### 変数の上限

| 関数 | 上限 | 根拠 |
| --- | ---: | --- |
| `lbfgsb`、`lbfgsb_with_grad`、段階実行 | 65,536（以前は 4,096） | 下記 |
| `minimize_constrained`、`minimize_constrained_with_grad` | 4,096 | 1 回の評価で最大 512 個の制約の勾配を計算する。変えない |
| `bfgs` | 128 | n × n の逆ヘッセ行列を持ち、1 反復が O(n²)。大きな問題には L-BFGS-B を使う |

L-BFGS-B はベクトルしか持たず、記憶量も 1 反復の計算量も `n * history` に比例する。以前の 4,096 に計算上の根拠はなかった。新しい上限は保存した状態の大きさから決めた。状態が持つベクトルは、固定の 8 本、履歴 2 × 64 本、評価済みの点 119 本の合計 255 本を超えない。65,536 変数なら 16,711,680 個で、配列の上限 16,777,216 に収まる。この変更で、以前 `Err` だった大きさの入力が動く。4,096 以下の結果は変わらない。

`Json.decode` は値を 1,048,576 個までしか読まない。既定の履歴 10 本では約 2 万変数までに当たる。それより大きな状態は、`numbers` を分けるか、別の形式で保存する。

## Native Core との一致

`crates/shiki-cli/tests/selfhost_optimize.rs` が、同じプログラムをインタプリタと `--pipeline core`（以前の経路へ移らない）で実行し、記録した出力と比べる。

- `existing`：`bfgs`、`lbfgsb`、`lbfgsb_with_grad`、`minimize_constrained` の結果のビット列。期待値は変更前のソース（`a176732f`）で記録した。
- `stepper`：5 種の関数、480 通りの条件で `lbfgsb_with_grad` とビット単位で比べる。評価のたびに保存と再開を挟んだ実行とも比べ、評価回数と重複を数える。誤った入力も確かめる。各段階の保存データは 1 か所ずつ書き換え、拒否されるか、進めた後も復元できることを確かめる。`F64` の上限に近い入力も同じように確かめる。
- `effects`：`Console` を使う目的関数、`async fn` の目的関数、JSON を経由した再開、`max_iter`、評価の失敗、非有限の勾配、長さの違う勾配による途中終了と、その評価回数。

コンパイラとランタイムは変更しない。`default_minimize_options()` は、この変更の前から `--pipeline core` では `SHK-B001` になる。`MinimizeOptions { tol: 1e-8, max_iter: 500 }` と書けば動く。

## 対象外

- `bfgs` と `minimize_constrained` の段階実行。
- 評価回数の上限のオプション。`LbfgsbOptions` にフィールドを足すと `try_from` の引数が変わる。呼び出し側が数えて `stop` を呼べばよい。
- 複数の点の並列評価。直線探索は 1 点ずつ進む。
