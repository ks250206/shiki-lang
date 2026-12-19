//! Median latency and heap allocations of one Shiki program on the
//! evaluator (ADR 0291): `cargo run --release -p shiki-interpreter
//! --example stdlib_bench -- <file.shiki> [runs]`. Parsing and checking
//! happen once, before measuring; each run executes `main` again.
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

struct Counting;
static ALLOCS: AtomicUsize = AtomicUsize::new(0);
// SAFETY: forwards to the system allocator unchanged.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Relaxed);
        // SAFETY: the caller upholds GlobalAlloc::alloc's contract.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller upholds GlobalAlloc::dealloc's contract.
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        ALLOCS.fetch_add(1, Relaxed);
        // SAFETY: the caller upholds GlobalAlloc::realloc's contract.
        unsafe { System.realloc(ptr, layout, size) }
    }
}
#[global_allocator]
static GLOBAL: Counting = Counting;

fn main() {
    let mut args = std::env::args().skip(1);
    let path = args
        .next()
        .expect("usage: stdlib_bench <file.shiki> [runs]");
    let runs: usize = args.next().map_or(31, |n| n.parse().expect("runs"));
    let source = std::fs::read_to_string(&path).expect("source");
    let program = shiki_syntax::load(&source, |_, _| Err(std::io::ErrorKind::NotFound.into()))
        .unwrap_or_else(|d| panic!("{}", d.message));
    let checked = shiki_interpreter::check(&program).unwrap_or_else(|d| panic!("{}", d.message));
    let mut times = Vec::with_capacity(runs);
    let mut allocs = 0;
    for _ in 0..runs {
        let mut out = Vec::new();
        let before = ALLOCS.load(Relaxed);
        let start = std::time::Instant::now();
        checked
            .run(&mut out)
            .unwrap_or_else(|d| panic!("{}", d.message));
        times.push(start.elapsed().as_nanos());
        allocs = ALLOCS.load(Relaxed) - before;
    }
    times.sort_unstable();
    println!(
        "{path}\tmedian_us={:.1}\tallocs={allocs}",
        times[runs / 2] as f64 / 1000.0
    );
}
