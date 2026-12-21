#!/usr/bin/env python3
"""Report where PR merge time and CI time go, from the GitHub API.

Usage: report.py --repo OWNER/NAME [--days 14] [--out report.md] [--json raw.json]

Read-only. Uses GITHUB_TOKEN, or `gh auth token` when it is unset. The Markdown
also goes to stdout. "Method and limits" at the end of the report defines every
number. ci-bench measures how fast one job can run; this measures what ran and
what waited on what.
"""
import argparse
import json
import math
import os
import re
import statistics
import subprocess
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timedelta, timezone
from itertools import islice

API = "https://api.github.com"
CI_WORKFLOW = "ci.yml"
RENOVATE = "renovate[bot]"
PIN_PREFIX = "deploy: pin image"  # commit message written by scripts/push-image-pin.sh
SEARCH_CAP = 1000  # GitHub returns at most this many runs for one filtered query
MAX_PAGES = 100  # 10,000 items: far above any listing this report needs, far below exhausting memory
CLASSES = ["renovate", "repo-assist", "other bot", "human account"]
LOCKFILE = "Cargo.lock"
# Renovate's update types, largest first: a grouped PR counts as its largest update.
UPDATE_TYPES = ["major", "replacement", "minor", "patch", "rollback", "pin", "digest", "lockfile", "unknown"]
UPDATE_ALIASES = {"pinDigest": "pin", "lockFileMaintenance": "lockfile"}


# --- pure computation -------------------------------------------------------

def ts(s):
    return datetime.fromisoformat(s.replace("Z", "+00:00"))


def secs(start, end):
    return (ts(end) - ts(start)).total_seconds()


def median(xs):
    return statistics.median(xs) if xs else None


def p90(xs):
    """Nearest rank, so it is always a value that was observed."""
    return sorted(xs)[math.ceil(0.9 * len(xs)) - 1] if xs else None


def author_class(login, ref):
    if login == RENOVATE:
        return "renovate"
    if login == "github-actions[bot]" and ref.startswith("repo-assist/"):
        return "repo-assist"
    return "other bot" if login.endswith("[bot]") else "human account"


def ran(jobs):
    return [j for j in jobs if j["conclusion"] != "skipped" and j["started_at"] and j["completed_at"]]


def runner_seconds(jobs):
    # A job cancelled while queued can report a start after its completion.
    return sum(max(0, secs(j["started_at"], j["completed_at"])) for j in ran(jobs))


def run_timing(run, jobs):
    """Timing of a run's latest attempt, or None unless every job ran in that attempt.

    `jobs` may also hold earlier attempts' jobs, which a full rerun leaves behind.
    """
    done = [j for j in ran(jobs) if j["run_attempt"] == run["run_attempt"]]
    if not done or {j["name"] for j in done} != {j["name"] for j in ran(jobs)}:
        return None
    last = max(done, key=lambda j: j["completed_at"])
    # GitHub creates a job once its `needs` are met, so the job that released it
    # is the latest one to finish by then (2 s of slack for timestamp rounding).
    path, cur = [last["name"]], last
    while True:
        before = [j for j in done if j["completed_at"] < cur["completed_at"]
                  and secs(cur["created_at"], j["completed_at"]) <= 2]
        if not before:
            break
        cur = max(before, key=lambda j: j["completed_at"])
        path.insert(0, cur["name"])
    return {
        "wall_s": secs(run["run_started_at"], last["completed_at"]),
        "last_job": last["name"],
        "critical_path": " → ".join(path),
        "jobs": [{"name": j["name"],
                  "duration_s": secs(j["started_at"], j["completed_at"]),
                  "runner_queue_s": max(0, secs(j["created_at"], j["started_at"])),
                  "start_offset_s": secs(run["run_started_at"], j["started_at"])} for j in done],
    }


def merged_between(prs, since, until):
    return [p for p in prs if p["merged_at"] and since <= p["merged_at"] <= until]


def runs_for_pr(pr, runs):
    """pull_request runs on the PR's branch during its lifetime, oldest first.

    A run's own pull_requests list is empty once the PR is merged, and Renovate
    reuses branch names, so branch plus lifetime is the usable key. The head
    repository keeps forks apart; it is null once a fork is deleted.
    """
    repo = (pr["head"].get("repo") or {}).get("full_name")
    runs = [r for r in runs if not repo or (r.get("head_repository") or {}).get("full_name") == repo]
    return sorted((r for r in runs if r["event"] == "pull_request" and r["head_branch"] == pr["head"]["ref"]
                   and pr["created_at"] <= r["created_at"] <= pr["merged_at"]), key=lambda r: r["created_at"])


