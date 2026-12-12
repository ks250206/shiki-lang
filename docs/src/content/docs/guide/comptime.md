---
title: コンパイル時評価と型付きマクロ
description: 配列に必要な容量をコンパイル時に計算し、同じ丸め規則を実行時の値にも適用します。
---

## 必要な容量を先に計算する

37 件のデータを 8 件ずつ格納するには、最後の区画も含めて 40 件分の容量が必要です。`comptime { ... }` に計算を書くと、コンパイラがブロックの値を求め、結果のリテラルをプログラムに埋め込みます。

```shiki
fn main() effects { Console } {
  let capacity = comptime {
    let count = 37
    let step = 8
    ((count + step - 1) / step) * step
  }
  println(capacity)
}
```

```text title="実行結果"
40
```

`comptime` には `Int` と `Bool` のリテラル、演算、不変の `let`、`if ... else ...` を使えます。必要な値はブロックの内側で定義してください。外側の変数を読む式、関数呼び出し、入出力、ループは、実行されない分岐に書いても拒否されます。一方、`if` や `&&`、`||` で選ばれない式の算術演算は実行されません。

## 同じ規則を実行時の値にも使う

次の `round_up!` は非負の件数を正の区画サイズの倍数に切り上げます。`macro` で引数と戻り値の型を指定し、同じファイルの定義より後で `!` を付けて呼び出します。

```shiki
macro round_up(n: Int, step: Int) -> Int {
  let remainder = n % step
  if remainder == 0 { n } else { n + step - remainder }
}

fn main() effects { Console } {
  let capacity = comptime { round_up!(37, 8) }
  let remainder = 9
  println(capacity)
  println(round_up!(remainder, 4))
  println(remainder)
}
```

```text title="実行結果"
40
12
9
```

1 回目の呼び出しはコンパイル時に `40` になります。2 回目は呼び出し元の変数を使った式に展開され、実行時に `12` になります。マクロ内の `remainder` にはコンパイラが固有の名前を付けるので、呼び出し元の同名の変数は `9` のままです。引数は左から右に 1 回ずつ評価されます。

## エラーを読み分ける

- `round_up!(true, 8)` は第 1 引数の型が違うので `SHK-T001` になります。
- `comptime { println(37) }` は入出力を含むので `SHK-C001` になります。`main` に `Console` があってもコンパイラに権限は渡りません。
- `SHK-C002` は式の深さか大きさ、またはファイル内のマクロ展開量が上限を超えたことを示します。
- `comptime { round_up!(37, 0) }` は剰余の計算でゼロ除算が起きるので `SHK-C003` になります。

[サンプル](https://github.com/ks250206/shiki-lang/blob/main/examples/comptime.shiki)を保存し、`shiki run examples/comptime.shiki` で動作を確認できます。
