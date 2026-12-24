"""Auto-retry a Shiki workflow run ONLY when failures are pure unacquired-runner cancellations.

Used by `.github/workflows/retry-unacquired-runner.yml` (e.g. `macos-15` 15m queue
cancellation where no runner was acquired and 0 steps executed). Genuine test
failures, timeouts, flakes, Draft PR gate failures, and superseded commits are
never retried.
"""
import json
import os
import subprocess
import sys

MAX_ATTEMPTS = 3
GATE_JOB_NAME = "ci-required"
PASSING_CONCLUSIONS = frozenset({"success", "skipped", "neutral"})


def _executed_step_count(job):
    steps = job.get("steps") or []
    count = 0
    for step in steps:
        if step.get("started_at") is not None or step.get("conclusion") not in (None, "skipped"):
            count += 1
    return count


def is_unacquired_cancelled_job(job):
    """True iff the job was cancelled before acquiring a runner and ran 0 steps."""
    if job.get("conclusion") != "cancelled":
        return False
    if job.get("runner_id") or job.get("runner_name"):
        return False
    return _executed_step_count(job) == 0


def decide_retry(run_attempt, jobs, is_current_head=True):
    """Return (should_retry: bool, reason: str)."""
    if run_attempt >= MAX_ATTEMPTS:
        return False, f"run_attempt={run_attempt} reached retry limit (< {MAX_ATTEMPTS})"
    if not is_current_head:
        return False, "run head SHA is superseded or PR is closed"
    if not jobs:
        return False, "no jobs found for workflow attempt"

    incomplete = [j.get("name") for j in jobs if j.get("status") != "completed"]
    if incomplete:
        return False, f"jobs still incomplete: {incomplete}"

    work_jobs = [j for j in jobs if j.get("name") != GATE_JOB_NAME]
    if not any(j.get("conclusion") == "success" for j in work_jobs):
        return False, "no non-gate job succeeded (likely superseded/manual early cancellation)"

    non_passing = [
        j for j in work_jobs if j.get("conclusion") not in PASSING_CONCLUSIONS
    ]
    if not non_passing:
        return False, "no failed or cancelled non-gate jobs to retry"

    non_unacquired = [
        f"{j.get('name')} ({j.get('conclusion')}, runner={j.get('runner_name')!r}, steps={_executed_step_count(j)})"
        for j in non_passing
        if not is_unacquired_cancelled_job(j)
    ]
    if non_unacquired:
        return False, f"refusing retry for non-unacquired failures: {', '.join(non_unacquired)}"

    names = [j.get("name") for j in non_passing]
    return True, f"retrying {len(names)} unacquired cancelled job(s): {', '.join(names)}"


def _gh_api_json(endpoint, paginate=False):
    cmd = ["gh", "api", endpoint]
    if paginate:
        cmd.append("--paginate")
    result = subprocess.run(cmd, check=True, capture_output=True, text=True)
    if not paginate:
        return json.loads(result.stdout)
    # `gh api --paginate` concatenates one JSON object per page.
    decoder = json.JSONDecoder()
    idx = 0
    pages = []
    text = result.stdout.strip()
    while idx < len(text):
        obj, end = decoder.raw_decode(text, idx)
        pages.append(obj)
        idx = end
        while idx < len(text) and text[idx].isspace():
            idx += 1
    return pages


def _check_current_head(repo, event, head_branch, head_sha, pr_numbers):
    if event == "push" and head_branch == "main":
        ref = _gh_api_json(f"repos/{repo}/git/ref/heads/main")
        return ref.get("object", {}).get("sha") == head_sha
    if event == "pull_request" and pr_numbers:
        for num in pr_numbers:
            pr = _gh_api_json(f"repos/{repo}/pulls/{num}")
            if pr.get("state") == "open" and pr.get("head", {}).get("sha") == head_sha:
                return True
        return False
    return True


def main():
    repo = os.environ["GITHUB_REPOSITORY"]
    run_id = os.environ["WORKFLOW_RUN_ID"]
    run_attempt = int(os.environ["WORKFLOW_RUN_ATTEMPT"])
    event = os.environ.get("WORKFLOW_RUN_EVENT", "")
    head_branch = os.environ.get("WORKFLOW_RUN_HEAD_BRANCH", "")
    head_sha = os.environ.get("WORKFLOW_RUN_HEAD_SHA", "")
    raw_prs = os.environ.get("WORKFLOW_RUN_PRS", "[]")
    pr_numbers = [p["number"] for p in json.loads(raw_prs) if isinstance(p, dict) and "number" in p]

    is_current = _check_current_head(repo, event, head_branch, head_sha, pr_numbers)
    pages = _gh_api_json(
        f"repos/{repo}/actions/runs/{run_id}/attempts/{run_attempt}/jobs?per_page=100",
        paginate=True,
    )
    jobs = [job for page in pages for job in page.get("jobs", [])]

    should_retry, reason = decide_retry(run_attempt, jobs, is_current_head=is_current)
    print(f"retry-unacquired-runner: {reason}")
    if not should_retry:
        return 0

    subprocess.run(
        ["gh", "api", "--method", "POST", f"repos/{repo}/actions/runs/{run_id}/rerun-failed-jobs"],
        check=True,
    )
    print(f"Triggered rerun-failed-jobs for run {run_id} (attempt {run_attempt}).")
    return 0


if __name__ == "__main__":
    sys.exit(main())
