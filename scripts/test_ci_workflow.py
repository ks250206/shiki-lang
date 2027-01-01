"""Validate GitHub Actions workflows, cache invariants, `ci-required` gate, and retry logic.

Uses only the Python standard library so it runs in clean environments without PyYAML.
"""
import graphlib
import importlib
import itertools
import json
import os
import re
import shutil
import subprocess
import tempfile
import tomllib
import unittest
from pathlib import Path

import ci_gate
import ci_scope
import retry_unacquired_runner as retry_mod

ROOT = Path(__file__).resolve().parents[1]
WORKFLOWS_DIR = ROOT / ".github" / "workflows"
ACTIONS_DIR = ROOT / ".github" / "actions"

_INT_RE = re.compile(r"^[+-]?(?:0|[1-9][0-9]*)$")
_BLOCK_SCALAR_RE = re.compile(r"^([|>])([-+]?)([1-9]?)$")
# A command that sets CARGO_PROFILE_*. Reading a variable is no match. Case is ignored as Windows does.
_CARGO_PROFILE_SET_RE = re.compile(
    r"""
      (?<![\w$]) CARGO_PROFILE_\w+ :?\+?= (?!=)               # NAME=, export NAME=, env NAME=, set NAME=, ${NAME:=
    | \$\{? env: CARGO_PROFILE_\w+ \}? \s* \+?= (?!=)         # $env:NAME =
    | \b(?:set-item|new-item|set-content|si|ni|sc)\b [^\n;|]*? (?<![\w${]) env:[\\/]? CARGO_PROFILE_
    | SetEnvironmentVariable \s* \( \s* ["'] CARGO_PROFILE_
    """,
    re.IGNORECASE | re.VERBOSE,
)


def _strip_comment(text):
    """Strip an unquoted `# ...` YAML comment from a single line."""
    in_single = False
    in_double = False
    i = 0
    while i < len(text):
        ch = text[i]
        if in_single:
            if ch == "'":
                if i + 1 < len(text) and text[i + 1] == "'":
                    i += 2
                    continue
                in_single = False
        elif in_double:
            if ch == "\\":
                i += 2
                continue
            if ch == '"':
                in_double = False
        else:
            if ch == "'":
                in_single = True
            elif ch == '"':
                in_double = True
            elif ch == "#" and (i == 0 or text[i - 1].isspace()):
                return text[:i].rstrip()
        i += 1
    return text.rstrip()


def _find_colon(text):
    """Find the key/value `:` separator outside quotes and flow brackets, or -1."""
    in_single = False
    in_double = False
    depth = 0
    i = 0
    while i < len(text):
        ch = text[i]
        if in_single:
            if ch == "'":
                if i + 1 < len(text) and text[i + 1] == "'":
                    i += 2
                    continue
                in_single = False
        elif in_double:
            if ch == "\\":
                i += 2
                continue
            if ch == '"':
                in_double = False
        else:
            if ch == "'":
                in_single = True
            elif ch == '"':
                in_double = True
            elif ch in "[{":
                depth += 1
            elif ch in "]}":
                depth -= 1
            elif ch == ":" and depth == 0:
                if i + 1 == len(text) or text[i + 1].isspace():
                    return i
        i += 1
    return -1


def _split_flow(text):
    """Split a comma-separated flow sequence/mapping body respecting quotes and nesting."""
    parts = []
    cur = []
    in_single = False
    in_double = False
    depth = 0
    i = 0
    while i < len(text):
        ch = text[i]
        if in_single:
            cur.append(ch)
            if ch == "'":
                if i + 1 < len(text) and text[i + 1] == "'":
                    cur.append("'")
                    i += 2
                    continue
                in_single = False
        elif in_double:
            cur.append(ch)
            if ch == "\\" and i + 1 < len(text):
                cur.append(text[i + 1])
                i += 2
                continue
            if ch == '"':
                in_double = False
        else:
            if ch == "'":
                in_single = True
                cur.append(ch)
            elif ch == '"':
                in_double = True
                cur.append(ch)
            elif ch in "[{":
                depth += 1
                cur.append(ch)
            elif ch in "]}":
                depth -= 1
                cur.append(ch)
            elif ch == "," and depth == 0:
                parts.append("".join(cur).strip())
                cur = []
            else:
                cur.append(ch)
        i += 1
    tail = "".join(cur).strip()
    if tail:
        parts.append(tail)
    return parts


def _unescape_double(s):
    out = []
    i = 0
    escapes = {"n": "\n", "r": "\r", "t": "\t", '"': '"', "\\": "\\", "/": "/"}
    while i < len(s):
        if s[i] == "\\" and i + 1 < len(s):
            out.append(escapes.get(s[i + 1], "\\" + s[i + 1]))
            i += 2
        else:
            out.append(s[i])
            i += 1
    return "".join(out)


def _parse_scalar(raw):
    text = raw.strip()
    if not text or text in ("null", "Null", "NULL", "~"):
        return None
    if len(text) >= 2 and text[0] == '"' and text[-1] == '"':
        return _unescape_double(text[1:-1])
    if len(text) >= 2 and text[0] == "'" and text[-1] == "'":
        return text[1:-1].replace("''", "'")
    if text.startswith("[") and text.endswith("]"):
        inner = text[1:-1].strip()
        return [] if not inner else [_parse_scalar(item) for item in _split_flow(inner)]
    if text.startswith("{") and text.endswith("}"):
        inner = text[1:-1].strip()
        if not inner:
            return {}
        out = {}
        for item in _split_flow(inner):
            idx = _find_colon(item)
            if idx < 0:
                raise ValueError(f"invalid flow mapping entry: {item!r}")
            out[_parse_scalar(item[:idx])] = _parse_scalar(item[idx + 1 :])
        return out
    if text in ("true", "True", "TRUE"):
        return True
    if text in ("false", "False", "FALSE"):
        return False
    if _INT_RE.match(text):
        return int(text)
    return text


class _YamlParser:
    """Minimal stdlib-only parser for the YAML subset used by GitHub Actions files."""

    def __init__(self, text):
        self.lines = text.splitlines()
        self.n = len(self.lines)

    def _skip_blank_and_comments(self, idx):
        while idx < self.n:
            stripped = self.lines[idx].strip()
            if not stripped or stripped.startswith("#"):
                idx += 1
            else:
                break
        return idx

    def _indent_of(self, idx):
        line = self.lines[idx]
        return len(line) - len(line.lstrip(" "))

    def _parse_block_scalar(self, idx, parent_indent, style, chomp, explicit_indent):
        block_indent = parent_indent + int(explicit_indent) if explicit_indent else None
        raw_lines = []
        while idx < self.n:
            line = self.lines[idx]
            if not line.strip():
                raw_lines.append("")
                idx += 1
                continue
            indent = len(line) - len(line.lstrip(" "))
            if block_indent is None:
                if indent <= parent_indent:
                    break
                block_indent = indent
            if indent < block_indent:
                break
            raw_lines.append(line[block_indent:])
            idx += 1

        trailing_blanks = 0
        while raw_lines and raw_lines[-1] == "":
            raw_lines.pop()
            trailing_blanks += 1

        if style == "|":
            body = "\n".join(raw_lines)
        else:
            # Folded scalar (`>`): join adjacent base-indent non-empty lines with a space;
            # preserve newlines around blank lines and more-indented lines (YAML spec §8.1.3).
            chunks = []
            for i, item in enumerate(raw_lines):
                if i == 0:
                    chunks.append(item)
                elif item == "":
                    chunks.append("\n")
                elif raw_lines[i - 1] == "":
                    chunks.append(item)
                elif item[0].isspace() or raw_lines[i - 1][0].isspace():
                    chunks.append("\n" + item)
                else:
                    chunks.append(" " + item)
            body = "".join(chunks)

        if chomp == "-":
            return body, idx
        if chomp == "+":
            suffix = ("\n" if raw_lines else "") + ("\n" * trailing_blanks)
            return body + suffix, idx
        return (body + "\n" if raw_lines else ""), idx

    def _parse_value(self, raw_val, idx, parent_indent):
        val = _strip_comment(raw_val).strip()
        m = _BLOCK_SCALAR_RE.match(val)
        if m:
            return self._parse_block_scalar(idx, parent_indent, m.group(1), m.group(2), m.group(3))
        if val:
            return _parse_scalar(val), idx
        nxt = self._skip_blank_and_comments(idx)
        if nxt >= self.n:
            return None, nxt
        nxt_indent = self._indent_of(nxt)
        if nxt_indent > parent_indent:
            return self._parse_node(nxt, nxt_indent)
        # YAML allows a block sequence at the same indent as its parent mapping key.
        if nxt_indent == parent_indent and self.lines[nxt][nxt_indent:].startswith(("- ", "-\t")) or (
            nxt_indent == parent_indent and self.lines[nxt].strip() == "-"
        ):
            return self._parse_sequence(nxt, nxt_indent)
        return None, nxt

    def _parse_sequence(self, idx, base_indent):
        items = []
        while True:
            idx = self._skip_blank_and_comments(idx)
            if idx >= self.n:
                break
            indent = self._indent_of(idx)
            if indent != base_indent:
                break
            content = self.lines[idx][indent:]
            if not (content == "-" or content.startswith("- ")):
                break
            rest = content[2:] if content.startswith("- ") else ""
            item_indent = indent + 2
            idx += 1

            stripped_rest = _strip_comment(rest).strip()
            if not stripped_rest:
                nxt = self._skip_blank_and_comments(idx)
                if nxt < self.n and self._indent_of(nxt) > indent:
                    val, idx = self._parse_node(nxt, self._indent_of(nxt))
                else:
                    val = None
                items.append(val)
                continue

            if _BLOCK_SCALAR_RE.match(stripped_rest):
                m = _BLOCK_SCALAR_RE.match(stripped_rest)
                val, idx = self._parse_block_scalar(idx, indent, m.group(1), m.group(2), m.group(3))
                items.append(val)
                continue

            colon = _find_colon(rest)
            if colon >= 0:
                key = _parse_scalar(rest[:colon])
                val, idx = self._parse_value(rest[colon + 1 :], idx, item_indent)
                mapping = {key: val}
                idx = self._parse_mapping_entries(idx, item_indent, mapping)
                items.append(mapping)
            else:
                items.append(_parse_scalar(stripped_rest))
        return items, idx

    def _parse_mapping_entries(self, idx, base_indent, mapping):
        while True:
            idx = self._skip_blank_and_comments(idx)
            if idx >= self.n:
                break
            indent = self._indent_of(idx)
            if indent != base_indent:
                break
            content = self.lines[idx][indent:]
            if content == "-" or content.startswith("- "):
                break
            colon = _find_colon(content)
            if colon < 0:
                raise ValueError(f"line {idx + 1}: expected mapping entry, got {content!r}")
            key = _parse_scalar(content[:colon])
            val, idx = self._parse_value(content[colon + 1 :], idx + 1, base_indent)
            mapping[key] = val
        return idx

    def _parse_node(self, idx, base_indent):
        content = self.lines[idx][base_indent:]
        if content == "-" or content.startswith("- "):
            return self._parse_sequence(idx, base_indent)
        mapping = {}
        idx = self._parse_mapping_entries(idx, base_indent, mapping)
        return mapping, idx

    def parse(self):
        idx = self._skip_blank_and_comments(0)
        if idx >= self.n:
            return None
        doc, end = self._parse_node(idx, self._indent_of(idx))
        end = self._skip_blank_and_comments(end)
        if end != self.n:
            raise ValueError(f"unexpected trailing content at line {end + 1}: {self.lines[end]!r}")
        return doc


def _load_yaml_stdlib(text):
    return _YamlParser(text).parse()


def _load_yaml(path):
    return _load_yaml_stdlib(path.read_text(encoding="utf-8"))


def _normalize_pyyaml_keys(obj):
    """Normalize PyYAML 1.1's unquoted `on:` -> `True` key quirk for parity checks."""
    if isinstance(obj, dict):
        return {
            ("on" if k is True else k): _normalize_pyyaml_keys(v)
            for k, v in obj.items()
        }
    if isinstance(obj, list):
        return [_normalize_pyyaml_keys(v) for v in obj]
    return obj


