"""Composite screen-space type onto the Metal capture, then encode at 24 fps."""
from functools import cache
from pathlib import Path
import sys

import imageio_ffmpeg
from PIL import Image, ImageDraw, ImageFont

out = Path(sys.argv[1])
fonts = Path('/System/Library/Fonts/Supplemental')
white = '#f8f9ff'
cyan = '#59efff'
gold = '#ffd482'
ink = '#100f19'
mute = '#bcbacb'
projects = [('Engine', cyan), ('Sources', '#d79aff'), ('Delivery', '#ffad55'),
            ('Clients', '#54efb9'), ('Quality', '#ff77ae')]


@cache
def font(size, face):
    return ImageFont.truetype(str(fonts / (face + '.ttf')), size)


def compose(row):
    frame, zoom, pin, *xy = map(float, row.split())
    frame = int(frame)
    pts = list(zip(xy[::2], xy[1::2]))
    photo = Image.frombytes('RGBA', (1600, 900), (out / f'{frame}.rgba').read_bytes()).convert('RGB')
    draw = ImageDraw.Draw(photo, 'RGBA')

    def text(x, y, value, size=18, color=white, align='lm', face='Arial Bold'):
        draw.text((x,y), value, color, font=font(size,face), anchor=align)

    def label(x, y, title, accent, opacity):
        if opacity <= 0:
            return
        layer = Image.new('RGBA', (250, 58))
        pen = ImageDraw.Draw(layer)
        f = font(26,'Arial Bold')
        w = f.getlength(title)/2 + 23
        pen.rounded_rectangle((125-w,4,125+w,54), 13, fill=ink, outline=accent, width=2)
        pen.text((125,28),title,white,font=f,anchor='mm')
        layer.putalpha(layer.getchannel('A').point(lambda a:a*min(1,opacity)))
        photo.paste(layer,(round(x)-125,round(y)-29),layer)

    for i,(name,color) in enumerate(projects):
        x,y = pts[i]
        label(x,y-[226,190,190,215,215][i], name,color,1-zoom*3)
    for i,name in enumerate(['Scheduler','Transport','Storage']):
        x,y = pts[5+i]
        label(x,y+[-224,155,154][i],name,cyan,min(zoom*4-3,1-pin*4))

    x,y = pts[20]
    if pin < .68:
        draw.line([(x,y-12),(x,y-54)],gold,2)
        draw.ellipse((x-6,y-61,x+6,y-49),gold)
    if pin > .68:
        # Fan the terminal names to opposite sides of the selected workstream.
        for i,(name,end,dy) in enumerate([('worker-01',1,-140),('worker-02',1,-52),
                ('worker-03',1,70),('worker-04',1,142),('worker-05',-1,102),
                ('worker-06',-1,-16),('worker-07',-1,-122)]):
            tx,ty = pts[20+i]
            ex,ey = 800+365*end, 412+dy
            color = cyan if i else gold
            draw.line([(tx,ty),(ex-35*end,ey),(ex,ey)],color,2)
            draw.ellipse((tx-4,ty-4,tx+4,ty+4),color)
            label(ex+end*99,ey,name,color,1)

    draw.rectangle((0,0,1600,85),ink)
    draw.line((46,85,1554,85),'#393547')
    text(46,43,'PRISM',20,cyan)
    title = 'Workspace' if zoom<.65 else ('Engine   /   Scheduler' if pin>.55 else 'Engine')
    text(146,42,title,32)
    text(1554,43,'SYNTHETIC REPLAY     /     %05.2f s' % (frame/24),18,mute,'rm')
    draw.rectangle((0,823,1600,900),ink)
    text(46,862,'PINNED',16,gold)
    text(131,861,'worker-01',23)
    text(1554,862,'5 projects     /     15 workstreams     /     105 terminals',20,white,'rm')
    draw.line((0,898,1600*frame/287,898),cyan,3)
    return photo


rows = (out/'anchors').read_text().splitlines()
movie = len(rows)==288 and len(sys.argv)==2
if movie:
    video = imageio_ffmpeg.write_frames(str(out/'atlas.mp4'), (1600,900),fps=24,
                                         macro_block_size=1,quality=8)
    video.send(None)
for row in rows:
    number = int(row.split()[0])
    still = {0:'workspace',120:'engine',180:'scheduler'}.get(number)
    if still or movie:
        shot = compose(row)
        if still:
            shot.save(out/(still+'.png'))
            shot.resize((800,450)).save(out/f'{number}.png')
        if movie:
            video.send(shot.tobytes())
if movie:
    video.close()
