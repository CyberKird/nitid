# GTA 6 luma frames from the user's F9 clips (YUY2 1920x1080, BT.709 limited) -> full-range uint8 luma .npy
import sys, glob, os, numpy as np
src = os.path.expandvars(r"%APPDATA%\Nitid\clips")
for p in sorted(glob.glob(os.path.join(src, "clip_*.yuv"))):
    a = np.fromfile(p, np.uint8).reshape(-1, 1080, 1920 * 2)
    y = a[:, :, 0::2].astype(np.float32)
    y = np.clip((y - 16) * 255 / 219, 0, 255).round().astype(np.uint8)
    name = os.path.basename(p)[5:-4]
    np.save(f"y_{name}.npy", y)
    print(name, y.shape)
