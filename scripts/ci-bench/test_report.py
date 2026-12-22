"""Fixed-case tests for report.py. Run: python3 -m unittest discover -s scripts/ci-bench"""
import faulthandler
import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import report  # noqa: E402


def setUpModule():
    # Ends the run with exit 1 if this module's tests take over 10 s (they take about 1 s).
    # It bounds time, not memory. Works under unittest and pytest with no plugin; pytest's
    # capture hides the stack it prints unless run with -s, and pytest's own
    # faulthandler_timeout option cancels it.
    faulthandler.dump_traceback_later(10, exit=True, file=sys.__stderr__)


def tearDownModule():
    faulthandler.cancel_dump_traceback_later()


def row(phase, variant, rep, compile_s=40.0, test_s=60.0, target_mb=1000, cache_mb=900, exit_code=0, cache_hit=None):
    m, s = divmod(compile_s, 60)
    return dict(
        phase=phase, variant=variant, rep=rep, env=f"{variant}-env",
        cache_hit=(phase == "warm") if cache_hit is None else cache_hit,
        exit_code=exit_code, test_s=test_s, cargo_compile=f"{int(m)}m {s:02.0f}s" if m else f"{s:.2f}s",
        compile_s=compile_s, cache_content_mb=cache_mb, target_mb=target_mb, run_id="1", attempt="1", runner="r",
    )


def by_label(summary):
    return {s["label"]: s for s in summary}


class ParseCompile(unittest.TestCase):
    def test_formats(self):
        self.assertEqual(report.parse_compile("41.21s"), 41.21)
        self.assertEqual(report.parse_compile("1m 06s"), 66.0)
        self.assertIsNone(report.parse_compile(""))
        self.assertIsNone(report.parse_compile(None))


class Values(unittest.TestCase):
    def test_failed_and_cache_mismatched_jobs_do_not_feed_verdicts(self):
        rows = [
            row("cold", "baseline", 1, compile_s=40),
            row("cold", "baseline", 2, compile_s=1, exit_code=101),
            row("cold", "baseline", 3, compile_s=2, cache_hit=True),
            row("warm", "baseline", 1, compile_s=10),
            row("warm", "baseline", 2, compile_s=300, cache_hit=False),
        ]
        self.assertEqual(report.values(rows, "cold", "baseline", "compile_s"), [40])
        self.assertEqual(report.values(rows, "warm", "baseline", "compile_s"), [10])


class Verdicts(unittest.TestCase):
    BASE = [100.0, 104.0, 97.0, 101.0, 99.0, 103.0, 96.0, 102.0, 98.0, 100.0]

    def summary_for(self, base, cand):
        rows = [row("cold", "baseline", i, compile_s=v) for i, v in enumerate(base, 1)]
        rows += [row("cold", "candidate", i, compile_s=v) for i, v in enumerate(cand, 1)]
        return by_label(report.summarize(rows))["Cold test compile"]

    def test_clear_drop_is_proven_lower(self):
        s = self.summary_for(self.BASE, [v * 0.7 for v in self.BASE])
        self.assertEqual(s["verdict"], "lower (proven)")
        self.assertAlmostEqual(s["change"], -30.0)

    def test_identical_samples_are_proven_unchanged(self):
        s = self.summary_for(self.BASE, list(self.BASE))
        self.assertEqual(s["verdict"], "no change beyond ±5% (proven)")

    def test_small_shift_is_inconclusive(self):
        # The 95% interval (about -0.5% to +5.6%) straddles 0 and exceeds +5%. A
        # 50% interval, or one that does not resample the baseline, would wrongly
        # prove "higher".
        cand = [v + 2.5 for v in self.BASE]
        s = self.summary_for(self.BASE, cand)
        self.assertEqual(s["verdict"], "inconclusive")
        self.assertLess(s["ci"][0], 0)
        self.assertGreater(s["ci"][1], report.EQUIVALENCE_PCT)

    def test_too_few_reps_is_inconclusive(self):
        s = self.summary_for(self.BASE[:4], [v * 0.5 for v in self.BASE[:4]])
        self.assertEqual(s["verdict"], "inconclusive (n<5)")

    def test_zero_baseline_is_not_proof_of_no_change(self):
        s = self.summary_for([0.0] * 6, [0.0] * 6)
        self.assertEqual(s["verdict"], "not measurable (baseline has zero values)")
        self.assertIsNone(s["change"])
        self.assertIsNone(s["ci"])

    def test_partly_zero_baseline_is_not_measurable(self):
        s = self.summary_for([0.0] + self.BASE, [v * 0.7 for v in self.BASE] + [70.0])
        self.assertEqual(s["verdict"], "not measurable (baseline has zero values)")


class Pct(unittest.TestCase):
    def test_no_negative_zero(self):
        self.assertEqual(report.pct(-0.04), "+0.0%")
        self.assertEqual(report.pct(-0.06), "-0.1%")
        self.assertEqual(report.pct(12.34), "+12.3%")


class Main(unittest.TestCase):
    def run_main(self, rows, reps):
        with tempfile.TemporaryDirectory() as tmp:
            results, out = Path(tmp, "results"), Path(tmp, "out")
            results.mkdir()
            for i, r in enumerate(rows):
                Path(results, f"{i:03}.json").write_text(json.dumps({k: v for k, v in r.items() if k != "compile_s"}))
            argv = sys.argv
            sys.argv = ["report.py", str(results), str(out), "https://example.invalid/run", json.dumps(reps)]
            try:
                status = report.main()
            finally:
                sys.argv = argv
            return status, Path(out, "summary.md").read_text()

    def rows(self, n):
        return [row(p, v, r, compile_s=40.0 + r) for p in ("cold", "warm") for v in ("baseline", "candidate") for r in range(1, n + 1)]

    def test_clean_run_passes_without_warning(self):
        status, md = self.run_main(self.rows(5), [1, 2, 3, 4, 5])
        self.assertEqual(status, 0)
        self.assertNotIn("Sanity checks failed", md)

    def test_failed_sanity_check_warns_before_the_table(self):
        rows = self.rows(5)
        rows[0]["exit_code"] = 101
        status, md = self.run_main(rows, [1, 2, 3, 4, 5])
        self.assertEqual(status, 1)
        self.assertLess(md.index("Sanity checks failed"), md.index("| Metric |"))
        self.assertIn("❌ every `mise run test` passed", md)

    def test_zero_baseline_metric_prints_na_and_fails_sanity(self):
        rows = self.rows(5)
        for r in rows:
            if r["phase"] == "cold" and r["variant"] == "baseline":
                r["target_mb"] = 0
        status, md = self.run_main(rows, [1, 2, 3, 4, 5])
        self.assertEqual(status, 1)
        line = next(l for l in md.splitlines() if l.startswith("| Cold target/ size"))
        self.assertIn("| n/a | n/a | not measurable (baseline has zero values) |", line)


if __name__ == "__main__":
    unittest.main()
