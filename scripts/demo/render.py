"""Render the README demo GIF from real hx output captured by setup.sh."""
import re
import sys
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

HERE = Path(__file__).parent
OUT = Path(sys.argv[1]) if len(sys.argv) > 1 else HERE.parent.parent / "docs" / "demo.gif"

FONT = ImageFont.truetype("C:/Windows/Fonts/CascadiaMono.ttf", 15)
BOLD = ImageFont.truetype("C:/Windows/Fonts/consolab.ttf", 15)
UI = ImageFont.truetype("C:/Windows/Fonts/segoeui.ttf", 19)
UI_B = ImageFont.truetype("C:/Windows/Fonts/segoeuib.ttf", 19)
BIG = ImageFont.truetype("C:/Windows/Fonts/segoeuib.ttf", 46)
MID = ImageFont.truetype("C:/Windows/Fonts/segoeui.ttf", 24)
STAT = ImageFont.truetype("C:/Windows/Fonts/segoeuib.ttf", 40)

COLS, ROWS = 104, 30
CW = round(FONT.getlength("M"))
LH = 20
PAD = 18
CAP_H = 56
BAR_H = 30
W = COLS * CW + 2 * PAD + 24
H = CAP_H + BAR_H + ROWS * LH + 2 * PAD + 24

BG = (13, 17, 23)
TERM = (22, 27, 34)
FG = (201, 209, 217)
DIM = (110, 118, 129)
GREEN = (63, 185, 80)
RED = (248, 81, 73)
CYAN = (88, 166, 255)
YELLOW = (227, 179, 65)
MAGENTA = (210, 168, 255)
WHITE = (240, 246, 252)

PROMPT = "~/shop $ "


def style(line):
    """Colour and font for one output line."""
    s = line.lstrip()
    if line.startswith(PROMPT):
        return GREEN, FONT
    if re.match(r"^(RULES|WHERE|PRECEDENT|WIRING|CODE|TESTS|DOCS|MAP)\b", line):
        return CYAN, BOLD
    if s.startswith("…"):
        return DIM, FONT
    if s.startswith("+") and not s.startswith("+++"):
        return GREEN, FONT
    if s.startswith("-") and not s.startswith("---"):
        return RED, FONT
    if s.startswith("@@"):
        return MAGENTA, FONT
    if line.startswith(("committed", "edited")):
        return YELLOW, BOLD
    if line.startswith(("M ", "explore ")):
        return WHITE, BOLD
    if s.startswith(("~ ", "+ ")) or "called from" in s:
        return YELLOW, FONT
    if line.startswith("("):
        return DIM, FONT
    return FG, FONT


def fit(line):
    return line if len(line) <= COLS else line[: COLS - 1] + "…"


def frame(lines, caption, cursor=False):
    img = Image.new("RGB", (W, H), BG)
    d = ImageDraw.Draw(img)
    # caption
    if caption:
        num, text = caption
        d.rounded_rectangle((12, 12, 12 + 34, 12 + 34), 8, fill=CYAN)
        d.text((12 + 17, 12 + 17), num, font=UI_B, fill=BG, anchor="mm")
        d.text((58, 12 + 17), text, font=UI, fill=WHITE, anchor="lm")
    # window
    x0, y0 = 12, CAP_H
    d.rounded_rectangle((x0, y0, W - 12, H - 12), 10, fill=TERM)
    d.rectangle((x0, y0 + BAR_H - 10, W - 12, y0 + BAR_H), fill=(30, 36, 44))
    d.rounded_rectangle((x0, y0, W - 12, y0 + BAR_H), 10, fill=(30, 36, 44))
    for i, c in enumerate([(255, 95, 86), (255, 189, 46), (39, 201, 63)]):
        d.ellipse((x0 + 14 + i * 20, y0 + 9, x0 + 26 + i * 20, y0 + 21), fill=c)
    d.text((W / 2, y0 + BAR_H / 2), "hx — shop", font=FONT, fill=DIM, anchor="mm")
    view = lines[-ROWS:]
    ty = y0 + BAR_H + PAD
    for i, line in enumerate(view):
        line = fit(line)
        col, f = style(line)
        y = ty + i * LH
        if line.startswith(PROMPT):
            d.text((x0 + PAD, y), PROMPT, font=FONT, fill=GREEN)
            d.text((x0 + PAD + CW * len(PROMPT), y), line[len(PROMPT):], font=BOLD, fill=WHITE)
        else:
            d.text((x0 + PAD, y), line, font=f, fill=col)
    if cursor:
        last = fit(view[-1]) if view else ""
        cx = x0 + PAD + CW * len(last)
        cy = ty + (len(view) - 1) * LH
        d.rectangle((cx + 1, cy + 2, cx + CW - 1, cy + LH - 2), fill=FG)
    return img


