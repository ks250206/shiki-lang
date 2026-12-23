//! The host module of the compute-only builtins of `wasm-gc` (#643).

#[path = "../javascript/tzdata.rs"]
mod tzdata;

/// `compute.mjs` with the modules it runs and the table of signatures. The
/// modules of the JavaScript target are plain scripts, so they are placed
/// inside its function rather than imported.
pub fn module() -> String {
    let source = include_str!("compute.mjs");
    let modules = [
        include_str!("../javascript/exact.mjs"),
        include_str!("../javascript/calendar.mjs"),
        include_str!("../javascript/digest.mjs"),
        include_str!("../javascript/bytes.mjs"),
        include_str!("../javascript/random.mjs"),
        include_str!("../javascript/compress.mjs"),
        include_str!("jose.mjs"),
        include_str!("zstd.mjs"),
        include_str!("raster.mjs"),
        include_str!("science.mjs"),
    ]
    .concat();
    let table = include_str!("../../../../shiki-providers/src/science/builtins.txt");
    source
        .replacen("  //@modules\n", &(tzdata::module() + &modules), 1)
        .replacen(
            "//@table\n",
            &format!("const COMPUTE_TABLE = `{table}`;\n"),
            1,
        )
}
