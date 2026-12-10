"""Read-only i18n completeness audit for Ferry (frontend + server catalogs).

Usage: python -I i18n_audit.py <repo-root> [--json out.json]

Frontend formats under src/shared/i18n/locales:
  A  {key: [en, zh-CN, zh-TW, ja, ko, ms]}            (array of 6)
  A5 insight-domain.json {key: [en, zh-TW, ja, ko, ms]}; zh-CN = insight-zh.json[key] or the CJK key itself
  B  {locale: {key: text}}                              (common-domain, resource-domain, ...)
  C  <locale>.json nested catalogs                      (en-US.json, zh-CN.json, ...)
Server: crates/server/src/i18n/<ns>-<locale>.json and <locale>.json (nested dicts allowed).
Reports: missing keys per locale, empty values, wrong array length, placeholder mismatch vs en,
and (informational) non-en values identical to en (possible untranslated).
"""
import json, os, re, sys, glob

LOCALES = ["en-US", "zh-CN", "zh-TW", "ja-JP", "ko-KR", "ms-MY"]
PH = re.compile(r"\{\{\s*[\w.]+\s*\}\}|\{[\w.]+\}|%[sd]")
CJK = re.compile(r"[一-鿿]")


def flat(d, prefix=""):
    out = {}
    for k, v in d.items():
        key = f"{prefix}.{k}" if prefix else k
        if isinstance(v, dict):
            out.update(flat(v, key))
        else:
            out[key] = v
    return out


def load(p):
    with open(p, encoding="utf-8") as f:
        return json.load(f)


class Report:
    def __init__(self):
        self.rows = []  # (area, file, kind, locale, key, detail)

    def add(self, *row):
        self.rows.append(row)


def check_catalog(rep, area, name, per_locale):
    """per_locale: {locale: {key: value or None-if-missing}}"""
    keys = set()
    for d in per_locale.values():
        keys |= set(d)
    total = len(keys)
    for loc in LOCALES:
        d = per_locale.get(loc)
        if d is None:
            rep.add(area, name, "missing-locale-file", loc, "*", "")
            continue
        for k in sorted(keys):
            if k not in d:
                rep.add(area, name, "missing-key", loc, k, "")
                continue
            v = d[k]
            if v is None or (isinstance(v, str) and not v.strip()):
                rep.add(area, name, "empty", loc, k, "")
                continue
            en = per_locale.get("en-US", {}).get(k)
            if loc != "en-US" and isinstance(en, str) and isinstance(v, str):
                if sorted(PH.findall(en)) != sorted(PH.findall(v)):
                    rep.add(area, name, "placeholder-mismatch", loc, k, f"en={PH.findall(en)} {loc}={PH.findall(v)}")
                if v == en and re.search(r"[A-Za-z]{4,}", en) and " " in en.strip():
                    rep.add(area, name, "same-as-en(info)", loc, k, en[:60])
    return total


def frontend(root, rep, stats):
    base = os.path.join(root, "src", "shared", "i18n", "locales")
    zh_insight = load(os.path.join(base, "insight-zh.json"))
    for p in sorted(glob.glob(os.path.join(base, "*.json"))):
        name = os.path.basename(p)
        if name == "insight-zh.json" or name[:-5] in LOCALES:
            continue
        d = load(p)
        if name == "insight-domain.json":
            order = ["en-US", "zh-TW", "ja-JP", "ko-KR", "ms-MY"]
            per = {l: {} for l in LOCALES}
            for k, arr in d.items():
                if not isinstance(arr, list) or len(arr) != 5:
                    rep.add("frontend", name, "bad-array-length", "*", k, str(len(arr) if isinstance(arr, list) else type(arr)))
                    continue
                for l, v in zip(order, arr):
                    per[l][k] = v
                zh = zh_insight.get(k) or (k if CJK.search(k) else None)
                if zh is not None:
                    per["zh-CN"][k] = zh
            stats[name] = check_catalog(rep, "frontend", name, per)
            continue
        values = list(d.values())
        if values and all(isinstance(v, list) for v in values):
            per = {l: {} for l in LOCALES}
            for k, arr in d.items():
                if len(arr) != 6:
                    rep.add("frontend", name, "bad-array-length", "*", k, str(len(arr)))
                for i, l in enumerate(LOCALES):
                    if i < len(arr):
                        per[l][k] = arr[i]
            stats[name] = check_catalog(rep, "frontend", name, per)
        elif set(d) <= set(LOCALES) and all(isinstance(v, dict) for v in values):
            per = {l: flat(d[l]) for l in d}
            stats[name] = check_catalog(rep, "frontend", name, per)
        else:
            rep.add("frontend", name, "unknown-format", "*", "*", "")
    per = {}
    for l in LOCALES:
        p = os.path.join(base, f"{l}.json")
        if os.path.exists(p):
            per[l] = flat(load(p))
    stats["<locale>.json"] = check_catalog(rep, "frontend", "<locale>.json", per)


def server(root, rep, stats):
    base = os.path.join(root, "crates", "server", "src", "i18n")
    groups = {}
    for p in glob.glob(os.path.join(base, "*.json")):
        stem = os.path.basename(p)[:-5]
        for l in LOCALES:
            if stem == l:
                groups.setdefault("<locale>", {})[l] = p
            elif stem.endswith("-" + l):
                groups.setdefault(stem[: -len(l) - 1], {})[l] = p
    for ns, files in sorted(groups.items()):
        per = {l: flat(load(p)) for l, p in files.items()}
        stats["server:" + ns] = check_catalog(rep, "server", ns, per)


def main():
    root = sys.argv[1]
    rep, stats = Report(), {}
    frontend(root, rep, stats)
    server(root, rep, stats)
    kinds = {}
    for area, name, kind, loc, key, det in rep.rows:
        kinds.setdefault((area, kind), 0)
        kinds[(area, kind)] += 1
    fk = sum(v for k, v in stats.items() if not k.startswith("server:"))
    sk = sum(v for k, v in stats.items() if k.startswith("server:"))
    print(f"frontend catalogs={sum(1 for k in stats if not k.startswith('server:'))} keys={fk} (x6 locales = {fk*6} cells)")
    print(f"server namespaces={sum(1 for k in stats if k.startswith('server:'))} keys={sk} (x6 = {sk*6} cells)")
    for (area, kind), n in sorted(kinds.items()):
        print(f"{area:8} {kind:24} {n}")
    print("--- details (non-info) ---")
    for r in rep.rows:
        if "(info)" not in r[2]:
            print(" | ".join(r))
    print("--- same-as-en(info) by file/locale ---")
    agg = {}
    for r in rep.rows:
        if "(info)" in r[2]:
            agg[(r[0], r[1], r[3])] = agg.get((r[0], r[1], r[3]), 0) + 1
    for k, n in sorted(agg.items()):
        print(" ".join(k), n)
    if "--json" in sys.argv:
        with open(sys.argv[sys.argv.index("--json") + 1], "w", encoding="utf-8") as f:
            json.dump({"stats": stats, "rows": rep.rows}, f, ensure_ascii=False, indent=1)


if __name__ == "__main__":
    main()
