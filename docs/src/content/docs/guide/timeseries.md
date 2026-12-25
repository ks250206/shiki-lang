---
title: 時系列の整列と信号の平滑化
description: 欠損を含む電圧の測定値を校正し、別の記録と時刻を合わせて差を求めます。HDF5 に保存して読み戻す手順も紹介します。
---

## 10 ミリ秒ごとの電圧を読む

センサーが 10 ミリ秒ごとに値を返すとします。3 回目だけ測定に失敗しました。ここで配列の 3 番目を削ると、4 回目の測定を本来より 10 ミリ秒早い時刻に割り当ててしまいます。`None` を入れて、標本の時刻を残しましょう。

```shiki title="examples/timeseries.shiki"
import std.signal as signal
import std.time as time

fn main() -> Result[Unit, String] effects { Console } {
  let start = time.parse("2026-01-01T00:00:00Z")?
  let period = time.Duration { millis: 10 }
  let c = signal.Calibration { gain: 0.5, offset: -1.0 }
  let x = signal.sampled(start, period, [Some(2.0), Some(6.0), None, Some(10.0)], "mV", c)?
  let y = signal.smooth(x, 0.5)?
  println(signal.calibrated(y)?)
  let t = x.series.timestamps
  let sparse = signal.series([t[0], t[3]], [Some(4.0), Some(8.0)], "mV", c)?
  let reference = signal.regular(signal.align(sparse, t)?, period)?
  println(signal.subtract(x, reference)?.series.values)
  Ok(())
}
```

```text title="実行結果"
[Some(0), Some(1), None, Some(4)]
[Some(-1), None, None, Some(1)]
```

`sampled` は開始時刻と周期から各標本の時刻を作ります。`x.series.values` に入るのはセンサーの生の値です。`calibrated` は各値に `gain` を掛けて `offset` を足します。最初の測定値 2 は `2 × 0.5 − 1 = 0` mV です。`Some(0)` は測定できたゼロを表します。

`smooth(x, 0.5)` は直前の平滑値と今回の測定値を半分ずつ混ぜます。係数を 1 に近づけるほど新しい値の影響が強くなります。欠損があればそこで計算を区切り、次の値から再開します。したがって最後の平滑値は 4 mV です。

## 基準の記録と時刻を合わせる

基準の電圧は最初と最後の 2 回だけ記録されています。`series` で時刻を明示し、`align(sparse, t)` で測定側と同じ時刻を並べます。照合には [UTC のミリ秒](../daylight/) を使います。完全に一致する時刻にだけ値を入れ、相手のいない点は欠損にします。

| 開始からの時間 | 測定値 (mV) | 平滑値 (mV) | 基準値 (mV) | 測定値 − 基準値 (mV) |
| --- | --- | --- | --- | --- |
| 0 ms | 0 | 0 | 1 | −1 |
| 10 ms | 2 | 1 | 欠損 | 欠損 |
| 20 ms | 欠損 | 欠損 | 欠損 | 欠損 |
| 30 ms | 4 | 4 | 3 | 1 |

`regular` は隣り合う時刻の差がすべて指定した周期に等しいことを確かめます。`subtract` は両方の校正を適用してから差を求めます。周期、時刻の列、単位の文字列のいずれかが違うと `Err` を返します。たとえば `"V"` と `"mV"` を比べるときは、先に校正係数と単位をそろえてください。

## 測定波形からピークを取り出す

ここからは欠損を含まない `Array[F64]` を使います。時間を秒、電流を mA として、傾いた背景にガウス型のピークを重ねます。波形の両端を結ぶ直線を差し引き、平滑化してから位置、幅、電荷を求めます。

```shiki
import std.signal as sig
import std.numeric as num

fn main() -> Result[Unit, String] effects { Console } {
  let x = (0..<121).map(fn(i: Int) { (i - 60).to_f64() * 0.1 }).collect()
  let y = x.iter().map(fn(t: F64) {
    0.5 + 0.1 * t + 3.0 * (-0.5 * t * t).exp()
  }).collect()
  let corrected = sig.subtract_linear_baseline(x, y, 0, 120)?
  let smoothed = sig.savitzky_golay(corrected, 9, 3, 0, 0.1)?
  let peaks = sig.find_peaks(smoothed, 1.0, 10.0, 2.0)?
  let p = peaks.get(0).ok_or("peak not found")?
  println(x[p.index])
  println((p.width * 0.1).to_fixed(2).unwrap_or("?"))
  let area = num.trapezoid(x, smoothed)?
  println(area.to_fixed(2).unwrap_or("?"))
  Ok(())
}
```

```text title="実行結果"
0
2.36
7.52
```

ピーク位置は 0 秒、幅は約 2.36 秒、測定区間全体の積分は約 7.52 mC です。複数のピークから 1 つの面積を求める場合は、対象の区間を切り出してから[台形積分](../numerics/)に渡します。

