# Draws the app icon (white "쿼" on mint) at 1024px. Needs Pillow.
#   python3 scripts/app-icon.py /tmp/icon.png && npx tauri icon /tmp/icon.png
# Keep the strokes in sync with the `logo` icon in src/util.ts.
import sys
from PIL import Image, ImageDraw, ImageFilter
S=4; N=1024*S
def P(v): return int(v*S)
# background squircle-ish rounded square, macOS grid (824 box, 100 margin)
bg=Image.new('RGBA',(N,N),(0,0,0,0))
grad=Image.new('RGBA',(N,N))
top=(0x34,0xd6,0xb0); bot=(0x0d,0x96,0x76)
gd=ImageDraw.Draw(grad)
for y in range(N):
    t=y/N; gd.line([(0,y),(N,y)],fill=tuple(int(top[i]*(1-t)+bot[i]*t) for i in range(3))+(255,))
mask=Image.new('L',(N,N),0)
ImageDraw.Draw(mask).rounded_rectangle([P(100),P(100),P(924),P(924)],radius=P(185),fill=255)
# soft drop shadow
sh=Image.new('RGBA',(N,N),(0,0,0,0))
ImageDraw.Draw(sh).rounded_rectangle([P(100),P(112),P(924),P(936)],radius=P(185),fill=(0,40,30,90))
sh=sh.filter(ImageFilter.GaussianBlur(P(14)))
bg=Image.alpha_composite(bg,sh)
bg.paste(grad,(0,0),mask)
# glyph 쿼 as rounded strokes
g=Image.new('RGBA',(N,N),(0,0,0,0)); d=ImageDraw.Draw(g)
W=82; col=(255,255,255,255)
def seg(a,b):
    d.line([(P(a[0]),P(a[1])),(P(b[0]),P(b[1]))],fill=col,width=P(W))
    for x,y in (a,b): d.ellipse([P(x-W/2),P(y-W/2),P(x+W/2),P(y+W/2)],fill=col)
# ㅋ
seg((250,240),(600,240)); seg((600,240),(600,455)); seg((250,355),(600,355))
# ㅜ
seg((235,605),(605,605)); seg((420,605),(420,790))
# ㅓ
seg((780,215),(780,810)); seg((705,555),(780,555))
# glyph shadow
gs=g.copy(); gs.putalpha(g.getchannel('A').point(lambda a:a*0.25))
gs=gs.filter(ImageFilter.GaussianBlur(P(6)))
out=Image.alpha_composite(bg,gs); out=Image.alpha_composite(out,g)
out=out.resize((1024,1024),Image.LANCZOS); out.save(sys.argv[1])
