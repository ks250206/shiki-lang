//! One optional report per driver invocation. Keep this out of the cache keys,
//! the trace protocol and the pure checker. All output is best effort.
use serde::Serialize;
use std::{cell::RefCell, collections::BTreeMap, fs, io::Write, path::Path, time::Instant};

thread_local! {
    static ACTIVE: RefCell<Option<Report>> = const { RefCell::new(None) };
}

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
            full_check: BTreeMap::new(),
            timings_us: ["load", "parse", "resolve", "typecheck", "restore", "key"]
                .map(|p| (p, 0))
                .into(),
        },
        json,
        sidecar,
        disabled,
        start,
        since: start,
        phase: "",
        keys: BTreeMap::new(),
    }));
}

pub fn enabled() -> bool {
    ACTIVE.with_borrow(Option::is_some)
}

// An external compiler owns its own clock and writes the only report.
pub fn forward(args: &mut Vec<String>) {
    if matches!(args.first().map(String::as_str), Some("check" | "test"))
        && let Some(report) = ACTIVE.take()
    {
        args.push(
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
            _ => &mut self.summary.module,
        }
    }

    fn phase(&mut self, next: &str) {
        let now = Instant::now();
        if let Some(time) = self.summary.timings_us.get_mut(self.phase) {
            *time += (now - self.since).as_nanos() as u64;
        }
        self.since = now;
        self.phase = match next {
            "load" => "load",
            "parse" => "parse",
            "resolve" => "resolve",
            "typecheck" => "typecheck",
            "restore" => "restore",
            _ => "",
        };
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
            ["full", why, remaining] => {
                let why = reason(why);
                *self.summary.full_check.entry(why.into()).or_default() += 1;
                self.summary
                    .module
                    .skip(why, remaining.parse().unwrap_or_default());
                self.phase("typecheck");
            }
            ["store_skipped", stage, why, n] => {
                self.stage(stage)
                    .store_skipped(why, n.parse().unwrap_or_default());
            }
            ["decode_fallback", hits, pending] => {
                // Only one payload was rejected. Even previously decoded
                // tables are discarded when the whole package is rechecked.
                let stage = &mut self.summary.module;
                let Ok(hits) = hits.parse::<usize>() else {
                    return;
                };
                if hits == 0 || hits > stage.hit {
                    return;
                }
                stage.hit -= hits;
                stage.restore_failed += hits;
                stage.reason("restore_failed", "decode", 1);
                stage.reason("restore_failed", "decode_fallback", hits - 1);
                stage.store_skipped("decode_fallback", pending.parse().unwrap_or_default());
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
        self.phase("");
        let s = &mut self.summary;
        for stage in [&mut s.import, &mut s.graph, &mut s.module] {
            if stage.queried() + stage.not_queried == 0 {
                stage.skip("not_reached", 1);
            }
        }
        s.timings_us
            .insert("total", self.start.elapsed().as_nanos() as u64);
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

pub(super) fn measure_key<T>(make: impl FnOnce() -> T) -> T {
    if !enabled() {
        return make();
    }
    let start = Instant::now();
    let result = make();
    ACTIVE.with_borrow_mut(|slot| {
        if let Some(r) = slot {
            *r.summary.timings_us.get_mut("key").unwrap() += start.elapsed().as_nanos() as u64;
        }
    });
    result
}

pub(super) fn read(kind: &str, key: &str) -> Option<String> {
    let start = enabled().then(Instant::now);
    let data = super::load(key);
    let elapsed = start.map(|t| t.elapsed());
    // The legacy trace describes the raw read. Validate the check marker
    // for every consumer, independently of whether a report is requested.
    super::trace(kind, key, data.is_ok());
    let data = data.and_then(|data| {
        if data.is_empty() {
            Err("empty")
        } else if kind == "graph check" && !matches!(data.as_str(), "ok" | "host\0ok") {
            Err("schema")
        } else {
            Ok(data)
        }
    });
    ACTIVE.with_borrow_mut(|slot| {
        let (Some(r), Some(elapsed)) = (slot, elapsed) else {
            return data.ok();
        };
        let stage = match kind.split(' ').next().unwrap_or_default() {
            "imports" => "import",
            "graph" => "graph",
            _ => "module",
        };
        r.keys.insert(key.into(), stage);
        *r.summary.timings_us.get_mut("restore").unwrap() += elapsed.as_nanos() as u64;
        let stage = r.stage(stage);
        match data {
            Ok(data) => {
                stage.hit += 1;
                if kind == "graph check" && data == "host\0ok" {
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