def covered(spans):
    """Seconds covered by the (start, end) spans; where they overlap counts once."""
    total, reached = 0, ""
    for start, end in sorted(spans):
        start = max(start, reached)
        if end > start:
            total, reached = total + secs(start, end), end
    return total


def approval_wait(runs, attempts, until):
    """Seconds, up to `until`, in which any of these runs waited for approval.

    A wait runs from an action_required attempt to the attempt after it, which
    is the approved one. Waits that overlap across runs count once.
    """
    spans = []
    for r in runs:
        tries = attempts[r["id"]]
        spans += [(a["run_started_at"], min(b["run_started_at"], until)) for a, b in zip(tries, tries[1:])
                  if a["conclusion"] == "action_required"]
    return covered(spans)


def pr_latency(pr, runs, jobs, attempts):
    """`runs` from runs_for_pr; `jobs` and `attempts` (all of them, in order) by run id."""
    out = {"open_to_merge_s": secs(pr["created_at"], pr["merged_at"]), "ci_runs": len(runs),
           "runner_s": sum(runner_seconds(jobs[r["id"]]) for r in runs),
           "approval_wait_s": approval_wait(runs, attempts, pr["merged_at"]) if runs else None,
           "push_to_green_s": None, "green_to_merge_s": None,
           "first_green_at": None, "first_green_to_merge_s": None}

    def greens(runs):
        # One passing attempt of any run makes the head green; later failures don't undo it.
        found = []
        for r in runs:
            for a in attempts[r["id"]]:
                done = [j["completed_at"] for j in ran(jobs[r["id"]]) if j["run_attempt"] == a["run_attempt"]]
                if a["conclusion"] == "success" and done:
                    found.append(max(done))
        return found

    # Any head counts here, so this can be set when the final head never went green.
    first = min((g for g in greens(runs) if g <= pr["merged_at"]), default=None)
    if first:
        out.update(first_green_at=first, first_green_to_merge_s=secs(first, pr["merged_at"]))
    final = [r for r in runs if r["head_sha"] == pr["head"]["sha"]]
    if not final:
        return {**out, "state": "no CI run on final head"}
    if not greens(final):
        return {**out, "state": "final head not green"}
    green = min(greens(final))
    if green > pr["merged_at"]:
        return {**out, "state": "merged before green"}
    return {**out, "state": "green then merged",
            "push_to_green_s": secs(final[0]["created_at"], green),
            "green_to_merge_s": secs(green, pr["merged_at"])}


def update_type(title, body):
    """(type, where it was read) for a Renovate PR.

    Renovate's labels carry no update type and most titles don't either, so the
    "Update" column of the table that opens the PR body comes first.
    """
    column = None
    found = set()
    for line in (body or "").splitlines():
        cells = [c.strip() for c in line.strip().strip("|").split("|")]
        if column is None:
            if line.startswith("|") and "Update" in cells:
                column = cells.index("Update")
        elif not line.startswith("|"):
            break  # later tables belong to release notes
        elif len(cells) > column:
            found.add(UPDATE_ALIASES.get(cells[column], cells[column]))
    known = [t for t in UPDATE_TYPES[:-1] if t in found]
    if known:
        return known[0], "body"
    for pattern, name in ((r"\(major\)", "major"), (r"\block file maintenance\b", "lockfile"),
                          (r"\bdigest\b", "digest"), (r"\bpin\b", "pin")):
        if re.search(pattern, title, re.I):
            return name, "title"
    return "unknown", "none"


def update_category(title, labels):
    for name in ("rust", "github-actions", "docker"):
        if name in labels:
            return name
    # Docker first: the "rust" image is a Docker update.
    for pattern, name in ((r"\bdocker\b", "docker"), (r"\brust\b", "rust"), (r"\bactions?\b", "github-actions")):
        if re.search(pattern, title, re.I):
            return name
    return "other"


def merge_kind(login):
    if login == "unknown":
        return "unknown"
    return "automerge" if login == RENOVATE else "manual"


