#!/usr/bin/env python3
"""Export Markdown case blocks to spreadsheet files for test-management import.

Reads case files written with the case template in references/report-templates.md
(one module per file, one `### TC-... title` block per case) and writes, per module:
  <Module>_<functional label>.xlsx   all cases
  <Module>_<smoke label>.xlsx        cases tagged `smoke`
Falls back to UTF-8 CSV when openpyxl is not installed.

Usage:
  python export_cases.py <case files or dirs...> -o <out dir>
      [--labels labels.json] [--directory-prefix "v1.0|Platform"] [--owner QA]
      [--columns title,directory,preconditions,steps,expected,owner,priority,type]
      [--format xlsx|csv] [--case-type]

By default the type column holds the set label (functional or smoke), as most
import formats expect. Pass --case-type to export each case's own Type field.

--labels points to a JSON file that overrides any output label, to match the
team's language and import template. Keys: id, title, directory, preconditions,
steps, expected, owner, priority, type, ac, fp, tags, data, functional, smoke,
functional_type, smoke_type, and num (step number format, e.g. "({})").
"""
import argparse
import csv
import json
import re
import sys
from pathlib import Path

LABELS = {
    "id": "Case ID", "title": "Title", "directory": "Directory",
    "preconditions": "Preconditions", "steps": "Steps", "expected": "Expected results",
    "owner": "Owner", "priority": "Priority", "type": "Type", "ac": "AC",
    "fp": "Function point", "tags": "Tags", "data": "Test data",
    "functional": "functional test cases", "smoke": "smoke test cases",
    "functional_type": "Functional", "smoke_type": "Smoke", "num": "[{}]",
}
DEFAULT_COLUMNS = "title,directory,preconditions,steps,expected,owner,priority,type"

# Field keys and section labels in case blocks stay in English (see report-templates.md).
FIELD_ALIASES = {
    "ac": ["ac"],
    "fp": ["function point / test point", "function point"],
    "feature": ["feature"],
    "priority": ["priority"],
    "type": ["type"],
    "tags": ["tags"],
}
SECTION_ALIASES = {
    "preconditions": ["preconditions"],
    "data": ["test data"],
    "steps": ["steps and expected results", "steps"],
}

CASE_RE = re.compile(r"^###\s+(TC-[A-Z0-9]+-\d+[a-z]?)\s+(.*)$")
H1_RE = re.compile(r"^#\s+(?:\d+\s+)?(.+?)\s*(?:\(`?([A-Z0-9]+)`?\))?\s*$")
BOLD_RE = re.compile(r"^\*\*(.+?)\*\*\s*(?:\(.*\))?:?\s*(.*)$")


CODE_RE = re.compile(r"`([^`]+)`")


def cells(line):
    return [CODE_RE.sub(r"\1", c.strip().replace("<br>", "\n"))
            for c in line.strip().strip("|").split("|")]


def match(key, aliases):
    k = key.strip().strip(":").lower()
    for name, options in aliases.items():
        if k in options:
            return name
    return None


def parse_file(path):
    module, cases, cur, section = path.stem, [], None, None
    for raw in path.read_text(encoding="utf-8").splitlines():
        line = raw.rstrip()
        m = H1_RE.match(line)
        if m and line.startswith("# ") and cur is None and not cases:
            module = m.group(1).strip()
            continue
        m = CASE_RE.match(line)
        if m:
            cur = {"id": m.group(1), "title": m.group(2).strip(), "fields": {},
                   "preconditions": [], "data": [], "steps": []}
            cases.append(cur)
            section = "fields"
            continue
        if cur is None:
            continue
        if line.startswith("## ") or line.startswith("# "):
            cur, section = None, None
            continue
        m = BOLD_RE.match(line)
        if m:
            name = match(m.group(1), SECTION_ALIASES)
            section = name or "other"
            if name in ("preconditions", "data") and m.group(2):
                cur[name].append(CODE_RE.sub(r"\1", m.group(2)))
            continue
        if line.startswith("|"):
            row = cells(line)
            if all(set(c) <= set("-: ") for c in row):
                continue
            if section == "fields" and len(row) >= 2:
                key = match(row[0], FIELD_ALIASES)
                if key:
                    cur["fields"][key] = row[1]
            elif section == "steps" and len(row) >= 3 and row[0].isdigit():
                cur["steps"].append((row[1], row[2]))
            continue
        if section in ("preconditions", "data") and line.lstrip().startswith(("- ", "* ")):
            cur[section].append(CODE_RE.sub(r"\1", line.lstrip()[2:].strip()))
    return module, cases


