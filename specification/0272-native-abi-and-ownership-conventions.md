# ADR 0272 — Native ABI と参照の解放責任

> #475 での拡張と既定切替の判断は [ADR 0277](0277-native-composites-cleanup-and-switchover.md) に記録した。

採用。#455 Phase 2a の #471。実装とシンボル表の正本は
`crates/shiki-interpreter/src/native_abi/`。ADR 0258 の検証済み
`ir::Verified` → Native の配置・所有権計画 → Cranelift JIT / Object とする。
Core の命令、JS、VM、ADR 0250 の Rust 出力、CLI の選択条件は変えない。
#472 は同じ計画を読み、#474 の事前構築ライブラリと #488 のランタイム分離も
同じ表を使う。この段階ではシンボルの実装やリンクは行わない。

## 配置

ターゲットのエンディアンを使う。W は Bits32 で 4、Bits64 で 8 バイト。
整数・浮動小数・ポインタのサイズと境界は幅に等しい。各フィールドの直前で
その境界に、末尾で最大境界に切り上げる。64 bit 数の境界は W=4 でも 8。
Rust の Value、Arc、Vec の内部配置は公開しない。C の構造体は対象の C ABI に従う。

| 値 | 呼び出し時の順序と所有する部分 |
| --- | --- |
| Unit / Bool / Int | 省略 / u32 の 0,1 / 符号付き i64。固定幅整数・F32・F64 は Scalar で予約 |
| フィールドなし enum | 宣言順の u32。スカラーを含め RC 不要 |
| String / Array / その他の ADT / Environment | Header への強参照 1 本 |
| Closure | コードアドレス、環境への強参照（捕捉なしは null） |
| Dyn | データ語、静的 vtable。即値か箱か、保持・解放方法は vtable で決める |
| Slice / StrView | owner: Header*、先頭アドレス、要素数 / UTF-8 バイト数の 3 語（12 / 24 バイト） |

Header は strong, tag, depth, len, capacity, descriptor の順で
オフセットは 32 bit で 0/4/8/12/16/20、64 bit で 0/8/12/16/24/32。
サイズは 24 / 40。strong は実行単位内で 1 から始まり、スレッド間で共有しない。
tag は型ごとの variant 番号（それ以外は 0）。depth は構築時に
`VALUE_DEPTH_LIMIT` を検査する。静的 Descriptor が stride、境界、
要素一つの保持・解放関数を持つ。ヘッダの後をその境界まで切り上げる。
String は終端なしの UTF-8、配列は要素を stride 間隔で置き、初期化済みの
len 個だけを逆順に解放する。箱と環境は 1 要素。選んだ variant のフィールドや
捕捉を宣言順に並べ、Payload.drops の順で強参照だけを解放する。
循環を作らない。チャネル等の実行時グラフの扱いは ADR 0181 の範囲に残す。

ADR 0252 に従い、ビューの Own は元の配列または文字列の強参照を 1 本持つ。
部分ビューも同じ owner を保持し、返却・格納・解放には通常の規約を適用する。
静的 rodata の owner は null または不滅ヘッダで保持・解放は何もしない。
ビューが生きている間は xs = xs.push(v) の EnsureUnique が共有を検出し、
元の領域を上書き・再確保せずスナップショットを保つ。#479 でのみ、外へ逃げない
local ビューの借用中に根の所有者が移動せず EnsureUnique にも渡らないと証明できれば、
参照数を増やさず (ptr, len) に縮めてよい。

## 呼び出しと失敗

ターゲットの C 呼出規約で `u32 fn(RtContext*, [env], ...args, [out])`。
CallLayout は引数を宣言順に語へ展開する。Apple aarch64 を含む C 境界では
Bool、U8、U16 を U32 にゼロ拡張し、I8、I16 を I32 に符号拡張して渡す。
構造体・配列・out のメモリ配置では元の幅（Bool は u8）を使う。環境は貸出。非 Unit のときだけ
呼び出し元が整列済み未初期化領域を渡す。成功 0 のときだけ out を一度書き、
ヒープ結果の強参照 1 本を返す。失敗 1 のとき out は読まず、解放もしない。

- Immediate は値渡し。Borrow（local、読み取り専用ヘルパー）は呼び出し元が
  戻るまで保持する。受け手は成功・失敗とも元の参照を解放しない。
  借りたフィールドを返す、保存する、Own に渡すときは先に Retain する。
- 引数は左から評価し、すべて揃って呼び出す瞬間に Own を一括移譲する。
  以後は enter 失敗を含め受け手が解放または返却する。配列は領域確保に
  成功した後にだけ要素を移す。保持と移動の列の途中に失敗点を置かない。
- Move はその束縛の最終使用。再使用や重複引数では Retain して別の責任を作る。
  同じ値を Borrow と Own に同時に渡す場合は引数の順序によらず元の参照を
  呼び出し元に残し、Own 用の参照を追加する。
  分岐は選んだ辺の引数だけを並列代入する。支配ブロックから直接読む参照も
  生存解析で引数に加える。移動後も別名があり得るため更新直前に EnsureUnique
  を行う。strong が 1 ならそのまま、共有時は各子を保持した複製で所有スロットを
  置換し、旧参照を 1 本解放する。複製失敗時は元のスロットを保つ。
- 失敗直後は通常命令を飛ばし、その地点の failure 列へ移る。各ブロックで
  引数、生成順の一時値のうち移譲済みを除いたものを逆順に解放する。
  #475 で #468 のスコープ終了処理を組み込む際は、各スコープの参照を落とす前に
  その終了処理を一度だけ実行する。最初の trap を保持して外側へ 1 を返す。
  例外や Rust panic を C / Cranelift フレームに通さない。ホストは境界内で
  回復可能な失敗を status に変換する。

