#!/usr/bin/env python3
"""임시 아이콘을 그린다 (디자인은 M6에서 다시). 말풍선 두 개가 조잘조잘 이야기하는 모양.

    python3 packaging/icon/make_icon.py      # Pillow 필요

만든 파일은 crates/app/assets/에 두고 저장소에 함께 넣는다. 빌드할 때는 이 스크립트가 필요 없다.
"""
from pathlib import Path

from PIL import Image, ImageDraw

OUT = Path(__file__).resolve().parents[2] / "crates/app/assets"
S = 4  # 크게 그린 뒤 줄여서 가장자리를 매끈하게
TOP, BOTTOM = (112, 156, 255), (64, 104, 235)
WHITE, SOFT = (255, 255, 255, 255), (200, 216, 255, 255)


def bubble(d, box, color, tail_right):
    x0, y0, x1, y1 = (v * S for v in box)
    d.rounded_rectangle((x0, y0, x1, y1), radius=(y1 - y0) * 0.42, fill=color)
    w = (y1 - y0) * 0.34
    x = x1 - w * 1.7 if tail_right else x0 + w * 1.7
    tip = x + w * 1.0 if tail_right else x - w * 1.0
    d.polygon([(x - w * 0.7, y1 - w * 0.6), (x + w * 0.7, y1 - w * 0.6), (tip, y1 + w * 0.75)], fill=color)


def draw(margin):
    """1024 크기 그림. margin은 둥근 사각형 바깥 여백 (Mac 아이콘은 여백을 둔다)."""
    n = 1024 * S
    grad = Image.new("RGBA", (1, n))
    for y in range(n):
        t = y / n
        grad.putpixel((0, y), tuple(round(a + (b - a) * t) for a, b in zip(TOP, BOTTOM)) + (255,))
    mask = Image.new("L", (n, n), 0)
    m = margin * S
    ImageDraw.Draw(mask).rounded_rectangle((m, m, n - m, n - m), radius=(n - 2 * m) * 0.225, fill=255)
    img = Image.new("RGBA", (n, n), (0, 0, 0, 0))
    img.paste(grad.resize((n, n)), (0, 0), mask)

    art = Image.new("RGBA", (n, n), (0, 0, 0, 0))
    d = ImageDraw.Draw(art)
    bubble(d, (430, 250, 820, 500), SOFT, tail_right=True)
    bubble(d, (200, 440, 680, 740), WHITE, tail_right=False)
    for i, h in enumerate((70, 140, 90)):  # 말소리 막대
        cx, cy = (440 + (i - 1) * 92) * S, 590 * S
        d.rounded_rectangle((cx - 22 * S, cy - h * S / 2, cx + 22 * S, cy + h * S / 2), radius=22 * S, fill=BOTTOM + (255,))
    # 여백이 있으면 그림도 같은 비율로 줄인다
    k = (1024 - 2 * margin) / 1024
    side = round(n * k)
    art = art.resize((side, side), Image.LANCZOS)
    img.alpha_composite(art, (round(m), round(m)))
    return img.resize((1024, 1024), Image.LANCZOS)


OUT.mkdir(parents=True, exist_ok=True)
draw(100).save(OUT / "jojal.icns")
full = draw(16)
full.save(OUT / "jojal.ico", sizes=[(s, s) for s in (16, 24, 32, 48, 64, 128, 256)])
full.resize((256, 256), Image.LANCZOS).save(OUT / "icon.png", optimize=True)
