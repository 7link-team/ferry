"""Mechanically extract acceptance inventories from the Ferry source tree.

Usage: python -I extract_inventory.py <repo root> <output dir>

Writes JSON + Markdown inventories:
  routes.json / interfaces.md   every axum `.route(path, method(handler)...)` outside tests
  menu.json / pages.md          workspace menu items from src/app/nav.ts
  permissions.json              permission keys referenced by routes, catalog and menu
  migrations.json / data.md     migration modules and CREATE TABLE names
  jobs.json                     scheduler builtin task keys and spawned background loops
"""
import json, re, sys, pathlib, collections

root = pathlib.Path(sys.argv[1]).resolve()
out = pathlib.Path(sys.argv[2]).resolve()
out.mkdir(parents=True, exist_ok=True)
server = root / "crates/server/src"

def is_test(p: pathlib.Path) -> bool:
    n = p.name
    return n == "tests.rs" or n.endswith("_tests.rs") or "/tests/" in p.as_posix()

# ---------- routes ----------
route_re = re.compile(r'\.route\(\s*"([^"]+)"\s*,(.*?)\)\s*(?=\n\s*\.(?:route|nest|merge|layer|with_state|fallback|route_layer)|\n\s*;|\n\s*\}|\Z)', re.S)
meth_re = re.compile(r'\b(get|post|put|patch|delete|any|head|options)\s*\(\s*([A-Za-z0-9_:]+)')
routes = []
for f in sorted(server.rglob("*.rs")):
    if is_test(f):
        continue
    text = f.read_text(encoding="utf8")
    # drop #[cfg(test)] modules roughly: cut at first "#[cfg(test)]\nmod"
    m = re.search(r"#\[cfg\(test\)\]\s*\n\s*mod\s+\w+\s*\{", text)
    if m:
        text = text[: m.start()]
    for rm in route_re.finditer(text):
        path, chain = rm.group(1), rm.group(2)
        line = text[: rm.start()].count("\n") + 1
        for mm in meth_re.finditer(chain):
            routes.append({"path": path, "method": mm.group(1).upper(), "handler": mm.group(2),
                           "source": f"{f.relative_to(root).as_posix()}:{line}"})
# de-duplicate identical method+path+handler
seen = set(); uniq = []
for r in routes:
    k = (r["method"], r["path"], r["handler"])
    if k not in seen:
        seen.add(k); uniq.append(r)
routes = uniq

catalog = json.loads((server / "platform_tools_catalog.json").read_text(encoding="utf8"))
cat_index = {}
for c in catalog:
    cat_index[(c["method"], c["path"])] = c

def module_of(path: str) -> str:
    p = path
    for pre in ("/{workspace}", "/api/workspaces/{workspace}", "/api"):
        if p.startswith(pre + "/"):
            p = p[len(pre):]
            break
    seg = [s for s in p.split("/") if s]
    if not seg:
        return "(root)"
    if seg[0] in ("platform", "account", "auth", "runners", "holes", "public", "workspaces"):
        return seg[0] + ("/" + seg[1] if len(seg) > 1 and not seg[1].startswith("{") and seg[0] in ("platform",) else "")
    return seg[0]

for r in routes:
    r["module"] = module_of(r["path"])
    # catalog paths are workspace-relative
    rel = re.sub(r"^(/api/workspaces)?/\{workspace\}", "", r["path"])
    c = cat_index.get((r["method"], rel))
    r["catalog_permission"] = c.get("permission") if c else None
    r["catalog_checks"] = c.get("permission_checks") if c else None
    r["in_catalog"] = bool(c)

(out / "routes.json").write_text(json.dumps(routes, indent=1, ensure_ascii=False), encoding="utf8")

by_mod = collections.defaultdict(list)
for r in routes:
    by_mod[r["module"]].append(r)
lines = ["# Interface inventory", "",
         f"Source: every `.route(...)` registration under `crates/server/src` (tests excluded), extracted by `scripts/extract_inventory.py`. "
         f"Permission columns come from `platform_tools_catalog.json` (workspace-scoped operations only). Total operations: **{len(routes)}**; "
         f"modules: **{len(by_mod)}**; in catalog: **{sum(r['in_catalog'] for r in routes)}**.", "",
         "| Module | Ops | Catalog-mapped | Catalog permission `(none)` |", "| --- | --- | --- | --- |"]
for m in sorted(by_mod):
    rs = by_mod[m]
    lines.append(f"| {m} | {len(rs)} | {sum(r['in_catalog'] for r in rs)} | {sum(1 for r in rs if r['in_catalog'] and not r['catalog_permission'])} |")
lines += ["", "## Operations", "", "| # | Method | Path | Handler | Catalog permission | Source |", "| --- | --- | --- | --- | --- | --- |"]
for i, r in enumerate(sorted(routes, key=lambda r: (r["module"], r["path"], r["method"])), 1):
    perm = r["catalog_permission"] or ("(none)" if r["in_catalog"] else "—")
    lines.append(f"| {i} | {r['method']} | `{r['path']}` | `{r['handler']}` | {perm} | {r['source']} |")
(out / "interfaces.md").write_text("\n".join(lines) + "\n", encoding="utf8")

