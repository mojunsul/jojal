import glob,re,base64,io,numpy as np
from PIL import Image
for f in sorted(glob.glob("px-*.bgra")):
    W,H=map(int,re.search(r"(\d+)x(\d+)\.bgra",f).groups()); im=Image.fromarray(np.fromfile(f,np.uint8).reshape(H,W,4)[:,:,2::-1])
    print(f, "빈 곳", [int(np.asarray(im)[H*3//4:].std()), int(np.asarray(im)[:,W*3//4:].std())])
    k=W/3420
    if "-1-" in f and "auto" in f: continue
    for name,(x,y,w,h) in {"code":(40,40,760,240),"web":(1830,40,760,240)}.items():
        b=io.BytesIO(); im.crop((int(x*k),int(y*k),int((x+w)*k),int((y+h)*k))).save(b,"PNG",optimize=True); s=base64.b64encode(b.getvalue()).decode()
        for i in range(0,len(s),6000): print(f"PNG {f[3:-5]}-{name} 0 0 {i//6000} {s[i:i+6000]}")
