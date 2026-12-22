"""Detect O(N^2) work in the everyday operations of #659 and #660 (part of #663).

Every workload runs on Native Core at four doubling sizes and is judged by both kinds of cost:

  counters  copied bytes, allocated bytes and executed operations of an instrumented build. They are
            identical on every run, so one measurement decides. Besides the growth exponent (the
            least-squares slope in log-log space) a quadratic part hidden under linear work is found
            from the marginal cost, which is constant for N, grows by equal steps for N log N and by
            doubling steps for N^2.
  time      the fastest of several runs of a normal build, for work that no counter sees, such as
            scanning UTF-8 for a position. Sizes grow until the largest run is well above timer noise.
            A suspected violation is measured twice more before it counts, unless the
            counters already prove it.

A workload is `linear` only if both agree. It is `inconclusive`, and fails, when it stays too fast to
time, when a repeated timing falls below the floor, or when the timings contradict each other. Quadratic work that is still a small part of
the time at the largest size cannot be seen by timing; the counters have no such limit.

Without --strict the result is compared with tests/apps/complexity.json, the recorded violations and
their issues: a new violation fails, and so does a recorded one that became linear. With --strict any
workload that is not linear fails, which is the exit condition of the first round of #654.
"""
import argparse
import json
import math
import re
import tempfile
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from pathlib import Path

from native_measure import ROOT, file_digest, metadata
from test_practical_apps import (EXE, add_tool_arguments, clean_env, execute, native_route, rejection, tool_paths,
                                 write_text)

BASELINE = ROOT / "tests/apps/complexity.json"
SCALES = (1, 2, 4, 8)
COUNTERS = ("copy_bytes", "payload_bytes", "opcode_count")
LIMIT = 1.5        # Between N log N (about 1.1 at these sizes) and N^2.
TAIL_LIMIT = 1.7   # For the last doubling alone, where a quadratic part shows first.
TIME_FLOOR_NS = 10_000_000
MAX_GROWTH = 64    # How far the sizes may grow to reach the floor.
CONFIRMATIONS = 2
QUADRATIC_SHARE = 0.02

STATE = "struct St { xs: Array[Int], k: Int }\n"
# `repeat` is limited to 1 MiB, which the sizes may outgrow. `count` is a multiple of 250.
TEXT = """fn text(unit: String, count: Int) -> String {
  let chunk = unit.repeat(250)
  let mut s = ""
  for _ in 0..<(count / 250) { s += chunk }
  s
}
"""


@dataclass(frozen=True)
class Workload:
    issue: int
    n: int
    body: str                       # Statements of `fn work(n: Int) -> Int`
    expected: object = None         # f(n); defaults to n
    declarations: str = ""
    effects: str = ""


