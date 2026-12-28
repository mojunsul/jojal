#!/usr/bin/env python3
"""앱 아이콘을 그린다: 초록 바탕에 참새 옆얼굴 (이슈 #62에서 정한 디자인).

    python3 packaging/icon/make_icon.py      # Pillow 필요

만든 파일은 crates/app/assets/(설치 창 그림은 packaging/windows/)에 두고 저장소에 함께 넣는다. 빌드할 때는 이 스크립트가 필요 없다.
32px 이하는 눈의 반짝임을 빼고 눈을 키운 단순한 그림을 쓴다.
"""
import math
import re
from pathlib import Path

from PIL import Image, ImageDraw

OUT = Path(__file__).resolve().parents[2] / "crates/app/assets"
GREEN, BROWN, CREAM = "#6FA08E", "#7A4528", "#FBF6EE"
BEAK, INK = "#2B211C", "#1E1714"
# 512 × 512 그림판 위의 모양. 왼쪽과 아래는 아이콘 밖으로 잘린다.
CAP = "M-90 312A265 265 0 0 1 440 286C352 262 250 262 168 292 92 320 20 366 -60 420Z"
BILL = "M426 236L500 288L430 344C438 310 438 270 426 236Z"
CHEEK = "M150 372C168 336 226 326 258 352 288 378 276 432 232 446 184 460 134 420 150 372Z"


def arc(p0, r, p1):
    """p0에서 p1까지 시계 방향으로 도는 반지름 r의 짧은 호 (SVG의 A r r 0 0 1)."""
    (x0, y0), (x1, y1) = p0, p1
    dx, dy = x1 - x0, y1 - y0
    d = math.hypot(dx, dy)
    h = math.sqrt(max(r * r - d * d / 4, 0))
    cx, cy = (x0 + x1) / 2 - dy / d * h, (y0 + y1) / 2 + dx / d * h
    a0, a1 = math.atan2(y0 - cy, x0 - cx), math.atan2(y1 - cy, x1 - cx)
    if a1 < a0:
        a1 += 2 * math.pi
    return [(cx + r * math.cos(a0 + (a1 - a0) * i / 200), cy + r * math.sin(a0 + (a1 - a0) * i / 200)) for i in range(1, 201)]


def outline(path):
    """위 모양들에 쓴 SVG 명령(M L A C Z)만 읽어 점으로 편다."""
    points = []
    for cmd, args in re.findall(r"([MLACZ])([^MLACZ]*)", path):
        n = [float(v) for v in re.findall(r"-?[\d.]+", args)]
        if cmd in "ML":
            points.append((n[0], n[1]))
        elif cmd == "A":
            points += arc(points[-1], n[0], (n[5], n[6]))
        elif cmd == "C":
            for k in range(0, len(n), 6):
                p = [points[-1], (n[k], n[k + 1]), (n[k + 2], n[k + 3]), (n[k + 4], n[k + 5])]
                for i in range(1, 101):
                    t, u = i / 100, 1 - i / 100
                    w = (u**3, 3 * u * u * t, 3 * u * t * t, t**3)
                    points.append(tuple(sum(a * q[j] for a, q in zip(w, p)) for j in (0, 1)))
    return points


def paint(side, small=False):
    """한 변이 side인 네모 그림. 모서리는 아직 둥글지 않다."""
    k = side / 512

    def circle(d, x, y, r, color):
        d.ellipse([(x - r) * k, (y - r) * k, (x + r) * k, (y + r) * k], fill=color)

    art = Image.new("RGB", (side, side), GREEN)
    d = ImageDraw.Draw(art)
    circle(d, 176, 312, 262, CREAM)
    for path, color in ((CAP, BROWN), (BILL, BEAK), (CHEEK, INK)):
        d.polygon([(x * k, y * k) for x, y in outline(path)], fill=color)
    if small:
        circle(d, 312, 222, 40, INK)
    else:
        circle(d, 318, 222, 30, INK)
        circle(d, 328, 212, 9, CREAM)
    return art


def draw(size, margin=0.0):
    """size 크기 그림. margin은 둥근 사각형 바깥 여백의 비율 (Mac 아이콘은 여백을 둔다)."""
    n = max(size * 8, 2048)  # 크게 그린 뒤 줄여서 가장자리를 매끈하게
    pad = round(round(size * margin) * n / size)
    side = n - 2 * pad
    k = side / 512
    art = paint(side, small=size <= 32)

    mask = Image.new("L", (side, side), 0)
    ImageDraw.Draw(mask).rounded_rectangle((0, 0, side - 1, side - 1), radius=114 * k, fill=255)
    out = Image.new("RGBA", (n, n), (0, 0, 0, 0))
    out.paste(art, (pad, pad), mask)
    # 투명한 곳의 색이 가장자리에 섞이지 않게 미리 곱해서 줄인다.
    return out.convert("RGBa").resize((size, size), Image.LANCZOS).convert("RGBA")


OUT.mkdir(parents=True, exist_ok=True)
mac = {s: draw(s, 100 / 1024) for s in (32, 64, 128, 256, 512, 1024)}
mac[1024].save(OUT / "jojal.icns", append_images=[mac[s] for s in mac if s != 1024])
win = {s: draw(s) for s in (16, 24, 32, 48, 64, 128, 256)}
win[256].save(OUT / "jojal.ico", sizes=[(s, s) for s in win], append_images=[win[s] for s in win if s != 256])
win[256].save(OUT / "icon.png", optimize=True)

# Windows 설치 창의 마지막 화면 왼쪽에 놓는 세로 그림. 같은 참새가 아래에 앉는다.
w, h = 328, 628
tall = Image.new("RGB", (w * 4, h * 4), GREEN)
tall.paste(paint(w * 4), (0, (h - w) * 4))
tall.resize((w, h), Image.LANCZOS).save(OUT.parents[2] / "packaging/windows/wizard.png", optimize=True)
