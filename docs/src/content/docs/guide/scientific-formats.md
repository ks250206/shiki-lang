---
title: 科学データとバイナリ形式
description: TIFF の画像スタック、Parquet、NetCDF、HDF5、Zarr、MessagePack、Protocol Buffers を Python なしで読み書きし、単位と地図投影を扱います。
---

顕微鏡や検出器の TIFF スタック、表データの Parquet、気象・海洋の NetCDF、測定や計算の結果を収めた HDF5、チャンク分割された Zarr 配列、通信用の MessagePack と Protocol Buffers を、外部のプログラムを起動せずに読み書きします（HDF5 は読み込みだけです）。範囲と制限は [ADR 0100](https://github.com/ks250206/shiki-lang/blob/main/specification/0100-scientific-and-binary-formats.md) にまとめています。

どのモジュールも、バイト列を受け取る `decode`・`encode` と、ファイルを読み書きする `read`・`write`（Zarr は `read_dir`・`write_dir`）を分けています。前者は純粋な関数で、権限なしに使えます。後者は `FileSystem` 効果を宣言し、ポリシーの `read_root` や `create_root` で許可した範囲だけにアクセスします。

## TIFF の多ページ画像

`tiff.decode` は IFD の連鎖をたどり、ページごとに幅・高さ・サンプル数・ビット深度・形式・タグと画素値を返します。8〜64 ビットの整数と浮動小数点、グレースケール・RGB・RGBA、非圧縮・Deflate・PackBits・LZW、ストリップとタイルに対応します。`tiff.volume` は大きさのそろったページを z スタックにまとめます。

```shiki
import std.tiff

fn main() -> Result[Unit, String] effects { Console } {
  // A 3-frame 16-bit z-stack, 4 × 2 pixels, written with Deflate.
  let mut pages: Array[tiff.Page] = []
  for z in 0..<3 {
    let mut data: Array[F64] = []
    for i in 0..<8 { data = data.push((z * 100 + i).to_f64()) }
    pages = pages.push(tiff.image(4, 2, 1, 16, tiff.Unsigned, data)?)
  }
  let bytes = tiff.encode(pages, tiff.Deflate, tiff.LittleEndian)?
  let back = tiff.decode(bytes)?
  println(back.len().to_string() + " pages, " + back[0].dtype())
  println(back[1].pixel(3, 1, 0)?)
  let volume = tiff.volume(back)?
  println(volume.shape())
  println(volume.max_projection())
  Ok(())
}
```

```text title="実行結果"
3 pages, uint16
107
[3, 2, 4]
[200, 201, 202, 203, 204, 205, 206, 207]
```

画素値は `(y × width + x) × samples + s` の順の `Array[F64]` です。`page.description()` で ImageJ や OME-XML のメタデータを、`page.tag(id)` で任意のタグを読めます。

### ページと矩形を指定して読む

`tiff.index(data)?` は画素を復号せずに IFD をたどります。`dir.page_count()` がページ数、`dir.page(i)?` が 0 始まりのページ情報です。`samples`、`bits`、`format` はそれぞれ画素当たりのサンプル数、ビット深度、サンプル形式です。`tiled` と `block_width`、`block_height` でタイルかストリップかとその大きさが分かり、`offsets` と `byte_counts` に各ブロックの位置と長さが入ります。

`tiff.decode_page(data, i)?` は指定ページ、`tiff.decode_page_range(data, start, count)?` は開始位置から指定枚数だけを復号します。同じ入力から繰り返し読む場合は `tiff.decode_page_indexed(data, info)?` や `tiff.decode_roi_indexed(data, info, x, y, width, height)?` にページ情報を渡します。索引は作成時と同じ、変更していない入力にだけ使えます。

ファイルでは `let dir = await tiff.read_index(path)?` で索引を作り、`let roi = await tiff.read_roi_indexed(path, dir.page(1)?, 1, 0, 1, 1)?` で 2 ページ目の 1 画素を読み取れます。1 回だけなら `await tiff.read_roi(path, 1, 1, 0, 1, 1)?` でも同じです。`read_page` と `read_page_indexed` も使えます。`Fs.read_at` で必要な範囲だけを読み、矩形と交わるブロックを丸ごと復号してから切り出します。幅と高さは正の整数で、画像をはみ出すと `Err` になります。

`roi.page` の寸法と画素は指定した矩形に対応し、タグは元のページのものです。`roi.blocks_decoded` は復号したブロック数、`roi.compressed_bytes` はその格納バイト数です。索引の読み込み量は `dir.metadata_bytes` に分けて記録します。索引に入れるタグは全ページの合計で 8 MiB までです。OME-XML などの文字列と ICC プロファイルなどの不透明なバイト列は 1 バイトを 1 バイト、数値はさらに 1 個につき 8 バイトと数えます。同じ番号のタグが 1 ページに複数あれば、`decode` と同じく最後のものを使います。出力は最大 1,048,576 サンプルです。矩形に交わるブロックの合計は格納時 16 MiB、復号時 8 MiB までで、各ブロックにも既存の TIFF コーデックの上限が適用されます。

## NetCDF と単位

NetCDF classic（CDF-1）と 64 ビットオフセット（CDF-2）を読み書きします。無制限次元のレコード変数、属性、`_FillValue` と CF の `scale_factor`・`add_offset` を扱えます。`units` 属性は `std.units` で解析し、次元を確かめてから `Quantity` に変換します。そこから先は単位の型検査が働きます。

```shiki
import std.netcdf as nc
import std.units

fn main() -> Result[Unit, String] effects { Console } {
  let ds = nc.dataset().with_unlimited("time").with_dimension("station", 2)
  let temp = nc.variable("temp", nc.NcFloat, ["time", "station"], [20.5, -9999.0, 21.0, 15.5])
  let file = nc.encode(ds.with_variable(temp.with_units("degC").with_attribute(nc.number_attribute("_FillValue", nc.NcFloat, [-9999.0]))))?

  let back = nc.decode(file)?.variable("temp")?
  println(back.shape)
  println(back.masked())
  let kelvin = units.kelvins(back.unit()?, [back.values[0]])?
  println(kelvin[0])
  Ok(())
}
```

```text title="実行結果"
[2, 2]
[Some(20.5), None, Some(21), Some(15.5)]
293.65 Kelvin
```

`units.parse` は `"m s-1"`、`"W m^-2"`、`"hPa"`、`"days since 1970-01-01"` のような UDUNITS・CF の書き方を読みます。`units.convert(values, "hPa", "Pa")` で同じ次元の単位の間を換算できます。

## Parquet と DataFrame

Parquet の列は `std.data` の列になり、欠損は `None` です。pyarrow が書く SNAPPY・GZIP、辞書符号化、v2 データページ、複数の行グループを読めます。書き出しは非圧縮か GZIP、PLAIN か辞書符号化を選べます。

```shiki
import std.data as data
import std.parquet as pq

fn main() -> Result[Unit, String] effects { Console } {
  let df = data.frame([
    data.Strings(data.series("sample", ["A", "B", "C"])),
    data.Floats(data.nullable("voltage", [Some(3.71), None, Some(3.69)])),
  ])?
  let options = pq.WriteOptions { compression: pq.Gzip, dictionary: true, metadata: [("voltage.units", "V")] }
  let table = pq.decode(pq.encode_frame(df, options)?)?
  println(table.schema.iter().map(fn(c: pq.ColumnInfo) { c.name + ":" + c.physical }).collect())
  println(table.metadata_value("voltage.units"))
  let frame = pq.to_frame(table)?
  println(data.floats(frame, "voltage")?.values)
  Ok(())
}
```

```text title="実行結果"
["sample:BYTE_ARRAY", "voltage:DOUBLE"]
Some("V")
[Some(3.71), None, Some(3.69)]
```

`std.columnar` の `from_parquet`・`to_parquet` も同じ変換を使います。PyArrow を起動する従来の `columnar.read`・`columnar.write` とは異なり、プロセスの許可は不要です。

## Zarr のチャンク配列

Zarr v2（`.zarray`）と v3（`zarr.json`）の配列を、メモリ上の `Store` またはディレクトリに保存します。チャンクは C 順で、非圧縮・zlib・gzip に対応し、書かれていないチャンクは `fill_value` で埋めます。

```shiki
import std.zarr

fn main() -> Result[Unit, String] effects { Console } {
  let meta = zarr.array_v3([3, 4], [2, 2], "int16", zarr.GzipCodec)?.with_units("mm")
  let values = [0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0, 11.0]
  let store = zarr.write(zarr.store(), "rain", meta, values)?
  println(store.keys())
  let back = zarr.read(store, "rain")?
  println(back.at([2, 3])?)
  println(back.unit()?.scale)
  Ok(())
}
```

```text title="実行結果"
["rain/c/0/0", "rain/c/0/1", "rain/c/1/0", "rain/c/1/1", "rain/zarr.json"]
11
0.001
```

## HDF5 を読む

HDF5 のグループ、データセット、属性を、Python も libhdf5 も使わずに読みます。`hdf5.inspect_file` はファイルの中身を一覧にし、`hdf5.read_dataset` はパスで指定したデータセットを 1 つ読みます。バイト列を受け取る `hdf5.inspect` と `hdf5.decode` は、権限なしに使えます。

```shiki
import std.hdf5

async fn read_run(path: String) -> Result[Unit, String] effects { Async, FileSystem, Console } {
  let file = await hdf5.inspect_file(path)?
  for d in file.datasets {
    println(d.path + " " + d.shape.to_string() + " " + d.unsupported)
  }
  let x = await hdf5.read_dataset(path, "/run/positions")?
  println(x.at([0, 0, 2])?)
  if let Some(units) = x.attribute("units") { println(units.text()) }
  Ok(())
}
```

`values` は行優先の `Array[F64]` です。整数のデータセットでは、丸めのない値を `integers` からも読めます。文字列は `texts` に入ります。

- **読めるもの** 8〜64 ビットの整数、16・32・64 ビットの浮動小数点（両方のバイト順）、固定長・可変長の UTF-8 文字列。連続、コンパクト、チャンクの各配置と、gzip・shuffle・fletcher32 のフィルター。h5py の既定の形式と `libver="latest"` の両方に対応します。
- **一覧だけのもの** 複合型、参照、可変長の数値列、lzf・szip・Blosc・Zstandard などの圧縮、仮想データセット、外部ファイル。`unsupported` に理由が入り、読もうとすると同じ理由の `Err` になります。ソフトリンクと外部リンクは `links` に並び、たどりません。
- **上限** ファイルは 16 MiB、1 つのデータセットは 1,048,576 要素・8 MiB です。

書き込みにはまだ対応していません。等間隔の信号を h5py で保存する方法は[時系列のガイド](../timeseries/)にあります。対応範囲の全体は [ADR 0379](https://github.com/ks250206/shiki-lang/blob/main/specification/0379-hdf5-pure-rust-reader.md) にまとめています。

## 配列の形式を選ぶ

| 用途 | 形式 | 理由 |
| --- | --- | --- |
| 測定装置や計算プログラムが出力した `.h5` を読む | HDF5 | 階層と属性をそのまま読めます。Shiki からは書けません |
| 1 つのファイルで受け渡す、次元名や CF の単位を付ける | NetCDF classic | 読み書きの両方に対応し、`units` から `Quantity` に変換できます。圧縮はありません |
| 圧縮する、あとから一部だけを書き換える | Zarr | チャンクごとに別のファイルになり、読み書きの両方に対応します |

NetCDF-4 のファイルの中身は HDF5 なので、`std.netcdf` ではなく `std.hdf5` で読みます。変数と次元は、どちらもデータセットとして見えます。

## MessagePack と Protocol Buffers

`std.msgpack` はすべての型と拡張型を扱い、整数を最も短い形で書きます。`std.protobuf` はワイヤー形式の読み書きに加え、`.proto` のメッセージ定義から型付きの値に変換します。

```shiki
import std.msgpack as mp
import std.protobuf as pb

fn main() -> Result[Unit, String] effects { Console } {
  let packed = mp.encode(mp.Dict([(mp.Str("id"), mp.Int(7)), (mp.Str("ok"), mp.Bool(true))]))?
  println(packed)
  println(mp.decode(packed)?.get("id"))

  let schema = pb.parse_proto("syntax = \"proto3\"; message Reading { int64 id = 1; double volts = 2; repeated sint32 deltas = 3; }")?
  let msg = pb.VMessage("Reading", [("id", pb.VInt(150)), ("volts", pb.VFloat(3.7)), ("deltas", pb.VList([pb.VInt(-1), pb.VInt(2)]))])
  let wire = pb.encode_message(schema, msg)?
  println(wire)
  println(pb.decode_message(schema, "Reading", wire)?.get("deltas"))
  Ok(())
}
```

```text title="実行結果"
[130, 162, 105, 100, 7, 162, 111, 107, 195]
Some(Int(7))
[8, 150, 1, 17, 154, 153, 153, 153, 153, 153, 13, 64, 26, 2, 1, 4]
Some(VList([VInt(-1), VInt(2)]))
```

どちらも入れ子の深さ、宣言された長さ、要素数を割り当ての前に検査します。uint64 の 2⁶³ 以上の値は、ビットを保った負の `Int` になります。

`Bytes` を扱うときは、`pb.encode_fields_bytes`・`pb.decode_fields_bytes`・`pb.encode_message_bytes`・`pb.decode_message_bytes`・`pb.bytes_field` と、`std.binary` の `reader_bytes`・`to_cbor_bytes`・`from_cbor_bytes` を使います。結果は `Array[Int]` の関数と同じです。`mp.object([("id", mp.Int(7))])` は文字列のキーを持つ `Dict` を作ります。`std.serde` の `Object` に当たる値です。

## 地図投影

`std.geo` は WGS 84・GRS80 楕円体の上で、UTM、Web メルカトル、横メルカトル、ランベルト正角円錐、アルベルス正積円錐を順変換・逆変換します。`geo.epsg` は 4326、3857、3395、UTM（32601〜32660、32701〜32760）、平面直角座標系（6669〜6687）、2154、3112、5070、3005 を返します。横メルカトルは PROJ と同じ 6 次の Krüger 級数で、PROJ との差は 1 mm 未満です。

```shiki
import std.geo

fn main() -> Result[Unit, String] effects { Console } {
  let tokyo = geo.lat_lon(35.6812, 139.7671)?
  let utm = geo.utm_for(tokyo)?
  let xy = geo.project(utm, tokyo)?
  println(utm.name)
  println(xy.easting.to_fixed(3).unwrap_or(""))
  println(xy.northing.to_fixed(3).unwrap_or(""))
  let plane = geo.project(geo.epsg(6677)?, tokyo)?
  println(geo.epsg(6677)?.name)
  println((plane.easting.to_fixed(3).unwrap_or(""), plane.northing.to_fixed(3).unwrap_or("")))
  let back = geo.unproject(utm, xy)?
  println((back.lat.to_fixed(9).unwrap_or(""), back.lon.to_fixed(9).unwrap_or("")))
  Ok(())
}
```

```text title="実行結果"
WGS 84 / UTM zone 54N
388433.375
3949290.014
JGD2011 / Japan Plane Rectangular CS IX
("-5995.185", "-35367.230")
("35.681200000", "139.767100000")
```

測地系の変換は行いません。JGD2011 や NAD83 の座標は、それぞれの楕円体の上の値として扱います。

## ファイルとして読み書きする

パスを受け取る関数は `FileSystem` 効果を宣言し、ポリシーで許可したディレクトリの中だけを読み書きします。

```shiki
import std.tiff
import std.netcdf as nc
import std.zarr

async fn summarize(stack: String, weather: String, grid: String) -> Result[String, String] effects { Async, FileSystem } {
  let pages = await tiff.read(stack)?
  let ds = await nc.read(weather)?
  let wind = await zarr.read_dir(grid)?
  Ok(pages.len().to_string() + " frames, " + ds.variable_names().len().to_string() + " variables, " + wind.values.len().to_string() + " cells")
}
```

ポリシーの例：

```json
{"read_root": "data"}
```
