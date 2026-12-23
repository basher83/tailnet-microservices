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

Run `--prove` before grading. `start` must fail, `original` must fail exactly the checks its review found, and `good` must pass everything. The original commits are not on `main`, so fetch them first:

```bash
for pr in 80 109 118 140 144 170 178; do git fetch origin "pull/$pr/head"; done
```

The two docs cases ask `gpt-6-luna` through Aperture, so they need the tailnet.

## Limits

- The docs questions were chosen on the same commits `--prove` checks, so `--prove` alone says little about them. On 24 new documents, written and labelled by an agent that had not seen the questions, all 48 answers matched the labels. One Opus model wrote both the documents and the labels, so read the first docs results from each model before relying on those scores.
- `token-refresh-tests` counts connections through an HTTPS proxy, so a client that ignores proxies is not counted.
- Quiet cases and the runner that produces results are not built yet.
