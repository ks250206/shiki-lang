#!/usr/bin/env python3
"""Requests per second and latency of the four TechEmpower endpoints (#580).

One server runs at a time. Rounds visit the servers in alternating order. Every
start is checked with the checkout's own bench.py before it is loaded, and a
run with failed requests is an error. Needs wrk and a seeded database
(python3 seed.py in techempower/).

    python3 scripts/bench_web.py --external DIR --wrk wrk --json web.json \\
        --server shiki='target/release/shiki run server.shiki --policy policy.json'

A server command runs in DIR/techempower. Relative paths start there.
"""
import argparse
import json
import os
import re
import shlex
import socket
import statistics
import subprocess
import sys
import time
from pathlib import Path

ENDPOINTS = ["/plaintext", "/json", "/db", "/fortunes"]
UNITS = {"us": 1e-3, "ms": 1.0, "s": 1e3}


def listening(port):
    with socket.socket() as s:
        s.settimeout(0.2)
        return s.connect_ex(("127.0.0.1", port)) == 0


def load(wrk, port, path, seconds, args):
    text = subprocess.run([wrk, f"-t{args.threads}", f"-c{args.connections}", f"-d{seconds}s", "--latency",
                           f"http://127.0.0.1:{port}{path}"], check=True, capture_output=True, text=True).stdout
    if "Non-2xx" in text or "Socket errors" in text:
        raise SystemExit(f"{path}: failed requests\n{text}")
    latency = {p: float(v) * UNITS[u] for p, v, u in re.findall(r"^\s+(50|99)%\s+([0-9.]+)(us|ms|s)$", text, re.M)}
    return dict(rps=float(re.search(r"Requests/sec:\s+([0-9.]+)", text)[1]),
                p50Ms=latency["50"], p99Ms=latency["99"])


def visit(command, folder, args):
    if listening(args.port):
        raise SystemExit(f"port {args.port} is already in use")
    server = subprocess.Popen(command, cwd=folder, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        deadline = time.monotonic() + 30
        while not listening(args.port):
            if server.poll() is not None or time.monotonic() > deadline:
                raise SystemExit(f"{command}: did not start")
            time.sleep(0.05)
        subprocess.run([sys.executable, "-B", "bench.py", "--verify-only", "--port", str(args.port)],
                       cwd=folder, check=True, stdout=subprocess.DEVNULL)
        rows = {}
        for path in ENDPOINTS:
            load(args.wrk, args.port, path, args.warmup, args)
            rows[path] = load(args.wrk, args.port, path, args.duration, args)
        return rows
    finally:
        server.terminate()
        try:
            server.wait(10)
        except subprocess.TimeoutExpired:
            server.kill()
            server.wait()


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--external", type=Path, required=True)
    parser.add_argument("--server", action="append", required=True, metavar="NAME=COMMAND")
    parser.add_argument("--wrk", default="wrk")
    parser.add_argument("--port", type=int, default=8080)
    parser.add_argument("--threads", type=int, default=4)
    parser.add_argument("--connections", type=int, default=32)
    parser.add_argument("--warmup", type=int, default=1, help="seconds per endpoint")
    parser.add_argument("--duration", type=int, default=2, help="seconds per endpoint")
    parser.add_argument("--rounds", type=int, default=5)
    parser.add_argument("--json", type=Path)
    args = parser.parse_args()
    servers = {n: shlex.split(c) for n, c in (s.split("=", 1) for s in args.server)}
    folder = args.external.resolve() / "techempower"
    samples = {n: {p: [] for p in ENDPOINTS} for n in servers}
    before = os.getloadavg()
    for i in range(args.rounds):
        for name in (list(servers), list(reversed(servers)))[i % 2]:
            for path, row in visit(servers[name], folder, args).items():
                samples[name][path].append(row)
    report = dict(threads=args.threads, connections=args.connections, warmupSeconds=args.warmup,
                  durationSeconds=args.duration, rounds=args.rounds, commands=servers,
                  loadBefore=before, loadAfter=os.getloadavg(), samples=samples)
    if args.json:
        args.json.write_text(json.dumps(report, indent=2) + "\n")
    print("| Endpoint | Server | req/s median (min–max) | p50 ms | p99 ms |\n|---|---|---:|---:|---:|")
    for path in ENDPOINTS:
        for name in servers:
            rows = samples[name][path]
            rps = [r["rps"] for r in rows]
            print(f"| {path} | {name} | {statistics.median(rps):,.0f} ({min(rps):,.0f}–{max(rps):,.0f}) | "
                  + " | ".join(f"{statistics.median(r[k] for r in rows):.3f}" for k in ("p50Ms", "p99Ms")) + " |")


if __name__ == "__main__":
    main()
