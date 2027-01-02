//! Opt-in report of the native optimizations that were refused (#1238).
//!
//! `SHIKI_NATIVE_OPT_REPORT=1` writes one line of JSON per native module to
//! stderr. Any other value is a file that receives the line at its end, and
//! an unset, empty or `0` value disables the report. It only reads what the
//! passes decide, so neither the decisions nor the code depend on it.
//!
//! A pass names its reason as a constant where it gives up. The report is the
//! only reader. Without one, [`refuse`] and the others test a flag and return:
//! work for the report alone belongs in their closures, in [`explain`] or behind
//! [`enabled`]. The emitted code is never involved.
//!
//! The passes reach the report of their module through the thread, in a
//! [`Scope`]. Between the optimizer and the code generator, the verified program
//! owns it, so several modules can be between the two.
//!
//! A pass may look at a function again, e.g. SROA after bounds elimination. Each
//! [`enter`] then starts over, so the counts describe the last decision.
#![cfg_attr(target_family = "wasm", allow(dead_code))]
use std::{
    cell::RefCell,
    collections::BTreeMap,
    ffi::OsString,
    fs::{File, TryLockError},
    io::{self, Write},
    sync::{Mutex, OnceLock, PoisonError},
    time::{Duration, Instant},
};

pub const REPORT_ENV: &str = "SHIKI_NATIVE_OPT_REPORT";

/// Why a pass gave up, in kebab case.
pub(crate) type Reason = &'static str;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Pass {
    /// Call sites, by caller (`inline.rs`).
    Inline,
    /// Groups of connected aggregates (`sroa.rs`).
    Sroa,
    /// Flows of records that own collections (`sroa/states.rs`).
    States,
    /// Functions that keep a Slot frame (`slots/direct.rs`).
    DirectCall,
    /// Records at direct call boundaries (`slots/fields.rs`).
    Fields,
    /// Loops without a counted copy (`slots/version.rs`).
    CountedLoop,
    /// Loops without a general copy (`slots/general.rs`).
    GeneralLoop,
}

const PASSES: [(Pass, &str); 7] = [
    (Pass::Inline, "inline"),
    (Pass::Sroa, "sroa"),
    (Pass::States, "states"),
    (Pass::DirectCall, "direct-call"),
    (Pass::Fields, "fields"),
    (Pass::CountedLoop, "counted-loop"),
    (Pass::GeneralLoop, "general-loop"),
];

#[derive(Clone, Debug, Default)]
struct Entry {
    name: String,
    accepted: usize,
    /// (reason, subject, whether the site is in a loop) and its count.
    refused: BTreeMap<(Reason, String, bool), usize>,
}

/// What the passes decided about one module.
#[derive(Clone, Debug, Default)]
pub(crate) struct Report {
    entries: BTreeMap<(Pass, usize), Entry>,
    /// The function that each pass is looking at.
    current: BTreeMap<Pass, usize>,
    /// Name, spent units and limit of each shared budget.
    budgets: BTreeMap<&'static str, (usize, usize)>,
}

thread_local! {
    /// The report of the innermost [`Scope`].
    static REPORT: RefCell<Option<Box<Report>>> = const { RefCell::new(None) };
    /// Replaces the environment variable on this thread.
    static CAPTURED: RefCell<Option<String>> = const { RefCell::new(None) };
}

fn destination(value: Option<OsString>) -> Option<OsString> {
    value.filter(|v| !v.is_empty() && v != "0")
}

/// Read once per process. Compilation must not depend on a later change.
fn requested() -> Option<&'static OsString> {
    static SINK: OnceLock<Option<OsString>> = OnceLock::new();
    SINK.get_or_init(|| destination(std::env::var_os(REPORT_ENV)))
        .as_ref()
}

/// Whether the environment asks for a report. A cached artifact has none.
pub fn is_requested() -> bool {
    requested().is_some()
}

/// Whether the passes on this thread should explain themselves.
#[inline]
pub(crate) fn enabled() -> bool {
    REPORT.with_borrow(Option::is_some)
}

/// Work that only a report needs. The tests count it, because there must be none
/// without a report.
#[inline]
pub(crate) fn working() {
    #[cfg(test)]
    tests::WORK.set(tests::WORK.get() + 1);
}

/// Change the report of the module, if there is one.
fn with(f: impl FnOnce(&mut Report)) {
    REPORT.with_borrow_mut(|r| {
        if let Some(r) = r {
            working();
            f(r);
        }
    });
}

/// `pass` starts to look at function `id`.
pub(crate) fn enter(pass: Pass, id: usize, name: &str) {
    with(|r| {
        r.current.insert(pass, id);
        let name = name.to_owned();
        r.entries.insert(
            (pass, id),
            Entry {
                name,
                ..Entry::default()
            },
        );
    });
}

fn update(pass: Pass, f: impl FnOnce(&mut Entry)) {
    with(|r| {
        let id = r.current.get(&pass).copied();
        if let Some(entry) = id.and_then(|id| r.entries.get_mut(&(pass, id))) {
            f(entry);
        }
    });
}

/// `site` tells whether the refused site is in a loop, and its subject, e.g. a
/// callee, a type or a loop header.
pub(crate) fn refuse(pass: Pass, reason: Reason, site: impl FnOnce() -> (bool, String)) {
    if enabled() {
        let (looped, subject) = site();
        update(pass, |e| {
            *e.refused.entry((reason, subject, looped)).or_default() += 1;
        });
    }
}

/// A reason that takes work to find. Without a report nobody reads it.
pub(crate) fn explain(reason: impl FnOnce() -> Reason) -> Reason {
    if enabled() {
        working();
        reason()
    } else {
        "unexplained"
    }
}

pub(crate) fn accept(pass: Pass) {
    update(pass, |e| e.accepted += 1);
}

/// [`refuse`] for a pass that looks at all functions together.
pub(crate) fn refuse_in(pass: Pass, id: usize, reason: Reason, subject: impl FnOnce() -> String) {
    with(|r| {
        r.current.insert(pass, id);
    });
    refuse(pass, reason, || (false, subject()));
}

pub(crate) fn accept_in(pass: Pass, id: usize) {
    with(|r| {
        r.current.insert(pass, id);
    });
    accept(pass);
}

/// Return to one site in function `id` that `pass` refused before, and forget
/// this refusal. All of it has to match: other sites may have the same subject.
pub(crate) fn overturn(pass: Pass, id: usize, reason: Reason, looped: bool, subject: &str) {
    with(|r| {
        r.current.insert(pass, id);
    });
    update(pass, |e| {
        let site = (reason, subject.to_owned(), looped);
        debug_assert!(e.refused.contains_key(&site), "{site:?}");
        if let Some(n) = e.refused.get_mut(&site) {
            *n -= 1;
            if *n == 0 {
                e.refused.remove(&site);
            }
        }
    });
}

