# Test frames for --scaletest: <name>_gt.png (true 3840x2160) and <name>.yuv (1920x1080 YUY2, BT.709 limited, ffmpeg downscale)
import os, subprocess, urllib.request, json
from PIL import Image
Image.MAX_IMAGE_PIXELS = None
out = r"E:\Proiecte\Aplicatii\_research\srtest\frames"; os.makedirs(out, exist_ok=True)
FF = r"C:\ffmpeg\bin\ffmpeg.exe"
UA = {"User-Agent": "srtrain-research"}
street = os.path.join(out, "street_src.jpg")
if not os.path.exists(street):
    u = json.loads(urllib.request.urlopen(urllib.request.Request("https://api.polyhaven.com/files/german_town_street", headers=UA)).read())["tonemapped"]["url"]
    open(street, "wb").write(urllib.request.urlopen(urllib.request.Request(u, headers=UA)).read())

def crop(src, box=None):
    im = Image.open(src).convert("RGB")
    w, h = im.size
    if box is None: box = ((w - 3840) // 2, (h - 2160) // 2)
    return im.crop((box[0], box[1], box[0] + 3840, box[1] + 2160))

sets = {
    "spot14": (crop(r"C:\Windows\Web\Wallpaper\Spotlight\img14.jpg"), "bicubic"),
    "spot14a": (crop(r"C:\Windows\Web\Wallpaper\Spotlight\img14.jpg"), "area"),
    "screen100": (crop(r"C:\Windows\Web\Screen\img100.jpg"), "bicubic"),
    "street": (crop(street), "bicubic"),
}
for name, (im, flt) in sets.items():
    gt = os.path.join(out, name + "_gt.png"); im.save(gt)
    subprocess.run([FF, "-v", "error", "-y", "-i", gt, "-vf", f"scale=1920:1080:flags={flt}:out_color_matrix=bt709:out_range=tv,format=yuyv422",
                    "-f", "rawvideo", os.path.join(out, name + ".yuv")], check=True)
    print(name, Image.open(gt).size)
