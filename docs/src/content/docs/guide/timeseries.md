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

## HDF5 に保存して読み戻す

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
    json.dump({"create_root": ".", "processes": [command + c for c in calls]}, f)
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

扱えるのはこの形式の小さな信号です。HDF5 は 4 MiB、受け渡す JSON は 64 KiB が上限です。作業ディレクトリと `create_root` を一致させてください。Python は OS の利用者権限で動き、[Shiki のファイル権限](../files/) の外にあるファイルにもアクセスできます。信頼できる実行環境、スクリプト、ファイルだけを指定してください。
