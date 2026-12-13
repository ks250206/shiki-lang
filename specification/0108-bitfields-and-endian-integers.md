# 0108 — ビットフィールドとエンディアン付き整数

採用。Issue #160。ネットワークヘッダー、ファイル形式、デバイスのレジスタのように、ビット単位とバイト単位の配置が決まっているデータを、手書きのシフトとマスクなしで扱う。

- `@bitfield(背後の型, lsb0 | msb0)` の構造体と、フィールドの `@bits(幅)`・`@bits(幅, at = 位置)`
- `@packet` の構造体（固定長のバイト列との相互変換）
- エンディアン付き整数の型名 `U16Be`、`U16Le`、`U32Be`、`U32Le`、`U64Be`、`U64Le`、`I16Be`、`I16Le`、`I32Be`、`I32Le`、`I64Be`、`I64Le`
- `shiki prove` でのフィールドの範囲と、ビットの詰め込み・取り出しの正確な検証

## 方針

- 配置はコンパイル時に検査する。収まらない幅、型の幅を超える幅、重なり、背後の型を超える位置はエラーにする。
- 値の書き込みは範囲を検査し、黙って切り捨てない。構築、書き込み、復号は `invariant` 付きの構造体（[0019](0019-checked-records.md)）と同じく `Result[T, String]` を返す。
- 宣言は構文解析の段階で通常の Shiki のコード（不変条件付きの構造体、`impl`、関数）に展開する。型検査、インタプリタ、ネイティブ、WASM、JavaScript は展開後のコードをそのまま扱うので、4 つのターゲットの結果は同じになる。実行時の値の表現は通常の構造体と変わらない。

## 1. ビットフィールド

```shiki
@bitfield(U16Be, msb0)
pub struct TcpControl {
  @bits(4) pub data_offset: U8,
  @bits(3) reserved: U8,
  pub ns: Bool,
  // ... cwr, ece, urg, ack, psh, rst, syn
  pub fin: Bool,
}
```

### 宣言

- 背後の型は `U8`、`U16`、`U32`、`U64`、またはエンディアン付きの `U16Be`、`U16Le`、`U32Be`、`U32Le`、`U64Be`、`U64Le`。エンディアン付きの型を選ぶと、バイト列との変換（`to_bytes` など）も生成する。符号付きの型と `U128` は背後の型にできない。
- ビット順は必須で、`lsb0` はビット 0 が最下位、`msb0` はビット 0 が最上位（RFC の図の数え方）。
- フィールドの型は `Bool`、`U8`、`U16`、`U32`、`U64`。`Bool` の幅は 1、整数の幅は省略すると型の幅で、`@bits(幅)` で 1 から型の幅まで指定できる。
- フィールドは宣言順に、前のフィールドの直後から置く。`@bits(幅, at = 位置)` は位置を明示し、以後のフィールドはその後ろに続く。どのフィールドにも属さないビット（未使用ビット）は 0 でなければならない。
- 構造体は型引数を持たず、affine でなく、自分で `invariant` を宣言しない。名前は大文字で始める。少なくとも 1 つのフィールドが要る。

### コンパイル時の検査（`SHK-T001`）

| 誤り | 診断 |
| --- | --- |
| 型の幅を超える、または 0 の幅 | `field 'x' of type U8 holds 1 to 8 bits, not 9` |
| 背後の型からはみ出す | `field 'x' needs bits 12..19 but U16 has 16 bits` |
| 重なり | `field 'b' overlaps field 'a' (lsb0 order)` |
| 背後・フィールドの型 | `a bitfield is backed by U8, ...`、`a bitfield field is Bool, U8, U16, U32 or U64; found I8` |

`@bits` は `@bitfield` の構造体のフィールドにだけ書ける。`@bitfield` と `@packet` は構造体にだけ付けられる。どちらも構文エラーとして報告し、構文解析は次の宣言から再開する（LSP と `shiki fmt` は他の宣言を扱える）。

### 生成する API

