"""Tests for the pure computation in report.py. No network."""
import contextlib
import faulthandler
import io
import sys
import unittest

import report


def setUpModule():
    # Ends the run with exit 1 if this module's tests take over 10 s (they take about 1 s).
    # It bounds time, not memory. Works under unittest and pytest with no plugin; pytest's
    # capture hides the stack it prints unless run with -s, and pytest's own
    # faulthandler_timeout option cancels it.
    faulthandler.dump_traceback_later(10, exit=True, file=sys.__stderr__)


def tearDownModule():
    faulthandler.cancel_dump_traceback_later()


def job(name, created, started, completed, attempt=1, conclusion="success"):
    t = "2026-01-01T10:{}Z".format
    return {"name": name, "created_at": t(created), "started_at": t(started),
            "completed_at": t(completed), "run_attempt": attempt, "conclusion": conclusion}


def run(id, sha, created, attempt=1, started=None, conclusion="success", branch="b", event="pull_request"):
    return {"id": id, "head_sha": sha, "head_branch": branch, "event": event, "created_at": created,
            "run_started_at": started or created, "run_attempt": attempt, "status": "completed",
            "conclusion": conclusion, "name": "CI", "path": ".github/workflows/ci.yml"}


JOBS = [
    job("Lint", "00:00", "00:10", "00:40"),
    job("Build", "00:00", "00:20", "02:00"),
    job("Docker", "02:00", "02:05", "03:05"),
    job("Update K8s Tag", "03:05", "03:05", "03:05", conclusion="skipped"),
]
PR = {"number": 7, "title": "t", "user": {"login": "renovate[bot]"}, "head": {"ref": "b", "sha": "s2"},
      "created_at": "2026-01-01T09:00:00Z", "merged_at": "2026-01-01T11:03:05Z"}


class Percentiles(unittest.TestCase):
    def test_median_averages_the_middle_pair(self):
        self.assertEqual(report.median([4, 1, 3, 2]), 2.5)

    def test_p90_is_nearest_rank(self):
        self.assertEqual(report.p90(list(range(1, 11))), 9)
        self.assertEqual(report.p90([5, 1, 3]), 5)

    def test_empty_is_none(self):
        self.assertIsNone(report.median([]))
        self.assertIsNone(report.p90([]))


class Classification(unittest.TestCase):
    def test_openwiki_is_not_counted_as_repo_assist(self):
        cases = {("renovate[bot]", "renovate/x"): "renovate",
                 ("github-actions[bot]", "repo-assist/x"): "repo-assist",
                 ("some-app[bot]", "repo-assist/x"): "repo-assist",
                 ("github-actions[bot]", "openwiki/update"): "other bot",
                 ("someone", "repo-assist/x"): "human account",
                 ("someone", "claude/x"): "human account"}
        for (login, ref), want in cases.items():
            with self.subTest(login=login, ref=ref):
                self.assertEqual(report.author_class(login, ref), want)


class RunTiming(unittest.TestCase):
    def test_wall_critical_path_and_job_waits(self):
        got = report.run_timing(run(1, "s1", "2026-01-01T10:00:00Z"), JOBS)
        self.assertEqual(got["wall_s"], 185)
        self.assertEqual(got["last_job"], "Docker")
        self.assertEqual(got["critical_path"], "Build → Docker")
        docker = next(j for j in got["jobs"] if j["name"] == "Docker")
        self.assertEqual(docker, {"name": "Docker", "duration_s": 60, "runner_queue_s": 5, "start_offset_s": 125})
        self.assertNotIn("Update K8s Tag", [j["name"] for j in got["jobs"]])

    def test_approved_run_is_timed_from_the_attempt_not_from_creation(self):
        jobs = [dict(j, run_attempt=2) for j in JOBS]
        r = run(1, "s1", "2026-01-01T04:00:00Z", attempt=2, started="2026-01-01T10:00:00Z")
        self.assertEqual(report.run_timing(r, jobs)["wall_s"], 185)

    def test_full_rerun_is_timed_although_the_first_attempts_jobs_are_listed(self):
        jobs = [dict(j, started_at="2026-01-01T04:00:00Z", completed_at="2026-01-01T04:30:00Z") for j in JOBS]
        jobs += [dict(j, run_attempt=2) for j in JOBS]
        r = run(1, "s1", "2026-01-01T04:00:00Z", attempt=2, started="2026-01-01T10:00:00Z")
        got = report.run_timing(r, jobs)
        self.assertEqual((got["wall_s"], len(got["jobs"])), (185, 3))

    def test_partial_rerun_is_left_out_of_timing_but_costs_runner_time(self):
        jobs = JOBS[:2] + [dict(JOBS[2], run_attempt=2)]
        r = run(1, "s1", "2026-01-01T10:00:00Z", attempt=2)
        self.assertIsNone(report.run_timing(r, jobs))
        self.assertEqual(report.runner_seconds(jobs), 30 + 100 + 60)


