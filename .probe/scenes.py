import sys, os, subprocess, numpy as np
from PIL import Image, ImageDraw, ImageFont
import skimage.data as sd
OUT=sys.argv[1]
import platform
if platform.system()=="Darwin":
    MONO="/System/Library/Fonts/Menlo.ttc";SANS="/System/Library/Fonts/Helvetica.ttc";CJK="/System/Library/Fonts/AppleSDGothicNeo.ttc"
else:
  MONO="/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf"
  SANS="/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"
  BOLD="/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf"
  CJK="/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc"
COL=[(197,134,192),(156,220,254),(206,145,120),(220,220,170),(106,153,85),(78,201,176),(181,206,168),(212,212,212)]
import re
def code_page(w,h,s,lines):
    im=Image.new("RGB",(w,h),(30,30,30)); d=ImageDraw.Draw(im)
    f=ImageFont.truetype(MONO,round(14*s)); k=ImageFont.truetype(CJK,round(14*s)); lh=round(20*s)
    kw={"pub","fn","let","mut","if","else","match","return","impl","struct","enum","use","for","in","self","Self"}
    y=0;i=0
    while y<h:
        t=lines[i%len(lines)].rstrip("\n")[:150]; i+=1
        d.text((round(12*s),y),f"{i:5}",font=f,fill=(133,133,133)); x=round(76*s)
        com=t.lstrip().startswith("//")
        for tok in re.findall(r"\s+|\w+|[^\w\s]",t):
            if tok.isspace(): x+=d.textlength(" ",font=f)*len(tok); continue
            c=COL[4] if com else COL[0] if tok in kw else COL[6] if tok.isdigit() else COL[7] if len(tok)==1 else COL[3] if tok.islower() and "_" in tok else COL[5] if tok[0].isupper() else COL[1]
            ff=k if any(ord(ch)>0x2e80 for ch in tok) else f
            d.text((x,y-(round(4*s) if ff is k else 0)),tok,font=ff,fill=c); x+=d.textlength(tok,font=ff)
        y+=lh
    return im
def web_page(w,h,s):
    im=Image.new("RGB",(w,h),(255,255,255)); d=ImageDraw.Draw(im)
    f=ImageFont.truetype(CJK,round(16*s)); b=ImageFont.truetype(CJK,round(26*s)); a=ImageFont.truetype(SANS,round(15*s))
    ko="화면을 공유하면 친구가 내 화면의 글자를 그대로 읽을 수 있어야 합니다. 작은 글자가 흐려지면 숫자는 1080이어도 의미가 없습니다."
    en="Screen sharing should keep small text readable while the page scrolls, even when the upload is limited."
    pics=[sd.astronaut(),sd.coffee(),sd.chelsea(),sd.rocket()]
    y=round(20*s);n=0
    while y<h:
        d.text((round(60*s),y),f"{n+1}. 화면 공유와 글자 선명도",font=b,fill=(20,60,160)); y+=round(48*s)
        for r in range(5):
            d.text((round(60*s),y),ko,font=f,fill=(30,30,30)); y+=round(26*s)
            d.text((round(60*s),y),en,font=a,fill=(70,70,70) if r%2 else (200,30,30)); y+=round(26*s)
        p=Image.fromarray(pics[n%4]).resize((round(480*s),round(320*s)),Image.LANCZOS); im.paste(p,(round(60*s),y+round(10*s))); 
        p=Image.fromarray(pics[(n+1)%4]).resize((round(480*s),round(320*s)),Image.LANCZOS); im.paste(p,(round(580*s),y+round(10*s))); y+=round(350*s); n+=1
    return im
def save(im,path):
    a=np.asarray(im.convert("RGB"))[:,:,::-1]; o=np.full(a.shape[:2]+(4,),255,np.uint8); o[:,:,:3]=a; o.tofile(path)
def chrome(W,H,s,title):
    im=Image.new("RGB",(W,H),(37,37,38)); d=ImageDraw.Draw(im); f=ImageFont.truetype(CJK,round(13*s))
    d.rectangle((0,0,W,round(34*s)),fill=(60,60,60)); d.text((round(420*s),round(7*s)),title,font=f,fill=(204,204,204))
    names="src call.rs capture.rs quality.rs share.rs video.rs weak_signal.rs relay.rs lobby.rs Cargo.toml README.md 메모.md 화면공유.md".split()
    for i in range(60):
        d.text((round((14+12*(i%3>0))*s),round((44+i*22)*s)),names[i%len(names)],font=f,fill=(204,204,204))
    d.rectangle((0,H-round(24*s),W,H),fill=(0,122,204)); d.text((round(12*s),H-round(22*s)),"main  줄 128, 열 24   UTF-8   Rust",font=f,fill=(255,255,255))
    return im
def scroll(name,W,H,s,tall,base,box,n=120,step=None):
    os.makedirs(f"{OUT}/{name}",exist_ok=True); x0,y0,x1,y1=box; step=step or round(12*s)
    for i in range(n):
        im=base.copy(); k=i if i<n//2 else n-1-i
        im.paste(tall.crop((0,k*step,x1-x0,k*step+y1-y0)),(x0,y0)); save(im,f"{OUT}/{name}/f{i:04}.bgra")
    open(f"{OUT}/{name}/size","w").write(f"{W} {H} {n}")
def video(name,W,H,s,base,box,n=120):
    os.makedirs(f"{OUT}/{name}",exist_ok=True); x0,y0,x1,y1=box; w,h=x1-x0,y1-y0
    src=__import__("skvideo.datasets").datasets.bigbuckbunny()
    raw=subprocess.run(["ffmpeg","-v","error","-i",src,"-vf",f"scale={w}:{h}:flags=lanczos","-frames:v",str(n//2),"-f","rawvideo","-pix_fmt","rgb24","-"],capture_output=True,check=True).stdout
    v=np.frombuffer(raw,np.uint8).reshape(-1,h,w,3)
    for i in range(n):
        im=base.copy(); im.paste(Image.fromarray(v[min(i//2,len(v)-1)]),(x0,y0)); save(im,f"{OUT}/{name}/f{i:04}.bgra")
    open(f"{OUT}/{name}/size","w").write(f"{W} {H} {n}")
lines=open(os.environ.get("CODE","/home/claude/jojal/crates/core/src/capture.rs")).read().split("\n")
for tag,W,H,s in [("win",1920,1080,1.0),("mac",2940,1912,2.0)]:
    if len(sys.argv)>2 and tag not in sys.argv[2:]: continue
    ONLY=os.environ.get("ONLY","code,web,video").split(",")
    L=round(260*s); T=round(34*s); B=H-round(24*s)
    base=chrome(W,H,s,"capture.rs - jojal")
    if "code" in ONLY: scroll(f"{tag}-code",W,H,s,code_page(W-L,H+round(60*12*s)+50,s,lines),base,(L,T,W,B))
    if "web" in ONLY: scroll(f"{tag}-web",W,H,s,web_page(W-L,H+round(60*12*s)+50,s),base,(L,T,W,B))
    page=web_page(W,H,s); 
    if "video" in ONLY: video(f"{tag}-video",W,H,s,page,(round(40*s),round(60*s),round(40*s)+round(1120*s)//2*2,round(60*s)+round(630*s)//2*2))