`T` をビットフィールド、`B` を背後の型（エンディアン付きなら対応する `U16` など）とする。可視性は構造体に従い、`with_f` は構造体とフィールド `f` の両方が `pub` のときだけ `pub` になる（非公開のフィールドは他のモジュールから書き換えられず、呼び出しは `SHK-N004`）。

| API | 型 | 意味 |
| --- | --- | --- |
| `T.try_from(f1, f2, ...)` | `Result[T, String]` | 宣言順の値から構築。フィールドが幅に収まらなければ `Err("T: a field does not fit in its bits (f1: 4 bits, ...)")` |
| `x.f` | フィールドの型 | 読み出し。常に幅に収まる |
| `x.with_f(v)` | `Result[T, String]` | 1 つのフィールドを替えた値。収まらなければ `Err("T.f: value does not fit in 4 bits")` |
| `x.to_bits()` | `B` | フィールドを詰めた値。未使用ビットは 0 |
| `T.from_bits(b)` | `Result[T, String]` | 取り出し。未使用ビットが 1 なら `Err("T: unused bits must be zero (mask 0xe000)")` |
| `x.to_bytes()` | `Array[Int]` | エンディアン付きの背後の型のときだけ。`to_bits()` を指定のバイト順で並べる |
| `T.from_bytes(bytes)` | `Result[T, String]` | 同上。長さがちょうどでなければ `Err("T: expected 2 bytes, got 3")`、0..255 の外の要素は `Err("T: byte outside 0..255")`、その後 `from_bits` |
| `T.byte_len()` | `Int` | 同上。背後の型のバイト数 |

- 構造体リテラル `T { ... }` は不変条件を飛ばすので、他の `invariant` 付きの構造体と同じく `SHK-T012` にする。値は `try_from`、`from_bits`、`from_bytes`、`with_f` だけが作る。
- フィールドの不変条件は「幅が型の幅より狭い整数フィールド `f` について `f <= 2^幅 - 1`」で、`shiki prove` もこれを仮定に使う。
- `x == y`、`println` などは通常の構造体と同じ。

## 2. パケット

```shiki
@packet
pub struct Ipv4Header {
  pub version_ihl: VersionIhl,   // @bitfield(U8, msb0)
  pub tos: U8,
  pub total_length: U16Be,
  pub fragment: Fragment,        // @bitfield(U16Be, msb0)
  pub source: U32Be,
  // ...
}
```

- フィールドの型は `U8`、`I8`、`Bool`（バイト 0 または 1）、エンディアン付き整数、または同じモジュールで先に宣言した `@bitfield`（エンディアン付きの背後の型を持つもの）・`@packet` の構造体。宣言順にすき間なく並べる。
- `U128` と `I128` は `a packet field cannot be a 128-bit integer; use U8, I8 or a 16-, 32- or 64-bit endian integer such as U64Be (field 'x')`、他のモジュールの通常の構造体は書いたとおりの名前で `found net.Inner` と報告する。`U16` や `Int` のようにバイト順の決まらない型は `a packet field needs a byte order: use U16Be or U16Le (field 'x')`、バイト順のないビットフィールドは `bitfield A has no byte order; back it with an endian type such as U16Be`（どちらも `SHK-T001`）。
- 生成する API は `x.to_bytes() -> Array[Int]`、`T.from_bytes(bytes) -> Result[T, String]`、`T.byte_len() -> Int`。`from_bytes` は長さ、各バイトの範囲、`Bool` のバイト（`T.f: expected byte 0 or 1`）、入れ子のビットフィールドの未使用ビット・幅を順に検査し、最初の誤りを `Err` で返す。
- パケットの構造体は不変条件を持たないので、構造体リテラルと更新構文（`Ipv4Header { ttl: 63, ..h }`）を使える。エンディアン付きのフィールドの値は対応する整数型の値なので、範囲外の値は通常の型検査（`SHK-T001`）で拒否される。

## 3. エンディアン付き整数