class WorkflowStructureTests(unittest.TestCase):
    def setUp(self):
        self.ci = _load_yaml(WORKFLOWS_DIR / "ci.yml")
        self.jobs = self.ci["jobs"]

    def test_all_workflow_and_action_yaml_files_parse(self):
        files = sorted(WORKFLOWS_DIR.glob("*.yml")) + sorted(ACTIONS_DIR.glob("*/action.yml"))
        self.assertGreaterEqual(len(files), 4)
        for path in files:
            doc = _load_yaml(path)
            self.assertIsInstance(doc, dict, path)

    def test_stdlib_yaml_parser_matches_pyyaml_when_available(self):
        try:
            pyyaml = importlib.import_module("yaml")
        except ImportError:
            return
        if pyyaml is None:
            return
        files = sorted(WORKFLOWS_DIR.glob("*.yml")) + sorted(ACTIONS_DIR.glob("*/action.yml"))
        for path in files:
            text = path.read_text(encoding="utf-8")
            parsed_stdlib = _load_yaml_stdlib(text)
            parsed_pyyaml = _normalize_pyyaml_keys(pyyaml.safe_load(text))
            self.assertEqual(parsed_stdlib, parsed_pyyaml, path)

    def test_pull_request_triggers_include_ready_for_review(self):
        pr = self.ci["on"]["pull_request"]
        self.assertIsInstance(pr, dict)
        self.assertEqual(
            set(pr["types"]),
            {"opened", "synchronize", "reopened", "ready_for_review"},
        )

    def test_job_dependencies_exist_and_are_acyclic(self):
        graph = graphlib.TopologicalSorter()
        for name, job in self.jobs.items():
            needs = job.get("needs", [])
            if isinstance(needs, str):
                needs = [needs]
            self.assertEqual(len(needs), len(set(needs)), name)
            self.assertFalse(set(needs) - self.jobs.keys(), name)
            graph.add(name, *needs)
        self.assertEqual(set(graph.static_order()), self.jobs.keys())

    def test_every_ci_job_has_explicit_timeout(self):
        for name, job in self.jobs.items():
            self.assertIn("timeout-minutes", job, f"job {name!r} missing timeout-minutes")
            self.assertIsInstance(job["timeout-minutes"], int, name)
            self.assertGreater(job["timeout-minutes"], 0, name)
        self.assertEqual(self.jobs["rust"]["timeout-minutes"], 60)
        self.assertEqual(self.jobs["selfhost"]["timeout-minutes"], 75)
        self.assertEqual(self.jobs["release"]["timeout-minutes"], 60)

    def test_js_compiler_is_shared_without_filtering_mixed_suites(self):
        for name in ("rust", "release", "interop", "selfhost"):
            job = self.jobs[name]
            self.assertIn("selfhost-bootstrap", job["needs"])
            steps = job["steps"]
            downloads = [s["with"]["name"] for s in steps
                         if s.get("uses", "").startswith("actions/download-artifact@")]
            self.assertTrue(any("shiki-stage2-standalone" in a for a in downloads), name)
            runs = "\n".join(s.get("run", "") for s in steps)
            if name in ("rust", "release"):
                self.assertIn("needs.selfhost-bootstrap.result == 'skipped'", job["if"])
                self.assertIn("needs.wasi-artifacts.result == 'success'", job["if"])
                self.assertTrue(any("shiki-js-stage1" in a for a in downloads), name)
                self.assertIn("SHIKI_TEST_JS_STAGE2=", runs)
                self.assertIn("LD_LIBRARY_PATH=", runs)
                self.assertLess(runs.index("chmod +x"), runs.index("scripts/shard_tests.py run"))
            else:
                key = "SHIKI_STAGE2_BIN" if name == "interop" else "SHIKI_TEST_JS_STAGE2"
                env = next(s["env"] for s in steps if key in s.get("env", {}))
                self.assertEqual(env[key], env["LD_LIBRARY_PATH"] + "/stage2")
                if name == "selfhost":
                    self.assertEqual(env[key], env["SHIKI_TEST_STAGE2"])
        steps = self.jobs["wasi-artifacts"]["steps"]
        build = next(s for s in steps if "--example stage1" in s.get("run", ""))
        upload = next(s for s in steps if s.get("with", {}).get("name") == "shiki-js-stage1")
        self.assertEqual(build["if"], upload["if"])
        self.assertIn("needs.scope.outputs.draft == 'true'", build["if"])
        self.assertIn("needs.scope.outputs.selfhost == 'false'", build["if"])

    def test_core_job_does_not_duplicate_wasmgc(self):
        core_steps = self.jobs["core"]["steps"]
        for step in core_steps:
            run = step.get("run", "")
            self.assertNotIn("wasmgc", run)
        self.assertTrue(any("proof_terms" in step.get("run", "") for step in core_steps))

    def test_rust_job_dev_opt_level_preserves_assertions_and_overflow_checks(self):
        env = self.jobs["rust"]["env"]
        self.assertEqual(str(env["CARGO_PROFILE_DEV_OPT_LEVEL"]), "1")
        self.assertEqual(str(env["CARGO_PROFILE_DEV_DEBUG_ASSERTIONS"]).lower(), "true")
        self.assertEqual(str(env["CARGO_PROFILE_DEV_OVERFLOW_CHECKS"]).lower(), "true")
        self.assertEqual(self.jobs["rust"]["strategy"]["matrix"]["shard"], ["1/4", "2/4", "3/4", "4/4"])
        self.assertEqual(env, self.jobs["dev-build"]["env"])
        self.assertEqual(env, self.jobs["interop"]["env"])

    def test_selfhost_sharding_and_independent_parallel_jobs(self):
        self.assertEqual(len(self.jobs["selfhost"]["strategy"]["matrix"]["shard"]), 16)
        self.assertEqual(self.jobs["wasi-https-host"]["needs"], "scope")
        self.assertEqual(self.jobs["wasi-https-host"]["if"], self.jobs["selfhost-wasi"]["if"])
        self.assertTrue(any(s.get("with", {}).get("name") == "shiki-wasip2-https-test-host"
                            for s in self.jobs["wasi-https-host"]["steps"]))
        archive = next(s for s in self.jobs["linux-wasi-test-build"]["steps"] if "nextest archive" in s.get("run", ""))
        self.assertEqual(set(archive["env"]), {"SHIKI_STAGE2_DIR", "SHIKI_PROVIDERS_DIR"})
        self.assertIn("linux-test-build", self.jobs)
        self.assertIn("linux-wasi-test-build", self.jobs)
        self.assertIn("native-baseline", self.jobs)
        self.assertIn("native-coverage", self.jobs)
        self.assertIn("selfhost-wasi", self.jobs)
        self.assertEqual(
            set(self.jobs["native-coverage"]["needs"]),
            {"scope", "selfhost-bootstrap", "linux-test-build"},
        )
        self.assertEqual(
            set(self.jobs["linux-wasi-test-build"]["needs"]),
            {"scope", "selfhost-bootstrap", "wasi-artifacts", "linux-test-build"},
        )
        self.assertEqual(
            set(self.jobs["selfhost-wasi"]["needs"]),
            {"scope", "selfhost-bootstrap", "linux-wasi-test-build", "wasi-https-host"},
        )
        self.assertEqual(
            set(self.jobs["native-baseline"]["needs"]),
            {"scope", "selfhost-bootstrap", "linux-test-build"},
        )
        for step in self.jobs["selfhost-bootstrap"]["steps"]:
            self.assertNotIn("bench_stage2_native.py", step.get("run", ""))
        self.assertTrue(
            any("bench_stage2_native.py" in step.get("run", "") for step in self.jobs["native-baseline"]["steps"])
        )

    def test_core_growth_review_is_wired_into_every_bootstrap_workflow(self):
        # ADR 0446. CI, release and scheduled timing accept the same reviewed commit.
        found = {}
        for path in sorted(WORKFLOWS_DIR.glob("*.yml")):
            for name, job in _load_yaml(path)["jobs"].items():
                for step in job.get("steps", []):
                    if "scripts/selfhost_bootstrap.py " not in step.get("run", ""):
                        continue
                    found.setdefault(path.name, []).append(name)
                    if path.name == "native-perf.yml":
                        # It builds two commits. The next test checks each waiver.
                        self.assertNotIn("SHIKI_CORE_GROWTH_REVIEWED", step["env"])
                        self.assertEqual(step["env"]["REVIEWED_SHA"], "${{ vars.SHIKI_CORE_REVIEWED_SHA }}")
                        continue
                    self.assertEqual(
                        step.get("env", {}).get("SHIKI_CORE_GROWTH_REVIEWED"),
                        "${{ vars.SHIKI_CORE_REVIEWED_SHA == github.sha && '1' || '0' }}",
                        f"{path.name}: {name}",
                    )
        self.assertEqual(
            found,
            {
                "ci.yml": ["selfhost-bootstrap", "selfhost-fixed-point"],
                "native-perf.yml": ["measure"],
                "release.yml": ["selfhost-bootstrap"],
            },
        )

    @unittest.skipIf(os.name == "nt" or not shutil.which("bash"), "the step runs in bash on Linux")
    def test_native_perf_waives_core_growth_per_worktree(self):
        # ADR 0446. Run the real step with stub tools and record the waiver each bootstrap receives.
        steps = _load_yaml(WORKFLOWS_DIR / "native-perf.yml")["jobs"]["measure"]["steps"]
        script = next(s["run"] for s in steps if "selfhost_bootstrap.py" in s.get("run", ""))
        stubs = """
git() {
  case "$*" in
    "worktree add"*) mkdir ../baseline ;;
    "-C . rev-parse HEAD") echo candidate-sha ;;
    "-C ../baseline rev-parse HEAD" | "rev-parse --verify"*) echo baseline-sha ;;
    *) echo "unexpected git $*" >&2; return 1 ;;
  esac
}
cargo() { :; }
python3() { echo "${PWD##*/}=${SHIKI_CORE_GROWTH_REVIEWED-unset}"; }
"""
        for reviewed, candidate, baseline in (
            ("candidate-sha", 1, 0),
            ("baseline-sha", 0, 1),
            ("other-sha", 0, 0),
            ("", 0, 0),
        ):
            with self.subTest(reviewed=reviewed), tempfile.TemporaryDirectory() as folder:
                tree = Path(folder) / "candidate"
                tree.mkdir()
                result = subprocess.run(
                    ["bash", "-e", "-c", stubs + script],
                    cwd=tree,
                    env={"PATH": os.environ["PATH"], "BASELINE": "HEAD~20", "REVIEWED_SHA": reviewed},
                    capture_output=True,
                    text=True,
                    timeout=30,
                )
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(result.stdout.split(), [f"candidate={candidate}", f"baseline={baseline}"])

    def test_nextest_archive_build_once_and_zero_compile_shards(self):
        build_runs = "\n".join(s.get("run", "") for s in self.jobs["linux-test-build"]["steps"])
        self.assertIn("nextest archive", build_runs)
        self.assertIn("shiki-linux-tests.tar.zst", build_runs)
        self.assertIn("libshiki_compiler.so", build_runs)
        self.assertIn("libshiki_providers.a", build_runs)
        self.assertIn("libshiki_host_providers.a", build_runs)

        wasi_build_runs = "\n".join(s.get("run", "") for s in self.jobs["linux-wasi-test-build"]["steps"])
        self.assertIn("nextest archive", wasi_build_runs)
        self.assertIn("shiki-linux-wasi-tests.tar.zst", wasi_build_runs)

        for job_name, archive in (
            ("rust", "shiki-dev-tests.tar.zst"),
            ("interop", "shiki-interop-tests.tar.zst"),
            ("release", "shiki-release-tests.tar.zst"),
            ("selfhost", "shiki-linux-tests.tar.zst"),
            ("backends", "shiki-linux-tests.tar.zst"),
            ("portable", "shiki-linux-tests.tar.zst"),
            ("wac", "shiki-linux-tests.tar.zst"),
            ("selfhost-wasi", "shiki-linux-wasi-tests.tar.zst"),
        ):
            steps = self.jobs[job_name]["steps"]
            runs = "\n".join(s.get("run", "") for s in steps)
            self.assertIn(f"--archive-file", runs, job_name)
            self.assertIn(archive, runs, job_name)
            self.assertIn("--workspace-remap .", runs, job_name)
            self.assertIn("--extract-to .", runs, job_name)
            self.assertIn("--extract-overwrite", runs, job_name)
            # Zero Rust compilation inside archived shard/consumer jobs.
            self.assertNotRegex(runs, r"cargo (?:\+stable )?(?:test|check|clippy|fmt|run|build)\b", job_name)
            for line in runs.splitlines():
                if "--archive-file" in line:
                    self.assertNotIn("--release", line, job_name)
                    self.assertNotIn("--locked", line, job_name)
            self.assertFalse(
                any(s.get("uses", "").startswith("Swatinem/rust-cache@") for s in steps),
                f"{job_name} should not restore rust-cache when using archives",
            )

        selfhost_envs = [s.get("env") or {} for s in self.jobs["selfhost"]["steps"]]
        self.assertTrue(
            any("libshiki_compiler.so" in str(e.get("SHIKI_TEST_COMPILER_HOST_LIB", "")) for e in selfhost_envs),
            "selfhost must pass prebuilt SHIKI_TEST_COMPILER_HOST_LIB",
        )

    def test_dev_archive_matches_the_workspace_and_ignored_binding_tests(self):
        steps = self.jobs["dev-build"]["steps"]
        builds = {s["if"]: s["run"] for s in steps if "nextest archive" in s.get("run", "")}
        uploads = {s["with"]["name"]: s for s in steps if s.get("uses", "").startswith("actions/upload-artifact@")}
        self.assertEqual(set(uploads), {"shiki-dev-tests", "shiki-dev-lib", "shiki-interop-tests"})
        for suite, archive in (("rust", "shiki-dev-tests"), ("interop", "shiki-interop-tests")):
            condition = f"matrix.suite == '{suite}'"
            self.assertEqual(uploads[archive]["if"], condition)
            self.assertIn(f'--archive-file "$RUNNER_TEMP/nextest/{archive}.tar.zst"', builds[condition])
            self.assertEqual(uploads[archive]["with"]["path"], "${{ runner.temp }}/nextest/" + archive + ".tar.zst")
            self.assertIn("dev-build", self.jobs[suite]["needs"])
            downloads = {s["with"]["name"]: s["with"]["path"] for s in self.jobs[suite]["steps"]
                         if s.get("uses", "").startswith("actions/download-artifact@")}
            self.assertEqual(downloads[archive], "${{ runner.temp }}/nextest")
            if suite == "rust":
                self.assertEqual(downloads["shiki-dev-lib"], "target/release")
                self.assertEqual(downloads["shiki-wasi-artifacts"], "target/wasm32-wasip1/release")

        workspace = builds["matrix.suite == 'rust'"]
        self.assertIn("nextest archive --workspace --locked", workspace)
        self.assertIn("cp target/release/libshiki_providers.a target/release/libshiki_host_providers.a", workspace)
        archived = re.search(r"-E '([^']+)'", workspace)[1]
        warm = "package(shiki-providers) or package(shiki-rt)"
        self.assertRegex(archived, rf"^not \({re.escape(warm)}\) and not \(package\(shiki-cli\) and binary\(/[^/]+/\)\)$")
        rust = "\n".join(s.get("run", "") for s in self.jobs["rust"]["steps"])
        self.assertEqual(re.findall(r"-E '([^']+)'", rust), [archived])
        for command in ("fmt --all --check", "clippy --workspace --all-targets --locked -- -D warnings",
                        f"nextest run --workspace --locked -E '{warm}'", "test --workspace --locked --doc",
                        "test --locked -p shiki-rt --all-features"):
            self.assertEqual([s.get("if") for s in steps if s.get("run") == "cargo +stable " + command],
                             ["matrix.suite == 'rust'"], command)
        fmt = next(s for s in steps if "./target/debug/shiki fmt --check" in s.get("run", ""))
        self.assertEqual(fmt["if"], "matrix.suite == 'rust' && needs.scope.outputs.proof != 'true'")

        bindings = builds["matrix.suite == 'interop'"]
        self.assertIn("nextest archive --locked -p shiki-cli", bindings)
        expected = {"javascript", "interop", "data_science", "hdf5", "csharp"}
        self.assertCountEqual(re.findall(r"--test (\w+)", bindings), expected | {"plot"})
        steps = self.jobs["interop"]["steps"]
        run = next(s for s in steps if "--name interop" in s.get("run", ""))
        targets = re.search(r"--run-ignored only -E 'binary\(/\^\(([^)]+)\)\$/\)'", run["run"])[1]
        self.assertCountEqual(targets.split("|"), expected)
        plot = next(s for s in steps if "--run-ignored only -E 'binary(=plot)'" in s.get("run", ""))
        self.assertEqual(plot["if"], "matrix.shard == '2/2' && (needs.scope.outputs.plots == 'true' || github.event_name != 'pull_request')")
        web = next(s for s in steps if "node --test scripts/interop.test.mjs" in s.get("run", ""))
        self.assertEqual(web["if"], "matrix.shard == '2/2'")
        self.assertEqual(web["working-directory"], "docs")
        self.assertLess(steps.index(run), steps.index(web))

    def test_dev_build_scope_and_bootstrap_fallback(self):
        build = self.jobs["dev-build"]
        self.assertEqual(build["needs"], ["scope", "wasi-artifacts"])
        interop = "needs.scope.outputs.interop == 'true' && needs.scope.outputs.draft != 'true'"
        regular = "needs.scope.outputs.stdlib_only == 'false' && "
        self.assertEqual(self.jobs["interop"]["if"], regular + interop)
        self.assertEqual(build["if"], regular + "needs.scope.outputs.rust == 'true'")
        self.assertEqual(build["strategy"]["matrix"]["suite"],
                         "${{ fromJSON(" + interop + """ && '["rust","interop"]' || '["rust"]') }}""")
        self.assertEqual(self.jobs["wasi-artifacts"]["if"], regular + "needs.scope.outputs.rust == 'true'")
        self.assertEqual(self.jobs["selfhost-bootstrap"]["if"],
                         regular + "needs.scope.outputs.selfhost == 'true' && needs.scope.outputs.draft != 'true'")
        rust = " ".join(self.jobs["rust"]["if"].split())
        self.assertEqual(rust, regular + "!cancelled() && needs.scope.result == 'success' && needs.wasi-artifacts.result == 'success' && "
                         "needs.dev-build.result == 'success' && (needs.selfhost-bootstrap.result == 'success' || "
                         "(needs.selfhost-bootstrap.result == 'skipped' && (needs.scope.outputs.draft == 'true' || "
                         "needs.scope.outputs.selfhost == 'false'))) && needs.scope.outputs.rust == 'true'")
        for path in (b"README.md", b"editors/vscode/a", b"crates/shiki-gpu/src/lib.rs", b"compiler/main.shiki", b"Cargo.toml"):
            flags = ci_scope.classify("pull_request", [path])
            # Every scoped binding build has both the Rust prerequisites and a real bootstrap.
            if flags["interop"]:
                self.assertTrue(flags["rust"] and flags["selfhost"], path)

    def test_shard_gate_selects_only_in_scope_reports(self):
        gate = self.jobs["test-shards-gate"]
        self.assertEqual(gate["if"], "${{ !cancelled() && needs.scope.outputs.stdlib_only == 'false' && needs.scope.outputs.rust == 'true' && needs.scope.outputs.draft != 'true' }}")
        step = next(s for s in gate["steps"] if "scripts/shard_tests.py gate" in s.get("run", ""))
        self.assertEqual(step["env"], {"INTEROP": "${{ needs.scope.outputs.interop }}",
                                       "SELFHOST": "${{ needs.scope.outputs.selfhost }}"})
        # Exercise the actual bash array expansion without invoking nextest or downloading reports.
        for selfhost, interop in itertools.product(("false", "true"), repeat=2):
            expected = ["rust=4", "release=3"]
            if selfhost == "true":
                expected += ["selfhost=16", "backends=6"]
            if interop == "true":
                expected += ["interop=2"]
            cmd = step["run"].replace('python3 -B scripts/shard_tests.py gate', 'printf "%s\\n"')
            output = subprocess.check_output(["bash", "-eu", "-c", cmd], text=True,
                                             env=dict(os.environ, SELFHOST=selfhost, INTEROP=interop))
            args = output.splitlines()
            self.assertEqual(args[0:2 * len(expected):2], ["--expect"] * len(expected))
            self.assertCountEqual(args[1:2 * len(expected):2], expected)

    def test_gpu_keeps_all_feature_and_embedded_checks(self):
        early, late = self.jobs["gpu-build"], self.jobs["gpu"]
        self.assertEqual(early["needs"], "scope")
        self.assertEqual(early["if"], late["if"])
        self.assertEqual(early["env"], late["env"])
        self.assertEqual(set(late["needs"]), {"scope", "selfhost-bootstrap", "gpu-build"})
        for job, path in ((early, "target/debug/libshiki_gpu.a"), (late, "target/debug")):
            self.assertTrue(any(s.get("with", {}).get("name") == "shiki-gpu-dev" and s["with"]["path"] == path
                                for s in job["steps"]))
            self.assertTrue(any("mesa-vulkan-drivers" in s.get("run", "") for s in job["steps"]))
        runs = [s.get("run") for s in early["steps"]]
        for cmd in ("cargo clippy --workspace --locked --all-targets --all-features -- -D warnings",
                    "cargo build --locked -p shiki-gpu",
                    "cargo test --locked --features gpu -p shiki-interpreter --lib host_inspection_after_return -- --ignored --test-threads=1",
                    "cargo run --locked --features gpu -- science --target gpu --seed 42 --format json"):
            self.assertIn(cmd, runs)
        tests, comparison = [s for s in late["steps"] if "SHIKI_STAGE2_DIR" in s.get("env", {})]
        self.assertEqual(tests["env"]["SHIKI_REQUIRE_GPU_F64"], "1")
        self.assertEqual(tests["run"], "cargo test --locked --features gpu --test science --test gpu_core_stage2 "
                         "--test webgpu_conformance --test gpu_inference --test cnn --test autodiff --test neural "
                         "-- --include-ignored --test-threads=1")
        self.assertIn("cargo build --locked -p shiki-cli --features gpu --bin shiki", comparison["run"])
        self.assertIn("RUSTC=/nonexistent/rustc CARGO=/nonexistent/cargo", comparison["run"])
        self.assertIn("jq -e", comparison["run"])

    def test_time_based_shards_are_complete(self):
        """ADR 0461. The gate expects the shards that the matrix starts, and the build runs what the shards leave out."""
        gate_runs = "\n".join(s.get("run", "") for s in self.jobs["test-shards-gate"]["steps"])
        suites = {"rust": 4, "release": 3, "selfhost": 16, "backends": 6, "interop": 2}
        self.assertEqual(set(self.jobs["test-shards-gate"]["needs"]), {"scope", *suites})
        self.assertEqual(gate_runs.count("--expect "), len(suites))
        for suite, count in suites.items():
            job = self.jobs[suite]
            names = job["strategy"]["matrix"]["shard"]
            self.assertEqual(len(names), count)
            self.assertEqual(names, [f"{i}/{len(names)}" for i in range(1, len(names) + 1)])
            self.assertIn(f"--expect {suite}={len(names)}", gate_runs)
            runs = "\n".join(s.get("run", "") for s in job["steps"])
            self.assertIn(f"scripts/shard_tests.py run --name {suite} --shard ${{{{ matrix.shard }}}}", runs)
            self.assertNotIn("--partition", runs)
            upload = next(s for s in job["steps"] if s.get("with", {}).get("name", "").startswith("shiki-test-shard-"))
            self.assertEqual(upload["if"], "always()")

        build = "\n".join(s.get("run", "") for s in self.jobs["release-build"]["steps"])
        here = re.search(r"nextest run --workspace --locked --release -E '([^']*)'", build)[1]
        shards = "\n".join(s.get("run", "") for s in self.jobs["release"]["steps"])
        # The archive must hold everything that the shards are to list.
        archived = re.search(r"nextest archive --workspace [^']*-E '([^']*)'", build)[1]
        self.assertIn(f"-E 'not ({here}) and {archived}'", shards)
        self.assertIn("cargo +stable test --workspace --locked --release --doc", build)

    def test_every_test_target_runs_in_the_rust_shards_or_in_the_job_that_replaces_them(self):
        """ADR 0461. The gate compares what ran with what was listed, so nothing may be missing from the list."""
        def runs(job):
            return "\n".join(s.get("run", "") for s in self.jobs[job]["steps"])

        def binaries(job):
            return re.search(r"-E 'binary\(/(.*?)/\)", runs(job))[1]

        # All non-CLI tests run in the shards or the two warm packages of dev-build.
        left_out = re.search(r"package\(shiki-cli\) and binary\(/(.*?)/\)", runs("rust"))[1]
        release = re.search(r"package\(shiki-cli\) and binary\(/(.*?)/\)", runs("release"))[1]
        archived = re.search(r're\.compile\(r"(.*?)"\)', runs("linux-test-build"))[1]
        wasi = set(re.findall(r"--test (\w+)", runs("linux-wasi-test-build")))

        manifest = tomllib.loads((ROOT / "crates/shiki-cli/Cargo.toml").read_text("utf-8"))
        targets = [t["name"] for t in manifest["test"]]
        self.assertEqual(len(targets), len(set(targets)))
        replaced = [name for name in targets if re.search(left_out, name)]
        self.assertTrue(replaced)
        self.assertLess(len(replaced), len(targets))
        for name in replaced:
            jobs = [job for job in ("selfhost", "backends", "portable")
                    if re.search(binaries(job), name) and re.search(archived, name)]
            jobs += ["selfhost-wasi"] * (name in wasi)
            if name == "wasmgc":
                jobs += ["release"] * (not re.search(release, name))
            self.assertTrue(jobs, f"no job replaces the rust shards for the test target {name}")

    def test_guide_waits_for_the_conformance_report_but_not_for_candidate_linux(self):
        """ADR 0461. The split moved steps between required jobs and dropped none."""
        def runs(job):
            return "\n".join(s.get("run", "") for s in self.jobs[job]["steps"])

        def artifacts(job, action):
            return [s["with"]["name"] for s in self.jobs[job]["steps"]
                    if s.get("uses", "").startswith(f"actions/{action}-artifact@") and "name" in s["with"]]

        candidate, conformance = self.jobs["candidate-linux"], self.jobs["conformance"]
        for name, job in (("candidate-linux", candidate), ("conformance", conformance)):
            self.assertEqual(set(job["needs"]), {"scope", "package-linux"})
            self.assertEqual(job["if"], self.jobs["package-linux"]["if"])
            self.assertIn(name, self.jobs["ci-required"]["needs"])
            self.assertEqual(ci_gate.REQUIRED_JOBS[name], "selfhost")
            # Both test the CLI of the package.
            self.assertIn("shiki-cli-x86_64-unknown-linux-gnu", artifacts(name, "download"))
            self.assertIn("unzip -jo target/candidate/shiki-*.zip '*/shiki' -d target/release", runs(name))
        for command in ("scripts/cleanroom_e2e.py --zip", "scripts/bench_arrays.py --check", "benchmarks/langarena/test"):
            self.assertIn(command, runs("candidate-linux"))
        steps = [s.get("run", "").strip() for s in conformance["steps"]]
        self.assertIn("python scripts/conformance.py --cli target/release/shiki", steps)
        self.assertIn("python3 -B scripts/test_conformance_fallback.py --cli target/release/shiki", steps)
        self.assertTrue(any("--previous" in s and "--development" in s and "> conformance.json" in s for s in steps))
        for job in (candidate, conformance):
            for step in job["steps"]:
                self.assertNotIn("continue-on-error", step)

        writers = [name for name in self.jobs if "shiki-conformance" in artifacts(name, "upload")]
        self.assertEqual(writers, ["conformance"])
        for reader in ("guide", "pages"):
            self.assertIn("shiki-conformance", artifacts(reader, "download"))
            self.assertIn("conformance", self.jobs[reader]["needs"])
            self.assertIn("needs.conformance.result == 'success'", self.jobs[reader]["if"])
            self.assertIn("node --test scripts/links.test.mjs", runs(reader))
        self.assertNotIn("candidate-linux", self.jobs["guide"]["needs"])
        self.assertNotIn("candidate-linux", self.jobs["guide"]["if"])
        # Nothing is published before the package passed the cleanroom.
        self.assertIn("needs.candidate-linux.result == 'success'", self.jobs["pages"]["if"])
        baselines = [name for name, job in self.jobs.items() for s in job["steps"]
                     if str(s.get("with", {}).get("key", "")).startswith("shiki-baselines-")]
        self.assertEqual(baselines, ["conformance"])

    def test_release_shards_run_every_shared_test_file_once(self):
        """#878. A binary outside the filters below would run nowhere, and one also in `suite` twice."""
        tests = ROOT / "crates/shiki-cli/tests"
        suite = set(re.findall(r'#\[path = "([^"/]+)\.rs"\]', (tests / "suite.rs").read_text("utf-8")))
        manifest = tomllib.loads((ROOT / "crates/shiki-cli/Cargo.toml").read_text("utf-8"))
        alone = {Path(t["path"]).stem for t in manifest["test"]}
        self.assertEqual(suite & alone, set())
        shards = "\n".join(s.get("run", "") for s in self.jobs["release"]["steps"])
        excluded = re.search(r"package\(shiki-cli\) and binary\(/(.*?)/\)", shards)[1]
        for name in ("enum_collections", "pipeline_fallback"):
            self.assertIn(name, alone)
            self.assertIsNone(re.search(excluded, name))
        # Only the packaged CLI of `backends` generates native code for it.
        backends = "\n".join(s.get("run", "") for s in self.jobs["backends"]["steps"])
        built = "\n".join(s.get("run", "") for s in self.jobs["linux-test-build"]["steps"])
        self.assertIn("enum_collections$", re.search(r"-E 'binary\(/(.*?)/\)'", backends)[1])
        self.assertIn("enum_collections$", re.search(r're\.compile\(r"(.*?)"\)', built)[1])
        self.assertNotIn("#[ignore", (tests / "enum_collections.rs").read_text("utf-8"))

    def test_stage2_users_do_not_wait_for_the_fixed_point_but_merging_and_publishing_do(self):
        """ADR 0461."""
        bootstrap = self.jobs["selfhost-bootstrap"]
        fixed = self.jobs["selfhost-fixed-point"]
        self.assertEqual(set(fixed["needs"]), {"scope", "selfhost-bootstrap"})
        self.assertEqual(fixed["if"], bootstrap["if"])
        uploads = {s["with"]["name"]: s["with"]["path"] for s in bootstrap["steps"]
                   if s.get("uses", "").startswith("actions/upload-artifact@")}
        self.assertTrue({"shiki-stage1", "shiki-stage2", "shiki-stage2-standalone",
                         "shiki-stage2-artifacts", "shiki-bootstrap-state"} <= uploads.keys())
        state = uploads["shiki-bootstrap-state"]
        first = "\n".join(s.get("run", "") for s in bootstrap["steps"])
        self.assertIn(f"--until-stage2 {state}", first)
        self.assertNotIn("--verify", first)
        downloads = [s["with"] for s in fixed["steps"]
                     if s.get("uses", "").startswith("actions/download-artifact@")]
        self.assertEqual([(d["name"], d["path"]) for d in downloads], [("shiki-bootstrap-state", state)])
        second = "\n".join(s.get("run", "") for s in fixed["steps"])
        self.assertIn(f"scripts/selfhost_bootstrap.py --verify {state}", second)
        waiting = {name for name, job in self.jobs.items() if "selfhost-fixed-point" in job.get("needs", [])}
        self.assertEqual(waiting, {"pages", "ci-required"})
        self.assertIn("needs.selfhost-fixed-point.result == 'success'", self.jobs["pages"]["if"])
        self.assertEqual(ci_gate.REQUIRED_JOBS["selfhost-fixed-point"], "selfhost")
        # A tagged release builds and verifies all stages in one job.
        tagged = _load_yaml(WORKFLOWS_DIR / "release.yml")["jobs"]["selfhost-bootstrap"]["steps"]
        self.assertNotIn("--until-stage2", "\n".join(s.get("run", "") for s in tagged))

    def test_cleanroom_isolation_in_backends_portable_and_candidates(self):
        for job_name in ("backends", "portable"):
            self.assertEqual(set(self.jobs[job_name]["needs"]), {"scope", "package-linux", "linux-test-build"})
            steps = self.jobs[job_name]["steps"]
            self.assertTrue(
                any(s.get("with", {}).get("name") == "shiki-cli-x86_64-unknown-linux-gnu" for s in steps),
                f"{job_name} must download the packaged CLI",
            )
            self.assertFalse(
                any(s.get("with", {}).get("name") == "shiki-linux-release-bin" for s in steps),
                f"{job_name} must not download unpackaged release binaries",
            )
            runs = "\n".join(s.get("run", "") for s in steps)
            self.assertIn("SHIKI_TEST_CLI=", runs, job_name)
            self.assertIn('rm -f "$GITHUB_WORKSPACE/target/release/shiki"', runs, job_name)
            self.assertIn('test ! -e "$GITHUB_WORKSPACE/target/release/shiki"', runs, job_name)
            self.assertIn("-u CARGO_BIN_EXE_shiki -u NEXTEST_BIN_EXE_shiki", runs, job_name)
            self.assertIn("RUSTC=/nonexistent/rustc CARGO=/nonexistent/cargo", runs, job_name)
            self.assertIn('CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER="$RUNNER_TEMP/cleanroom-runner.sh"', runs, job_name)

        # Ensure packaged-CLI test suites never invoke Command::new(env!("CARGO_BIN_EXE_shiki")) directly.
        for rel in (
            "crates/shiki-cli/tests/backends.rs",
            "crates/shiki-cli/tests/numeric_targets.rs",
            "crates/shiki-cli/tests/portable_standard.rs",
        ):
            src = (ROOT / rel).read_text(encoding="utf-8")
            self.assertNotIn('Command::new(env!("CARGO_BIN_EXE_shiki"))', src, rel)

        for job_name in ("candidate-linux", "candidate-windows", "candidate-macos"):
            steps = self.jobs[job_name]["steps"]
            runs = "\n".join(s.get("run", "") for s in steps)
            self.assertNotIn("--archive-file", runs, job_name)
            self.assertIn("cleanroom_e2e.py", runs, job_name)
            for s in steps:
                self.assertNotIn(
                    s.get("with", {}).get("name"),
                    {"shiki-linux-tests", "shiki-linux-wasi-tests"},
                    f"{job_name} must never use nextest test archives",
                )

    def test_release_cli_and_provider_sharing_in_consumers(self):
        for job_name in ("native-coverage", "component-helper", "wac", "native-baseline"):
            steps = self.jobs[job_name]["steps"]
            self.assertTrue(
                any(
                    s.get("with", {}).get("name") == "shiki-linux-release-bin"
                    and s.get("with", {}).get("path") == "target/release"
                    for s in steps
                ),
                f"{job_name} must reuse shiki-linux-release-bin",
            )
            runs = "\n".join(s.get("run", "") for s in steps)
            self.assertNotIn("-p shiki-providers", runs, job_name)
            self.assertNotIn("-p shiki-host-providers", runs, job_name)
            self.assertNotIn("-p shiki-cli", runs, job_name)

    def test_candidate_prepare_dag_and_prepared_dir_reuse(self):
        self.assertNotIn("candidate-prepare", self.jobs)
        self.assertNotIn("candidate", self.jobs)
        linux = self.jobs["candidate-prepare-linux"]
        package = self.jobs["package-linux"]
        self.assertEqual(linux["needs"], "scope")
        self.assertEqual(linux["if"], package["if"])
        self.assertEqual(set(package["needs"]), {"scope", "wasi-artifacts", "selfhost-bootstrap", "candidate-prepare-linux"})
        self.assertTrue(any("candidate.py --prepare --target x86_64-unknown-linux-gnu --output dist/prepared"
                            in s.get("run", "") for s in linux["steps"]))
        for job in (linux, package):
            self.assertTrue(any(s.get("with", {}).get("name") == "shiki-prepared-x86_64-unknown-linux-gnu"
                                and s["with"]["path"] == "dist/prepared" for s in job["steps"]))
        self.assertTrue(any("--wasi-dir dist/wasi --stage2-dir dist/stage2 --prepared-dir dist/prepared"
                            in s.get("run", "") for s in package["steps"]))
        prep = self.jobs["candidate-prepare-windows"]
        win = self.jobs["candidate-windows"]
        mac = self.jobs["candidate-macos"]
        self.assertEqual(prep["runs-on"], "windows-2025")
        self.assertEqual(prep["needs"], "scope")
        self.assertEqual(win["runs-on"], "windows-2025")
        self.assertIn("candidate-prepare-windows", win["needs"])
        self.assertEqual(mac["runs-on"], "macos-15")
        self.assertEqual(set(mac["needs"]), {"scope", "wasi-artifacts", "selfhost-bootstrap"})
        prep_runs = "\n".join(s.get("run", "") for s in prep["steps"])
        self.assertIn("candidate.py --prepare --target x86_64-pc-windows-msvc", prep_runs)
        self.assertTrue(
            any(s.get("with", {}).get("name") == "shiki-prepared-x86_64-pc-windows-msvc" for s in prep["steps"])
        )
        win_runs = "\n".join(s.get("run", "") for s in win["steps"])
        self.assertIn("--prepared-dir dist/prepared", win_runs)
        self.assertTrue(
            any(s.get("with", {}).get("name") == "shiki-prepared-x86_64-pc-windows-msvc" for s in win["steps"])
        )
        self.assertIn("candidate-macos", self.jobs["pages"]["needs"])
        self.assertIn("candidate-windows", self.jobs["pages"]["needs"])

    def test_platform_native_rename_and_wasi_artifact_reuse(self):
        self.assertNotIn("gpu-check", self.jobs)
        self.assertIn("platform-native", self.jobs)
        pn = self.jobs["platform-native"]
        self.assertIn("wasi-artifacts", pn["needs"])
        steps = pn["steps"]
        self.assertTrue(
            any(
                step.get("with", {}).get("name") == "shiki-wasi-artifacts"
                and step.get("with", {}).get("path") == "target/wasm32-wasip1/release"
                for step in steps
            ),
            "platform-native must download shiki-wasi-artifacts",
        )
        self.assertNotIn("wasm32-wasip1", "\n".join(s.get("run", "") for s in steps))

    def test_windows_host_net_uses_windows_stage1_and_candidate_archives(self):
        job = self.jobs["windows-host-net"]
        self.assertEqual(job["runs-on"], "windows-2025")
        self.assertEqual(
            set(job["needs"]), {"scope", "windows-stage1", "candidate-prepare-windows", "wasi-artifacts"})
        builder = self.jobs["windows-stage1"]
        self.assertEqual(builder["runs-on"], "windows-2025")
        self.assertEqual(builder["needs"], "scope")
        for name in ("windows-stage1", "windows-host-net"):
            self.assertEqual(self.jobs[name]["if"], self.jobs["platform-native"]["if"])
            self.assertIn(name, self.jobs["ci-required"]["needs"])
            self.assertEqual(ci_gate.REQUIRED_JOBS[name], "platform_native")
        self.assertTrue(job["env"]["SHIKI_TEST_STAGE1"].endswith("/windows-stage1.exe"))
        downloads = {
            step["with"]["name"]: step["with"]["path"]
            for step in job["steps"]
            if step.get("uses", "").startswith("actions/download-artifact@")
        }
        self.assertEqual(downloads["shiki-prepared-x86_64-pc-windows-msvc"], "target/release")
        self.assertEqual(downloads["shiki-wasi-artifacts"], "target/wasm32-wasip1/release")
        self.assertEqual(downloads["shiki-windows-stage1"], "target")
        # Both jobs name the same file, built once from this commit.
        stage1 = job["env"]["SHIKI_TEST_STAGE1"]
        builds = [(name, s) for name in ("windows-stage1", "windows-host-net") for s in self.jobs[name]["steps"]
                  if "--bin stage1" in s.get("run", "")]
        self.assertEqual([name for name, _ in builds], ["windows-stage1"])
        self.assertIn(f'--features stage1-builder --bin stage1 -- "{stage1}"', builds[0][1]["run"])
        upload = next(s["with"] for s in builder["steps"] if s.get("uses", "").startswith("actions/upload-artifact@"))
        self.assertEqual(upload["name"], "shiki-windows-stage1")
        self.assertEqual("${{ github.workspace }}/" + upload["path"], stage1)
        self.assertEqual(upload["if-no-files-found"], "error")
        # A build with SHIKI_PROVIDERS_DIR would embed archives that this job does not have. Without it the
        # compiler reads target/release, where windows-host-net puts those of candidate-windows.
        self.assertNotIn("SHIKI_PROVIDERS_DIR", str(builder))
        probes = [s for s in job["steps"] if "windows_directory_handles" in s.get("run", "")]
        self.assertEqual(len(probes), 1)
        self.assertIn("-p shiki-rt --test abi_boundaries", probes[0]["run"])
        self.assertIn("if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }", probes[0]["run"])
        self.assertIn("if ($output -cnotcontains 'symlink conversion passed') { throw", probes[0]["run"])
        self.assertEqual(probes[0]["env"]["SHIKI_REQUIRE_SYMLINKS"], "1")
        suites = [s for s in job["steps"] if "--test windows_native_hosts" in s.get("run", "")]
        self.assertEqual(len(suites), 1)
        self.assertLess(job["steps"].index(probes[0]), job["steps"].index(suites[0]))
        runs = "\n".join(step.get("run", "") for step in job["steps"])
        for suite in ("windows_native_hosts", "selfhost_net"):
            self.assertIn(f"--test {suite}", runs)

    def test_platform_native_runs_node_filesystem_refusal(self):
        steps = self.jobs["platform-native"]["steps"]
        command = ("cargo test --locked -p shiki-cli --test javascript "
                   "filesystem_rejects_unsupported_platform -- --ignored --exact")
        matches = [step for step in steps if command in step.get("run", "")]
        self.assertEqual(len(matches), 1)
        step = matches[0]
        self.assertEqual(step["shell"], "bash")
        self.assertEqual(self._platform_native_entries(step), ["macos-15 1/2", "windows-2025 1/2"])
        self.assertNotIn("continue-on-error", step)
        self.assertIn("set -o pipefail", step["run"])
        self.assertIn(command + " | tee fs-refusal.log", step["run"])
        self.assertIn("grep -Eq '^test result: ok[.] [1-9][0-9]* passed;' fs-refusal.log", step["run"])

    def _platform_native_entries(self, step):
        """The matrix entries that run a step. Only one form of condition is known, so no other can hide a step."""
        entries = self.jobs["platform-native"]["strategy"]["matrix"]["include"]
        condition = step.get("if")
        excluded = None
        if condition is not None:
            match = re.fullmatch(r"matrix\.shard != '([12]/2)'", condition)
            self.assertIsNotNone(match, f"unknown condition: {condition}")
            excluded = match[1]
        return [f"{e['os']} {e['shard']}" for e in entries if e["shard"] != excluded]

    def test_platform_native_shards_run_every_check_once_per_system(self):
        """ADR 0461. Every check runs once per platform. Both shards need the common setup."""
        job = self.jobs["platform-native"]
        self.assertEqual(
            [(e["os"], e["cache-key"], e["shard"]) for e in job["strategy"]["matrix"]["include"]],
            [(os, key, shard) for os, key in (("macos-15", "mac-dev"), ("windows-2025", "win-dev"))
             for shard in ("1/2", "2/2")],
        )
        self.assertEqual(set(job["strategy"]["matrix"]), {"include"})
        where = {}
        for step in job["steps"]:
            entries = self._platform_native_entries(step)
            mac = [entry.split()[1] for entry in entries if entry.startswith("macos-15 ")]
            win = [entry.split()[1] for entry in entries if entry.startswith("windows-2025 ")]
            self.assertEqual(mac, win, step)
            self.assertEqual(len(mac), 1 if "if" in step or "run" in step else 2, step)
            self.assertNotIn("continue-on-error", step)
            if "run" in step:
                self.assertEqual(len(entries), 2, step["run"])
                self.assertNotIn(step["run"], where)
                where[step["run"]] = entries[1]
        runs = "\n".join(where)
        self.assertEqual(len(where), 7)
        # Every target of each command, so that none is lost when a step moves.
        for package, suites in (
            ("shiki-cli", "javascript"),
            ("shiki-interpreter -p shiki-cli", "wasmgc"),
            ("shiki-interpreter", "native_clif native_jit native_tail_jump native_inline native_array_loops "
                                  "native_pass_interactions native_slots native_direct_calls native_value_ops "
                                  "native_slot_reuse native_reuse native_reuse_slots"),
            ("shiki-cli", "jit native_object native_value_ops selfhost_link"),
            ("shiki-cli", "portable_simd parallel_array"),
        ):
            targets = " ".join(f"--test {name}" for name in suites.split())
            self.assertRegex(runs, rf"cargo test --locked -p {package} {targets}(\s|$)")
        self.assertIn("cargo check --locked --features gpu", where)
        self.assertIn("python -B scripts/test_installers.py", where)
        # The writer of `win-dev` runs the commands whose dependencies no other job of that key builds.
        for command, shard in where.items():
            if "--features gpu" in command or "-p shiki-interpreter --test native_clif" in command:
                self.assertEqual(shard, "windows-2025 2/2", command)
        # These suites need Wasmtime and the reactors, so they share a shard with both.
        needs = [s for s in job["steps"] if s.get("uses", "") == "./.github/actions/install-wasmtime"
                 or s.get("uses", "").startswith("actions/download-artifact@")
                 or "--test portable_simd" in s.get("run", "")]
        self.assertEqual(len(needs), 3)
        self.assertEqual(len({s["if"] for s in needs}), 1)

    def test_wasi_artifacts_exports_full_and_domain_reactors(self):
        import candidate

        self.assertIn("shiki_providers.wasm", candidate.WASI_MODULES)
        for domain in ("exact", "pattern", "crypto", "compress", "formats", "unicode"):
            self.assertIn(f"shiki_providers_{domain}.wasm", candidate.WASI_MODULES)

        for wf_name, artifact_name in (
            ("ci.yml", "shiki-wasi-artifacts"),
            ("release.yml", "release-wasi-artifacts"),
        ):
            wf = _load_yaml(WORKFLOWS_DIR / wf_name)
            steps = wf["jobs"]["wasi-artifacts"]["steps"]
            runs = "\n".join(s.get("run", "") for s in steps)
            self.assertIn("scripts/candidate.py --export-wasi-dir dist/wasi", runs, wf_name)
            self.assertTrue(
                any(
                    s.get("with", {}).get("name") == artifact_name
                    and s.get("with", {}).get("path") == "dist/wasi/*"
                    for s in steps
                ),
                f"{wf_name}: wasi-artifacts must upload dist/wasi/* as {artifact_name}",
            )

    def test_wasmtime_consolidated_into_sha256_composite_action(self):
        action_text = (ACTIONS_DIR / "install-wasmtime" / "action.yml").read_text(encoding="utf-8")
        for expected_sha in (
            "a18020674fac4107f329bc9ed720ea9c88e4b30a61e8a527787bcce051123d32",
            "a263f34aefad1b24ba4d9ca635ddfea415f4acfe3f3f1bb6d4525c34fc6a7397",
            "61dd882b44bcf854b301518781f407b9f6db4c6bd157a55f8f44b1f1357f93dc",
            "d2f5853a1cded9b1256b45cd57686b6855e69049ef07fd4ad78feb78dfa3aada",
        ):
            self.assertIn(expected_sha, action_text)
        self.assertIn("wasmtime-v51.0.0-aarch64-linux", action_text)

        for wf_name in ("ci.yml", "wasm-perf.yml"):
            text = (WORKFLOWS_DIR / wf_name).read_text(encoding="utf-8")
            self.assertNotIn("wasmtime-v51.0.0", text, wf_name)
            self.assertIn("./.github/actions/install-wasmtime", text, wf_name)

    def test_setup_shiki_composite_action_security_and_scope_wiring(self):
        action = _load_yaml(ACTIONS_DIR / "setup-shiki" / "action.yml")
        self.assertEqual(action["runs"]["using"], "composite")
        sha_pin = re.compile(r"^[^/]+/[^@]+@[0-9a-f]{40}$")
        for idx, step in enumerate(action["runs"]["steps"]):
            uses = step.get("uses")
            if uses and not uses.startswith("./"):
                self.assertRegex(uses, sha_pin, f"setup-shiki step {idx}: unpinned action {uses!r}")
            self.assertNotIn("${{", step.get("run", ""), f"setup-shiki step {idx} must pass inputs via env:")
        scope_runs = "\n".join(s.get("run", "") for s in self.jobs["scope"]["steps"])
        self.assertIn("scripts/test_installers.py", scope_runs)
        self.assertIn("scripts/test_homebrew_formula.py", scope_runs)
        pn_runs = "\n".join(s.get("run", "") for s in self.jobs["platform-native"]["steps"])
        self.assertIn("scripts/test_installers.py", pn_runs)

    def test_wasm_perf_installs_wasmtime_before_historical_checkout(self):
        wf = _load_yaml(WORKFLOWS_DIR / "wasm-perf.yml")
        steps = wf["jobs"]["measure"]["steps"]
        default_checkout_idx = None
        install_idx = None
        historical_checkout_idx = None
        for i, step in enumerate(steps):
            uses = step.get("uses", "")
            if uses.startswith("actions/checkout@"):
                ref = (step.get("with") or {}).get("ref")
                if ref is None and default_checkout_idx is None:
                    default_checkout_idx = i
                elif ref == "${{ steps.ci.outputs.sha }}":
                    historical_checkout_idx = i
            elif uses == "./.github/actions/install-wasmtime":
                install_idx = i
        self.assertIsNotNone(default_checkout_idx)
        self.assertIsNotNone(install_idx)
        self.assertIsNotNone(historical_checkout_idx)
        self.assertLess(default_checkout_idx, install_idx)
        self.assertLess(install_idx, historical_checkout_idx)

    def test_rust_cache_consolidation_and_single_writer_per_key(self):
        writers_by_key = {}
        keys_seen = set()

        for job_name, job in self.jobs.items():
            for step in job.get("steps", []):
                uses = step.get("uses", "")
                if not uses.startswith("Swatinem/rust-cache@"):
                    continue
                with_cfg = step.get("with", {})
                shared_key = with_cfg.get("shared-key")
                self.assertTrue(shared_key, f"{job_name} rust-cache missing shared-key")

                save_if = with_cfg.get("save-if")
                readers = set()
                if shared_key == "${{ matrix.cache-key }}":
                    include = job["strategy"]["matrix"]["include"]
                    entries = [item["cache-key"] for item in include]
                    self.assertEqual(
                        save_if, "${{ github.ref == 'refs/heads/main' && matrix.shard == '2/2' }}", job_name)
                    # Shard 2/2 alone builds every dependency of `win-dev` (ADR 0461).
                    readers = {i for i, item in enumerate(include) if item["shard"] == "1/2"}
                    self.assertEqual(len(readers), 2)
                else:
                    entries = [shared_key]

                self.assertIsNotNone(save_if, f"{job_name} rust-cache must set explicit save-if")

                for i, key in enumerate(entries):
                    keys_seen.add(key)
                    if i in readers:
                        continue
                    if save_if is False or str(save_if).lower() == "false":
                        continue
                    self.assertIn("refs/heads/main", str(save_if), f"{job_name} writer must gate on main")
                    if "matrix" in job.get("strategy", {}) and "shard" in job["strategy"]["matrix"]:
                        self.assertIn("matrix.shard ==", str(save_if), f"{job_name} matrix writer must pin one shard")
                    writers_by_key.setdefault(key, []).append(job_name)

        self.assertEqual(
            keys_seen,
            {
                "linux-release",
                "linux-dev",
                "linux-wasi",
                "mac-release",
                "win-release",
                "mac-dev",
                "win-dev",
                "docs-pages",
            },
        )
        for key, writers in writers_by_key.items():
            self.assertEqual(len(writers), 1, f"cache key {key!r} must have 1 writer, got {writers}")
        self.assertEqual(set(writers_by_key), keys_seen)

        for reader in (
            "linux-test-build",
            "linux-wasi-test-build",
            "selfhost-bootstrap",
            "package-linux",
            "candidate-prepare-linux",
            "component-helper",
        ):
            cache_steps = [
                s for s in self.jobs[reader]["steps"]
                if s.get("uses", "").startswith("Swatinem/rust-cache@")
            ]
            self.assertEqual(len(cache_steps), 1, reader)
            self.assertEqual(cache_steps[0]["with"]["shared-key"], "linux-release", reader)
            self.assertIs(cache_steps[0]["with"]["save-if"], False, reader)

        self.assertEqual(writers_by_key["linux-dev"], ["dev-build"])
        dev = next(s["with"] for s in self.jobs["dev-build"]["steps"] if s.get("with", {}).get("shared-key") == "linux-dev")
        self.assertEqual(dev["save-if"], "${{ github.ref == 'refs/heads/main' && matrix.suite == 'rust' }}")
        self.assertEqual(writers_by_key["mac-release"], ["candidate-macos"])
        self.assertEqual(writers_by_key["win-release"], ["candidate-prepare-windows"])
        win_cache = [
            s for s in self.jobs["candidate-windows"]["steps"]
            if s.get("uses", "").startswith("Swatinem/rust-cache@")
        ]
        self.assertEqual(len(win_cache), 1)
        self.assertEqual(win_cache[0]["with"]["shared-key"], "win-release")
        self.assertIs(win_cache[0]["with"]["save-if"], False)

    def test_rust_cache_shared_key_cargo_env_parity(self):
        """Every job sharing a rust-cache `shared-key` must expose identical `CARGO_*` env vars."""
        workflow_env = self.ci.get("env") or {}
        cargo_envs_by_key = {}

        for job_name, job in self.jobs.items():
            job_env = job.get("env") or {}
            for step in job.get("steps", []):
                if not step.get("uses", "").startswith("Swatinem/rust-cache@"):
                    continue
                step_env = step.get("env") or {}
                merged = {}
                for source in (workflow_env, job_env, step_env):
                    for k, v in source.items():
                        if str(k).startswith("CARGO_"):
                            merged[str(k)] = str(v)

                shared_key = step["with"]["shared-key"]
                if shared_key == "${{ matrix.cache-key }}":
                    entries = [item["cache-key"] for item in job["strategy"]["matrix"]["include"]]
                else:
                    entries = [shared_key]

                for key in entries:
                    cargo_envs_by_key.setdefault(key, []).append((job_name, merged))

                # The cache restores with the environment of the job, but Cargo compares the profile of the
                # command. An override there is a full cache hit that compiles every dependency again.
                for other in job["steps"]:
                    self.assertNotRegex(other.get("run", ""), _CARGO_PROFILE_SET_RE, job_name)
                    self.assertFalse(
                        [k for k in other.get("env") or {} if str(k).upper().startswith("CARGO_PROFILE_")], job_name)

        for key, entries in cargo_envs_by_key.items():
            first_job, expected = entries[0]
            for job_name, actual in entries[1:]:
                self.assertEqual(
                    actual,
                    expected,
                    f"rust-cache key {key!r}: {job_name} CARGO_* env {actual!r} != {first_job} {expected!r}",
                )

    def test_cargo_profile_overrides_are_told_from_reads(self):
        for command in (
            'echo "$CARGO_PROFILE_RELEASE_CODEGEN_UNITS"',
            'echo "${CARGO_PROFILE_RELEASE_CODEGEN_UNITS:-16}"',
            'test "$CARGO_PROFILE_RELEASE_CODEGEN_UNITS" = 256',
            '[[ $CARGO_PROFILE_RELEASE_CODEGEN_UNITS == 256 ]]',
            'units=$CARGO_PROFILE_RELEASE_CODEGEN_UNITS',
            "printenv CARGO_PROFILE_RELEASE_CODEGEN_UNITS",
            "Write-Output $env:Cargo_Profile_Release_Codegen_Units",
            'if ($env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS -eq "256") { exit 0 }',
            "Get-Item Env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS",
            "Set-Item Env:UNITS $env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS",
            "echo %CARGO_PROFILE_RELEASE_CODEGEN_UNITS%",
        ):
            with self.subTest(allowed=command):
                self.assertNotRegex(command, _CARGO_PROFILE_SET_RE)
        for command in (
            "CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 python scripts/candidate.py",
            "cargo fetch\nCARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 cargo build",
            "export CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16",
            "env CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 cargo build",
            ': "${CARGO_PROFILE_RELEASE_CODEGEN_UNITS:=16}"',
            'echo "CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16" >> "$GITHUB_ENV"',
            '$env:Cargo_Profile_Release_Codegen_Units = "16"',
            '$env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS="16"',
            '${env:Cargo_Profile_Release_Codegen_Units} = "16"',
            "Set-Item Env:Cargo_Profile_Release_Codegen_Units 16",
            "Set-Item -Path 'Env:\\Cargo_Profile_Release_Codegen_Units' -Value 16",
            '[Environment]::SetEnvironmentVariable("Cargo_Profile_Release_Codegen_Units", "16")',
            "set CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16",
            'set "Cargo_Profile_Release_Codegen_Units=16"',
        ):
            with self.subTest(rejected=command):
                self.assertRegex(command, _CARGO_PROFILE_SET_RE)

    def test_ci_required_covers_all_required_jobs_and_matches_gate_script(self):
        gate = self.jobs["ci-required"]
        self.assertEqual(gate["if"], "always()")
        gate_needs = set(gate["needs"])
        expected_required = set(self.jobs) - {"pages", "ci-required"}
        self.assertEqual(gate_needs, expected_required)
        self.assertEqual(gate_needs, set(ci_gate.REQUIRED_JOBS))
        for job, key in ci_gate.REQUIRED_JOBS.items():
            if key not in (None, "guide_pr"):
                self.assertIn(f"needs.scope.outputs.{key} == 'true'", self.jobs[job]["if"], job)

        scope_outputs = set(self.jobs["scope"]["outputs"])
        for job in ci_scope.ALL_JOBS:
            self.assertIn(job, scope_outputs)
        self.assertIn("draft", scope_outputs)

    def test_stdlib_route_excludes_every_regular_job(self):
        guard = "needs.scope.outputs.stdlib_only == 'false'"
        for name, job in self.jobs.items():
            if name in ("scope", "stdlib-fast", "ci-required"):
                continue
            self.assertIn("scope", job["needs"], name)
            condition = " ".join(job["if"].split())
            if name in ("audit", "editor"):
                self.assertEqual(condition, guard, name)
            elif name in ("rust", "release", "guide", "pages"):
                # These handle optional skipped prerequisites with !cancelled().
                self.assertTrue(condition.startswith(guard + " && "), name)
                while "(" in condition:
                    reduced = re.sub(r"\([^()]*\)", "", condition)
                    self.assertNotEqual(condition, reduced, name)
                    condition = reduced
                self.assertNotIn("||", condition, name)
            elif name != "test-shards-gate":  # Its full expression is checked separately.
                key = ci_gate.REQUIRED_JOBS[name]
                expected = f"{guard} && needs.scope.outputs.{key} == 'true'"
                if name not in ("proof", "wasi-artifacts", "dev-build"):
                    expected += " && needs.scope.outputs.draft != 'true'"
                self.assertEqual(condition, expected, name)

    def test_stdlib_fast_verifies_release_without_building_compiler(self):
        scope = self.jobs["scope"]
        self.assertEqual(scope["outputs"]["stdlib_only"], "${{ steps.scope.outputs.stdlib_only }}")
        self.assertIn("python3 -B scripts/test_stdlib_fast.py",
                      [step.get("run") for step in scope["steps"]])
        job = self.jobs["stdlib-fast"]
        self.assertEqual(job["needs"], "scope")
        self.assertEqual(job["if"], "needs.scope.outputs.stdlib_only == 'true' && "
                         "needs.scope.outputs.draft != 'true'")
        self.assertEqual(job["runs-on"], "ubuntu-latest")
        checkout, node, install, test = job["steps"]
        self.assertTrue(checkout["uses"].startswith("actions/checkout@"))
        self.assertEqual(checkout["with"]["fetch-depth"], 2)
        self.assertFalse(checkout["with"]["persist-credentials"])
        self.assertTrue(node["uses"].startswith("actions/setup-node@"))
        self.assertGreaterEqual(int(node["with"]["node-version"]), 24)
        self.assertEqual(install["uses"], "./.github/actions/setup-shiki")
        self.assertEqual(install["with"]["version"], "v0.15.0")
        self.assertEqual(test["run"], "python3 -B scripts/stdlib_fast.py")
        for step in job["steps"]:
            self.assertNotIn("continue-on-error", step)

    def test_phase15_wasm_matrix_and_zero_fallback_gates_are_wired(self):
        scope_runs = "\n".join(s.get("run", "") for s in self.jobs["scope"]["steps"])
        for cmd in (
            "python3 scripts/wasm_matrix.py check --report --no-fallback",
            "python3 -B scripts/test_wasm_matrix.py",
            "node scripts/check_target_support.mjs",
            "node --test scripts/test_target_support.mjs",
            "python3 -B scripts/test_bench_wasm.py",
            "python3 scripts/check_stage0_freeze.py",
            "python3 scripts/check_spec_links.py",
            "python3 -B scripts/test_check_spec_links.py",
            "python3 -B scripts/test_bench_v012.py",
            "python3 -B scripts/test_practical_harness.py",
        ):
            self.assertIn(cmd, scope_runs, f"scope job missing gate: {cmd}")

        wasi_build_steps = self.jobs["linux-wasi-test-build"]["steps"]
        wasi_build_runs = "\n".join(s.get("run", "") for s in wasi_build_steps)
        self.assertIn("--test selfhost_routes", wasi_build_runs)
        self.assertIn("--test pipeline_fallback", wasi_build_runs)
        self.assertIn("--test javascript", wasi_build_runs)
        # The shipped CLI embeds Stage 2. `platform-native` and `release` run wasmgc with Stage 0.
        self.assertIn("--test wasmgc", wasi_build_runs)
        platform_runs = "\n".join(s.get("run", "") for s in self.jobs["platform-native"]["steps"])
        self.assertIn("--test wasmgc", platform_runs)
        self.assertTrue(
            any(s.get("with", {}).get("name") == "shiki-linux-wasi-cli" for s in wasi_build_steps),
            "linux-wasi-test-build must upload shiki-linux-wasi-cli for zero-compile wasm-matrix shards",
        )

        wasi_runs = "\n".join(s.get("run", "") for s in self.jobs["selfhost-wasi"]["steps"])
        self.assertIn("scripts/bench_wasm.py --check", wasi_runs)
        # Each hash partition must cover 1..N. The budget checks run once on a regular shard.
        matrix = self.jobs["selfhost-wasi"]["strategy"]["matrix"]
        self.assertEqual(matrix, {"include": [
            {"suite": suite, "shard": f"{i}/{n}"}
            for suite, n in (("wasi", 4), ("javascript", 2)) for i in range(1, n + 1)
        ]})
        partitions = [s for s in self.jobs["selfhost-wasi"]["steps"] if "--partition" in s.get("run", "")]
        self.assertEqual(len(partitions), 2)
        for step in partitions:
            suite = "javascript" if "--run-ignored only" in step["run"] else "wasi"
            self.assertEqual(step["if"], f"matrix.suite == '{suite}'")
            self.assertIn("--partition hash:${{ matrix.shard }}", step["run"])
        budget = [s for s in self.jobs["selfhost-wasi"]["steps"] if "bench_wasm.py" in s.get("run", "")
                  or s.get("with", {}).get("name") == "shiki-wasm-check"]
        self.assertEqual([s["if"] for s in budget], ["matrix.shard == '1/4'", "always() && matrix.shard == '1/4'"])
        # The shipped CLI embeds Stage 2, so its default JavaScript route needs the Node.js tests too.
        embedded_js = [
            s["run"] for s in self.jobs["selfhost-wasi"]["steps"] if "binary(javascript)" in s.get("run", "")
        ]
        self.assertEqual(len(embedded_js), 1)
        for option in ("shiki-linux-wasi-tests.tar.zst", "--run-ignored only", "--partition hash:${{ matrix.shard }}"):
            self.assertIn(option, embedded_js[0])
        self.assertIn("scripts/test_bench_wasm.py Live", wasi_runs)

        matrix_job = self.jobs["wasm-matrix"]
        self.assertEqual(
            set(matrix_job["needs"]),
            {"scope", "selfhost-bootstrap", "linux-wasi-test-build"},
        )
        names = matrix_job["strategy"]["matrix"]["shard"]
        self.assertEqual(names, [f"{i}/{len(names)}" for i in range(1, len(names) + 1)])
        self.assertEqual(len(names), 16)
        matrix_steps = matrix_job["steps"]
        self.assertTrue(
            any(
                s.get("with", {}).get("name") == "shiki-linux-wasi-cli"
                and s.get("with", {}).get("path") == "target/release"
                for s in matrix_steps
            ),
            "wasm-matrix must reuse prebuilt shiki-linux-wasi-cli",
        )
        self.assertFalse(
            any(s.get("uses", "").startswith("Swatinem/rust-cache@") for s in matrix_steps),
            "wasm-matrix shards must not restore rust-cache",
        )
        matrix_runs = "\n".join(s.get("run", "") for s in matrix_steps)
        self.assertNotIn("cargo +stable build", matrix_runs)
        self.assertNotIn("cargo build", matrix_runs)
        self.assertIn("scripts/wasm_matrix_parallel.py --jobs 4", matrix_runs)
        self.assertIn("--shard", matrix_runs)

        gate_job = self.jobs["wasm-matrix-gate"]
        self.assertEqual(set(gate_job["needs"]), {"scope", "wasm-matrix"})
        gate_runs = "\n".join(s.get("run", "") for s in gate_job["steps"])
        self.assertIn("scripts/wasm_matrix_gate.py target/wasm-matrix/wasm-matrix-shard-*.json", gate_runs)
        self.assertIn("--no-fallback", gate_runs)
        self.assertIn("--no-regressions", gate_runs)
        self.assertIn("--required-pass tests/wasm-matrix/required-pass-v0.14.json", gate_runs)

    def test_retry_workflow_permissions_and_triggers(self):
        retry_wf = _load_yaml(WORKFLOWS_DIR / "retry-unacquired-runner.yml")
        self.assertEqual(
            retry_wf["permissions"],
            {"contents": "read", "actions": "write", "pull-requests": "read"},
        )
        wr = retry_wf["on"]["workflow_run"]
        self.assertEqual(wr["workflows"], ["Shiki"])
        self.assertEqual(wr["types"], ["completed"])
        self.assertIn("run_attempt < 3", retry_wf["jobs"]["retry"]["if"])


