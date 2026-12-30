//! One optional report per driver invocation. Keep this out of the cache keys,
//! the trace protocol and the pure checker. All output is best effort.
use serde::Serialize;
use std::{cell::RefCell, collections::BTreeMap, fs, io::Write, path::Path, time::Instant};

thread_local! {
    static ACTIVE: RefCell<Option<Report>> = const { RefCell::new(None) };
}

// Every moment of a command belongs to exactly one of these, so they add up to
// "total". `other` has what no phase claims, such as reading the arguments.
const PHASES: [&str; 10] = [
    "load",
    "parse",
    "route",
    "resolve",
    "typecheck",
    "restore",
    "key",
    "host",
    "store",
    OTHER,
];
const OTHER: &str = "other";

#[derive(Default, Serialize)]
struct Stage {
    hit: usize,
    miss: usize,
    not_queried: usize,
    store_skipped: usize,
    restore_failed: usize,
    reasons: BTreeMap<String, BTreeMap<String, usize>>,
}

impl Stage {
    fn reason(&mut self, outcome: &str, reason: &str, count: usize) {
        if count > 0 {
            *self
                .reasons
                .entry(outcome.into())
                .or_default()
                .entry(reason.into())
                .or_default() += count;
        }
    }

    fn skip(&mut self, reason: &str, count: usize) {
        self.not_queried += count;
        self.reason("not_queried", reason, count);
    }

    fn store_skipped(&mut self, reason: &str, count: usize) {
        self.store_skipped += count;
        self.reason("store_skipped", reason, count);
    }

    fn failed(&mut self, reason: &str) {
        self.restore_failed += 1;
        self.reason("restore_failed", reason, 1);
    }

    fn queried(&self) -> usize {
        self.hit + self.miss + self.restore_failed
    }
}

#[derive(Serialize)]
struct Summary {
    #[serde(rename = "schemaVersion")]
    version: u8,
    command: String,
    import: Stage,
    graph: Stage,
    module: Stage,
    adapted: Stage,
    full_check: BTreeMap<String, usize>,
    // Accumulate nanoseconds so small lookups add up before rounding at output.
    timings_us: BTreeMap<&'static str, u64>,
}

struct Report {
    summary: Summary,
    json: bool,
    sidecar: bool,
    disabled: &'static str,
    start: Instant,
    since: Instant,
    phase: &'static str,
    // Match a failed put to the stage that requested it.
    keys: BTreeMap<String, &'static str>,
}

pub(super) fn start(args: &[String], json: bool) {
    let args = args.split(|s| s == "--").next().unwrap_or_default();
    let sidecar = args.iter().any(|s| s == "--format=json")
        || args.windows(2).any(|w| w == ["--format", "json"]);
    let disabled = if args.iter().any(|s| s == "--policy") {
        "policy"
    } else if super::disabled() {
        "no_cache"
    } else {
        "cache_unavailable"
    };
    let start = Instant::now();
    ACTIVE.set(Some(Report {
        summary: Summary {
            version: 1,
            command: args[0].clone(),
            import: Stage::default(),
            graph: Stage::default(),
            module: Stage::default(),
            adapted: Stage::default(),
            full_check: BTreeMap::new(),
            timings_us: PHASES.map(|p| (p, 0)).into(),
        },
        json,
        sidecar,
        disabled,
        start,
        since: start,
        phase: OTHER,
        keys: BTreeMap::new(),
    }));
}

pub fn enabled() -> bool {
    ACTIVE.with_borrow(Option::is_some)
}

// An external compiler owns its own clock and writes the only report.
pub fn forward(args: &mut Vec<String>) {
    if matches!(
        args.first().map(String::as_str),
        Some("check" | "test" | "run")
    ) && let Some(report) = ACTIVE.take()
    {
        args.insert(
            1,
            if report.json {
                "--cache-report=json"
            } else {
                "--cache-report"
            }
            .into(),
        );
    }
}

impl Report {
    fn stage(&mut self, name: &str) -> &mut Stage {
        match name {
            "import" => &mut self.summary.import,
            "graph" => &mut self.summary.graph,
            "adapted" => &mut self.summary.adapted,
            _ => &mut self.summary.module,
        }
    }

    fn phase(&mut self, next: &str) {
        self.elapse(self.phase);
        self.phase = PHASES.into_iter().find(|p| *p == next).unwrap_or(OTHER);
    }