- `U16Be` などは組み込みの透過的な型の別名である。`U16Be`・`U16Le` は `U16`、`U32Be`・`U32Le` は `U32`、`U64Be`・`U64Le` は `U64`、`I16Be`・`I16Le` は `I16`、`I32Be`・`I32Le` は `I32`、`I64Be`・`I64Le` は `I64`（= `Int`）と同じ型で、演算、比較、メソッドはそのまま使える。
- バイト順はビットフィールドとパケットの配置にだけ意味を持つ。値にバイト順の印は付かず、`let n: U16Be = 80` は `U16` の 80 である。バイト順の異なる値を取り違える誤りは、配置の宣言の側で防ぐ。
- 別名は、モジュールが同じ名前の型（構造体、列挙型、型の別名、トレイト）を宣言していないときだけ解決する。予約語にも prelude の型名にも加えない。
- 配置の宣言では組み込みの型が要る。フィールドや背後の型に書いた名前（`U16Be` ならその基になる `U16`、`I64Be`・`I64Le` なら `Int`）をモジュールが自分で宣言していれば、その名前の位置で `this module declares its own type 'U16'; a layout field needs the built-in one`（`SHK-T001`）。生成したコードが使う `Int`、`Bool`、`String`、`Array`、`Result` などを宣言していれば、構造体の名前の位置で `this module declares its own type 'Result'; the code generated for H needs the built-in one`（`SHK-T001`）。

### `std.binary` との関係

`std.binary` の `read_u16_be` などの Int ベースの関数と `Reader`・`Writer` は変えない。バイト列はどちらも `Array[Int]`（各要素 0..255）で、各エンディアン付きの型の `to_bytes` の並びは対応する `write_uN_be`・`write_uN_le` とバイト単位で一致する（`tests/conformance/bitfields.shiki` で検査）。ストリームとの連携は次のように書く。

```shiki
let (raw, rest) = r.read_bytes(Ipv4Header.byte_len())?
let header = Ipv4Header.from_bytes(raw)?
let w = w.write_bytes(header.to_bytes())?
```

新しい標準関数は追加しない。

## 4. 静的呼び出しの書き方

Shiki に関連関数はないので、`T.from_bits(...)`、`T.from_bytes(...)`、`T.byte_len()` は構文解析で生成した関数 `T@from_bits` などへの呼び出しに書き換える。書き換えるのは、`T` が同じファイルの `@bitfield`・`@packet` の構造体でローカル変数でない場合と、`net.Header.from_bytes(...)` のように取り込んだモジュールで修飾した名前の直後が呼び出しの場合である。`T.try_from` は既存の `invariant` の仕組みのまま。生成した関数名は `@` を含むので利用者の名前と衝突せず、JavaScript の公開名にも出ない。

## 5. 検証（`shiki prove`）

- 読み出しの範囲：ビットフィールド型の入力には、既存の `invariant` の仮定（[0092](0092-prove-rich-types.md)）として各フィールドの上限が付く。`c.data_offset <= 15u8` は証明できる。
- `to_bits()`、`with_f(v)`、`T.from_bits(b)` は、生成した本体を展開せず、配置の情報から直接ビットベクトルの式にする。`to_bits` はフィールドをゼロ拡張してシフトした値の論理和、`from_bits` は未使用ビットの検査と `extract`、`with_f` は範囲の検査と 1 フィールドの差し替えである。`from_bits(to_bits(c)) == Ok(c)`、すべての `bits` について `from_bits(bits)` が `Ok` なら `to_bits` が `bits` に戻ること、`with_f` が `Ok` になる条件はどれも `proven` になる（`examples/prove-bitfields.shiki`）。
- バイト列との変換（`to_bytes`、`from_bytes`）は配列の要素ごとの式になるので、これまでどおり本体を解析し、扱えない場合は `unknown` にする。
- 生成した関数自体は報告に出さない。エラーメッセージの型名は、リンクで修飾した名前（`@::Flags`、`net::Flags`）ではなく、実行時と同じ `Flags` にする。

## 6. 生成したコードの位置

