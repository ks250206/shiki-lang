---
title: 多次元配列・表データ・ローカル推論
description: 配列をコピーせずに軸を入れ替え、欠損を含む観測値を集計し、小さな Safetensors モデルで続きを生成します。
---

## 配列の向きを変えて列ごとに値を足す

[配列の例を実行](../../playground/?example=ndarray)すると、2 行 3 列の行列を転置し、行を逆順にしてから、各行に同じ 2 個の値を足します。

```shiki title="examples/ndarray.shiki"
import std.numpy as np

fn main() -> Result[Unit, String] effects { Console } {
  let x = np.array([1.0, 2.0, 3.0, 4.0, 5.0, 6.0], [2, 3])?
  let t = np.transpose(x)?
  let reversed = np.slice(t, 0, 2, -1, -1)?
  let bias = np.array([10.0, 20.0], [2])?
  let y = np.add(reversed, bias)?
  println(reversed.strides)
  println(y.shape)
  println(np.values(y))
  Ok(())
}
```

| 操作 | 形状 | ストライド | 先頭行 |
| --- | --- | --- | --- |
| 作成 | [2, 3] | [3, 1] | [1, 2, 3] |
| 転置 | [3, 2] | [1, 3] | [1, 4] |
| 逆順 | [3, 2] | [−1, 3] | [3, 6] |
| 加算 | [3, 2] | [2, 1] | [13, 26] |

**ストライド**は、ある軸を 1 つ進むと元の配列の何要素先に移るかを表します。転置とスライスは元の領域を共有する読み取り専用のビューです。`slice` の引数は配列、軸、開始、終了、刻みの順です。終了は含みません。負の刻みで位置 0 まで読むときは終了を −1 にします。

**ブロードキャスト**は末尾の軸から形状を比較します。長さが同じか、一方が 1 なら計算できます。足りない軸の長さは 1 として扱います。例の `bias` を `np.broadcast_to(bias, [3, 2])?` で明示的に広げると、ストライドは `[0, 1]` になります。どの行でも同じ 2 要素を読みます。

`np.at(y, [1, 0])?` は 12、`np.values(y)` は行優先の `[13, 26, 12, 25, 11, 24]` です。`np.reshape(y, [6])?` で 1 次元にできます。`NDArray` のメソッド形式（`y.at([1, 0])?`、`y.reshape([6])?`、`y.transpose()?`、`y.slice_range(np.SliceRange { axis: 0, start: 2, stop: -1, step: -1 })?`、`y.to_values()`）を推奨します。要素数の変更や範囲外の添字は `Err` になります。`std.numpy` は実行時に形状を検査する CPU 用の F64 配列です。最大 16 軸、1,048,576 要素です。固定形状と微分を使う場合は [Tensor と勾配](../tensor-grad/) も参照してください。

### 演算子で式を書く

`NDArray` と `std.linalg` の `Matrix` は、`+`、`-`、`*`、`/` と単項の `-` で要素ごとに計算できます。右側には数値も書けます。

```shiki
import std.linalg as la
import std.numpy as np

fn main() -> Result[Unit, String] effects { Console } {
  let a = np.array([1.0, 2.0, 3.0, 6.0], [2, 2])?
  let y = (a - np.mean(a, Some(0))?) / np.std(a, Some(0))? * 2.0 + 1.0
  println(np.values(y))
  println(y[(1, 0)])
  let m = la.from_rows([[1.0, 2.0], [3.0, 4.0]])?
  println((m * m).to_rows())
  println(m.matmul(m)?.to_rows())
  Ok(())
}
```

```text title="実行結果"
[-1, -1, 3, 3]
3
[[1, 4], [9, 16]]
[[7, 10], [15, 22]]
```

- `NDArray` どうしの演算はブロードキャストします。`Matrix` どうしは同じ形に限ります。
- **形が合わないと、演算子は実行時エラー `SHK-R012` でプログラムを止めます。** `Err` で受け取るには、`np.add`、`np.subtract`、`np.multiply`、`np.divide` か、メソッドの `a.add(b)`、`a.sub(b)`、`a.mul(b)`、`a.div(b)` を使います。`Matrix` にも同じ名前のメソッドがあります。
- `*` は要素ごとの積です。行列積には `matmul` を使います。
- 数値を左に置けるのは `2.0 * a` と `1.0 + a` だけです。`1.0 - a` は `-a + 1.0` と書きます。
- 2 次元の要素は `a[(i, j)]` で読みます。タプルの括弧が必要で、`a[i, j]` はコンパイルエラーになります。範囲外の添字と 2 次元でない `NDArray` は実行時エラーです。`a.at([i, j])` は `Err`、`m.get(i, j)` は `None` を返します。
- `Tensor` の要素は添字で読めません。`np.NDArray.from_tensor(t)?[(i, j)]` のように変換します。

