# Scores the --fidtest sr outputs against the held-out truth (tools/fid/make_sr.py): luma PSNR, fine-detail PSNR (the band
# above a 5x5 Gaussian, where invented texture or lost detail shows), detail ratio (Laplacian variance vs the truth on
# textured pixels: below 1 = softer, above 1 = more texture than the truth) and writes crop sheets:
# crops_<name>.png rows = truth, then each scaler, columns = the boxes given.
# usage: analyze_sr.py <dir> <scaler,...> [name:box;box ...]
import sys, os, glob, numpy as np
from PIL import Image, ImageDraw

d = sys.argv[1]; scalers = sys.argv[2].split(",")
W, H = 1920, 1080
L = np.array([.2126, .7152, .0722])

def blur(x):
    k = np.array([1, 4, 6, 4, 1], np.float64) / 16
    p = np.pad(x, ((0, 0), (2, 2)), mode="edge"); x = sum(k[i] * p[:, i:i + W] for i in range(5))
    p = np.pad(x, ((2, 2), (0, 0)), mode="edge"); return sum(k[i] * p[i:i + H] for i in range(5))

def lap(x):
    return 4 * x[1:-1, 1:-1] - x[:-2, 1:-1] - x[2:, 1:-1] - x[1:-1, :-2] - x[1:-1, 2:]

def psnr(a, b):
    s = np.s_[16:-16, 16:-16]; return -10 * np.log10(((a[s] - b[s]) ** 2).mean())

names = sorted({os.path.basename(p)[:-10] for p in glob.glob(os.path.join(d, "h*_truth.npy"))})
res = {s: [] for s in scalers}
for n in names:
    t = np.load(os.path.join(d, n + "_truth.npy")).astype(np.float64)
    ty = t @ L; th = ty - blur(ty); lt = lap(ty); m = np.abs(lt) > 4 / 255
    for s in scalers:
        o = np.fromfile(os.path.join(d, f"{n}_{s}.rgba"), np.uint8).reshape(H, W, 4)[..., :3].astype(np.float64) / 255
        oy = o @ L
        lo = lap(oy)
        res[s].append((psnr(oy, ty), psnr(oy - blur(oy), th), lo[m].var() / lt[m].var(), psnr(o, t)))
print(f"{len(names)} held-out frames (960x540 -> 1920x1080, truth = captured 1080p)")
for s in scalers:
    a = np.array(res[s]).mean(0)
    print(f"  {s:16s} luma PSNR {a[0]:.3f} dB   fine detail {a[1]:.3f} dB   detail ratio {a[2]:.3f}   RGB PSNR {a[3]:.3f} dB")

for arg in sys.argv[3:]:
    n, boxes = arg.split(":")
    boxes = [tuple(map(int, b.split(","))) for b in boxes.split(";")]
    t = np.load(os.path.join(d, n + "_truth.npy"))
    rows = [("truth", t)] + [(s, np.fromfile(os.path.join(d, f"{n}_{s}.rgba"), np.uint8).reshape(H, W, 4)[..., :3].astype(np.float32) / 255) for s in scalers]
    z = 3
    tiles = []
    for lab, im in rows:
        row = np.concatenate([np.pad(np.clip(im[y:y + h, x:x + w] * 255 + .5, 0, 255).astype(np.uint8).repeat(z, 0).repeat(z, 1), ((0, 4), (0, 4), (0, 0))) for x, y, w, h in boxes], 1)
        img = Image.fromarray(row); ImageDraw.Draw(img).text((6, 4), lab, fill=(255, 255, 0))
        tiles.append(np.asarray(img))
    Image.fromarray(np.concatenate(tiles, 0)).save(os.path.join(d, f"crops_{n}.png"))
