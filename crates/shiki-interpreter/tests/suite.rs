//! Consolidated integration test binary (autotests = false in Cargo.toml).
//! Keeps every test file at its original path while avoiding per-file linking.

#[path = "support/extended.rs"]
mod support_extended;
#[path = "support/http.rs"]
mod support_http;

#[path = "affine.rs"]
mod affine;
#[path = "ai.rs"]
mod ai;
#[path = "ai_services.rs"]
mod ai_services;
#[path = "array_growth.rs"]
mod array_growth;
#[path = "audio.rs"]
mod audio;
#[path = "basics.rs"]
mod basics;
#[path = "bigfloat.rs"]
mod bigfloat;
#[path = "bits.rs"]
mod bits;
#[path = "builtin_traits.rs"]
mod builtin_traits;
#[path = "call_paths.rs"]
mod call_paths;
#[path = "codecs.rs"]
mod codecs;
#[path = "comptime.rs"]
mod comptime;
#[path = "concurrency.rs"]
mod concurrency;
#[path = "crypto.rs"]
mod crypto;
#[path = "crystal.rs"]
mod crystal;
#[path = "csv_stream.rs"]
mod csv_stream;
#[path = "data_science.rs"]
mod data_science;
#[path = "database.rs"]
mod database;
#[path = "db.rs"]
mod db;
#[path = "diagnostics.rs"]
mod diagnostics;
#[path = "dyn_trait.rs"]
mod dyn_trait;
#[path = "effects.rs"]
mod effects;
#[path = "elementwise.rs"]
mod elementwise;
#[path = "email.rs"]
mod email;
#[path = "enum_collections.rs"]
mod enum_collections;
#[path = "exact_arithmetic.rs"]
mod exact_arithmetic;
#[path = "fft.rs"]
mod fft;
#[path = "file_lines.rs"]
mod file_lines;
#[path = "file_random_access.rs"]
mod file_random_access;
#[path = "file_root.rs"]
mod file_root;
#[path = "fitting.rs"]
mod fitting;
#[path = "formats.rs"]
mod formats;
#[path = "gc.rs"]
mod gc;
#[path = "generator.rs"]
mod generator;
#[path = "generics.rs"]
mod generics;
#[path = "ghost.rs"]
mod ghost;
#[path = "hash_ids.rs"]
mod hash_ids;
#[path = "host_effects.rs"]
mod host_effects;
#[path = "instrument_protocols.rs"]
mod instrument_protocols;
#[path = "io_streams.rs"]
mod io_streams;
#[path = "iterators.rs"]
mod iterators;
#[path = "layouts.rs"]
mod layouts;
#[path = "lemmas.rs"]
mod lemmas;
#[path = "linalg_sparse_opt.rs"]
mod linalg_sparse_opt;
#[path = "linear.rs"]
mod linear;
#[path = "local_views.rs"]
mod local_views;
#[path = "measurement.rs"]
mod measurement;
#[path = "ml_models.rs"]
mod ml_models;
#[path = "no_alloc.rs"]
mod no_alloc;
#[path = "numeric_arrays.rs"]
mod numeric_arrays;
#[path = "ode.rs"]
mod ode;
#[path = "packages.rs"]
mod packages;
#[path = "postgres.rs"]
mod postgres;
#[path = "precision.rs"]
mod precision;
#[path = "pure_shiki_and_zero_dep.rs"]
mod pure_shiki_and_zero_dep;
#[path = "quantifiers.rs"]
mod quantifiers;
#[path = "queues.rs"]
mod queues;
#[path = "quick_wins_batch1.rs"]
mod quick_wins_batch1;
#[path = "quick_wins_batch2.rs"]
mod quick_wins_batch2;
#[path = "quick_wins_batch3.rs"]
mod quick_wins_batch3;
#[path = "quick_wins_batch4.rs"]
mod quick_wins_batch4;
#[path = "quick_wins_batch5.rs"]
mod quick_wins_batch5;
#[path = "random.rs"]
mod random;
#[path = "runtime_library.rs"]
mod runtime_library;
#[path = "semantics.rs"]
mod semantics;
#[path = "signal_analysis.rs"]
mod signal_analysis;
#[path = "soa.rs"]
mod soa;
#[path = "sorting.rs"]
mod sorting;
#[path = "spectroscopy.rs"]
mod spectroscopy;
#[path = "standard.rs"]
mod standard;
#[path = "standard_traits.rs"]
mod standard_traits;
#[path = "stats_distributions.rs"]
mod stats_distributions;
#[path = "stdlib.rs"]
mod stdlib;
#[path = "stdlib_adr0067.rs"]
mod stdlib_adr0067;
#[path = "stdlib_deep_perf_regression.rs"]
mod stdlib_deep_perf_regression;
#[path = "stdlib_expansion.rs"]
mod stdlib_expansion;
#[path = "stdlib_gp.rs"]
mod stdlib_gp;
#[path = "stdlib_learn.rs"]
mod stdlib_learn;
#[path = "stdlib_limits.rs"]
mod stdlib_limits;
#[path = "stdlib_perf_regression.rs"]
mod stdlib_perf_regression;
#[path = "stdlib_tier2.rs"]
mod stdlib_tier2;
#[path = "stdlib_tier3.rs"]
mod stdlib_tier3;
#[path = "stiff.rs"]
mod stiff;
#[path = "streaming_compression.rs"]
mod streaming_compression;
#[path = "struct_defaults.rs"]
mod struct_defaults;
#[path = "system.rs"]
mod system;
#[path = "test_runner.rs"]
mod test_runner;
#[path = "text_normalization.rs"]
mod text_normalization;
#[path = "timeseries.rs"]
mod timeseries;
#[path = "transfer.rs"]
mod transfer;
#[path = "type_system.rs"]
mod type_system;
#[path = "uniqueness.rs"]
mod uniqueness;
#[path = "units.rs"]
mod units;
#[path = "vector_rag.rs"]
mod vector_rag;
#[path = "web.rs"]
mod web;
#[path = "xps.rs"]
mod xps;

#[test]
fn every_test_file_is_registered() {
    let mut registered = std::collections::BTreeSet::new();
    for line in include_str!("suite.rs").lines() {
        if let Some(rest) = line.trim().strip_prefix("#[path = \"")
            && let Some(stem) = rest.strip_suffix(".rs\"]")
            && !stem.contains('/')
        {
            registered.insert(stem.to_owned());
        }
    }
    let mut in_test = false;
    for line in include_str!("../Cargo.toml").lines() {
        let trimmed = line.trim();
        if trimmed == "[[test]]" {
            in_test = true;
            continue;
        }
        if trimmed.starts_with('[') {
            in_test = false;
            continue;
        }
        if in_test
            && let Some(rest) = trimmed.strip_prefix("path = \"tests/")
            && let Some(stem) = rest.strip_suffix(".rs\"")
        {
            registered.insert(stem.to_owned());
        }
    }
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let mut actual = std::collections::BTreeSet::new();
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "rs") {
            actual.insert(path.file_stem().unwrap().to_str().unwrap().to_owned());
        }
    }
    assert_eq!(
        actual, registered,
        "tests/*.rs must match tests/suite.rs #[path] modules and Cargo.toml [[test]] entries"
    );
}