def attempt(n, conclusion, started):
    return {"run_attempt": n, "conclusion": conclusion, "run_started_at": started}


class Window(unittest.TestCase):
    def test_only_prs_merged_inside_the_window(self):
        prs = [{"merged_at": m} for m in (None, "2026-01-01T00:00:00Z", "2026-01-02T00:00:00Z", "2026-01-04T00:00:00Z")]
        got = report.merged_between(prs, "2026-01-02T00:00:00Z", "2026-01-03T00:00:00Z")
        self.assertEqual(got, [prs[2]])


class PrLatency(unittest.TestCase):
    def test_green_and_merge_wait_use_the_final_head(self):
        runs = [run(1, "s1", "2026-01-01T09:00:00Z"), run(2, "s2", "2026-01-01T10:00:00Z")]
        attempts = {r["id"]: [r] for r in runs}
        got = report.pr_latency(PR, runs, {1: JOBS, 2: JOBS}, attempts)
        self.assertEqual((got["push_to_green_s"], got["approval_wait_s"], got["green_to_merge_s"]), (185, 0, 3600))
        self.assertEqual((got["open_to_merge_s"], got["ci_runs"], got["runner_s"]), (7385, 2, 380))

    def test_a_rebase_does_not_reset_the_wait_from_the_first_green(self):
        # Green on s1 at 09:03:05, rebased, green on s2 at 10:03:05, merged 11:03:05.
        early = [dict(j, completed_at=j["completed_at"].replace("T10", "T09")) for j in JOBS]
        runs = [run(1, "s1", "2026-01-01T09:00:00Z"), run(2, "s2", "2026-01-01T10:00:00Z")]
        for name, first, want in [("s1 passed", "success", (7200, "2026-01-01T09:03:05Z")),
                                  ("s1 failed", "failure", (3600, "2026-01-01T10:03:05Z"))]:
            with self.subTest(name):
                rs = [dict(runs[0], conclusion=first), runs[1]]
                got = report.pr_latency(PR, rs, {1: early, 2: JOBS}, {r["id"]: [r] for r in rs})
                self.assertEqual((got["first_green_to_merge_s"], got["first_green_at"]), want)
                self.assertEqual(got["green_to_merge_s"], 3600)

    def test_an_earlier_green_counts_even_if_the_final_head_never_went_green(self):
        early = [dict(j, completed_at=j["completed_at"].replace("T10", "T09")) for j in JOBS]
        first, final = run(1, "s1", "2026-01-01T09:00:00Z"), run(2, "s2", "2026-01-01T10:00:00Z")
        late = [dict(j, completed_at="2026-01-01T12:00:00Z") for j in JOBS]
        cases = [("no CI run on final head", [first], JOBS), ("final head not green", [first, dict(final, conclusion="failure")], JOBS),
                 ("merged before green", [first, final], late)]
        for state, runs, jobs in cases:
            with self.subTest(state):
                got = report.pr_latency(PR, runs, {1: early, 2: jobs}, {r["id"]: [r] for r in runs})
                self.assertEqual((got["state"], got["green_to_merge_s"], got["first_green_at"], got["first_green_to_merge_s"]),
                                 (state, None, "2026-01-01T09:03:05Z", 7200))
        got = report.pr_latency(PR, [final], {2: late}, {2: [final]})
        self.assertIsNone(got["first_green_at"])

    def test_approval_wait_ends_at_the_approved_attempt_not_the_latest(self):
        # action_required 09:00 -> approved 09:20, failed -> rerun 10:00, green 10:03:05
        r = run(2, "s2", "2026-01-01T09:00:00Z", attempt=3, started="2026-01-01T10:00:00Z")
        jobs = [dict(JOBS[0], run_attempt=2, conclusion="failure", started_at="2026-01-01T09:20:00Z",
                     completed_at="2026-01-01T09:21:00Z")] + [dict(j, run_attempt=3) for j in JOBS]
        attempts = {2: [attempt(1, "action_required", "2026-01-01T09:00:00Z"),
                        attempt(2, "failure", "2026-01-01T09:20:00Z"),
                        attempt(3, "success", "2026-01-01T10:00:00Z")]}
        got = report.pr_latency(PR, [r], {2: jobs}, attempts)
        self.assertEqual((got["approval_wait_s"], got["push_to_green_s"]), (1200, 3785))

    def test_rerun_after_failure_is_not_approval_wait(self):
        r = run(2, "s2", "2026-01-01T09:00:00Z", attempt=2, started="2026-01-01T10:00:00Z")
        attempts = {2: [attempt(1, "failure", "2026-01-01T09:00:00Z"), attempt(2, "success", "2026-01-01T10:00:00Z")]}
        jobs = {2: [dict(j, run_attempt=2) for j in JOBS]}
        self.assertEqual(report.pr_latency(PR, [r], jobs, attempts)["approval_wait_s"], 0)

    def test_approval_waits_on_every_head_count_once_where_they_overlap(self):
        # s1 waits 09:00-09:30, s2 waits 09:20-10:00: 60 minutes elapsed, not 70.
        runs = [run(1, "s1", "2026-01-01T09:00:00Z", attempt=2, started="2026-01-01T09:30:00Z"),
                run(2, "s2", "2026-01-01T09:20:00Z", attempt=2, started="2026-01-01T10:00:00Z")]
        attempts = {r["id"]: [attempt(1, "action_required", r["created_at"]),
                              attempt(2, "success", r["run_started_at"])] for r in runs}
        jobs = [dict(j, run_attempt=2) for j in JOBS]
        self.assertEqual(report.pr_latency(PR, runs, {1: jobs, 2: jobs}, attempts)["approval_wait_s"], 3600)

    def test_head_with_two_runs_is_green_from_its_first_push_if_either_passed(self):
        first = run(2, "s2", "2026-01-01T09:50:00Z", conclusion="failure")
        second = run(3, "s2", "2026-01-01T10:00:00Z")
        for name, runs, want in [
            ("failed then passed", [first, second], 785),
            ("passed then failed", [second, run(4, "s2", "2026-01-01T10:30:00Z", conclusion="failure")], 185),
        ]:
            with self.subTest(name):
                got = report.pr_latency(PR, runs, {r["id"]: JOBS for r in runs}, {r["id"]: [r] for r in runs})
                self.assertEqual((got["state"], got["push_to_green_s"], got["green_to_merge_s"]),
                                 ("green then merged", want, 3600))

    def test_second_passing_run_does_not_move_green(self):
        runs = [run(2, "s2", "2026-01-01T10:00:00Z"), run(3, "s2", "2026-01-01T10:30:00Z")]
        later = [dict(j, completed_at="2026-01-01T10:33:05Z") for j in JOBS]
        got = report.pr_latency(PR, runs, {2: JOBS, 3: later}, {r["id"]: [r] for r in runs})
        self.assertEqual((got["push_to_green_s"], got["green_to_merge_s"]), (185, 3600))

    def test_approval_wait_stops_at_the_merge(self):
        r = run(2, "s2", "2026-01-01T11:00:00Z", attempt=2, started="2026-01-01T12:00:00Z")
        attempts = {2: [attempt(1, "action_required", "2026-01-01T11:00:00Z"), attempt(2, "success", "2026-01-01T12:00:00Z")]}
        jobs = {2: [dict(j, run_attempt=2) for j in JOBS]}
        self.assertEqual(report.pr_latency(PR, [r], jobs, attempts)["approval_wait_s"], 185)

    def test_no_ci_red_and_merged_before_green_have_no_green_time(self):
        early = dict(PR, merged_at="2026-01-01T10:01:00Z")
        r = run(2, "s2", "2026-01-01T10:00:00Z")
        cases = {"no CI run on final head": (PR, []),
                 "final head not green": (PR, [dict(r, conclusion="failure")]),
                 "merged before green": (early, [r])}
        for state, (pr, runs) in cases.items():
            with self.subTest(state=state):
                got = report.pr_latency(pr, runs, {2: JOBS}, {x["id"]: [x] for x in runs})
                self.assertEqual(got["state"], state)
                self.assertIsNone(got["green_to_merge_s"])


