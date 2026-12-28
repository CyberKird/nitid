# Train a small FSRCNN-style x2 luma upscaler (own weights, CC0 training data). Usage: train.py <d> <m> <iters> <tag>
# Net: conv5x5 1->d, m x (conv3x3 d->d), residual from the first layer, conv3x3 d->4, depth-to-space, + Catmull-Rom 2x of the input.
# PReLU after every conv but the last. Replicate padding everywhere (the shader clamps its loads).
import os, sys, glob, math, random, time, numpy as np, torch, torch.nn as nn, torch.nn.functional as F
from PIL import Image, ImageDraw, ImageFont

root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
torch.set_num_threads(int(os.environ.get("NT", "6")))
D, M, ITERS, TAG = int(sys.argv[1]), int(sys.argv[2]), int(sys.argv[3]), sys.argv[4]
P = 48  # LR patch

def cr_kernels():
    # Catmull-Rom taps for 2x with pixel centres: even outputs f=0.75 (taps i-2..i+1), odd outputs f=0.25 (taps i-1..i+2)
    def w(f): return [f*(-0.5+f*(1-0.5*f)), 1+f*f*(-2.5+1.5*f), f*(0.5+f*(2-1.5*f)), f*f*(-0.5+0.5*f)]
    k = torch.zeros(2, 5)
    k[0, 0:4] = torch.tensor(w(0.75)); k[1, 1:5] = torch.tensor(w(0.25))
    return k

CR = cr_kernels()

def up_cr(x):  # x: N,1,H,W -> N,1,2H,2W, kernel centred: output 2i+s uses LR i-2+s..i+1+s (as 5-tap with index offset -2)
    n, _, h, w = x.shape
    xp = F.pad(x, (2, 2, 0, 0), mode="replicate")
    r = F.conv2d(xp, CR.view(2, 1, 1, 5))                      # N,2,H,W (phase in x)
    r = r.permute(0, 2, 3, 1).reshape(n, 1, h, w * 2)
    rp = F.pad(r, (0, 0, 2, 2), mode="replicate")
    c = F.conv2d(rp, CR.view(2, 1, 5, 1))                      # N,2,H,2W (phase in y)
    return torch.stack([c[:, 0], c[:, 1]], 2).reshape(n, 1, h * 2, w * 2)

class Net(nn.Module):
    def __init__(s, d, m):
        super().__init__()
        s.first = nn.Conv2d(1, d, 5, padding=2, padding_mode="replicate"); s.a0 = nn.PReLU(d, 0.1)
        s.mid = nn.ModuleList([nn.Conv2d(d, d, 3, padding=1, padding_mode="replicate") for _ in range(m)])
        s.acts = nn.ModuleList([nn.PReLU(d, 0.1) for _ in range(m)])
        s.last = nn.Conv2d(d, 4, 3, padding=1, padding_mode="replicate")
        nn.init.zeros_(s.last.weight); nn.init.zeros_(s.last.bias)
    def forward(s, x):
        f0 = s.a0(s.first(x)); f = f0
        for c, a in zip(s.mid, s.acts): f = a(c(f))
        r = F.pixel_shuffle(s.last(f + f0), 2)
        return up_cr(x) + r

def load_data():
    ims = [np.load(p) for p in sorted(glob.glob(os.path.join(root, "data", "y", "*.npy")))]
    ims += text_images(40)
    return ims

