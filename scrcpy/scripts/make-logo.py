"""Draw the AndroidTools logo: assets/logo.svg, logo.png, tray.png and app.ico (needs Pillow)."""
from pathlib import Path
from PIL import Image, ImageDraw

OUT = Path(__file__).parents[1] / "assets"
TOP, BOTTOM = (24, 190, 156), (5, 84, 92)
WHITE, INK = (255, 255, 255), (5, 84, 92)
# On a 64 unit grid. The small drawing drops the speaker and thickens the prompt for 16-32 px.
LARGE = dict(phone=(18, 8, 46, 56), r=6.5, chevron=[(25.5, 23.5), (33, 31), (25.5, 38.5)],
             cursor=[(33.5, 41.5), (39, 41.5)], w=4.6, speaker=[(29.5, 14), (34.5, 14)])
SMALL = dict(phone=(14, 5, 50, 59), r=8, chevron=[(23, 20), (34, 31), (23, 42)],
             cursor=[(34, 48), (42, 48)], w=7, speaker=None)


def draw(size, d):
    s = size * 8
    k = s / 64
    ramp = Image.new("RGB", (64, 64))
    ramp.putdata([tuple(round(a + (b - a) * (x + y) / 126) for a, b in zip(TOP, BOTTOM))
                  for y in range(64) for x in range(64)])
    mask = Image.new("L", (s, s))
    ImageDraw.Draw(mask).rounded_rectangle((0, 0, s - 1, s - 1), 15 * k, fill=255)
    img = Image.new("RGBA", (s, s), TOP + (0,))
    img.paste(ramp.resize((s, s), Image.BICUBIC), mask=mask)
    pen = ImageDraw.Draw(img)

    def line(points, width, color):
        points = [(x * k, y * k) for x, y in points]
        pen.line(points, fill=color, width=round(width * k))
        for x, y in points:
            r = width * k / 2
            pen.ellipse((x - r, y - r, x + r, y + r), fill=color)

    pen.rounded_rectangle([v * k for v in d["phone"]], d["r"] * k, fill=WHITE)
    line(d["chevron"], d["w"], INK)
    line(d["cursor"], d["w"], TOP)
    if d["speaker"]:
        line(d["speaker"], 1.8, INK)
    return img.resize((size, size), Image.LANCZOS)


def svg(d):
    path = lambda pts: "M" + "L".join(f"{x} {y}" for x, y in pts)
    rgb = lambda c: "#%02x%02x%02x" % c
    x0, y0, x1, y1 = d["phone"]
    return f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64" role="img" aria-label="AndroidTools">
  <linearGradient id="g" x2="1" y2="1"><stop stop-color="{rgb(TOP)}"/><stop offset="1" stop-color="{rgb(BOTTOM)}"/></linearGradient>
  <rect width="64" height="64" rx="15" fill="url(#g)"/>
  <rect x="{x0}" y="{y0}" width="{x1 - x0}" height="{y1 - y0}" rx="{d['r']}" fill="#fff"/>
  <g fill="none" stroke-linecap="round" stroke-linejoin="round" stroke="{rgb(INK)}">
    <path d="{path(d['speaker'])}" stroke-width="1.8"/>
    <path d="{path(d['chevron'])}" stroke-width="{d['w']}"/>
    <path d="{path(d['cursor'])}" stroke-width="{d['w']}" stroke="{rgb(TOP)}"/>
  </g>
</svg>
"""


OUT.mkdir(exist_ok=True)
(OUT / "logo.svg").write_text(svg(LARGE), encoding="utf-8", newline="\n")
draw(256, LARGE).save(OUT / "logo.png", optimize=True)
draw(32, SMALL).save(OUT / "tray.png", optimize=True)
images = [draw(n, SMALL if n <= 32 else LARGE) for n in (256, 128, 64, 48, 32, 24, 20, 16)]
images[0].save(OUT / "app.ico", sizes=[i.size for i in images], append_images=images[1:])
