---
title: XPS スペクトル解析
description: std.xps で VAMAS や CSV のスペクトルを読み、Shirley・Tougaard 背景を引いてダブレットを当てはめ、相対感度係数で組成を求めます。
---

`std.xps` は X 線光電子分光（XPS）のスペクトルを結合エネルギー軸で扱います。関数はすべて純粋で、ファイルの読み込みは呼び出し側が行います。

## スペクトルを作る

`xps.Spectrum.try_from(energy, counts, label)` は、結合エネルギー（eV、増加または減少の一方向）と同じ長さの有限なカウントを検査します。帯電補正は `s.shift(delta)`、範囲の切り出しは `s.crop(low, high)` です。

テキストからは `xps.from_csv(text)` と `xps.from_vamas(text)` で読み込みます。VAMAS（ISO 14976）は NORM・SDP モードの REGULAR 走査に対応し、運動エネルギーで記録されたブロックは「励起エネルギー − 運動エネルギー − 分光器の仕事関数」で結合エネルギーに換算します。ブロックの検索は `xps.find(spectra, "C 1s")` で、見つからなければ `None` です。

```shiki
import std.xps

async fn load(path: String) -> Result[Array[xps.Spectrum], String] effects { Async, FileSystem } {
  let text = (await Fs.read_text(path))?
  xps.from_vamas(text)
}
```

## 背景を引いてピークを当てはめる

背景はスペクトルと同じ長さの配列で返ります。

- `xps.shirley(s, xps.shirley_options())`：反復 Shirley 背景（反復上限と収束判定は `ShirleyOptions`）
- `xps.tougaard(s, xps.tougaard_options())`：Tougaard の普遍断面積（`b` 2866 eV²、`c` 1643 eV²）。`match_end` を `true` にすると（`xps.TougaardOptions { match_end: true, ..xps.tougaard_options() }`）、高結合エネルギー側の端に合うよう `b` を調整します。4096 点まで
- `xps.linear_background(s)`：両端を結ぶ直線

ピークは `Component`（中心、FWHM、面積、形状）で初期値を与えます。形状は `Sum(eta)`（擬 Voigt）、`Product(m)`（Gaussian–Lorentzian 積）、`Tail(alpha)`（Doniach–Šunjić、高結合エネルギー側に裾を引く）です。スピン軌道分裂は `xps.p_doublet`・`d_doublet`・`f_doublet` が面積比 2:1・3:2・4:3、分裂幅固定の `Doublet` を作ります。分裂幅や面積比を当てはめるには `vary_splitting`・`vary_ratio` を `true` にします。

```shiki
import std.xps
import std.spectroscopy as sp

// 合成データ：Si 2p（2p3/2 99.4 eV、分裂 0.6 eV、面積比 2:1）と Shirley 型の段差。
fn measured() -> Result[xps.Spectrum, String] {
  let energy = (0..<161).map(fn(i: Int) { 104.0 - 0.05 * i.to_f64() }).collect()
  let line = fn(e: F64, height: F64, center: F64) { sp.gaussian(e, height, center, 0.8).unwrap_or(0.0) }
  let peaks = energy.iter().map(fn(e: F64) { line(e, 400.0, 99.4) + line(e, 200.0, 100.0) }).collect()
  let counts = (0..<161).map(fn(i: Int) { peaks[i] + 40.0 + if energy[i] > 99.7 { 20.0 } else { 0.0 } }).collect()
  xps.Spectrum.try_from(energy, counts, "Si 2p")
}

fn main() -> Result[Unit, String] effects { Console } {
  let s = measured()?
  let background = xps.shirley(s, xps.shirley_options())?
  let guess = xps.Component { center: 99.2, fwhm: 1.0, area: 300.0, shape: xps.Product(0.0) }
  let result = xps.fit(s, background, [xps.Pair(xps.p_doublet(guess, 0.6))], xps.fit_options())?
  let peak = result.peaks[0]
  println("2p3/2: " + peak.center.value.to_fixed(2).unwrap_or("?") + " eV, FWHM " + peak.fwhm.value.to_fixed(2).unwrap_or("?") + " eV")
  println("R^2 > 0.99: " + (result.r_squared > 0.99).to_string())
  let fractions = xps.quantify([xps.Intensity { area: 1.5 * peak.area.value, sensitivity: 0.82 }, xps.Intensity { area: 900.0, sensitivity: 2.93 }])?
  println(fractions.iter().map(fn(f: F64) { f.to_fixed(2).unwrap_or("?") }).collect())
  Ok(())
}
```

```text title="実行結果"
2p3/2: 99.40 eV, FWHM 0.81 eV
R^2 > 0.99: true
["0.67", "0.33"]
```

`xps.fit` の結果には、各ピークの値と標準誤差（固定したパラメーターは 0）、当てはめた範囲の背景、線ごとの曲線、包絡線、残差が入ります。`FitOptions` の `range` で範囲を絞り、`link_fwhm` ですべてのピークの FWHM をそろえます。`xps.plot_fit(s, result)` は結合エネルギーを右に向かって減少させた SVG を返します。

## 組成を求める

`xps.quantify` は面積を相対感度係数で割り、合計 1 の原子比を入力順に返します。上の例ではダブレットの両線を含めるため、主線の面積を 1.5 倍しています。
