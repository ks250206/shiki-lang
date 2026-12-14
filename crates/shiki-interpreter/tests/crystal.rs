//! std.crystal (ADR 0071): symmetry operations, the 230 space groups, CIF
//! reading, expansion, distances, reflections and structure factors. Expected
//! values are computed here from explicit unit-cell coordinates, without the
//! module's symmetry code.
use shiki_interpreter::check;
use shiki_syntax::load;
use std::f64::consts::PI;
use std::io::ErrorKind;

fn run(body: &str) -> String {
    let src = format!(
        "import std.crystal\n\nfn main() -> Result[Unit, String] effects {{ Console }} {{\n{body}\n  Ok(())\n}}\n"
    );
    let program = load(&src, |_, _| Err(ErrorKind::NotFound.into())).unwrap();
    let mut out = Vec::new();
    check(&program)
        .unwrap_or_else(|e| panic!("{e:?}"))
        .run(&mut out)
        .unwrap_or_else(|e| panic!("{e:?}"));
    String::from_utf8(out).unwrap()
}

/// A Shiki string literal holding `text`.
fn literal(text: &str) -> String {
    format!(
        "\"{}\"",
        text.replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n")
    )
}

fn numbers(out: &str) -> Vec<f64> {
    out.lines()
        .map(|l| {
            l.trim()
                .parse()
                .unwrap_or_else(|_| panic!("not a number: {l}"))
        })
        .collect()
}

fn close(actual: f64, expected: f64, tolerance: f64) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "{actual} differs from {expected} by more than {tolerance}"
    );
}