/// Return to function `id`, and forget what `pass` refused there for the
/// chosen subjects.
pub(crate) fn retract(pass: Pass, id: usize, chosen: impl Fn(&str) -> bool) {
    with(|r| {
        r.current.insert(pass, id);
    });
    update(pass, |e| {
        e.refused.retain(|(_, subject, _), _| !chosen(subject))
    });
}

/// Forget what succeeded in all functions, because `pass` starts over.
pub(crate) fn withdraw(pass: Pass) {
    with(|r| {
        for (_, e) in r.entries.iter_mut().filter(|((p, _), _)| *p == pass) {
            e.accepted = 0;
        }
    });
}

/// Forget the refusals of the current function, but not what succeeded. A pass
/// that repeats itself reports what its last round left.
pub(crate) fn restart(pass: Pass) {
    update(pass, |e| e.refused.clear());
}

/// Return to function `id` after others, and forget its refusals like
/// [`restart`]. The inliner looks at the loops of a function one by one.
pub(crate) fn revisit(pass: Pass, id: usize) {
    with(|r| {
        r.current.insert(pass, id);
    });
    restart(pass);
}

/// Keep the report for [`restore`], because a pass may undo its next steps.
pub(crate) fn save() -> Option<Box<Report>> {
    REPORT.with_borrow(|r| {
        r.as_ref().map(|r| {
            working();
            r.clone()
        })
    })
}

/// Forget what the passes reported since [`save`].
pub(crate) fn restore(saved: Option<Box<Report>>) {
    if let Some(saved) = saved {
        with(|r| *r = *saved);
    }
}

pub(crate) fn budget(name: &'static str, spent: usize, limit: usize) {
    with(|r| {
        r.budgets.insert(name, (spent, limit));
    });
}

/// The passes on this thread report here until the scope ends, and then to the
/// scope around it. Dropped early, as on an error, it discards its report.
pub(crate) struct Scope(Option<Box<Report>>);

/// Continue `report`, or start one. This does nothing unless one is requested.
pub(crate) fn scope(report: Option<Box<Report>>) -> Scope {
    let active = requested().is_some() || CAPTURED.with_borrow(Option::is_some);
    Scope(REPORT.replace(active.then(|| report.unwrap_or_default())))
}

impl Scope {
    /// End the scope and keep its report for a later one.
    pub(crate) fn take(self) -> Option<Box<Report>> {
        REPORT.take()
    }

    /// End the scope and write its report.
    pub(crate) fn finish(self) {
        let Some(report) = REPORT.take() else {
            return;
        };
        let mut line = render(&report);
        line.push('\n');
        let captured =
            CAPTURED.with_borrow_mut(|out| out.as_mut().map(|out| out.push_str(&line)).is_some());
        if !captured && let Some(to) = requested() {
            write(to, &line);
        }
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        REPORT.set(self.0.take());
    }
}

/// Write a whole line. A line can exceed what the system writes at once, so
/// threads wait for a mutex, and processes for an advisory lock on the
/// destination. A report that cannot be written must not fail the build.
fn write(to: &OsString, line: &str) {
    static LINE: Mutex<()> = Mutex::new(());
    let _line = LINE.lock().unwrap_or_else(PoisonError::into_inner);
    if to == "1" {
        let mut stderr = io::stderr().lock();
        let _locked = reopen_stderr().inspect(lock);
        let _ = stderr.write_all(line.as_bytes());
        return;
    }
    let file = File::options()
        .create(true)
        .append(true)
        // Windows does not lock a handle that can only append.
        .read(cfg!(windows))
        .open(to);
    let written = file.and_then(|mut f| {
        lock(&f);
        f.write_all(line.as_bytes())
    });
    if let Err(e) = written {
        // Unlike `eprintln!`, this does not panic if stderr fails too.
        let _ = writeln!(io::stderr(), "{REPORT_ENV}: {}: {e}", to.display());
    }
}

/// Wait for the other writers of `file`, and exclude them until it is closed.
/// Some destinations have no lock, and a caller such as `flock log shiki build`
/// can hold this one until the build ends. Write the line then all the same.
fn lock(file: &File) {
    let end = Instant::now() + Duration::from_secs(10);
    while matches!(file.try_lock(), Err(TryLockError::WouldBlock)) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// A second handle of stderr, only to lock it. Processes inherit one handle of
/// stderr, and a lock on that would belong to all of them.
fn reopen_stderr() -> Option<File> {
    #[cfg(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Do not wait for the reader of a pipe that is gone.
        const O_NONBLOCK: i32 = 0o4000;
        let mut options = File::options();
        options.append(true).custom_flags(O_NONBLOCK);
        options.open("/proc/self/fd/2").ok()
    }
    #[cfg(not(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )))]
    None
}

/// One line with sorted keys. Equal inputs give equal bytes.
fn render(report: &Report) -> String {
    use serde_json::{Map, Value, json};
    let mut passes = Map::new();
    for (pass, name) in PASSES {
        let entries = || {
            let all = report.entries.iter();
            all.filter(move |((p, _), _)| *p == pass).map(|(_, e)| e)
        };
        let mut reasons = BTreeMap::<Reason, usize>::new();
        for ((reason, ..), n) in entries().flat_map(|e| &e.refused) {
            *reasons.entry(reason).or_default() += n;
        }
        passes.insert(
            name.to_owned(),
            json!({
                "accepted": entries().map(|e| e.accepted).sum::<usize>(),
                "refused": reasons.values().sum::<usize>(),
                "reasons": reasons,
            }),
        );
    }
    let functions: Vec<_> = report
        .entries
        .iter()
        .filter(|(_, e)| e.accepted > 0 || !e.refused.is_empty())
        .map(|((pass, id), e)| {
            let refusals: Vec<_> = e
                .refused
                .iter()
                .map(|((reason, subject, looped), count)| {
                    json!({"reason": reason, "subject": subject, "loop": looped, "count": count})
                })
                .collect();
            json!({
                "pass": PASSES.iter().find(|(p, _)| p == pass).unwrap().1,
                "function": e.name,
                "id": id,
                "accepted": e.accepted,
                "refusals": refusals,
            })
        })
        .collect();
    let budgets: BTreeMap<_, _> = report
        .budgets
        .iter()
        .map(|(name, (spent, limit))| (name, json!({"spent": spent, "limit": limit})))
        .collect();
    let mut out = Map::new();
    out.insert("schema".into(), Value::from("shiki-native-opt-report/1"));
    out.insert("passes".into(), passes.into());
    out.insert("budgets".into(), json!(budgets));
    out.insert("functions".into(), functions.into());
    Value::Object(out).to_string()
}

