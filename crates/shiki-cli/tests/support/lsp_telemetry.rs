// A telemetry module with independently typed channels, calibration,
// trait dispatch, loops and aggregation, plus the same Phase 17 probes.
fn telemetry(source: &str) -> String {
    let mut program = format!("{source}\npub trait Reading {{ fn scaled(self: Self) -> Int }}\n");
    for channel in [
        "Temperature",
        "Pressure",
        "Humidity",
        "Altitude",
        "Velocity",
        "Voltage",
        "Current",
        "Power",
        "Frequency",
        "Distance",
    ] {
        let name = channel.to_lowercase();
        program.push_str(&format!(
            r#"
pub struct {channel} {{
  pub raw: Int,
  pub offset: Int,
  pub scale: Int,
}}

impl Reading for {channel} {{
  fn scaled(self: Self) -> Int {{
    (self.raw + self.offset) * self.scale
  }}
}}

pub fn {name}_above(samples: Array[{channel}], threshold: Int) -> Int {{
  let mut count = 0
  for sample in samples {{
    let reading = sample.scaled()
    if reading > threshold {{ count = count + 1 }}
  }}
  count
}}
"#
        ));
    }
    assert!(program.lines().count() >= 200);
    program
}

fn telemetry_modules() -> [(&'static str, String); 3] {
    [
        (
            "sensor",
            "import std.math\npub fn read() -> F64 { math.pi() }\n",
        ),
        (
            "filter",
            "import sensor\npub fn sample() -> F64 { sensor.read() * 2.0 }\n",
        ),
        (
            "dashboard",
            "import sensor\npub fn reading() -> F64 { sensor.read() }\n",
        ),
    ]
    .map(|(name, header)| (name, telemetry(header)))
}
