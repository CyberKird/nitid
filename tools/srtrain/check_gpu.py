# Compare the app's cnn output luma with the PyTorch net run on the same frame's luma (correctness of the HLSL port).
# Usage: check_gpu.py <net.pt> <frames dir> <name>
import sys, os, numpy as np, torch
from PIL import Image
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
sys.argv, args = sys.argv[:1] + ["8", "4", "1", "x"], sys.argv[1:]
import train
sd = torch.load(args[0], map_location="cpu")
D = sd["first.weight"].shape[0]; M = len([k for k in sd if k.startswith("mid.") and k.endswith(".weight")])
net = train.Net(D, M); net.load_state_dict(sd); net.eval()
raw = np.fromfile(os.path.join(args[1], args[2] + ".yuv"), np.uint8).reshape(1080, 1920, 2)
y = np.clip((raw[..., 0].astype(np.float32) - 16) / 219, 0, 1)   # the app's luma, before chroma (equal to dot(RGB, L) when unclipped)
with torch.no_grad():
    t = torch.from_numpy(y)[None, None]
    out = net(t)[0, 0].clamp(0, 1).numpy()
    base = train.up_cr(t)[0, 0].clamp(0, 1).numpy()
def L(p): a = np.asarray(Image.open(p).convert("RGB"), np.float32) / 255; return a[..., 0] * .2126 + a[..., 1] * .7152 + a[..., 2] * .0722
g = L(os.path.join(args[1], args[2] + "_cnn.png")); b = L(os.path.join(args[1], args[2] + "_bicubic.png"))
s = np.s_[8:-8, 8:-8]
print("gpu cnn vs torch cnn: mean abs %.5f, p99 %.5f" % (np.abs(g - out)[s].mean(), np.percentile(np.abs(g - out)[s], 99)))
print("gpu bicubic vs torch CR: mean abs %.5f, p99 %.5f" % (np.abs(b - base)[s].mean(), np.percentile(np.abs(b - base)[s], 99)))
print("detail added: torch %.5f gpu %.5f (mean abs vs bicubic)" % (np.abs(out - base)[s].mean(), np.abs(g - b)[s].mean()))
