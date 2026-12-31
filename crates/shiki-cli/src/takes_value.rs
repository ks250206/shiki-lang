// Included by the library, and by the CLI on WASI, which has no library.
/// Whether the next argument is the value of `flag`.
pub fn takes_value(flag: &str) -> bool {
    matches!(
        flag,
        "--target"
            | "--format"
            | "-o"
            | "--filter"
            | "--timeout-ms"
            | "--cc"
            | "--save-temps"
            | "--emit"
            | "--target-env"
            | "--staging-prefix"
            | "--iterations"
            | "--warmup"
            | "--baseline"
            | "--profile"
            | "--pipeline"
            | "--bindings"
            | "--registry"
            | "--policy"
            | "--wit"
            | "--world"
            | "--seed"
            | "--coverage-lcov"
            | "--junit"
            | "--trust"
            | "--solver"
            | "--certificate"
            | "--suite"
            | "--compiler-host"
            | "-p"
            | "--package"
    )
}
