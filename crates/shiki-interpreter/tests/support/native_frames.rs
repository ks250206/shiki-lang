//! Common checks for native inline frames and self tail calls.
use shiki_interpreter::{
    ir::{
        self,
        core::{Function, Op},
    },
    native_codegen::jit::{self, Counts, Deadline},
};
use shiki_syntax::Diagnostic;

pub(super) fn calls(f: &Function) -> usize {
    f.blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .filter(|i| matches!(i.op, Op::Call { .. }))
        .count()
}

pub(super) fn same(a: &Diagnostic, b: &Diagnostic) {
    assert_eq!(
        (a.code, a.span, &a.message, &a.backtrace),
        (b.code, b.span, &b.message, &b.backtrace)
    );
}

pub(super) struct Run {
    pub(super) output: Vec<u8>,
    pub(super) result: Result<(), Diagnostic>,
    pub(super) counts: Counts,
}

pub(super) fn jit_run(p: &ir::Verified<'_>, deadline: Option<Deadline>) -> Run {
    let jit = jit::compile_verified(p).unwrap_or_else(|e| panic!("{e:?}"));
    let mut counts = Counts::default();
    let mut output = Vec::new();
    let result = jit
        .call_with_output(
            jit.function("main").unwrap(),
            deadline,
            &mut counts,
            Some(&mut output),
        )
        .map(|_| ());
    Run {
        output,
        result,
        counts,
    }
}

/// Real-call lowerings and the evaluator recurse once per logical frame,
/// up to the 10,000-frame limit. Default test threads are 1-2 MiB on
/// Windows and macOS, so give them the stack of `native_jit.rs`.
pub(super) fn on_big_stack<T: Send>(f: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(32 << 20)
            .spawn_scoped(scope, f)
            .unwrap()
            .join()
            .unwrap()
    })
}
