# 그림을 작게 줄여 로그에 base64로 낸다: show.sh <png> [x y w h]
python3 -m pip install -q pillow >/dev/null 2>&1 || python3 -m pip install -q --break-system-packages pillow >/dev/null 2>&1
python3 - "$@" <<'P'
import sys,io,base64
from PIL import Image
im=Image.open(sys.argv[1]).convert('RGB'); print(sys.argv[1],im.size)
if len(sys.argv)>2:
    x,y,w,h=map(int,sys.argv[2:6]); im=im.crop((x if x>=0 else im.width+x,y,(x if x>=0 else im.width+x)+w,y+h))
im.thumbnail((1000,1000)); b=io.BytesIO(); im.save(b,'JPEG',quality=70)
s=base64.b64encode(b.getvalue()).decode(); n=sys.argv[1].replace('/','_')
print(f'IMG {n} BEGIN')
for i in range(0,len(s),4000): print('IMGDATA '+s[i:i+4000])
print('IMG END')
P
