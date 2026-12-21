#!/usr/bin/env python3
"""Aggregate CI bench job results into a Markdown report and light/dark SVG charts.

Usage: report.py <results-dir> <out-dir> <run-url> <planned-reps-json>

Reads the JSON files written by measure.sh, one per job, and writes:
  summary.md    table, Mermaid chart and sanity checks (job summary and PR comment)
  results.json  every job result, as measured
  chart-light.svg, chart-dark.svg
Exits 1 when a sanity check fails, so a broken bench cannot look like a result.
"""
import json
import random
import re
import statistics
import sys
from pathlib import Path

METRICS = [
    # (phase, key, label, unit)
    ("cold", "target_mb", "Cold target/ size", "MB"),
    ("warm", "cache_content_mb", "Restored cache content", "MB"),
    ("cold", "test_s", "Cold test step", "s"),
    ("cold", "compile_s", "Cold test compile", "s"),
    ("warm", "test_s", "Warm test step", "s"),
    ("warm", "compile_s", "Warm test compile", "s"),
]

THEMES = {
    "light": dict(bg="#ffffff", t1="#191919", t2="#666666", grid="#e5e5e5", bar="#257de0"),
    "dark": dict(bg="#191919", t1="#efefef", t2="#9c9c9c", grid="#333333", bar="#338ced"),
}


def parse_compile(text):
    """Cargo prints '41.21s' or '1m 06s'; return seconds or None."""
    m = re.fullmatch(r"(?:(\d+)m )?([\d.]+)s", (text or "").strip())
    return int(m.group(1) or 0) * 60 + float(m.group(2)) if m else None


def load(results_dir):
    rows = []
    for path in sorted(Path(results_dir).rglob("*.json")):
        row = json.loads(path.read_text())
        row["compile_s"] = parse_compile(row.get("cargo_compile"))
        rows.append(row)
    return rows


def usable(r):
    """A job feeds verdicts only if its tests passed and its cache state matches its phase."""
    return r["exit_code"] == 0 and bool(r["cache_hit"]) == (r["phase"] == "warm")


def values(rows, phase, variant, key):
    return [r[key] for r in rows
            if r["phase"] == phase and r["variant"] == variant and usable(r) and r.get(key) is not None]


def fmt(v, unit):
    return f"{v:.0f} {unit}" if unit == "MB" else f"{v:.2f} {unit}"


def pct(v):
    """Signed percentage with one decimal, never '-0.0%'."""
    return f"{v if round(v, 1) else 0.0:+.1f}%"


# A change smaller than this, with the whole 95% interval inside it, counts as "no meaningful change".
EQUIVALENCE_PCT = 5.0
BOOTSTRAP_RESAMPLES = 10000


def bootstrap_ci(base, cand, seed=113):
    """95% bootstrap interval for the % change in median (candidate vs baseline)."""
    rng = random.Random(seed)
    diffs = []
    for _ in range(BOOTSTRAP_RESAMPLES):
        b = statistics.median(rng.choices(base, k=len(base)))
        c = statistics.median(rng.choices(cand, k=len(cand)))
        diffs.append((c - b) / b * 100 if b else 0.0)
    diffs.sort()
    return diffs[int(0.025 * len(diffs))], diffs[int(0.975 * len(diffs)) - 1]


MIN_REPS_FOR_PROOF = 5
ZERO_BASELINE = "not measurable (baseline has zero values)"


def verdict(lo, hi, n):
    if n < MIN_REPS_FOR_PROOF:
        return f"inconclusive (n<{MIN_REPS_FOR_PROOF})"
    if hi < 0:
        return "lower (proven)"
    if lo > 0:
        return "higher (proven)"
    if -EQUIVALENCE_PCT <= lo and hi <= EQUIVALENCE_PCT:
        return f"no change beyond ±{EQUIVALENCE_PCT:.0f}% (proven)"
    return "inconclusive"


def summarize(rows):
    out = []
    for phase, key, label, unit in METRICS:
        base, cand = values(rows, phase, "baseline", key), values(rows, phase, "candidate", key)
        if not base or not cand:
            continue
        s = dict(label=label, unit=unit, n=(len(base), len(cand)), base=statistics.median(base),
                 cand=statistics.median(cand), base_range=(min(base), max(base)), cand_range=(min(cand), max(cand)))
        # A % change from zero is undefined; a zero must not read as proof of no change.
        if min(base) <= 0:
            s.update(change=None, ci=None, verdict=ZERO_BASELINE)
        else:
            lo, hi = bootstrap_ci(base, cand)
            s.update(change=(s["cand"] - s["base"]) / s["base"] * 100, ci=(lo, hi),
                     verdict=verdict(lo, hi, min(len(base), len(cand))))
        out.append(s)
    return out


