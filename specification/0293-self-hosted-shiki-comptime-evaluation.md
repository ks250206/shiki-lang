# ADR 0293 — Shiki でコンパイル時評価を行う

- **状態** 承認
- **日付** 2026-12-19
- **対象** [#494](https://github.com/ks250206/shiki-lang/issues/494)、Epic #455 Phase 5.1。入力は ADR 0278 の `parser.parse_syntax` が返す `ast.Program` とする。

## 境界

Rust の `shiki_syntax::parse_file(source, 0)` は、構文解析と同じ走査の中でマクロを展開し、
`const` を評価し、`comptime` ブロックを畳み込む。そのあと `parse` が
`expand_generic_traits` を適用する。`compiler/comptime.shiki` の `comptime.evaluate` は
`parse_syntax` の結果に `parse_file` と同じ処理を加える。比較時点はジェネリックトレイトの実体化より前とする。

この段階はホストのコードを実行しない。閉じた評価器が SHK-C001 で拒否した関数内の
`comptime` ブロックはブロックのまま残し、`Evaluated.deferred` に開始位置順で記録する。
Rust の `Program.deferred_comptime` と同じ集合である。ここまでが第 1 段階である。
`comptime.evaluate_all` はさらに `evaluate_deferred` を呼び、#450 の延期した式を処理する。
CLI の `comptime` は両段階を実行する。
初期化式とマクロ本体には延期がないため、同じ入力が Rust と同じ SHK-C001 で失敗する。

## 処理の順序

1. **構文解析順の処理**: マクロ呼び出し、マクロ本体内の `comptime`、マクロ定義を
   Rust の構文解析器が終端に達する順序で処理する。終端の位置で並べ、同じ位置では内側を先にする。
   定義はシグネチャと本体を閉じた木に検証してテンプレートにする。
   呼び出しはテンプレートを衛生的な `$m0_呼び出し開始_スロット` 束縛のブロックに置き換える。
   展開量は 65536 ノードを上限とする。マクロ内の `comptime` は定数を参照せずに評価する。
   木の根は波括弧の範囲とし、結果はキーワードを含む範囲に置く。
2. **定数の使用箇所**: `Parser::const_use` と同じ規則で使用箇所を求める。
   ローカルに隠されていないモジュール定数、`X%0` に改名したローカル定数、大文字のパターンが対象である。
   生成コードの `%` で始まる束縛は定数ではない。
3. **定数の評価**: 重複と型を先に検査し、宣言順に評価する。
   循環は SHK-C004、64 段を超える依存は SHK-C002 とする。
   要素数 65536、文字列 1 MiB、総テキスト 16 MiB の予算、検査付き算術、固定幅整数と `Nat` への変換を Rust と同じ順序で適用する。
   最後に関数、列挙子、Prelude のコンストラクタとの衝突を検査する。
4. **置換**: 関数、impl メソッド、トレイト既定実装の順に、各関数の requires、ensures、decreases、
   本体を走査する。`comptime` を畳み込み、定数の使用を値に置き換える。配列定数の要素には
   合成領域の幅 0 の位置を順に割り当てる。その区間と使用位置を `synthetic` に追加する。
   使用ごとのコピー予算（524288 要素、64 MiB）も Rust と同じ順序で数える。
5. **正規化**: 残った `comptime` を通常のブロックにし、`macros` を空にする。
   `Const.value` は値の式を指す。到達可能なノードを後順に並べ直し、
   子が親より前にある不変条件を戻す。`Arm` と `Pattern.Slice` の添字も付け替える。

閉じた評価器は `comptime.rs` に合わせた。ノード数 4096、深さ 64、配列 1024 要素、値 65536 バイト、16384 ステップ、
作業量 4 MiB を上限とし、どちらの分岐も型検査してから実行する。
`x <<= 1` を `<` に変える複合代入の扱いも Rust と同じにしている。

## 第 2 段階（#450）

各ブロックを空の局所環境、エフェクトなし、非 async、外側のループなしで検査する。
定数は第 1 段階で置換済みである。`if` の両枝、`match` のガードと各腕、短絡演算の右辺も検査する。
直接の `for`、クロージャ、`return`、`?`、`await` は拒否する。呼び出し先の検査は再帰を含めて関数ごとに一度行う。
実行時には選択した枝だけをたどる。関数の引数は新しい環境に束縛し、呼び出し元とステップ残量を共有する。

ブロックごとに 200,000 ステップ、呼び出し深さ 64、配列 4,096 要素、文字列 65,536 UTF-8 バイト、
値の合計 262,144 バイトを上限とする。上限超過はブロック位置の SHK-C002、演算や assert の失敗は
原因の式の SHK-C003 とする。非有限の浮動小数点結果は Rust の `materialize_comptime_value` に合わせ
ブロック位置の SHK-C003 とする。スカラー、配列、タプル、検証済み構造体、列挙子に合成位置を付け、
元の位置との対応を記録する。置換後に再度 arena を詰め直し、子の添字を親より小さくする。

これは単一ファイル内の評価に必要な検査である。#495 の汎用型検査、ジェネリックの実体化、
トレイト解決、標準ライブラリ全体の実行は範囲外である。未対応の式は診断し、ホスト関数は実行しない。

## 交換形式

`comptime.describe` は `ast.describe_program` の行に次の行を加える。
`init 名前` に続く値の式、`expansion 呼出開始 呼出終了 名前開始 名前終了 定義名`、
配列定数の使用位置 `array 開始 終了`、第 1 段階だけで残るブロック `deferred 開始 終了` である。
失敗時は最初の診断を `! コード 開始 終了 メッセージ` の 1 行で出す。
Rust 側の値の位置は `parse_syntax` が保持する初期化式から取る。配列の要素は各要素の位置を使う。
ADR 0278 の形式との違いは 1 つだけである。`()` パターンは Rust の `Lit(Unit)` に合わせて `Pat Lit unit` と出す。

## 検証範囲と既知の差

`selfhost_comptime` はケースごとに、変換前の Program と変換後の Program
または診断をバイト単位で比較する。対象は次のとおりである。

- `examples/`、`tests/conformance/`、`compiler/`、`crates/shiki-syntax/std/` の全 407 ファイル
- 値、マクロ、使用、スコープ: 24 件
- 評価上限: 17 件。ステップ、深さ、ノード数、配列長、値と作業量、展開量、依存の深さ、要素数、文字列長、使用ごとのコピーを含む
- エフェクトと純粋性: 37 件
- 実行時に相当する失敗: 52 件。オーバーフロー、0 除算、範囲外、型の不一致、循環、変換、衝突、パターンを含む

標準モジュールのうち 9 ファイルでは、`parse_syntax` の段階で ADR 0278 の Program が既に一致しない。
該当するのは collections、constants、exact、optimize、process、stats、text、time、uuid である。
原因は単位変換 `q.to(One)`、単位の割り算型、括弧の範囲、`await Process.spawn`、
`eq[j](pt)`、ジェネリック構造体の invariant、`Uuid.parse` などの名前付けである。
いずれもこの段階とは関係しない。これらのファイルでは定数値、展開、配列の使用、
延期、診断の行だけを比較し、該当ファイルの一覧も一致することを検査する。
構文解析器の差が解消されると一覧との不一致で失敗するため、一覧から外す。
同じ理由で `compiler/comptime.shiki` の列挙子には、取り込んだ列挙型と重ならない名前を付けた。

第 2 段階の `checked_values_and_errors` と `checked_limits` は Rust の `parse` と
`shiki_interpreter::check` を実行し、`Checked::rewrite` の値、合成位置または診断全文を比較する。
Shiki 側では全ノードの子の添字を直接検査する。

## 第 1 段階の計測

2026-12-19 に開発機の debug ビルドで計測した。`selfhost_comptime` 全体は約 121 秒かかる。
このうちコーパスが約 120 秒で、8 スレッドで Shiki インタプリタを実行する。標準モジュールだけなら約 33 秒である。
`shiki test compiler/comptime.shiki` は 13 件のテストを数秒で終える。

## 再現

```sh
cargo build -p shiki-cli --bin shiki
./target/debug/shiki fmt --check compiler
./target/debug/shiki check compiler/main.shiki
./target/debug/shiki test compiler
printf 'const A: Int = 6\nmacro sq(x: Int) -> Int { x * x }\nfn f() -> Int { comptime { A + 1 } + sq!(A) }' \
  | ./target/debug/shiki run compiler/main.shiki --stdin -- comptime
cargo test -p shiki-cli --test selfhost_comptime
SHIKI_SELFHOST_FILTER=std/ cargo test -p shiki-cli --test selfhost_comptime -- repository_corpus
```
