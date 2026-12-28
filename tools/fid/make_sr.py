# Held-out upscaler test inputs from the user's GTA clips (not used in training: 193815, 193816).
# Truth = the captured 1080p frame. Input = that frame taken down to 960x540 the way the real chain does it (the PS5 resamples
# its 1440p render to 1080p, a 0.75 step: here 1080 -> 720 -> 540, bicubic), back to YUY2 with co-sited 4:2:2 chroma and
# card-like noise. Writes <out>/h<clip>_<i>.yuv (960x540 YUY2) and <out>/h<clip>_<i>_truth.npy (1080p RGB float32, BT.709
# from the original YUY2 with Catmull-Rom chroma, i.e. what the app shows at 1:1) plus <out>/time.yuv (a 1080p frame).
# usage: make_sr.py <out dir> [step=4]
import sys, os, numpy as np
from PIL import Image

out = sys.argv[1]; step = int(sys.argv[2]) if len(sys.argv) > 2 else 4
W, H = 1920, 1080
clips = os.path.expandvars(r"%APPDATA%\Nitid\clips")
rng = np.random.default_rng(7)

def to_rgb(yuy):  # YUY2 -> RGB float, chroma Catmull-Rom co-sited (the app's new default)
    y = (yuy[:, 0::2].astype(np.float64) - 16) / 219
    u = (yuy[:, 1::4].astype(np.float64) - 128) / 224; v = (yuy[:, 3::4].astype(np.float64) - 128) / 224
    def up(c):
        p = np.pad(c, ((0, 0), (1, 2)), mode="edge")
        odd = (9 * (p[:, 1:-2] + p[:, 2:-1]) - (p[:, 0:-3] + p[:, 3:])) / 16
        r = np.empty((c.shape[0], c.shape[1] * 2)); r[:, 0::2] = c; r[:, 1::2] = odd; return r
    cb, cr = up(u), up(v)
    return np.clip(np.stack([y + 1.5748 * cr, y - 0.1873 * cb - 0.4681 * cr, y + 1.8556 * cb], -1), 0, 1)

def to_yuy(rgb):
    R, G, B = rgb[..., 0], rgb[..., 1], rgb[..., 2]
    Y = 0.2126 * R + 0.7152 * G + 0.0722 * B; Cb = (B - Y) / 1.8556; Cr = (R - Y) / 1.5748
    def dec(c):
        p = np.pad(c, ((0, 0), (1, 1)), mode="edge"); return (p[:, 0:-2:2] + 2 * p[:, 1:-1:2] + p[:, 2::2]) / 4
    h, w = Y.shape
    f = np.zeros((h, w * 2))
    f[:, 0::2] = 16 + 219 * Y; f[:, 1::4] = 128 + 224 * dec(Cb); f[:, 3::4] = 128 + 224 * dec(Cr)
    # card noise: about half the samples off by 1, a few by 2..3
    noise = rng.choice([0, 1, -1, 2, -2, 3, -3], size=f.shape, p=[.52, .2, .2, .03, .03, .01, .01])
    return np.clip(np.round(f) + noise, 0, 255).astype(np.uint8)

def resize(rgb, w, h):
    return np.stack([np.asarray(Image.fromarray(rgb[..., c].astype(np.float32), "F").resize((w, h), Image.BICUBIC)) for c in range(3)], -1).astype(np.float64)

for clip in ("193815", "193816"):
    a = np.memmap(os.path.join(clips, f"clip_20261120_{clip}.yuv"), np.uint8, "r").reshape(-1, H, W * 2)
    for i in range(0, a.shape[0], step):
        f = np.asarray(a[i])
        rgb = to_rgb(f)
        np.save(os.path.join(out, f"h{clip}_{i:02d}_truth.npy"), rgb.astype(np.float32))
        lo = np.clip(resize(resize(rgb, 1280, 720), 960, 540), 0, 1)
        to_yuy(lo).tofile(os.path.join(out, f"h{clip}_{i:02d}.yuv"))
    if clip == "193815": np.asarray(a[0]).tofile(os.path.join(out, "time.yuv"))
print("ok")
