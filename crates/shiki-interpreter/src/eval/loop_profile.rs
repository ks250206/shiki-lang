//! Dynamic loop nesting is local to an evaluator. Task workers share the
//! aggregate rows, never the parent's running clocks.
use super::{Checked, Env, Eval, FunctionStats, Profile, Value, Vm};
use shiki_syntax::{Expr, ExprKind, Fallible, Function, LoopForm, Span};
use std::{
    collections::{BTreeMap, HashMap},
    io::Write,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

pub struct LoopProfile {
    pub functions: BTreeMap<Span, FunctionStats>,
    pub loops: Vec<LoopStats>,
}

#[derive(Debug, Default)]
pub struct LoopStats {
    pub id: usize,
    pub parent_id: Option<usize>,
    pub depth: usize,
    pub span: Span,
    pub function: String,
    pub kind: &'static str,
    pub route: &'static str,
    /// Whether a plain run compiles the loop with the function around it,
    /// although the profile, which measures the function alone, walks it.
    pub route_changed: bool,
    pub entries: u64,
    pub iterations: u64,
    pub inclusive: Duration,
    pub self_time: Duration,
    pub allocations: u64,
    pub allocated_bytes: u64,
}

#[derive(Default)]
struct Rows {
    ids: BTreeMap<(Option<usize>, Span, &'static str), usize>,
    stats: Vec<LoopStats>,
}

struct Active {
    id: usize,
    start: Instant,
    before: (u64, u64),
    children: Duration,
    counter: usize,
    iterations: u64,
    fallback: Option<Span>,
    recursive: bool,
}

pub(super) struct Recorder {
    rows: Arc<Mutex<Rows>>,
    stack: Vec<Active>,
    totals: fn() -> (u64, u64),
    /// Whether a plain run compiles the function being run, or one that
    /// called it.
    pub(super) compiled: bool,
    /// That of each function, by its first call.
    functions: HashMap<usize, bool>,
}

impl Clone for Recorder {
    fn clone(&self) -> Self {
        Self::new(self.rows.clone(), self.totals)
    }
}

impl Recorder {
    fn new(rows: Arc<Mutex<Rows>>, totals: fn() -> (u64, u64)) -> Self {
        Self {
            rows,
            stack: vec![],
            totals,
            compiled: false,
            functions: HashMap::new(),
        }
    }

    pub(super) fn depth(&self) -> usize {
        self.stack.len()
    }

    pub(super) fn enter_packed(&mut self, span: Span, kind: &'static str, counter: usize) {
        self.enter(span, kind, "packed", false).counter = counter;
    }

    pub(super) fn enter_tree(&mut self, expr: &Expr, resuming: bool) {
        let kind = if matches!(expr.kind, ExprKind::For(..)) {
            "for"
        } else {
            "while"
        };
        let frame = self.enter(expr.span, kind, "tree_walk", resuming);
        // While-let lowers to a true condition and a match/if chain. Every
        // failure arm breaks at the same token, outside the user's block.
        if let ExprKind::While(_, spec, body) = &expr.kind
            && spec.form == LoopForm::WhileLet
        {
            frame.fallback = match &body.kind {
                ExprKind::Match(_, arms) => arms.last().map(|arm| arm.body.span),
                ExprKind::If(_, _, Some(no)) => Some(no.span),
                _ => None,
            };
        }
    }

    pub(super) fn iteration(&mut self) {
        self.stack.last_mut().unwrap().iterations += 1;
    }

    pub(super) fn break_at(&mut self, span: Span) {
        if let Some(frame) = self.stack.last_mut()
            && frame.fallback == Some(span)
        {
            frame.iterations -= 1;
        }
    }

    fn enter(
        &mut self,
        span: Span,
        kind: &'static str,
        route: &'static str,
        resuming: bool,
    ) -> &mut Active {
        let parent_id = self.stack.last().map(|frame| frame.id);
        let mut rows = self.rows.lock().unwrap();
        let Rows { ids, stats } = &mut *rows;
        // Reuse an active row instead of interning every path through a
        // recursive call tree. Worker stacks are independent.
        let ancestor = self
            .stack
            .iter()
            .rev()
            .find(|frame| {
                let row = &stats[frame.id];
                row.span == span && row.route == route
            })
            .map(|frame| frame.id);
        let mut growth = (self.stack.len() == self.stack.capacity()).then(self.totals);
        let id = ancestor.unwrap_or_else(|| {
            *ids.entry((parent_id, span, route)).or_insert_with(|| {
                growth.get_or_insert_with(self.totals);
                let id = stats.len();
                let depth = parent_id.map_or(0, |parent| stats[parent].depth + 1);
                stats.push(LoopStats {
                    id,
                    parent_id,
                    span,
                    kind,
                    route,
                    depth,
                    ..Default::default()
                });
                id
            })
        });
        stats[id].route_changed |= self.compiled && route == "tree_walk";
        if !resuming {
            stats[id].entries += 1;
        }
        drop(rows);
        self.stack.reserve(1);
        let before = (self.totals)();
        // Only table insertion or stack growth can allocate here. Shift
        // open intervals past these requests without changing CLI totals.
        if let Some(previous) = growth {
            let count = before.0.wrapping_sub(previous.0);
            let bytes = before.1.wrapping_sub(previous.1);
            for parent in &mut self.stack {
                parent.before.0 = parent.before.0.wrapping_add(count);
                parent.before.1 = parent.before.1.wrapping_add(bytes);
            }
        }
        self.stack.push(Active {
            id,
            start: Instant::now(),
            before,
            children: Duration::ZERO,
            counter: 0,
            iterations: 0,
            fallback: None,
            recursive: ancestor.is_some(),
        });
        self.stack.last_mut().unwrap()
    }

    pub(super) fn exit(&mut self) {
        let frame = self.stack.pop().unwrap();
        let elapsed = frame.start.elapsed();
        let (count, bytes) = (self.totals)();
        if let Some(parent) = self.stack.last_mut() {
            parent.children += elapsed;
        }
        let mut rows = self.rows.lock().unwrap();
        let row = &mut rows.stats[frame.id];
        row.iterations += frame.iterations;
        row.self_time += elapsed - frame.children;
        // The outer interval already includes all of its recursive work.
        if frame.recursive {
            return;
        }
        row.inclusive += elapsed;
        row.allocations = row
            .allocations
            .saturating_add(count.wrapping_sub(frame.before.0));
        row.allocated_bytes = row
            .allocated_bytes
            .saturating_add(bytes.wrapping_sub(frame.before.1));
    }

    pub(super) fn exit_packed(&mut self, words: &[u64]) {
        let frame = self.stack.last_mut().unwrap();
        frame.iterations = words[frame.counter];
        self.exit();
    }
}

impl Checked<'_> {
    /// As for function profiling, totals are cumulative process counters.
    /// A row is specific to a source site, dynamic parent and actual route.
    pub fn profile_with_loops(
        &self,
        out: &mut dyn Write,
        policy: &crate::Policy,
        totals: fn() -> (u64, u64),
    ) -> Fallible<LoopProfile> {
        let rows = Arc::new(Mutex::new(Rows::default()));
        let functions = Arc::default();
        let control = crate::host::Control {
            profile: Some(Profile {
                rows: Arc::clone(&functions),
                totals,
                loops: Some(Box::new(Recorder::new(rows.clone(), totals))),
            }),
            ..Default::default()
        };
        self.run_main(out, policy, control)?;
        let mut loops = std::mem::take(&mut rows.lock().unwrap().stats);
        // Resolve lexical owners after timing, including loops in closures
        // invoked by a different function or inlined into a packed nest.
        for row in &mut loops {
            row.function = self
                .globals
                .functions
                .values()
                .chain(
                    self.globals
                        .methods
                        .values()
                        .flat_map(|methods| methods.values()),
                )
                .map(|sig| sig.function)
                .filter(|f| {
                    let body = f.body.span;
                    body.file == row.span.file
                        && body.start <= row.span.start
                        && row.span.end <= body.end
                })
                .min_by_key(|f| f.body.span.end - f.body.span.start)
                .map_or_else(|| "<anonymous>".into(), |f| f.name.text.clone());
        }
        Ok(LoopProfile {
            functions: std::mem::take(&mut *functions.lock().unwrap()),
            loops,
        })
    }
}

impl Vm<'_> {
    pub(super) fn loop_recorder(&mut self) -> Option<&mut Recorder> {
        self.control.profile.as_mut()?.loops.as_deref_mut()
    }

    /// Note whether a plain run compiles `f`, and return what was noted for
    /// its caller. The code is compiled for this answer only: a profile
    /// evaluates `f` to time it.
    pub(super) fn enter_compiled(&mut self, f: &Function, args: &[Value]) -> bool {
        let key = std::ptr::from_ref(f) as usize;
        let Some(recorder) = self.loop_recorder() else {
            return false;
        };
        let outer = recorder.compiled;
        if outer {
            return true;
        }
        let known = recorder.functions.get(&key).copied();
        let compiled = known.unwrap_or_else(|| {
            self.cells.is_none()
                && self.widgets.is_none()
                && super::numeric::is_compiled(
                    f,
                    args,
                    self.globals,
                    &mut self.constants,
                    &mut self.numeric_cache,
                    self.depth,
                )
        });
        let recorder = self.loop_recorder().unwrap();
        recorder.functions.insert(key, compiled);
        recorder.compiled = compiled;
        outer
    }

    #[inline(never)]
    pub(super) fn profiled_tree_loop(&mut self, expr: &Expr, env: &mut Env) -> Eval {
        self.loop_recorder().unwrap().enter_tree(expr, false);
        let count = |vm: &mut Self| vm.loop_recorder().unwrap().iteration();
        // Keep the Result intact until the frame has closed, including on
        // return, labeled jumps and traps that run the caller's defers.
        let result = match &expr.kind {
            ExprKind::For(pattern, items, spec, body) => {
                self.for_expr(pattern, items, spec, body, expr.span, env, count)
            }
            ExprKind::While(cond, spec, body) => self.while_expr(cond, spec, body, env, count),
            _ => unreachable!(),
        };
        self.loop_recorder().unwrap().exit();
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(src: &str) -> Vec<LoopStats> {
        let program = shiki_syntax::parse(src).unwrap();
        let checked = crate::check(&program).unwrap();
        let mut plain = vec![];
        let functions = checked.profile(&mut plain, &Default::default()).unwrap();
        let mut output = vec![];
        let profile = checked
            .profile_with_loops(&mut output, &Default::default(), || (0, 0))
            .unwrap();
        assert_eq!(plain, output);
        assert_eq!(functions.len(), profile.functions.len());
        for (span, row) in functions {
            assert_eq!(profile.functions[&span].calls, row.calls);
            assert_eq!(profile.functions[&span].inlined_calls, row.inlined_calls);
        }
        for row in &profile.loops {
            let children: Duration = profile
                .loops
                .iter()
                .filter(|child| child.parent_id == Some(row.id))
                .map(|child| child.inclusive)
                .sum();
            assert_eq!(row.inclusive, row.self_time + children);
            assert_eq!(
                row.depth,
                row.parent_id.map_or(0, |id| profile.loops[id].depth + 1)
            );
        }
        profile.loops
    }

    /// The routes, and the calls of each function with those inlined.
    fn routes(src: &str) -> (Vec<LoopStats>, Vec<(String, u64, u64)>) {
        let rows = profile(src);
        let program = shiki_syntax::parse(src).unwrap();
        let checked = crate::check(&program).unwrap();
        let functions = checked
            .profile(&mut std::io::sink(), &Default::default())
            .unwrap();
        let calls = functions
            .into_values()
            .map(|row| (row.name, row.calls, row.inlined_calls))
            .collect();
        (rows, calls)
    }

    #[test]
    fn loops_that_call_helpers_keep_the_route_of_a_run() {
        // The reproducer of #1160.
        let (rows, calls) = routes(
            r#"
fn helper(x: F64) -> F64 { x * x + 1.0 }
fn a_call(a: Array[F64]) -> F64 {
  let mut s = 0.0
  for i in 0..<a.len() { s += helper(a[i]) }
  s
}
fn b_inline(a: Array[F64]) -> F64 {
  let mut s = 0.0
  for i in 0..<a.len() { s += a[i] * a[i] + 1.0 }
  s
}
fn main() effects { Console } {
  let a = Array.filled(100, 0.5)
  println(a_call(a) == b_inline(a))
}
"#,
        );
        assert_eq!(rows.len(), 2);
        for row in &rows {
            assert_eq!(
                (row.route, row.route_changed, row.iterations),
                ("packed", false, 100)
            );
        }
        let row = |name: &str, calls, inlined| (name.to_owned(), calls, inlined);
        assert_eq!(
            calls,
            [
                row("helper", 100, 100),
                row("a_call", 1, 0),
                row("b_inline", 1, 0),
                row("main", 1, 0)
            ]
        );
    }

    #[test]
    fn inlined_calls_are_counted_where_they_return() {
        let source = |walk: &str| {
            format!(
                r#"
struct P {{ n: Int }}
impl P {{ fn next(self: Self) -> Int {{ self.n + 1 }} }}
fn odd(n: Int) -> Bool {{ n % 2 == 1 }}
fn half(n: Int) -> Result[Int, String] {{
  if odd(n) {{ return Err("odd") }}
  Ok(n / 2)
}}
fn quarter(n: Int) -> Result[Int, String] {{ Ok(half(half(n)?)?) }}
fn sum(ns: Array[Int], p: P) -> Result[Int, String] {{
  let mut s = 0
  for n in ns {{
    if n == 0 {{ continue }}
    s += quarter(n).unwrap_or(p.next())
    s += half(n)?
    {walk}
  }}
  Ok(s)
}}
fn main() effects {{ Console }} {{
  println((sum([0, 4, 0, 6, 8], P {{ n: 1 }}), sum([4, 3, 2], P {{ n: 1 }})))
}}
"#
            )
        };
        let (packed, inlined) = routes(&source(""));
        let (walked, called) = routes(&source("if false { let up = \"a\".to_upper() }"));
        assert_eq!((packed[0].route, walked[0].route), ("packed", "tree_walk"));
        assert!(called.iter().all(|row| row.2 == 0), "{called:?}");
        let calls = |rows: Vec<(String, u64, u64)>| -> Vec<_> {
            rows.into_iter().map(|row| (row.0, row.1)).collect()
        };
        assert!(inlined.iter().any(|row| row.0 == "odd" && row.2 == row.1));
        assert_eq!(calls(inlined), calls(called));
    }

    #[test]
    fn loops_a_run_packs_with_their_function_are_marked() {
        let (rows, _) = routes(
            r#"
fn dfs(n: Int) -> Int {
  if n == 0 { return 1 }
  let mut sum = 0
  for i in 0..<2 { sum += dfs(n - 1) }
  sum
}
fn shown(n: Int) -> Int effects { Console } {
  for i in 0..<n { println(i) }
  n
}
fn main() effects { Console } {
  for i in 0..<2 { println(dfs(2)) }
  println(shown(1))
}
"#,
        );
        let marked: Vec<_> = rows
            .iter()
            .map(|row| (row.function.as_str(), row.route, row.route_changed))
            .collect();
        assert_eq!(
            marked,
            [
                ("main", "tree_walk", false),
                ("dfs", "tree_walk", true),
                ("shown", "tree_walk", false)
            ]
        );
    }

    #[test]
    fn generator_intervals_exclude_consumer_work_and_count_each_entry_once() {
        let rows = profile(
            r#"
generator fn pairs() -> Iterator[Int] {
  for i in 0..<3 {
    let mut j = 0
    while j < 2 {
      yield i + j
      j += 1
    }
  }
}
fn main() effects { Console } {
  println(pairs().fold(0, fn(a: Int, x: Int) { a + x }))
  for x in pairs() { println(x) }
}
"#,
        );
        assert_eq!(rows.len(), 5);
        for base in [0, 3] {
            let outer = &rows[base];
            let inner = &rows[base + 1];
            assert_eq!((outer.function.as_str(), outer.kind), ("pairs", "for"));
            assert_eq!((outer.entries, outer.iterations), (1, 3));
            assert_eq!(inner.parent_id, Some(outer.id));
            assert_eq!(
                (inner.kind, inner.entries, inner.iterations),
                ("while", 3, 6)
            );
        }
        assert_eq!(rows[0].parent_id, None);
        let consumer = &rows[2];
        assert_eq!(consumer.function, "main");
        assert_eq!(rows[3].parent_id, Some(consumer.id));
        assert!(consumer.self_time < consumer.inclusive);
    }

    #[test]
    fn suspended_generator_closes_after_early_break_and_keeps_consumer_as_parent() {
        let rows = profile(
            r#"
generator fn values() -> Iterator[Int] {
  let xs = [1, 2, 3]
  let mut i = 0
  while let Some(x) = xs.get(i) {
    for j in 0..<2 { yield x + j }
    i += 1
  }
}
fn main() effects { Console } {
  for x in values() {
    for i in 0..<2 { println(i) }
    break
  }
  for x in values() { println(x) }
}
"#,
        );
        assert_eq!(rows.len(), 7);
        assert_eq!((rows[1].entries, rows[1].iterations), (1, 1));
        assert_eq!((rows[2].entries, rows[2].iterations), (1, 1));
        assert_eq!(rows[3].parent_id, Some(rows[0].id));
        assert_eq!(rows[4].parent_id, None);
        assert_eq!((rows[5].entries, rows[5].iterations), (1, 3));
        assert_eq!((rows[6].entries, rows[6].iterations), (3, 6));
    }

    #[test]
    fn while_let_counts_only_matches_and_includes_user_break() {
        let rows = profile(
            r#"
fn main() effects { Console } {
  let none: Option[Int] = None
  while let Some(x) = none { println(x) }
  let xs = [1, 2, 3]
  let mut i = 0
  while let Some(x) = xs.get(i) { i += 1 }
  i = 0
  while let Some(x) = xs.get(i) && x < 2 { i += 1 }
  while let Some(x) = xs.get(0) { break }
  println(i)
}
"#,
        );
        assert_eq!(
            rows.iter().map(|r| r.iterations).collect::<Vec<_>>(),
            [0, 3, 1, 1]
        );
        assert!(rows.iter().all(|r| r.entries == 1));
    }

    #[test]
    fn branching_recursion_folds_active_sites_and_preserves_total_self_time() {
        let program = shiki_syntax::parse(
            r#"
fn dfs(n: Int) -> Int {
  if n == 0 { return 1 }
  let mut sum = 0
  for i in 0..<1 { sum += dfs(n - 1) }
  for j in 0..<1 { sum += dfs(n - 1) }
  sum
}
fn main() effects { Console } { println(dfs(8)) }
"#,
        )
        .unwrap();
        let checked = crate::check(&program).unwrap();
        let rows = checked
            .profile_with_loops(&mut std::io::sink(), &Default::default(), || (0, 0))
            .unwrap()
            .loops;
        assert_eq!(rows.len(), 4);
        assert_eq!(rows.iter().map(|r| r.entries).sum::<u64>(), 510);
        assert!(
            rows.iter()
                .all(|r| r.entries == r.iterations && r.self_time <= r.inclusive)
        );
        assert_eq!(
            rows.iter().map(|r| r.self_time).sum::<Duration>(),
            rows.iter()
                .filter(|r| r.parent_id.is_none())
                .map(|r| r.inclusive)
                .sum::<Duration>()
        );
    }

    #[test]
    fn packed_ranges_arrays_chars_and_labeled_exits() {
        let rows = profile(
            r#"
fn main() effects { Console } {
  let xs = [1, 2, 3, 4]
  let mut n = 0
  'outer: for x in xs {
    for y in 1..=3 {
      if x == 2 { continue 'outer }
      if x == 4 { break 'outer }
      n += y
    }
  }
  for c in "aあ".chars() { n += 1 }
  while n < 0 { n += 1 }
  println(n)
}"#,
        );
        assert_eq!(rows.len(), 4);
        assert!(rows.iter().all(|r| r.route == "packed"));
        assert_eq!((rows[0].entries, rows[0].iterations), (1, 4));
        assert_eq!((rows[1].entries, rows[1].iterations), (4, 8));
        assert_eq!(rows[1].parent_id, Some(rows[0].id));
        assert_eq!((rows[2].parent_id, rows[2].iterations), (None, 2));
        assert_eq!((rows[3].entries, rows[3].iterations), (1, 0));
    }

    #[test]
    fn mixed_nesting_and_returns_close_the_right_frames() {
        let rows = profile(
            r#"
fn first() -> Int {
  for i in 0..<3 {
    for j in 0..<5 { if j == 1 { return i + j } }
  }
  0
}
fn early() -> Int effects { Console } {
  for x in 0..<4 { println(x)
    if x == 1 { return x } }
  0
}
fn main() effects { Console } {
  for i in 0..<2 { println(first()) }
  println(early())
  while true { println(42)
    break }
}"#,
        );
        assert_eq!(rows.len(), 5);
        assert_eq!((rows[0].route, rows[0].iterations), ("tree_walk", 2));
        assert_eq!(
            (rows[1].route, rows[1].entries, rows[1].iterations),
            ("packed", 2, 2)
        );
        assert_eq!(
            (rows[1].function.as_str(), rows[1].parent_id),
            ("first", Some(0))
        );
        assert_eq!((rows[2].parent_id, rows[2].iterations), (Some(1), 4));
        assert_eq!((rows[3].parent_id, rows[3].iterations), (None, 2));
        assert_eq!((rows[4].parent_id, rows[4].iterations), (None, 1));
    }

    #[test]
    fn joined_tasks_share_rows_but_start_independent_loop_stacks() {
        let rows = profile(
            r#"
async fn work() -> Int effects { Async } {
  let mut n = 0
  for i in 0..<3 {
    for j in 0..<4 { n += 1 }
  }
  n
}
async fn main() effects { Async, Console } {
  for i in 0..<2 { println(await Task.join(work(), work())) }
}"#,
        );
        assert_eq!(rows.len(), 3);
        assert_eq!((rows[0].parent_id, rows[0].iterations), (None, 2));
        assert_eq!(
            (rows[1].parent_id, rows[1].entries, rows[1].iterations),
            (None, 4, 12)
        );
        assert_eq!(
            (rows[2].parent_id, rows[2].entries, rows[2].iterations),
            (Some(1), 12, 48)
        );
    }

    #[test]
    fn trap_unwinds_before_the_outer_defer() {
        let program = shiki_syntax::parse(
            r#"
fn main() effects { Console } {
  defer { for i in 0..<2 { println(i) } }
  let mut n = 0
  for x in 0..<2 {
    println(x)
    for j in 0..<4 { n += 10 / (2 - j) }
  }
}"#,
        )
        .unwrap();
        let checked = crate::check(&program).unwrap();
        let rows = Arc::new(Mutex::new(Rows::default()));
        let control = crate::host::Control {
            profile: Some(Profile {
                rows: Default::default(),
                totals: || (0, 0),
                loops: Some(Box::new(Recorder::new(rows.clone(), || (0, 0)))),
            }),
            ..Default::default()
        };
        let mut out = vec![];
        let error = checked
            .run_main(&mut out, &Default::default(), control)
            .unwrap_err();
        assert!(error.message.contains("zero"), "{error:?}");
        assert_eq!(out, b"0\n0\n1\n");
        let rows = &rows.lock().unwrap().stats;
        assert_eq!(rows.len(), 3);
        assert_eq!((rows[1].route, rows[1].iterations), ("packed", 3));
        assert_eq!((rows[2].parent_id, rows[2].iterations), (None, 2));
    }
}
