"""Tests for the pure computation in report.py. No network."""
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

    def test_partial_rerun_is_left_out_of_timing_but_costs_runner_time(self):
        jobs = JOBS[:2] + [dict(JOBS[2], run_attempt=2)]
        r = run(1, "s1", "2026-01-01T10:00:00Z", attempt=2)
        self.assertIsNone(report.run_timing(r, jobs))
        self.assertEqual(report.runner_seconds(jobs), 30 + 100 + 60)


class PrLatency(unittest.TestCase):
    def test_green_and_merge_wait_use_the_final_head(self):
        runs = [run(1, "s1", "2026-01-01T09:00:00Z"), run(2, "s2", "2026-01-01T10:00:00Z")]
        got = report.pr_latency(PR, runs, {1: JOBS, 2: JOBS}, {})
        self.assertEqual((got["push_to_green_s"], got["approval_wait_s"], got["green_to_merge_s"]), (185, 0, 3600))
        self.assertEqual((got["open_to_merge_s"], got["ci_runs"], got["runner_s"]), (7385, 2, 380))

    def test_approval_wait_is_split_out(self):
        jobs = [dict(j, run_attempt=2) for j in JOBS]
        r = run(2, "s2", "2026-01-01T09:00:00Z", attempt=2, started="2026-01-01T10:00:00Z")
        got = report.pr_latency(PR, [r], {2: jobs}, {2: "action_required"})
        self.assertEqual((got["push_to_green_s"], got["approval_wait_s"]), (3785, 3600))
        # The same delay after a failed first attempt is a rerun, not an approval.
        self.assertEqual(report.pr_latency(PR, [r], {2: jobs}, {2: "failure"})["approval_wait_s"], 0)

    def test_no_ci_red_and_merged_before_green_have_no_green_time(self):
        early = dict(PR, merged_at="2026-01-01T10:01:00Z")
        r = run(2, "s2", "2026-01-01T10:00:00Z")
        cases = {"no CI run on final head": (PR, []),
                 "final head not green": (PR, [dict(r, conclusion="failure")]),
                 "merged before green": (early, [r])}
        for state, (pr, runs) in cases.items():
            with self.subTest(state=state):
                got = report.pr_latency(pr, runs, {2: JOBS}, {})
                self.assertEqual(got["state"], state)
                self.assertIsNone(got["green_to_merge_s"])


class RunMatching(unittest.TestCase):
    def test_reused_branch_name_does_not_pull_in_another_prs_runs(self):
        runs = [run(1, "old", "2026-01-01T08:00:00Z"), run(2, "s2", "2026-01-01T10:00:00Z"),
                run(3, "s2", "2026-01-01T10:00:00Z", event="push"),
                run(4, "s2", "2026-01-01T10:00:00Z", branch="other"),
                run(5, "new", "2026-01-01T12:00:00Z")]
        self.assertEqual([r["id"] for r in report.runs_for_pr(PR, runs)], [2])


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
