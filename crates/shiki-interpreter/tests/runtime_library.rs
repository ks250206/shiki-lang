//! A native program's own part calls the standard modules of the optimized
//! runtime library from another crate (ADR 0220, ADR 0230), so the entry
//! points that generated code names must be public. A private one fails the
//! link, and the build quietly falls back to the unoptimized single crate.

#[test]
fn generated_code_can_reach_the_standard_entry_points_of_the_runtime_library() {
    let features = [
        "plot",
        "formats",
        "calendar",
        "binary",
        "compress",
        "pattern",
        "exact",
        "raster",
        "safetensors",
        "files",
        "entropy",
        "environment",
        "crypto",
    ];
    let source = shiki_interpreter::runtime_library(&features);
    // `standard::<module>::call`, `standard::exact::{binary, compare}` and
    // `standard::formats::convert`.
    for entry in ["call", "binary", "compare", "convert"] {
        let private = format!("pub(crate) fn {entry}(");
        assert!(
            !source.contains(&private),
            "a standard module of the runtime library declares `{private}`"
        );
    }
    for module in ["serde", "pattern", "exact", "formats"] {
        assert!(source.contains(&format!("pub mod {module} {{")), "{module}");
    }
}
