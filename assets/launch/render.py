"""Render mgx launch cuts to MP4 using Pillow, NumPy, and FFmpeg."""

import argparse
from dataclasses import dataclass
from functools import lru_cache
import json
import math
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
import wave

import numpy as np
from PIL import Image, ImageDraw, ImageFont


HERE = Path(__file__).resolve().parent
FPS, RATE, SCALE = 30, 48_000, 1.2
INK, NIGHT, PAPER = "#0A0B0E", "#111216", "#F8F6F2"
WHITE, ORANGE, RUST = "#FFFFFF", "#FF5A1F", "#A93610"
MUTED, LIGHT = "#626166", "#B3B4BC"
LINE, DARK_LINE = "#DFDBD4", "#302F34"
COLORS = ("#FF5A1F", "#FFC283", "#F0E4D5")


@dataclass(frozen=True)
class Cut:
    width: int
    height: int
    beats: tuple[int, ...]  # Two beats per second at 120 BPM

    @property
    def end(self):
        return sum(self.beats) / 2


CUTS = {
    "x": Cut(1600, 900, (7, 9, 12, 9, 7, 8)),
    "linkedin": Cut(900, 1125, (8, 10, 14, 10, 8, 8)),
    "reel": Cut(900, 1600, (5, 7, 8, 7, 5, 6)),
}
BRANCHES = ("test-01", "ci-01", "agent-01")


def clamp(x):
    return max(0, min(1, x))


def ease(x):
    return 1 - (1 - clamp(x)) ** 3


def smooth(x):
    x = clamp(x)
    return x * x * (3 - 2 * x)


@lru_cache
def font_path(pattern):
    return subprocess.check_output(
        ["fc-match", "-f", "%{file}", pattern], text=True
    ).strip()


@lru_cache
def font(face, size):
    family = {
        "bold": "Noto Sans:style=Bold", "body": "Noto Sans:style=Regular",
        "mono": "DejaVu Sans Mono:style=Book", "mono-bold": "DejaVu Sans Mono:style=Bold",
    }[face]
    return ImageFont.truetype(font_path(family), round(SCALE * size))


@lru_cache
def background(width, height, dark):
    # A subdued analog texture prevents banding after social video compression.
    rng = np.random.default_rng(19)
    w, h = round(width * SCALE), round(height * SCALE)
    y, x = np.mgrid[:h, :w].astype(np.float32)
    light = np.exp(-((x / w - .84) ** 2 * 4 + (y / h - .20) ** 2 * 5))
    grain = rng.normal(0, .52, (h, w))
    base = (13, 14, 18) if dark else (247, 245, 241)
    tint = (11, 5, 2) if dark else (6, 6, 8)
    rgb = np.stack([base[i] + tint[i] * light + grain for i in range(3)], axis=-1)
    image = Image.fromarray(np.uint8(np.clip(rgb, 0, 255)))
    draw = ImageDraw.Draw(image)
    fiber = (34, 29, 28) if dark else (236, 232, 226)
    # Repeated folds frame the graphic without putting texture behind the copy.
    for i in range(15):
        px = w + i * 18 * SCALE - w * .18
        py = h * (.79 if width > height else .88)
        draw.line([
            (round(px - w * .17), h),
            (round(px - w * .17), round(py + h * .055)),
            (round(px + w * .035), round(py)),
        ], fill=fiber, width=1)
    return image


@lru_cache
def logo(width, dark):
    img = Image.open(HERE.parent / "logo.png").convert("RGBA")
    img = img.crop(img.getbbox())
    if dark:
        pixels = np.asarray(img).copy()
        charcoal = pixels[:, :, 0] < 128
        pixels[charcoal, :3] = [248, 246, 242]
        img = Image.fromarray(pixels)
    return img.resize(
        (round(width * SCALE), round(img.height * width * SCALE / img.width)),
        Image.Resampling.LANCZOS,
    )


