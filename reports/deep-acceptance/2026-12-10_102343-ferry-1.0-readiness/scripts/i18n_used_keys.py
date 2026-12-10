"""Heuristic: literal i18n keys used by collaboration/monitoring sources must exist in the namespace catalog.
Resolves helper chains like  ct = (k) => commonText(`collaboration:${k}`)  and  tt = (k) => ct(`testing.${k}`).
Helpers are collected across all files (exported helpers are imported by name). Template/dynamic keys are skipped.
Usage: python -I -X utf8 i18n_used_keys.py <repo>"""
import re, glob, json, os, sys
root = sys.argv[1]
cat = {ns: json.load(open(os.path.join(root, f"src/shared/i18n/locales/{ns}.json"), encoding="utf-8")) for ns in ("collaboration", "monitoring")}
files = [f for f in glob.glob(os.path.join(root, "src/**/*.ts*"), recursive=True) if ".test." not in f]
srcs = {f: open(f, encoding="utf-8").read() for f in files}
defn = re.compile(r"(?:export\s+)?const\s+(\w+)\s*=\s*\(\s*(\w+)[^)]*\)\s*(?::\s*string\s*)?=>\s*(\w+)\(`([\w:.-]*)\$\{\2\}`")
raw = {}   # (file, name) scoped; exported helpers are also visible to files that import them by name
exported = {}
for f, s in srcs.items():
    for m in defn.finditer(s):
        name, _, target, prefix = m.groups()
        raw.setdefault((f, name), set()).add((target, prefix))
        if m.group(0).startswith("export"): exported[name] = f
def lookup(f, name):
    return raw.get((f, name)) or (raw.get((exported[name], name)) if name in exported else None) or ()
def resolve(f, name, seen=()):
    out = set()
    for target, prefix in lookup(f, name):
        if target == "commonText":
            if ":" in prefix:
                ns, p = prefix.split(":", 1)
                if ns in cat: out.add((ns, p))
        elif target not in seen:
            out |= {(ns, p + prefix) for ns, p in resolve(f, target, seen + (name,))}
    return out
checked, missing = 0, []
imported = lambda s, n: re.search(rf"import\s*\{{[^}}]*{n}[^}}]*\}}", s)
for f, s in srcs.items():
    names = {n for (ff, n) in raw if ff == f} | {n for n in exported if imported(s, n)}
    helpers = {n: r for n in names if (r := resolve(f, n))}
    for ns, key in re.findall(r"commonText\([\"'](collaboration|monitoring):([\w.-]+)[\"']", s):
        checked += 1
        if key not in cat[ns]: missing.append((os.path.relpath(f, root), f"{ns}:{key}"))
    for name, opts in helpers.items():
        if len(opts) != 1: continue
        ns, prefix = next(iter(opts))
        for key in re.findall(rf"(?<![\w.]){name}\([\"']([\w.-]+)[\"']", s):
            checked += 1
            if prefix + key not in cat[ns]: missing.append((os.path.relpath(f, root), f"{ns}:{prefix}{key}"))
print("literal keys checked", checked, "missing", len(missing))
for m in sorted(set(missing)): print(*m)
