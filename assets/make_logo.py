"""Draw the hscope pixel-art logo: a chunky magnifying glass with an 'h' in the lens.

Usage: python assets/make_logo.py assets
"""
import math, os, sys
from PIL import Image

N = 32
K = (27, 27, 27, 255)          # outline
B = (58, 155, 209, 255)        # ring blue
D = (30, 114, 149, 255)        # ring shade
BL = (140, 209, 242, 255)      # ring light
L = (214, 238, 248, 255)       # lens
L2 = (196, 228, 241, 255)      # lens shade
W = (255, 255, 255, 255)       # glint
Y = (255, 204, 0, 255)         # yellow
YD = (201, 154, 0, 255)        # yellow shade
G1 = (74, 74, 68, 255)         # handle
G2 = (110, 108, 100, 255)      # handle light
T = (0, 0, 0, 0)

img = Image.new("RGBA", (N, N), T)
px = img.load()
cx, cy = 12.5, 12.5
R_IN, R_OUT = 7.2, 11.3

# Handle: a thick diagonal toward the bottom-right, drawn first.
ux, uy = 1 / math.sqrt(2), 1 / math.sqrt(2)
for y in range(N):
    for x in range(N):
        dx, dy = x + 0.5 - cx, y + 0.5 - cy
        t = dx * ux + dy * uy                 # along the handle
        p = abs(-dx * uy + dy * ux)           # across it
        if 9.0 <= t <= 26.2 and p <= 3.3:
            if t > 25.2 or p > 2.3:
                px[x, y] = K
            elif 9.0 <= t <= 13.5:
                px[x, y] = Y if p < 1.2 else YD   # yellow collar
            else:
                px[x, y] = G2 if (-dx * uy + dy * ux) < -0.6 else G1

# Glass.
for y in range(N):
    for x in range(N):
        dx, dy = x + 0.5 - cx, y + 0.5 - cy
        d = math.hypot(dx, dy)
        if d <= R_IN:
            px[x, y] = L if dx + dy < 3 else L2
        elif d <= R_IN + 1.0:
            px[x, y] = K
        elif d <= R_OUT - 1.0:
            s = dx + dy
            px[x, y] = BL if s < -9 else (D if s > 6 else B)
        elif d <= R_OUT:
            px[x, y] = K

# Glint on the lens, top-left.
for x, y in [(8, 9), (9, 8), (8, 10), (10, 8)]:
    px[x, y] = W

# The 'h', with a black outline, centred in the lens.
H = ["X....",
     "X....",
     "XXXX.",
     "X...X",
     "X...X",
     "X...X"]
ox, oy = 11, 10
cells = {(ox + c, oy + r) for r, row in enumerate(H) for c, ch in enumerate(row) if ch == "X"}
for (x, y) in cells:
    for ddx in (-1, 0, 1):
        for ddy in (-1, 0, 1):
            q = (x + ddx, y + ddy)
            if q not in cells:
                px[q] = K
for (x, y) in cells:
    px[x, y] = Y if y < oy + 4 else YD

out = sys.argv[1]
os.makedirs(out, exist_ok=True)
img.save(os.path.join(out, "logo-32.png"))
img.resize((512, 512), Image.NEAREST).save(os.path.join(out, "logo.png"))
img.resize((256, 256), Image.NEAREST).save(os.path.join(out, "icon-256.png"))
# Windows icon: crisp nearest-neighbour sizes (16 is a 2:1 reduction).
sizes = [16, 24, 32, 48, 64, 128, 256]
imgs = [img.resize((s, s), Image.NEAREST) for s in sizes]
imgs[-1].save(os.path.join(out, "hscope.ico"), format="ICO", sizes=[(s, s) for s in sizes], append_images=imgs[:-1])
print("ok")