同型の数値引数が並ぶ `savitzky_golay` と `find_peaks` には、ADR 0067 に沿った名前付き設定構造体を使う `sig.savitzky_golay_with(corrected, sig.SavitzkyGolayOptions { window: 9, degree: 3, order: 0, step: 0.1 })?` と `sig.find_peaks_with(smoothed, sig.PeakOptions { min_height: 1.0, min_width: 10.0, min_prominence: 2.0 })?` を推奨します。

### ベースラインを決める

`subtract_linear_baseline(x, y, left, right)` は指定した添字の 2 点を通る直線を引きます。背景が曲がっている場合は `subtract_baseline(x, y, anchors, degree)` で、ピークを除いた点の添字を昇順に指定します。例えば `anchors = [0, 1, 2, 118, 119, 120]`、`degree = 2` なら両端の 6 点に二次式を最小二乗で当てはめ、全点から差し引きます。次数は 0〜8 で、異なる座標が次数より多く必要です。

### 平滑化と微分を選ぶ

`savitzky_golay(y, window, degree, order, step)` は等間隔の標本に局所多項式を当てはめます。窓幅は 3〜255 の奇数で標本数以下、次数は 0〜8 で窓幅未満です。`order` は 0 なら平滑化、1 から次数までならその階数の微分です。`step` には正の標本間隔を与えます。例の `order` を 1 にすると mA/s 単位の微分が得られます。端では窓全体が収まる位置にずらし、端点を含む元の座標で評価します。

### 高さとプロミネンスで選ぶ

`find_peaks(y, min_height, min_width, min_prominence)` の 3 条件はすべて下限を含みます。プロミネンスは、左右それぞれでより高い山か配列端までの最低点を探し、そのうち高い側から頂点までの高さです。幅は頂点からプロミネンスの半分だけ下がった位置で、左右の交点 `left`、`right` を線形補間して求めます。`width` は標本間隔の個数なので、秒に直すには標本間隔を掛けます。

戻り値は添字順の `Array[Peak]` です。各要素は `index`、`height`、`prominence`、`width`、`left`、`right` を持ちます。端点はピークに数えません。平らな頂上は中央の 1 点、偶数個なら左の中央を選びます。負方向のピークは信号の符号を反転してから探します。信号の長さは 1〜65,536、すべての標本としきい値は有限で、幅とプロミネンスの下限は 0 以上です。

## HDF5 に保存して読み戻す

一般の HDF5 ファイルを読むだけなら、Python は不要です。[科学データの形式](../scientific-formats/#hdf5-を読む)を参照してください。ここでは、等間隔の信号を h5py で書き込みます。

`std.hdf5` はネイティブ CLI で `scripts/hdf5.py` を起動し、h5py を使って等間隔の `Signal[F64]` を保存します。`examples/hdf5.shiki` は単位に `µV` を使い、読み戻した信号と元の信号が等しいことを検査します。

リポジトリ直下で次のコマンドを実行します。専用のディレクトリを作り、書き込みと読み込みに使う 2 つのコマンドを引数まで指定して許可します。

```sh
python3 -m venv .venv
.venv/bin/python -m pip install numpy==2.3.5 h5py==3.15.1
cargo build --locked -p shiki-cli
root="$PWD"
work="$(mktemp -d)"
python="$root/.venv/bin/python"
script="$root/scripts/hdf5.py"
"$python" - "$work/policy.json" "$script" <<'PY'
import json, sys
command = [sys.executable, "-I", sys.argv[2]]
calls = [["write", "signal.json", "signal.h5"], ["read", "signal.h5"]]
with open(sys.argv[1], "x") as f:
    json.dump({"files": {"root": ".", "allow": ["create"]}, "processes": [command + c for c in calls]}, f)
PY
(
  cd "$work" &&
  "$root/target/debug/shiki" run "$root/examples/hdf5.shiki" \
    --policy policy.json -- "$python" "$script"
)
```

出力は `[Some(0), Some(2), None, Some(4)]` です。`$work` に `signal.h5` と受け渡し用の `signal.json` が残ります。どちらも新規作成専用です。次の手順で HDF5 の中身を直接確認できます。

```sh
"$python" -I - "$work/signal.h5" <<'PY'
import h5py, sys
with h5py.File(sys.argv[1]) as f:
    print(f.attrs["period_ms"], f.attrs["unit"])
    print(f["values"][:].tolist())
    print(f["valid"][:].tolist())
PY
```

周期は 10、単位は µV です。`values` は生の値 `[2.0, 6.0, 0.0, 10.0]`、`valid` は `[1, 1, 0, 1]` です。3 番目は有効フラグが 0 なので欠損と分かります。

扱えるのはこの形式の小さな信号です。HDF5 は 4 MiB、受け渡す JSON は 64 KiB が上限です。作業ディレクトリと `files` の `root` を一致させてください。Python は OS の利用者権限で動き、[Shiki のファイル権限](../files/) の外にあるファイルにもアクセスできます。信頼できる実行環境、スクリプト、ファイルだけを指定してください。