### 呼び出し先と借用

- Direct は対象の Signature.params に従い、ヒープ引数は local なら Borrow、
  それ以外は Own。Closure の関数型には local がないため明示的なヒープ引数は
  すべて Own。local を持つ関数を値にするときはアダプタで Own を受け、
  本体には Borrow で渡し、成功・失敗の両方で戻る前にその Own を解放する。
- Dyn はトレイトのメソッド宣言（先頭は receiver）に従う。実装が追加で local
  にした引数には同じアダプタを vtable の入口に置く。adapter_releases が
  両経路で解放する引数位置を返す。逆方向の変更は許さない。
- Closure の値と Dyn の receiver は呼び出し終了まで暗黙の兄弟 Borrow とする。
  Step.args の先頭はこの固定用で、明示引数とは別に扱う。c(c) の最終使用でも
  Own 分を Retain し、環境や動的ディスパッチ先が実行中に消えないようにする。
- Phase 2a の Field、Index、Capture は元を借り、成功時にヒープ型の射影結果を
  必ず Retain して独立した Own にする。View では元の owner を保持する。
  根を追跡する内部借用は #479 に残す。

## ランタイム境界

`SYMBOLS` の Ptr は W 幅。接頭辞は shiki_rt_。version 以外の先頭は
専用の可変 RtContext ポインタ。以下は残りの引数。retain, release, leave は
失敗しない void、version 以外の残りは上記の status を返す。

| 名前 | 契約 |
| --- | --- |
| version | 引数なし。実行前に VERSION (= ABI_VERSION) と照合し、不一致なら入らない。非互換変更時に更新 |
| retain / release | Header*。最後の release で子と本体を解放 |
| trap | Trap*。最初のコード、Span（ファイル番号と半開バイト範囲）、メッセージ、フレーム番号を保存し 1 を返す |
| enter / leave | u32 の新しい / 復元するフレーム表番号。enter は poll と CALL_DEPTH_LIMIT（SHK-R005）を検査し成功時だけ depth を増やす。成功した enter に一度だけ leave を対応させる |
| poll | 引数なし。実行中有効な AtomicU32 を読み、非ゼロならキャンセルを記録 |
| alloc | Descriptor*, capacity, Header**。サイズ計算を検査し、成功時だけ len=0 の領域を返す |
| ensure_unique | Header**。所有スロットへの COW 操作 |
| host | u32 の操作 ID、読み取り専用入力、出力先。Console 等を Callbacks.host に中継。操作ごとの引数は payload 配置、戻りは通常の out 規約 |

引数の Own を引き受けた直後の最初の失敗点が shiki_rt_enter である。
失敗時は entry_failure で Own を解放し leave しない。成功後は正常・異常を問わず
各出口で shiki_rt_leave を一度だけ呼ぶ。shiki_rt_* とホストヘルパーには
引数の Own を移譲しない。release や ensure_unique による参照操作は呼び出し側の責任で行う。

Callbacks.version も入場前に照合する。user と表、キャンセルフラグはホストが
実行終了まで保持する。trap のメッセージとフレーム表は診断を読み終わるまで
実行側が保持し、一時値の解放や leave で無効にしない。

## Forward Boundaries (#474 / #475 / #479 / #488)

- #474 / #488 では静的 Descriptor と Trap を対象のポインタ幅・境界で配置し、
  trap code は ABI 上 u32 とする。RtContext は固定インライン領域以外を不透明とする。
  公開・間接・ランタイム境界は C ABI に固定し、内部の直接呼び出しは両端で
  合意した別規約を使える。
- VALUE_DEPTH_LIMIT = 100_000 に対応し、子の解放は再帰せずキューで順次処理する。
  shiki_rt_trap は失敗時の解放列より前に動的メッセージを複製・所有する。
  rodata の不滅ヘッダは strong = usize::MAX（対象語幅）を予約し、更新せず、
  EnsureUnique では必ず複製する。
- #475 はループの後退辺でもキャンセルを poll する。#479 で呼び出し直後の
  早期解放を導入するときは成功側の Step.after を設け、失敗側の failure と分ける。

## 解放責任の検証

コード生成前の主検査は verify_plan。入口だけはシグネチャの Borrow を許し、
他の各ブロックは全ヒープ入力を Own と仮定する。各命令の使用・移譲、失敗時の
全所有スロットの過不足ない解放、各辺の Own と残りの解放を検査することで、
後退辺でも同じ入口条件が成り立つ。呼び出しはシグネチャだけを使い、再帰を展開しない。
明示した解放列を含めて計画サイズに対し期待線形時間で検査する。

`cargo test -p shiki-interpreter --test native_abi` で次を再現できる。

1. 分岐から合流へ配列を返す。一方は x を一度移し、他方は pair(x,x) に
   Retain と Move で 2 本を渡す。結果を捨てると両要素の解放で x は 0 になる。
2. f(a, checked_add, b) の加算失敗では呼び出し元が a だけを解放する。
   b は未評価。g(x, inner(x)) で inner が失敗すると Own なら inner が追加分、
   呼び出し元が元の 1 本を解放する。local なら後者だけ。成功時に local を
   返す場合は inner が Retain する。
3. verify_paths は直接呼び出し、配列構築、リテラル、検査付き加除算、
   分岐・ジャンプ・返却・失敗を扱う。値を計算せず、入場・確保・算術の
   成否と分岐を独立に列挙する。各ヒープ引数は別の外部オブジェクトで開始する。
   間接呼び出しと射影は verify_plan で扱い、具体的な再生では拒否する。深さ 32、経路あたり 256 ブロック、
   指定経路数を超える探索はエラー。任意の再帰の証明や実機の ABI 試験は含まない。
   COW の単体試験は `cargo test -p shiki-interpreter --lib native_abi` で実行する。