# ---------- menu ----------
nav = (root / "src/app/nav.ts").read_text(encoding="utf8")
groups = [(m.start(), m.group(1)) for m in re.finditer(r'\n  \{\n    key: "([a-z-]+)"', nav)]
items = []
for ln in nav.splitlines():
    m = re.search(r'\{\s*key:\s*"([a-z0-9-]+)".*?resource:\s*"([a-z0-9-]+)"(.*)$', ln)
    if not m:
        continue
    pos = nav.index(ln)
    g = [name for start, name in groups if start < pos]
    rest = m.group(3)
    perm = re.search(r'permission:\s*"([^"]+)"', rest)
    params = re.search(r'params:\s*\{([^}]*)\}', rest)
    items.append({"group": g[-1] if g else "?", "key": m.group(1), "resource": m.group(2),
                  "permission": perm.group(1) if perm else None,
                  "params": params.group(1).strip() if params else "",
                  "hidden": bool(re.search(r'hidden:\s*true', rest))})
coll = re.search(r'\[\.\.\.\(\[(.*?)\] as const\)', nav, re.S)
if coll:
    for v in re.findall(r'"([a-z-]+)"', coll.group(1)):
        items.append({"group": "collaboration", "key": v, "resource": "work-items", "permission": "collaboration.read",
                      "params": f'view: "{v}"', "hidden": v in ("milestones", "iterations")})
(out / "menu.json").write_text(json.dumps(items, indent=1, ensure_ascii=False), encoding="utf8")
pl = ["# Page and menu inventory", "", f"Source: `src/app/nav.ts` (workspace menu). Items: **{len(items)}**. Platform, account and entry routes are listed from `src/app/router.ts` below.", "",
      "| # | Group | Key | Resource | Params | Permission | Hidden |", "| --- | --- | --- | --- | --- | --- | --- |"]
for i, it in enumerate(items, 1):
    pl.append(f"| {i} | {it['group']} | {it['key']} | {it['resource']} | {it['params'] or '—'} | {it['permission'] or '—'} | {'yes' if it['hidden'] else ''} |")
router = (root / "src/app/router.ts").read_text(encoding="utf8")
pl += ["", "## Router path literals (`src/app/router.ts`)", ""]
for lit in sorted(set(re.findall(r'"(/[a-z0-9/:{}_-]*)"', router))):
    pl.append(f"- `{lit}`")
(out / "pages.md").write_text("\n".join(pl) + "\n", encoding="utf8")

# ---------- permissions ----------
perm_keys = set()
for c in catalog:
    for p in (c.get("permission_checks") or []):
        perm_keys.add(p)
for it in items:
    if it["permission"]:
        perm_keys.add(it["permission"])
for f in server.rglob("*.rs"):
    if is_test(f):
        continue
    for p in re.findall(r'"([a-z][a-z0-9-]*\.(?:read|create|update|delete|run|manage|apply|install|reveal|enroll|terminal|files|probe|sync|send|update_budget|grant|share|export|import|admin))"', f.read_text(encoding="utf8")):
        perm_keys.add(p)
(out / "permissions.json").write_text(json.dumps(sorted(perm_keys), indent=1), encoding="utf8")

# ---------- migrations / tables ----------
tables = collections.OrderedDict()
for f in sorted((server / "migration").glob("*.rs")) + [server / "migration.rs"]:
    if not f.exists():
        continue
    t = f.read_text(encoding="utf8")
    for name in re.findall(r'CREATE TABLE(?: IF NOT EXISTS)?\s+"?([a-z_0-9]+)', t, re.I):
        tables.setdefault(name, f.relative_to(root).as_posix())
    for name in re.findall(r'(?:create_table|table)\(\s*"([a-z_0-9]+)"', t):
        tables.setdefault(name, f.relative_to(root).as_posix())
migs = sorted(p.name for p in (server / "migration").glob("*.rs"))
(out / "migrations.json").write_text(json.dumps({"modules": migs, "tables": tables}, indent=1), encoding="utf8")
dl = ["# Data inventory", "", f"Source: `crates/server/src/migration/*.rs` and `migration.rs`. Migration modules: **{len(migs)}**. Tables found by `CREATE TABLE` / builder name: **{len(tables)}**.", "",
      "| # | Table | Defined in |", "| --- | --- | --- |"]
for i, (k, v) in enumerate(tables.items(), 1):
    dl.append(f"| {i} | `{k}` | {v} |")
(out / "data.md").write_text("\n".join(dl) + "\n", encoding="utf8")

# ---------- jobs ----------
jobs = []
for f in server.rglob("*.rs"):
    if is_test(f):
        continue
    t = f.read_text(encoding="utf8")
    for m in re.finditer(r'tokio::spawn\(', t):
        jobs.append({"kind": "spawn", "source": f"{f.relative_to(root).as_posix()}:{t[:m.start()].count(chr(10))+1}"})
sched = server / "scheduler"
builtin = set()
if sched.exists():
    for f in sched.rglob("*.rs"):
        builtin |= set(re.findall(r'key:\s*"([a-z0-9_.-]+)"', f.read_text(encoding="utf8")))
(out / "jobs.json").write_text(json.dumps({"builtin_tasks": sorted(builtin), "spawn_sites": jobs}, indent=1), encoding="utf8")

print(json.dumps({"routes": len(routes), "modules": len(by_mod), "catalog_mapped": sum(r["in_catalog"] for r in routes),
                  "menu_items": len(items), "permissions": len(perm_keys), "migrations": len(migs), "tables": len(tables),
                  "builtin_tasks": len(builtin), "spawn_sites": len(jobs)}))