def card(title, sub, stats=None, foot=None):
    img = Image.new("RGB", (W, H), BG)
    d = ImageDraw.Draw(img)
    cy = H / 2 - (70 if stats else 30)
    d.text((W / 2, cy - 40), title, font=BIG, fill=WHITE, anchor="mm")
    d.text((W / 2, cy + 20), sub, font=MID, fill=DIM, anchor="mm")
    if stats:
        n = len(stats)
        for i, (big, small) in enumerate(stats):
            x = W / 2 + (i - (n - 1) / 2) * 230
            d.text((x, cy + 120), big, font=STAT, fill=GREEN, anchor="mm")
            d.text((x, cy + 165), small, font=MID, fill=FG, anchor="mm")
    if foot:
        d.text((W / 2, H - 60), foot, font=MID, fill=CYAN, anchor="mm")
    return img


frames = []  # (image, ms)


def add(img, ms):
    frames.append((img, ms))


def type_cmd(lines, cmd, caption):
    lines = lines + [PROMPT]
    for i in range(0, len(cmd) + 1, 2):
        lines[-1] = PROMPT + cmd[:i]
        add(frame(lines, caption, cursor=True), 45)
    lines[-1] = PROMPT + cmd
    add(frame(lines, caption, cursor=True), 450)
    return lines


def stream(lines, out, caption, per=3, ms=55):
    for i in range(0, len(out), per):
        lines = lines + out[i : i + per]
        add(frame(lines, caption), ms)
    return lines


explore = (HERE / "explore.txt").read_text(encoding="utf-8").splitlines()
edit = (HERE / "edit.txt").read_text(encoding="utf-8").splitlines()


def pick(a, b):
    return explore[a - 1 : b]


explore_view = (
    pick(1, 1)
    + [""]
    + pick(4, 5)
    + [""]
    + pick(16, 18)
    + ["  …  the past change that did the same kind of thing, as a recipe"]
    + [""]
    + pick(134, 137)
    + [""]
    + pick(139, 152)
    + [""]
    + pick(154, 155)
)

add(
    card(
        "hacx",
        "human-agent collaborative experience",
        stats=[("−55%", "tokens"), ("−42%", "time"), ("−48%", "cost per task")],
        foot="version control built for AI coding agents",
    ),
    2600,
)

c1 = ("1", "One call to understand the task: rules, precedent, wiring, code, tests")
lines = type_cmd([], "hx explore login rate limit failed attempts", c1)
lines = stream(lines, explore_view, c1)
add(frame(lines, c1), 3800)

c2 = ("2", "One call to change it: 3 edits in 2 files, anchored by name, then committed")
lines = type_cmd([], "hx edit -f lockout.hx", c2)
lines = stream(lines, edit, c2)
add(frame(lines, c2), 4500)

add(
    card(
        "Fewer, bigger calls",
        "on a real feature task: 17–25 tool calls instead of 49, so far less context re-read",
        foot="github.com/feslean/hacx",
    ),
    3000,
)

# Shared palette keeps the file small and the colours steady.
pal = frames[1][0].quantize(colors=64, method=Image.Quantize.MEDIANCUT)
imgs = [f.quantize(palette=pal, dither=Image.Dither.NONE) for f, _ in frames]
imgs[0].save(
    OUT,
    save_all=True,
    append_images=imgs[1:],
    duration=[ms for _, ms in frames],
    loop=0,
    optimize=True,
    disposal=1,
)
print(OUT, len(frames), "frames", sum(ms for _, ms in frames) / 1000, "s", W, "x", H)
