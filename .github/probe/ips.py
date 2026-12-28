# Mac 종료 보고서에서 꺼진 스레드와, 그때 다른 스레드가 하던 일을 뽑는다.
import json, sys
text = open(sys.argv[1]).read().split("\n", 1)[1]
d = json.loads(text)
print(d.get("exception"), d.get("asi"), d.get("vmRegionInfo", "")[:400])
images = d["usedImages"]
for i, th in enumerate(d["threads"]):
    hit = th.get("triggered")
    print(f"-- thread {i} {'(꺼짐)' if hit else ''} {th.get('name') or th.get('queue') or ''}")
    for f in th["frames"][: 22 if hit else 9]:
        print("  ", images[f["imageIndex"]].get("name"), str(f.get("symbol"))[:110])