    /// Give the time since the last call to `phase`.
    fn elapse(&mut self, phase: &'static str) {
        let now = Instant::now();
        *self.summary.timings_us.entry(phase).or_default() += (now - self.since).as_nanos() as u64;
        self.since = now;
    }

    fn event(&mut self, fields: &[&str]) {
        let disabled = self.disabled;
        let reason = |r| if r == "disabled" { disabled } else { r };
        match fields {
            ["phase", next] => self.phase(next),
            ["skip", stage, why, n] => {
                let why = reason(why);
                self.stage(stage).skip(why, n.parse().unwrap_or_default());
            }
            ["full", stage, why, remaining] => {
                let why = reason(why);
                *self.summary.full_check.entry(why.into()).or_default() += 1;
                self.stage(stage)
                    .skip(why, remaining.parse().unwrap_or_default());
                self.phase("typecheck");
            }
            ["store_skipped", stage, why, n] => {
                self.stage(stage)
                    .store_skipped(why, n.parse().unwrap_or_default());
            }
            ["invalid", stage, why] => {
                // The checksum passed but the self-hosted decoder rejected it.
                let stage = self.stage(stage);
                stage.hit -= 1;
                stage.failed(why);
            }
            _ => (),
        }
    }

    fn emit(mut self) {
        self.phase(OTHER);
        let s = &mut self.summary;
        // Adaptation is optional. The driver reports one graph_hit when it
        // bypasses the entire stage. A check needing no rewrites leaves it zero.
        for stage in [&mut s.import, &mut s.graph, &mut s.module] {
            if stage.queried() + stage.not_queried == 0 {
                stage.skip("not_reached", 1);
            }
        }
        // The last phase ended at `since`.
        let total = (self.since - self.start).as_nanos() as u64;
        s.timings_us.insert("total", total);
        for time in s.timings_us.values_mut() {
            *time /= 1000;
        }
        if self.sidecar {
            // Diagnostic JSON and the test runner already own stderr.
            let dir = Path::new(".shiki");
            let _ = fs::create_dir(dir);
            if fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir())
                && let Ok(mut file) = tempfile::NamedTempFile::new_in(dir)
                && serde_json::to_writer(&mut file, &serde_json::json!({"cacheReport": s})).is_ok()
            {
                let _ = file.persist(dir.join("cache-report.json"));
            }
        } else if self.json {
            let _ = writeln!(
                std::io::stderr(),
                "{}",
                serde_json::json!({"cacheReport": s})
            );
        } else {
            let mut out = std::io::stderr().lock();
            let _ = writeln!(out, "shiki cache report ({})", s.command);
            for (name, stage) in [
                ("import", &s.import),
                ("graph", &s.graph),
                ("module", &s.module),
                ("adapted", &s.adapted),
            ] {
                let _ = write!(
                    out,
                    "  {name}: hit={} miss={} not_queried={} store_skipped={} restore_failed={}",
                    stage.hit,
                    stage.miss,
                    stage.not_queried,
                    stage.store_skipped,
                    stage.restore_failed
                );
                for (outcome, counts) in &stage.reasons {
                    for (reason, n) in counts {
                        let _ = write!(out, " {outcome}({reason})={n}");
                    }
                }
                let _ = writeln!(out);
            }
            for (reason, n) in &s.full_check {
                let _ = writeln!(out, "  full check: {reason}={n}");
            }
            let _ = write!(out, "  wall time (us):");
            for (phase, time) in &s.timings_us {
                let _ = write!(out, " {phase}={time}");
            }
            let _ = writeln!(out);
        }
    }
}

pub fn finish() {
    if let Some(report) = ACTIVE.take() {
        report.emit();
    }
}

pub(super) fn event(fields: &[&str]) {
    if fields == ["finish"] {
        finish();
    } else {
        ACTIVE.with_borrow_mut(|slot| {
            if let Some(r) = slot {
                r.event(fields);
            }
        });
    }
}

/// Take the time of `work` out of the phase that it interrupts.
pub(super) fn measure<T>(phase: &'static str, work: impl FnOnce() -> T) -> T {
    let split = |phase: Option<&'static str>| {
        ACTIVE.with_borrow_mut(|slot| {
            if let Some(r) = slot {
                r.elapse(phase.unwrap_or(r.phase));
            }
        });
    };
    split(None);
    let result = work();
    split(Some(phase));
    result
}