WORKLOADS = {
    # --- #659: arrays and strings held by another value ---
    "field_push": Workload(659, 2500, """let mut s = St { xs: [], k: 0 }
  for i in 0..<n { s.xs .= push(i) }
  s.xs.len()""", declarations=STATE),
    "spread_push": Workload(659, 2500, """let mut s = St { xs: [], k: 0 }
  for i in 0..<n { s = St { xs: s.xs.push(i), ..s } }
  s.xs.len()""", declarations=STATE),
    "method_push": Workload(659, 2500, """let mut s = St { xs: [], k: 0 }
  for i in 0..<n { s = s.add(i) }
  s.xs.len()""", declarations=STATE + "impl St { fn add(self: Self, i: Int) -> St { St { xs: self.xs.push(i), k: self.k + 1 } } }\n"),
    "destructure_push": Workload(659, 2500, """let mut s = St { xs: [], k: 0 }
  for i in 0..<n {
    let St { xs, k } = s
    s = St { xs: xs.push(i), k: k + 1 }
  }
  s.xs.len()""", declarations=STATE),
    "take_field_push": Workload(659, 2500, """let mut s = St { xs: [], k: 0 }
  for i in 0..<n {
    let xs = s.xs
    s.xs = []
    s.xs = xs.push(i)
  }
  s.xs.len()""", declarations=STATE),
    "field_index_set": Workload(659, 2500, """let mut s = St { xs: Array.filled(n, 0), k: 0 }
  for i in 0..<n { s.xs[i] = i }
  s.xs[n - 1] + 1""", declarations=STATE),
    "field_string_append": Workload(659, 5000, """let mut s = Text { o: "", k: 0 }
  for _ in 0..<n { s.o += "x" }
  s.o.len()""", declarations="struct Text { o: String, k: Int }\n"),
    "tuple_push": Workload(659, 2500, """let empty: Array[Int] = []
  let mut st = (empty, 0)
  for i in 0..<n {
    let (a, k) = st
    st = (a.push(i), k + 1)
  }
  st.0.len()"""),
    "option_push": Workload(659, 2500, """let mut s = Slot { xs: None, k: 0 }
  for i in 0..<n { s.xs = Some(s.xs.unwrap_or([]).push(i)) }
  s.xs.unwrap_or([]).len()""", declarations="struct Slot { xs: Option[Array[Int]], k: Int }\n"),
    "nested_array_push": Workload(659, 5000, """let empty: Array[Int] = []
  let mut g = Array.filled(4, empty)
  for i in 0..<n { g[i % 4] .= push(i) }
  g[0].len() * 4"""),
    "map_get_insert": Workload(659, 5000, """let mut m: Map[Int, Array[Int]] = Map.new()
  for i in 0..<n { m = m.insert(i % 4, m.get(i % 4).unwrap_or([]).push(i)) }
  m.get(0).unwrap().len() * 4"""),
    # The first element of each key is dropped by design: upsert stores the default without calling f.
    "map_upsert": Workload(659, 5000, """let mut m: Map[Int, Array[Int]] = Map.new()
  for i in 0..<n { m = m.upsert(i % 4, [], fn(a: Array[Int]) { a.push(i) }) }
  (m.get(0).unwrap().len() + 1) * 4"""),
    "map_update": Workload(659, 5000, """let mut m: Map[Int, Array[Int]] = Map.new()
  for k in 0..<4 { m = m.insert(k, []) }
  for i in 0..<n { m = m.update(i % 4, fn(a: Array[Int]) { a.push(i) }) }
  m.get(0).unwrap().len() * 4"""),
    "cell_get_set": Workload(659, 2500, """let c: Cell[Array[Int]] = Cell.new([])
  for i in 0..<n { c.set(c.get().push(i)) }
  c.get().len()""", effects="State"),
    "array_swap": Workload(659, 2500, """let mut a = Array.from_fn(n, fn(i: Int) { i })
  for i in 0..<(n - 1) { a = a.swap(i, i + 1) }
  a[n - 2] + 1"""),
    "array_pop": Workload(659, 500, """let mut a = Array.from_fn(n, fn(i: Int) { i })
  let mut t = 0
  while let Some((_, rest)) = a.pop() {
    a = rest
    t += 1
  }
  t"""),
    "array_take_last": Workload(659, 500, """let mut a = Array.from_fn(n, fn(i: Int) { i })
  let mut t = 0
  while a.len() > 0 {
    a = a.take(a.len() - 1)
    t += 1
  }
  t"""),
    # --- #660: strings ---
    "ascii_slice": Workload(660, 2500, """let s = text("abcdefghij", n / 10)
  let mut t = 0
  for i in 0..<n { if s[i..<(i + 1)] == "a" { t += 1 } }
  t * 10""", declarations=TEXT),
    "utf8_slice": Workload(660, 2500, """let s = "あ" + text("abcdefghij", n / 10)
  let mut t = 0
  for i in 0..<n { if s[i..<(i + 1)] == "a" { t += 1 } }
  t * 10""", declarations=TEXT),
    "string_len_loop": Workload(660, 5000, """let s = text("あb", n / 2)
  let mut i = 0
  while i < s.len() { i += 1 }
  i""", declarations=TEXT),
    "interpolate_append": Workload(660, 5000, """let mut s = ""
  for i in 0..<n { s = f"{s}{i % 10}" }
  s.len()"""),
    "prepend": Workload(660, 5000, """let mut s = ""
  for _ in 0..<n { s = "x" + s }
  s.len()"""),
    "json_escaped_text": Workload(660, 2500, """let r: Result[String, String] = Json.decode(Json.encode(text("a\\"b", n)).unwrap())
  r.unwrap().len()""", expected=lambda n: 3 * n, declarations=TEXT),
    # --- Controls: the same operations written in a form that both issues report as linear ---
    "control_local_push": Workload(659, 20000, """let mut a: Array[Int] = []
  for i in 0..<n { a .= push(i) }
  a.len()"""),
    "control_single_field_push": Workload(659, 20000, """let mut s = One { xs: [] }
  for i in 0..<n { s.xs .= push(i) }
  s.xs.len()""", declarations="struct One { xs: Array[Int] }\n"),
    "control_cell_update": Workload(659, 20000, """let c: Cell[Array[Int]] = Cell.new([])
  for i in 0..<n { c.update(fn(a: Array[Int]) { a.push(i) }) }
  c.get().len()""", effects="State"),
    "control_map_remove_insert": Workload(659, 20000, """let mut m: Map[Int, Array[Int]] = Map.new()
  for i in 0..<n {
    let a = m.get(i % 4).unwrap_or([])
    m = m.remove(i % 4)
    m = m.insert(i % 4, a.push(i))
  }
  m.get(0).unwrap().len() * 4"""),
    "control_string_append": Workload(660, 20000, """let mut s = ""
  for _ in 0..<n { s += "x" }
  s.len()"""),
    "control_chars": Workload(660, 20000, """let mut t = 0
  for c in text("あb", n / 2).chars() { if c == 'b' { t += 1 } }
  t * 2""", declarations=TEXT),
    "control_split_join": Workload(660, 20000, """let s = text("a,", n)
  s.split(",").join(";").len() / 2""", declarations=TEXT),
}


