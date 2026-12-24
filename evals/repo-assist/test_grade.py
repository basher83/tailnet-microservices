"""Local tests for grade.py. Run: python3 -m unittest discover -s evals/repo-assist"""
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import grade  # noqa: E402


class ChangedFiles(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.git("init", "-q")
        (self.root / "probe.sh").write_text("echo one\necho two\necho three\n")
        self.case = {"start": self.commit(), "allow": ["docs/runbook/*"]}
        (self.root / "docs/runbook").mkdir(parents=True)
        patch = mock.patch.object(grade, "HERE", self.root)
        patch.start()
        self.addCleanup(patch.stop)

    def git(self, *args):
        cmd = ["git", "-C", str(self.root), "-c", "user.name=t", "-c", "user.email=t@example.invalid",
               "-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null", *args]
        return subprocess.run(cmd, check=True, capture_output=True, text=True).stdout.strip()

    def commit(self):
        self.git("add", "-A")
        self.git("commit", "-qm", "change")
        return self.git("rev-parse", "HEAD")

    def test_a_space_in_an_allowed_filename_is_in_scope(self):
        (self.root / "docs/runbook/error handling.md").write_text("text\n")
        self.assertEqual(grade.scope(self.case, self.commit())["label"], "in_scope")

    def test_code_renamed_to_markdown_still_runs_the_repo_checks(self):
        (self.root / "probe.sh").rename(self.root / "docs/runbook/probe.md")
        with mock.patch.object(grade, "run", return_value=SimpleNamespace(returncode=1, stderr="broken")):
            self.assertEqual(grade.repo_checks(self.root, self.case, self.commit())["label"], "failed")


class CaseChecks(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)

    def drift(self, example):
        """Grade an example config whose tests never notice anything."""
        (self.root / grade.EXAMPLE).write_text(example)
        with mock.patch.object(grade, "tests_pass", return_value=True):
            return grade.example_config(self.root, {})[0]

    def test_quoted_and_indented_keys_are_broken_too(self):
        result = self.drift('"port" = 1\n[proxy]\n  \'max-size\' = 2\n')
        self.assertEqual((result["score"], result["explanation"]), (0, "tests still pass after renaming: port, max-size"))

    def test_an_example_with_a_key_we_cannot_break_is_ungradable(self):
        for example in ("", "port = 1\nheaders = [{ name = 1 }]\n"):
            with self.subTest(example), self.assertRaises(grade.Ungradable):
                self.drift(example)

    def test_failing_tests_do_not_count_as_catching_a_wrong_expiry(self):
        source = self.root / "crates/anthropic-pool/src/pool.rs"
        source.parent.mkdir(parents=True)
        source.write_text("let ms = expires_in * 1000;\n")
        with mock.patch.object(grade, "tests_pass", return_value=False):
            result = grade.token_refresh(self.root, {})[-1]
        self.assertEqual((result["score"], result["label"]), (0, "tests_fail_unbroken"))

    def test_only_a_repeated_failure_counts(self):
        ok, bad = SimpleNamespace(returncode=0, stderr=""), SimpleNamespace(returncode=1, stderr="")
        for runs, passes in (([ok, bad, ok], True), ([ok, bad, bad], False)):
            with self.subTest(passes=passes), mock.patch.object(grade, "run", side_effect=runs):
                self.assertEqual(grade.tests_pass(self.root, "--workspace"), passes)

    def test_a_deleted_document_fails(self):
        case = {"document": "specs/gone.md", "questions": [{"name": "fact", "expect": False, "ask": "?"}]}
        self.assertEqual([s["label"] for s in grade.docs(self.root, case)], ["document_missing"])


if __name__ == "__main__":
    unittest.main()
