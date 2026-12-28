# Regression check outside GTA: the photo holdout the original training used (Windows Spotlight wallpaper crop)
import sys, math, numpy as np, torch, torch.nn.functional as F
from PIL import Image
sys.argv = [sys.argv[0], "0", "x"]
exec(open("train_gta.py").read().split("if __name__")[0])
im = Image.open("C:/Windows/Web/Wallpaper/Spotlight/img14.jpg").convert("RGB").crop((0, 120, 3840, 2280))
a = np.asarray(im, np.float32) / 255
y = torch.from_numpy(a[..., 0] * 0.2126 + a[..., 1] * 0.7152 + a[..., 2] * 0.0722)[None, None][:, :, 600:1400, 1000:2600]
l = torch.round(F.avg_pool2d(y, 2) * 255) / 255
print(f"catmull-rom photo holdout {-10 * math.log10(F.mse_loss(up_cr(l).clamp(0, 1), y).item()):.2f} dB")
for tag, p in [("shipped", "../final_d8m4b.pt"), ("gta g1", "net_g1.pt"), ("gta g2", "net_g2.pt"), ("gta g3", "net_g3.pt")]:
    m = Net(8, 4); m.load_state_dict(torch.load(p, map_location="cpu"))
    with torch.no_grad(): o = m(l).clamp(0, 1)
    print(f"{tag} photo holdout {-10 * math.log10(F.mse_loss(o, y).item()):.2f} dB")
