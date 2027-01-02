# 1080p 원본(화면을 제대로 줄인 것)을 100으로 놓고 단계마다 점수 매기기
import sys,os,subprocess,glob,threading,json,re,numpy as np
from PIL import Image
sys.argv=["x","lib"]; src=open(".probe/stages.py").read(); exec(src[:src.index('if sys.argv[1]=="still"')])
SW,SH=3420,2224; W,H=fit(SW,SH); N=200; KEEP=range(121,181); ff=__import__("imageio_ffmpeg").get_ffmpeg_exe(); os.makedirs("p",exist_ok=True)
code=np.asarray(bgra(glob.glob("st-0-best-[0-9]*.bgra")[0]))
def clip(path,ss): 
    r=subprocess.run([ff,"-v","error","-ss",ss,"-i",path,"-frames:v",str(N),"-f","rawvideo","-pix_fmt","rgb24","-"],capture_output=True).stdout; return np.frombuffer(r,np.uint8).reshape(-1,1080,1920,3)
def player(f): o=Image.new("RGB",(SW,SH)); o.paste(Image.fromarray(f).resize((SW,1924),Image.BILINEAR),(0,150)); return np.asarray(o)
scenes={"멈춘 글자":(lambda i:code,1),"스크롤하는 글자":(lambda i:np.roll(code,-20*i,0),N)}
for n,p,ss in(("동영상(만화)","bbb_sunflower_1080p_60fps_normal.mp4","30"),("동영상(마라톤)","crowd.y4m","0")):
    if os.path.exists(p):
        v=clip(p,ss); print(n,len(v),"장"); 
        if len(v)>=N: scenes[n]=((lambda v:lambda i:player(v[i]))(v),N)
def shrink(get,n,old):
    p=subprocess.Popen(["./labmany",str(SW),str(SH)],stdin=subprocess.PIPE,stdout=open("v.nv12","wb"),env={**os.environ,**({"JOJAL_OLD":"1"} if old else {})})
    b=np.full((SH,SW,4),255,np.uint8)
    for i in range(n): b[:,:,:3]=get(i)[:,:,::-1]; p.stdin.write(b.tobytes())
    p.stdin.close(); p.wait(); open("v.nv12.size","w").write(f"{W} {H} {n}"); d=np.memmap("v.nv12",np.uint8,"r").reshape(n,-1); return [split(x) for x in d]
def split(x): c=x[W*H:].reshape(H//2,W//2,2); return x[:W*H].reshape(H,W),c[:,:,0],c[:,:,1]
def y4m(path,fr):
    with open(path,"wb") as f:
        f.write(f"YUV4MPEG2 W{W} H{H} F60:1 Ip A1:1 C420jpeg\n".encode())
        for y,u,v in fr: f.write(b"FRAME\n"+y.tobytes()+u.tobytes()+v.tobytes())
def vmaf(ref,dis):
    y4m("r.y4m",ref); y4m("d.y4m",dis); subprocess.run(["vmaf","-r","r.y4m","-d","d.y4m","--json","-o","o.json","--threads","3","-q"],capture_output=True); j=json.load(open("o.json"))["pooled_metrics"]; k=[k for k in j if k.startswith("vmaf")][0]; return j[k]["mean"]
def ss2(ref,dis): # 사람이 느끼는 그림 점수
    out=[]
    for r,d in zip(ref,dis):
        r.save("p/r.png"); d.save("p/d.png"); t=subprocess.run(["ssimulacra2_rs","image","p/r.png","p/d.png"],capture_output=True,text=True); out.append(float(re.findall(r"-?\d+\.\d+",t.stdout)[-1]))
    return np.mean(out)
for name,(get,n) in scenes.items():
    still=n==1; keys=[0] if still else list(KEEP); ref={k:Image.fromarray(get(k)).resize((W,H),L) for k in keys}; r420={k:to420(ref[k]) for k in keys}; some=keys[::10]
    print(f"## {name}")
    def score(t,fr): print(f"  {t:28} 그림 {ss2([ref[k] for k in some],[rgb(*fr[k]) for k in some]):5.1f}  VMAF {vmaf([r420[k] for k in keys]*(3 if still else 1),[fr[k] for k in keys]*(3 if still else 1)):5.1f}",flush=True)
    p7={k:to420(ref[k].resize((round(W*2/3),720),L).resize((W,H),L)) for k in keys}; score("제대로 줄인 720p",p7); score("색만 줄임",r420)
    for o,t in((True,"예전"),(False,"지금")):
        fr=shrink(get,n,o); score(t+": 줄이기까지",fr)
        for m in((5.19,) if o or still else (5.19,8,10)):
            d=vt("v.nv12","lowh52fps",m,"still:3" if still else "move:3","vv"); d={f:x for f,x in d[-1:]} if still else {f:x for f,x in d}; score(f"{t}: 받은 그림 {m}Mbps",d)
        if not o and not still:
            d={f:x for f,x in vt("v.nv12","lowh52fpsf30",5.19,"move:3","vv")}; a={k:d.get(k) or d.get(k-1) for k in keys}; score("지금: 받은 그림 30fps",a) if all(a.values()) else print("  30fps 모자람",len(d))
