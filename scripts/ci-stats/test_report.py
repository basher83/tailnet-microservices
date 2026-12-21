"""Tests for the pure computation in report.py. No network."""
import contextlib
import io
import unittest

import report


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
                 ("github-actions[bot]", "openwiki/update"): "other bot",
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


class CappedGitHub(report.GitHub):
    """Claims more runs in every slice than GitHub will return."""

    def get(self, path, **params):
        first = (params.get("page", 1) - 1) * 100
        return {"total_count": 1500, "workflow_runs": [{"id": i} for i in range(first, min(first + 100, 1000))]}


class ResultCap(unittest.TestCase):
    def test_capped_slice_warns_instead_of_dropping_runs_silently(self):
        gh = CappedGitHub("o/r", "unused")
        start = report.ts("2026-01-01T10:00:00Z")
        with contextlib.redirect_stderr(io.StringIO()) as err:
            found = gh.runs("actions/runs", start, start + report.timedelta(seconds=1))
        self.assertEqual((len(found), len(gh.warnings)), (1000, 1))
        self.assertIn("1500", gh.warnings[0])
        self.assertIn(gh.warnings[0], err.getvalue())

    def test_warning_reaches_the_report(self):
        data = {"since": "a", "until": "b", "days": 1, "prs": [], "ci_runs": [], "run_counts": [], "api_calls": 0}
        self.assertIn("runs missing here", report.render({**data, "warnings": ["runs missing here"]}, "o/r"))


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


if __name__ == "__main__":
    unittest.main()