def sanity(rows, planned_reps):
    checks = []
    expected = {(p, v, r) for p in ("cold", "warm") for v in ("baseline", "candidate") for r in planned_reps}
    present = {(r["phase"], r["variant"], r["rep"]) for r in rows}
    missing = sorted(expected - present)
    msg = f"{len(expected & present)} of {len(expected)} planned job results present"
    if missing:
        msg += "; missing: " + ", ".join(f"{p} {v} r{r}" for p, v, r in missing)
    checks.append((not missing, msg))
    checks.append((all(r["exit_code"] == 0 for r in rows), "every `mise run test` passed"))
    warm = [r for r in rows if r["phase"] == "warm"]
    cold = [r for r in rows if r["phase"] == "cold"]
    checks.append((all(r["cache_hit"] for r in warm), "every warm job restored its rust-cache (exact key)"))
    checks.append((not any(r["cache_hit"] for r in cold), "no cold job restored a cache"))
    checks.append((all(r["compile_s"] is not None for r in rows), "cargo compile time parsed from every job"))
    return checks


def charted(summary):
    return [s for s in summary if s["change"] is not None]


def mermaid(summary):
    labels = ", ".join(f'"{s["label"]}"' for s in summary)
    vals = ", ".join(f'{s["change"]:.1f}' for s in summary)
    lo = min(min(s["change"] for s in summary), 0)
    hi = max(max(s["change"] for s in summary), 0)
    pad = max(5, (hi - lo) * 0.1)
    return (
        "```mermaid\nxychart-beta\n"
        '    title "Candidate vs baseline, % change (lower is better)"\n'
        f"    x-axis [{labels}]\n"
        f'    y-axis "% change" {lo - pad:.0f} --> {hi + pad:.0f}\n'
        f"    bar [{vals}]\n```"
    )


def svg(summary, theme, title):
    c = THEMES[theme]
    w, row_h, top, left, right = 760, 44, 80, 200, 70
    h = top + row_h * len(summary) + 56
    lo = min(min(s["change"] for s in summary), 0)
    hi = max(max(s["change"] for s in summary), 0)
    step = 10 if hi - lo > 30 else 5
    lo, hi = step * (lo // step), step * -(-hi // step)
    if hi == lo:
        hi = lo + step
    pw = w - left - right
    x = lambda v: left + pw * (v - lo) / (hi - lo)
    o = [
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}" '
        f'font-family="-apple-system,Segoe UI,Helvetica,Arial,sans-serif" role="img" aria-label="{title}">',
        f'<rect width="{w}" height="{h}" fill="{c["bg"]}"/>',
        f'<text x="20" y="30" font-size="16" font-weight="600" fill="{c["t1"]}">{title}</text>',
        f'<text x="20" y="50" font-size="12" fill="{c["t2"]}">Candidate vs baseline, median % change (lower is better)</text>',
    ]
    v = lo
    while v <= hi:
        o.append(f'<line x1="{x(v):.1f}" y1="{top - 8}" x2="{x(v):.1f}" y2="{top + row_h * len(summary)}" stroke="{c["grid"]}"/>')
        o.append(f'<text x="{x(v):.1f}" y="{top + row_h * len(summary) + 16}" font-size="11" fill="{c["t2"]}" text-anchor="middle">{v:+.0f}%</text>')
        v += step
    zero = x(0)
    for i, s in enumerate(summary):
        y = top + i * row_h + 10
        bh = 20
        o.append(f'<text x="{left - 10}" y="{y + 15}" font-size="12" fill="{c["t1"]}" text-anchor="end">{s["label"]}</text>')
        x0, x1 = sorted((zero, x(s["change"])))
        o.append(f'<rect x="{x0:.1f}" y="{y}" width="{max(x1 - x0, 2):.1f}" height="{bh}" rx="4" fill="{c["bar"]}"/>')
        # Label right of the bar's outer end or the zero line, clear of the category labels.
        o.append(f'<text x="{max(x1, zero) + 6:.1f}" y="{y + 15}" font-size="11" fill="{c["t1"]}">{pct(s["change"])}</text>')
    o.append(f'<line x1="{zero:.1f}" y1="{top - 8}" x2="{zero:.1f}" y2="{top + row_h * len(summary)}" stroke="{c["t2"]}"/>')
    o.append("</svg>")
    return "\n".join(o) + "\n"


