# ADR 0385 — 明示的な Unicode 正規化

- **状態** 採択
- **日付** 2026-12-24
- **対象** [#707](https://github.com/ks250206/shiki-lang/issues/707)。`std.text`、インタプリタ、`shiki-providers`、Native Core、JavaScript、WASI、Wasm-GC。

## 背景

見た目が同じ文字列でも、スカラー値の列は異なることがある。`が` は 1 文字（U+304C）とも、`か` と濁点（U+3099）の 2 文字とも書ける。
macOS から来たファイル名、フォームの入力、PDF から取り出した文字列では、この違いがそのまま検索漏れや重複の原因になる。
Shiki の `==`、`Map` のキー、`len()` はスカラー値をそのまま扱い、暗黙には正規化しない。
標準ライブラリには、正規化を明示して呼ぶ手段がなかった。

## 決定

### API

`std.text` に変換と検査を 4 つずつ加える。

```text
nfc, nfd, nfkc, nfkd             : (String) -> Result[String, String]
is_nfc, is_nfd, is_nfkc, is_nfkd : (String) -> Bool
```

- 正規化は常に明示する。`==`、`Map` のキー、`len()`、`std.text` の既存の関数の結果は変わらない。
- 検査は、対応する変換が入力をそのまま返すかどうかを答える。クイックチェックで判定できないときは確定するまで調べるので、「おそらく」は返さない。長さの上限はなく、失敗もしない。
- 大文字と小文字の畳み込み（case folding）と書記素クラスタは扱わない。
- NFKC と NFKD は情報を失う（`①` は `1`、`㈱` は `(株)`、`x²` は `x2`）。照合や検索のキーに使い、元の文字列は別に保存する。

### 上限

変換は、入力と結果のどちらかが UTF-8 で 1 MiB（1,048,576 バイト）を超えると
`Err("normalization input or output exceeds 1 MiB")` を返す。`String.replace` と同じ上限である。
互換分解は文字列を大きく伸ばす。U+FDFA は 3 バイトだが、NFKC と NFKD では 18 文字、33 バイトになる。
Rust の実装は結果を少しずつ作り、上限を超えた時点で止めるので、入力の 11 倍の領域を先に確保しない。
ちょうど 1 MiB の結果は成功する。どのターゲットでも、上限、`Err` の文面、境界は同じである。

### Rust の実装を 1 か所に置く

変換は `unicode-normalization` クレートに任せ、自前の表は持たない。
このクレートは、字句解析器が識別子を NFC で比べるために `shiki-syntax` がすでに依存している。
上限と検査を含む共通の実装は `crates/shiki-syntax/src/normalization.rs` に置き、
インタプリタ、ポータブルインタプリタ、プロバイダが同じ関数を呼ぶ。

`shiki-syntax` の `lib.rs` は Stage 0 の凍結ファイル（[ADR 0310](0310-stage2-primary-pipeline-and-frozen-stage0-seed.md)）なので、モジュールの宣言を足せない。
凍結していない公開モジュール `suggest` から `shiki_syntax::suggest::normalization` として公開する。
別のクレートから `unicode-normalization` に直接依存すると `Cargo.lock` が変わるため、これも避けた。
`Cargo.lock`、Stage 0 の凍結ファイル、`compiler/*.shiki` は変更していない。

### ホスト操作とプロバイダ

`std.text` は内部の操作 `Bytes.normalize(text, form)` と `Bytes.is_normalized(text, form)` を呼ぶ。
`form` は `"NFC"`、`"NFD"`、`"NFKC"`、`"NFKD"` のいずれかで、それ以外は `Err("unknown normalization form")` になる。

Provider ABI v1 には、新しいドメインを追加するだけで、既存の記号、番号、呼び出し規約は変えない。

| 項目 | 値 |
|---|---|
| ドメイン | `unicode`（Cargo feature も同名） |
| 記号 | `shiki_provider_v1_unicode`、`shiki_provider_v1_packet_unicode` |
| 操作 | `normalize`（結果は UTF-8 のバイト列）、`is_normalized`（結果は 1 バイトの真偽値） |
| 入力 | 形式の名前、UTF-8 の文字列 |

既存の `binary` ドメインに足さず独立させたのは、Native のリンクが使わないドメインを表ごと取り除けるようにするためである。
パケットの記号と振り分けも、ドメインごとの Cargo feature で分ける。`unicode` だけの構成でも、`unicode` を除いた従来の 9 ドメインの構成でもビルドでき、従来の記号がそろう条件は変わらない。

Stage 2 の型検査は `Bytes.normalize` を知らない。Stage 2 に渡す `std.text` では、
この 2 つの操作をプロバイダ呼び出しに置き換える（`crates/shiki-cli/src/providers/text.shiki`）。
`std.regex` や `std.bytes` と同じ仕組みで、Stage 2 のソースは変えずに済む。

### ターゲットごとの動作

| ターゲット | 実装 | 表の版 |
|---|---|---|
| インタプリタ、Playground、`shiki.wasm` | 共通の実装 | Unicode 18.0.0 |
| Native Core | `unicode` プロバイダ | Unicode 18.0.0 |
| `wasm`、`wasip2` | 同梱のプロバイダリアクター | Unicode 18.0.0 |
| `js`、`wasm-gc` | `String.prototype.normalize` | Node.js やブラウザーの Unicode 版 |
| `browser`、`component`、Python・Rust・C# ライブラリ | `SHK-B001` で拒否 | — |

`std.numpy` のテンソルを使うプログラムを、インタプリタは Stage 2 が検査した Core から VM で実行する（`auto` の `core` 経路）。
ここでは `std.text` もプロバイダ呼び出しの形になるので、VM は `unicode` ドメインのパケットを共通の実装に渡す。
ほかのドメインを呼ぶプログラムは実行の前に断り、`auto` は従来の評価器を使う。`--pipeline core` と `--target jit` は `SHK-B001` を返す。JIT は `unicode` も受け取らない。

拒否するのは、到達可能なコードが正規化を呼ぶ場合だけである（言語バインディングでは、`std.text` の外のコードが呼ぶ場合）。
`std.text` を import しても正規化を呼ばなければ、これまでどおりビルドできる。

### JavaScript、Wasm-GC と Unicode の版

[ADR 0453](0453-wasmgc-entropy-and-unicode-normalization.md) で Wasm-GC を追加した。
`shiki:unicode` が `std.wire` のパケットを受け取り、JavaScript と同じ `normalization.mjs` を呼ぶ。
どちらも Unicode 18.0.0 への固定は求めない。

JavaScript では表を同梱せず、実行環境の `String.prototype.normalize` を使う。
ホストのバックエンドは `Bytes.normalize` を直接変換する。Stage 2 が直接出力する JavaScript ではプロバイダ呼び出しになるので、
ランタイムの `dense.exchange` が `unicode` ドメインだけを受け取り、同じ関数に渡す。
上限は、Rust と同じく入力と結果の UTF-8 の長さで調べる。
項目が途中で切れたパケットや余りのあるパケットは、Rust のプロバイダと同じく状態 1 で拒否する。

エンジンの `normalize` は結果全体を一度に作る。1 MiB の U+FDFA からは UTF-8 で約 11.5 MB の文字列ができ、
検査の対象が大きければ、文字列の長さの上限を超えて `RangeError` になる。
このためランタイムは、文字列を約 8,192 コード単位ずつ処理する。

- 変換は、結果が 1 MiB を超えた時点で止めて `Err` を返す。
- 検査は、正規形でない部分が見つかった時点で `false` を返す。正規形の全体は作らないので、長さの上限も失敗もない。
- 切れ目は、前後を別々に正規化してつないだ結果が、まとめて正規化した結果と同じ位置にだけ置く。結合文字（`\p{M}`）と Hangul の字母を避けるだけでは足りない。U+16D67（キラト・ライ文字の母音記号）は分類が Lo だが、直前の文字と合成する。文字の一覧は版ごとに変わるので持たず、切れ目ごとにエンジンの `normalize` で確かめる。

表の版は実行環境で決まる。たとえば Node.js 26.13.0 は Unicode 17.0 で、ほかのターゲットの 18.0.0 より古い。
Unicode の[正規化の安定性](https://www.unicode.org/policies/stability_policy.html)により、
両方の版で割り当て済みの文字だけからなる文字列の結果は一致する。
差が出るのは、実行環境の版より後に追加された文字を含む文字列だけである。古い環境はその文字を未割り当てとして扱い、変えずに残す。
JavaScript で作ったキーをほかのターゲットのキーと比べるシステムでは、`process.versions.unicode` を確認する。

### Wasm の大きさ

正規化を呼ばないプログラムの大きさは、ほかのプロバイダを使うかどうかで変わる。

- **プロバイダを呼ばないプログラム**は、`std.text` を import していても、表もプロバイダも含まない。WASI の直接出力は、プロバイダを呼ぶときだけリアクターを結合する。
- **ほかのドメインのためにリアクターを結合するプログラム**（`std.bytes` の Base64、`std.regex` など）は例外で、正規化を使わなくても約 147 KB（2.5%）大きくなる。リアクターは全ドメインで 1 つのモジュールである。

macOS でのリリースビルドの測定値は次のとおり。

| 成果物 | 変更前 | 変更後 |
|---|---|---|
| `std.text` を使い、正規化しない `wasm` | 64,203 | 64,414 |
| 同じプログラムの `wasip2` | 69,522 | 69,733 |
| 同じプログラムの `wasm-gc` | 24,361 | 24,439 |
| `text.nfc` を 1 回呼ぶ `wasm` | — | 5,453,362 |
| プロバイダリアクター（`shiki_providers.wasm`） | 6,005,708 | 6,152,977 |
| 同梱のインタプリタ（`shiki.wasm`） | 21,994,592 | 22,020,928 |

単位はバイト。最初の 3 行の「変更前」は、以前の `std.text` を別名のモジュールとして写した同じプログラムの値である。
差の大半は診断に使うモジュール名などのデータで、関数の数は変わらない。

リアクターはドメインごとに分割して結合できないので、正規化だけを使うプログラムにも、約 5.4 MB のリアクター全体が入る。
`benchmarks/wasm/budgets.json` の対象にはリアクターを結合するプログラムがないので、予算は変わらない。
ドメインごとのリアクターの分割は、ビルドと CI の手順を変える必要があるため、この変更には含めない。

### 適合性の検証

Unicode の公式データ [NormalizationTest.txt](https://www.unicode.org/Public/18.0.0/ucd/NormalizationTest.txt) を、
行を失わない短い形式に変換してリポジトリに置く（`crates/shiki-syntax/tests/fixtures/NormalizationTest.compact.txt`、約 296 KB）。
テストはネットワークを使わない。変換と照合は `scripts/normalization_fixture.py` で再現できる。
データは [Unicode License v3](licenses/Unicode-3.0.txt) に従う。

- 共通の実装は、全 20,171 行の不変条件と、第 1 部に現れないすべてのスカラー値が 4 形式で変わらないことを調べる。
- 表と検証データの版が違えば、テストが失敗する。クレートを更新するときは検証データも作り直す。
- Native Core と JavaScript は、公式の行から作ったプログラムを実際に動かして照合する。JavaScript では、実行環境で未割り当ての文字を含む行を除く。
- JavaScript の分割処理は、全 20,171 行を 1〜2 コード単位の区切りで処理し、エンジンが全体を正規化した結果と比べる。

## 検討した代案

- **`String` のメソッドにする。** Stage 0 と Stage 2 の型検査の両方に組み込みを足す必要があり、凍結の境界を越える。明示して import する `std.text` で足りる。
- **表を Shiki で書く。** すべてのターゲットで同じ結果になるが、表を二重に保守することになり、Native では既存のクレートより遅い。
- **Wasm-GC では JavaScript の `normalize` を呼ぶ。** 当初は新しいホスト境界が必要なため保留した。ADR 0453 で採用した。
- **上限なしにする。** 信頼できない入力で、結果が入力の 11 倍に伸びる。

## 影響

- `std.text` の公開関数が 8 つ増える。既存のプログラムの意味は変わらない。
- `unicode-normalization` の版を上げると表の版も変わる。変更のたびに、この ADR と対応表の版を更新する。