class CiGateTests(unittest.TestCase):
    def _make_needs(self, scope_outputs, overrides=None):
        needs = {}
        for job in ci_gate.REQUIRED_JOBS:
            needs[job] = {"result": "success"}
        needs["stdlib-fast"]["result"] = "skipped"
        needs["scope"] = {"result": "success", "outputs": dict(scope_outputs)}
        if overrides:
            for job, result in overrides.items():
                needs[job]["result"] = result
        return needs

    def _full_outputs(self, draft="false"):
        out = {job: "true" for job in ci_scope.ALL_JOBS}
        out["draft"] = draft
        out["docs_only"] = "false"
        out["stdlib_only"] = "false"
        return out

    def test_all_scope_combinations(self):
        # Each family contributes a distinct set of consumers. Guide edits
        # and formal proofs can be combined independently with any family.
        page = b"docs/src/content/docs/guide/loops.md"
        regular = set()
        for path, guide, proof in itertools.product((
                b"crates/shiki-providers/tests/fixture", b"editors/vscode/a", page,
                b"crates/shiki-host-providers/src/lib.rs", b"crates/shiki-gpu/src/lib.rs",
                b"compiler/main.shiki", b"crates/shiki-rt/src/lib.rs", b"Cargo.toml",
        ), ([], [b"README.md"]), ([], [b"formal/example.lean"])):
            examples = {page} if path == page else set()
            scope = ci_scope.classify("pull_request", [path, *guide, *proof], examples)
            regular.add(frozenset(k for k in ci_scope.ALL_JOBS if scope[k]))

        keys = ("draft", "docs_only", "stdlib_only", *ci_scope.ALL_JOBS)
        for event in ("push", "workflow_dispatch", "pull_request"):
            for values in itertools.product(("true", "false"), repeat=len(keys)):
                flags = dict(zip(keys, values))
                active = {job for job in ci_scope.ALL_JOBS if flags[job] == "true"}
                fast = flags["stdlib_only"] == "true"
                docs = flags["docs_only"] == "true"
                if event != "pull_request":
                    valid = not (fast or docs) and active == set(ci_scope.ALL_JOBS)
                elif fast or docs:
                    valid = (fast != docs) and active == (set() if fast else {"guide"})
                else:
                    valid = active in regular
                expected = valid and flags["draft"] == "false"
                if fast:
                    running = {"scope", "stdlib-fast"}
                else:
                    running = {"scope", "audit", "editor"}
                    running.update(job for job, key in ci_gate.REQUIRED_JOBS.items() if key in active)
                    if event == "pull_request" and "guide" in active:
                        running.add("guide")
                results = {job: "success" if job in running else "skipped"
                           for job in ci_gate.REQUIRED_JOBS}
                passed, errors = ci_gate.evaluate(self._make_needs(flags, results), event)
                self.assertEqual(passed, expected, (event, flags, errors))

    def test_every_required_job_and_scope_output_is_checked(self):
        for key in self._full_outputs():
            for value in (None, ""):
                outputs = self._full_outputs()
                if value is None:
                    del outputs[key]
                else:
                    outputs[key] = value
                self.assertFalse(ci_gate.evaluate(self._make_needs(outputs), "pull_request")[0], key)
        for fast in (False, True):
            outputs = self._full_outputs()
            if fast:
                outputs.update(dict.fromkeys(ci_scope.ALL_JOBS, "false"), stdlib_only="true")
            needs = self._make_needs(outputs)
            if fast:
                for name, info in needs.items():
                    info["result"] = "success" if name in ("scope", "stdlib-fast") else "skipped"
            self.assertTrue(ci_gate.evaluate(needs, "pull_request")[0])
            for job in ci_gate.REQUIRED_JOBS:
                for result in ("failure", "cancelled", "skipped", "success", None):
                    if result == needs[job]["result"]:
                        continue
                    changed = needs.copy()
                    if result is None:
                        del changed[job]
                    else:
                        changed[job] = dict(needs[job], result=result)
                    passed, errors = ci_gate.evaluate(changed, "pull_request")
                    self.assertFalse(passed, (fast, job, result))
                    self.assertTrue(any(job in e for e in errors), errors)

    def test_stdlib_gate_command(self):
        # Execute the actual workflow gate, including the
        # intentionally skipped jobs on both sides of the route.
        step = _load_yaml(WORKFLOWS_DIR / "ci.yml")["jobs"]["ci-required"]["steps"][-1]
        self.assertEqual(step["run"], "python3 -B scripts/ci_gate.py")
        self.assertEqual(ci_gate.REQUIRED_JOBS["stdlib-fast"], "stdlib_only")
        module = b"crates/shiki-syntax/std/semver.shiki"
        guide = b"docs/src/content/docs/guide/loops.md"

        def check(paths, expected, *, event="pull_request", draft=False, **overrides):
            flags = ci_scope.classify(event, paths)
            outputs = {k: str(v).lower() for k, v in flags.items()}
            outputs["draft"] = str(draft).lower()
            needs = self._make_needs(outputs)
            for job, key in ci_gate.REQUIRED_JOBS.items():
                if flags["stdlib_only"]:
                    enabled = job in ("scope", "stdlib-fast")
                elif key == "guide_pr":
                    enabled = event == "pull_request" and flags["guide"]
                else:
                    enabled = key is None or flags[key]
                if not enabled:
                    needs[job]["result"] = "skipped"
            fast = flags["stdlib_only"] and not draft
            needs["stdlib-fast"] = {"result": "success" if fast else "skipped"}
            for job, result in overrides.items():
                needs[job]["result"] = result
            result = subprocess.run(
                ["bash", "-e", "-c", step["run"]], cwd=ROOT,
                env={**os.environ, "NEEDS_JSON": json.dumps(needs), "EVENT_NAME": event,
                     "IS_DRAFT": str(draft).lower()}, capture_output=True, text=True,
            )
            self.assertEqual(result.returncode, int(not expected), result.stderr)

        check([module], True)
        check([module, guide], True)
        check([module, guide], False, guide="skipped")
        check([module], False, draft=True)
        check([module], False, scope="failure")
        for result in ("failure", "skipped", "cancelled"):
            check([module], False, **{"stdlib-fast": result})
        check([module], True, event="push")
        check([guide], True)
        check([module, b"Cargo.lock"], True)
        check([module, b"Cargo.lock"], False, rust="skipped")

    def test_stdlib_gate_truth_table(self):
        outcomes = ("success", "skipped", "failure", "cancelled")
        events = ("pull_request", "push", "workflow_dispatch")
        for event, draft, enabled, scope, fast in itertools.product(
                events, ("true", "false"), ("true", "false"), outcomes, outcomes):
            outputs = self._full_outputs(draft)
            if enabled == "true":
                outputs.update(dict.fromkeys(ci_scope.ALL_JOBS, "false"), stdlib_only="true")
                results = dict.fromkeys(ci_gate.REQUIRED_JOBS, "skipped")
            else:
                results = {} if event == "pull_request" else {"guide": "skipped"}
            results.update({"scope": scope, "stdlib-fast": fast})
            needs = self._make_needs(outputs, results)
            passed, errors = ci_gate.evaluate(needs, event)
            expected = (draft == "false" and scope == "success" and
                        ((enabled == "true" and event == "pull_request" and fast == "success")
                         or (enabled == "false" and fast == "skipped")))
            self.assertEqual(passed, expected, (event, draft, enabled, scope, fast, errors))

    def test_main_push_passes_when_guide_skipped(self):
        needs = self._make_needs(self._full_outputs(), {"guide": "skipped"})
        passed, errors = ci_gate.evaluate(needs, "push", is_draft=False)
        self.assertTrue(passed, errors)

    def test_docs_only_pr_passes_when_out_of_scope_jobs_skipped(self):
        outputs = {job: "false" for job in ci_scope.ALL_JOBS}
        outputs["guide"] = "true"
        outputs["docs_only"] = "true"
        outputs["stdlib_only"] = "false"
        outputs["draft"] = "false"
        skipped = {
            job: "skipped"
            for job, key in ci_gate.REQUIRED_JOBS.items()
            if key not in (None, "guide_pr")
        }
        needs = self._make_needs(outputs, skipped)
        passed, errors = ci_gate.evaluate(needs, "pull_request", is_draft=False)
        self.assertTrue(passed, errors)

    def test_draft_pr_always_fails_gate(self):
        needs = self._make_needs(self._full_outputs(draft="true"))
        passed, errors = ci_gate.evaluate(needs, "pull_request", is_draft=True)
        self.assertFalse(passed)
        self.assertTrue(any("Draft PR" in e for e in errors))

    def test_unexpected_skip_fails_gate(self):
        needs = self._make_needs(self._full_outputs(), {"candidate-windows": "skipped"})
        passed, errors = ci_gate.evaluate(needs, "pull_request", is_draft=False)
        self.assertFalse(passed)
        self.assertTrue(any("candidate-windows: skipped unexpectedly" in e for e in errors))

    def test_guide_skipped_on_pr_when_enabled_fails_gate(self):
        needs = self._make_needs(self._full_outputs(), {"guide": "skipped"})
        passed, errors = ci_gate.evaluate(needs, "pull_request", is_draft=False)
        self.assertFalse(passed)
        self.assertTrue(any("guide: skipped unexpectedly" in e for e in errors))

    def test_cancelled_or_failed_job_fails_gate(self):
        for bad in ("failure", "cancelled"):
            needs = self._make_needs(self._full_outputs(), {"platform-native": bad})
            passed, errors = ci_gate.evaluate(needs, "pull_request", is_draft=False)
            self.assertFalse(passed)
            self.assertTrue(any("platform-native" in e for e in errors))

    def test_failed_scope_fails_gate(self):
        needs = self._make_needs(self._full_outputs())
        needs["scope"]["result"] = "failure"
        passed, errors = ci_gate.evaluate(needs, "pull_request", is_draft=False)
        self.assertFalse(passed)
        self.assertTrue(any("scope" in e for e in errors))


