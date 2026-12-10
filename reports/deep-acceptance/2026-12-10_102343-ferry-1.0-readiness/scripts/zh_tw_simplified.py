"""Count zh-TW strings that contain simplified-only characters (frontend + server). Usage: python -I zh_tw_simplified.py <repo>"""
import json, glob, os, sys, collections
SIMP = set("跃数库连时间务节设为个这发运关请错误册项览报统计储实现们对从过还进动应网络页编辑删选择输导级条规则测试态读写环执载认证账码视图标签")
L = ["en-US", "zh-CN", "zh-TW", "ja-JP", "ko-KR", "ms-MY"]
root = sys.argv[1]
def fl(d, pre=""):
    for k, v in d.items():
        if isinstance(v, dict): yield from fl(v, pre + k + ".")
        else: yield pre + k, v
c = collections.Counter(); ex = {}
def hit(name, k, v):
    if isinstance(v, str) and any(ch in SIMP for ch in v):
        c[name] += 1; ex.setdefault(name, []).append((k, v[:50]))
for p in glob.glob(os.path.join(root, "src/shared/i18n/locales/*.json")):
    n = os.path.basename(p); d = json.load(open(p, encoding="utf-8")); vals = list(d.values())
    if vals and all(isinstance(v, list) and len(v) == 6 for v in vals):
        for k, v in d.items(): hit(n, k, v[2])
    elif n == "insight-domain.json":
        for k, v in d.items(): hit(n, k, v[1])
    elif "zh-TW" in d and isinstance(d["zh-TW"], dict):
        for k, v in fl(d["zh-TW"]): hit(n, k, v)
    elif n == "zh-TW.json":
        for k, v in fl(d): hit(n, k, v)
for p in glob.glob(os.path.join(root, "crates/server/src/i18n/*zh-TW.json")):
    for k, v in fl(json.load(open(p, encoding="utf-8"))): hit("server:" + os.path.basename(p), k, v)
print("total", sum(c.values()))
for k, v in c.most_common(): print(k, v, ex[k][:3])
