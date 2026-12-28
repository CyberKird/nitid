# Synthetic 4:2:2 chroma test frame: saturated colour edges, thin coloured lines at every phase, coloured text and a
# gradient, drawn at 4:4:4 (the truth), then converted like a console signal: BT.709 limited range, chroma decimated
# co-sited with a [1 2 1]/4 filter. Writes <out>/syn.yuv (YUY2 1920x1080) and <out>/syn_truth.rgb (uint8 RGB).
# usage: make_chroma.py <out dir>
import sys, os, numpy as np
from PIL import Image, ImageDraw, ImageFont

W, H = 1920, 1080
out = sys.argv[1]
im = Image.new("RGB", (W, H), (40, 40, 40)); d = ImageDraw.Draw(im)
cols = [(230, 20, 20), (20, 40, 230), (20, 200, 40), (240, 220, 30), (200, 30, 200), (255, 255, 255)]
# blocks: each colour next to each other colour (vertical edges at odd and even x)
x = 20
for i, a in enumerate(cols):
    for j, b in enumerate(cols):
        if i == j: continue
        d.rectangle([x, 20, x + 30, 160], fill=a); d.rectangle([x + 31 + (i + j) % 2, 20, x + 60, 160], fill=b)
        x += 62
# thin lines 1..4 px wide, red on blue and blue on red, starting at both phases
y0 = 200
for k, (fg, bg) in enumerate([((230, 20, 20), (20, 40, 230)), ((20, 40, 230), (230, 20, 20)), ((230, 20, 20), (30, 30, 30)), ((20, 200, 40), (200, 30, 200))]):
    d.rectangle([20, y0, 1900, y0 + 90], fill=bg)
    x = 30
    for wdt in (1, 2, 3, 4):
        for ph in (0, 1):
            for rep in range(6):
                d.rectangle([x + ph, y0 + 5, x + ph + wdt - 1, y0 + 85], fill=fg); x += wdt + 6 + ph
            x += 20
    y0 += 100
# coloured text, several sizes
f_sizes = (14, 18, 24, 36)
y = 620
for s in f_sizes:
    font = ImageFont.truetype("C:/Windows/Fonts/arialbd.ttf", s)
    d.rectangle([20, y, 1900, y + s + 14], fill=(20, 40, 160))
    d.text((30, y + 4), "MISSION PASSED  $12,500  Vice City 1080p chroma test 0123456789", font=font, fill=(240, 60, 40))
    d.text((1000, y + 4), "Respect + ON MAP Waypoint", font=font, fill=(250, 210, 40))
    y += s + 24
# hue gradient
g = np.zeros((120, 1880, 3), np.uint8)
t = np.linspace(0, 1, 1880)
g[..., 0] = (127 + 127 * np.sin(2 * np.pi * t * 3))[None]; g[..., 1] = (127 + 127 * np.sin(2 * np.pi * t * 3 + 2))[None]; g[..., 2] = (127 + 127 * np.sin(2 * np.pi * t * 3 + 4))[None]
im.paste(Image.fromarray(g), (20, 900))
rgb = np.asarray(im).astype(np.float64) / 255
np.asarray(im).tofile(os.path.join(out, "syn_truth.rgb"))
# BT.709 limited
R, G, B = rgb[..., 0], rgb[..., 1], rgb[..., 2]
Y = 0.2126 * R + 0.7152 * G + 0.0722 * B
Cb = (B - Y) / 1.8556; Cr = (R - Y) / 1.5748
def dec(c):  # co-sited [1 2 1]/4 on even samples
    p = np.pad(c, ((0, 0), (1, 1)), mode="edge")
    return (p[:, 0:-2:2] + 2 * p[:, 1:-1:2] + p[:, 2::2]) / 4
y8 = np.clip(np.round(16 + 219 * Y), 0, 255).astype(np.uint8)
u8 = np.clip(np.round(128 + 224 * dec(Cb)), 0, 255).astype(np.uint8)
v8 = np.clip(np.round(128 + 224 * dec(Cr)), 0, 255).astype(np.uint8)
yuy = np.zeros((H, W * 2), np.uint8)
yuy[:, 0::2] = y8; yuy[:, 1::4] = u8; yuy[:, 3::4] = v8
yuy.tofile(os.path.join(out, "syn.yuv"))
print("ok")
