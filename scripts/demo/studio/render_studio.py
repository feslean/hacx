"""Turn the frames capture.js recorded into docs/studio.gif with captions.

Usage: python render_studio.py OUT.gif
Needs ffmpeg on PATH (for the palette; PIL's GIF encoder bands the 3D scenes).
"""
import json
import shutil
import subprocess
import sys
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

HERE = Path(__file__).parent
OUT = Path(sys.argv[1]) if len(sys.argv) > 1 else HERE / "studio.gif"
FPS = 8
CROP = (0, 0, 960, 760)  # drop the symbols panel on the right
CAP_H = 56
W, H = CROP[2] - CROP[0], CROP[3] - CROP[1] + CAP_H

UI = ImageFont.truetype("C:/Windows/Fonts/segoeui.ttf", 21)
UI_B = ImageFont.truetype("C:/Windows/Fonts/segoeuib.ttf", 21)
BIG = ImageFont.truetype("C:/Windows/Fonts/segoeuib.ttf", 46)
MID = ImageFont.truetype("C:/Windows/Fonts/segoeui.ttf", 24)
BG = (13, 17, 23)
WHITE = (240, 246, 252)
DIM = (139, 148, 158)
CYAN = (88, 166, 255)

frames = json.loads((HERE / "frames.json").read_text())
marks = json.loads((HERE / "marks.json").read_text())

SCENES = [
    ("a0", 4.5, "1", "3D system: a file as the sun, the code it talks to in orbit"),
    ("b0", None, "2", "Lineage: replay history; each commit lights up what it touched"),
    ("c0", 5.0, "3", "Live: which agent is editing which file, as it happens"),
]


def at(t):
    """The last frame captured at or before t (the screen as it was then)."""
    best = frames[0]
    for f in frames:
        if f["t"] <= t:
            best = f
        else:
            break
    return Image.open(HERE / "video" / best["name"]).convert("RGB")


def captioned(img, num, text):
    out = Image.new("RGB", (W, H), BG)
    d = ImageDraw.Draw(out)
    d.rounded_rectangle((12, 11, 46, 45), 8, fill=CYAN)
    d.text((29, 28), num, font=UI_B, fill=BG, anchor="mm")
    d.text((60, 28), text, font=UI, fill=WHITE, anchor="lm")
    out.paste(img.crop(CROP), (0, CAP_H))
    return out


def card(title, sub, foot):
    img = Image.new("RGB", (W, H), BG)
    d = ImageDraw.Draw(img)
    d.text((W / 2, H / 2 - 40), title, font=BIG, fill=WHITE, anchor="mm")
    d.text((W / 2, H / 2 + 20), sub, font=MID, fill=DIM, anchor="mm")
    d.text((W / 2, H - 60), foot, font=MID, fill=CYAN, anchor="mm")
    return img


tmp = HERE / "gif_frames"
shutil.rmtree(tmp, ignore_errors=True)
tmp.mkdir()
n = 0


def emit(img, count=1):
    global n
    for _ in range(count):
        img.save(tmp / f"{n:05d}.png")
        n += 1


emit(card("hacx Studio", "a cockpit for the humans working beside agents", "github.com/feslean/hacx"), int(2.2 * FPS))
for start, length, num, text in SCENES:
    t0 = marks[start]
    t1 = t0 + length if length else marks[start.replace("0", "1")]
    for i in range(int((t1 - t0) * FPS)):
        emit(captioned(at(t0 + i / FPS), num, text))

subprocess.run(
    [
        "ffmpeg", "-y", "-loglevel", "error", "-framerate", str(FPS), "-i", str(tmp / "%05d.png"),
        "-vf", "scale=760:-1:flags=lanczos,split[a][b];[a]palettegen=max_colors=128:stats_mode=diff[p];[b][p]paletteuse=dither=none:diff_mode=rectangle",
        "-loop", "0", str(OUT),
    ],
    check=True,
)
print(OUT, n, "frames", n / FPS, "s", f"{OUT.stat().st_size / 1e6:.1f} MB")
