#!/usr/bin/env python3
"""Lint Markdown case blocks before execution (mechanical part of case-review.md).

Usage:
  python lint_cases.py <case files or dirs...> [--min-per-fp 3]
      [--priorities P0,P1,P2,P3] [--out audits/case-lint.md]

Checks every `### TC-...` block written with the case template:
  High    duplicate case ID, no steps, empty step or expected result
  Medium  priority missing or outside the allowed set, vague expected result,
          negative or permission case with no rejection or no-change assertion,
          function point with fewer cases than --min-per-fp, module without smoke cases
  Low     no AC or function point link, title too short to state the behavior
Writes a Markdown report and exits 1 when any High issue exists.
"""
import argparse
import re
import sys
from collections import Counter, defaultdict
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from export_cases import parse_file  # noqa: E402

VAGUE = {"success", "successful", "succeeds", "ok", "normal", "normally", "correct",
         "correctly", "works", "working", "as expected", "passes", "fine", "no error"}
NEGATIVE_TYPES = {"negative", "permission", "security"}
REJECT_HINTS = re.compile(
    r"\b(reject|rejected|denied|deny|forbidden|error|invalid|unchanged|not\b|no\b|never|"
    r"absent|blocked|disabled|4\d\d|warning|unsupported|refused)", re.I)
FP_RE = re.compile(r"FP-[A-Z0-9]+-\d+")


def vague(text):
    t = re.sub(r"[^\w\s]", " ", text.lower()).strip()
    t = re.sub(r"\s+", " ", t)
    return not t or t in VAGUE


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("inputs", nargs="+", type=Path)
    ap.add_argument("--min-per-fp", type=int, default=3)
    ap.add_argument("--priorities", default="P0,P1,P2,P3")
    ap.add_argument("--out", type=Path)
    args = ap.parse_args()
    allowed = {p.strip() for p in args.priorities.split(",")}

    files = []
    for p in args.inputs:
        files += sorted(p.rglob("*.md")) if p.is_dir() else [p]

    issues, summary, seen = [], [], defaultdict(list)
    for fp in files:
        module, cases = parse_file(fp)
        if not cases:
            continue
        per_fp, prio, smoke = Counter(), Counter(), 0
        for c in cases:
            cid, f = c["id"], c["fields"]
            seen[cid].append(fp.name)
            add = lambda sev, msg: issues.append((sev, fp.name, cid, msg))
            if not c["steps"]:
                add("High", "no numbered steps with expected results")
            for i, (step, exp) in enumerate(c["steps"], 1):
                if not step.strip() or not exp.strip():
                    add("High", f"step {i}: empty step or expected result")
                elif vague(exp):
                    add("Medium", f"step {i}: vague expected result '{exp}'")
            p = f.get("priority", "").strip()
            prio[p or "none"] += 1
            if p not in allowed:
                add("Medium", f"priority '{p or 'missing'}' not in {sorted(allowed)}")
            if f.get("type", "").strip().lower() in NEGATIVE_TYPES and c["steps"] and \
                    not any(REJECT_HINTS.search(e) for _, e in c["steps"]):
                add("Medium", "negative or permission case without a rejection or no-change assertion")
            if not f.get("ac"):
                add("Low", "no AC link")
            fps = FP_RE.findall(f.get("fp", ""))
            if not fps:
                add("Low", "no function point link")
            for x in fps:
                per_fp[x] += 1
            if len(c["title"].split()) < 3 and len(c["title"]) < 12:
                add("Low", f"title too short to state the behavior: '{c['title']}'")
            if "smoke" in f.get("tags", "").lower():
                smoke += 1
        for x, n in sorted(per_fp.items()):
            if n < args.min_per_fp:
                issues.append(("Medium", fp.name, x, f"only {n} case(s); expected at least {args.min_per_fp}"))
        if not smoke:
            issues.append(("Medium", fp.name, "-", "no cases tagged smoke"))
        summary.append((module, fp.name, len(cases), smoke, len(per_fp),
                        ", ".join(f"{k} {v}" for k, v in sorted(prio.items()))))
    for cid, where in seen.items():
        if len(where) > 1:
            issues.append(("High", ", ".join(where), cid, f"duplicate case ID ({len(where)} times)"))

    order = {"High": 0, "Medium": 1, "Low": 2}
    issues.sort(key=lambda x: (order[x[0]], x[1], x[2]))
    count = Counter(i[0] for i in issues)
    lines = ["# Case lint", "",
             f"Files: {len(summary)} · Cases: {sum(s[2] for s in summary)} · "
             f"High {count['High']} · Medium {count['Medium']} · Low {count['Low']}", "",
             "| Module | File | Cases | Smoke | FPs | Priorities |", "| --- | --- | --- | --- | --- | --- |"]
    lines += [f"| {m} | {f} | {n} | {s} | {k} | {p} |" for m, f, n, s, k, p in summary]
    lines += ["", "| Severity | File | Case / FP | Issue |", "| --- | --- | --- | --- |"]
    lines += [f"| {s} | {f} | {c} | {m} |" for s, f, c, m in issues] or ["| — | — | — | No issues |"]
    report = "\n".join(lines) + "\n"
    if args.out:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(report, encoding="utf-8")
    sys.stdout.write(report)
    if not summary:
        print("no case blocks found", file=sys.stderr)
        return 2
    return 1 if count["High"] else 0


if __name__ == "__main__":
    sys.exit(main())