class FakeGitHub(report.GitHub):
    """A GitHub client served from memory. Fakes that serve get() subclass this, so a
    pager that never ends fails the test at CALL_LIMIT instead of growing until it is killed."""
    CALL_LIMIT = report.MAX_PAGES + 100  # above the real cap, so a test past it means the pager loops

    def __init__(self):
        super().__init__("o/r", "unused")

    def get(self, path, **params):
        self.calls += 1
        if self.calls > self.CALL_LIMIT:
            raise AssertionError(f"fake GitHub called more than {self.CALL_LIMIT} times; is a pager looping?")
        return self.serve(path, **params)


class CappedGitHub(FakeGitHub):
    """Claims more runs in every slice than GitHub will return."""

    def serve(self, path, **params):
        first = (params.get("page", 1) - 1) * 100
        return {"total_count": 1500, "workflow_runs": [{"id": i} for i in range(first, min(first + 100, 1000))]}


class ResultCap(unittest.TestCase):
    def test_capped_slice_warns_instead_of_dropping_runs_silently(self):
        gh = CappedGitHub()
        start = report.ts("2026-01-01T10:00:00Z")
        with contextlib.redirect_stderr(io.StringIO()) as err:
            found = gh.runs("actions/runs", start, start + report.timedelta(seconds=1))
        self.assertEqual((len(found), len(gh.warnings)), (1000, 1))
        self.assertIn("1500", gh.warnings[0])
        self.assertIn(gh.warnings[0], err.getvalue())

    def test_warning_reaches_the_report(self):
        data = {"since": "a", "until": "b", "days": 1, "prs": [], "ci_runs": [], "run_counts": [], "api_calls": 0}
        self.assertIn("runs missing here", report.render({**data, "warnings": ["runs missing here"]}, "o/r"))