class Frame:
    def __init__(self, cut, dark):
        self.cut, self.dark = cut, dark
        self.w, self.h = cut.width, cut.height
        self.wide = self.w > self.h
        self.reel = self.h == 1600
        self.image = background(self.w, self.h, dark).copy()
        self.draw = ImageDraw.Draw(self.image)
        self.fg = PAPER if dark else INK
        self.muted = LIGHT if dark else MUTED
        self.line = DARK_LINE if dark else LINE
        self.highlight = ORANGE if dark else RUST
        self.left = 96 if self.wide else 70
        self.right = self.w - self.left if not self.reel else 765
        self.center = (self.left + self.right) / 2
        self.top = 54 if self.wide else (228 if self.reel else 70)

    @staticmethod
    def pt(*coords):
        return tuple(round(value * SCALE) for value in coords)

    def box(self, x, y, w, h, radius=0, fill=None, outline=None):
        self.draw.rounded_rectangle(self.pt(x, y, x + w, y + h), radius * SCALE,
                                    fill=fill, outline=outline, width=round(SCALE))

    def line_between(self, points, color, width=1):
        self.draw.line([self.pt(*p) for p in points], fill=color,
                       width=max(1, round(width * SCALE)), joint="curve")

    def dot(self, x, y, radius, fill):
        self.draw.ellipse(self.pt(x - radius, y - radius, x + radius, y + radius), fill=fill)

    def text(self, x, y, value, size, *, face="body", color=None, align="l", max_width=None):
        active_font = font(face, size)
        while max_width and active_font.getlength(value) > max_width * SCALE:
            size -= 1
            active_font = font(face, size)
        self.draw.text(self.pt(x, y), value, font=active_font, fill=color or self.fg,
                       anchor=align + "t")

    def label(self, x, y, value, *, color=None, align="l", size=17):
        self.text(x, y, value, size, face="mono-bold", color=color or self.muted, align=align)

    def headline(self, x, y, lines, size, *, spacing=.99, max_width=None):
        for i, line in enumerate(lines):
            self.text(x, y + i * size * spacing, line, size, face="bold",
                      color=self.fg if i == 0 else self.highlight, max_width=max_width)

    def brand(self, x, y, width, *, center=False):
        mark = logo(width, self.dark)
        if center:
            x -= width / 2
        self.image.paste(mark, self.pt(x, y), mark)

    def chrome(self, elapsed, scene):
        self.brand(self.left, self.top, 102)
        self.label(self.right, self.top + 5, "OPEN SOURCE / BETA", align="r",
                   size=15 if self.reel else 17)
        self.line_between([(self.left, self.top + 46), (self.right, self.top + 46)], self.line)
        y = 1240 if self.reel else self.h - 56
        span = (self.right - self.left - 5 * 7) / 6
        for i in range(6):
            x = self.left + i * (span + 7)
            color = self.highlight if i <= scene else self.line
            self.box(x, y, span, 3, 1.5, color if i != scene else self.line)
            if i == scene:
                self.box(x, y, span * max(.04, clamp(elapsed)), 3, 1.5, color)

    def connector(self, left, right, amount, color, *, vertical=False):
        x0, y0 = left
        x1, y1 = right
        route = []
        for j in range(1 + int(28 * amount)):
            u = j / 28
            e = smooth(u)
            route.append((x0 + (x1 - x0) * (e if vertical else u),
                          y0 + (y1 - y0) * (u if vertical else e)))
        if len(route) > 1:
            self.line_between(route, color, 2)
        if amount > .15:
            self.dot(*route[-1], 4, color)

    def sheet(self, x, y, w, h, title, subtitle, accent=ORANGE, selected=False):
        frame = "#3A3738" if self.dark else "#DDD6CD"
        panel = "#1B1B21" if self.dark else WHITE
        self.box(x, y + 7, w, h, 18, "#101014" if self.dark else "#EDE8DE")
        self.box(x, y, w, h, 18, panel, accent if selected else frame)
        self.box(x + 16, y + 17, 29, 30, 5, accent)
        self.line_between([(x + 24, y + 28), (x + 36, y + 28)], INK, 2)
        self.line_between([(x + 24, y + 34), (x + 33, y + 34)], INK, 2)
        char_size = 26 if w > 170 else 21
        self.text(x + 16, y + 61, title, char_size, face="mono-bold", max_width=w - 28)
        self.label(x + 16, y + 97, subtitle, size=12 if w < 180 else 14)

    def hero_art(self, x, y, w, h, t):
        # The sheet opens into three offset planes, echoing the mgx mark.
        spread = ease(t / 1.15)
        for k, (color, underside) in reversed(list(enumerate((
            (ORANGE, "#962B0B"), ("#FAD9BC", "#A55838"), ("#383A48", "#24252D"),
        )))):
            shift = (k - 1) * w * .13 * spread
            lift = (k - 1) * h * .14 * spread + math.sin(t * 1.9 + k * .6) * 5
            ox, oy = x + shift, y + lift
            top = [(ox + w * .09, oy + h * .36), (ox + w * .65, oy + h * .11),
                   (ox + w * .90, oy + h * .26), (ox + w * .34, oy + h * .52)]
            bot = [(px, py + h * .30) for px, py in top]
            self.draw.polygon([self.pt(*p) for p in [top[0], top[3], bot[3], bot[0]]],
                              fill=underside)
            self.draw.polygon([self.pt(*p) for p in [top[3], top[2], bot[2], bot[3]]],
                              fill=underside)
            self.draw.polygon([self.pt(*p) for p in top], fill=color)
            self.line_between(top + top[:1], "#FFC196" if k == 0 else color, 2)
            if k == 0:
                for i in range(4):
                    dx, dy = ox + w * .25, oy + h * (.32 + i * .028)
                    self.line_between([(dx, dy), (dx + w * .33, dy - h * .146)],
                                      "#CD4115", 2)
        for i, tag in enumerate(("TEST", "CI", "AGENT")):
            label_x = x + w * (.18 + .31 * i) + (1 - spread) * (1 - i) * 60
            self.label(label_x, y + h * (.92 + .035 * i), tag, align="m", size=16)

    def hook(self, t):
        x, y = self.left, 243 if self.wide else self.top + 118
        self.label(x, y, "MONGODB DRIVER WORKFLOWS", color=self.highlight)
        self.headline(x, y + 50, ("Parallel work.", "Separate databases."), 77 if self.wide else 69,
                      max_width=745 if self.wide else self.right - x)
        if self.wide:
            self.text(x, y + 265, "For tests, CI jobs, and coding agents.", 29, color=self.muted)
            self.hero_art(875, 237, 565, 425, t)
        else:
            self.hero_art(x + 80, y + 217, self.right - x - 145, 335, t)
            self.text(x, y + 568, "For tests, CI jobs, and coding agents.", 25 if self.reel else 27,
                      color=self.muted)

    def fanout(self, t):
        x, y = self.left, 228 if self.wide else self.top + 96
        self.headline(x, y, ("Seed once.", "Branch per run."), 78 if self.wide else 73)
        self.text(x, y + (205 if self.wide else 174), "Branches share unchanged data.", 30,
                  color=self.muted)
        self.text(x, y + (249 if self.wide else 215), "Each branch gets its own writes.", 30,
                  color=self.muted)
        if self.wide:
            source = (827, 394, 219, 124)
            nodes = [(1275, 216 + i * 175, 220, 124) for i in range(3)]
            start = (source[0] + source[2], source[1] + 62)
        else:
            start_x = self.center - 107
            source = (start_x, y + 302, 214, 124)
            node_width = (self.right - x - 28) / 3
            nodes = [(x + i * (node_width + 14), y + 516, node_width, 124) for i in range(3)]
            start = (self.center, source[1] + 124)
        for i, (nx, ny, nw, _) in enumerate(nodes):
            end = (nx, ny + 62) if self.wide else (nx + nw / 2, ny)
            self.connector(start, end, ease((t - .18 - i * .31) / .66), "#CB7958",
                           vertical=not self.wide)
        self.sheet(*source, "app", "SEEDED TEMPLATE", selected=True)
        for i, (nx, ny, nw, nh) in enumerate(nodes):
            progress = ease((t - .43 - i * .31) / .42)
            if progress > 0:
                self.sheet(nx, ny + 21 * (1 - progress), nw, nh, BRANCHES[i],
                           "WRITABLE BRANCH", COLORS[i])

    def terminal(self, t, demo):
        x, y = self.left, 205 if self.wide else self.top + 100
        if self.wide:
            self.headline(x, y + 23, ("A write lands", "in one branch."), 72)
            self.text(x, y + 233, "The original fixture stays intact.", 27, color=self.muted)
            ox, oy, w, h = 720, 204, 784, 466
        else:
            self.headline(x, y, ("A write lands", "in one branch."), 69)
            ox, oy, w, h = x, y + 213, self.right - x, 434
        self.box(ox, oy + 10, w, h, 23, "#0C0C0F")
        self.box(ox, oy, w, h, 23, "#17181D", "#41424B")
        self.line_between([(ox, oy + 59), (ox + w, oy + 59)], "#33343F")
        for i, color in enumerate((ORANGE, "#6D524A", "#474754")):
            self.dot(ox + 28 + i * 19, oy + 30, 4.5, color)
        self.label(ox + w / 2, oy + 22, "LOCAL SESSION", align="m", size=16)
        tx, ty = ox + 30, oy + 99
        size = 27 if self.wide else 24
        cmd = demo["command"] + " \\"
        count = min(len(cmd), int(t * 55))
        self.text(tx, ty, "$", size, face="mono-bold", color=ORANGE)
        self.text(tx + 28, ty, cmd[:count], size, face="mono", color=PAPER)
        if t > .6:
            continuation = "--uri " + demo["endpoint"]
            self.text(tx + 28, ty + 35, continuation[:int((t - .6) * 73)], size,
                      face="mono", color=PAPER)
        if t > 1.11:
            self.text(tx, ty + 88, demo["url"], size, face="mono", color="#FFC59F")
        self.line_between([(tx, ty + 139), (ox + w - 30, ty + 139)], "#33343F")
        if t > 1.50:
            self.label(tx, ty + 163, "SAME DOCUMENT / READ WITH PYMONGO", size=15)
        rows = ((demo["branch"], demo["branch_value"]), (demo["seed"], demo["seed_value"]))
        for i, (name, value) in enumerate(rows):
            if t > 1.7 + i * .39:
                sy = ty + 208 + i * 51
                self.text(tx, sy, name, size, face="mono-bold", color=PAPER)
                self.text(ox + w * .52, sy, value, size, face="mono",
                          color="#FFC59F" if i == 0 else "#DBDEE7")
                self.label(ox + w - 30, sy + 6, "BRANCH" if i == 0 else "SEED",
                           align="r", size=14)
        if not self.wide:
            self.text(x, oy + h + 34, "The original fixture stays intact.", 27, color=self.muted)

    def density(self, t):
        x, y = self.left, 227 if self.wide else self.top + 97
        self.label(x, y, "MEASURED IN A LOCAL TEST", color=self.highlight)
        count = int(1000 * smooth((t - .17) / 1.68))
        self.text(x - 7, y + 38, f"{count:,}", 172 if self.wide else 151, face="bold")
        self.text(x, y + (215 if self.wide else 192), "database branches", 43, face="bold")
        self.text(x, y + (292 if self.wide else 258), "One 10,000-document seed.", 28,
                  color=self.muted)
        self.text(x, y + (336 if self.wide else 302), "One mgx process.", 28, color=self.muted)
        gx, gy = (736, 249) if self.wide else (x, y + 390)
        gw, gh = ((767, 363) if self.wide else (self.right - x, 277))
        cols, rows = 50, 20
        dx, dy = gw / cols, gh / rows
        palette = ("#D3471C", "#FF5A1F", "#F78250", "#FEA174", "#FCD0AD")
        resting = "#2A2527"
        for j in range(cols * rows):
            col, row = divmod(j, rows)
            ix, iy = gx + dx * col, gy + dy * row
            heat = (col * 23 + row * 19 + col * row) % 47
            color = palette[min(4, heat // 11)] if j < count else resting
            self.box(ix, iy, dx - 3, dy - 4, 2, color)
        self.label(gx, gy + gh + 21, "EACH TILE = ONE BRANCH", size=15)
        self.label(gx + gw, gy + gh + 21, "1,000 TOTAL", align="r", size=15)

    def cleanup(self, t):
        x, y = self.left, 230 if self.wide else self.top + 102
        self.headline(x, y, ("Run finished?", "Drop the branch."), 76 if self.wide else 70)
        self.text(x, y + (210 if self.wide else 175), "Drop it manually or let its TTL expire.",
                  29, color=self.muted, max_width=self.right - x)
        if self.wide:
            bx, by, w = 866, 240, 620
        else:
            bx, by, w = x, y + 283, self.right - x
        self.box(bx, by + 8, w, 342, 22, "#EDE7DC")
        self.box(bx, by, w, 342, 22, WHITE, LINE)
        self.label(bx + 29, by + 27, "BRANCH LIFECYCLE", size=16)
        for i, name in enumerate(BRANCHES):
            sy = by + 75 + i * 82
            self.line_between([(bx + 29, sy), (bx + w - 29, sy)], LINE)
            self.text(bx + 30, sy + 25, name, 25, face="mono-bold")
            event = ("DROPPED", "TTL EXPIRED", "DROPPED")[i]
            active = t < .60 + i * .42
            self.dot(bx + w - 207, sy + 36, 5, ORANGE if active else "#969299")
            self.label(bx + w - 30, sy + 30, "ACTIVE" if active else event, align="r",
                       color=RUST if active else MUTED)
        self.label(bx + 29, by + 361, "THE SEED STAYS AVAILABLE", color=RUST, size=16)

    def close(self, t):
        y = 260 if self.wide else self.top + 176
        center = self.center
        rise = 15 * (1 - ease(t / .48))
        self.brand(center, y + rise, 473 if self.wide else 400, center=True)
        self.text(center, y + (179 if self.wide else 172),
                  "Disposable document databases", 54 if self.wide else 44,
                  face="bold", align="m", max_width=self.right - self.left)
        self.text(center, y + (252 if self.wide else 235),
                  "For apps using supported MongoDB drivers.", 28, color=self.muted, align="m")
        w = 555 if self.wide else 605
        bx, by = center - w / 2, y + (337 if self.wide else 331)
        self.box(bx, by + 5, w, 74, 15, "#D4B39E")
        self.box(bx, by, w, 74, 15, ORANGE)
        self.text(center, by + 21, "github.com/nhrbuilds/mgx", 26,
                  face="mono-bold", color=INK, align="m")
        self.label(center, by + 118, "WRITTEN IN RUST  /  AGPL-3.0  /  BETA", align="m", size=16)


def draw_scene(cut, i, t, demo):
    methods = (Frame.hook, Frame.fanout, Frame.terminal, Frame.density,
               Frame.cleanup, Frame.close)
    dark = (True, False, True, True, False, False)
    frame = Frame(cut, dark[i])
    if i < 5:
        frame.chrome(t / (cut.beats[i] / 2), i)
    if i == 2:
        methods[i](frame, t, demo)
    else:
        methods[i](frame, t)
    return frame.image


def render_frame(cut, time, demo):
    start = 0
    for i, beats in enumerate(cut.beats):
        duration = beats / 2
        if time < start + duration or i == len(cut.beats) - 1:
            t = time - start
            frame = draw_scene(cut, i, t, demo)
            if i in (0, 1, 3) and duration - t < .23:
                # A diagonal wipe follows the leading edge of the folded mark.
                next_frame = draw_scene(cut, i + 1, 0, demo)
                width, height = frame.size
                slant = round(width * .24)
                p = smooth(1 - (duration - t) / .23)
                edge = round((width + slant + 16) * p) - slant - 16
                path = [(0, 0), (edge + slant, 0), (edge, height), (0, height)]
                mask = Image.new("L", frame.size)
                ImageDraw.Draw(mask).polygon(path, fill=255)
                frame.paste(next_frame, (0, 0), mask)
                ImageDraw.Draw(frame).line(path[1:3], fill=ORANGE, width=5)
            return frame
        start += duration


def sound_effects(cut, out):
    """Render soft, non-pitched movement sounds without music or a rhythm track."""
    n = round(cut.end * RATE)
    audio = np.zeros((n, 2), dtype=np.float32)
    rng = np.random.default_rng(8241)

    def mix(at, clip, gain, pan=0):
        i = int(at * RATE)
        if i < 0 or i >= n:
            return
        count = min(len(clip), n - i)
        audio[i:i + count, 0] += clip[:count] * gain * math.sqrt(1 - pan)
        audio[i:i + count, 1] += clip[:count] * gain * math.sqrt(1 + pan)

    def swish(seconds, reverse=False):
        """Airy broadband noise with a gentle filter sweep and soft envelope."""
        count = round(seconds * RATE)
        progress = np.linspace(0, 1, count, dtype=np.float32)
        noise = rng.normal(0, 1, count).astype(np.float32)
        start_hz, end_hz = ((7_800, 1_050) if not reverse else (1_100, 6_800))
        cutoff = start_hz * (end_hz / start_hz) ** progress
        alpha = np.exp(-2 * np.pi * cutoff / RATE)
        filtered = np.empty_like(noise)
        previous = 0.0
        for i in range(count):
            previous = alpha[i] * previous + (1 - alpha[i]) * noise[i]
            filtered[i] = previous
        filtered += noise * .035
        envelope = np.maximum(0, np.sin(np.pi * progress)) ** 1.5
        filtered *= envelope
        peak = max(float(np.max(np.abs(filtered))), 1e-6)
        return filtered / peak

    def paper_brush(seconds):
        """Irregular high-frequency fibers, shaped as a brief paper shuffle."""
        noise = rng.normal(0, 1, round(seconds * RATE)).astype(np.float32)
        grain = np.diff(np.concatenate(([0.0], noise))).astype(np.float32)
        progress = np.linspace(0, 1, len(grain), dtype=np.float32)
        texture = rng.random(len(grain)) * .45 + .55
        envelope = np.maximum(0, np.sin(np.pi * progress)) ** 1.5
        grain *= envelope * texture
        peak = max(float(np.max(np.abs(grain))), 1e-6)
        return grain / peak

    # Quiet spatial motion as the folded-page mark opens.
    mix(.42, swish(.62), .20, -.20)

    # Each new branch card slides into place with its own soft swipe.
    branch_start = sum(cut.beats[:1]) / 2 + .58
    for i in range(3):
        mix(branch_start + i * .31, swish(.24), .145, (i - 1) * .28)

    # A paper brush follows the visual fill of the 1,000-branch grid.
    density_start = sum(cut.beats[:3]) / 2 + .43
    mix(density_start, paper_brush(.72), .11, .10)

    # Swishes follow the diagonal wipes between scenes.
    at = 0.0
    for scene, beats in enumerate(cut.beats[:-1]):
        at += beats / 2
        pan = (-.45, .28, -.24, .43, 0.0)[scene]
        mix(at - .18, swish(.28, reverse=scene % 2 == 1), .21, pan)

    # The logo rises gently into place at the close.
    closing_start = sum(cut.beats[:-1]) / 2 + .16
    mix(closing_start, swish(.48, reverse=True), .15, .08)

    pcm = np.clip(np.tanh(audio * 1.15) * 32767, -32767, 32767).astype("<i2")
    with wave.open(str(out), "wb") as wav:
        wav.setparams((2, 2, RATE, 0, "NONE", "not compressed"))
        wav.writeframes(pcm.tobytes())

def encode(cut, demo, output):
    width, height = round(cut.width * SCALE), round(cut.height * SCALE)
    with TemporaryDirectory(prefix=".render-", dir=output.parent) as tmp:
        wav = Path(tmp) / "effects.wav"
        sound_effects(cut, wav)
        staging = Path(tmp) / output.name
        args = [
            "ffmpeg", "-hide_banner", "-loglevel", "error", "-y",
            "-f", "rawvideo", "-pixel_format", "rgb24", "-video_size", f"{width}x{height}",
            "-framerate", str(FPS), "-i", "-", "-i", str(wav),
            "-map", "0:v:0", "-map", "1:a:0", "-c:v", "libx264", "-threads", "3",
            "-preset", "fast", "-crf", "17", "-maxrate", "12M", "-bufsize", "24M",
            "-vf", "scale=out_color_matrix=bt709,format=yuv420p,setsar=1",
            "-colorspace", "bt709", "-color_trc", "bt709", "-color_primaries", "bt709",
            "-c:a", "aac", "-b:a", "192k", "-ar", str(RATE),
            "-movflags", "+faststart", "-use_editlist", "0", str(staging),
        ]
        with subprocess.Popen(args, stdin=subprocess.PIPE) as proc:
            with proc.stdin as pipe:
                for i in range(round(cut.end * FPS)):
                    pipe.write(render_frame(cut, i / FPS, demo).tobytes())
            if proc.wait():
                raise RuntimeError(f"FFmpeg encode failed with exit code {proc.returncode}")
        staging.replace(output)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cut", choices=CUTS)
    parser.add_argument("--out", type=Path)
    parser.add_argument("--still", type=float, help="Render a PNG at the given time instead")
    args = parser.parse_args()
    cut = CUTS[args.cut]
    demo = json.loads((HERE / "demo.json").read_text())
    if args.still is None:
        encode(cut, demo, args.out or HERE / f"mgx-launch-{args.cut}.mp4")
    else:
        if args.out is None or not 0 <= args.still < cut.end:
            parser.error("--still needs --out and a time within the cut")
        render_frame(cut, args.still, demo).save(args.out)
