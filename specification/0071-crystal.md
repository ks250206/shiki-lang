# 0071 — std.crystal：結晶構造、対称操作と回折

提案。CIF から結晶構造を読み、空間群の対称操作で単位胞内の全原子を展開して、原子間距離・回折ピーク位置・構造因子を計算する。リートベルト解析の土台とする。

## 範囲

- 格子：`Cell { a, b, c, alpha, beta, gamma }`（Å と度）。`crystal.volume`、分率座標とデカルト座標の変換行列、逆格子、`crystal.d_spacing(cell, h, k, l)`。
- 対称操作：`Operation` は 3×3 の整数行列と分率の並進。`crystal.parse_operation("-y, x-y, z+1/3")` で CIF の文字列を読み、`crystal.space_group(symbol)` で国際表の 230 群（標準設定）の一般位置を返す。CIF に対称操作がある場合はそれを優先する。
- CIF：`crystal.from_cif(text)` は最初のデータブロックから格子、`_atom_site_*` のループ（ラベル、元素、分率座標、占有率、等方性原子変位）、対称操作（`_space_group_symop_operation_xyz` と旧名 `_symmetry_equiv_pos_as_xyz`）を読む。標準不確かさ `5.4321(3)` は値と不確かさに分け、引用符付きの値とセミコロンで囲んだ複数行の値を扱う。
- 展開：`crystal.expand(structure, tolerance)` は対称操作を適用して単位胞内の等価位置を重複なく列挙する（周期境界で距離を比較）。
- 距離：`crystal.neighbors(structure, site, cutoff)` は周期境界を考慮した近接原子と距離。
- 回折：`crystal.reflections(cell, group, wavelength, two_theta_max)` は消滅則を満たす hkl と多重度、2θ。`crystal.structure_factor(structure, h, k, l, wavelength)` は International Tables Vol. C の 4 ガウス＋定数の原子散乱因子（中性原子、H〜U）と等方性の Debye–Waller 因子を使う。`crystal.pattern` は Lorentz 偏光因子を含めた強度の列を返す。
- 規約は ADR 0067 に従う（データを先頭の引数に、設定は構造体に、失敗は `Result`）。

## 検証

NaCl、Si（ダイヤモンド型、消滅則）、LiCoO₂（R-3m、六方晶設定）で、展開後の原子数、最近接距離（例：LiCoO₂ の Co–O ≈ 1.92 Å）、d 間隔、構造因子を独立計算（pymatgen など）と照合する。対称操作の文字列の構文エラー、占有率の扱い、230 群すべての位数を検査する。
