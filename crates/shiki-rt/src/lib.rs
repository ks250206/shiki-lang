//! Native ABI and C99 sources (ADR 0286). No target compiler or libc required.
#![no_std]
pub const SHIKI_RT_ABI_VERSION: u32 = 4;
pub mod layout {
    include!(concat!(env!("OUT_DIR"), "/layout.rs"));
}
pub const HEADER: &str = include_str!("../c/shiki_rt.h");

pub const fn check_abi(expected: u32) -> bool {
    expected == SHIKI_RT_ABI_VERSION
}

#[cfg(feature = "memory")]
pub mod memory;
#[cfg(feature = "utf8")]
pub mod utf8 {
    pub fn scalar_length(text: &str) -> usize {
        text.chars().count()
    }
    pub fn validate(bytes: &[u8]) -> Result<&str, core::str::Utf8Error> {
        core::str::from_utf8(bytes)
    }
    pub fn scalar_offset(text: &str, index: usize) -> Option<usize> {
        text.char_indices()
            .map(|(i, _)| i)
            .chain(core::iter::once(text.len()))
            .nth(index)
    }
}
#[cfg(feature = "collections")]
pub mod collections {
    /// Views carry one strong reference to the owner (null for static data).
    #[repr(C)]
    pub struct View {
        pub owner: *mut core::ffi::c_void,
        pub ptr: *const u8,
        pub len: usize,
    }
}
#[cfg(feature = "math")]
pub mod math {
    pub const SOURCE: &str = include_str!("../c/math.c");
}
#[cfg(feature = "regex")]
pub mod regex {
    pub const MANIFEST_FEATURE: &str = "pattern";
}
#[cfg(feature = "crypto")]
pub mod crypto {
    pub const MANIFEST_FEATURE: &str = "crypto";
}
/// Enabled capabilities. Optional providers are selected by the program manifest.
pub const CAPABILITIES: u32 = cfg!(feature = "memory") as u32
    | (cfg!(feature = "utf8") as u32) << 1
    | (cfg!(feature = "collections") as u32) << 2
    | (cfg!(feature = "math") as u32) << 3
    | (cfg!(feature = "io") as u32) << 4
    | (cfg!(feature = "regex") as u32) << 5
    | (cfg!(feature = "crypto") as u32) << 6;

#[cfg(feature = "io")]
pub mod io {
    pub const MANIFEST_FEATURES: &[&str] = &["files", "environment", "entropy"];
    macro_rules! values {
        () => {
            concat!(
                include_str!("../c/shiki_rt.h"),
                // Every native executable includes these dispatchers. GCC
                // -O3 otherwise inserts several KiB of branch padding. This
                // changes code placement only, never object alignment.
                "#if defined(__GNUC__) && !defined(__clang__) && defined(NDEBUG)\n",
                "#pragma GCC push_options\n",
                "#pragma GCC optimize (\"no-align-functions\", \"no-align-jumps\", \"no-align-loops\", \"no-align-labels\")\n",
                "#endif\n",
                include_str!("../c/memory.c"),
                include_str!("../c/utf8.c"),
                include_str!("../c/math.c"),
                include_str!("../c/numbers.c"),
                include_str!("../c/io.c"),
                "typedef struct { U code; const char *upper, *lower; } CaseMapping;\n",
                include_str!(concat!(env!("OUT_DIR"), "/case.inc")),
                include_str!("../c/values.c"),
                include_str!("../c/maps.c"),
                include_str!("../c/dense.c"),
                include_str!("../c/collections.c"),
                include_str!("../c/simd.c"),
                include_str!("../c/columnar.c"),
                include_str!("../c/sequence.c"),
                "#if defined(__GNUC__) && !defined(__clang__) && defined(NDEBUG)\n",
                "#pragma GCC pop_options\n",
                "#endif\n"
            )
        };
    }
    pub const fn jit_source() -> &'static str {
        // The JIT runs the Core kernels serially. Only native objects
        // importing shiki_rt_parallel enable the SHIKI_PARALLEL workers.
        concat!(
            "#define SHIKI_JIT\n",
            values!(),
            include_str!("../c/parallel.c")
        )
    }
    /// The child processes of ADR 0376 with external names, for the
    /// interpreter. Empty where the target is Windows.
    pub const fn jobs_source() -> &'static str {
        concat!(
            "#if defined(__APPLE__)\n#define _DARWIN_C_SOURCE 1\n#endif\n",
            "#define _POSIX_C_SOURCE 200809L\n#define SHIKI_JOBS_API\n",
            include_str!("../c/jobs.c")
        )
    }
    pub const fn c_runtime_source() -> &'static str {
        concat!(
            // Darwin hides _SC_NPROCESSORS_ONLN in strict POSIX mode, including
            // when the benchmark driver supplies _POSIX_C_SOURCE via -D.
            "#if defined(__APPLE__) && !defined(_DARWIN_C_SOURCE)\n#define _DARWIN_C_SOURCE 1\n#endif\n",
            "#if !defined(_WIN32) && !defined(_POSIX_C_SOURCE)\n#define _POSIX_C_SOURCE 200809L\n#endif\n",
            values!(),
            include_str!("../c/startup.c"),
            include_str!("../c/host_policy.c"),
            include_str!("../c/jobs.c"),
            include_str!("../c/host_resources.c"),
            include_str!("../c/host_files_windows.c"),
            include_str!("../c/host_files.c"),
            include_str!("../c/host_process.c"),
            include_str!("../c/host_ops.c"),
            include_str!("../c/parallel.c"),
            include_str!("../c/tasks.c"),
            include_str!("../c/host_net.c"),
            include_str!("../c/host_streams.c")
        )
    }
}
#[cfg(feature = "io")]
pub use io::{c_runtime_source, jit_source};
