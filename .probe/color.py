# 받는 쪽에서 밝기를 보고 색을 되살리면 얼마나 나아지나
import sys; exec(open(".probe/score.py").read().split("for name,(get,n) in scenes.items()")[0])
from PIL import ImageDraw,ImageFont
def grid(c,H,W):
    yy=(np.arange(H)+.5)/2-.5; xx=(np.arange(W)+.5)/2-.5; return yy,xx
def cells(y,U,V):
    y,U,V=[a.astype(np.float32) for a in (y,U,V)]; h,w=U.shape; L=y.reshape(h,2,w,2).mean((1,3)); return y,U,V,L
def bil(c,W,H): return np.asarray(Image.fromarray(c.astype(np.float32)).resize((W,H),Image.BILINEAR))
def near(c,H,W,dy,dx):
    h,w=c.shape; return c[np.clip(np.arange(H)//2+dy,0,h-1)][:,np.clip(np.arange(W)//2+dx,0,w-1)]
def spl(d): d=abs(d); return np.where(d<.5,.75-d*d,np.where(d<1.5,.5*(1.5-d)**2,0)).astype(np.float32)
def off(n): return np.where(np.arange(n)%2==0,-.25,.25)
def fit_(y,U,V,eps,inject,slack=.5):
    y,U,V,L=cells(y,U,V); H,W=y.shape; ml=vl=0; mc=[0,0]; cv=[0,0]; lo=[999,999]; hi=[-9,-9]
    for dy in(-1,0,1):
        for dx in(-1,0,1):
            w=spl(dy-off(H))[:,None]*spl(dx-off(W))[None]; l=near(L,H,W,dy,dx); ml=ml+w*l; vl=vl+w*l*l
            for k,C in enumerate((U,V)): c=near(C,H,W,dy,dx); mc[k]=mc[k]+w*c; cv[k]=cv[k]+w*l*c; lo[k]=np.minimum(lo[k],c); hi[k]=np.maximum(hi[k],c)
    vl=vl-ml*ml; out=[]
    for k,C in enumerate((U,V)):
        a=(cv[k]-ml*mc[k])/(vl+eps); o=bil(C,W,H)+a*(y-bil(L,W,H)) if inject else mc[k]+a*(y-ml); ex=(hi[k]-lo[k])*slack; out.append(np.clip(np.clip(o,lo[k]-ex,hi[k]+ex),0,255))
    return out
def joint(y,U,V,sig):
    y,U,V,L=cells(y,U,V); H,W=y.shape; n=su=sv=0
    for dy in(-1,0,1):
        for dx in(-1,0,1):
            w=spl(dy-off(H))[:,None]*spl(dx-off(W))[None]*(np.exp(-(near(L,H,W,dy,dx)-y)**2/(2*sig*sig))+.02); n=n+w; su=su+w*near(U,H,W,dy,dx); sv=sv+w*near(V,H,W,dy,dx)
    return su/n,sv/n
def full(y,u,v): l=1.164383*(y.astype(float)-16); u=u-128.; v=v-128.; return Image.fromarray(np.clip(np.stack([l+1.596*v,l-.3918*u-.813*v,l+2.017*u],2)+.5,0,255).astype(np.uint8))
def four(y,U,V,eps,slack):
    y,U,V,L=cells(y,U,V); H,W=y.shape; ml=vl=0; mc=[0,0]; cv=[0,0]; lo=[999,999]; hi=[-9,-9]; sy=np.arange(H)%2*2-1; sx=np.arange(W)%2*2-1; h,w=U.shape
    pick=lambda c,a,b: c[np.clip(np.arange(H)//2+(sy if a else 0),0,h-1)][:,np.clip(np.arange(W)//2+(sx if b else 0),0,w-1)]
    for a in(0,1):
        for b in(0,1):
            k_=(.25 if a else .75)*(.25 if b else .75); l=pick(L,a,b); ml=ml+k_*l; vl=vl+k_*l*l
            for k,C in enumerate((U,V)): c=pick(C,a,b); mc[k]=mc[k]+k_*c; cv[k]=cv[k]+k_*l*c; lo[k]=np.minimum(lo[k],c); hi[k]=np.maximum(hi[k],c)
    vl=vl-ml*ml; out=[]
    for k in(0,1): ex=(hi[k]-lo[k])*slack; out.append(np.clip(np.clip(mc[k]+(cv[k]-ml*mc[k])/(vl+eps)*(y-ml),lo[k]-ex,hi[k]+ex),0,255))
    return out
ways={"지금":rgb,"아홉 칸":lambda y,u,v:full(y,*fit_(y,u,v,16,True))}
for e,k in((16,.5),(16,1.),(8,1.),(32,1.)): ways[f"네 칸 {e}/{k}"]=(lambda e,k:lambda y,u,v:full(y,*four(y,u,v,e,k)))(e,k)
F="/System/Library/Fonts/"
def web():
    im=Image.new("RGB",(SW,SH),(255,255,255)); d=ImageDraw.Draw(im); k=lambda s:ImageFont.truetype(F+"AppleSDGothicNeo.ttc",s); cs=[(20,60,200),(200,30,30),(0,120,60),(230,100,0),(130,40,180),(30,30,30),(0,140,190),(190,0,110)]
    for c in range(3):
        for r in range(56): d.text((60+c*1130,30+r*39),"화면 공유 Link text 0123 색 있는 글자 readable",font=k(28 if r%3 else 32),fill=cs[(r+c*3)%8])
    return np.asarray(im)
def dark():
    im=Image.new("RGB",(SW,SH),(22,24,28)); d=ImageDraw.Draw(im); m=ImageFont.truetype(F+"Menlo.ttc",26); cs=[(255,90,90),(90,200,255),(255,210,90),(130,230,130),(220,140,255),(230,230,230),(80,130,255),(255,120,200)]
    for r in range(62):
        for c in range(9): d.text((40+c*376,20+r*35),["let value = 42;","error: E0308","fn on_share()","-> Result<()>","warning: unused"][(r*2+c)%5],font=m,fill=cs[(r+c)%8])
    return np.asarray(im)
W_,D_=web(),dark(); base=scenes; scenes={}
for n,g in(("편집기 글자(실제로 찍은 것)",code),("흰 바탕 색 글자",W_),("검은 바탕 색 글자",D_)): scenes[n]=((lambda g:lambda i:g)(g),1)
scenes["스크롤하는 편집기"]=base["스크롤하는 글자"]; scenes["스크롤하는 흰 바탕 색 글자"]=(lambda i:np.roll(W_,-20*i,0),N)
for n in base:
    if n.startswith("동영상"): scenes[n]=base[n]
import time
for name,(get,n) in scenes.items():
    still=n==1; keys=[0] if still else list(KEEP)[::12]; ref={k:Image.fromarray(get(k)).resize((W,H),L) for k in keys}; r420={k:to420(ref[k]) for k in keys}
    print(f"## {name}")
    def score(t,fr):
        o=[]
        for w,f in ways.items():
            im={k:f(*fr[k]) for k in keys}; o.append(f"{w} {ss2([ref[k] for k in keys],[im[k] for k in keys]):.1f}/{np.mean([psnr(A(im[k]),A(ref[k])) for k in keys]):.1f}dB")
        print(f"  {t}: "+" | ".join(o),flush=True)
    score("압축 전",r420); fr=shrink(get,n,False)
    for m in((5.19,) if still else (5.19,8.6) if "만화" in name else (8.6,)):
        d=vt("v.nv12","lowh52fps",m,"still:3" if still else "move:3","vv"); d={f:x for f,x in d[-1:]} if still else {f:x for f,x in d}; score(f"받은 그림 {m}Mbps",d)
    if still:
        b=(40,20,520,240); png(name.replace(" ","_")+"-ref",ref[0],b)
        for w in("지금","아홉 칸","네 칸 16/0.5","네 칸 16/1.0"): png(name.replace(" ","_")+"-"+w.replace(" ","_").replace("/","-"),ways[w](*d[max(d)]),b)