### 配列を作る、つなぐ、選ぶ

```shiki
import std.numpy as np

fn main() -> Result[Unit, String] effects { Console } {
  let x = np.linspace(0.0, 1.0, 5)?
  println(np.values(x))
  println(np.values(np.arange(0.0, 1.0, 0.25)?))
  let positive = np.map(x - 0.5, fn(v: F64) { if v > 0.0 { 1.0 } else { 0.0 } })?
  println(np.values(np.where_else(positive, x, -x)?))
  println(np.stack([x, np.cumsum(x, None)?], 0)?.shape)
  println(np.concat([x, x], 0)?.shape)
  println(np.argmax_index(x)?)
  Ok(())
}
```

```text title="実行結果"
[0, 0.25, 0.5, 0.75, 1]
[0, 0.25, 0.5, 0.75]
[-0, -0.25, -0.5, 0.75, 1]
[2, 5]
[10]
4
```

| 関数 | 働き |
| --- | --- |
| `linspace(start, stop, num)` | 両端を含む `num` 個の等間隔の値。0 個なら空、1 個なら `start` |
| `arange(start, stop, step)` | `start` から `step` ずつ進む値。`stop` は含まない。`step` の向きが逆なら空、0 なら `Err` |
| `where_else(condition, x, y)` | `condition` が 0 でない位置は `x`、0 の位置は `y`。`where` は予約語なので、この名前です |
| `concat(arrays, axis)` | 既存の軸に沿ってつなぐ。ほかの軸の長さは同じでなければならない |
| `stack(arrays, axis)` | 同じ形の配列を、新しい軸に沿って重ねる |
| `cumsum(a, axis)` | 累積和。`None` なら行優先に並べた 1 次元 |
| `log(a)` | 自然対数。0 は負の無限大、負の数は NaN |
| `var(a, axis)`、`std(a, axis)` | 分散と標準偏差。要素数で割る（NumPy の既定と同じ） |
| `var_with(a, axis, ddof)`、`std_with(a, axis, ddof)` | 要素数 − `ddof` で割る。標本分散は `ddof` を 1 にする |

`concat`、`stack`、`cumsum` などの軸は、−1 で最後の軸を表せます。

`Tensor` とは、2 階なら `from_tensor` と `to_tensor`、1 階と 3 階なら `from_tensor1`、`to_tensor1`、`from_tensor3`、`to_tensor3` で変換します。`Matrix` とは `Matrix.from_ndarray(a)?` と `m.to_ndarray()?` で変換します。疎行列の `CSR` は、行優先の配列を介して `sparse.from_dense(rows, cols, m.to_flat())?` と `la.from_flat(rows, cols, s.to_dense()?)?` で変換します。

`std.linalg` の `lu`、`solve`、`det`、`inv`、`cholesky` は 1,048,576 要素（1,024 × 1,024）まで扱えます。`qr`、固有値、`svd` の上限は 65,536 要素です。

### 画像スタックから平面を選んで FFT をかける

`a.select(axis, index)?`（別名 `index_axis`）は 0 始まりの座標を一つ固定し、対応する軸を除きます。負の値と範囲外の値は `Err` です。`[T, C, Z, Y, X]` の配列なら `a.select(0, t)?.select(0, c)?` で `[Z, Y, X]` が得られます。どちらも形状・ストライド・開始位置だけを更新し、画素の領域を共有します。

`np.from_image(im)?` は単一チャンネルの画像を `[Y, X]` の F64 配列にコピーします。`a.to_image(image.Gray16)?` のように出力形式を指定します。Gray8 と Gray16 は正規化せず、32767、32768、32769 も区別します。整数形式への変換では小数や範囲外の値を拒否します。F32 は負の値や小数を保ち、書き出し時に単精度へ丸めます。Rgb8 と Rgba8 は両方向とも `Err` です。DPI は配列に保存しません。