def lock_queue(me, green, merged, prs):
    """Other PRs touching Cargo.lock that were open while `me` waited to merge.

    None when `me` has no green time or doesn't touch Cargo.lock, so can't be in that queue.
    """
    if not green or not me["touches_lock"]:
        return {"lock_open_at_first_green": None, "lock_overlap_s": None}
    others = [(p["number"], p["created_at"], p["closed_at"] or merged) for p in prs
              if p["touches_lock"] and p["number"] != me["number"]]
    return {"lock_open_at_first_green": sorted(n for n, opened, closed in others if opened <= green < closed),
            "lock_overlap_s": covered([(max(opened, green), min(closed, merged)) for _, opened, closed in others])}


def renovate_fields(pr, merger, latency, prs):
    """The split's columns for one merged Renovate PR; `prs` from lock_candidates.

    The queue is measured from the first green: each PR that lands ahead makes
    Renovate rebase this one, which would restart a wait counted from the last.
    """
    update, source = update_type(pr["title"], pr["body"])
    me = next(p for p in prs if p["number"] == pr["number"])
    return {"merge_kind": merge_kind(merger), "update_type": update, "update_source": source,
            "category": update_category(pr["title"], [x["name"] for x in pr["labels"]]),
            **lock_queue(me, latency["first_green_at"], pr["merged_at"], prs)}


def renovate_split(rows):
    """Renovate PRs grouped by who merged them and by update type."""
    out = []
    for kind in ("automerge", "manual", "unknown"):
        for update in UPDATE_TYPES:
            g = [r for r in rows if r["class"] == "renovate" and (r["merge_kind"], r["update_type"]) == (kind, update)]
            if not g:
                continue
            lock = [r for r in g if r["lock_open_at_first_green"] is not None]
            out.append({"merge_kind": kind, "update_type": update, "prs": len(g),
                        "categories": ", ".join(f"{k} {v}" for k, v in sorted(Counter(r["category"] for r in g).items())),
                        "waits": present(g, "first_green_to_merge_s"),
                        "final_waits": present(g, "green_to_merge_s"), "lock_prs": len(lock),
                        "queued": sum(bool(r["lock_open_at_first_green"]) for r in lock),
                        "overlap_s": sum(r["lock_overlap_s"] for r in lock)})
    return out


def churn(runs, force_pushes, main_moves):
    """CI runs beyond the first, and those that follow a Renovate rebase after main moved.

    force_pushes: head SHA -> actor login. main_moves: [(time, commit subject)].
    """
    out = {"extra_runs": max(0, len(runs) - 1), "rebase_runs": 0, "pin_only_runs": 0}
    for prev, cur in zip(runs, runs[1:]):
        moves = [m for t, m in main_moves if prev["created_at"] < t <= cur["created_at"]]
        if cur["head_sha"] == prev["head_sha"] or force_pushes.get(cur["head_sha"]) != RENOVATE or not moves:
            continue
        out["rebase_runs"] += 1
        out["pin_only_runs"] += all(m.startswith(PIN_PREFIX) for m in moves)
    return out


def first_parent_moves(commits):
    """(time, subject) for each commit main itself pointed at, oldest first; `commits` newest first."""
    by_sha = {c["sha"]: c for c in commits}
    moves, cur = [], commits[0] if commits else None
    while cur:
        moves.append((cur["commit"]["committer"]["date"], cur["commit"]["message"].split("\n")[0]))
        cur = by_sha.get(cur["parents"][0]["sha"]) if cur["parents"] else None
    return moves[::-1]


# --- GitHub API -------------------------------------------------------------

