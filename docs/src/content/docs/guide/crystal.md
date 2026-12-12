---
title: 結晶構造と回折
description: std.crystal で CIF を読み、空間群の対称操作で単位胞の原子を展開して、原子間距離、反射の位置と多重度、構造因子、粉末回折の強度を求めます。
---

`std.crystal` は結晶構造を扱います。格子と d 間隔は `std.spectroscopy` の `Lattice`・`d_spacing` を使います。関数はすべて純粋で、CIF ファイルの読み込みは呼び出し側が行います。

## CIF を読む

`crystal.from_cif(text)` は最初のデータブロックから次の項目を読みます。

- 格子定数（`_cell_length_*`、`_cell_angle_*`）
- `_atom_site_*` のループ（ラベル、元素、分率座標、占有率、`B` または `U`）
- 対称操作

`5.6402(1)` のような値は、標準不確かさを除いた値を使います。不確かさが必要なら `crystal.parse_measurement(text)` で値と不確かさに分けます。

対称操作は `_space_group_symop_operation_xyz`（または旧名の `_symmetry_equiv_pos_as_xyz`）の一覧を使います。一覧がない場合は、H-M 記号か国際表の番号から標準設定を引きます。標準設定は原点選択 2、R 格子は六方晶軸です。`crystal.space_group("P 21/c")` は 230 群の一般位置を返し、未知の記号には `None` を返します。

```shiki
import std.crystal

// 岩塩型 NaCl。対称操作の一覧がない CIF なので、空間群の記号から標準設定の操作を使います。
fn rock_salt() -> Result[crystal.Structure, String] {
  crystal.from_cif("data_NaCl\n_cell_length_a 5.6402(1)\n_cell_length_b 5.6402(1)\n_cell_length_c 5.6402(1)\n_cell_angle_alpha 90\n_cell_angle_beta 90\n_cell_angle_gamma 90\n_symmetry_space_group_name_H-M 'F m -3 m'\nloop_\n_atom_site_label\n_atom_site_type_symbol\n_atom_site_fract_x\n_atom_site_fract_y\n_atom_site_fract_z\n_atom_site_B_iso_or_equiv\nNa1 Na+ 0 0 0 1.6\nCl1 Cl- 0.5 0.5 0.5 1.2\n")
}

fn main() -> Result[Unit, String] effects { Console } {
  let s = rock_salt()?
  println(s.formula() + "、" + s.operations.len().to_string() + " 個の対称操作")
  let near = crystal.neighbors(s, "Na1", 3.0)?
  println("Na の最近接: " + near.len().to_string() + " 個の " + near[0].element + "、" + near[0].distance.to_fixed(3).unwrap_or("?") + " Å")
  let options = crystal.DiffractionOptions { wavelength: 1.5406, max_two_theta: 60.0 }
  for p in crystal.pattern(s, options)? {
    let r = p.reflection
    println("(" + r.h.to_string() + r.k.to_string() + r.l.to_string() + ") 2θ = " + r.two_theta.to_fixed(2).unwrap_or("?") + "°, 強度 " + p.intensity.to_fixed(1).unwrap_or("?"))
  }
  Ok(())
}
```

```text title="実行結果"
Cl4Na4、192 個の対称操作
Na の最近接: 6 個の Cl、2.820 Å
(111) 2θ = 27.37°, 強度 8.7
(200) 2θ = 31.70°, 強度 100.0
(220) 2θ = 45.45°, 強度 60.4
(311) 2θ = 53.87°, 強度 2.1
(222) 2θ = 56.47°, 強度 17.9
```

## 原子と距離

- `crystal.expand(s, crystal.expand_options())` は、各サイトにすべての対称操作を適用します。重複を除いた単位胞内の原子を返します。重複とみなす距離の許容誤差は 0.01 Å です。
- `s.formula()` は単位胞の組成を Hill 順で返し、`s.volume()` は体積を返します。
- `s.to_cartesian(p)` は分率座標を Å 単位に直します。a 軸を x、b 軸を xy 面に置きます。
- `crystal.neighbors(s, label, cutoff)` は、周期境界を含めてカットオフ（12 Å まで）以内の原子を近い順に返します。座標は指定したサイトと同じ周期像を基準にします。

対称操作は `crystal.parse_operation("-y, x-y, z+1/3")` で作れます。`op.apply(p)` で座標に適用し、`op.compose(other)?` で合成し、`op.to_xyz()` で文字列に戻します。回転行列の成分が `-4..=4` の範囲を超えると、合成は `Err` を返します。

## 反射と強度

- `crystal.reflections(s, options)` は 2θ の上限までの反射を、等価な hkl をまとめて返します。各反射には d、2θ、多重度（Friedel 対を含む）が付きます。空間群の消滅則で消える反射は含みません。
- 特殊位置による消滅は残るため、構造因子が 0 になります（例：ダイヤモンド型 Si の (222)）。`crystal.pattern` は、最強線の 10⁻⁶ 未満の反射を除きます。
- `crystal.structure_factor(s, h, k, l)` は複素数の構造因子 `Amplitude` を返し、`intensity()` は |F|² を返します。
- 原子散乱因子は、Waasmaier & Kirfel (1995) の中性原子の係数（H〜U）を使います。`crystal.scattering_factor(element, s)` で値を確認できます。
- `crystal.pattern` の強度は「多重度 × |F|² × Lorentz 偏光因子」で、最強線を 100 とします。選択配向と吸収は含みません。
