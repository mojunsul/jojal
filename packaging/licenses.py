#!/usr/bin/env python3
"""앱에 들어간 오픈소스 라이브러리의 라이선스 글을 모은다 (배포할 때 함께 줘야 함).

    python packaging/licenses.py <타깃> <나갈 파일>      # 앱을 빌드한 뒤에
"""
import json
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
NAMES = ("license", "licence", "copying", "copyright", "notice")


def run(*args):
    return subprocess.run(args, cwd=ROOT, check=True, capture_output=True, encoding="utf-8").stdout


def texts(folder):
    files = (f for f in sorted(folder.iterdir()) if f.is_file() and f.name.lower().startswith(NAMES))
    return [f.read_text("utf-8", "replace").strip() for f in files]


target, out = sys.argv[1], Path(sys.argv[2])
tree = run("cargo", "tree", "--locked", "-p", "jojal-app", "--target", target,
           "-e", "normal", "--prefix", "none", "--no-dedupe", "-f", "{p}")
used = {tuple(line.split()[:2]) for line in tree.splitlines() if line.strip()}
meta = json.loads(run("cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", target))

parts = ["Jojal에 들어간 오픈소스 라이브러리와 라이선스"]


def add(title, bodies):
    parts.append(f"==== {title} ====\n" + ("\n\n".join(bodies) or "(라이선스 글이 따로 오지 않음. 같은 종류의 글은 다른 항목에 있음)"))


# libwebrtc는 미리 빌드된 것을 받아 쓰고, 그 안에 든 라이브러리의 라이선스가 LICENSE.md에 모여 있다.
webrtc = sorted(ROOT.glob("target/**/LICENSE.md"))
if not webrtc:
    sys.exit("libwebrtc의 LICENSE.md를 찾지 못함 (먼저 앱을 빌드해야 함)")
add("libwebrtc", [webrtc[0].read_text("utf-8", "replace").strip()])

docs = Path(run("rustc", "--print", "sysroot").strip()) / "share/doc/rust"
add("Rust 표준 라이브러리 (MIT OR Apache-2.0)", [f.read_text("utf-8", "replace").strip()
                      for n in ("COPYRIGHT", "LICENSE-MIT") if (f := docs / n).exists()])

for p in sorted(meta["packages"], key=lambda p: (p["name"], p["version"])):
    if (p["name"], "v" + p["version"]) in used and not p["name"].startswith("jojal-"):
        add(f"{p['name']} {p['version']} ({p['license'] or '?'})", texts(Path(p["manifest_path"]).parent))

out.write_text("\n\n\n".join(parts) + "\n", "utf-8")
print(f"{out}: 라이브러리 {len(parts) - 1}개, {out.stat().st_size // 1024}KB")