class GitHub:
    def __init__(self, repo, token):
        self.base, self.token, self.calls, self.warnings = f"{API}/repos/{repo}", token, 0, []

    def get(self, path, **params):
        url = f"{self.base}/{path}" + (f"?{urllib.parse.urlencode(params)}" if params else "")
        req = urllib.request.Request(url, headers={
            "Authorization": f"Bearer {self.token}", "Accept": "application/vnd.github+json",
            "X-GitHub-Api-Version": "2022-11-28", "User-Agent": "ci-stats"})
        for attempt in range(4):
            self.calls += 1
            try:
                with urllib.request.urlopen(req, timeout=30) as resp:
                    return json.load(resp)
            except urllib.error.HTTPError as e:
                if e.code < 500 or attempt == 3:
                    raise SystemExit(f"GitHub API {e.code} for {path}: {e.read(300).decode(errors='replace')}")
            except (urllib.error.URLError, TimeoutError) as e:
                if attempt == 3:
                    raise SystemExit(f"GitHub API unreachable for {path}: {e}")
            time.sleep(2 ** attempt)

    def pages(self, path, key=None, **params):
        """Every item of a paged listing. Stops, with a warning, on a repeated page or at MAX_PAGES."""
        previous = None
        for page in range(1, MAX_PAGES + 1):
            body = self.get(path, per_page=100, page=page, **params)
            items = body[key] if key else body
            if items and items == previous:
                self.warn(f"GitHub repeated page {page - 1} of {path} as page {page}; the listing stops there.")
                return
            yield from items
            if len(items) < 100:
                return
            previous = items
        self.warn(f"{path} filled all {MAX_PAGES} pages; the listing stops there and may be incomplete.")

    def warn(self, message):
        self.warnings.append(message)
        print(f"warning: {message}", file=sys.stderr)

    def runs(self, path, start, end):
        """Every run created in [start, end], splitting the range when it exceeds the result cap."""
        span = f"{start:%Y-%m-%dT%H:%M:%SZ}..{end:%Y-%m-%dT%H:%M:%SZ}"
        total = self.get(path, created=span, per_page=1)["total_count"]
        if total > SEARCH_CAP and end - start > timedelta(seconds=1):
            mid = start + (end - start) / 2
            found = self.runs(path, start, mid) + self.runs(path, mid, end)
        else:
            if total > SEARCH_CAP:
                self.warn(f"GitHub returns only {SEARCH_CAP} of the {total} runs created in {span} ({path}); "
                          "counts and timings for that span are incomplete.")
            found = list(islice(self.pages(path, "workflow_runs", created=span), SEARCH_CAP))
        return list({r["id"]: r for r in found}.values())


def token():
    tok = os.environ.get("GITHUB_TOKEN")
    if not tok:
        tok = subprocess.run(["gh", "auth", "token"], check=True, capture_output=True, text=True).stdout.strip()
    return tok


def lock_candidates(gh, merged, pool):
    """Every PR into main that could have been open while one of the `merged` Renovate PRs was."""
    if not merged:
        return []
    start = min(p["created_at"] for p in merged)
    # Keyed by number: a PR updated during the listing can appear twice, or be missed.
    found = {p["number"]: p for p in merged}
    for pr in gh.pages("pulls", state="all", base="main", sort="updated", direction="desc"):
        if pr["updated_at"] < start:
            break
        found[pr["number"]] = pr
    # An open PR can have sat untouched since before `start`.
    found.update((pr["number"], pr) for pr in gh.pages("pulls", state="open", base="main"))
    files = pool.map(lambda n: list(gh.pages(f"pulls/{n}/files")), found)
    return [{"number": n, "created_at": pr["created_at"], "closed_at": pr["closed_at"],
             "touches_lock": any(f["filename"] == LOCKFILE for f in fs)} for (n, pr), fs in zip(found.items(), files)]


