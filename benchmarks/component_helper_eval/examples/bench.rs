//! Measurements for ADR 0365, as JSON on stdout. `run.py` calls this.
#[path = "../tests/common/mod.rs"]
mod common;
use common::{client::Client, *};
use component_helper_eval::{Options, Runtime};
use serde_json::{Value, json};
use std::{
    path::Path,
    time::{Duration, Instant},
};

fn summary(mut us: Vec<f64>) -> Value {
    us.sort_by(f64::total_cmp);
    let at = |q: f64| (us[((us.len() - 1) as f64 * q) as usize] * 10.0).round() / 10.0;
    json!({"n": us.len(), "p50_us": at(0.5), "p95_us": at(0.95), "min_us": at(0.0)})
}

fn time(n: usize, mut f: impl FnMut()) -> Value {
    summary(
        (0..n)
            .map(|_| {
                let start = Instant::now();
                f();
                start.elapsed().as_secs_f64() * 1e6
            })
            .collect(),
    )
}

const GROW: (&str, &[&str]) = ("grow", &["path([{x: 1, y: 2}, {x: 3, y: 4}])", "10"]);

fn main() {
    let helper = std::env::args().nth(1).expect("path of the helper");
    let helper = Path::new(&helper);
    let start = || Client::start(helper, None);
    let shapes = shapes();
    // Let the OS cache and any scanner see the file before timing it.
    for _ in 0..5 {
        start().hello();
    }

    let spawn = time(40, || drop(start().hello()));
    let one_shot = time(40, || {
        let mut h = start();
        let id = h.load(&shapes, SHAPES).unwrap();
        h.call(id, GROW.0, GROW.1).unwrap();
    });

    let mut h = start();
    h.hello();
    let idle = memory(&h);
    let id = h.load(&shapes, SHAPES).unwrap();
    for _ in 0..200 {
        h.call(id, GROW.0, GROW.1).unwrap();
    }
    let hello = time(3000, || drop(h.hello()));
    let mut inside = Vec::new();
    let warm_grow = time(3000, || {
        let r = h.call(id, GROW.0, GROW.1).unwrap();
        inside.push((r.stat("instantiate_us") + r.stat("call_us")) as f64);
    });
    let warm_sum = time(3000, || drop(h.call(id, "sum", &["[1, 2, 3]"]).unwrap()));
    let big = format!("\"{}\"", "a".repeat(65_000));
    let warm_big = time(500, || {
        drop(h.call(id, "caption", &[&big, "\"\""]).unwrap())
    });
    let warm_memory = memory(&h);
    let reload = time(30, || {
        h.load(&shapes, SHAPES).unwrap();
    });

    let compiled = |bytes: &[u8]| {
        let mut h = start();
        let done = h.load_within(bytes, &["f"], Duration::from_secs(20));
        let us = done.as_ref().ok().map(|d| d.1);
        json!({"bytes": bytes.len(), "compile_us": us, "error": done.err(), "memory": memory(&h)})
    };
    let tiny = compiled(&bulky(1, 1));
    let many = compiled(&bulky(500, 400));
    let one = compiled(&bulky(1, 20_000));
    let one_mib = compiled(&bulky(1, 54_000));
    let largest = compiled(&bulky(1, 170_000));

    let mut engine = Vec::new();
    for (optimize, parallel) in [(true, false), (true, true), (false, false)] {
        let options = Options {
            optimize,
            parallel,
            ..Options::default()
        };
        let new = time(20, || drop(Runtime::new(options.clone()).unwrap()));
        let r = Runtime::new(options).unwrap();
        let compile = time(30, || drop(r.compile(&shapes).unwrap()));
        let check = time(100, || r.check(&shapes).unwrap());
        let c = r.compile(&shapes).unwrap();
        let args: Vec<String> = GROW.1.iter().map(|s| s.to_string()).collect();
        let fresh = time(3000, || {
            r.call(&c, 1, GROW.0, &args, Duration::from_secs(5))
                .result
                .unwrap();
        });
        let reuse = r.reuse(&c, GROW.0, &args, 3000).unwrap().as_secs_f64() * 1e6;
        engine.push(json!({
            "optimize": optimize, "parallel": parallel, "engine_new": new, "check": check,
            "check_and_compile": compile, "fresh_call": fresh, "reused_instance_mean_us": (reuse * 10.0).round() / 10.0,
        }));
    }

    let result = json!({
        "component_bytes": shapes.len(),
        "process": {
            "spawn_and_handshake": spawn, "one_shot_spawn_compile_call": one_shot,
            "warm_handshake": hello, "warm_grow": warm_grow, "warm_grow_inside_helper": summary(inside),
            "warm_sum": warm_sum, "warm_caption_65000_bytes": warm_big, "warm_load": reload,
            "memory_idle": idle, "memory_after_calls": warm_memory,
        },
        "compile_limits": {"smallest": tiny, "many_functions": many, "one_function": one, "one_1_mib_function": one_mib, "one_largest_function": largest},
        "in_process": engine,
    });
    println!("{}", serde_json::to_string_pretty(&result).unwrap());
}

#[cfg(windows)]
fn memory(h: &Client) -> Value {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::ProcessStatus::*;
    unsafe {
        let mut m: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        assert_ne!(
            K32GetProcessMemoryInfo(h.child.as_raw_handle(), &mut m, size_of_val(&m) as u32),
            0
        );
        json!({"rss_kib": m.WorkingSetSize >> 10, "peak_rss_kib": m.PeakWorkingSetSize >> 10, "peak_commit_kib": m.PeakPagefileUsage >> 10})
    }
}

#[cfg(not(windows))]
fn memory(_: &Client) -> Value {
    Value::Null
}
