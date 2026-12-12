# 0071 — std.crystal：結晶構造、対称操作と回折

採用。CIF から結晶構造を読み、空間群の対称操作で単位胞内の全原子を展開して、原子間距離・回折ピークの位置・構造因子を計算する。リートベルト解析の土台とする。

格子と d 間隔は `std.spectroscopy`（#101）の `Lattice`・`d_spacing`・`bragg_two_theta`・`generate_hkl` を再利用する。`std.crystal` は対称操作、CIF、原子位置の展開、構造因子、消滅則を扱う。

## API（ADR 0067 に準拠）

- 値の型：`Operation`（3×3 の整数行列と分率の並進）、`Site`（ラベル、元素、分率座標、占有率、等方性原子変位 B）、`Structure`（`spectroscopy.Lattice`、サイト、対称操作、空間群の記号）。座標は `Vec3 { x, y, z }`。対称操作の並進は [0, 1) に還元して保持する。不変条件は `invariant` で表し、構築は `try_from` の `Result` で行う（例：占有率は 0〜1、座標は有限）。
- 値に固有の操作は `impl` のメソッドにする：`op.apply(position)`、`op.compose(other)?`、`structure.volume()`、`structure.to_cartesian(position)`、`structure.formula()`。回転行列の成分が `-4..=4` の範囲を超えると、合成は `Err` を返す。
- 外部表現からの復元はモジュール関数：`crystal.from_cif(text) -> Result[Structure, String]`。最初のデータブロックから格子、`_atom_site_*` のループ、対称操作（`_space_group_symop_operation_xyz` と旧名 `_symmetry_equiv_pos_as_xyz`）を読む。`5.4321(3)` のような標準不確かさは値と不確かさに分け、引用符付きの値とセミコロンで囲んだ複数行の値を扱う。`crystal.parse_operation("-y, x-y, z+1/3") -> Result[Operation, String]`、`op.to_xyz()` はその逆。不確かさは `crystal.parse_measurement(text) -> Option[Measurement]` で値と不確かさに分ける（`Structure` には値だけを保持する）。
- 空間群：`crystal.space_group(symbol) -> Option[Array[Operation]]`（国際表の 230 群、標準設定の一般位置。未知の記号は `None`）。番号、短縮記号、完全記号（空白や `_`、`:H` などの接尾辞は無視）で引ける。2 つの原点がある群は原点選択 2、R 群は六方晶軸を標準設定とする。表は spglib 2.8 から生成した生成元を持ち、呼び出し時に群を閉じる。CIF に対称操作がある場合はそれを優先する。
- 複数の入力から解く操作はモジュール関数で、対象データを先頭に置く：`crystal.expand(structure, options)`（等価位置を重複なく列挙。距離の許容誤差は `ExpandOptions`）、`crystal.neighbors(structure, label, cutoff)`（周期境界を考慮した近接原子と距離。cutoff は 12 Å まで）、`crystal.reflections(structure, options)`（`spectroscopy.generate_hkl` に空間群の消滅則と多重度を加える。波長・2θ 上限は `DiffractionOptions`）、`crystal.structure_factor(structure, h, k, l)`（s = 1/(2d) だけで決まるため波長は取らない。h・k・l は `spectroscopy.d_spacing` と同じ慣用の順序）、`crystal.pattern(structure, options)`（多重度 × |F|² × Lorentz 偏光因子を最強線 100 で規格化。最強線の 10⁻⁶ 未満は除く）。反射の列挙は `spectroscopy.generate_hkl` の指数上限 12 では足りない格子があるため、`d_spacing` と `bragg_two_theta` を使って |h| ≤ a/d_min の範囲を列挙する。消滅則は一般位置の操作（hR = h かつ h·t が整数でない）から判定し、特殊位置による消滅は構造因子 0 として残す。
- 原子散乱因子は Waasmaier & Kirfel (1995) の 5 ガウス＋定数（中性原子、H〜U、s ≤ 6 Å⁻¹）。International Tables Vol. C の 4 ガウス式より高角まで精度があるため、こちらを採用した。`crystal.scattering_factor(element, s)` で参照できる。未収録の元素は `Err`。CIF の `Co3+` のような型記号は中性原子として扱う。
- 戻り値：入力不備は `Result`、該当なし（空間群の記号が未知など）は `Option`。

## 検証

NaCl、Si（ダイヤモンド型、消滅則）、LiCoO₂（R-3m、六方晶設定）で、展開後の原子数、最近接距離（例：LiCoO₂ の Co–O ≈ 1.92 Å）、d 間隔、構造因子を照合する。期待値は試験側で単位胞の全原子の座標を直接書き、対称操作を使わずに計算する（`crates/shiki-interpreter/tests/crystal.rs`）。対称操作の構文エラー、占有率の扱い、230 群すべての位数（spglib と一致）を検査する。