class SamePageGitHub(FakeGitHub):
    """Ignores the page parameter and serves the same full page every time."""

    def serve(self, path, **params):
        return [{"id": i} for i in range(100)]


class EndlessGitHub(FakeGitHub):
    """Serves a new full page for every page number, forever."""

    def serve(self, path, **params):
        first = (params["page"] - 1) * 100
        return [{"id": i} for i in range(first, first + 100)]


class Pager(unittest.TestCase):
    def test_a_repeated_page_ends_the_listing_with_a_warning(self):
        gh = SamePageGitHub()
        with contextlib.redirect_stderr(io.StringIO()):
            got = list(gh.pages("pulls"))
        self.assertEqual((len(got), gh.calls, len(gh.warnings)), (100, 2, 1))
        self.assertIn("repeated page 1", gh.warnings[0])

    def test_a_listing_that_never_ends_stops_at_the_page_cap_with_a_warning(self):
        gh = EndlessGitHub()
        with contextlib.redirect_stderr(io.StringIO()):
            got = list(gh.pages("pulls"))
        self.assertEqual((len(got), gh.calls, len(gh.warnings)), (report.MAX_PAGES * 100, report.MAX_PAGES, 1))
        self.assertIn(f"{report.MAX_PAGES} pages", gh.warnings[0])

    def test_a_short_page_ends_the_listing_without_a_warning(self):
        gh = CappedGitHub()
        got = list(gh.pages("actions/runs", "workflow_runs"))
        self.assertEqual((len(got), gh.calls, gh.warnings), (1000, 11, []))


class RunMatching(unittest.TestCase):
    def test_reused_branch_name_does_not_pull_in_another_prs_runs(self):
        runs = [run(1, "old", "2026-01-01T08:00:00Z"), run(2, "s2", "2026-01-01T10:00:00Z"),
                run(3, "s2", "2026-01-01T10:00:00Z", event="push"),
                run(4, "s2", "2026-01-01T10:00:00Z", branch="other"),
                run(5, "new", "2026-01-01T12:00:00Z")]
        self.assertEqual([r["id"] for r in report.runs_for_pr(PR, runs)], [2])


    def test_same_branch_name_in_a_fork_is_another_pr(self):
        pr = dict(PR, head={**PR["head"], "repo": {"full_name": "a/r"}})
        runs = [dict(run(i, "s2", "2026-01-01T10:00:00Z"), head_repository={"full_name": f}) for i, f in ((1, "a/r"), (2, "b/r"))]
        self.assertEqual([r["id"] for r in report.runs_for_pr(pr, runs)], [1])


