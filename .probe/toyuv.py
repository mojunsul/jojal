# BGRA 장들을 max 1920x1080 안의 NV12로 줄여 한 파일로 (Lanczos)
import sys,numpy as np
from PIL import Image
d,out=sys.argv[1:3]; W,H,n=map(int,open(d+"/size").read().split())
mw,mh=(int(v) for v in (sys.argv[3] if len(sys.argv)>3 else "1920x1080").split("x"))
s=min(mw/W,mh/H,1); w,h=int(round(W*s))&~1,int(round(H*s))&~1
f=open(out,"wb")
for i in range(n):
    a=np.fromfile(f"{d}/f{i:04}.bgra",np.uint8).reshape(H,W,4)[:,:,2::-1]; im=Image.fromarray(a)
    if (w,h)!=(W,H): im=im.resize((w,h),Image.LANCZOS)
    r,g,b=[c.astype(np.float32) for c in np.moveaxis(np.asarray(im),2,0)]
    y=16+(65.738*r+129.057*g+25.064*b)/256; u=128+(-37.945*r-74.494*g+112.439*b)/256; v=128+(112.439*r-94.154*g-18.285*b)/256
    ds=lambda p:p.reshape(h//2,2,w//2,2).mean((1,3))
    q=lambda p:np.clip(p+.5,0,255).astype(np.uint8)
    f.write(q(y).tobytes()); f.write(np.stack([q(ds(u)),q(ds(v))],2).tobytes())
open(out+".size","w").write(f"{w} {h} {n}")