def program(w):
    inner = f" effects {{ {w.effects} }}" if w.effects else ""
    outer = ", ".join(sorted({"Async", "Clock", "Console", *filter(None, [w.effects])}))
    return f"""{w.declarations}fn work(n: Int) -> Int{inner} {{
  {w.body}
}}

async fn main() -> Result[Unit, String] effects {{ {outer} }} {{
  let n = (await Cli.args()?)[0].to_int().unwrap()
  let start = await Clock.monotonic_nanos()?
  let result = work(n)
  println((result, await Clock.monotonic_nanos()? - start))
  Ok(())
}}
"""


def exponent(sizes, costs):
    """Least-squares slope of log(cost) against log(size). Zero costs count as one unit."""
    xs, ys = [math.log(s) for s in sizes], [math.log(max(c, 1)) for c in costs]
    mx, my = sum(xs) / len(xs), sum(ys) / len(ys)
    return sum((x - mx) * (y - my) for x, y in zip(xs, ys)) / sum((x - mx) ** 2 for x in xs)


def quadratic_share(sizes, costs):
    """The part of the largest cost that is quadratic, for sizes n, 2n, 4n and 8n. The marginal costs of
    q N^2 are 3qn, 6qn and 12qn, so their steps double. The steps of N log N are equal."""
    n = sizes[0]
    m = [(b - a) / (y - x) for a, b, x, y in zip(costs, costs[1:], sizes, sizes[1:])]
    first, second = m[1] - m[0], m[2] - m[1]
    if first <= 0 or second <= 1.5 * first:
        return 0.0
    return (first + second) / (9 * n) * sizes[-1] ** 2 / max(costs[-1], 1)