/// Run `f` and return the reports of the modules it compiled on this thread,
/// one per line, instead of writing them.
pub fn capture<T>(f: impl FnOnce() -> T) -> (T, String) {
    struct Restore(Option<String>);
    impl Drop for Restore {
        fn drop(&mut self) {
            CAPTURED.set(self.0.take());
        }
    }
    let restore = Restore(CAPTURED.replace(Some(String::new())));
    let out = f();
    let text = CAPTURED.take().unwrap_or_default();
    drop(restore);
    (out, text)
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use super::*;
    use crate::{check, ir, native_codegen};
    use serde_json::Value;
    use std::{
        cell::Cell,
        process::{Command, Output, Stdio},
    };

    thread_local! {
        /// How often the passes worked for a report on this thread.
        pub(super) static WORK: Cell<usize> = const { Cell::new(0) };
    }

    /// `greedy` spends the budget of one caller, and the others that of the
    /// module.
    fn exhausted() -> String {
        let steps = "    y = (y * 31 + x) % 1009\n".repeat(12);
        let mut src = format!("fn leaf(x: Int) -> Int {{\n    let mut y = x\n{steps}    y\n}}\n");
        let calls = |n| "    s = leaf(s)\n".repeat(n);
        let mut main = String::new();
        for (name, n) in [("greedy".into(), 12)]
            .into_iter()
            .chain((0..60).map(|i| (format!("f{i}"), 2)))
        {
            src += &format!(
                "fn {name}(x: Int) -> Int {{\n    let mut s = x\n{}    s\n}}\n",
                calls(n)
            );
            main += &format!("    s = {name}(s)\n");
        }
        src + "fn main() {\n    let mut s = 1\n" + &main + "    assert s < 1009\n}\n"
    }

    const LARGE: &str = "
struct Wide {
    f0: Int, f1: Int, f2: Int, f3: Int, f4: Int, f5: Int, f6: Int, f7: Int, f8: Int, f9: Int,
    f10: Int, f11: Int, f12: Int, f13: Int, f14: Int, f15: Int, f16: Int, f17: Int, f18: Int,
    f19: Int, f20: Int, f21: Int, f22: Int, f23: Int, f24: Int, f25: Int, f26: Int, f27: Int,
    f28: Int, f29: Int, f30: Int, f31: Int, f32: Int
}
fn turn(w: Wide, n: Int) -> Wide {
    if n == 0 { return w }
    let v = turn(w, n - 1)
    Wide {
        f0: v.f32, f1: v.f0, f2: v.f1, f3: v.f2, f4: v.f3, f5: v.f4, f6: v.f5, f7: v.f6,
        f8: v.f7, f9: v.f8, f10: v.f9, f11: v.f10, f12: v.f11, f13: v.f12, f14: v.f13,
        f15: v.f14, f16: v.f15, f17: v.f16, f18: v.f17, f19: v.f18, f20: v.f19, f21: v.f20,
        f22: v.f21, f23: v.f22, f24: v.f23, f25: v.f24, f26: v.f25, f27: v.f26, f28: v.f27,
        f29: v.f28, f30: v.f29, f31: v.f30, f32: v.f31
    }
}
fn main() {
    let w = Wide {
        f0: 1, f1: 2, f2: 3, f3: 4, f4: 5, f5: 6, f6: 7, f7: 8, f8: 9, f9: 10, f10: 11,
        f11: 12, f12: 13, f13: 14, f14: 15, f15: 16, f16: 17, f17: 18, f18: 19, f19: 20,
        f20: 21, f21: 22, f22: 23, f23: 24, f24: 25, f25: 26, f26: 27, f27: 28, f28: 29,
        f29: 30, f30: 31, f31: 32, f32: 33
    }
    let v = turn(w, 4)
    assert v.f0 + v.f1 == 61
}
";

    const BRANCHING: &str = "
fn clipped(xs: Array[Int]) -> Int {
    let mut s = 0
    for i in 0..<xs.len() {
        if xs[i] > 2 { s = s + xs[i] } else { s = s - 1 }
    }
    s
}
fn main() { assert clipped([1, 2, 3, 4]) == 5 }
";

    const MIXED: &str = "
struct Row { id: Int, links: Array[Int] }
struct Name { id: Int, text: String }
fn renumber(rows: Array[Row]) -> Array[Row] {
    let mut out = rows
    for i in 0..<out.len() { out[i] = Row { id: i * 2, links: out[i].links } }
    out
}
fn total(names: Array[Name]) -> Int {
    let mut s = 0
    for i in 0..<names.len() { s = s + names[i].id }
    s
}
fn main() {
    let rows = renumber([Row { id: 1, links: [] }, Row { id: 1, links: [0] }])
    assert rows[1].id == 2
    assert total([Name { id: 1, text: \"a\" }, Name { id: 2, text: \"b\" }]) == 3
}
";

    /// As above, but an array comes from elsewhere, and a string is read.
    const REPLACED: &str = "
struct Row { id: Int, links: Array[Int] }
struct Name { id: Int, text: String }
fn relink(rows: Array[Row], links: Array[Int]) -> Array[Row] {
    let mut out = rows
    for i in 0..<out.len() { out[i] = Row { id: out[i].id, links: links } }
    out
}
fn width(names: Array[Name], log: Array[Int]) -> Array[Int] {
    let mut out = log
    for i in 0..<names.len() {
        if names[i].text.len() > 1 { out[0] = out[0] + names[i].id }
    }
    out
}
fn main() {
    let rows = relink([Row { id: 1, links: [] }, Row { id: 1, links: [0] }], [7])
    assert rows[1].links[0] == 7
    assert width([Name { id: 1, text: \"ab\" }, Name { id: 2, text: \"c\" }], [0])[0] == 1
}
";

    /// A loop carries a record with two arrays, also across a call.
    const STATE: &str = "
struct State { a: Array[Int], b: Array[Int], n: Int }
fn write(s: State, i: Int) -> State {
    let mut b = s.b
    b[i % 2] = s.n
    State { a: s.a, b: b, n: s.n + 1 }
}
fn turn(s: State, i: Int) -> State {
    if i == 0 { return s }
    let t = turn(s, i - 1)
    write(State { a: t.b, b: t.a, n: t.n }, i)
}
fn run(s: State, rounds: Int) -> State {
    let mut t = s
    for i in 0..<rounds {
        let mut a = t.a
        a[0] = i
        t = State { a: a, b: t.b, n: t.n + a[1] }
    }
    t
}
fn keep(s: State) -> State { State { a: s.b, b: s.a, n: 0 } }
fn main() {
    let s = run(turn(State { a: [1, 2], b: [3, 4], n: 0 }, 9), 5)
    assert keep(s).n + s.n > 0
}
";

    /// The join after the `if` compares a parameter with a length, as the
    /// header of a counted loop does.
    const ACYCLIC: &str = "
fn pick(xs: Array[Int], n: Int) -> Int {
    let i = if n > 2 { 0 } else { 1 }
    if i < xs.len() { return xs[i] }
    -1
}
fn main() { assert pick([4, 3], 3) == 4 }
";

    /// `Pair` is split in the first round, and then the frame of `turn` is too
    /// large for a direct call. No function is left for a second selection.
    const OVERSIZED: &str = "
struct Wide {
    f0: Int, f1: Int, f2: Int, f3: Int, f4: Int, f5: Int, f6: Int, f7: Int, f8: Int, f9: Int,
    f10: Int, f11: Int, f12: Int, f13: Int, f14: Int, f15: Int, f16: Int, f17: Int, f18: Int,
    f19: Int, f20: Int, f21: Int, f22: Int, f23: Int, f24: Int, f25: Int, f26: Int, f27: Int,
    f28: Int, f29: Int, f30: Int, f31: Int, f32: Int
}
struct Pair { a: Int, b: Int }
fn turn(w: Wide, p: Pair, n: Int) -> Wide {
    if n == 0 { return w }
    let v = turn(w, Pair { a: p.b, b: p.a }, n - 1)
    Wide {
        f0: v.f32 + p.a, f1: v.f0, f2: v.f1, f3: v.f2, f4: v.f3, f5: v.f4, f6: v.f5, f7: v.f6,
        f8: v.f7, f9: v.f8, f10: v.f9, f11: v.f10, f12: v.f11, f13: v.f12, f14: v.f13,
        f15: v.f14, f16: v.f15, f17: v.f16, f18: v.f17, f19: v.f18, f20: v.f19, f21: v.f20,
        f22: v.f21, f23: v.f22, f24: v.f23, f25: v.f24, f26: v.f25, f27: v.f26, f28: v.f27,
        f29: v.f28, f30: v.f29, f31: v.f30, f32: v.f31
    }
}
fn main() {
    let w = Wide {
        f0: 1, f1: 2, f2: 3, f3: 4, f4: 5, f5: 6, f6: 7, f7: 8, f8: 9, f9: 10, f10: 11,
        f11: 12, f12: 13, f13: 14, f14: 15, f15: 16, f16: 17, f17: 18, f18: 19, f19: 20,
        f20: 21, f21: 22, f22: 23, f23: 24, f24: 25, f25: 26, f26: 27, f27: 28, f28: 29,
        f29: 30, f30: 31, f31: 32, f32: 33
    }
    assert turn(w, Pair { a: 1, b: 2 }, 4).f0 > 0
}
";

    /// Only records of scalars have lanes, and `Color` is an enum.
    // `fill` keeps its frame for the loop.
    const TICKET: &str = "
enum Color { Red, Green, Mix(Color, Color) }
struct Ticket { c: Color, m: Map[Int, Int], n: Int }
fn read(t: Ticket, n: Int) -> Int {
    if n == 0 { return t.n }
    read(t, n - 1) + 1
}
fn turn(t: Ticket, k: Int) -> Ticket {
    Ticket { c: Color.Mix(t.c, Color.Green), m: t.m, n: t.n + t.m.get(k).unwrap_or(1) }
}
fn fill(t: Ticket, xs: Array[Int]) -> Ticket {
    let mut s = t
    for x in xs { s = Ticket { c: s.c, m: s.m.insert(x, s.n), n: s.n + x } }
    s
}
fn main() {
    let m: Map[Int, Int] = Map.new()
    let mut t = Ticket { c: Color.Red, m: m, n: 3 }
    for i in 0..<3 { t = fill(turn(t, i), [i, 2]) }
    assert read(t, 4) > 7
}
";

    const PROBE: &str = "
fn count(n: Int) -> Map[Int, Int] {
    let mut m: Map[Int, Int] = Map.new()
    for i in 0..<n { m = m.insert(i % 7, m.get(i % 7).unwrap_or(0) + 1) }
    m
}
fn apply(f: fn(Int) -> Int, x: Int) -> Int { f(x) }
fn main() {
    let m = count(20)
    let g = if m.len() > 3 { fn(x: Int) { x + 1 } } else { fn(x: Int) { x + 2 } }
    assert apply(g, 1) == 2
}
";

    fn lower(src: &str) -> ir::Program<ir::core::Function> {
        let ast = if src.contains("Map[") {
            let prelude = [ir::prelude::MODULE.into()];
            let name = |_, name: &str| (0, name.into());
            let load = |_, _: &str, _| Ok(ir::prelude::stage0().into());
            shiki_syntax::load_package_with(src, &prelude, name, load)
        } else {
            shiki_syntax::parse(src)
        };
        let ast = ast.unwrap();
        let checked = check(&ast).unwrap();
        ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap()
    }

    fn emit(verified: &ir::Verified<'_>) -> Vec<u8> {
        native_codegen::verified_object(verified, |_, _| Ok(vec![0])).unwrap()
    }

    fn object(src: &str) -> Vec<u8> {
        let mut core = lower(src);
        emit(&ir::opt::verify_aot(&mut core, &ir::opt::OptConfig::all()).unwrap())
    }

    fn report(src: &str) -> Value {
        let (_, text) = capture(|| object(src));
        assert_eq!(text.lines().count(), 1, "{text}");
        serde_json::from_str(&text).unwrap()
    }

    /// Sum of `count` over the refusals of `function` in `pass`.
    fn count(report: &Value, pass: &str, function: &str, reason: &str) -> u64 {
        let functions = report["functions"].as_array().unwrap();
        functions
            .iter()
            .filter(|f| f["pass"] == pass && f["function"] == function)
            .flat_map(|f| f["refusals"].as_array().unwrap())
            .filter(|r| r["reason"] == reason)
            .map(|r| r["count"].as_u64().unwrap())
            .sum()
    }

    fn accepted(report: &Value, pass: &str, function: &str) -> u64 {
        let all = report["functions"].as_array().unwrap().iter();
        let all = all.filter(|f| f["pass"] == pass && f["function"] == function);
        all.map(|f| f["accepted"].as_u64().unwrap()).sum()
    }

    #[test]
    fn exhausted_inline_budgets_are_counted() {
        let r = report(&exhausted());
        // Two copies fit in a caller, and then it has 10 calls left.
        assert_eq!(count(&r, "inline", "greedy", "caller-budget"), 10, "{r}");
        assert_eq!(count(&r, "inline", "f0", "module-reserve"), 0, "{r}");
        assert_eq!(count(&r, "inline", "f59", "module-reserve"), 2, "{r}");
        // An attempt to take every call comes first. Once undone, it leaves no
        // count, and each call is either accepted or refused once.
        let site = |name| {
            let mut all = r["functions"].as_array().unwrap().iter();
            let f = all.find(|f| f["pass"] == "inline" && f["function"] == name);
            f.unwrap()["accepted"].as_u64().unwrap()
        };
        assert_eq!(["greedy", "f0", "f59"].map(site), [2, 2, 0], "{r}");
        let budget = &r["budgets"]["inline-program"];
        let [spent, limit] = ["spent", "limit"].map(|k| budget[k].as_u64().unwrap());
        // A reserve of 1/8 remains for the leaves of later callers.
        assert!((limit * 3 / 4..=limit * 7 / 8).contains(&spent), "{budget}");
        // The totals are the sums of the functions.
        let functions = r["functions"].as_array().unwrap();
        let inline = || functions.iter().filter(|f| f["pass"] == "inline");
        let accepted: u64 = inline().map(|f| f["accepted"].as_u64().unwrap()).sum();
        assert_eq!(r["passes"]["inline"]["accepted"], accepted);
        let refused: u64 = inline()
            .flat_map(|f| f["refusals"].as_array().unwrap())
            .map(|r| r["count"].as_u64().unwrap())
            .sum();
        assert_eq!(r["passes"]["inline"]["refused"], refused);
    }

    #[test]
    fn a_large_scalar_struct_keeps_its_box() {
        let r = report(LARGE);
        assert!(count(&r, "fields", "turn", "field-count") > 0, "{r}");
        assert_eq!(r["passes"]["fields"]["accepted"], 0);
        assert_eq!(count(&r, "sroa", "turn", "returned"), 1, "{r}");
        assert_eq!(count(&r, "inline", "turn", "recursive"), 1, "{r}");
        // The same program with a record that fits has no such refusal.
        let small = "
struct Pair { a: Int, b: Int }
fn turn(w: Pair, n: Int) -> Pair {
    if n == 0 { return w }
    let v = turn(w, n - 1)
    Pair { a: v.b, b: v.a }
}
fn main() { assert turn(Pair { a: 1, b: 2 }, 3).a == 2 }
";
        let r = report(small);
        assert_eq!(count(&r, "fields", "turn", "field-count"), 0, "{r}");
        assert!(r["passes"]["fields"]["accepted"].as_u64().unwrap() > 0);
    }

    #[test]
    fn only_a_scalar_branch_keeps_the_counted_copy() {
        // Arms that compute registers are selected or copied (#1255).
        let r = report(BRANCHING);
        assert_eq!(accepted(&r, "counted-loop", "clipped"), 1, "{r}");
        let trap = BRANCHING.replace("s - 1", "s / n");
        let trap = trap.replace("let mut s = 0", "let mut s = 0\n let n = xs.len()");
        let r = report(&trap);
        assert_eq!(accepted(&r, "counted-loop", "clipped"), 1, "{r}");
        // An arm that reads an array is not.
        let r = report(&BRANCHING.replace("s = s + xs[i]", "s = s + xs[i - 1]"));
        let counted = count(&r, "counted-loop", "clipped", "forward-branch");
        assert_eq!(counted, 1, "{r}");
        assert_eq!(r["passes"]["general-loop"]["accepted"], 1);
        let site = r["functions"].as_array().unwrap().iter();
        let site = site.flat_map(|f| f["refusals"].as_array().unwrap());
        let site = site.clone().find(|r| r["reason"] == "forward-branch");
        assert_eq!(site.unwrap()["loop"], true);
    }

    /// An inclusive bound takes any number and kind of arrays (#1264).
    #[test]
    fn inclusive_loops_have_counted_copies() {
        for (body, step, copied) in [
            ("a[m] = 0", "step", true),
            ("s += a[m]", "step", true),
            ("a[m] = b[m] + s", "step", true),
            ("x[m] = x[m] + 0.5", "2", true),
            // The bound and the step have to stay the same.
            ("a[m] = 0", "s", false),
        ] {
            let src = format!(
                "fn run(mut a: Array[Int], b: Array[Int], mut x: Array[F64], n: Int, step: Int) -> Int {{
                    let mut s = 1
                    let mut m = 0
                    while m <= n {{
                        {body}
                        m += {step}
                        s = s ^ m
                    }}
                    s + a.len() + b.len() + x.len()
                }}
                fn main() {{ assert run([1, 2], [3, 4], [0.5, 1.5], 1, 1) > 0 }}"
            );
            let r = report(&src);
            let found = accepted(&r, "counted-loop", "run");
            assert_eq!(found, u64::from(copied), "{body}: {r}");
            assert_eq!(count(&r, "counted-loop", "run", "inclusive-bound"), 0);
        }
    }

    /// A loop with a String, a call or a push keeps the arrays it only reads. The
    /// refusals of the rest do not change.
    #[test]
    fn a_loop_with_boxed_state_has_a_copy_for_its_invariant_arrays() {
        let run = |body: &str| {
            let src = format!(
                "fn run(a: Array[Int], mut w: Array[Int], f: fn(Int) -> Int) -> String {{
                    let mut log = \"\"
                    let mut i = 0
                    while i < 4 {{
                        {body}
                        i += f(i)
                    }}
                    log + w.len().to_string()
                }}
                fn main() {{ assert run([1, 2, 3, 4], [5, 6, 7, 8], fn(i) {{ 1 }}) != \"\" }}"
            );
            let r = report(&src);
            let all = r["functions"].as_array().unwrap().iter();
            let all = all.filter(|f| f["pass"] == "general-loop" && f["function"] == "run");
            let all = all.flat_map(|f| f["refusals"].as_array().unwrap());
            let all = all.map(|r| r["reason"].as_str().unwrap().to_owned());
            (accepted(&r, "general-loop", "run"), all.collect::<Vec<_>>())
        };
        let refused = |reason: &str| (0, vec![reason.to_owned()]);
        assert_eq!(run("log += a[i].to_string()"), (1, vec![]));
        assert_eq!(run("log += a[i].to_string()\n w[i] = 0"), (1, vec![]));
        assert_eq!(run("log += a[i].to_string()\n w = w.push(i)"), (1, vec![]));
        // No copy keeps an array that the loop changes.
        let changed = "log += w[i].to_string()\n w[i] = 0";
        assert_eq!(run(changed), refused("boxed-loop-state"));
        let pushed = "log += w[i].to_string()\n w = w.push(i)";
        assert_eq!(run(pushed), refused("boxed-loop-state"));
    }

    /// Eight loops of one function may have a copy (#1264).
    #[test]
    fn a_function_has_a_limited_number_of_copies() {
        let one = "for i in 0..<a.len() { s = (s * 3 + a[i]) % 997 }\n";
        for (loops, accept) in [(7, 7), (8, 8), (10, 8)] {
            let src = format!(
                "fn run(a: Array[Int]) -> Int {{ let mut s = 0\n {} s }}
                fn main() {{ assert run([1, 2]) > 0 }}",
                one.repeat(loops)
            );
            let r = report(&src);
            assert_eq!(accepted(&r, "counted-loop", "run"), accept, "{r}");
            let refused = count(&r, "counted-loop", "run", "copy-limit");
            assert_eq!(refused, loops as u64 - accept, "{r}");
        }
    }

    /// A loop over `names` with `arms` conditional stores and `ops` additions.
    fn region(names: &str, arms: usize, ops: usize) -> String {
        let names: Vec<_> = names.chars().collect();
        let list = |f: fn(char) -> String, sep| {
            let all: Vec<_> = names.iter().map(|&n| f(n)).collect();
            all.join(sep)
        };
        let params = list(|n| format!("mut {n}: Array[Int]"), ", ");
        let reads = list(|n| format!("{n}[i]"), " + ");
        let args = list(|_| "[1, 2, 3]".into(), ", ");
        let arms: String = (0..arms)
            .map(|k| format!("if s % 50 == {k} {{ a[i] = {k} }}\n"))
            .collect();
        let ops = "s = s + i\n".repeat(ops);
        format!(
            "fn run({params}) -> Int {{
                let mut s = 0
                let mut i = 0
                while i < a.len() {{
                    s = s + {reads}
                    a[i] = s
                    {ops} {arms} i += 1
                }}
                s
            }}
            fn main() {{ assert run({args}) != 1 }}"
        )
    }

    #[test]
    fn a_large_general_copy_has_to_fit_into_its_budgets() {
        let refused = |src: &str| {
            let r = report(src);
            let all = r["functions"].as_array().unwrap().iter();
            let all = all.filter(|f| f["pass"] == "general-loop" && f["function"] == "run");
            let all = all.flat_map(|f| f["refusals"].as_array().unwrap());
            all.map(|r| r["reason"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        for (names, arms, ops, reason) in [
            ("abcd", 1, 0, None),
            // More than 4 buffers, 24 blocks or 96 operations (#1255).
            ("abcdefgh", 1, 0, None),
            ("abcdefghj", 1, 0, Some("buffer-limit")),
            ("ab", 10, 0, None),
            ("ab", 40, 0, Some("too-many-blocks")),
            ("ab", 1, 120, None),
            ("ab", 1, 200, Some("too-many-operations")),
        ] {
            let found = refused(&region(names, arms, ops));
            let want: Vec<_> = reason.into_iter().collect();
            assert_eq!(found, want, "{names} {arms} {ops}");
        }
        // The second large loop of a function finds too little left.
        let src = region("ab", 1, 120);
        let at = src.find("let mut i = 0").unwrap();
        let end = src.find("s\n            }").unwrap();
        let again = src[at..end].replace("let mut i", "i");
        let src = format!("{}{again}{}", &src[..end], &src[end..]);
        assert_eq!(refused(&src), ["copy-budget"]);
    }

    #[test]
    fn large_general_copies_share_a_budget_of_the_module() {
        let one = region("ab", 1, 120);
        let (run, main) = one.split_once("fn main()").unwrap();
        let mut src = format!("fn main(){main}{run}");
        for k in 0..40 {
            src += &run.replace("fn run(", &format!("fn run{k}("));
        }
        let keep: String = (0..40)
            .map(|k| format!("assert run{k}([1, 2], [3, 4]) != 1\n"))
            .collect();
        src = src.replacen("{ assert", &format!("{{ {keep} assert"), 1);
        let r = report(&src);
        let all = &r["passes"]["general-loop"];
        let refused = all["reasons"]["module-copy-budget"].as_u64().unwrap();
        let accepted = all["accepted"].as_u64().unwrap();
        assert_eq!(refused + accepted, 41, "{all}");
        assert!(accepted > 10, "{all}");
    }

    #[test]
    fn a_frameless_loop_and_a_part_of_a_loop_have_copies() {
        let src = "
enum Op { Inc, Next, Loop(Array[Op]) }
struct Tape { cells: Array[Int], at: Int }
fn run(ops: Array[Op], t: Tape) -> Tape {
    let Tape { cells: mut cells, at: mut at } = t
    for i in 0..<ops.len() {
        match ops[i] {
            Inc => { cells[at] = cells[at] + 1 },
            Next => { at += 1 },
            Loop(body) => {
                let next = run(body, Tape { cells: cells, at: at })
                cells = next.cells
                at = next.at
            },
        }
    }
    Tape { cells: cells, at: at }
}
fn ranks(rows: Array[(Int, Int)], order: Array[Int], out: Array[Int]) -> Array[Int] {
    let mut log = out
    for i in 1..<order.len() {
        if rows[order[i]] != rows[order[i - 1]] { log = log.push(i) }
    }
    log
}
fn main() {
    let t = run([Op.Inc, Op.Loop([Op.Next, Op.Inc])], Tape { cells: [0, 0], at: 0 })
    assert t.cells[1] == 1
    assert ranks([(1, 2), (1, 3)], [0, 1, 1], []).len() == 1
}
";
        let r = report(src);
        for name in ["run", "ranks"] {
            assert_eq!(accepted(&r, "general-loop", name), 1, "{name}: {r}");
        }
        for reason in ["frameless", "row-escapes", "boxed-element"] {
            assert_eq!(count(&r, "general-loop", "run", reason), 0, "{r}");
            assert_eq!(count(&r, "general-loop", "ranks", reason), 0, "{r}");
        }
    }

    #[test]
    fn a_row_with_a_reference_is_mixed() {
        let r = report(REPLACED);
        let written = count(&r, "counted-loop", "relink", "mixed-row-write");
        assert_eq!(written, 1, "{r}");
        let read = count(&r, "general-loop", "width", "mixed-row-read");
        assert_eq!(read, 1, "{r}");
        // Scalars beside a reference are no reason (#1245).
        let r = report(MIXED);
        assert_eq!(r["passes"]["counted-loop"]["accepted"], 1, "{r}");
        for f in ["renumber", "total"] {
            for reason in ["mixed-row-write", "mixed-row-read"] {
                assert_eq!(count(&r, "counted-loop", f, reason), 0, "{r}");
            }
        }
    }

    #[test]
    fn a_state_with_two_arrays_is_split() {
        let r = report(STATE);
        let accepted = |pass: &str, name: &str| {
            let all = r["functions"].as_array().unwrap().iter();
            let all = all.filter(|f| f["pass"] == pass && f["function"] == name);
            all.map(|f| f["accepted"].as_u64().unwrap()).sum::<u64>()
        };
        assert!(accepted("states", "run") > 0, "{r}");
        assert!(accepted("fields", "turn") > 0, "{r}");
        for reason in ["multiple-owners", "nested-owner"] {
            assert_eq!(count(&r, "fields", "turn", reason), 0, "{r}");
        }
        // One call builds one record either way.
        assert_eq!(accepted("states", "keep"), 0, "{r}");
        assert_eq!(count(&r, "states", "keep", "no-saving"), 1, "{r}");
    }

    #[test]
    fn a_branch_without_a_loop_refuses_no_loop() {
        let r = report(ACYCLIC);
        // The test is void if nothing in `pick` resembles a counted loop.
        let core = lower(ACYCLIC);
        let pick = core.functions.iter();
        let pick = pick.clone().find(|f| f.signature.item.name == "pick");
        let preds = ir::opt::bounds::predecessors(pick.unwrap());
        let headers = ir::opt::bounds::loop_headers(pick.unwrap(), &preds, true);
        assert_eq!(headers.len(), 1);
        for pass in ["counted-loop", "general-loop"] {
            assert_eq!(r["passes"][pass]["refused"], 0, "{r}");
            assert_eq!(r["passes"][pass]["accepted"], 0, "{r}");
        }
        let functions = r["functions"].as_array().unwrap().iter();
        let mut sites = functions.flat_map(|f| f["refusals"].as_array().unwrap());
        assert!(sites.all(|site| site["loop"] == false), "{r}");
    }

    #[test]
    fn a_rejected_layout_leaves_no_split_fields() {
        let r = report(OVERSIZED);
        assert_eq!(
            count(&r, "direct-call", "turn", "aggregate-layout"),
            1,
            "{r}"
        );
        assert_eq!(r["passes"]["direct-call"]["accepted"], 0, "{r}");
        assert_eq!(r["passes"]["fields"]["accepted"], 0, "{r}");
        let functions = r["functions"].as_array().unwrap().iter();
        let mut fields = functions.filter(|f| f["pass"] == "fields");
        assert!(fields.all(|f| f["accepted"] == 0), "{r}");
        // The record that never fits still says why.
        assert!(count(&r, "fields", "turn", "field-count") > 0, "{r}");
    }

    #[test]
    fn a_record_can_hold_a_handle() {
        let r = report(TICKET);
        assert!(r["passes"]["direct-call"]["accepted"].as_u64().unwrap() > 0);
        assert!(r["passes"]["fields"]["accepted"].as_u64().unwrap() > 0);
        let functions = || r["functions"].as_array().unwrap().iter();
        for name in ["read", "turn", "fill"] {
            for pass in ["direct-call", "fields"] {
                let mut f = functions().filter(|f| f["pass"] == pass && f["function"] == name);
                assert!(
                    f.any(|f| f["accepted"].as_u64() > Some(0)),
                    "{name} {pass}: {r}"
                );
            }
            assert_eq!(count(&r, "direct-call", name, "parameter"), 0, "{r}");
            assert_eq!(count(&r, "fields", name, "boxed-layout"), 0, "{r}");
            assert_eq!(count(&r, "fields", name, "not-a-record"), 0, "{r}");
        }
        // The map and the enums were never candidates themselves.
        let fields = functions().filter(|f| f["pass"] == "fields");
        let mut subjects = fields.flat_map(|f| f["refusals"].as_array().unwrap());
        let own = |s: &Value| !s["subject"].as_str().unwrap_or("").contains("WgMap");
        assert!(subjects.all(|s| own(s) && s["subject"] != "Color"), "{r}");
    }

    #[test]
    fn a_preserved_probe_has_a_known_target() {
        let r = report(PROBE);
        let probes = count(&r, "inline", "count", "preserved-probe");
        assert_eq!(probes, 1, "{r}");
        assert_eq!(count(&r, "inline", "count", "unresolved-target"), 0, "{r}");
        // A parameter can be any closure, so that call is no probe.
        assert_eq!(count(&r, "inline", "apply", "unresolved-target"), 1, "{r}");
        assert_eq!(count(&r, "inline", "apply", "preserved-probe"), 0, "{r}");
    }

    #[test]
    fn an_unreachable_block_keeps_the_aggregates() {
        let src = "
struct Pair { a: Int, b: Int }
fn first(n: Int) -> Int {
    let p = Pair { a: n, b: 2 }
    if 1 < 2 { return p.a }
    p.b
}
fn main() { assert first(3) == 3 }
";
        let run = |config| {
            let mut core = lower(src);
            let (_, text) = capture(|| emit(&ir::opt::verify_aot(&mut core, &config).unwrap()));
            serde_json::from_str::<Value>(&text).unwrap()
        };
        let all = ir::opt::OptConfig::all();
        let r = run(all.disable(ir::opt::OptPass::UnreachableBlocks));
        assert_eq!(count(&r, "sroa", "first", "unreachable-block"), 1, "{r}");
        let r = run(all);
        assert_eq!(count(&r, "sroa", "first", "unreachable-block"), 0, "{r}");
    }

    #[test]
    fn modules_can_be_verified_before_the_first_is_emitted() {
        let config = ir::opt::OptConfig::all();
        let sources = [&exhausted(), OVERSIZED];
        let expected = sources.map(|src| capture(|| object(src)).1);
        // Each has both halves, and no other module has the same.
        for (text, turn) in expected.iter().zip([0, 1]) {
            let r: Value = serde_json::from_str(text).unwrap();
            assert_eq!(count(&r, "inline", "turn", "recursive"), turn, "{r}");
            assert_eq!(count(&r, "direct-call", "turn", "aggregate-layout"), turn);
            let accepted = r["passes"]["inline"]["accepted"].as_u64().unwrap();
            assert_eq!(accepted > 0, turn == 0, "{r}");
            assert!(r["budgets"]["inline-program"].is_object(), "{r}");
        }
        let [mut a, mut b] = sources.map(lower);
        let (_, text) = capture(|| {
            let a = ir::opt::verify_aot(&mut a, &config).unwrap();
            let b = ir::opt::verify_aot(&mut b, &config).unwrap();
            emit(&a);
            emit(&b);
            // The report stays with its module, in any order and again.
            emit(&a);
        });
        assert_eq!(
            text,
            [&*expected[0], &expected[1], &expected[0]].concat(),
            "the optimizer and the code generator describe different modules"
        );
        assert!(!enabled());
    }

    #[test]
    fn a_disabled_report_costs_no_work() {
        let all = [&exhausted(), LARGE, BRANCHING, MIXED, ACYCLIC, OVERSIZED];
        for src in all.into_iter().chain([TICKET, PROBE]) {
            WORK.set(0);
            object(src);
            assert_eq!(WORK.get(), 0);
            // Neither a site nor a reason is computed.
            refuse(Pass::Sroa, "none", || unreachable!());
            refuse_in(Pass::Fields, 0, "none", || unreachable!());
            explain(|| unreachable!());
            capture(|| object(src));
            assert!(WORK.get() > 0);
        }
    }

    #[test]
    fn a_report_is_deterministic_and_changes_no_code() {
        let all = [&exhausted(), LARGE, BRANCHING, MIXED, ACYCLIC, OVERSIZED];
        for src in all.into_iter().chain([TICKET, PROBE]) {
            let plain = object(src);
            let (first, one) = capture(|| object(src));
            let (second, two) = capture(|| object(src));
            assert!(plain == first && first == second);
            assert_eq!(one, two);
            assert!(one.starts_with("{") && one.ends_with("}\n"));
        }
    }

    #[test]
    fn values_of_the_variable() {
        let to = |v: &str| destination(Some(v.into()));
        assert_eq!(destination(None), None);
        assert_eq!(to(""), None);
        assert_eq!(to("0"), None);
        assert_eq!(to("1"), Some("1".into()));
        assert_eq!(to("report.json"), Some("report.json".into()));
    }

    /// The child of [`the_variable_controls_the_output`].
    #[test]
    #[ignore = "subprocess helper"]
    fn compile_in_child() {
        object(BRANCHING);
        object(MIXED);
    }

    fn helper(name: &str, value: Option<&std::ffi::OsStr>) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args(["--exact", &format!("ir::opt::refusal::tests::{name}")]);
        command
            .args(["--ignored", "--nocapture"])
            .env_remove(REPORT_ENV);
        if let Some(value) = value {
            command.env(REPORT_ENV, value);
        }
        command
    }

    fn child(value: Option<&std::ffi::OsStr>) -> Output {
        let out = helper("compile_in_child", value).output().unwrap();
        assert!(out.status.success(), "{out:?}");
        assert!(String::from_utf8_lossy(&out.stdout).contains("1 passed"));
        out
    }

    #[test]
    fn the_variable_controls_the_output() {
        for off in [None, Some("".as_ref()), Some("0".as_ref())] {
            let out = child(off);
            assert!(out.stderr.is_empty(), "{out:?}");
            assert!(!String::from_utf8_lossy(&out.stdout).contains("schema"));
        }
        let expected: String = [BRANCHING, MIXED]
            .map(|src| capture(|| object(src)).1)
            .concat();
        let out = child(Some("1".as_ref()));
        assert_eq!(String::from_utf8(out.stderr).unwrap(), expected);

        let name = format!("shiki-opt-report-{}.json", std::process::id());
        let path = std::env::temp_dir().join(name);
        std::fs::write(&path, "kept\n").unwrap();
        let out = child(Some(path.as_os_str()));
        let text = std::fs::read_to_string(&path);
        std::fs::remove_file(&path).unwrap();
        assert!(out.stderr.is_empty(), "{out:?}");
        assert_eq!(text.unwrap(), format!("kept\n{expected}"));
    }

    /// More than a pipe or a page takes at once.
    const LINE: usize = 49_000;
    const WRITERS: usize = 4;
    const LINES: usize = 25;

    /// The child of the two tests of concurrent writers.
    #[test]
    #[ignore = "subprocess helper"]
    fn write_in_child() {
        std::thread::scope(|s| {
            for k in 0..WRITERS {
                s.spawn(move || {
                    let letter = char::from(b'a' + k as u8).to_string();
                    let line = letter.repeat(LINE) + "\n";
                    for _ in 0..LINES {
                        write(requested().unwrap(), &line);
                    }
                });
            }
        });
    }

    fn assert_whole_lines(text: &str) {
        assert_eq!(text.lines().count(), WRITERS * WRITERS * LINES);
        for line in text.lines() {
            assert_eq!(line.len(), LINE);
            assert!(line.bytes().all(|b| b == line.as_bytes()[0]));
        }
    }

    #[test]
    fn concurrent_lines_of_a_file_stay_whole() {
        let name = format!("shiki-opt-lines-{}.json", std::process::id());
        let path = std::env::temp_dir().join(name);
        let _ = std::fs::remove_file(&path);
        let mut command = helper("write_in_child", Some(path.as_os_str()));
        command.stdout(Stdio::null());
        let children: Vec<_> = (0..WRITERS).map(|_| command.spawn().unwrap()).collect();
        for mut child in children {
            assert!(child.wait().unwrap().success());
        }
        let text = std::fs::read_to_string(&path);
        std::fs::remove_file(&path).unwrap();
        assert_whole_lines(&text.unwrap());
    }

    /// All processes inherit one pipe, as from a parallel build.
    #[cfg(target_os = "linux")]
    #[test]
    fn concurrent_lines_of_stderr_stay_whole() {
        let (mut reader, writer) = io::pipe().unwrap();
        let mut command = helper("write_in_child", Some("1".as_ref()));
        command.stdout(Stdio::null()).stderr(writer);
        let children: Vec<_> = (0..WRITERS).map(|_| command.spawn().unwrap()).collect();
        // The command owns the last writer of this process.
        drop(command);
        let mut text = String::new();
        io::Read::read_to_string(&mut reader, &mut text).unwrap();
        for mut child in children {
            assert!(child.wait().unwrap().success());
        }
        assert_whole_lines(&text);
    }

    /// Neither the destination nor stderr takes a byte.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_report_without_any_output_does_not_fail() {
        for to in ["/dev/full", "/nonexistent/report.json", "1"] {
            let full = File::options().write(true).open("/dev/full").unwrap();
            let mut command = helper("compile_in_child", Some(to.as_ref()));
            let out = command.stderr(full).output().unwrap();
            assert!(out.status.success(), "{to}: {out:?}");
            assert!(String::from_utf8_lossy(&out.stdout).contains("1 passed"));
        }
    }
}