class Churn(unittest.TestCase):
    RUNS = [run(1, "a", "2026-01-01T09:00:00Z"), run(2, "b", "2026-01-01T10:00:00Z"),
            run(3, "c", "2026-01-01T11:00:00Z"), run(4, "d", "2026-01-01T12:00:00Z")]
    PUSHES = {"b": "renovate[bot]", "c": "renovate[bot]", "d": "someone"}

    def test_counts_only_renovate_pushes_after_main_moved(self):
        main = [("2026-01-01T09:59:00Z", "Merge pull request"), ("2026-01-01T11:59:00Z", "Merge pull request")]
        # b: renovate after main moved. c: renovate, main still. d: main moved, but not renovate.
        self.assertEqual(report.churn(self.RUNS, self.PUSHES, main), {"extra_runs": 3, "rebase_runs": 1, "pin_only_runs": 0})

    def test_rebase_caused_only_by_the_image_pin_commit(self):
        main = [("2026-01-01T09:59:00Z", "deploy: pin image to sha-1 [skip ci]"),
                ("2026-01-01T10:58:00Z", "Merge pull request"),
                ("2026-01-01T10:59:00Z", "deploy: pin image to sha-2 [skip ci]")]
        self.assertEqual(report.churn(self.RUNS, self.PUSHES, main), {"extra_runs": 3, "rebase_runs": 2, "pin_only_runs": 1})

    def test_no_runs(self):
        self.assertEqual(report.churn([], {}, []), {"extra_runs": 0, "rebase_runs": 0, "pin_only_runs": 0})


class FirstParent(unittest.TestCase):
    def test_merged_branch_commits_are_not_main_moves(self):
        def c(sha, parents, msg):
            return {"sha": sha, "parents": [{"sha": p} for p in parents],
                    "commit": {"message": msg, "committer": {"date": "d-" + sha}}}
        commits = [c("m", ["base", "feat"], "Merge\n\nbody"), c("feat", ["base"], "feat"), c("base", ["x"], "base")]
        self.assertEqual(report.first_parent_moves(commits), [("d-base", "base"), ("d-m", "Merge")])

def body(*updates, head="| Package | Type | Update | Change |"):
    return "\n".join(["This PR contains the following updates:", "", head, "|---|---|---|---|",
                      *(f"| [p](https://x) | action | {u} | `1` → `2` |" for u in updates), "", "---", ""])


class RenovateUpdateType(unittest.TestCase):
    def test_the_body_table_wins_and_a_group_counts_as_its_largest_update(self):
        cases = [(("patch",), "patch"), (("patch", "digest"), "patch"), (("patch", "minor", "patch"), "minor"),
                 (("minor", "major"), "major"),
                 (("patch", "replacement"), "replacement"), (("lockFileMaintenance",), "lockfile")]
        for updates, want in cases:
            with self.subTest(updates=updates):
                self.assertEqual(report.update_type("fix(deps): update x (major)" if want == "patch" else "t", body(*updates)),
                                 (want, "body"))

    def test_a_table_in_the_release_notes_is_not_read(self):
        self.assertEqual(report.update_type("t", body("patch") + body("major")), ("patch", "body"))

    def test_title_is_the_fallback_when_the_body_has_no_known_update(self):
        cases = {"chore(deps): update github actions (major)": ("major", "title"),
                 "chore(deps): update rust:1-bookworm docker digest to 348bbd8": ("digest", "title"),
                 "chore(deps): lock file maintenance": ("lockfile", "title"),
                 "chore(deps): update rust crate serde to v1.0.230": ("unknown", "none")}
        for title, want in cases.items():
            for text in (None, "", body("surprise"), body("major", head="| Package | Type | Age | Change |")):
                with self.subTest(title=title, text=text):
                    self.assertEqual(report.update_type(title, text), want)


class RenovateCategory(unittest.TestCase):
    def test_label_first_then_title(self):
        cases = [(["renovate", "dependencies", "rust"], "update docker digest", "rust"),
                 (["renovate", "github-actions", "security"], "t", "github-actions"),
                 (["renovate"], "chore(deps): update rust:1-bookworm docker digest to 348bbd8", "docker"),
                 ([], "fix(deps): update rust crate sha2 to 0.11", "rust"),
                 ([], "chore(deps): update github actions", "github-actions"),
                 (["renovate"], "chore(deps): update something", "other")]
        for labels, title, want in cases:
            with self.subTest(labels=labels, title=title):
                self.assertEqual(report.update_category(title, labels), want)