/// Waasmaier & Kirfel (1995) coefficients for the elements used here.
type Coefficients = (&'static str, [f64; 5], [f64; 5], f64);
const FACTORS: [Coefficients; 6] = [
    (
        "Na",
        [4.910127, 3.081783, 1.262067, 1.098938, 0.560991],
        [3.281434, 9.119178, 0.102763, 132.013947, 0.405878],
        0.079712,
    ),
    (
        "Cl",
        [1.446071, 6.870609, 6.151801, 1.750347, 0.634168],
        [0.052357, 1.193165, 18.343416, 46.398396, 0.401005],
        0.146773,
    ),
    (
        "Si",
        [5.275329, 3.191038, 1.511514, 1.356849, 2.519114],
        [2.631338, 33.730728, 0.081119, 86.288643, 1.170087],
        0.145073,
    ),
    (
        "Li",
        [0.974637, 0.158472, 0.811855, 0.262416, 0.790108],
        [4.334946, 0.342451, 97.102966, 201.363831, 1.409234],
        0.002542,
    ),
    (
        "Co",
        [12.91451, 2.481908, 3.466894, 2.106351, 6.960892],
        [4.507138, 0.009126, 16.438129, 76.98732, 0.314418],
        -0.936572,
    ),
    (
        "O",
        [2.960427, 2.508818, 0.637853, 0.722838, 1.142756],
        [14.182259, 5.936858, 0.112726, 34.958481, 0.39024],
        0.027014,
    ),
];

fn f0(element: &str, s: f64) -> f64 {
    let (_, a, b, c) = FACTORS.iter().find(|r| r.0 == element).unwrap();
    c + (0..5).map(|i| a[i] * (-b[i] * s * s).exp()).sum::<f64>()
}

/// Element, fractional position and B.
type CellAtom = (&'static str, [f64; 3], f64);

/// |F|^2 from explicit fractional coordinates.
fn f_squared(atoms: &[CellAtom], hkl: [i32; 3], d: f64) -> f64 {
    let s = 0.5 / d;
    let (mut re, mut im) = (0.0, 0.0);
    for (element, r, b) in atoms {
        let w = f0(element, s) * (-b * s * s).exp();
        let phase = 2.0 * PI * (hkl[0] as f64 * r[0] + hkl[1] as f64 * r[1] + hkl[2] as f64 * r[2]);
        re += w * phase.cos();
        im += w * phase.sin();
    }
    re * re + im * im
}

/// Face-centred positions of a site.
fn face_centred(element: &'static str, r: [f64; 3], b: f64) -> Vec<CellAtom> {
    [
        [0.0, 0.0, 0.0],
        [0.0, 0.5, 0.5],
        [0.5, 0.0, 0.5],
        [0.5, 0.5, 0.0],
    ]
    .iter()
    .map(|t| (element, [r[0] + t[0], r[1] + t[1], r[2] + t[2]], b))
    .collect()
}

#[test]
fn all_230_space_groups_have_the_order_of_international_tables() {
    let out = run(
        "  let mut orders: Array[Int] = []\n  for n in 1..=230 {\n    orders = orders.push(crystal.space_group(n.to_string()).map(fn(g: Array[crystal.Operation]) { g.len() }).unwrap_or(0))\n  }\n  println(orders)",
    );
    // Orders of the general positions in spglib 2.8.
    let expected = "[1,2,2,2,4,2,2,4,4,4,4,8,4,4,8,4,4,4,4,8,8,16,8,8,4,4,4,4,4,4,4,4,4,4,8,8,8,8,8,8,8,16,16,8,8,8,8,8,8,8,8,8,8,8,8,8,8,8,8,8,8,8,16,16,16,16,16,16,32,32,16,16,16,16,4,4,4,4,8,8,4,8,8,8,8,8,16,16,8,8,8,8,8,8,8,8,16,16,8,8,8,8,8,8,8,8,16,16,16,16,8,8,8,8,8,8,8,8,16,16,16,16,16,16,16,16,16,16,16,16,16,16,16,16,16,16,16,16,32,32,32,32,3,3,3,9,6,18,6,6,6,6,6,6,18,6,6,6,6,18,18,12,12,12,12,36,36,6,6,6,6,6,6,6,12,12,12,12,12,12,12,12,12,12,12,12,12,12,12,12,24,24,24,24,12,48,24,12,24,24,24,96,96,48,24,48,24,24,96,96,48,24,24,48,24,96,48,24,96,48,48,48,48,48,192,192,192,192,96,96]";
    assert_eq!(out.trim(), expected.replace(',', ", "));
}

#[test]
fn operations_parse_compose_and_print() {
    let out = run(r#"
  let op = crystal.parse_operation("-y, x-y, z+1/3")?
  let shear = crystal.Operation.try_from([1,4,0, 0,1,0, 0,0,1], crystal.Vec3 { x: 0.0, y: 0.0, z: 0.0 })?
  assert shear.compose(shear).is_err()
  assert crystal.parse_operation(shear.to_xyz())?.rotation == shear.rotation
  assert crystal.parse_operation("x-2y,y,z")?.to_xyz() == "x-2y,y,z"
  assert crystal.parse_operation("x+5y,y,z").is_err()
  println(op.to_xyz())
  println(op.compose(op)?.to_xyz())
  println(op.compose(op)?.compose(op)?.to_xyz())
  let p = op.apply(crystal.Vec3 { x: 0.25, y: 0.5, z: 0.75 })
  println((p.x, p.y, p.z))
  println(crystal.parse_operation("'1/2+X, -Y+0.5, Z'")?.to_xyz())
  println(crystal.identity().to_xyz())
  println(crystal.parse_operation("x, y").is_err())
  println(crystal.parse_operation("x, x, z").is_err())
  println(crystal.parse_operation("x, y+x, z+q").is_err())
  println(crystal.parse_operation("x+y, x+y, z").is_err())
  for symbol in ["Fm-3m", "F m -3 m", "225", "F 4/m -3 2/m", "P 21/c", "P 1 21/c 1", "R -3 m :H", "P6_3/mmc", "P 63/m m c"] {
    println(crystal.space_group(symbol).map(fn(g: Array[crystal.Operation]) { g.len() }))
  }
  println(crystal.space_group("Q 42").is_none())
  println(crystal.space_group("231").is_none())
  for t in ["5.4321(3)", "90", "-0.25(12)", "1.5e2", "3(1)", "1.2(x)"] {
    println(crystal.parse_measurement(t).map(fn(m: crystal.Measurement) { (m.value, m.uncertainty) }))
  }
  "#);
    assert_eq!(
        out,
        "-y,x-y,z+1/3\n-x+y,-x,z+2/3\nx,y,z\n(-0.5, -0.25, 1.0833333333333333)\nx+1/2,-y+1/2,z\nx,y,z\n\
         true\ntrue\ntrue\ntrue\n\
         Some(192)\nSome(192)\nSome(192)\nSome(192)\nSome(4)\nSome(4)\nSome(36)\nSome(24)\nSome(24)\ntrue\ntrue\n\
         Some((5.4321, 0.0003))\nSome((90, 0))\nSome((-0.25, 0.12))\nSome((150, 0))\nSome((3, 1))\nNone\n"
    );
}

const NACL: &str = "data_NaCl
_cell_length_a 5.6402(1)
_cell_length_b 5.6402(1)
_cell_length_c 5.6402(1)
_cell_angle_alpha 90
_cell_angle_beta 90
_cell_angle_gamma 90
_symmetry_space_group_name_H-M 'F m -3 m'
loop_
_atom_site_label
_atom_site_type_symbol
_atom_site_fract_x
_atom_site_fract_y
_atom_site_fract_z
Na1 Na+ 0 0 0
Cl1 Cl- 0.5 0.5 0.5
";

#[test]
fn rock_salt_expands_to_eight_atoms_with_fcc_reflections() {
    let a = 5.6402;
    let body = format!(
        r#"
  let s = crystal.from_cif({})?
  let atoms = crystal.expand(s, crystal.expand_options())?
  println(atoms.len())
  println(s.formula())
  println(s.space_group)
  println(s.volume())
  let near = crystal.neighbors(s, "Na1", 3.0)?
  println(near.len())
  println(near.iter().all(fn(n: crystal.Neighbor) {{ n.element == "Cl" && (n.distance - 2.8201).abs() < 1e-9 }}))
  for r in crystal.reflections(s, crystal.diffraction_options())? {{ println((r.h, r.k, r.l, r.multiplicity)) }}
  println(crystal.structure_factor(s, 2, 0, 0)?.intensity())
  println(crystal.structure_factor(s, 1, 1, 1)?.intensity())
  println(crystal.structure_factor(s, 1, 0, 0)?.intensity())
  "#,
        literal(NACL)
    );
    let out = run(&body);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(&lines[..3], ["8", "Cl4Na4", "F m -3 m"]);
    close(lines[3].parse().unwrap(), a * a * a, 1e-9);
    assert_eq!(&lines[4..6], ["6", "true"]);
    assert_eq!(
        &lines[6..15],
        [
            "(1, 1, 1, 8)",
            "(2, 0, 0, 6)",
            "(2, 2, 0, 12)",
            "(3, 1, 1, 24)",
            "(2, 2, 2, 8)",
            "(4, 0, 0, 6)",
            "(3, 3, 1, 24)",
            "(4, 2, 0, 24)",
            "(4, 2, 2, 24)"
        ]
    );
    let mut cell = face_centred("Na", [0.0, 0.0, 0.0], 0.0);
    cell.extend(face_centred("Cl", [0.5, 0.5, 0.5], 0.0));
    let f = numbers(&lines[15..].join("\n"));
    close(f[0], f_squared(&cell, [2, 0, 0], a / 2.0), 1e-9 * f[0]);
    close(
        f[1],
        f_squared(&cell, [1, 1, 1], a / 3f64.sqrt()),
        1e-9 * f[1],
    );
    close(f[2], 0.0, 1e-9);
}

#[test]
fn diamond_silicon_keeps_special_position_extinctions_out_of_the_pattern() {
    let a = 5.431;
    let cif = "data_Si\n_cell_length_a 5.431\n_cell_length_b 5.431\n_cell_length_c 5.431\n_cell_angle_alpha 90\n_cell_angle_beta 90\n_cell_angle_gamma 90\n_space_group_IT_number 227\nloop_\n_atom_site_label\n_atom_site_fract_x\n_atom_site_fract_y\n_atom_site_fract_z\n_atom_site_B_iso_or_equiv\nSi1 0.125 0.125 0.125 0.5\n";
    let body = format!(
        r#"
  let s = crystal.from_cif({})?
  println(crystal.expand(s, crystal.expand_options())?.len())
  println(crystal.neighbors(s, "Si1", 2.5)?.iter().map(fn(n: crystal.Neighbor) {{ n.distance }}).collect())
  println(crystal.reflections(s, crystal.diffraction_options())?.iter().map(fn(r: crystal.Reflection) {{ (r.h, r.k, r.l) }}).collect())
  let peaks = crystal.pattern(s, crystal.diffraction_options())?
  println(peaks.iter().map(fn(p: crystal.PatternPeak) {{ (p.reflection.h, p.reflection.k, p.reflection.l) }}).collect())
  println(peaks[0].f_squared)
  println(peaks[0].intensity)
  "#,
        literal(cif)
    );
    let out = run(&body);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines[0], "8");
    let bond = a * 3f64.sqrt() / 4.0;
    let distances: Vec<f64> = lines[1]
        .trim_matches(['[', ']'])
        .split(", ")
        .map(|v| v.parse().unwrap())
        .collect();
    assert_eq!(distances.len(), 4);
    for d in distances {
        close(d, bond, 1e-9);
    }
    // (200) is a space-group absence; (222) is allowed by the group but zero
    // for atoms on 8a only.
    assert_eq!(
        lines[2],
        "[(1, 1, 1), (2, 2, 0), (3, 1, 1), (2, 2, 2), (4, 0, 0), (3, 3, 1), (4, 2, 2)]"
    );
    assert_eq!(
        lines[3],
        "[(1, 1, 1), (2, 2, 0), (3, 1, 1), (4, 0, 0), (3, 3, 1), (4, 2, 2)]"
    );
    let mut cell = face_centred("Si", [0.125, 0.125, 0.125], 0.5);
    cell.extend(face_centred("Si", [0.875, 0.375, 0.375], 0.5));
    let f = lines[4].parse::<f64>().unwrap();
    close(f, f_squared(&cell, [1, 1, 1], a / 3f64.sqrt()), 1e-9 * f);
    assert_eq!(lines[5], "100");
}

/// LiCoO2 with its 36 operations listed (spglib 2.8, R-3m hexagonal axes).
const LICOO2: &str = r#"# LiCoO2, R-3m (hexagonal axes)
data_LiCoO2
_cell_length_a    2.8156(2)
_cell_length_b    2.8156(2)
_cell_length_c    14.0542(9)
_cell_angle_alpha 90
_cell_angle_beta  90
_cell_angle_gamma 120
_space_group_name_H-M_alt 'R -3 m'
_journal_title
;
Layered cobalt oxide
;
loop_
_space_group_symop_id
_space_group_symop_operation_xyz
1 'x, y, z'
2 '-x, -y, -z'
3 '-y, x-y, z'
4 'y, -x+y, -z'
5 '-x+y, -x, z'
6 'x-y, x, -z'
7 'y, x, -z'
8 '-y, -x, z'
9 'x-y, -y, -z'
10 '-x+y, y, z'
11 '-x, -x+y, -z'
12 'x, x-y, z'
13 'x+2/3, y+1/3, z+1/3'
14 '-x+2/3, -y+1/3, -z+1/3'
15 '-y+2/3, x-y+1/3, z+1/3'
16 'y+2/3, -x+y+1/3, -z+1/3'
17 '-x+y+2/3, -x+1/3, z+1/3'
18 'x-y+2/3, x+1/3, -z+1/3'
19 'y+2/3, x+1/3, -z+1/3'
20 '-y+2/3, -x+1/3, z+1/3'
21 'x-y+2/3, -y+1/3, -z+1/3'
22 '-x+y+2/3, y+1/3, z+1/3'
23 '-x+2/3, -x+y+1/3, -z+1/3'
24 'x+2/3, x-y+1/3, z+1/3'
25 'x+1/3, y+2/3, z+2/3'
26 '-x+1/3, -y+2/3, -z+2/3'
27 '-y+1/3, x-y+2/3, z+2/3'
28 'y+1/3, -x+y+2/3, -z+2/3'
29 '-x+y+1/3, -x+2/3, z+2/3'
30 'x-y+1/3, x+2/3, -z+2/3'
31 'y+1/3, x+2/3, -z+2/3'
32 '-y+1/3, -x+2/3, z+2/3'
33 'x-y+1/3, -y+2/3, -z+2/3'
34 '-x+y+1/3, y+2/3, z+2/3'
35 '-x+1/3, -x+y+2/3, -z+2/3'
36 'x+1/3, x-y+2/3, z+2/3'
loop_
_atom_site_label
_atom_site_type_symbol
_atom_site_fract_x
_atom_site_fract_y
_atom_site_fract_z
_atom_site_occupancy
_atom_site_U_iso_or_equiv
Li1 Li+ 0 0 0 1 0.0127
Co1 Co3+ 0 0 0.5 1 0.0038
O1 O2- 0 0 0.2396(2) 1 0.0063
"#;

#[test]
fn layered_oxide_reads_listed_operations_and_hexagonal_distances() {
    let (a, c, z): (f64, f64, f64) = (2.8156, 14.0542, 0.2396);
    let body = format!(
        r#"
  let s = crystal.from_cif({})?
  println(s.operations.len())
  println(s.space_group)
  println(s.formula())
  println(s.sites.iter().map(fn(x: crystal.Site) {{ (x.label, x.element) }}).collect())
  let near = crystal.neighbors(s, "Co1", 2.0)?
  println(near.len())
  for n in near {{ println(n.distance) }}
  let lines = crystal.reflections(s, crystal.diffraction_options())?
  println(lines.iter().filter(fn(r: crystal.Reflection) {{ r.h == 0 && r.k == 0 }}).map(fn(r: crystal.Reflection) {{ r.l }}).collect())
  println(lines[0].d)
  println(crystal.structure_factor(s, 0, 0, 3)?.intensity())
  println(crystal.structure_factor(s, 1, 0, 4)?.intensity())
  println(crystal.structure_factor(s, 1, 0, 2)?.intensity())
  "#,
        literal(LICOO2)
    );
    let out = run(&body);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(
        &lines[..5],
        [
            "36",
            "R -3 m",
            "Co3Li3O6",
            "[(\"Li1\", \"Li\"), (\"Co1\", \"Co\"), (\"O1\", \"O\")]",
            "6"
        ]
    );
    // Co at (0, 0, 1/2): the nearest O lies a/sqrt(3) off the axis and
    // (1/2 - 1/3 - z) c along it.
    let co_o = ((a / 3f64.sqrt()).powi(2) + ((0.5 - 1.0 / 3.0 - z) * c).powi(2)).sqrt();
    for l in &lines[5..11] {
        close(l.parse().unwrap(), co_o, 1e-9);
    }
    close(co_o, 1.921, 1e-3);
    assert_eq!(lines[11], "[3, 6, 9, 12]");
    close(lines[12].parse().unwrap(), c / 3.0, 1e-12);
    let b = |u: f64| 8.0 * PI * PI * u;
    let mut cell: Vec<CellAtom> = Vec::new();
    for t in [
        [0.0, 0.0, 0.0],
        [2.0 / 3.0, 1.0 / 3.0, 1.0 / 3.0],
        [1.0 / 3.0, 2.0 / 3.0, 2.0 / 3.0],
    ] {
        cell.push(("Li", t, b(0.0127)));
        cell.push(("Co", [t[0], t[1], t[2] + 0.5], b(0.0038)));
        cell.push(("O", [t[0], t[1], t[2] + z], b(0.0063)));
        cell.push(("O", [t[0], t[1], t[2] - z], b(0.0063)));
    }
    let d = |h: f64, k: f64, l: f64| {
        1.0 / (4.0 / 3.0 * (h * h + h * k + k * k) / (a * a) + l * l / (c * c)).sqrt()
    };
    let f = numbers(&lines[13..].join("\n"));
    close(
        f[0],
        f_squared(&cell, [0, 0, 3], d(0.0, 0.0, 3.0)),
        1e-9 * f[0],
    );
    close(
        f[1],
        f_squared(&cell, [1, 0, 4], d(1.0, 0.0, 4.0)),
        1e-9 * f[1],
    );
    close(f[2], 0.0, 1e-9);
}

#[test]
fn malformed_input_is_reported() {
    let cell = "_cell_length_a 4\n_cell_length_b 4\n_cell_length_c 4\n_cell_angle_alpha 90\n_cell_angle_beta 90\n_cell_angle_gamma 90\n";
    let sites =
        "loop_\n_atom_site_label\n_atom_site_fract_x\n_atom_site_fract_y\n_atom_site_fract_z\n";
    let cases = [
        format!("data_x\n{sites}A 0 0 0\n"),
        "_cell_length_a 1\n".to_string(),
        format!(
            "data_x\n{cell}_space_group_IT_number 1\nloop_\n_atom_site_label\n_atom_site_fract_x\n_atom_site_fract_y\n_atom_site_fract_z\n_atom_site_occupancy\nFe1 0 0 0 1.5\n"
        ),
        format!("data_x\n{cell}_space_group_name_H-M_alt 'Q 1'\n{sites}Fe1 0 0 0\n"),
        "data_x\nloop_\n_atom_site_label\n_atom_site_fract_x\nA 0 B\n".to_string(),
        "data_x\n_note\n;\nunterminated\n".to_string(),
        format!("data_x\n{cell}loop_\n_symmetry_equiv_pos_as_xyz\n'x, y'\n{sites}Fe1 0 0 0\n"),
    ];
    let mut body = String::new();
    for cif in &cases {
        body += &format!("  println(crystal.from_cif({}).is_err())\n", literal(cif));
    }
    body += "  println(crystal.scattering_factor(\"Xx\", 0.1).is_err())\n";
    body += "  println(crystal.scattering_factor(\"Fe\", 7.0).is_err())\n";
    body += "  println(crystal.expand(crystal.from_cif(\"data_x\\n_cell_length_a 4\\n_cell_length_b 4\\n_cell_length_c 4\\n_cell_angle_alpha 90\\n_cell_angle_beta 90\\n_cell_angle_gamma 90\\n_space_group_IT_number 1\\nloop_\\n_atom_site_label\\n_atom_site_fract_x\\n_atom_site_fract_y\\n_atom_site_fract_z\\nFe1 0 0 0\\n\")?, crystal.ExpandOptions { tolerance: 0.0 }).is_err())\n";
    body += "  println(crystal.scattering_factor(\"Fe\", 0.0)?)\n";
    let out = run(&body);
    let lines: Vec<&str> = out.lines().collect();
    assert!(lines[..10].iter().all(|l| *l == "true"), "{out}");
    close(lines[10].parse().unwrap(), 26.0, 0.01);
}

#[test]
fn neighbors_use_the_requested_periodic_image() {
    let cif = NACL
        .replace("F m -3 m", "P 1")
        .replace("5.6402(1)", "4.0")
        .replace("Na1 Na+ 0 0 0", "Na1 Na+ 5 -7 0.25")
        .replace("Cl1 Cl- 0.5 0.5 0.5", "");
    let out = run(&format!(
        r#"
  let s = crystal.from_cif({})?
  for w in [1e-9, 1e-100] {{
    assert crystal.reflections(s, crystal.DiffractionOptions {{ wavelength: w, max_two_theta: 90.0 }}).is_err()
  }}
  let near = crystal.neighbors(s, "Na1", 4.1)?
  for n in near {{
    let p = n.position
    assert (n.distance - 4.0).abs() < 1e-9
    assert (p.x - 5.0).abs() + (p.y + 7.0).abs() + (p.z - 0.25).abs() == 1.0
  }}
  println(near.len())
"#,
        literal(&cif)
    ));
    assert_eq!(out.trim(), "6");
}