def main():
    results_dir, out_dir, run_url = sys.argv[1:4]
    planned_reps = json.loads(sys.argv[4])
    out = Path(out_dir)
    out.mkdir(parents=True, exist_ok=True)
    rows = load(results_dir)
    if not rows:
        (out / "summary.md").write_text(f"## CI bench\n\nNo job results found. Run: {run_url}\n")
        return 1
    reps = len(planned_reps)
    env = {r["variant"]: r["env"] for r in rows}
    summary = summarize(rows)
    checks = sanity(rows, planned_reps)
    if not summary:
        checks.append((False, "no metric has results for both variants"))
    zero = [s["label"] for s in summary if s["verdict"] == ZERO_BASELINE]
    checks.append((not zero, "every baseline metric is above zero" + (f"; zero in: {', '.join(zero)}" if zero else "")))
    ok = all(c for c, _ in checks)
    chart = charted(summary)

    lines = ["## CI bench: candidate vs baseline", ""]
    if not ok:
        # The PR comment posts before the run fails, so say so above the table.
        lines += ["> [!WARNING]", "> Sanity checks failed; do not trust these verdicts. See the checks below.", ""]
    lines += [
        f"- **Baseline:** `{env.get('baseline', '?')}`",
        f"- **Candidate:** `{env.get('candidate', '?')}`",
        f"- **Reps:** {reps} per variant. Each rep is a cold job (empty rust-cache, saved at the end) "
        "then a warm job restoring that exact cache, both running the CI Test job's `mise run test` on `ubuntu-latest`. "
        "Failed jobs and jobs whose cache state does not match their phase are left out of the verdicts.",
        f"- **Run:** {run_url} (attempt {rows[0]['attempt']}). Raw per-job JSON and light/dark SVG charts are in the `ci-bench-report` artifact.",
        "",
        "| Metric | Baseline median (range) | Candidate median (range) | Change | 95% CI | Verdict |",
        "| --- | --- | --- | --- | --- | --- |",
    ]
    for s in summary:
        change = f"**{pct(s['change'])}**" if s["change"] is not None else "n/a"
        ci = f"{pct(s['ci'][0])} to {pct(s['ci'][1])}" if s["ci"] else "n/a"
        lines.append(
            f"| {s['label']} | {fmt(s['base'], s['unit'])} ({fmt(s['base_range'][0], s['unit'])}–{fmt(s['base_range'][1], s['unit'])}) "
            f"| {fmt(s['cand'], s['unit'])} ({fmt(s['cand_range'][0], s['unit'])}–{fmt(s['cand_range'][1], s['unit'])}) "
            f"| {change} | {ci} | {s['verdict']} |"
        )
    if chart:
        lines += ["", mermaid(chart)]
    lines += ["", "### Sanity checks", ""]
    lines += [f"- {'✅' if c else '❌'} {msg}" for c, msg in checks]
    lines += [
        "",
        "Test step = wall time of `mise run test`; compile = cargo's own `Finished` time; "
        "restored cache content = uncompressed `target/` plus cargo registry and git dirs after rust-cache restore. "
        f"95% CI = bootstrap interval ({BOOTSTRAP_RESAMPLES} resamples) for the % change in median. "
        "A verdict is \"proven\" only when the whole interval is below 0, above 0, "
        f"or inside ±{EQUIVALENCE_PCT:.0f}%; otherwise, or with fewer than {MIN_REPS_FOR_PROOF} reps per variant, it is inconclusive and needs more reps. "
        "Each verdict is judged alone: with no real change, each timing metric reads \"proven\" about 3–4% of the time, "
        "so expect a spurious one in roughly one run in seven, and more often if a run is repeated until something is proven.",
        "",
        "<!-- ci-bench-report -->",
    ]
    (out / "summary.md").write_text("\n".join(lines) + "\n")
    (out / "results.json").write_text(json.dumps(rows, indent=1) + "\n")
    title = f"{env.get('candidate', 'candidate')} vs {env.get('baseline', 'baseline')}"
    if chart:
        for theme in THEMES:
            (out / f"chart-{theme}.svg").write_text(svg(chart, theme, title))
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
