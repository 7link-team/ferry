"""Synthesize well-formed JSON bodies for catalog operations from their Rust struct definitions.

Usage: python -I synth_bodies.py <catalog json> <out json>
Output: {"METHOD /path": body, ...}. Strings -> "acl", integers -> 0, bool -> false,
Vec -> [], Option -> null, Id -> "0", maps/Value -> {}, nested known structs -> recursed.
Only used to get past JSON extraction so the permission check is what decides the status.
"""
import json, re, sys

catalog = json.load(open(sys.argv[1], encoding="utf8"))
struct_re = re.compile(r"(?:pub(?:\([a-z]+\))?\s+)?struct\s+(\w+)\s*\{(.*?)\n\}", re.S)
field_re = re.compile(r"^\s*(?:pub(?:\([a-z]+\))?\s+)?(r#)?(\w+)\s*:\s*(.+?),?\s*$")

def clean(body):
    out, depth, cur = [], 0, ""
    body = re.sub(r"///.*", "", body)
    body = re.sub(r"#\[[^\]]*\]", "", body)
    for ch in body:
        if ch in "<([{": depth += 1
        if ch in ">)]}": depth -= 1
        if ch == "," and depth == 0:
            out.append(cur); cur = ""
        else:
            cur += ch
    if cur.strip(): out.append(cur)
    return [f.strip() for f in out if f.strip()]

def value(ty, structs, seen):
    ty = ty.strip()
    if ty.startswith("Option<"): return None
    if ty.startswith(("Vec<", "HashSet<", "BTreeSet<")): return []
    if ty.startswith(("HashMap<", "BTreeMap<", "serde_json::Map", "Map<")) or ty in ("Value", "serde_json::Value"): return {}
    if ty in ("String", "&str", "str") or ty.endswith("String"): return "acl"
    if ty == "bool": return False
    if re.fullmatch(r"[iu](8|16|32|64|size)|f(32|64)", ty): return 0
    if ty.endswith("Id") or ty == "Id": return "0"
    name = ty.split("::")[-1]
    if name in structs and name not in seen:
        return fill(structs[name], structs, seen | {name})
    return "acl"

def fill(fields, structs, seen):
    obj = {}
    for f in fields:
        if f.startswith("#") or f.startswith("..."): continue
        m = re.match(r"(?:pub(?:\([a-z]+\))?\s+)?(?:r#)?(\w+)\s*:\s*(.+)$", f, re.S)
        if not m: continue
        obj[m.group(1)] = value(re.sub(r"\s+", " ", m.group(2)), structs, seen)
    return obj

out = {}
for op in catalog:
    structs = {}
    for d in op.get("definitions") or []:
        for m in struct_re.finditer(d + "\n"):
            structs[m.group(1)] = clean(m.group(2))
    sig = op.get("signature", "")
    j = re.search(r"Json\((?:mut\s+)?\w+\):\s*Json<([\w:]+)>", sig)
    if j and j.group(1).split("::")[-1] in structs:
        out[f"{op['method']} {op['path']}"] = fill(structs[j.group(1).split('::')[-1]], structs, {j.group(1)})
json.dump(out, open(sys.argv[2], "w", encoding="utf8"), indent=1, ensure_ascii=False)
print(len(out), "bodies")
