---
title: ビットフィールドとパケット
description: レジスタやヘッダーのビット配置を宣言し、範囲を検査しながら読み書きします。エンディアン付き整数で固定長のバイト列と相互に変換します。
---

## ビットの配置を宣言する

デバイスのレジスタやプロトコルのヘッダーでは、1 つの整数に複数の値を詰めます。`@bitfield` を付けた構造体は、その配置をシフトとマスクを書かずに表します。

```shiki
@bitfield(U8, lsb0)
struct Status {
  ready: Bool,
  @bits(3) mode: U8,
  @bits(2, at = 6) channel: U8,
}

fn main() effects { Console } {
  let s = Status.try_from(true, 5, 2).unwrap()
  println(s.mode)
  println(s.to_bits())
  println(s.with_mode(3).unwrap().to_bits())
  println(s.with_mode(8))
  println(Status.try_from(true, 0, 4))
  println(Status.from_bits(139))
  println(Status.from_bits(16))
}
```

```text title="実行結果"
5
139
135
Err("Status.mode: value does not fit in 3 bits")
Err("Status: a field does not fit in its bits (mode: 3 bits, channel: 2 bits)")
Ok(Status { channel: 2, mode: 5, ready: true })
Err("Status: unused bits must be zero (mask 0x30)")
```

`@bitfield(U8, lsb0)` は、背後の型が `U8` で、ビット 0 が最下位であることを表します。フィールドは宣言順に、前のフィールドの直後から並びます。

- `Bool` は 1 ビットです。`U8`、`U16`、`U32`、`U64` は `@bits(幅)` で幅を指定でき、省略すると型の幅になります。
- `@bits(幅, at = 位置)` は置く位置を指定します。上の例では、どのフィールドにも属さないビット 4 と 5 が残ります。この未使用ビットは常に 0 です。
- 背後の型は `U8`、`U16`、`U32`、`U64` です。

値を作る・変える操作は、値がビットに収まらなければ切り捨てずに `Err` を返します。

| 操作 | 結果 |
| --- | --- |
| `Status.try_from(ready, mode, channel)` | 宣言順の値から作る。`Result[Status, String]` |
| `s.mode` | フィールドを読む。値は常に幅に収まる |
| `s.with_mode(v)` | 1 つのフィールドを替えた値。`Result[Status, String]` |
| `s.to_bits()` | フィールドを詰めた `U8` |
| `Status.from_bits(b)` | `U8` から取り出す。未使用ビットが 1 なら `Err` |

構造体リテラル `Status { ready: true, mode: m, channel: 0 }` と更新構文 `Status { mode: m, ..s }` も、値を作るときに各フィールドが幅に収まるかを確かめ、収まらなければ `SHK-R004` で停止します。`Status { ready: true, mode: 9, channel: 0 }` のようにすべて定数で書いた値はコンパイル時に確かめ、`SHK-T012` になります。フィールドの代入 `s.mode = 9` は検査を飛ばすので `SHK-T012` です。

`pub struct` の `with_<フィールド>` は、そのフィールドも `pub` のときだけ他のモジュールから呼べます。非公開のフィールドは、宣言したモジュールの中でだけ書き換えられます。

配置の誤りはコンパイル時に `SHK-T001` で報告します。

| 誤り | 例 |
| --- | --- |
| 型の幅を超える | `@bits(9) x: U8` |
| 背後の型からはみ出す | `@bitfield(U8, lsb0)` に合計 9 ビット以上 |
| 重なる | `@bits(8) low: U8` の後に `@bits(4, at = 4) mode: U8` |

## RFC の図どおりに数える

RFC のヘッダーの図は、最上位のビットを 0 と数えます。`msb0` を指定すると、その番号のまま書けます。背後の型を `U16Be` のようにバイト順付きにすると、バイト列との変換も使えます。

```shiki
@bitfield(U16Be, msb0)
struct Fragment {
  @bits(1, at = 1) dont_fragment: Bool,
  more_fragments: Bool,
  @bits(13) offset: U16,
}

fn main() effects { Console } {
  let f = Fragment.try_from(true, false, 185).unwrap()
  println(f.to_bits())
  println(f.to_bytes())
  println(Fragment.byte_len())
  println(Fragment.from_bytes([64, 185]))
  println(Fragment.from_bytes([128, 0]))
  println(Fragment.from_bytes([64]))
}
```

```text title="実行結果"
16569
[64, 185]
2
Ok(Fragment { dont_fragment: true, more_fragments: false, offset: 185 })
Err("Fragment: unused bits must be zero (mask 0x8000)")
Err("Fragment: expected 2 bytes, got 1")
```

`to_bytes()` は `Array[Int]` を返し、`from_bytes(bytes)` は長さがちょうど `byte_len()` でない配列や、0 から 255 の外の要素を `Err` にします。

## エンディアン付き整数

`U16Be`、`U16Le`、`U32Be`、`U32Le`、`U64Be`、`U64Le`、`I16Be`、`I16Le`、`I32Be`、`I32Le`、`I64Be`、`I64Le` は、`Be`（ビッグエンディアン）または `Le`（リトルエンディアン）のバイト順を表す型名です。値は対応する整数型（`U16Be` は `U16`、`I64Be` は `Int`）と同じで、演算やメソッドをそのまま使えます。バイト順は、ビットフィールドとパケットの配置でだけ意味を持ちます。

