"""Measure end-to-end interpreter costs as n doubles, using shiki bench."""
import argparse
import json
import math
from pathlib import Path
import subprocess
import tempfile

CASES = {
    "heap": """
  let mut heap: BinaryHeap[Int] = BinaryHeap.min()
  for i in 0..<n { heap = heap.push(n - i) }
  let snapshot = heap
  for i in 1..=n {
    let (next, rest) = heap.pop().unwrap()
    assert next == i
    heap = rest
  }
  assert heap.is_empty() && snapshot.len() == n
""",
    "deque": """
  let mut q: Deque[Int] = Deque.new()
  for i in 0..<n { q = q.push_front(i).push_back(i) }
  let snapshot = q
  for i in 1..=n {
    let (front, a) = q.pop_front().unwrap()
    let (back, b) = a.pop_back().unwrap()
    assert front == n - i && back == n - i
    q = b
  }
  assert q.is_empty() && snapshot.len() == n * 2
""",
    "sorted_map": """
  let m = (0..<n).map(fn(i: Int) { (i, i) }).to_sorted_map()
  for i in 0..<n {
    assert m.range(i, i + 1).first() == Some((i, i))
  }
""",
    "sorted_set": """
  let s = (0..<n).to_sorted_set()
  for i in 0..<n {
    assert s.range_inclusive(i, i).first() == Some(i)
  }
""",
}


def measure(cli, path, body, n, iterations):
    path.write_text(f"fn main() {{\n  let n = {n}\n{body}}}\n", encoding="utf-8")
    output = subprocess.check_output(
        [cli, "bench", path, "--iterations", str(iterations), "--format", "json"]
    )
    return json.loads(output)["medianNs"]


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cli", type=Path)
    parser.add_argument("--iterations", type=int, default=5)
    parser.add_argument("--sizes", type=int, nargs="+", default=[512, 1024, 2048, 4096, 8192])
    args = parser.parse_args()
    if min(args.sizes) < 2 or args.iterations < 1:
        parser.error("sizes must be >= 2 and iterations >= 1")
    with tempfile.TemporaryDirectory() as temp:
        for name, body in CASES.items():
            previous = None
            for n in args.sizes:
                elapsed = measure(args.cli.resolve(), Path(temp) / "main.shiki", body, n, args.iterations)
                print(json.dumps({
                    "case": name,
                    "n": n,
                    "medianNs": elapsed,
                    "nsPerNLog2N": round(elapsed / (n * math.log2(n)), 2),
                    "ratioToPrevious": round(elapsed / previous, 3) if previous else None,
                }), flush=True)
                previous = elapsed
