"""Local tests for check_questions.py. Run: python3 -m unittest discover -s evals/repo-assist"""
import json
import sys
import tempfile
import unittest
from pathlib import Path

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
        self.assertEqual(len(self.errors(["noop"], {"noop_names_checks": "UNLABELED"})), 1)

    def test_written_cases(self):
        known = json.loads((check_questions.HERE / "question_cases.json").read_text())
        for case in known["written"]:
            self.assertEqual(check_questions.label_errors(case["name"], json.dumps(case), case["expect"]), [])


if __name__ == "__main__":
    unittest.main()
