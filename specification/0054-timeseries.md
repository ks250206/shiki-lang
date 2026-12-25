# ADR 0054 — 時系列の整列、信号処理と HDF5

採用。v1.40 開発版で言語仕様 §8.4 の時系列を [標準モジュール](0026-standard-modules.md) として実装する。[ガイド](../docs/src/content/docs/guide/timeseries.md) に測定例と実行手順を示す。

## 時刻と欠損

`std.signal.TimeSeries[T]` は `timestamps: Array[time.Timestamp]`、`values: Array[Option[T]]`、`unit: String`、`calibration: Calibration` を持つ。`Signal[T]` はこの時系列 `series` と標本周期 `period: time.Duration` を持つ。時刻と周期には [std.time](0027-data-time.md) を使う。すべての検査・演算は `Result` で失敗を伝える。

- `series(timestamps, values, unit, calibration)` は 1〜65,536 点を受け取り、時刻数と標本数の一致を要求する。UTC の Unix ミリ秒で厳密に昇順とし、重複、順序の逆転、`time.from_millis` の範囲外を拒否する。間隔は不均一でもよい。`None` はその時刻に測定値が欠けていることを示す。
- `align(series, timestamps)` は同じ規則を満たす時刻列へ整列する。両方の列を先頭から進め、UTC ミリ秒が等しい標本だけを対応させる。結果は指定した時刻の順で、元の列にない時刻と元から欠損した標本をどちらも `None` とする。指定されなかった時刻は捨てる。補間、最近傍への丸め、前の値による補完は行わない。単位と校正を保つ。
- 単位は校正後の値のラベル。UTF-8 で 80 バイト以下、空文字列、空白だけの文字列、NUL を含む文字列を拒否する。校正は有限の `gain: F64` と `offset: F64`。利得 0 を拒否し、負の利得を許す。単位の次元推論や換算は行わない。

## 等間隔の信号

時系列の構築と整列は総称型を使い、以下の演算と保存は `Signal[F64]` を対象とする。

1. `regular(series, period)` は正の整数ミリ秒の周期を要求する。隣接するすべての時刻差が指定周期に等しいことを検査する。1 点の信号も陽に周期を指定する。有効な標本は生の値と校正後の値がともに有限でなければならない。構造体のリテラルで作られた入力にも各演算で同じ検査を行う。
2. `sampled(start, period, values, unit, calibration)` は時刻を `start + i × period` から作る。標本数、周期、最終標本までの経過時間と最終時刻のオーバーフローを検査し、`regular` と同じ規則を適用する。
3. `calibrated(signal)` は有効な各標本について `raw × gain + offset` をこの順に F64 で計算し、`Array[Option[F64]]` を返す。元の信号には生の値を残し、欠損を保つ。
4. `subtract(a, b)` は周期、時刻列、単位の文字列の完全一致を要求する。両方の値を個別に校正してから引き、片方でも欠ければ結果を欠損とする。結果は同じ周期、時刻、単位で、利得 1、オフセット 0。非有限の結果はエラー。
5. `smooth(x, alpha)` は `0 < alpha ≤ 1` の有限係数で生の値を指数平滑し、周期、時刻、単位と校正を保つ。連続する有効標本の先頭はそのまま用いる。後続では前の平滑値を `p`、今回の生の値を `r` とし、`p + alpha × (r − p)` で更新する。符号が異なるときは差のオーバーフローを避けるため `(1 − alpha) × p + alpha × r` を使う。係数 1 は入力を保つ。欠損の位置には `None` を残し、次の有効標本から再開する。

## HDF5 の交換形式

一般の HDF5 ファイルは、Python を使わない `inspect` と `decode` で読める（[ADR 0379](0379-hdf5-pure-rust-reader.md)）。以下は 1 信号を h5py で読み書きする形式を定める。

`std.hdf5` は [h5py 用の変換スクリプト](../scripts/hdf5.py) で 1 ファイルあたり 1 信号を読み書きする。版 1 のルートに置く 3 つのデータセットは同じ長さの 1 次元配列とし、数値はリトルエンディアンで保存する。

| データセット | HDF5 の型 | 意味 |
| --- | --- | --- |
| `timestamps_ms` | 符号付き 64 ビット整数 | UTC の Unix ミリ秒 |
| `values` | IEEE 754 binary64 | 生の値。欠損位置には 0 を置く |
| `valid` | 符号なし 8 ビット整数 | 1 は有効、0 は欠損。他の値は拒否 |

ルート属性はすべてスカラー。符号付き 64 ビット整数の `shiki_signal` は形式の版 1、同型の `period_ms` は周期。可変長 UTF-8 文字列の `unit` は単位。binary64 の `gain` と `offset` は校正係数。未定義のルート項目や属性は拒否する。データセットは同一ファイル内の連続配置、ハードリンクで、フィルターを使わない。外部ストレージ、外部・ソフトリンク、仮想データセット、チャンク配置は受け付けない。

`read(bridge, source)` は変換結果を型付き JSON として復号し、`regular` の規則で再検査する。`write(bridge, signal, staging, target)` は検査後に JSON を新規作成し、HDF5 へ変換する。HDF5 は 4 MiB 以下、受け渡す JSON は書き込みと読み込みの両方向で 64 KiB 以下とする。この上限により、標本数が範囲内でもファイル変換が失敗する場合がある。

## 実行環境と検証

[Arrow と Parquet](0044-data-science.md) と同様に、変換はネイティブのインタプリタで行う。読み込みに `Async, Process`、書き込みに加えて `FileSystem` が必要。`Bridge` に Python の絶対パスとスクリプトのパスを渡し、`Process.run` で `-I` を含む全引数を許可リストと照合する。シェルを経由しない。作業ディレクトリと `create_root` を一致させる。JSON と出力先は新規作成のみで、失敗時も一時ファイルを自動削除しない。

Python は OS の利用者権限で動く。Shiki のファイル権限やサイズ検査は外部プロセスのファイル操作や内部のメモリ確保を制限しない。信頼できる実行環境、スクリプトと小さな入力ファイルに限る。

[時系列試験](../crates/shiki-interpreter/tests/timeseries.rs) は時差を含む時刻、整列、欠損、校正、平滑化、単位・周期の不一致、非有限値とオーバーフローを検査する。[CLI 試験](../crates/shiki-cli/tests/hdf5.rs) はコマンドの許可、実ファイルの往復、h5py で独立に作ったファイルの取り込み、不正な形式と上書きの拒否を確認する。後者はガイドの仮想環境を使う。

```sh
cargo test --locked -p shiki-interpreter --test suite timeseries::
cargo test --locked -p shiki-interpreter --test guide
SHIKI_PYTHON="$PWD/.venv/bin/python" cargo test --locked -p shiki-cli --test hdf5 -- --include-ignored
```
