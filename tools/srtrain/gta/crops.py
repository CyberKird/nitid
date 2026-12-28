# Side-by-side crops on a held-out GTA frame: truth 1080p | Catmull-Rom | shipped net | candidates (all from its 540p downscale)
import sys, numpy as np, torch, torch.nn.functional as F
from PIL import Image
TAGS = sys.argv[1:]; sys.argv = [sys.argv[0], "0", "x"]
exec(open("train_gta.py").read().split("if __name__")[0])
a = np.load("y_20261120_193815.npy")[12].astype(np.float32) / 255
hy = torch.from_numpy(a)[None, None]; hl = torch.round(F.avg_pool2d(hy, 2) * 255) / 255
outs = [("truth", hy), ("catmull-rom", up_cr(hl))]
for tag, path in [("shipped", "../final_d8m4b.pt")] + [(t, f"net_{t}.pt") for t in TAGS]:
    n = Net(8, 4); n.load_state_dict(torch.load(path, map_location="cpu"))
    with torch.no_grad(): outs.append((tag, n(hl)))
for i, (y0, x0) in enumerate([(560, 760), (300, 1200), (700, 200), (820, 930)]):
    S = 120 if i == 3 else 320
    row = np.concatenate([o[0, 0, y0:y0 + S, x0:x0 + S].clamp(0, 1).numpy() for _, o in outs], 1)
    Image.fromarray((row * 255).round().astype(np.uint8)).resize((row.shape[1] * (5 if i == 3 else 2), 600 if i == 3 else 640), Image.NEAREST).save(f"crop{i}.png")
print(" | ".join(t for t, _ in outs))