型検査とバックエンドは式の型を位置（span）で引くので、生成した各ノードには型ごとに異なる位置が要る。生成したノードには、ソースの外にある空の合成位置（`Span::SYNTHETIC` = 2^31 以上のオフセット。32 ビットの `usize` でも表せ、生成した Rust に埋め込める）をファイルごとの通し番号で割り当てる。ソースの長さや文字の境界に依らないので、1 行に詰めた短いモジュールでも、マルチバイト文字の隣でも、位置が重なったり文字の途中を指したりしない。

- `Program::synthetic` は配置ごとの合成位置の範囲と構造体の名前の位置を持ち、`Program::origin` は合成位置を構造体の名前に写す。型検査の診断、LSP の定義へ移動と参照はこれを使う。
- ソースを位置で切り出すツールは合成位置を除く。`shiki lint` と `shiki doc` は生成した関数を列挙せず、LSP のホバーは型だけを示し、シグネチャヘルプは `fn Header.from_bytes(bytes: Array[Int]) -> ...` のように呼び出しの形で示す。JavaScript のソースマップ、カバレッジ、デバッガーは生成したコードに行を割り当てない。行と列の計算は範囲外の位置をファイルの末尾に丸める。

## 互換性

`shiki compat --against specification/edition-2026.json` は互換のまま。

- `@bitfield`、`@packet`、`@bits` は、これまで未知の属性として構文エラーだった字面だけを使う。予約語、演算子、prelude の名前は増やさない。
- エンディアン付きの型名は、同名の型を宣言していないときだけ組み込みの別名になる。以前は未定義の型（`SHK-N001`）だった名前だけが意味を持つ。
- 新しい診断コードはない。既存のコードを同じ意味で使う（配置の誤りは `SHK-T001`、リテラルは `SHK-T012`）。
- 実行時の値の表現、ABI、標準ライブラリの API は変えない。

## 検証

- `tests/conformance/bitfields.shiki`：`lsb0`・`msb0`、未使用ビットと `at`、64 ビットの背後の型、入れ子のパケット（43 バイト）、`std.binary` との一致。インタプリタ、ネイティブ、WASM、JavaScript の出力が一致する（`crates/shiki-cli/tests/javascript.rs`、`backends.rs`）。
- `examples/bitfields.shiki`（IPv4 ヘッダー）と `examples/prove-bitfields.shiki` も 4 つのターゲットで同じ出力になる。
- `crates/shiki-interpreter/tests/layouts.rs`：配置の検査、診断、読み書き、往復、モジュールをまたぐ利用。
- `tests/compile-fail/bitfield_overlap.shiki`、`packet_byte_order.shiki`、`bitfield_literal.shiki`。
- `crates/shiki-cli/tests/proof.rs`（Z3）と `prove/vc/layout.rs` の単体テスト。
- `crates/shiki-cli/tests/lsp.rs`：マルチバイト文字の隣の配置で、生成した関数・メソッドの定義へ移動が構造体の名前を指し、ホバー、シグネチャヘルプ、参照、診断が生成したコードの位置を出さない。
- `examples/layouts/`：ソースより長いコードを生成する 1 行のモジュールとマルチバイト文字のコメント。4 つのターゲットの出力が一致する。
- `crates/shiki-cli/tests/layouts.rs`：JavaScript のソースマップがソースの中だけを指し、`shiki lint` と `shiki doc` が生成した関数を列挙しない。

## 制限

- 符号付き整数と列挙型のフィールドはビットフィールドに置けない。列挙型の値は整数のフィールドと `match` で変換する。
- パケットは固定長だけで、可変長の部分（オプション、ペイロード）や固定長のバイト配列のフィールドはない。`from_bytes` で固定部を読み、残りは `std.binary` で扱う。
- `net.Header.from_bytes` の書き換えは名前だけで判断するので、他のモジュールの通常の構造体で同じ形の呼び出しを書くと、未定義の関数 `T@from_bytes` の `SHK-N001` になる。
- 128 ビットの背後の型、ビット単位で詰めたパケット（バイト境界にない並び）は扱わない。
