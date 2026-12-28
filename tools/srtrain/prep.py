# raw jpgs -> luma (BT.709, gamma space) uint8 .npy tiles in ../data/y. Panoramas: width 4096, middle band only.
import os, glob, numpy as np
from PIL import Image
Image.MAX_IMAGE_PIXELS = None
root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
src, dst = os.path.join(root, "data", "raw"), os.path.join(root, "data", "y")
os.makedirs(dst, exist_ok=True)

def luma(im):
    a = np.asarray(im.convert("RGB"), dtype=np.float32)
    return np.clip(a[..., 0] * 0.2126 + a[..., 1] * 0.7152 + a[..., 2] * 0.0722 + 0.5, 0, 255).astype(np.uint8)

for p in sorted(glob.glob(os.path.join(src, "*.jpg"))):
    name = os.path.splitext(os.path.basename(p))[0]
    out = os.path.join(dst, name + ".npy")
    if os.path.exists(out): continue
    im = Image.open(p)
    if name.startswith("h_"):
        w, h = im.size
        if w > 4096: im = im.resize((4096, 4096 * h // w), Image.LANCZOS)
        w, h = im.size
        im = im.crop((0, h // 4, w, h * 3 // 4))
    elif im.size[0] > 4096:
        im = im.resize((4096, 4096 * im.size[1] // im.size[0]), Image.LANCZOS)
    y = luma(im)
    np.save(out, y)
    print(name, y.shape, flush=True)