def numbered(items, fmt):
    return "\n".join(fmt.format(i) + t for i, t in enumerate(items, 1))


def to_row(case, module, args, lab, smoke):
    f = case["fields"]
    directory = [p for p in [args.directory_prefix,
                             lab["smoke"] if smoke else lab["functional"],
                             module, f.get("feature", "")] if p]
    pre = list(case["preconditions"])
    if case["data"]:
        pre.append(lab["data"] + ": " + "; ".join(case["data"]))
    values = {
        "id": case["id"], "title": case["title"], "directory": "|".join(directory),
        "preconditions": "\n".join(pre),
        "steps": numbered([s for s, _ in case["steps"]], lab["num"]),
        "expected": numbered([e for _, e in case["steps"]], lab["num"]),
        "owner": args.owner, "priority": f.get("priority", ""),
        "type": lab["smoke_type"] if smoke else (
            f.get("type") if args.case_type and f.get("type") else lab["functional_type"]),
        "ac": f.get("ac", ""), "fp": f.get("fp", ""), "tags": f.get("tags", ""),
    }
    return [values[c] for c in args.columns]


def write(path, header, rows, fmt):
    if fmt == "xlsx":
        try:
            from openpyxl import Workbook
            from openpyxl.styles import Alignment, Font
        except ImportError:
            print("openpyxl not installed; writing CSV instead", file=sys.stderr)
            fmt = "csv"
    if fmt == "csv":
        path = path.with_suffix(".csv")
        with path.open("w", encoding="utf-8-sig", newline="") as fh:
            csv.writer(fh).writerows([header] + rows)
        return path
    wb = Workbook()
    ws = wb.active
    ws.title = "cases"
    ws.append(header)
    for r in rows:
        ws.append(r)
    for c in ws[1]:
        c.font = Font(bold=True)
    for row in ws.iter_rows(min_row=2):
        for c in row:
            c.alignment = Alignment(wrap_text=True, vertical="top")
            c.number_format = "@"
    for col, width in zip("ABCDEFGHIJKLMN", [40, 36, 36, 50, 50, 10, 8, 12, 12, 16, 20]):
        ws.column_dimensions[col].width = width
    wb.save(path)
    return path


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("inputs", nargs="+", type=Path)
    ap.add_argument("-o", "--out", type=Path, required=True)
    ap.add_argument("--labels", type=Path, help="JSON file overriding output labels")
    ap.add_argument("--directory-prefix", default="")
    ap.add_argument("--owner", default="")
    ap.add_argument("--columns", default=DEFAULT_COLUMNS)
    ap.add_argument("--format", choices=["xlsx", "csv"], default="xlsx")
    ap.add_argument("--case-type", action="store_true")
    args = ap.parse_args()
    args.columns = [c.strip() for c in args.columns.split(",") if c.strip()]
    lab = dict(LABELS)
    if args.labels:
        lab.update(json.loads(args.labels.read_text(encoding="utf-8")))
    unknown = [c for c in args.columns if c not in lab]
    if unknown:
        ap.error("unknown columns: " + ", ".join(unknown))
    files = []
    for p in args.inputs:
        files += sorted(p.glob("*.md")) if p.is_dir() else [p]
    args.out.mkdir(parents=True, exist_ok=True)
    header = [lab[c] for c in args.columns]
    total = 0
    for fp in files:
        module, cases = parse_file(fp)
        if not cases:
            continue
        empty = [c["id"] for c in cases if not c["steps"]]
        if empty:
            print(f"warning: {fp.name}: cases without steps: {', '.join(empty)}", file=sys.stderr)
        smoke = [c for c in cases if "smoke" in c["fields"].get("tags", "").lower()]
        stem = lambda kind: re.sub(r"\s+", "_", f"{module}_{lab[kind]}")
        out = write(args.out / f"{stem('functional')}.xlsx", header,
                    [to_row(c, module, args, lab, False) for c in cases], args.format)
        print(f"{out}  {len(cases)} cases")
        if smoke:
            out = write(args.out / f"{stem('smoke')}.xlsx", header,
                        [to_row(c, module, args, lab, True) for c in smoke], args.format)
            print(f"{out}  {len(smoke)} smoke cases")
        total += len(cases)
    print(f"total {total} cases from {len(files)} files")
    return 0 if total else 1


if __name__ == "__main__":
    sys.exit(main())
