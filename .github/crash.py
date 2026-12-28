"""앱을 디버거(cdb) 아래에서 되풀이해 켜고, 메모리 오류가 나면 콜 스택을 남긴다."""
import subprocess, sys, tempfile, time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
exe, sym = Path(sys.argv[1]).resolve(), Path(sys.argv[1]).resolve().parent
cdb = r"C:\Program Files (x86)\Windows Kits\10\Debuggers\x64\cdb.exe"
work = Path(tempfile.mkdtemp())
end = time.time() + 150
def one(i):
    if time.time() > end: return None
    home, out = work / f"h{i}", work / f"o{i}.txt"
    cmds = "sxd ibp; sxd cpr; sxn eh; sxe -c \".echo CRASHED; .exr -1; kn 40; .echo THREADS; ~*k 12; q\" av; g"
    with open(out, "wb") as f:
        p = subprocess.Popen([cdb, "-y", str(sym), "-lines", "-c", cmds, str(exe), "--home", str(home)], stdout=f, stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL)
        try: p.wait(14)
        except subprocess.TimeoutExpired: subprocess.run(["taskkill", "/T", "/F", "/PID", str(p.pid)], capture_output=True)
    return out.read_text("utf-8", "replace")
with ThreadPoolExecutor(4) as ex: outs = [o for o in ex.map(one, range(400)) if o]
crashed = [o for o in outs if "\nCRASHED" in o]
print(f"SUMMARY n={len(outs)} crashed={len(crashed)}")
for o in crashed[:6]:
    print("=== CRASH"); print("\n".join(l[:190] for l in o[o.index("\nCRASHED"):].splitlines()[:230]))
if not crashed: print(outs[0][-3000:])