class RetryUnacquiredRunnerTests(unittest.TestCase):
    def _job(self, name, conclusion, runner_id=101, runner_name="ubuntu-runner", steps=None, status="completed"):
        return {
            "name": name,
            "status": status,
            "conclusion": conclusion,
            "runner_id": runner_id,
            "runner_name": runner_name,
            "steps": steps if steps is not None else [{"name": "Run", "started_at": "2026-01-01T00:00:00Z", "conclusion": "success"}],
        }

    def test_retries_when_only_unacquired_cancelled_job_and_gate_failed(self):
        jobs = [
            self._job("scope", "success"),
            self._job("rust (1/4)", "success"),
            self._job("candidate (macos-15)", "cancelled", runner_id=None, runner_name=None, steps=[]),
            self._job("pages", "skipped", runner_id=None, runner_name=None, steps=[]),
            self._job("ci-required", "failure"),
        ]
        should, reason = retry_mod.decide_retry(1, jobs, is_current_head=True)
        self.assertTrue(should, reason)

    def test_retries_when_unacquired_steps_are_all_skipped(self):
        jobs = [
            self._job("scope", "success"),
            self._job(
                "platform-native (macos-15)",
                "cancelled",
                runner_id=0,
                runner_name="",
                steps=[{"name": "Checkout", "started_at": None, "conclusion": "skipped"}],
            ),
            self._job("ci-required", "failure"),
        ]
        should, reason = retry_mod.decide_retry(2, jobs, is_current_head=True)
        self.assertTrue(should, reason)

    def test_never_retries_on_attempt_3_or_higher(self):
        jobs = [
            self._job("scope", "success"),
            self._job("candidate (macos-15)", "cancelled", runner_id=None, runner_name=None, steps=[]),
        ]
        should, _ = retry_mod.decide_retry(3, jobs, is_current_head=True)
        self.assertFalse(should)

    def test_never_retries_real_failure_or_flake(self):
        jobs = [
            self._job("scope", "success"),
            self._job("rust (1/4)", "failure"),
            self._job("candidate (macos-15)", "cancelled", runner_id=None, runner_name=None, steps=[]),
        ]
        should, _ = retry_mod.decide_retry(1, jobs, is_current_head=True)
        self.assertFalse(should)

    def test_never_retries_cancelled_job_that_acquired_runner_or_ran_steps(self):
        for bad_job in (
            self._job("candidate (macos-15)", "cancelled", runner_id=42, runner_name="mac-runner", steps=[]),
            self._job(
                "candidate (macos-15)",
                "cancelled",
                runner_id=None,
                runner_name=None,
                steps=[{"name": "Step", "started_at": "2026-01-01T00:00:00Z", "conclusion": "cancelled"}],
            ),
        ):
            jobs = [self._job("scope", "success"), bad_job]
            should, _ = retry_mod.decide_retry(1, jobs, is_current_head=True)
            self.assertFalse(should)

    def test_never_retries_draft_pr_with_unacquired_job(self):
        eligible, reason = retry_mod.check_run_eligible(
            "pull_request",
            "feat/draft",
            "abc123",
            run_id=100,
            run_number=50,
            prs=[{"state": "open", "draft": True, "head": {"sha": "abc123"}}],
            related_runs=[{"id": 100, "run_number": 50}],
        )
        self.assertFalse(eligible)
        jobs = [
            self._job("scope", "success"),
            self._job("rust (1/4)", "cancelled", runner_id=None, runner_name=None, steps=[]),
            self._job("ci-required", "failure"),
        ]
        should, _ = retry_mod.decide_retry(1, jobs, is_current_head=eligible, ineligible_reason=reason)
        self.assertFalse(should)

    def test_never_retries_pr_with_empty_pull_requests_association(self):
        eligible, reason = retry_mod.check_run_eligible(
            "pull_request",
            "feat/fork",
            "abc123",
            run_id=100,
            run_number=50,
            prs=[],
            related_runs=[{"id": 100, "run_number": 50}],
        )
        self.assertFalse(eligible)
        jobs = [
            self._job("scope", "success"),
            self._job("candidate (macos-15)", "cancelled", runner_id=None, runner_name=None, steps=[]),
            self._job("ci-required", "failure"),
        ]
        should, _ = retry_mod.decide_retry(1, jobs, is_current_head=eligible, ineligible_reason=reason)
        self.assertFalse(should)

    def test_never_retries_older_run_superseded_by_same_sha_ready_for_review(self):
        eligible, reason = retry_mod.check_run_eligible(
            "pull_request",
            "feat/pr",
            "abc123",
            run_id=100,
            run_number=50,
            prs=[{"state": "open", "draft": False, "head": {"sha": "abc123"}}],
            related_runs=[
                {"id": 101, "run_number": 51},
                {"id": 100, "run_number": 50},
            ],
        )
        self.assertFalse(eligible)
        self.assertIn("superseded", reason)
        jobs = [
            self._job("scope", "success"),
            self._job("rust (1/4)", "cancelled", runner_id=None, runner_name=None, steps=[]),
            self._job("ci-required", "failure"),
        ]
        should, _ = retry_mod.decide_retry(1, jobs, is_current_head=eligible, ineligible_reason=reason)
        self.assertFalse(should)

    def test_eligible_open_non_draft_pr_at_current_head_retries(self):
        eligible, reason = retry_mod.check_run_eligible(
            "pull_request",
            "feat/pr",
            "abc123",
            run_id=101,
            run_number=51,
            prs=[{"state": "open", "draft": False, "head": {"sha": "abc123"}}],
            related_runs=[
                {"id": 101, "run_number": 51},
                {"id": 100, "run_number": 50},
            ],
        )
        self.assertTrue(eligible, reason)

    def test_never_retries_superseded_or_early_cancelled_run(self):
        unacquired = [
            self._job("scope", "success"),
            self._job("candidate (macos-15)", "cancelled", runner_id=None, runner_name=None, steps=[]),
        ]
        should, _ = retry_mod.decide_retry(1, unacquired, is_current_head=False)
        self.assertFalse(should)

        early_cancelled = [
            self._job("scope", "cancelled", runner_id=None, runner_name=None, steps=[]),
        ]
        should, _ = retry_mod.decide_retry(1, early_cancelled, is_current_head=True)
        self.assertFalse(should)