def collect(gh, days, now):
    since = now - timedelta(days=days)
    since_s, until_s = (f"{t:%Y-%m-%dT%H:%M:%SZ}" for t in (since, now))
    recent = []
    for pr in gh.pages("pulls", state="closed", base="main", sort="updated", direction="desc"):
        if pr["updated_at"] < since_s:
            break
        recent.append(pr)
    prs = sorted(merged_between(recent, since_s, until_s), key=lambda p: p["merged_at"], reverse=True)

    all_runs = gh.runs("actions/runs", since, now)
    # A PR merged in the window may have opened, and run CI, before it.
    start = min([since] + [ts(p["created_at"]) for p in prs])
    ci = {r["id"]: r for r in gh.runs(f"actions/workflows/{CI_WORKFLOW}/runs", start, now) if r["status"] == "completed"}
    pr_runs = {p["number"]: runs_for_pr(p, ci.values()) for p in prs}
    needed = {r["id"] for r in ci.values() if r["created_at"] >= since_s}
    needed |= {r["id"] for rs in pr_runs.values() for r in rs}

    with ThreadPoolExecutor(8) as pool:
        def fetch(ids, fn):
            ids = list(ids)
            return dict(zip(ids, pool.map(fn, ids)))
        jobs = fetch(needed, lambda i: list(gh.pages(f"actions/runs/{i}/jobs", "jobs", filter="all")))
        attempts = fetch(needed, lambda i: [gh.get(f"actions/runs/{i}/attempts/{n}")
                                            for n in range(1, ci[i]["run_attempt"])] + [ci[i]])
        timelines = fetch(pr_runs, lambda n: list(gh.pages(f"issues/{n}/timeline")))
        candidates = lock_candidates(gh, [p for p in prs if p["user"]["login"] == RENOVATE], pool)
    commits = list(gh.pages("commits", sha="main", since=f"{start:%Y-%m-%dT%H:%M:%SZ}"))
    moves = first_parent_moves(commits)

    rows = []
    for pr in prs:
        n, runs = pr["number"], pr_runs[pr["number"]]
        events = timelines[n]
        pushes = {e["commit_id"]: e["actor"]["login"] for e in events
                  if e["event"] == "head_ref_force_pushed" and e.get("actor")}
        merger = next((e["actor"]["login"] for e in events if e["event"] == "merged" and e.get("actor")), "unknown")
        latency = pr_latency(pr, runs, jobs, attempts)
        split = renovate_fields(pr, merger, latency, candidates) if pr["user"]["login"] == RENOVATE else {}
        rows.append({
            "number": n, "branch": pr["head"]["ref"], "class": author_class(pr["user"]["login"], pr["head"]["ref"]),
            "created_at": pr["created_at"], "merged_at": pr["merged_at"], "merged_by": merger,
            "automerged": merger.endswith("[bot]"),
            "head_shas": len({r["head_sha"] for r in runs} | set(pushes) | {pr["head"]["sha"]}),
            "ci_run_ids": [r["id"] for r in runs],
            **latency, **split, **churn(runs, pushes, moves)})

    ci_rows = [{"id": r["id"], "event": r["event"], "branch": r["head_branch"], "created_at": r["created_at"],
                "conclusion": r["conclusion"],
                "attempts": [[a["conclusion"], a["run_started_at"]] for a in attempts[r["id"]]],
                "runner_s": runner_seconds(jobs[r["id"]]), "timing": run_timing(r, jobs[r["id"]])}
               for r in ci.values() if r["created_at"] >= since_s]
    counts = Counter((r["name"] or r["path"], r["event"], r["conclusion"] or r["status"]) for r in all_runs)
    return {"since": since_s, "until": until_s, "days": days, "prs": rows, "ci_runs": ci_rows,
            "run_counts": [[*k, v] for k, v in sorted(counts.items())], "api_calls": gh.calls,
            "warnings": gh.warnings}


# --- rendering --------------------------------------------------------------

def dur(s):
    if s is None:
        return "–"
    if s < 90:
        return f"{s:.0f} s"
    if s < 5400:
        return f"{s / 60:.1f} min"
    return f"{s / 3600:.1f} h"


def table(head, rows):
    def line(cells):
        return "| " + " | ".join(str(c).replace("|", "\\|") for c in cells) + " |"
    return [line(head), "|" + "---|" * len(head), *map(line, rows), ""]


def present(rows, key):
    return [r[key] for r in rows if r[key] is not None]


def render_renovate(rows):
    out = ["## Renovate green → merge, by who merged and update type", ""]
    split = renovate_split(rows)
    if not split:
        return out + ["No Renovate PRs merged in this window.", ""]
    out += ["The wait runs from the first green CI run on any head, so a rebase doesn't restart it. "
            "Check the PR counts before comparing buckets: below 10, p90 is the maximum.", ""]
    out += table(["Merged by", "Update type", "PRs", "Categories", "With green CI", "First green → merge median", "p90",
                  "Final green → merge median", f"Another {LOCKFILE} PR open at first green", "Wait overlapping one, total"],
                 [[b["merge_kind"], b["update_type"], b["prs"], b["categories"], len(b["waits"]),
                   dur(median(b["waits"])), dur(p90(b["waits"])), dur(median(b["final_waits"])),
                   f"{b['queued']} of {b['lock_prs']}" if b["lock_prs"] else "–",
                   dur(b["overlap_s"] if b["lock_prs"] else None)] for b in split])
    out += table(["PR", "Merged by", "Update type (read from)", "Category", "First green → merge", "Final green → merge",
                  f"{LOCKFILE} PRs open at first green", "Wait overlapping one"],
                 [[f"#{r['number']}", r["merge_kind"], f"{r['update_type']} ({r['update_source']})", r["category"],
                   dur(r["first_green_to_merge_s"]), dur(r["green_to_merge_s"]),
                   "–" if r["lock_open_at_first_green"] is None
                   else ", ".join(f"#{n}" for n in r["lock_open_at_first_green"]) or "none",
                   dur(r["lock_overlap_s"])] for r in rows if r["class"] == "renovate"])
    return out