def counter_grows(sizes, costs):
    """However small the cost is: counters have no noise, and N^2 / 25000 is still quadratic."""
    return exponent(sizes, costs) > LIMIT or quadratic_share(sizes, costs) > QUADRATIC_SHARE


def time_grows(sizes, times):
    return exponent(sizes, times) > LIMIT or exponent(sizes[-2:], times[-2:]) > TAIL_LIMIT


def judge_time(sizes, clock, confirm=True):
    """('linear' | 'superlinear' | 'inconclusive', sizes, attempts). `clock(sizes)` measures once. Without
    `confirm`, for a violation that the counters already prove, a suspicion stays 'unconfirmed'."""
    growth, times = 1, clock(sizes)
    while times[-1] < TIME_FLOOR_NS and growth < MAX_GROWTH:
        step = 2
        while step * times[-1] < TIME_FLOOR_NS and growth * step < MAX_GROWTH:
            step *= 2
        growth, sizes = growth * step, [n * step for n in sizes]
        times = clock(sizes)
    attempts = [times]
    if times[-1] < TIME_FLOOR_NS:
        return "inconclusive", sizes, attempts
    if not time_grows(sizes, times):
        return "linear", sizes, attempts
    if not confirm:
        return "unconfirmed", sizes, attempts
    attempts += [clock(sizes) for _ in range(CONFIRMATIONS)]
    if any(t[-1] < TIME_FLOOR_NS for t in attempts):
        return "inconclusive", sizes, attempts  # Only a disturbance had reached the floor.
    agreed = sum(time_grows(sizes, t) for t in attempts[1:])
    return {0: "linear", CONFIRMATIONS: "superlinear"}.get(agreed, "inconclusive"), sizes, attempts


def classify(sizes, counters, clock):
    """The verdict of one workload and its evidence."""
    exceeded = [name for name, costs in counters.items() if counter_grows(sizes, costs)]
    timing, time_sizes, attempts = judge_time(sizes, clock, confirm=not exceeded)
    if timing == "superlinear":
        exceeded.append("time")
    exponents = {name: round(exponent(sizes, costs), 3) for name, costs in counters.items()}
    exponents["time"] = round(exponent(time_sizes, attempts[-1]), 3)
    return {"scaling": "superlinear" if exceeded else timing, "exceeded": exceeded, "exponents": exponents,
            "timeScaling": timing, "sizes": sizes, "counters": counters, "timeSizes": time_sizes,
            "timesNs": attempts[-1], "timeAttemptsNs": attempts}


class Failed(Exception):
    """A workload that did not build on the Core route or did not run correctly."""


def build(w, cli, stage2, work, instrument):
    trace, exe = work / f"{instrument}.jsonl", work / f"work{instrument}{EXE}"
    extra = {"SHIKI_NATIVE_INSTRUMENT": "1"} if instrument else {}
    built = execute([cli, "build", "work.shiki", "--target", "native", "--pipeline", "core", "--release",
                     "-o", exe.name], work, 120, clean_env(
        SHIKI_STAGE2_BIN=str(stage2), SHIKI_PIPELINE_TRACE=str(trace), SHIKI_CACHE_DIR=str(work / "cache"),
        SHIKI_BUILD_CACHE=str(work / "cache"), **extra))
    if built.timed_out or built.code or not exe.is_file():
        raise Failed("build timed out" if built.timed_out else rejection(built)["reason"])
    _, problem = native_route(trace, exe)
    if problem:
        raise Failed(problem)
    return exe


def run(exe, w, n, work, timeout, **env):
    """(elapsed nanoseconds measured by the program, its counters)."""
    out = execute([exe, "--", str(n)], work, timeout, clean_env(**env))
    found = re.fullmatch(rb"\((-?\d+), (\d+)\)\n", out.stdout)
    want = (w.expected or (lambda n: n))(n)
    if out.timed_out or out.code or not found or int(found[1]) != want:
        raise Failed(f"n={n}: exit {out.code}, timeout {out.timed_out}, got {out.stdout[:80]!r}, "
                     f"expected {want}: {out.stderr[:200]!r}")
    return int(found[2]), dict(re.findall(r"(\w+)=(\d+)", out.stderr.decode(errors="replace")))


