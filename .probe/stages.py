# 단계마다 "같은 장면을 제대로 1080으로 줄인 그림"과 견주기
import glob,re,sys,base64,io,subprocess,os,numpy as np
from PIL import Image
L=Image.LANCZOS
def bgra(p):
    W,H=map(int,re.search(r"(\d+)x(\d+)\.bgra",p).groups()); return Image.fromarray(np.fromfile(p,np.uint8).reshape(H,W,4)[:,:,2::-1])
A=lambda i:np.asarray(i,np.float64)
Y=lambda a:a@np.array([.299,.587,.114])
def psnr(a,b): return 10*np.log10(65025/max(((a-b)**2).mean(),1e-6))
def fit(w,h): s=min(1920/w,1080/h,1); return int(round(w*s))&~1,int(round(h*s))&~1
class Ref:
    def __init__(s,im):
        s.im=im; s.a=A(im); w,h=im.size; s.t=[]
        for p in range(300,1080,30):
            q=im.resize((round(w*p/1080),round(h*p/1080)),L).resize((w,h),L); s.t.append((p,psnr(Y(A(q)),Y(s.a)),psnr(A(q),s.a)))
    def eff(s,v,k): # 같은 만큼 다른, 제대로 줄인 그림의 줄 수
        xs=[t[k] for t in s.t]; ps=[t[0] for t in s.t]
        return "1050+" if v>xs[-1] else "300-" if v<xs[0] else str(int(np.interp(v,xs,ps)))+"p"
    def say(s,name,im):
        if im.size!=s.im.size: im=im.resize(s.im.size,Image.BICUBIC)
        a=A(im); y,c=psnr(Y(a),Y(s.a)),psnr(a,s.a); print(f"  {name:34} 밝기 {y:5.1f}dB = {s.eff(y,1):6} | 색까지 {c:5.1f}dB = {s.eff(c,2)}"); return y
class Ref2(Ref): # 제대로 1080을 제대로 키운 그림이 기준
    def __init__(s,im,big):
        s.im=im.resize(big,L); s.a=A(s.im); w,h=im.size; s.t=[]
        for p in range(300,1080,60):
            q=im.resize((round(w*p/1080),round(h*p/1080)),L).resize(big,L); s.t.append((p,psnr(Y(A(q)),Y(s.a)),psnr(A(q),s.a)))