class ReleaseWorkflowTests(unittest.TestCase):
    def setUp(self):
        self.release = _load_yaml(WORKFLOWS_DIR / "release.yml")
        self.jobs = self.release["jobs"]

    def test_triggers_concurrency_and_timeouts(self):
        self.assertEqual(self.release["on"]["push"]["tags"], ["v*.*.*"])
        self.assertIn("workflow_dispatch", self.release["on"])
        self.assertIs(self.release["concurrency"]["cancel-in-progress"], False)
        for name, job in self.jobs.items():
            self.assertIn("timeout-minutes", job, f"release job {name!r} missing timeout-minutes")
            self.assertIsInstance(job["timeout-minutes"], int, name)
            self.assertGreater(job["timeout-minutes"], 0, name)

    def test_minimal_permissions_and_read_only_stage_separation(self):
        self.assertEqual(self.release["permissions"], {"contents": "read"})
        self.assertIn("stage", self.jobs)
        self.assertIn("publish-homebrew", self.jobs)
        for name, job in self.jobs.items():
            if name == "publish":
                self.assertEqual(
                    job.get("permissions"),
                    {
                        "contents": "write",
                        "id-token": "write",
                        "attestations": "write",
                    },
                )
            elif name == "publish-homebrew":
                self.assertEqual(job.get("permissions"), {"contents": "read"})
            else:
                self.assertNotIn("permissions", job, f"{name} must inherit read-only permissions")

        stage = self.jobs["stage"]
        self.assertEqual(
            set(stage["needs"]),
            {
                "verify-tag",
                "editor",
                "build-linux",
                "verify-linux-glibc",
                "build-linux-arm64",
                "verify-linux-arm64-glibc",
                "build-macos",
                "build-windows",
            },
        )
        stage_runs = "\n".join(s.get("run", "") for s in stage["steps"])
        self.assertIn("scripts/release_tag.py stage", stage_runs)
        self.assertIn("sha256sum -c SHA256SUMS.txt", stage_runs)
        self.assertIn("scripts/homebrew_formula.py", stage_runs)
        self.assertIn("ruby -c", stage_runs)
        self.assertTrue(
            any(s.get("with", {}).get("name") == "release-staged-bundle" for s in stage["steps"])
        )
        self.assertTrue(
            any(s.get("with", {}).get("name") == "release-homebrew-formula" for s in stage["steps"])
        )

    def test_no_raw_github_context_interpolation_in_run_blocks(self):
        for name, job in self.jobs.items():
            for idx, step in enumerate(job.get("steps", [])):
                run = step.get("run", "")
                self.assertNotIn("${{ github.ref", run, f"{name} step {idx} interpolates github.ref")
                self.assertNotIn("${{ github.event", run, f"{name} step {idx} interpolates github.event")
                self.assertNotIn("${{ github.sha", run, f"{name} step {idx} interpolates github.sha")
                self.assertNotIn("${{", run, f"{name} step {idx} must pass expressions via env:")

    def test_all_external_actions_are_sha_pinned_and_wasmtime_uses_composite_action(self):
        sha_pin = re.compile(r"^[^/]+/[^@]+@[0-9a-f]{40}$")
        for name, job in self.jobs.items():
            for step in job.get("steps", []):
                uses = step.get("uses")
                if not uses or uses.startswith("./"):
                    continue
                self.assertRegex(uses, sha_pin, f"{name}: unpinned action {uses!r}")
        text = (WORKFLOWS_DIR / "release.yml").read_text(encoding="utf-8")
        self.assertNotIn("wasmtime-v51.0.0", text)
        for os_job in ("build-linux", "build-linux-arm64", "build-macos", "build-windows"):
            steps = self.jobs[os_job]["steps"]
            self.assertTrue(
                any(s.get("uses") == "./.github/actions/install-wasmtime" for s in steps),
                f"{os_job} must install Wasmtime via SHA-256-pinned composite action",
            )

    def test_restored_caches_come_from_the_same_runner_image(self):
        """An archive with objects of another image can break on the oldest supported system (#1064)."""
        def cached(jobs):
            for name, job in jobs.items():
                for step in job["steps"]:
                    if step.get("uses", "").startswith("Swatinem/rust-cache@"):
                        yield name, job["runs-on"], step["with"]

        writers = {}
        for _, image, options in cached(_load_yaml(WORKFLOWS_DIR / "ci.yml")["jobs"]):
            if options["save-if"] is not False:
                writers.setdefault(options["shared-key"], set()).add(image)
        restored = {options["shared-key"] for _, _, options in cached(self.jobs)}
        self.assertLessEqual({"mac-release", "win-release"}, restored)
        for name, image, options in cached(self.jobs):
            self.assertIs(options["save-if"], False, name)
            self.assertLessEqual(writers.get(options["shared-key"], set()), {image}, name)

    def test_linux_verification_runs_the_sqlite_provider(self):
        for name in ("verify-linux-glibc", "verify-linux-arm64-glibc"):
            job = self.jobs[name]
            self.assertEqual(job["container"], {"image": "ubuntu:24.04"}, name)
            runs = "\n".join(s.get("run", "") for s in job["steps"])
            self.assertIn("Sql.transaction(", runs, name)
            self.assertIn('"$work/sqlite-bin" --policy "$work/policy.json"', runs, name)

    def test_publish_requires_protected_tag_all_four_targets_and_remote_tag_match(self):
        pub = self.jobs["publish"]
        self.assertEqual(
            set(pub["needs"]),
            {
                "verify-tag",
                "editor",
                "build-linux",
                "verify-linux-glibc",
                "build-linux-arm64",
                "verify-linux-arm64-glibc",
                "build-macos",
                "build-windows",
                "stage",
            },
        )
        self.assertEqual(pub.get("outputs", {}).get("tag"), "${{ needs.verify-tag.outputs.tag }}")
        job_if = pub.get("if", "")
        self.assertIn("github.event_name == 'push'", job_if)
        self.assertIn("startsWith(github.ref, 'refs/tags/v')", job_if)
        self.assertIn("github.ref_protected == true", job_if)

        steps = pub["steps"]
        attest_steps = [
            s for s in steps
            if s.get("uses", "").startswith("actions/attest-build-provenance@")
        ]
        self.assertEqual(len(attest_steps), 1)
        subject_path = attest_steps[0]["with"]["subject-path"]
        self.assertIn("dist/release/shiki-*.zip", subject_path)
        self.assertIn("dist/release/shiki-lang.vsix", subject_path)
        runs = "\n".join(s.get("run", "") for s in steps)
        self.assertIn("git ls-remote origin", runs)
        self.assertIn("EXPECTED_SHA", runs)
        self.assertIn("sha256sum -c SHA256SUMS.txt", runs)
        self.assertIn("gh release create", runs)
        self.assertIn("--verify-tag", runs)

    def test_publish_homebrew_security_and_graceful_skip(self):
        hb = self.jobs["publish-homebrew"]
        self.assertEqual(hb["needs"], ["publish"])
        self.assertEqual(hb["permissions"], {"contents": "read"})
        hb_if = hb.get("if", "")
        self.assertIn("github.event_name == 'push'", hb_if)
        self.assertIn("startsWith(github.ref, 'refs/tags/v')", hb_if)
        self.assertIn("github.ref_protected == true", hb_if)
        hb_concurrency = hb.get("concurrency")
        self.assertIsInstance(hb_concurrency, dict, "publish-homebrew must declare cross-tag concurrency")
        self.assertEqual(hb_concurrency.get("group"), "publish-homebrew-tap")
        self.assertIs(hb_concurrency.get("cancel-in-progress"), False)

        checkout_steps = [s for s in hb["steps"] if s.get("uses", "").startswith("actions/checkout@")]
        self.assertEqual(len(checkout_steps), 1)
        self.assertIs(checkout_steps[0].get("with", {}).get("persist-credentials"), False)

        update_step = next(s for s in hb["steps"] if "HOMEBREW_TAP_TOKEN" in (s.get("env") or {}))
        env = update_step["env"]
        self.assertEqual(env["HOMEBREW_TAP_TOKEN"], "${{ secrets.HOMEBREW_TAP_TOKEN }}")
        self.assertIn("ks250206/homebrew-tap", env["HOMEBREW_TAP_REPO"])
        self.assertEqual(env["RELEASE_TAG"], "${{ needs.publish.outputs.tag }}")
        run = update_step["run"]
        self.assertIn("::notice::", run)
        self.assertIn("scripts/homebrew_formula.py", run)
        self.assertIn("--check", run)
        self.assertIn("--update-existing", run)
        self.assertIn("skipped_*", run)
        self.assertIn("GIT_ASKPASS", run)
        self.assertIn("GIT_TERMINAL_PROMPT=0", run)
        self.assertNotIn("${HOMEBREW_TAP_TOKEN}@", run)

    def test_publish_extension_job_security_and_opt_in_registries(self):
        self.assertIn("publish-extension", self.jobs)
        ext = self.jobs["publish-extension"]
        self.assertEqual(set(ext["needs"]), {"publish"})
        self.assertNotIn("permissions", ext, "publish-extension must inherit top-level contents: read")

        job_if = ext.get("if", "")
        self.assertIn("github.event_name == 'push'", job_if)
        self.assertIn("startsWith(github.ref, 'refs/tags/v')", job_if)
        self.assertIn("github.ref_protected == true", job_if)

        steps = ext["steps"]
        self.assertTrue(
            any(s.get("with", {}).get("name") == "release-staged-bundle" for s in steps),
            "publish-extension must download release-staged-bundle",
        )
        runs = "\n".join(s.get("run", "") for s in steps)
        self.assertIn("sha256sum -c SHA256SUMS.txt", runs)
        self.assertNotIn("npm install", runs, "publish-extension must use lockfile-pinned npm ci, never npm install")

        install_step = next(
            (s for s in steps if "npm ci --ignore-scripts" in s.get("run", "")),
            None,
        )
        self.assertIsNotNone(install_step, "publish-extension must have a dedicated npm ci --ignore-scripts step")
        self.assertEqual(install_step.get("working-directory"), "editors/vscode")
        install_env = install_step.get("env") or {}
        self.assertNotIn("VSCE_PAT", install_env, "install step must not receive VSCE_PAT")
        self.assertNotIn("OVSX_PAT", install_env, "install step must not receive OVSX_PAT")

        vsce_step = next(
            (s for s in steps if (s.get("env") or {}).get("VSCE_PAT") == "${{ secrets.VSCE_PAT }}"),
            None,
        )
        self.assertIsNotNone(vsce_step, "missing VSCE_PAT Marketplace publish step")
        self.assertNotIn("continue-on-error", vsce_step)
        self.assertNotIn("OVSX_PAT", vsce_step.get("env") or {})
        vsce_run = vsce_step.get("run", "")
        self.assertIn("skipping Visual Studio Marketplace", vsce_run)
        self.assertNotIn("npm ci", vsce_run)
        self.assertIn("editors/vscode/node_modules/.bin/vsce publish", vsce_run)
        self.assertIn("dist/release/shiki-lang.vsix", vsce_run)
        self.assertNotIn("--pat", vsce_run, "VSCE_PAT must be read from env, not passed on CLI argv")

        ovsx_step = next(
            (s for s in steps if (s.get("env") or {}).get("OVSX_PAT") == "${{ secrets.OVSX_PAT }}"),
            None,
        )
        self.assertIsNotNone(ovsx_step, "missing OVSX_PAT Open VSX publish step")
        self.assertNotIn("continue-on-error", ovsx_step)
        self.assertNotIn("VSCE_PAT", ovsx_step.get("env") or {})
        ovsx_run = ovsx_step.get("run", "")
        self.assertIn("skipping Open VSX Registry", ovsx_run)
        self.assertNotIn("npm install", ovsx_run)
        self.assertIn("editors/vscode/node_modules/.bin/ovsx publish", ovsx_run)
        self.assertIn("dist/release/shiki-lang.vsix", ovsx_run)
        self.assertNotIn("--pat", ovsx_run, "OVSX_PAT must be read from env, not passed on CLI argv")

        # Both release.yml and ci.yml editor jobs must run unit tests before packaging.
        ci = _load_yaml(WORKFLOWS_DIR / "ci.yml")
        for label, editor_job in (("release.yml", self.jobs["editor"]), ("ci.yml", ci["jobs"]["editor"])):
            editor_runs = "\n".join(s.get("run", "") for s in editor_job["steps"])
            self.assertIn("npm run test:unit", editor_runs, label)
            self.assertIn("npm run package", editor_runs, label)

    def test_tag_check_linux_glibc_bash_and_windows_offline_isolation(self):
        verify_runs = "\n".join(s.get("run", "") for s in self.jobs["verify-tag"]["steps"])
        self.assertIn("scripts/release_tag.py check", verify_runs)
        self.assertIn("scripts/test_homebrew_formula.py", verify_runs)

        self.assertEqual(self.jobs["build-linux-arm64"]["runs-on"], "ubuntu-24.04-arm")
        arm_runs = "\n".join(s.get("run", "") for s in self.jobs["build-linux-arm64"]["steps"])
        self.assertIn("--target aarch64-unknown-linux-gnu", arm_runs)
        self.assertTrue(
            any(
                s.get("with", {}).get("name") == "release-cli-aarch64-unknown-linux-gnu"
                for s in self.jobs["build-linux-arm64"]["steps"]
            )
        )

        for job_name, expected_runner, expected_target in (
            ("verify-linux-glibc", "ubuntu-24.04", "x86_64-unknown-linux-gnu"),
            ("verify-linux-arm64-glibc", "ubuntu-24.04-arm", "aarch64-unknown-linux-gnu"),
        ):
            glibc = self.jobs[job_name]
            self.assertEqual(glibc["runs-on"], expected_runner, job_name)
            self.assertEqual(glibc["container"]["image"], "ubuntu:24.04", job_name)
            glibc_run_steps = [s for s in glibc["steps"] if "run" in s]
            self.assertTrue(glibc_run_steps, job_name)
            for step in glibc_run_steps:
                self.assertEqual(step.get("shell"), "bash", f"{job_name}: container step using pipefail must set shell: bash")
            glibc_runs = "\n".join(s["run"] for s in glibc_run_steps)
            self.assertIn("GLIBC_", glibc_runs, job_name)
            self.assertIn("--version", glibc_runs, job_name)
            self.assertIn("--verbose", glibc_runs, job_name)
            self.assertIn("--target native", glibc_runs, job_name)
            self.assertIn(expected_target, glibc_runs, job_name)

        for os_job in ("build-linux", "build-linux-arm64", "build-macos", "build-windows"):
            runs = "\n".join(s.get("run", "") for s in self.jobs[os_job]["steps"])
            self.assertIn("cleanroom_e2e.py", runs, os_job)
            self.assertIn("--revision", runs, os_job)

        win_steps = self.jobs["build-windows"]["steps"]
        win_cleanroom = next(s for s in win_steps if "cleanroom_e2e.py" in s.get("run", ""))
        self.assertEqual(win_cleanroom.get("env", {}).get("SHIKI_OFFLINE_VERIFY"), "1")
        win_run = win_cleanroom["run"]
        self.assertIn("Get-NetFirewallProfile -Name Domain,Public,Private", win_run)
        self.assertIn("Set-NetFirewallProfile -Profile Domain,Public,Private -Enabled True -DefaultOutboundAction Block", win_run)
        self.assertIn("Runner.Worker", win_run)
        self.assertIn("Runner.Listener", win_run)
        self.assertIn("Runner.PluginHost", win_run)
        self.assertNotIn("pwsh.exe", win_run)
        self.assertIn("New-NetFirewallRule", win_run)
        self.assertIn('-DisplayName "$rulePrefix-Runner-$idx"', win_run)
        self.assertIn("-Program $prog", win_run)
        self.assertNotRegex(win_run, r"(?i)-RemoteAddress\b")
        self.assertIn("-Enabled $p.Enabled", win_run)
        self.assertIn("-DefaultOutboundAction $p.DefaultOutboundAction", win_run)
        self.assertIn("Remove-NetFirewallRule", win_run)
        self.assertIn("--work-dir", win_run)


if __name__ == "__main__":
    unittest.main()
