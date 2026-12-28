# Scores the --fidtest chroma outputs. Synthetic frame: RGB and chroma (Cb/Cr) PSNR against the 4:4:4 truth, and how much
# the chroma overshoots the truth's local range (colour fringes). GTA frames: chroma edge energy (no truth). Writes
# side-by-side crops (4x nearest zoom): crop_<name>_<i>.png = [truth |] bilinear | Catmull-Rom.
# usage: analyze_chroma.py <dir> <name>:<x,y,w,h>[;<x,y,w,h>...] ...
import sys, os, numpy as np
from PIL import Image

d = sys.argv[1]
W, H = 1920, 1080

def rgb10(p):
    a = np.fromfile(p, np.uint32).reshape(H, W)
    return np.stack([(a & 1023), (a >> 10) & 1023, (a >> 20) & 1023], -1).astype(np.float64) / 1023

def ycc(x):
    y = x[..., 0] * .2126 + x[..., 1] * .7152 + x[..., 2] * .0722
    return y, (x[..., 2] - y) / 1.8556, (x[..., 0] - y) / 1.5748

def psnr(a, b):
    s = np.s_[8:-8, 8:-8]
    return -10 * np.log10(((a[s] - b[s]) ** 2).mean())

def overshoot(c, t):
    # chroma outside the truth's 3x3 range, in 8-bit chroma code values (224 steps)
    p = np.pad(t, 1, mode="edge")
    stack = np.stack([p[1 + dy:H + 1 + dy, 1 + dx:W + 1 + dx] for dy in (-1, 0, 1) for dx in (-1, 0, 1)])
    lo, hi = stack.min(0), stack.max(0)
    o = np.maximum(c - hi, 0) + np.maximum(lo - c, 0)
    return (o * 224).mean(), (o * 224 > 2).mean()

def edge(c):
    return np.abs(np.diff(c, axis=1)).mean() * 224

for arg in sys.argv[2:]:
    name, boxes = arg.split(":")
    c0, c1 = rgb10(os.path.join(d, name + "_c0.rgb10")), rgb10(os.path.join(d, name + "_c1.rgb10"))
    tp = os.path.join(d, name + "_truth.rgb")
    truth = np.fromfile(tp, np.uint8).reshape(H, W, 3).astype(np.float64) / 255 if os.path.exists(tp) else None
    if truth is not None:
        _, tb, tr = ycc(truth)
        for k, c in (("bilinear", c0), ("Catmull-Rom", c1)):
            _, cb, cr = ycc(c)
            ob, fb = overshoot(cb, tb); orr, fr = overshoot(cr, tr)
            print(f"{name} {k:12s} RGB PSNR {psnr(c, truth):.2f} dB  Cb {psnr(cb, tb):.2f} dB  Cr {psnr(cr, tr):.2f} dB  "
                  f"overshoot mean {(ob + orr) / 2:.3f} codes, pixels >2 codes {(fb + fr) / 2 * 100:.2f}%")
    else:
        for k, c in (("bilinear", c0), ("Catmull-Rom", c1)):
            _, cb, cr = ycc(c)
            print(f"{name} {k:12s} chroma edge energy Cb {edge(cb):.3f} Cr {edge(cr):.3f}")
        _, b0, r0 = ycc(c0); _, b1, r1 = ycc(c1)
        print(f"{name} max chroma change bilinear -> Catmull-Rom: {max(np.abs(b1 - b0).max(), np.abs(r1 - r0).max()) * 224:.1f} codes, "
              f"mean {(np.abs(b1 - b0).mean() + np.abs(r1 - r0).mean()) / 2 * 224:.3f}")
    for i, box in enumerate(boxes.split(";")):
        x, y, w, h = map(int, box.split(","))
        tiles = ([truth] if truth is not None else []) + [c0, c1]
        row = np.concatenate([np.clip(t[y:y + h, x:x + w] * 255 + .5, 0, 255).astype(np.uint8).repeat(4, 0).repeat(4, 1) for t in tiles], 1)
        Image.fromarray(row).save(os.path.join(d, f"crop_{name}_{i}.png"))