def to420(im):
    a=A(im); r,g,b=np.moveaxis(a,2,0); h,w=r.shape; ds=lambda p:p.reshape(h//2,2,w//2,2).mean((1,3)); q=lambda p:np.clip(p+.5,0,255).astype(np.uint8)
    return q(16+(65.738*r+129.057*g+25.064*b)/256),q(ds(128+(-37.945*r-74.494*g+112.439*b)/256)),q(ds(128+(112.439*r-94.154*g-18.285*b)/256))
def rgb(y,u,v):
    h,w=y.shape; up=lambda c:np.asarray(Image.fromarray(c.astype(np.float32)).resize((w,h),Image.BILINEAR),np.float64)
    l=1.164383*(y.astype(float)-16);u=up(u)-128;v=up(v)-128; return Image.fromarray(np.clip(np.stack([l+1.596*v,l-.3918*u-.813*v,l+2.017*u],2)+.5,0,255).astype(np.uint8))
def nv12(p,w,h):
    d=np.fromfile(p,np.uint8); c=d[w*h:].reshape(h//2,w//2,2); return d[:w*h].reshape(h,w),c[:,:,0],c[:,:,1]
def wr(path,frames):
    with open(path,"wb") as f:
        for y,u,v in frames: f.write(y.tobytes()); f.write(np.stack([u,v],2).tobytes())
    h,w=frames[0][0].shape; open(path+".size","w").write(f"{w} {h} {len(frames)}")
def app(im,old=False): # 앱의 줄이기(libyuv)
    a=np.full((im.height,im.width,4),255,np.uint8); a[:,:,:3]=np.asarray(im)[:,:,::-1]; a.tofile("t.bgra"); e=subprocess.run(["./labconv","t.bgra",str(im.width),str(im.height),"t.rgba"],capture_output=True,text=True,env={**os.environ,**({"JOJAL_OLD":"1"} if old else {})}).stderr.strip()
    w,h=fit(im.width&~1,im.height&~1); return Image.fromarray(np.fromfile("t.rgba",np.uint8).reshape(h,w,4)[:,:,:3]),e
def draw(im,f=2.06): # 받는 쪽: 삼차식으로 키우기
    def w(x,c=.75): x=np.abs(x); return np.where(x<1,((2-c)*x+(c-3))*x*x+1,np.where(x<2,((-c*x+5*c)*x-8*c)*x+4*c,0))
    def r(a,n):
        k=a.shape[0]; c=(np.arange(n)+.5)*k/n-.5; o=0
        for d in range(-1,3): i=np.floor(c).astype(int)+d; o=o+np.take(a,np.clip(i,0,k-1),0)*w(i-c).reshape(-1,1,1)
        return o
    a=A(im); a=r(a,int(im.height*f)); a=r(a.transpose(1,0,2),int(im.width*f)).transpose(1,0,2); return Image.fromarray(np.clip(a+.5,0,255).astype(np.uint8))
def vt(path,mode,mbps,plan,tag):
    for f in glob.glob(f"{tag}-*.nv12"): os.remove(f)
    print("   ",subprocess.run(["./vt",path,mode,str(mbps),plan,tag],capture_output=True,text=True).stdout.strip().replace("\n"," ")[:420]); w,h,_=map(int,open(path+".size").read().split())
    return [(int(f.split("-")[-1][:-5]),nv12(f,w,h)) for f in sorted(glob.glob(f"{tag}-*.nv12"),key=lambda f:int(f.split("-")[-2]))]
def png(name,im,box):
    b=io.BytesIO(); im.crop(box).save(b,"PNG",optimize=True); s=base64.b64encode(b.getvalue()).decode()
    for i in range(0,len(s),6000): print(f"PNG {name} 0 0 {i//6000} {s[i:i+6000]}")
if sys.argv[1]=="still":
    for kind,title in((0,"화면 전체 공유"),(1,"창 공유(창이 화면을 다 채움)")):
        true=bgra(glob.glob(f"st-{kind}-best-[0-9]*.bgra")[0]); now=bgra(glob.glob(f"st-{kind}-nominal-[0-9]*.bgra")[0]); size=fit(*true.size); print("  찍은 것끼리", "%.1fdB"%psnr(A(now),A(true)) if now.size==true.size else "크기 다름"); now=true if now.size==true.size else now; R=Ref(true.resize(size,L)); bx=(20,20,780,270)
        print(f"## {title}: 실제 {true.size}, 지금 찍는 것 {now.size}, 기준 {size}"); png(f"k{kind}-ref",R.im,bx)
        p7=R.im.resize((round(size[0]*720/1080),720),L).resize(size,L); R.say("제대로 줄인 720p",p7); png(f"k{kind}-720",p7,bx)
        R.say("기준을 4:2:0으로만",rgb(*to420(R.im)))
        for n,src in(("지금",now),("고친 뒤",true)):
            im,e=app(src,n=='지금'); print("   앱의 바꾸기와 줄이기:",e); R.say(n+": 찍고 줄인 뒤",im); png(f"k{kind}-{'now' if n=='지금' else 'new'}-in",im,bx)
            y=to420(im); wr("s.nv12",[y]); R.say(n+": 4:2:0까지",rgb(*y)); d=vt("s.nv12","lowh52fps",5.19 if size[0]>1000 else 3,"still:2,still:3",f"v{kind}"); o=rgb(*d[-1][1]); R.say(n+": 압축하고 푼 뒤",o); big=(int(size[0]*2.06),int(size[1]*2.06)); R2=Ref2(R.im,big); R2.say(n+": 전체 화면에 그린 뒤",draw(o)); png(f"k{kind}-{'now' if n=='지금' else 'new'}-out",o,bx)
        pass
    # 창이 작을 때: 가운데 972x656 자리만 쓰는 창
    true=bgra(glob.glob("st-1-best-[0-9]*.bgra")[0]).crop((0,0,1944,1312)); now=bgra(glob.glob("st-1-nominal-[0-9]*.bgra")[0]).crop((0,0,972,656)); size=fit(*true.size); R=Ref(true.resize(size,L)); print(f"## 작은 창 972x656: 기준 {size}"); bx=(20,20,780,270); png("w-ref",R.im,bx)
    for n,src in(("지금",now),("고친 뒤",true)):
        im,e=app(src,n=='지금'); R.say(n+": 찍고 줄인 뒤",im); y=to420(im); wr("s.nv12",[y]); d=vt("s.nv12","lowh52fps",1.85 if n=="지금" else 4.99,"still:2,still:3","vw"); o=rgb(*d[-1][1]); R.say(n+": 압축하고 푼 뒤",o); png(f"w-{'now' if n=='지금' else 'new'}-out",o.resize(size,Image.BICUBIC),bx)
else:
    clip,name=sys.argv[2:4]; n=300; ff=__import__("imageio_ffmpeg").get_ffmpeg_exe()
    raw=subprocess.run([ff,"-v","error",*(["-ss","30"] if "bbb" in name else []),"-i",clip,"-frames:v",str(n),"-vf","scale=1920:1080","-r","60" if "bbb" in name else "50","-f","rawvideo","-pix_fmt","rgb24","-"],capture_output=True).stdout
    v=np.frombuffer(raw,np.uint8).reshape(-1,1080,1920,3); print(f"## 영상 {name}: {len(v)}장"); W,H=1660,1080; vh=934; top=(H-vh)//2
    def page(im): o=Image.new("RGB",(W,H)); o.paste(im,(0,top)); return o
    proper=[page(Image.fromarray(f).resize((W,vh),L)) for f in v]
    shown=[]; 
    for i,f in enumerate(v): # Mac이 3420 폭으로 그리고, 앱이 줄인다 (libyuv는 2배가 넘으면 네 점만 섞는다)
        big=Image.fromarray(f).resize((3420,1924),Image.BILINEAR)
        if i==150:
            o=Image.new("RGB",(3420,2224)); o.paste(big,(0,150)); im,e=app(o); print("   ",e); R=Ref(proper[i]); bx=(450,300,1210,550); png(name+"-ref",proper[i],bx); R.say("제대로 줄인 720p",proper[i].resize((1106,720),L).resize((W,H),L)); png(name+"-720",proper[i].resize((1106,720),L).resize((W,H),L),bx); R.say("앱이 줄인 뒤",im); R.say("기준을 4:2:0으로만",rgb(*to420(proper[i])))
        break_=False
    for chain in("지금","고친 뒤","제대로"):
        fr=[]
        for i,f in enumerate(v[:200]):
            if chain=="제대로": fr.append(to420(proper[i])); continue
            o=Image.new("RGB",(3420,2224)); o.paste(Image.fromarray(f).resize((3420,1924),Image.BILINEAR),(0,150)); im,_=app(o,chain=="지금"); fr.append(to420(im))
        print("  ##",chain,"줄이기"); R=Ref(proper[150]); R.say("줄이고 4:2:0",rgb(*fr[150])); wr("v.nv12",fr)
        for mode,m in(("lowh52fps",5.19),("lowh52fps",8),("lowh52fps",10),("lowh52fpsf30",5.19)):
            d=vt("v.nv12",mode,m,"move:2,move:1.3","vv"); ys=[]
            for f,x in d: R=Ref(proper[f]); ys.append((psnr(Y(A(rgb(*x))),Y(R.a)),R,x,f))
            print(f"  {mode} {m}Mbps 밝기 평균 {np.mean([y[0] for y in ys]):.1f}dB, 장마다 {[R.eff(y,1) for y,R,_,_ in ys]}")
            q=ys[-1]; c={"지금":"now","고친 뒤":"new","제대로":"ref"}[chain]; bx=(300,120,1260,660); png(f"{name}-{c}-{mode}-{m}",rgb(*q[2]),bx)
            if mode=="lowh52fps" and m==5.19: print("   그림",q[3]); png(f"{name}-{c}-base",proper[q[3]],bx); png(f"{name}-{c}-720",proper[q[3]].resize((1106,720),L).resize((W,H),L),bx)
