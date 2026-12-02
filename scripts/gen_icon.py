#!/usr/bin/env python3
"""Draw FirstLook's icon: a globe banded in viridis colours with a
graticule, on a rounded dark square. Writes crates/app/assets/icon.png
(256 px, the window icon) and packaging/windows/firstlook.ico (16-256 px,
embedded in firstlook.exe and used by the installer), and the globe alone
on a transparent background as crates/app/assets/logo.png (256 px, the
logo inside the app).

    python3 scripts/gen_icon.py     # needs Pillow
"""
import math
from PIL import Image, ImageDraw

S = 1024  # drawn large, then scaled down
VIRIDIS = [(68, 1, 84), (59, 82, 139), (33, 145, 140), (94, 201, 98), (253, 231, 37)]


def lerp(a, b, t):
    return tuple(int(a[i] + (b[i] - a[i]) * t) for i in range(3))


def viridis(t):
    t = min(max(t, 0.0), 1.0) * (len(VIRIDIS) - 1)
    i = min(int(t), len(VIRIDIS) - 2)
    return lerp(VIRIDIS[i], VIRIDIS[i + 1], t - i)


img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
d = ImageDraw.Draw(img)
d.rounded_rectangle([24, 24, S - 24, S - 24], radius=200, fill=(22, 26, 32, 255))
cx = cy = S / 2
r = S * 0.36
# Globe: warm at the equator, cool at the poles (latitude bands).
globe = Image.new("RGBA", (S, S), (0, 0, 0, 0))
g = ImageDraw.Draw(globe)
for y in range(int(cy - r), int(cy + r) + 1):
    lat = math.asin(max(-1.0, min(1.0, (cy - y) / r)))
    g.line([(cx - r - 2, y), (cx + r + 2, y)], fill=viridis(1.0 - abs(lat) / (math.pi / 2) * 1.05) + (255,))
mask = Image.new("L", (S, S), 0)
ImageDraw.Draw(mask).ellipse([cx - r, cy - r, cx + r, cy + r], fill=255)
img.paste(globe, (0, 0), mask)
# Graticule: parallels and meridians of a globe tilted towards the viewer.
w = int(S * 0.012)
line = (255, 255, 255, 200)
for lat in (-60, -30, 0, 30, 60):
    y = cy - r * math.sin(math.radians(lat))
    hw = r * math.cos(math.radians(lat))
    d.ellipse([cx - hw, y - hw * 0.18, cx + hw, y + hw * 0.18], outline=line, width=w)
for k in (0.0, 0.5, 0.87):
    hw = r * k
    d.ellipse([cx - hw, cy - r, cx + hw, cy + r], outline=line, width=w)
d.ellipse([cx - r, cy - r, cx + r, cy + r], outline=(255, 255, 255, 255), width=int(w * 1.6))

img.resize((256, 256), Image.LANCZOS).save("crates/app/assets/icon.png")
img.save("packaging/windows/firstlook.ico", sizes=[(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)])

# The logo: the same globe cut out of the icon, without the dark square.
from PIL import ImageChops

edge = r + 0.5  # the outline is drawn inside the globe's edge
cut = Image.new("L", (S, S), 0)
ImageDraw.Draw(cut).ellipse([cx - edge, cy - edge, cx + edge, cy + edge], fill=255)
logo = img.copy()
logo.putalpha(ImageChops.multiply(img.getchannel("A"), cut))
m = int(edge + 4)
logo = logo.crop((int(cx - m), int(cy - m), int(cx + m), int(cy + m)))
logo.resize((256, 256), Image.LANCZOS).save("crates/app/assets/logo.png")
