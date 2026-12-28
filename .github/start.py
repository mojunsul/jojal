"""앱을 되풀이해 켜서 꺼지는지 본다: start.py zip 방식"""
import collections, os, subprocess, sys, tempfile, time, zipfile
from pathlib import Path
mode = sys.argv[2]
work = Path(tempfile.mkdtemp()); zipfile.ZipFile(sys.argv[1]).extractall(work)
exe = work / "Jojal/Jojal.exe"
extra = {"software": ["--renderer", "software"], "bench": ["--bench", "--seconds", "5"], "benchloop": ["--bench", "--seconds", "5", "--source", "loopback"]}.get(mode, [])
k = 1 if mode.startswith("one") else 3
codes, when, tails, n, rnd = collections.Counter(), [], collections.Counter(), 0, 0
end = time.time() + float(os.environ.get('SECS', '170'))
while time.time() < end:
    rnd += 1; apps = []
    for i in range(k):
        home = work / f"h{rnd}-{i}"
        apps.append([home, time.time(), subprocess.Popen([exe, "--home", home, *extra], creationflags=subprocess.DETACHED_PROCESS | 0x04000000, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL), None])
        if mode == "spread": time.sleep(1.5)
    stop = time.time() + (2.5 if mode.startswith("one") else 9)
    while time.time() < stop and any(a[3] is None for a in apps):
        for a in apps:
            if a[3] is None and a[2].poll() is not None: a[3] = time.time() - a[1]
        time.sleep(0.02)
    for home, _, p, t in apps:
        n += 1
        if t is None: p.kill(); codes["살아 있음"] += 1; continue
        codes[hex(p.returncode & 0xffffffff)] += 1
        if p.returncode: when.append(round(t, 2)); log = home / "logs/jojal.log"; tails[(log.read_text("utf-8").strip().splitlines() or ["(빈 로그)"])[-1][22:70] if log.exists() else "(로그 없음)"] += 1
print(f"SUMMARY {mode} n={n} {dict(codes)}\nTIMES {sorted(when)[:60]}\nTAILS {tails.most_common(6)}")
