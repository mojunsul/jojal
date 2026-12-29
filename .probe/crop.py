# r-XX.yuv에서 조각을 잘라 base64 PNG로
import sys,base64,io,numpy as np
from PIL import Image
tag,times=sys.argv[1],[int(v) for v in sys.argv[2].split(",")]; w,h=1660,1080
x,y,cw,ch=(int(v) for v in sys.argv[3].split(","))
for t in times:
    try: d=np.fromfile(f"r-{t:02}.yuv",np.uint8)
    except Exception as e: print("없음",t); continue
    Y=d[:w*h].reshape(h,w); n=sum((int(Y[12,24*b+12])>125)<<b for b in range(16))
    U,V=[d[w*h+i*w*h//4:][:w*h//4].reshape(h//2,w//2).repeat(2,0).repeat(2,1) for i in (0,1)]
    l=1.164383*(Y.astype(float)-16);u=U-128.;v=V-128.
    im=np.clip(np.stack([l+1.596*v,l-.3918*u-.813*v,l+2.017*u],2)+.5,0,255).astype(np.uint8)[y:y+ch,x:x+cw]
    b=io.BytesIO(); Image.fromarray(im).save(b,"PNG",optimize=True); s=base64.b64encode(b.getvalue()).decode()
    for i in range(0,len(s),6000): print(f"PNG {tag} {t} {n} {i//6000} {s[i:i+6000]}")
