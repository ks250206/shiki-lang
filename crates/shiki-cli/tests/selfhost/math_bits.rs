// ADR 0135. Use both signs of each magnitude, including the neighbours
// of 1 and pi/2, the normal boundary and two distinct quiet NaNs.
pub const MAGNITUDES: &[u64] = &[
    0,
    1,
    0x000f_ffff_ffff_ffff,
    0x0010_0000_0000_0000,
    0x3fe0_0000_0000_0000,
    0x3fef_ffff_ffff_ffff,
    0x3ff0_0000_0000_0000,
    0x3ff0_0000_0000_0001,
    0x3ff9_21fb_5444_2d17,
    0x3ff9_21fb_5444_2d18,
    0x3ff9_21fb_5444_2d19,
    0x4034_0000_0000_0000,
    0x4086_33ce_8fb9_f87d,
    0x7fef_ffff_ffff_ffff,
    0x7ff0_0000_0000_0000,
    0x7ff8_0000_0000_0000,
    0x7ff8_0000_0000_0042,
];

pub fn source() -> String {
    let inputs = MAGNITUDES
        .iter()
        .map(|n| format!("F64.from_bits({n})"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        r#"fn main() effects {{ Console }} {{
  for magnitude in [{inputs}] {{
    for x in [magnitude, -magnitude] {{
      for v in [x.tan(), x.asin(), x.acos(), x.atan(), x.sinh(), x.cosh(), x.tanh(), x.cbrt()] {{
        println(v.to_bits().to_string())
      }}
    }}
  }}
}}"#
    )
}