`fft.fft2_ndarray(plane)?` と `fft.fft3_ndarray(volume)?` は実数の 2 次元・3 次元ビューを受け取ります。`Spectrum.shape` は入力と同じで、`data` は全周波数ビンを行優先に並べた `Array[Complex[F64]]` です。連続した入力は開始位置を含むスライスとして参照し、矩形の切り出しなどで不連続になった入力や転置・逆順のビューは論理順に一度だけ詰め直します。どちらも複素数の作業配列と各軸の 1 列分の一時領域を使います。`fft.ifft2_ndarray(s)?` と `fft.ifft3_ndarray(s)?` は逆変換の実部を連続した配列で返します。スペクトルを編集する場合は共役対称性を保ってください。

### 行列積と軸ごとの集計

```shiki
import std.numpy as np

fn main() -> Result[Unit, String] effects { Console } {
  let a = np.array([1.0, 2.0, 3.0, 4.0, 5.0, 6.0], [2, 3])?
  let r = np.slice(a, 1, 2, -1, -1)?
  let w = np.array([2.0, 0.0, 1.0], [3])?
  println(np.values(np.matmul(r, w)?))
  println(np.values(np.mean(r, Some(1))?))
  println(np.at(np.argmax(r, None)?, [])?)
  Ok(())
}
```

```text title="実行結果"
[7, 16]
[2, 5]
3
```

