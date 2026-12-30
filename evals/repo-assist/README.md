# Repo Assist eval

Does Repo Assist open PRs that can be merged without fixes, and leave things alone when nothing needs doing? The design is in issue #110.

A fix means something was wrong, missing or out of scope. Wording, style and optional hardening are nits and are not graded.

## Work cases

[`cases.json`](cases.json) holds seven past Repo Assist PRs. Five needed a fix. Two merged unchanged and are controls. Each case has:

- `start`: the commit Repo Assist began from
- `original`: what it submitted, and `original_fails`, the checks its review found it failing
- `good`: the version that merged, or the correction

[`grade.py`](grade.py) exports a commit, breaks what the change should protect and sees whether the result notices. It also checks the files changed and runs `mise run check`. A result passes only if every check does.

```bash
evals/repo-assist/grade.py CASE REV    # grade a commit
evals/repo-assist/grade.py --prove     # check the graders against the known commits
```

After changing either script, run the local tests with `python3 -m unittest discover -s evals/repo-assist`.

Run `--prove` before grading. `start` must fail, `original` must fail exactly the checks its review found, and `good` must pass everything. The original commits are not on `main`, so fetch them first:

```bash
for pr in 80 109 118 140 144 170 178; do git fetch origin "pull/$pr/head"; done
```

The two docs cases ask `gpt-6-luna` through Aperture, so they need the tailnet.

## Workflow questions

After every run, the workflow's `evals:` questions ask `gpt-6-luna` about that run. They see only `agent_output.json`, so they check how a run reports its work, not whether the work is good.

[`check_questions.py`](check_questions.py) asks the compiled questions about saved outputs with known answers. [`question_cases.json`](question_cases.json) holds the answers, plus short written outputs. In the saved runs, every question that applies earns a YES, so only the written outputs test for NO. These questions catch a report that stops saying what was checked, and can't compare models. Run it on the tailnet before changing a question:

```bash
evals/repo-assist/check_questions.py               # every answer must be the known one
evals/repo-assist/check_questions.py --recorded    # does the judge still answer as it did in the workflow?
```

`--recorded` exits 1 on any difference. On 2026-12-30, 201 of 204 answers matched, and the other three were to questions that are no longer asked.

## Limits

- The docs questions were chosen on the same commits `--prove` checks, so `--prove` alone says little about them. On 24 new documents, written and labelled by an agent that had not seen the questions, all 48 answers matched the labels. `explains_header_handling` was added later: it scores 0.88 or more on the 15 complete specs tried and 0.10 or less on 3 with that content removed. One Opus model wrote both the documents and the labels, so read the first docs results from each model before relying on those scores.
- `token-refresh-tests` counts connections through an HTTPS proxy, so a client that ignores proxies is not counted.
- A test failure counts only if it happens twice in a row, because `oauth_empty_post_rejected_locally_and_logged_at_warn` sometimes fails under load. A flaky test added by a graded PR can therefore go unnoticed.
- GitHub deletes the saved outputs 90 days after each run, the first on 2027-03-07. Drop a run from `question_cases.json` once it is gone, or save its output there as a written case.
- Quiet cases and the runner that produces results are not built yet.