METHOD = """\
- **Window**: PRs by merge time, runs by creation time. CI means `ci.yml`. The median averages the middle pair; p90 is nearest-rank, so with fewer than 10 samples it is the maximum.
- **Author class**: from the PR author and branch prefix. "Human account" includes PRs that agents open with a person's login. **Automerged** means the merge event's actor is a bot.
- **Runs per PR**: `pull_request` CI runs on the PR's branch between open and merge, because GitHub drops the run-to-PR link after merge.
- **Head SHAs**: SHAs seen in CI runs or force-push events, plus the final head. A plain push that started no CI run is missed, so this is a lower bound.
- **Push to green**: from the creation of the final head's first CI run, which stands in for the push, to the end of its first passing attempt in any run. It includes any approval wait on that head. A later failure on the same head doesn't undo green.
- **Approval wait**: from an `action_required` attempt to the attempt that followed it, across CI runs on every head of the PR, stopping at the merge. Overlapping waits count once. It is waiting for a person, not for CI, and is not a subset of push to green. A run nobody approved adds nothing, so this can read low.
- **Green to merge**: from the end of that passing attempt to the merge. The API can't say why: not looking, reviewing, waiting for another PR and waiting for Renovate's next pass look the same.
- **Renovate split, merged by**: "automerge" means the merge event's actor is `renovate[bot]`. "Manual" is any other account, which includes an agent using a person's login. It says who merged, not whether Renovate's rules would have allowed automerge.
- **Renovate split, update type**: from the "Update" column of the table in the PR body, because the labels carry no update type. The title is the fallback, and "unknown" means neither had it. A grouped PR counts as its largest update. These are Renovate's names: a `0.x` minor, such as `0.10` to `0.11`, can break callers under Cargo's rules.
- **Renovate split, category**: from the PR's labels, else from its title.
- **Renovate split, first green and final green**: first green is the earliest passing CI run on any head of the PR before the merge, even if the merged head never went green. Final green is the one on the merged head, as in the author table. When another PR lands and Renovate rebases this one, final green restarts and first green doesn't. First green to merge therefore includes the CI reruns after each rebase, and any later red run.
- **Cargo.lock overlap (approximate)**: other PRs into main, by any author, that touch `Cargo.lock` too. One column lists those open at this PR's first green. "Wait overlapping one" is the part of first green to merge during which at least one was open, including any opened later. It shows that they were open together, not that one blocked the other, so it can overstate queueing: two PRs waiting together each count the other. Files are read from each PR's final state, and a PR that was closed and reopened counts as open throughout.
- **PRs with no green time**: path-filtered PRs run no CI; others merged red or before CI finished. They count in open to merge, and in approval wait if CI ran.
- **Runner time**: started to completed, summed over all jobs and attempts, not rounded up as billing does.
- **Job timing**: successful runs whose jobs all ran in the latest attempt. Runner queue is job creation to start. Start offset is attempt start to job start, so it includes `needs`. Neither includes approval wait.
- **Critical path**: the last job, preceded by the job whose completion released it, inferred from timestamps.
- **Rebase churn (approximate)**: a CI run on a new head that Renovate force-pushed, where main moved since the PR's previous run. A dependency update that landed in the same interval counts too. The image-pin column is an upper bound: every main move in that interval was a `deploy: pin image` commit, but that is correlation. Renovate's own trigger isn't checked, and commit dates can be earlier than the push.
- **Run counts**: the latest attempt's conclusion only, so an approved run no longer shows as `action_required`.
- A small window describes that window. It does not predict what a workflow change would save; measure that with ci-bench or a second report."""