- `matmul` はベクトル同士ならスカラー、行列とベクトルならベクトル、行列同士なら行列を返します。長さが合わない場合は `Err` です。ネイティブではキャッシュに合わせて分割して計算しますが、足す順序は変えないため、結果はどのターゲットでも同じです（[ADR 0473](https://github.com/ks250206/shiki-lang/blob/main/specification/0473-blocked-dense-kernels-and-accuracy.md)）。
- `sum`、`mean`、`max`、`min`、`argmax` の第 2 引数は、全体なら `None`、最後の軸なら `Some(-1)` です。指定した軸は結果の形状から取り除きます。`argmax` と `argmin` は、同じ値のうち最初の位置を 0 始まりの F64 で返します。全体なら行優先で数えます。位置を `Int` で受け取るには、全体なら `argmax_index(a)`、軸ごとなら `argmax_indices(a, axis)` を使います（`argmin` も同様）。
- 長さ 0 の列の合計は 0、それ以外の集計は `Err` です。集計結果自体が 0 件なら空配列です。
- `divide` はブロードキャストに対応します。`map` には純粋関数を渡します。`exp`、`sqrt`、`abs` も要素ごとに適用します。

### NaN と無限大

`std.numpy` の演算は、NaN と無限大を NumPy と同じように結果へ伝えます。値を理由に `Err` を返すことはなく、`Err` は形状、軸、要素数の誤りだけを表します。

- 0 以外の値を 0 で割ると符号に応じた無限大、`0 / 0` と負の数の平方根は NaN です。`exp`、`sum`、`matmul` などが F64 の範囲を超えると無限大になります。
- `sum`、`mean`、`max`、`min`、`var`、`std` は、集計する範囲に NaN が 1 つでもあれば NaN です。`var` と `std` は無限大があっても NaN です。`argmax` と `argmin` は最初の NaN の位置を返します。
- 計算の途中や最後に `np.all_finite(a)`（または `a.all_finite()`）で確かめます。すべての要素が有限なら `true` で、空の配列も `true` です。
- 例外は連立方程式と最小二乗を解く `solve` と `least_squares` です。入力か解に NaN か無限大があれば `Err` を返します。

## 欠損のある観測値を集計する

[表の例を実行](../../playground/?example=dataframe)して、観測地点ごとの平均を求めます。`Series[T]` の各要素は `Option[T]` です。`series` は必須の列、`nullable` は欠損を許す列を作ります。

```shiki title="examples/dataframe.shiki"
import std.data as data

fn main() -> Result[Unit, String] effects { Console } {
  let stations = data.Strings(data.series("station", ["海", "山", "海", "山"]))
  let values = data.Floats(data.nullable("temp", [Some(12.0), None, Some(18.0), Some(20.0)]))
  let df = data.frame([stations, values])?
  let selected = data.filter(df, [true, true, true, false])?
  let means = data.group_mean(selected, "station", "temp")?
  println(data.strings(means, "station")?.values)
  println(data.floats(means, "temp")?.values)
  Ok(())
}
```

海は 12 と 18 の平均で `Some(15)` です。山の最後の観測を除くと、残る観測は欠損だけなので平均は `None` です。

- `data.frame` は列名の重複、行数の不一致、必須列の欠損、非有限値を拒否します。列は 64 個までで、行数に決まった上限はありません。
- `df.schema` に列名、型、欠損の可否が順番に入ります。`data.validate(df, expected)?` で期待するスキーマと比較できます。
- `data.select(df, ["temp", "station"])?` は指定順に列を取り出します。`data.inner_join(left, right, "station")?` は文字列キーが同じ行をすべて組み合わせ、欠損キーは除外します。新しいコードでは `df.select(["temp", "station"])?`、`df.filter(mask)?`、`df.group_by("station")?.mean("temp")?`、`df.to_json()?` のメソッド形式を推奨します。

### CSV から列の型を推定する

`data.read_csv(text)` は見出し付きの CSV 文字列を受け取り、`Result[DataFrame, String]` を返します。先頭行の列名と順序をそのまま使うため、`time/s` のような列名を持つデータも読めます。ファイルを使う場合は、先に [ファイルの内容](../files/) を文字列として読み込みます。

```shiki
import std.data as data

fn main() -> Result[Unit, String] effects { Console } {
  let df = data.read_csv("cycle,time/s,ready\n1,0,true\n2,1.25,false\n3,,true")?
  println(data.ints(df, "cycle")?.values)
  println(data.floats(df, "time/s")?.values)
  println(data.bools(df, "ready")?.values)
  Ok(())
}
```

```text title="実行結果"
[Some(1), Some(2), Some(3)]
[Some(0), Some(1.25), None]
[Some(true), Some(false), Some(true)]
```

引用符のない空欄だけが欠損です。`""` は長さ0の文字列です。欠損以外の全行を確認し、整数だけなら `Int`、小数や指数を含む有限の数値なら `F64`、`true` と `false` なら `Bool` と推定します。値がない列や数値と文字列が混ざった列では元の文字列を残します。整数と小数が混在し、絶対値が 2⁵³ を超える整数がある場合も、丸めを避けるため文字列のままにします。

タブ区切りで小数点がカンマの場合は `data.read_csv_with(text, '\t', ',')` を使います。上限は 16 MiB と 64 列で、セルの数は入力の大きさの範囲に収まります。表の作成、選択、並べ替え、集計の結果は入力より大きくならないので、セルの数に決まった上限はありません。結合の結果は左右の行数の和までで、それより多いときも 1,048,576 セルまでは作れます。超えると `Err("join exceeds 16384 rows")` のように上限の行数を返します（[ADR 0246](https://github.com/ks250206/shiki-lang/blob/main/specification/0246-std-data-size-bounds.md)）。番号の先頭のゼロを残すなど、変換の型を指定したいときは [構造体を使った CSV 読み込み](../data-exchange/) を選べます。`Csv.columns(text, '\t')` なら推定前の各列を `Result[Array[(String, Array[Option[String]])], String]` として受け取れます。

### 順序を保ちながら集計する

```shiki
import std.data as d

fn main() -> Result[Unit, String] effects { Console } {
  let key = d.Ints(d.series("station", [2, 1, 2]))
  let v = d.Floats(d.nullable("temp", [Some(12.0), None, Some(18.0)]))
  let df = d.sort_by(d.frame([key, v])?, "station", false)?
  let groups = d.group_by(df, "station")?
  let totals = groups.count_rows("rows")?
  let rows = totals.column("rows")?
  let valid = groups.count("temp")?.column("temp")?
  let missing = rows.sub(valid, "missing")?
  let report = totals.with_column(missing.div(rows, "missing_rate")?)?
  println(report.int_values("station")?)
  println(report.float_values("missing_rate")?)
  println(d.floats(d.mean(groups, "temp")?, "temp")?.values)
  Ok(())
}
```

```text title="実行結果"
[1, 2]
[1, 0]
[None, Some(15)]
```

- `sort_by(df, name, descending)` は同値の行の順序を保ち、欠損を昇順・降順とも末尾に置きます。`head(df, n)` は先頭から最大 n 行、`row(df, i)` は 0 始まりの i 行目を列順の `Array[Cell]` で返します。
- `with_column(df, column)` は同名列を置き換え、新しい名前なら末尾に追加します。`drop(df, name)` は列の削除、`rename(df, name, replacement)` は名前の変更です。最後の列の削除や重複する名前への変更はできません。
- `group_by` と `inner_join`、`left_join` のキーは String または Int です。結合する左右の型を揃えます。重複は左の各行について右の順に全件を返し、欠損キーは一致しません。左外部結合では該当のない左の行も残し、右側の追加列を欠損可能にします。
- 集計はキーが現れた順で、欠損キーと欠損値を除きます。Int と F64 に対し `sum`、`min`、`max` は元の型、`mean` は F64、`count` は Int です。値が全件欠損なら件数は 0、ほかは `None` です。整数の合計が範囲を超えれば `Err` です。

欠測率を求めるときは、観測所ごとの総行数と有効な測定値の件数を分けて数えます。`groups.count_rows("rows")?` はキーと指定した名前の Int 列を返し、測定値が欠損した行も数えます。`groups.count("temp")?` は気温のある行だけを数えます。上の例では観測所 1 は 1 行中 0 件、観測所 2 は 2 行中 2 件が有効なので、欠測率はそれぞれ 1 と 0 です。どちらもキーが欠損した行は除きます。`d.count_rows(groups, "rows")` でも同じ結果を得られます。出力列名にはキーと異なる有効な列名を指定します。

### 表を表示して CSV に書き出す

```shiki
import std.data as data

fn main() -> Result[Unit, String] effects { Console } {
  let df = data.frame([
    data.Strings(data.nullable("地点", [Some("海"), Some("山, 北"), None, Some("")])),
    data.Floats(data.nullable("気温", [Some(12.5), Some(-3.0), None, Some(20.0)])),
    data.Ints(data.series("日数", [3, 10, 7, 1])),
  ])?
  println(df.to_table(3)?)
  let csv = df.to_csv()?
  print(csv.replace("\r\n", "\n"))
  assert data.read_csv(csv)? == df
  let semicolon = data.CsvOptions { delimiter: ';', decimal: ',' }
  assert data.read_csv_options(df.to_csv_options(semicolon)?, semicolon)? == df
  Ok(())
}
```

```text title="実行結果"
| 地点   | 気温 | 日数 |
| :----- | ---: | ---: |
| 海     | 12.5 |    3 |
| 山, 北 | -3.0 |   10 |
| null   | null |    7 |
| ...    |  ... |  ... |
(3 of 4 rows)
地点,気温,日数
海,12.5,3
"山, 北",-3.0,10
,,7
"",20.0,1
```

- `to_table(max_rows)` は先頭から最大 `max_rows` 行を Markdown 互換の表にします。漢字や全角文字は 2 桁として `std.text.display_width` で幅を揃えます。数値の列は右寄せ、欠損は `null` です。行を省いた場合は `...` の行と `(表示行数 of 全行数 rows)` を加えます。セル内の `|`、改行、タブは `\|`、`\n`、`\t` と表示し、40 桁を超えるセルは末尾を `...` で省きます。`max_rows` が負なら `Err` です。`df.to_string()` は `to_table(10)` と同じ文字列を返します。`println(df)` は構造体をそのまま表示するため、表として見るときはこのどちらかを使います。
- `to_csv()` はカンマ区切りと小数点 `.`、`to_csv_options(opts)` は `read_csv_options` と同じ `CsvOptions` を使います。RFC 4180 に従って区切り文字、二重引用符、改行を含むセルと空文字列を引用し、`"` は `""` にします。行末は `Csv.encode` と同じ CRLF です。
- 欠損は引用しない空欄、長さ 0 の文字列は `""` です。F64 は常に小数点を付けて書くため、`1.0` や `-0.0` も F64 として読み戻せます。Int と Bool はそのままの表記です。出力が 4 MiB を超える場合や、読み込みでも拒否する区切り文字の組み合わせは `Err` です。
- 書き出した CSV を `read_csv_options` で読むと値と列の順序が戻ります。ただし型は内容から推定し直します。`"007"` のように数値だけの文字列の列は Int に、全件欠損の列や 0 行の表の列は String になります。欠損を許すかどうかも、実際に欠損があるかで決まります。型を固定したい場合は `validate` で比較するか、[構造体を使った CSV](../data-exchange/) を使います。
- 入力の末尾の空行（1 行でも複数行でも）は行として数えず読み飛ばします。`Csv.decode` なども同じです。そのため 1 列の表で末尾の行が欠損だと、書き出して読み戻したときにその行がなくなります。

### 欠損のない列と列どうしの計算

```shiki
import std.data as data

fn main() -> Result[Unit, String] effects { Console } {
  let df = data.read_csv("item,price,qty\nA,120.5,2\nB,80,\nC,99.5,4")?
  println(df.float_values("price")?)
  println(df.int_values("qty"))
  let total = data.mul(df.column("price")?, df.column("qty")?, "total")?
  let with_tax = data.Floats(data.map(df.floats("price")?, "with_tax", fn(p: F64) { p * 1.1 }))
  let out = df.with_column(total)?.with_column(with_tax)?
  println(data.floats(out, "total")?.values)
  println(data.div(df.column("qty")?, data.Ints(data.series("zero", [1, 1, 0])), "ratio"))
  Ok(())
}
```

```text title="実行結果"
[120.5, 80, 99.5]
Err("null in column: qty")
[Some(241), None, Some(398)]
Err("division by zero: ratio")
```

- `int_values`、`float_values`、`string_values`、`bool_values` は `Option` を外した `Result[Array[T], String]` を返します。モジュール関数 `data.int_values(df, name)` も同じです。列がない、型が違う、欠損が 1 つでもある場合は `Err` です。`Series` からは `s.to_values()` で同じ変換ができます。
- `data.add`、`sub`、`mul`、`div` は 2 つの Int または F64 の列から、指定した名前の新しい `Column` を作ります。`a.add(b, name)` のメソッド形式も使えます。どちらかが欠損の行では、もう一方の値を F64 に変換せず、結果を欠損にします。Int 同士の `add`、`sub`、`mul` は Int で、範囲を超えれば `Err` です。`div` と F64 を含む計算は F64 です。F64 との計算に使う Int の絶対値は 2⁵³ 以下とします。長さの違い、0 での除算、非有限の結果、数値以外の列は `Err` です。
- `data.map(series, name, f)` は欠損でない各値に `f` を適用します。`data.zip_with(a, b, name, f)` は同じ位置の値を組み合わせ、長さが違えば `Err` です。結果の `Series` は `data.Floats(...)` などで包んでから `with_column` に渡します。`frame` と同じく非有限の F64 はそこで拒否されます。`Column` の `name()`、`dtype()`、`len()` で列の情報を調べられます。

### 複数の集計をまとめる

```shiki
import std.data as data

fn main() -> Result[Unit, String] effects { Console } {
  let sales = data.read_csv("store,revenue,qty\n東,30,3\n西,50.5,5\n東,41,\n西,7.5,1")?
  let summary = sales.group_by("store")?.agg([
    ("revenue", data.Sum),
    ("revenue", data.Mean),
    ("qty", data.Count),
  ])?
  println(summary.to_string())
  Ok(())
}
```

```text title="実行結果"
| store | revenue_sum | revenue_mean | qty_count |
| :---- | ----------: | -----------: | --------: |
| 東    |        71.0 |         35.5 |         1 |
| 西    |        58.0 |         29.0 |         2 |
```

`agg` は列名と `data.Aggregate`（`Sum`、`Count`、`Min`、`Max`、`Mean`）の組を 1〜63 個受け取ります。結果はキーの列に続けて、指定した順に `<列名>_<集計>` の列を並べます。同じ列の合計と平均も別の名前になります。同じ組を 2 回指定した場合や、キーの列名と重なる場合は `Err` です。各集計の型と欠損の扱いは `sum` などの単独の集計と同じです。単独の集計は結果の列に元の列名を使います。

## Arrow IPC と Parquet で受け渡す

`std.columnar` は CLI の `Process.run` から付属の `scripts/columnar.py` を起動します。PyArrow が Arrow IPC ファイルと Parquet ファイルを読み書きします。型は String、Int、F64、Bool で、列の順番と欠損の可否を保ちます。

次の手順はリポジトリ直下で実行します。最初に仮想環境を用意します。

```sh
python3 -m venv .venv
.venv/bin/python -m pip install numpy 'pyarrow>=19'
cargo build --locked -p shiki-cli
```

次に、専用の作業ディレクトリを作り、許可する 4 回の呼び出しを引数まで指定します。`examples/columnar.shiki` が表を Arrow IPC に保存して読み戻し、同じ表を Parquet に保存して再読込します。どちらも元の表との一致を検査します。

```sh
root="$PWD"
work="$(mktemp -d)"
python="$root/.venv/bin/python"
script="$root/scripts/columnar.py"
"$python" - "$work/policy.json" "$script" <<'PY'
import json, sys
command = [sys.executable, "-I", sys.argv[2]]
calls = [
    ["write", "first.json", "samples.arrow"],
    ["read", "samples.arrow"],
    ["write", "second.json", "samples.parquet"],
    ["read", "samples.parquet"],
]
with open(sys.argv[1], "x") as f:
    json.dump({"files": {"root": ".", "allow": ["create"]}, "processes": [command + c for c in calls]}, f)
PY
(
  cd "$work" &&
  "$root/target/debug/shiki" run "$root/examples/columnar.shiki" \
    --policy policy.json -- "$python" "$script"
)
```

出力は `[Some(12), None, Some(18)]` です。`$work` に 2 つのファイルと受け渡し用の JSON が残ります。既存のファイルは上書きしません。再実行するときは新しい作業ディレクトリを使ってください。

この変換は小さな信頼できる表が対象です。ファイルは 4 MiB 以下、読み込んだ表を標準出力に返す JSON は 64 KiB 以下です。作業ディレクトリと `files` の `root` を一致させてください。外部プロセスは実行ユーザーの権限で動くため、[Shiki のファイル権限](../files/) は Python の操作には適用されません。

## Safetensors の重みで続きを生成する

```sh
shiki run examples/inference/main.shiki --policy examples/inference/policy.json
```

`式` を入力すると、続きの 2 トークンが `言語`、`。` の順で選ばれ、`式言語。` と出力されます。推論のためのネットワーク接続や Python は不要です。

1. `Fs.read_bytes` で同梱の 200 バイトの重みを読み、SHA-256 を照合します。`std.safetensors.load_as` が名前、型、形状、格納範囲を検査します。
2. `std.ai.tokenizer` に渡す語彙の順番が ID です。`encode` は現在位置から最長の語を選び、未登録の文字で `Err` を返します。`decode` は ID を文字列に戻します。
3. `model` が埋め込み行列 `[4, 2]` と出力行列 `[2, 4]` を受け取ります。`infer` は最後の位置の注意機構の出力から次の ID を選びます。`generate` は指定個数の続きを返します。

この例は手で決めた重みと 1 ヘッドの自己注意を使う教材です。`ai.attention(q, k, v, true)` で各位置より未来を除外した計算を単独でも実行できます。上限は 128 位置、256 チャネルです。学習は [XOR の例](../neural/)、外部サービスの利用は [AI と開発支援](../assist/) を参照してください。

## 学習済みの位置と複数のヘッドを使う

語彙数を N、幅を d、位置数を T とします。`std.safetensors.load_transformer(bytes, tokens, heads)?` で 6 個のテンソルを読み込みます。`embedding` は [N, d]、`output` は [d, N]、`query`・`key`・`value` は各 [d, d]、`positions` は [T, d] です。手元の配列から `ai.transformer(base, q, k, v, positions, heads)?` でも作れます。

`ai.transformer_logits(m, ids)?` は各埋め込みに位置を足し、3 つの行列で別々に射影します。幅をヘッド数で等分し、各ヘッドで未来を除いた注意を計算します。最後の行を出力行列で語彙のスコアに変換します。T は最大 128、ヘッド数は d の正の約数です。

`ai.generate_sampled(m, prompt, 4, 0.8, 3, 42)?` は、スコア上位 3 件から温度 0.8 で 4 個の ID を順に抽選し、続きを返します。スコアが同点の場合は小さい ID から候補に入ります。上位 1 件に絞ると最大スコアの ID を選びます。同じ計算環境、重み、入力、シードなら抽選を再現できます。温度は正にします。スコアだけから選ぶ場合は `ai.sample(scores, temperature, top_k, seed)?` を使います。
