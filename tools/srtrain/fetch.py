# Download CC0 training images from Poly Haven (tonemapped HDRI panoramas + 4k diffuse textures) into ../data/raw
import json, os, random, sys, urllib.request, concurrent.futures as cf

root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
out = os.path.join(root, "data", "raw"); os.makedirs(out, exist_ok=True)
UA = {"User-Agent": "srtrain-research"}

def get(url):
    return urllib.request.urlopen(urllib.request.Request(url, headers=UA), timeout=120).read()

random.seed(1)
jobs = []
hdris = json.loads(get("https://api.polyhaven.com/assets?t=hdris"))
pick = [k for k, v in hdris.items() if set(v.get("categories", [])) & {"urban", "outdoor", "nature", "sunrise-sunset", "skies"}]
random.shuffle(pick)
for k in pick[:int(sys.argv[1]) if len(sys.argv) > 1 else 45]:
    jobs.append((f"h_{k}.jpg", lambda k=k: json.loads(get(f"https://api.polyhaven.com/files/{k}"))["tonemapped"]["url"]))
tex = json.loads(get("https://api.polyhaven.com/assets?t=textures"))
tk = list(tex); random.shuffle(tk)
for k in tk[:int(sys.argv[2]) if len(sys.argv) > 2 else 35]:
    def u(k=k):
        f = json.loads(get(f"https://api.polyhaven.com/files/{k}"))
        d = f.get("Diffuse") or f.get("diffuse") or next(iter(v for n, v in f.items() if "diff" in n.lower()))
        return d["4k"]["jpg"]["url"]
    jobs.append((f"t_{k}.jpg", u))

def run(j):
    name, url = j
    p = os.path.join(out, name)
    if os.path.exists(p): return name + " cached"
    try:
        data = get(url())
        open(p, "wb").write(data)
        return f"{name} {len(data) >> 10} KB"
    except Exception as e:
        return f"{name} FAIL {e}"

with cf.ThreadPoolExecutor(6) as ex:
    for r in ex.map(run, jobs): print(r, flush=True)
