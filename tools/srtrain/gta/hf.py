import sys, glob, numpy as np, torch, torch.nn.functional as F
sys.argv = [sys.argv[0], "0", "x"]
exec(open("train_gta.py").read().split("if __name__")[0])
hold = []
for n in HOLD:
    a = np.load(f"y_{n}.npy"); hold += [torch.from_numpy(a[i].astype(np.float32) / 255)[None, None] for i in range(0, len(a), 6)]
nets = {"catmull-rom": None}
for tag, p in [("shipped", "../final_d8m4b.pt"), ("gta g1", "net_g1.pt"), ("gta g2", "net_g2.pt"), ("gta g3", "net_g3.pt")]:
    m = Net(8, 4); m.load_state_dict(torch.load(p, map_location="cpu")); nets[tag] = m
for tag, m in nets.items():
    e, s = [], []
    with torch.no_grad():
        for hy in hold:
            hl = torch.round(F.avg_pool2d(hy, 2) * 255) / 255
            o = (m(hl) if m else up_cr(hl)).clamp(0, 1)[..., 16:-16, 16:-16]; t = hy[..., 16:-16, 16:-16]
            lo, lt = lap(o), lap(t)
            e.append(float(((lo - lt) ** 2).mean())); s.append(float((lt ** 2).mean()))
    print(f"{tag:12s} fine-detail error {10*np.log10(np.mean(s)/np.mean(e)):.2f} dB (higher = the fine detail is closer to the real one)")