class MergeKind(unittest.TestCase):
    def test_only_renovate_itself_is_automerge(self):
        cases = {"renovate[bot]": "automerge", "someone": "manual", "github-actions[bot]": "manual", "unknown": "unknown"}
        for login, want in cases.items():
            with self.subTest(login=login):
                self.assertEqual(report.merge_kind(login), want)


def lock_pr(n, opened, closed, lock=True):
    t = "2026-01-01T{}:00Z".format
    return {"number": n, "created_at": t(opened), "closed_at": closed and t(closed), "touches_lock": lock}


class CargoLockOverlap(unittest.TestCase):
    ME = lock_pr(1, "08:00", "12:00")
    GREEN, MERGED = "2026-01-01T10:00:00Z", "2026-01-01T12:00:00Z"

    def wait(self, *others, me=ME):
        return report.lock_queue(me, self.GREEN, self.MERGED, [self.ME, *others])

    def test_who_was_open_at_green_and_for_how_long_after(self):
        cases = [("still open after the merge", lock_pr(2, "09:00", "13:00"), [2], 7200),
                 ("never closed", lock_pr(2, "09:00", None), [2], 7200),
                 ("landed during the wait", lock_pr(2, "09:00", "10:30"), [2], 1800),
                 ("landed before green", lock_pr(2, "09:00", "09:59"), [], 0),
                 ("closed exactly at green", lock_pr(2, "09:00", "10:00"), [], 0),
                 ("opened exactly at green", lock_pr(2, "10:00", "10:30"), [2], 1800),
                 ("opened after green", lock_pr(2, "11:00", "11:30"), [], 1800),
                 ("opened after the merge", lock_pr(2, "12:30", "13:00"), [], 0),
                 ("does not touch Cargo.lock", lock_pr(2, "09:00", "13:00", lock=False), [], 0)]
        for name, other, ahead, seconds in cases:
            with self.subTest(name):
                self.assertEqual(self.wait(other), {"lock_open_at_first_green": ahead, "lock_overlap_s": seconds})

    def test_overlapping_prs_count_once_in_the_time(self):
        got = self.wait(lock_pr(2, "09:00", "11:00"), lock_pr(3, "09:00", "11:30"))
        self.assertEqual(got, {"lock_open_at_first_green": [2, 3], "lock_overlap_s": 5400})

    def test_not_applicable_without_cargo_lock_or_green(self):
        none = {"lock_open_at_first_green": None, "lock_overlap_s": None}
        other = lock_pr(2, "09:00", "13:00")
        self.assertEqual(self.wait(other, me=dict(self.ME, touches_lock=False)), none)
        self.assertEqual(report.lock_queue(self.ME, None, self.MERGED, [other]), none)


def api_pr(n, created, closed, updated="2026-01-01T23:00:00Z", login="renovate[bot]"):
    t = "2026-01-01T{}:00Z".format
    return {"number": n, "created_at": t(created), "closed_at": closed and t(closed), "merged_at": closed and t(closed),
            "updated_at": updated, "user": login and {"login": login}, "title": "t", "body": body("minor"),
            "labels": [{"name": "rust"}]}


class PullsGitHub(report.GitHub):
    """Serves /pulls (honouring state) and /pulls/N/files from memory."""

    def __init__(self, prs, lock):
        super().__init__("o/r", "unused")
        self.prs, self.lock = prs, lock

    def pages(self, path, key=None, **params):
        if path == "pulls":
            return iter([p for p in self.prs if params["state"] in ("all", "closed" if p["closed_at"] else "open")])
        n = int(path.split("/")[1])
        return iter([{"filename": "Cargo.toml"}] + [{"filename": "Cargo.lock"}] * (n in self.lock))