def measure(name, w, cli, stage2, repeats, timeout):
    row = {"workload": name, "issue": w.issue, "control": name.startswith("control_")}
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp).resolve()
        write_text(work / "work.shiki", program(w))
        try:
            counted, plain = (build(w, cli, stage2, work, i) for i in (1, 0))
            sizes, counters = [w.n * k for k in SCALES], {c: [] for c in COUNTERS}
            for n in sizes:
                _, counts = run(counted, w, n, work, timeout, SHIKI_NATIVE_COUNTS="full")
                if missing := [c for c in COUNTERS if c not in counts]:
                    raise Failed(f"missing counters: {missing}")
                for c in COUNTERS:
                    counters[c].append(int(counts[c]))

            def clock(sizes):
                return [min(run(plain, w, n, work, timeout)[0] for _ in range(repeats)) for n in sizes]

            return dict(row, status="measured", **classify(sizes, counters, clock))
        except Failed as e:
            return dict(row, status="failed", reason=str(e))


def compare(rows, recorded, strict):
    """Problems that must fail the run, as readable lines."""
    problems = []
    for row in rows:
        name = row["workload"]
        if row["status"] != "measured":
            problems.append(f"{name}: {row['status']}: {row['reason']}")
        elif row["scaling"] == "inconclusive":
            problems.append(f"{name}: inconclusive timing {row['timeAttemptsNs']} (#{row['issue']})")
        elif row["scaling"] == "superlinear" and (strict or name not in recorded):
            problems.append(f"{name}: superlinear in {', '.join(row['exceeded'])} {row['exponents']} (#{row['issue']})")
        elif row["scaling"] == "linear" and name in recorded and not strict:
            problems.append(f"{name}: now linear; delete it from {BASELINE.name} (#{row['issue']})")
    return problems


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    add_tool_arguments(parser)
    parser.add_argument("--workload", action="append", choices=WORKLOADS)
    parser.add_argument("--strict", action="store_true", help="fail on every superlinear workload")
    parser.add_argument("--repeats", type=int, default=3, help="timed runs per size; the fastest counts")
    parser.add_argument("--timeout", type=float, default=30)
    parser.add_argument("--jobs", type=int, default=2)
    parser.add_argument("--json", type=Path)
    args = parser.parse_args()
    cli, stage2 = tool_paths(parser, args)
    names = args.workload or list(WORKLOADS)
    with ThreadPoolExecutor(args.jobs) as pool:
        rows = list(pool.map(lambda n: measure(n, WORKLOADS[n], cli, stage2, args.repeats, args.timeout), names))
    recorded = json.loads(BASELINE.read_text(encoding="utf-8"))["superlinear"]
    problems = compare(rows, recorded, args.strict)
    report = {"schemaVersion": 2, "mode": "strict" if args.strict else "baseline", "limit": LIMIT,
              "host": {**metadata(cli.parent.name), "cliSha256": file_digest(cli), "stage2Sha256": file_digest(stage2)},
              "superlinear": [r["workload"] for r in rows if r.get("scaling") == "superlinear"],
              "linear": [r["workload"] for r in rows if r.get("scaling") == "linear"],
              "inconclusive": [r["workload"] for r in rows if r.get("scaling") == "inconclusive"],
              "problems": problems, "workloads": rows}
    if args.json:
        args.json.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    for r in rows:
        detail = r["reason"] if r["status"] != "measured" else " ".join(f"{k}={v}" for k, v in r["exponents"].items())
        print(f"{r.get('scaling', r['status']):12} #{r['issue']} {r['workload']:26} {detail}")
    if problems:
        raise SystemExit("\n".join(problems))


if __name__ == "__main__":
    main()
