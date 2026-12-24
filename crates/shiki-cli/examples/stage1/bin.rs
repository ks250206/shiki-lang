//! Stage 0 builder for the trusted compiler sources only (ADR 0297).
#[path = "main.rs"]
mod stage1;

fn main() {
    stage1::main();
}