class LockCandidates(unittest.TestCase):
    def fetch(self, prs, merged):
        with report.ThreadPoolExecutor(2) as pool:
            return report.lock_candidates(PullsGitHub(prs, {1, 2, 3}), merged, pool)

    def test_open_prs_and_other_authors_are_included_once_and_old_ones_are_not(self):
        me = api_pr(1, "08:00", "12:00")
        listed = [me, api_pr(2, "09:00", None), api_pr(3, "09:00", "10:00", login=None), api_pr(3, "09:00", "10:00", login=None),
                  api_pr(4, "09:00", "10:00", updated="2026-01-01T08:30:00Z"), api_pr(5, "05:00", "06:00", updated="2026-01-01T06:00:00Z")]
        got = self.fetch(listed, [me])
        self.assertEqual([(p["number"], p["closed_at"], p["touches_lock"]) for p in got],
                         [(1, "2026-01-01T12:00:00Z", True), (2, None, True), (3, "2026-01-01T10:00:00Z", True),
                          (4, "2026-01-01T10:00:00Z", False)])

    def test_an_open_pr_idle_since_before_the_wait_is_included(self):
        me, idle = api_pr(1, "08:00", "12:00"), api_pr(2, "05:00", None, updated="2026-01-01T05:00:00Z")
        self.assertEqual(sorted(p["number"] for p in self.fetch([me, idle], [me])), [1, 2])

    def test_a_merged_pr_missed_by_the_second_listing_is_kept(self):
        me = api_pr(1, "08:00", "12:00")
        self.assertEqual([p["number"] for p in self.fetch([], [me])], [1])

    def test_nothing_is_fetched_without_a_merged_renovate_pr(self):
        self.assertEqual(self.fetch([api_pr(2, "09:00", None)], []), [])


class RenovateFields(unittest.TestCase):
    def test_the_overlap_runs_from_first_green_to_the_merge(self):
        me, other = lock_pr(1, "08:00", "12:00"), lock_pr(2, "08:30", "11:00")
        latency = {"first_green_at": "2026-01-01T09:00:00Z", "green_at": "2026-01-01T11:30:00Z"}
        self.assertEqual(report.renovate_fields(api_pr(1, "08:00", "12:00"), "renovate[bot]", latency, [me, other]),
                         {"merge_kind": "automerge", "update_type": "minor", "update_source": "body", "category": "rust",
                          "lock_open_at_first_green": [2], "lock_overlap_s": 7200})


def renovate_row(n, kind, update, wait, category="rust", ahead=None, overlap=None):
    return {"number": n, "class": "renovate", "merge_kind": kind, "update_type": update, "update_source": "body",
            "category": category, "green_to_merge_s": wait and wait / 2, "first_green_to_merge_s": wait, "merged_by": "x",
            "lock_open_at_first_green": ahead, "lock_overlap_s": overlap}


class RenovateSplit(unittest.TestCase):
    ROWS = [renovate_row(1, "manual", "minor", 7200, ahead=[2], overlap=3600),
            renovate_row(2, "automerge", "patch", 3600, ahead=[], overlap=0),
            renovate_row(3, "automerge", "patch", 10800, category="github-actions"),
            renovate_row(4, "manual", "digest", None, category="docker"),
            {"number": 5, "class": "human account"}]

    def test_buckets_count_every_pr_and_time_only_those_with_a_green(self):
        got = report.renovate_split(self.ROWS)
        self.assertEqual([(b["merge_kind"], b["update_type"], b["prs"], b["waits"]) for b in got],
                         [("automerge", "patch", 2, [3600, 10800]), ("manual", "minor", 1, [7200]),
                          ("manual", "digest", 1, [])])
        self.assertEqual([(b["lock_prs"], b["queued"], b["overlap_s"]) for b in got],
                         [(1, 0, 0), (1, 1, 3600), (0, 0, 0)])
        self.assertEqual(got[0]["categories"], "github-actions 1, rust 1")

    def test_the_table_prints_median_and_p90_per_bucket(self):
        text = "\n".join(report.render_renovate(self.ROWS))
        self.assertIn("| automerge | patch | 2 | github-actions 1, rust 1 | 2 | 2.0 h | 3.0 h | 60.0 min | 0 of 1 | 0 s |", text)
        self.assertIn("| manual | digest | 1 | docker 1 | 0 | – | – | – | – | – |", text)
        self.assertIn("| #1 | manual | minor (body) | rust | 2.0 h | 60.0 min | #2 | 60.0 min |", text)

    def test_no_renovate_prs_prints_no_table(self):
        self.assertNotIn("|", "\n".join(report.render_renovate([{"number": 5, "class": "human account"}])))


if __name__ == "__main__":
    unittest.main()