```shiki
fn main() effects { Console } {
  let port: U16Be = 8080
  let next: U16 = port + 1u16
  println(next)
}
```

```text title="実行結果"
8081
```

モジュールが同じ名前の型を宣言していれば、その名前はその型を指します。

## パケットを読み書きする

`@packet` を付けた構造体は、フィールドを宣言順にすき間なくバイトに並べます。フィールドの型は `U8`、`I8`、`Bool`（0 または 1 のバイト）、エンディアン付き整数、先に宣言したバイト順付きのビットフィールドとパケットです。`U16` のようにバイト順のない型を書くと、`U16Be` か `U16Le` を選ぶよう `SHK-T001` で案内します。

```shiki
@bitfield(U8, msb0)
struct VersionIhl {
  @bits(4) version: U8,
  @bits(4) ihl: U8,
}

@packet
struct Header {
  version_ihl: VersionIhl,
  flags: U8,
  length: U16Be,
  sequence: U32Le,
  urgent: Bool,
}

fn main() effects { Console } {
  let h = Header {
    version_ihl: VersionIhl.try_from(4, 5).unwrap(),
    flags: 0,
    length: 1500,
    sequence: 1,
    urgent: false,
  }
  let bytes = h.to_bytes()
  println(bytes)
  println(Header.byte_len())
  println(Header.from_bytes(bytes).unwrap() == h)
  println(Header.from_bytes(bytes.take(8)))
  println(Header.from_bytes([69, 0, 5, 220, 1, 0, 0, 0, 2]))
  println(Header.from_bytes([69, 0, 5, 256, 1, 0, 0, 0, 0]))
  let later = Header { sequence: 2, ..h }
  println(later.to_bytes())
}
```

```text title="実行結果"
[69, 0, 5, 220, 1, 0, 0, 0, 0]
9
true
Err("Header: expected 9 bytes, got 8")
Err("Header.urgent: expected byte 0 or 1")
Err("Header: byte outside 0..255")
[69, 0, 5, 220, 2, 0, 0, 0, 0]
```

パケットの構造体は不変条件を持たないので、構造体リテラルと更新構文で作れます。`from_bytes` は長さ、各バイトの範囲、`Bool` のバイト、入れ子のビットフィールドを順に確かめ、最初の誤りを返します。

## std.binary と組み合わせる

バイト列は [`std.binary`](../formats/) の `Reader` と `Writer` と同じ `Array[Int]` です。`U16Be` の `to_bytes` は `write_u16_be` と同じ並びになります。可変長の部分を含むデータは、固定長の部分を `from_bytes` で読み、残りを `Reader` で読みます。

```shiki
import std.binary

@packet
struct Pair {
  kind: U8,
  length: U16Be,
}

fn main() effects { Console } {
  let w = binary.writer().write_bytes(Pair { kind: 1, length: 3 }.to_bytes()).unwrap()
  let w = w.write_u16_be(3).unwrap()
  let bytes = w.to_bytes()
  println(bytes)
  let r = binary.reader(bytes).unwrap()
  let (raw, r) = r.read_bytes(Pair.byte_len()).unwrap()
  println(Pair.from_bytes(raw))
  let (n, _) = r.read_u16_be().unwrap()
  println(n)
}
```

```text title="実行結果"
[1, 0, 3, 0, 3]
Ok(Pair { kind: 1, length: 3 })
3
```

## 配置を静的に検証する

`shiki prove` は、ビットフィールドのフィールドが幅に収まることを仮定し、`to_bits`、`from_bits`、`with_<フィールド>` を配置どおりのビット演算として扱います。往復や書き込みの成否を証明できます。

```shiki
@bitfield(U8, msb0)
struct VersionIhl {
  @bits(4) version: U8,
  @bits(4) ihl: U8,
}

fn round_trip(v: VersionIhl) -> Bool
  ensures result
{
  match VersionIhl.from_bits(v.to_bits()) {
    Ok(w) => w == v,
    Err(_) => false,
  }
}

fn set_ihl(v: VersionIhl, words: U8) -> Bool
  ensures result == (words <= 15u8)
{
  match v.with_ihl(words) {
    Ok(w) => w.ihl == words && w.version == v.version,
    Err(_) => false,
  }
}
```

TCP の制御フラグを使った例は `examples/prove-bitfields.shiki` にあります。詳しくは [ADR 0108](https://github.com/ks250206/shiki-lang/blob/main/specification/0108-bitfields-and-endian-integers.md) を参照してください。

## 制限

- ビットフィールドのフィールドに、符号付き整数と列挙型は置けません。
- パケットは固定長です。可変長の部分は `std.binary` で扱います。
- `T.from_bits`、`T.from_bytes`、`T.byte_len` は、`T` が同じファイルで宣言した配置付きの構造体か、`net.Header.from_bytes(...)` のように取り込んだモジュールで修飾した名前のときに使えます。
