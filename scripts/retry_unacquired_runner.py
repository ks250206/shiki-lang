"""Auto-retry a Shiki workflow run ONLY when failures are pure unacquired-runner cancellations.

Used by `.github/workflows/retry-unacquired-runner.yml` (e.g. `macos-15` 15m queue
cancellation where no runner was acquired and 0 steps executed). Genuine test
failures, timeouts, flakes, Draft PRs, missing PR associations, and superseded
commits/runs are never retried.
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


def _has_newer_run(related_runs, run_id, run_number):
    for run in related_runs:
        other_id = int(run.get("id") or 0)
        other_number = int(run.get("run_number") or 0)
        if other_id > run_id or (run_number > 0 and other_number > run_number):
            return True, f"superseded by newer workflow run {other_id} (run_number={other_number})"
    return False, ""


def check_run_eligible(
    event,
    head_branch,
    head_sha,
    run_id,
    run_number,
    *,
    main_ref_sha=None,
    prs=None,
    related_runs=None,
):
    """Fail-closed eligibility check for whether a workflow run is current and retryable.

    Returns (eligible: bool, reason: str).
    """
    if related_runs is None:
        return False, "could not verify whether a newer workflow run exists"

    superseded, superseded_reason = _has_newer_run(related_runs, run_id, run_number)
    if superseded:
        return False, superseded_reason

    if event == "push" and head_branch == "main":
        if not main_ref_sha or main_ref_sha != head_sha:
            return False, f"main head moved ({main_ref_sha!r} != {head_sha!r})"
        return True, ""

    if event == "pull_request":
        if not prs:
            return False, "pull_request run has no positively verified PR association"
        matching = [
            pr
            for pr in prs
            if pr.get("state") == "open"
            and pr.get("draft") is False
            and pr.get("head", {}).get("sha") == head_sha
        ]
        if not matching:
            return False, "no open non-Draft PR matching run head SHA"
        return True, ""

    return True, ""


def decide_retry(run_attempt, jobs, is_current_head=True, ineligible_reason=""):
    """Return (should_retry: bool, reason: str)."""
    if run_attempt >= MAX_ATTEMPTS:
        return False, f"run_attempt={run_attempt} reached retry limit (< {MAX_ATTEMPTS})"
    if not is_current_head:
        return False, ineligible_reason or "run head SHA is superseded, Draft, or PR is closed"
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


def _fetch_eligibility(repo, workflow_id, event, head_branch, head_sha, run_id, run_number, pr_numbers):
    wf_ref = workflow_id or "ci.yml"
    query = f"head_sha={head_sha}&per_page=100"
    if event:
        query = f"event={event}&{query}"
    runs_resp = _gh_api_json(f"repos/{repo}/actions/workflows/{wf_ref}/runs?{query}")
    related_runs = runs_resp.get("workflow_runs", [])

    main_ref_sha = None
    if event == "push" and head_branch == "main":
        ref = _gh_api_json(f"repos/{repo}/git/ref/heads/main")
        main_ref_sha = ref.get("object", {}).get("sha")

    prs = []
    if event == "pull_request":
        for num in pr_numbers:
            prs.append(_gh_api_json(f"repos/{repo}/pulls/{num}"))

    return check_run_eligible(
        event,
        head_branch,
        head_sha,
        run_id,
        run_number,
        main_ref_sha=main_ref_sha,
        prs=prs,
        related_runs=related_runs,
    )


def main():
    repo = os.environ["GITHUB_REPOSITORY"]
    workflow_id = os.environ.get("WORKFLOW_ID", "")
    run_id = int(os.environ["WORKFLOW_RUN_ID"])
    run_number = int(os.environ.get("WORKFLOW_RUN_NUMBER", "0"))
    run_attempt = int(os.environ["WORKFLOW_RUN_ATTEMPT"])
    event = os.environ.get("WORKFLOW_RUN_EVENT", "")
    head_branch = os.environ.get("WORKFLOW_RUN_HEAD_BRANCH", "")
    head_sha = os.environ.get("WORKFLOW_RUN_HEAD_SHA", "")
    raw_prs = os.environ.get("WORKFLOW_RUN_PRS", "[]")
    pr_numbers = [p["number"] for p in json.loads(raw_prs) if isinstance(p, dict) and "number" in p]

    eligible, ineligible_reason = _fetch_eligibility(
        repo, workflow_id, event, head_branch, head_sha, run_id, run_number, pr_numbers
    )
    pages = _gh_api_json(
        f"repos/{repo}/actions/runs/{run_id}/attempts/{run_attempt}/jobs?per_page=100",
        paginate=True,
    )
    jobs = [job for page in pages for job in page.get("jobs", [])]

    should_retry, reason = decide_retry(
        run_attempt,
        jobs,
        is_current_head=eligible,
        ineligible_reason=ineligible_reason,
    )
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