// What `passed` in compiler/cli.shiki writes for a check: the reason to stay
// with Stage 2, then an index, a text and its pieces for each translation.
fn valid_check(data: &str) -> bool {
    let fields: Vec<&str> = data.split('\0').collect();
    match fields.as_slice() {
        ["ok"] => true,
        ["ok", reason] => !reason.is_empty(),
        ["host", _, rest @ ..] => {
            let (records, rest) = rest.as_chunks::<3>();
            !records.is_empty()
                && rest.is_empty()
                && records.iter().all(|r| r[0].parse::<usize>().is_ok())
        }
        _ => false,
    }
}

// The graph stores the unlinked core module, then an empty source map.
// Reject obsolete records before the driver's split or the host decoder.
fn valid_wasm_graph(data: &str) -> bool {
    let data = data.strip_prefix("host\0").unwrap_or(data);
    data.strip_suffix('\0').is_some_and(|hex| {
        hex.starts_with("0061736d01000000")
            && hex.len().is_multiple_of(2)
            && hex.bytes().all(|b| b.is_ascii_hexdigit())
    })
}

pub(super) fn read(kind: &str, key: &str) -> Option<String> {
    let wasm = matches!(kind, "graph build wasm" | "graph run wasm");
    let kind = if wasm {
        kind.trim_end_matches(" wasm")
    } else {
        kind
    };
    let data = measure("restore", || super::load(key));
    // The legacy trace describes the raw read. Validate the check marker
    // for every consumer, independently of whether a report is requested.
    super::trace(kind, key, data.is_ok());
    let data = data.and_then(|data| {
        if data.is_empty() {
            Err("empty")
        } else if wasm && !valid_wasm_graph(&data) || kind == "graph check" && !valid_check(&data) {
            Err("schema")
        } else {
            Ok(data)
        }
    });
    ACTIVE.with_borrow_mut(|slot| {
        let Some(r) = slot else {
            return data.ok();
        };
        let stage = match kind.split(' ').next().unwrap_or_default() {
            "imports" => "import",
            "graph" => "graph",
            "adapted" => "adapted",
            _ => "module",
        };
        r.keys.insert(key.into(), stage);
        let stage = r.stage(stage);
        match data {
            Ok(data) => {
                stage.hit += 1;
                if kind == "graph check" && data.starts_with("host\0") {
                    stage.reason("hit", "host_replay", 1);
                }
                Some(data)
            }
            Err("unknown") => {
                stage.miss += 1;
                stage.reason("miss", "unknown", 1);
                None
            }
            Err(why) => {
                stage.failed(why);
                None
            }
        }
    })
}

pub(super) fn write_failed(key: &str) {
    ACTIVE.with_borrow_mut(|slot| {
        if let Some(r) = slot
            && let Some(&stage) = r.keys.get(key)
        {
            r.stage(stage).store_skipped("write_failed", 1);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_check_entry_has_a_reason_or_whole_translations() {
        for data in [
            "ok",
            "ok\0effect group declaration",
            "host\0\x000\0text\0c4:0",
            "host\0reason\x000\0a\0\x0012\0b\0c1:0",
        ] {
            assert!(valid_check(data), "{data:?}");
        }
        for data in [
            "",
            "obsolete",
            "host",
            "host\0ok",
            "ok\0",
            "ok\0a\0b",
            "host\0\0",
            "host\0\x000\0text",
            "host\0\0x\0text\0c4:0",
            "host\0\x000\0text\0c4:0\x001",
        ] {
            assert!(!valid_check(data), "{data:?}");
        }
    }

    #[test]
    fn nested_measurements_take_their_time_from_the_phase() {
        start(&["check".into()], true);
        let pause = || std::thread::sleep(std::time::Duration::from_millis(20));
        event(&["phase", "load"]);
        pause();
        measure("key", pause);
        event(&["phase", "unknown"]);
        let report = ACTIVE.take().unwrap();
        let times = &report.summary.timings_us;
        assert!(times["load"] >= 20_000_000 && times["key"] >= 20_000_000);
        let total = (report.since - report.start).as_nanos() as u64;
        assert_eq!(times.values().sum::<u64>(), total);
        assert_eq!(report.phase, OTHER);
    }
}
