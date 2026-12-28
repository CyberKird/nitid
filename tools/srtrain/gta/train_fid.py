# AI 2x (luma only) trained on degradations that match the real capture: the PS5 renders GTA 6 at 1440p and resamples it
# to 1080p (a 0.75 step), the card adds about +-1..2 code values of noise. Input patches are made from the 1080p GTA frames
# (and the photo set) by 1080 -> 720 -> 540 bicubic (mostly), plain 2x area or bicubic (some), then 8-bit limited-range
# quantisation and card-like noise. Loss: Charbonnier (L1) only: no perceptual, GAN or high-frequency term, so the network
# has no reason to invent grain. Held out: clips 193815/193816.
# usage: train_fid.py <iters> <tag> <D> <M> [init.pt] [gta_share=0.6]
# Runs at idle CPU priority with NT threads (default 6) so the live preview is never starved.
import os, sys, glob, math, random, time, ctypes, numpy as np, torch, torch.nn.functional as F

here = os.path.dirname(os.path.abspath(__file__)); sys.path.insert(0, here)
from train_gta import Net, up_cr, patch, lap, P, HOLD
try: ctypes.windll.kernel32.SetPriorityClass(ctypes.windll.kernel32.GetCurrentProcess(), 0x40)  # IDLE_PRIORITY_CLASS
except Exception: pass
torch.set_num_threads(int(os.environ.get("NT", "6")))
ITERS, TAG, D, M = int(sys.argv[1]), sys.argv[2], int(sys.argv[3]), int(sys.argv[4])
INIT = sys.argv[5] if len(sys.argv) > 5 and sys.argv[5] != "-" else None
SHARE = float(sys.argv[6]) if len(sys.argv) > 6 else 0.6
DATA = os.environ.get("GTA_DATA", here)
PHOTOS = os.environ.get("PHOTO_DATA", os.path.join(os.path.dirname(here), "data", "y"))
NOISE_P = torch.tensor([.52, .2, .2, .03, .03, .01, .01]); NOISE_V = torch.tensor([0., 1, -1, 2, -2, 3, -3])


def card(lr, g=None, noisy=True):
    # full-range luma -> 8-bit limited range codes (+ card noise) -> full range again
    c = torch.round(lr.clamp(0, 1) * 219 + 16)
    if noisy:
        idx = torch.multinomial(NOISE_P, c.numel(), replacement=True, generator=g).view_as(c)
        c = (c + NOISE_V[idx]).clamp(0, 255)
    return ((c - 16) / 219).clamp(0, 1)


def ps5(hr):
    n, _, h, w = hr.shape
    mid = F.interpolate(hr, size=(h * 2 // 3, w * 2 // 3), mode="bicubic", antialias=True, align_corners=False)
    return F.interpolate(mid, size=(h // 2, w // 2), mode="bicubic", antialias=True, align_corners=False)


def degrade(hr):
    k = random.random()
    if k < 0.6: lr = ps5(hr)
    elif k < 0.8: lr = F.interpolate(hr, scale_factor=0.5, mode="bicubic", antialias=True, align_corners=False)
    else: lr = F.avg_pool2d(hr, 2)
    return card(lr, noisy=random.random() < 0.8)  # some clean inputs: the temporal denoise removes part of the noise live


def evaluate(net, hold):
    g = torch.Generator().manual_seed(5)
    ps, ds = [], []
    with torch.no_grad():
        for hy in hold:
            hl = card(ps5(hy), g)
            out = (net(hl) if net is not None else up_cr(hl)).clamp(0, 1)
            b = 16; o, t = out[..., b:-b, b:-b], hy[..., b:-b, b:-b]
            ps.append(-10 * math.log10(F.mse_loss(o, t).item()))
            lt, lo = lap(t), lap(o); m = lt.abs() > 0.02
            ds.append(float(lo[m].var() / lt[m].var()))
    return float(np.mean(ps)), float(np.mean(ds))


if __name__ == "__main__":
    random.seed(1); torch.manual_seed(1)
    gta, hold = [], []
    for p in sorted(glob.glob(os.path.join(DATA, "y_*.npy"))):
        a = np.load(p); name = os.path.basename(p)[2:-4]
        if name in HOLD: hold += [torch.from_numpy(a[i].astype(np.float32) / 255)[None, None] for i in range(0, len(a), 8)]
        else: gta += [a[i] for i in range(len(a))]
    photos = [np.load(p) for p in sorted(glob.glob(os.path.join(PHOTOS, "*.npy")))]
    net = Net(D, M)
    if INIT: net.load_state_dict(torch.load(INIT, map_location="cpu"))
    params = sum(p.numel() for p in net.parameters())
    b0 = evaluate(None, hold); s0 = evaluate(net, hold)
    print(f"D {D} M {M} params {params}; gta frames {len(gta)}, photos {len(photos)}, hold {len(hold)}; share {SHARE}", flush=True)
    print(f"holdout (1080->720->540 + noise) Catmull-Rom {b0[0]:.3f} dB detail {b0[1]:.3f} | start {s0[0]:.3f} dB detail {s0[1]:.3f}", flush=True)
    opt = torch.optim.Adam(net.parameters(), 5e-4 if INIT is None else 2e-4)
    sched = torch.optim.lr_scheduler.CosineAnnealingLR(opt, ITERS, 1e-5)
    t0 = time.time(); run = 0; best = -1
    for it in range(1, ITERS + 1):
        hr = torch.from_numpy(np.stack([patch(gta[random.randrange(len(gta))] if random.random() < SHARE else photos[random.randrange(len(photos))]) for _ in range(32)]).astype(np.float32)[:, None] / 255)
        out = net(degrade(hr))
        loss = torch.sqrt((out - hr) ** 2 + 1e-6).mean()
        opt.zero_grad(); loss.backward()
        if not torch.isfinite(loss): sched.step(); continue
        torch.nn.utils.clip_grad_norm_(net.parameters(), 0.5); opt.step(); sched.step()
        run = 0.98 * run + 0.02 * loss.item()
        if it % 1000 == 0 or it == ITERS:
            p, d = evaluate(net, hold)
            print(f"{it} loss {run:.5f} holdout {p:.3f} dB detail {d:.3f}  {time.time() - t0:.0f} s", flush=True)
            torch.save(net.state_dict(), os.path.join(here if DATA == here else DATA, f"net_{TAG}.pt"))
            if p > best: best = p; torch.save(net.state_dict(), os.path.join(here if DATA == here else DATA, f"best_{TAG}.pt"))
