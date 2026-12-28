# Fine-tune the shipped AI 2x upscaler (final_d8m4b) on GTA 6 frames from the user's capture card.
# Self-supervised: the 1080p frames are the targets, their 2x downscales the inputs (the net then runs 1080p -> 4K live).
# Mixed with the original photo set so it keeps working outside GTA. Held out: clips 193815/193816 (another scene).
# usage: train_gta.py <iters> <tag> [gta_share=0.7] [hf_weight=0]
import os, sys, glob, math, random, time, numpy as np, torch, torch.nn as nn, torch.nn.functional as F

here = os.path.dirname(os.path.abspath(__file__)); base = os.path.dirname(here)
torch.set_num_threads(int(os.environ.get("NT", "8")))
ITERS, TAG = int(sys.argv[1]), sys.argv[2]
SHARE = float(sys.argv[3]) if len(sys.argv) > 3 else 0.7
HF = float(sys.argv[4]) if len(sys.argv) > 4 else 0.0
P = 48
HOLD = ("20261120_193815", "20261120_193816")


def cr_kernels():
    def w(f): return [f*(-0.5+f*(1-0.5*f)), 1+f*f*(-2.5+1.5*f), f*(0.5+f*(2-1.5*f)), f*f*(-0.5+0.5*f)]
    k = torch.zeros(2, 5); k[0, 0:4] = torch.tensor(w(0.75)); k[1, 1:5] = torch.tensor(w(0.25)); return k
CR = cr_kernels()


def up_cr(x):
    n, _, h, w = x.shape
    xp = F.pad(x, (2, 2, 0, 0), mode="replicate")
    r = F.conv2d(xp, CR.view(2, 1, 1, 5)).permute(0, 2, 3, 1).reshape(n, 1, h, w * 2)
    c = F.conv2d(F.pad(r, (0, 0, 2, 2), mode="replicate"), CR.view(2, 1, 5, 1))
    return torch.stack([c[:, 0], c[:, 1]], 2).reshape(n, 1, h * 2, w * 2)


class Net(nn.Module):
    def __init__(s, d, m):
        super().__init__()
        s.first = nn.Conv2d(1, d, 5, padding=2, padding_mode="replicate"); s.a0 = nn.PReLU(d, 0.1)
        s.mid = nn.ModuleList([nn.Conv2d(d, d, 3, padding=1, padding_mode="replicate") for _ in range(m)])
        s.acts = nn.ModuleList([nn.PReLU(d, 0.1) for _ in range(m)])
        s.last = nn.Conv2d(d, 4, 3, padding=1, padding_mode="replicate")
    def forward(s, x):
        f0 = s.a0(s.first(x)); f = f0
        for c, a in zip(s.mid, s.acts): f = a(c(f))
        return up_cr(x) + F.pixel_shuffle(s.last(f + f0), 2)


def degrade(hr):
    k = random.random()
    if k < 0.35: lr = F.avg_pool2d(hr, 2)
    elif k < 0.75: lr = F.interpolate(hr, scale_factor=0.5, mode="bicubic", antialias=True, align_corners=False)
    else: lr = F.interpolate(hr, scale_factor=0.5, mode="bilinear", antialias=True, align_corners=False)
    return torch.round(lr.clamp(0, 1) * 255) / 255


def patch(im):
    y, x = random.randrange(im.shape[0] - 2 * P), random.randrange(im.shape[1] - 2 * P)
    t = im[y:y + 2 * P, x:x + 2 * P]
    if random.random() < 0.5: t = t[:, ::-1]
    return np.rot90(t, random.randrange(4))


def lap(x):
    k = torch.tensor([[0., 1, 0], [1, -4, 1], [0, 1, 0]]).view(1, 1, 3, 3)
    return F.conv2d(x, k)


def evaluate(net, hold):
    # hold: list of 1080p luma tensors; scores 540 (area) -> 1080: PSNR, and detail (Laplacian variance ratio) on textured pixels
    ps, ds = [], []
    with torch.no_grad():
        for hy in hold:
            hl = torch.round(F.avg_pool2d(hy, 2) * 255) / 255
            out = (net(hl) if net is not None else up_cr(hl)).clamp(0, 1)
            b = 16
            o, t = out[..., b:-b, b:-b], hy[..., b:-b, b:-b]
            ps.append(-10 * math.log10(F.mse_loss(o, t).item()))
            lt, lo = lap(t), lap(o)
            m = lt.abs() > 0.02
            ds.append(float(lo[m].var() / lt[m].var()))
    return float(np.mean(ps)), float(np.mean(ds))


if __name__ == "__main__":
    random.seed(1); torch.manual_seed(1)
    gta, hold = [], []
    for p in sorted(glob.glob(os.path.join(here, "y_*.npy"))):
        a = np.load(p); name = os.path.basename(p)[2:-4]
        if name in HOLD: hold += [torch.from_numpy(a[i].astype(np.float32) / 255)[None, None] for i in range(0, len(a), 6)]
        else: gta += [a[i] for i in range(len(a))]
    photos = [np.load(p) for p in sorted(glob.glob(os.path.join(base, "data", "y", "*.npy")))]
    net = Net(8, 4); net.load_state_dict(torch.load(os.path.join(base, "final_d8m4b.pt"), map_location="cpu"))
    b0 = evaluate(None, hold); s0 = evaluate(net, hold)
    print(f"gta train frames {len(gta)}, photos {len(photos)}, hold {len(hold)}; share {SHARE}, hf {HF}", flush=True)
    print(f"holdout GTA  Catmull-Rom {b0[0]:.3f} dB detail {b0[1]:.3f} | shipped net {s0[0]:.3f} dB detail {s0[1]:.3f}", flush=True)
    opt = torch.optim.Adam(net.parameters(), 3e-4)
    sched = torch.optim.lr_scheduler.CosineAnnealingLR(opt, ITERS, 1e-5)
    t0 = time.time(); run = 0; best = s0[0]
    for it in range(1, ITERS + 1):
        hr = torch.from_numpy(np.stack([patch(gta[random.randrange(len(gta))] if random.random() < SHARE else photos[random.randrange(len(photos))]) for _ in range(32)]).astype(np.float32)[:, None] / 255)
        lr = degrade(hr); out = net(lr)
        loss = torch.sqrt((out - hr) ** 2 + 1e-6).mean()
        if HF > 0: loss = loss + HF * torch.sqrt((lap(out) - lap(hr)) ** 2 + 1e-6).mean()
        opt.zero_grad(); loss.backward()
        if not torch.isfinite(loss): sched.step(); continue
        torch.nn.utils.clip_grad_norm_(net.parameters(), 0.5); opt.step(); sched.step()
        run = 0.98 * run + 0.02 * loss.item()
        if it % 1000 == 0 or it == ITERS:
            p, d = evaluate(net, hold)
            print(f"{it} loss {run:.5f} holdout {p:.3f} dB detail {d:.3f}  {time.time() - t0:.0f} s", flush=True)
            torch.save(net.state_dict(), os.path.join(here, f"net_{TAG}.pt"))
            if p > best: best = p; torch.save(net.state_dict(), os.path.join(here, f"best_{TAG}.pt"))