def text_images(n):
    rnd = random.Random(7)
    fonts = [f for f in ["arial.ttf", "arialbd.ttf", "bahnschrift.ttf", "calibri.ttf", "segoeui.ttf", "segoeuib.ttf", "consola.ttf", "verdana.ttf", "tahoma.ttf", "impact.ttf"] if os.path.exists("C:/Windows/Fonts/" + f)]
    words = "WANTED MISSION PASSED $ 1,250 Vice Beach Leonida Ammo 120/240 Speed 87 MPH Health Armor Map Waypoint Press X to enter Lucia Jason Phone 23:45 Radio".split()
    base = [np.load(p) for p in sorted(glob.glob(os.path.join(root, "data", "y", "h_*.npy")))[:10]]
    out = []
    for i in range(n):
        b = base[i % len(base)]; y0, x0 = rnd.randrange(b.shape[0] - 768), rnd.randrange(b.shape[1] - 768)
        im = Image.fromarray(b[y0:y0 + 768, x0:x0 + 768].copy())
        dr = ImageDraw.Draw(im)
        for _ in range(rnd.randint(6, 14)):
            f = ImageFont.truetype("C:/Windows/Fonts/" + rnd.choice(fonts), rnd.randint(14, 90))
            t = " ".join(rnd.choice(words) for _ in range(rnd.randint(1, 4)))
            v = rnd.choice([0, 255, rnd.randint(0, 255)])
            xy = (rnd.randint(-50, 700), rnd.randint(-20, 740))
            if rnd.random() < 0.5: dr.text((xy[0] + 2, xy[1] + 2), t, font=f, fill=255 - v)
            dr.text(xy, t, font=f, fill=v)
        out.append(np.asarray(im, dtype=np.uint8))
    return out

def degrade(hr):  # hr N,1,2P,2P in 0..1 -> lr N,1,P,P, 8-bit
    k = random.random()
    if k < 0.35: lr = F.avg_pool2d(hr, 2)
    elif k < 0.75: lr = F.interpolate(hr, scale_factor=0.5, mode="bicubic", antialias=True, align_corners=False)
    else: lr = F.interpolate(hr, scale_factor=0.5, mode="bilinear", antialias=True, align_corners=False)
    return torch.round(lr.clamp(0, 1) * 255) / 255

def batch(ims, n):
    out = np.empty((n, 1, 2 * P, 2 * P), np.float32)
    for i in range(n):
        im = ims[random.randrange(len(ims))]
        y, x = random.randrange(im.shape[0] - 2 * P), random.randrange(im.shape[1] - 2 * P)
        t = im[y:y + 2 * P, x:x + 2 * P]
        if random.random() < 0.5: t = t[:, ::-1]
        t = np.rot90(t, random.randrange(4))
        out[i, 0] = t / 255.0
    return torch.from_numpy(out)

def holdout():
    im = Image.open("C:/Windows/Web/Wallpaper/Spotlight/img14.jpg").convert("RGB").crop((0, 120, 3840, 2280))
    a = np.asarray(im, np.float32) / 255
    y = torch.from_numpy(a[..., 0] * 0.2126 + a[..., 1] * 0.7152 + a[..., 2] * 0.0722)[None, None]
    y = y[:, :, 600:1400, 1000:2600]
    return y, torch.round(F.avg_pool2d(y, 2) * 255) / 255

def psnr(a, b): return -10 * math.log10(F.mse_loss(a.clamp(0, 1), b).item())

if __name__ == "__main__":
    random.seed(0); torch.manual_seed(0)
    ims = load_data(); hy, hl = holdout()
    net = Net(D, M)
    print(f"params {sum(p.numel() for p in net.parameters())}, base CR {psnr(up_cr(hl), hy):.2f} dB", flush=True)
    opt = torch.optim.Adam(net.parameters(), 1e-3)
    sched = torch.optim.lr_scheduler.OneCycleLR(opt, 1e-3, total_steps=ITERS, pct_start=0.05)
    t0 = time.time(); run = 0
    for it in range(1, ITERS + 1):
        hr = batch(ims, 32); lr = degrade(hr)
        loss = torch.sqrt((net(lr) - hr) ** 2 + 1e-6).mean()
        opt.zero_grad(); loss.backward()
        if not torch.isfinite(loss): sched.step(); continue
        torch.nn.utils.clip_grad_norm_(net.parameters(), 0.5); opt.step(); sched.step()
        run = 0.98 * run + 0.02 * loss.item()
        if it % 1000 == 0 or it == ITERS:
            with torch.no_grad(): p = psnr(net(hl), hy)
            print(f"{it} loss {run:.5f} holdout {p:.2f} dB  {time.time() - t0:.0f} s", flush=True)
            torch.save(net.state_dict(), os.path.join(root, f"net_{TAG}.pt"))
