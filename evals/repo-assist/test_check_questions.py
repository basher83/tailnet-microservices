"""Local tests for check_questions.py. Run: python3 -m unittest discover -s evals/repo-assist"""
import contextlib
import io
import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import check_questions  # noqa: E402


class Questions(unittest.TestCase):
    def test_a_quoted_apostrophe_survives_the_lock_file(self):
        with tempfile.TemporaryDirectory() as tmp:
            lock = Path(tmp) / "x.lock.yml"
            line = """          GH_AW_EVALS_QUESTIONS: '[{"id":"a","question":"Is it the PR''s body?"}]'\n"""
            lock.write_text(line * 2)
            self.assertEqual(check_questions.lock_questions(lock), {"a": "Is it the PR's body?"})

    def test_the_lock_file_asks_only_questions_with_known_answers(self):
        self.assertEqual(set(check_questions.lock_questions(check_questions.LOCK)), set(check_questions.APPLIES))


class Labels(unittest.TestCase):
    def errors(self, types, expect):
        return check_questions.label_errors("case", json.dumps({"items": [{"type": t} for t in types]}), expect)

    def test_labels_that_fit_the_output(self):
        self.assertEqual(self.errors(["create_pull_request", "noop"], {"pr_reports_checks": "NO"}), [])
        self.assertEqual(self.errors(["noop"], {"noop_names_checks": "YES"}), [])
        self.assertEqual(self.errors(["add_comment", "noop"], {}), [])
        self.assertEqual(self.errors([], {}), [])

    def test_labels_that_contradict_the_output(self):
        self.assertEqual(len(self.errors(["add_comment", "noop"], {"noop_names_checks": "YES"})), 1)
        self.assertEqual(len(self.errors(["create_pull_request"], {})), 1)
        self.assertEqual(len(self.errors(["noop"], {"noop_names_checks": "MAYBE"})), 1)
        self.assertEqual(len(self.errors(["add_comment"], {"old_question": "YES"})), 1)

    def test_written_cases(self):
        known = json.loads((check_questions.HERE / "question_cases.json").read_text())
        for case in known["written"]:
            self.assertEqual(check_questions.label_errors(case["name"], json.dumps(case), case["expect"]), [])


class Request(unittest.TestCase):
    def test_it_is_the_request_that_gh_aw_sends(self):
        # Captured from executeMain() in gh-aw v1.5.5's run_evals.cjs with fetch stubbed.
        sent = json.loads((check_questions.HERE / "gh_aw_request.json").read_text())
        output = json.loads(sent["input"][1]["content"])["agent_output"]
        self.assertEqual(check_questions.request_body({"asks": "Is it a noop?"}, output), sent)


class Main(unittest.TestCase):
    """The whole script, with every run saved as a noop and a judge that answers `answers`."""
    CASES = {"runs": {"1": {"noop_names_checks": "YES"}, "2": {"pr_reports_checks": "YES"}}, "written": [
        {"name": "bare", "items": [{"type": "noop", "message": "bare"}], "expect": {"noop_names_checks": "NO"}},
        {"name": "silent", "items": [{"type": "create_pull_request", "body": "silent"}], "expect": {"pr_reports_checks": "NO"}}]}
    OUTPUTS = {"1": '{"items":[{"type":"noop"}]}', "2": '{"items":[{"type":"create_pull_request"}]}'}

    def run_main(self, cases, judge):
        with tempfile.TemporaryDirectory() as tmp:
            (Path(tmp) / "question_cases.json").write_text(json.dumps(cases))
            with mock.patch.object(check_questions, "HERE", Path(tmp)), \
                 mock.patch.object(check_questions, "saved_output", lambda run, _: self.OUTPUTS[run]), \
                 mock.patch.object(check_questions, "ask", judge), mock.patch.object(sys, "argv", ["check_questions.py"]), \
                 contextlib.redirect_stdout(io.StringIO()), self.assertRaises(SystemExit) as stop:
                check_questions.main()
        return stop.exception.code

    @staticmethod
    def good_judge(questions, output):
        answer = "NO" if "bare" in output or "silent" in output else "YES"
        applies = "noop_names_checks" if "noop" in output else "pr_reports_checks"
        return {q: answer if q == applies else "UNKNOWN" for q in questions}

    def test_right_answers_pass(self):
        self.assertFalse(self.run_main(self.CASES, self.good_judge))

    def test_a_judge_that_always_answers_the_same_fails(self):
        for answer in ("YES", "NO", "UNKNOWN"):
            self.assertIs(self.run_main(self.CASES, lambda questions, _: dict.fromkeys(questions, answer)), True)

    def test_a_question_missing_from_the_lock_file_is_refused(self):
        with mock.patch.object(check_questions, "lock_questions", lambda _: {"noop_names_checks": "?"}):
            self.assertIn("pr_reports_checks: the lock file doesn't ask it", self.run_main(self.CASES, self.good_judge))

    def test_a_question_that_no_case_expects_no_from_is_refused(self):
        self.assertIn("no case expects NO", self.run_main({**self.CASES, "written": []}, self.good_judge))


if __name__ == "__main__":
    unittest.main()