def render(d, repo):
    prs, ci = d["prs"], d["ci_runs"]
    out = [f"# CI stats: {repo}", "", f"{d['since']} to {d['until']} ({d['days']} days). "
           f"{len(prs)} merged PRs, {len(ci)} completed CI runs, {d['api_calls']} API calls.", ""]

    out += ["## PR merge latency by author", "", "Medians, with p90 in brackets.", ""]
    rows = []
    for cls in [*CLASSES, "all"]:
        g = [p for p in prs if cls in (p["class"], "all")]
        if g:
            cell = lambda k: f"{dur(median(present(g, k)))} ({dur(p90(present(g, k)))})"
            rows.append([cls, len(g), sum(p["automerged"] for p in g), len(present(g, "push_to_green_s")),
                         cell("open_to_merge_s"), cell("push_to_green_s"), cell("approval_wait_s"),
                         cell("green_to_merge_s"), f"{sum(p['runner_s'] for p in g) / 60:.0f} min"])
    out += table(["Author", "PRs", "Automerged", "With green CI", "Open → merge", "Push → green",
                  "Approval wait", "Green → merge", "Runner time, total"], rows)
    out += ["PRs by final CI state: " + (", ".join(f"{k} {v}" for k, v in Counter(p["state"] for p in prs).most_common())
                                         or "none") + ".", ""]

    out += render_renovate(prs)

    out += ["## CI jobs", ""]
    for event in ("pull_request", "push"):
        timed = [r["timing"] for r in ci if r["event"] == event and r["conclusion"] == "success" and r["timing"]]
        if not timed:
            continue
        walls = [t["wall_s"] for t in timed]
        out += [f"### `{event}` runs", "",
                f"{len(timed)} successful runs. Wall time: median {dur(median(walls))}, p90 {dur(p90(walls))}.", ""]
        by_job = {}
        for t in timed:
            for j in t["jobs"]:
                by_job.setdefault(j["name"], []).append(j)
        rows = []
        for name, js in sorted(by_job.items(), key=lambda kv: -median([j["duration_s"] for j in kv[1]])):
            cells = [f(([j[k] for j in js])) for k in ("duration_s", "runner_queue_s", "start_offset_s") for f in (median, p90)]
            rows.append([name, len(js), *map(dur, cells), sum(t["last_job"] == name for t in timed)])
        out += table(["Job", "Runs", "Duration median", "p90", "Runner queue median", "p90",
                      "Start offset median", "p90", "Finished last"], rows)
        out += table(["Critical path", "Runs"], Counter(t["critical_path"] for t in timed).most_common())
    rows = [[e, len(g), f"{sum(r['runner_s'] for r in g) / 60:.0f} min"]
            for e in sorted({r["event"] for r in ci}) for g in [[r for r in ci if r["event"] == e]]]
    out += table(["CI event", "Runs", "Runner time"], rows)

    out += ["## Rebase churn (approximate)", ""]
    rows = []
    for cls in [*CLASSES, "all"]:
        g = [p for p in prs if cls in (p["class"], "all")]
        if g:
            rows.append([cls, *(sum(p[k] for p in g) for k in ("ci_runs", "extra_runs", "rebase_runs", "pin_only_runs"))])
    out += table(["Author", "CI runs", "Beyond the first", "After a Renovate rebase", "At most this many caused by an image pin"], rows)

    out += ["## Merged PRs", ""]
    out += table(["PR", "Author", "Merged by", "Heads", "CI runs", "Rebase runs", "Open → merge", "Push → green",
                  "Approval wait", "Green → merge", "Runner time", "Final CI state"],
                 [[f"#{p['number']}", p["class"], p["merged_by"], p["head_shas"], p["ci_runs"], p["rebase_runs"],
                   *(dur(p[k]) for k in ("open_to_merge_s", "push_to_green_s", "approval_wait_s", "green_to_merge_s", "runner_s")),
                   p["state"]] for p in prs])

    out += ["## Runs by workflow, event and conclusion", ""]
    out += table(["Workflow", "Event", "Conclusion", "Runs"], d["run_counts"])
    warnings = [f"- **Incomplete data**: {w}" for w in d["warnings"]]
    return "\n".join(out + ["## Method and limits", "", *warnings, METHOD, ""])


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--repo", required=True)
    ap.add_argument("--days", type=int, default=14)
    ap.add_argument("--out")
    ap.add_argument("--json")
    args = ap.parse_args()
    if args.days < 1:
        ap.error("--days must be at least 1")
    data = collect(GitHub(args.repo, token()), args.days, datetime.now(timezone.utc))
    md = render(data, args.repo)
    for path, text in ((args.out, md), (args.json, json.dumps(data, indent=1))):
        if path:
            with open(path, "w", encoding="utf-8") as f:
                f.write(text)
    sys.stdout.write(md)


if __name__ == "__main__":
    main()
