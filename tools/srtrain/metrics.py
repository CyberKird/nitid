# PSNR (RGB, 8-bit) and SSIM (BT.709 luma, Gaussian 11x11 sigma 1.5) of every <name>_<scaler>.png against <name>_gt.png.
# Usage: metrics.py <dir> <name>[,<name>...]; a 16 px border is ignored (edge handling is not what we compare).
import os, sys, glob, math, numpy as np, torch, torch.nn.functional as F
from PIL import Image

def load(p): return torch.from_numpy(np.asarray(Image.open(p).convert("RGB"), np.float32) / 255).permute(2, 0, 1)[None]
def luma(x): return (x[:, 0:1] * 0.2126 + x[:, 1:2] * 0.7152 + x[:, 2:3] * 0.0722)
g = torch.exp(-(torch.arange(11) - 5.0) ** 2 / (2 * 1.5 ** 2)); g = (g / g.sum())
def blur(x): return F.conv2d(F.conv2d(x, g.view(1, 1, 1, 11)), g.view(1, 1, 11, 1))
def ssim(a, b):
    c1, c2 = 0.01 ** 2, 0.03 ** 2
    ma, mb = blur(a), blur(b)
    va, vb, cv = blur(a * a) - ma ** 2, blur(b * b) - mb ** 2, blur(a * b) - ma * mb
    return (((2 * ma * mb + c1) * (2 * cv + c2)) / ((ma ** 2 + mb ** 2 + c1) * (va + vb + c2))).mean().item()

d, names = sys.argv[1], sys.argv[2].split(",")
B = 16
for n in names:
    gt = load(os.path.join(d, n + "_gt.png"))[..., B:-B, B:-B]
    for p in sorted(glob.glob(os.path.join(d, n + "_*.png"))):
        tag = os.path.basename(p)[len(n) + 1:-4]
        if tag == "gt" or tag.startswith("crop"): continue
        x = load(p)[..., B:-B, B:-B]
        mse = F.mse_loss(x, gt).item()
        print(f"{n:10} {tag:16} PSNR {-10 * math.log10(mse):6.2f}  SSIM {ssim(luma(x), luma(gt)):.4f}", flush=True)
