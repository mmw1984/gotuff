"""Render goTuff bus logo variants as layered assets for Android adaptive icons."""
import sys
from PIL import Image, ImageDraw
from pathlib import Path

SS = 4

def render(variant, size, foreground_only=False, background_only=False):
    """Render logo layers. foreground_only => transparent bg, glyph only (scaled to safe zone)."""
    W = size * SS
    im = Image.new('RGBA', (W, W), (0, 0, 0, 0))
    d = ImageDraw.Draw(im)
    def sc(v): return int(v * SS / 1024 * size / size * (1024 * SS / size))  # not used
    # work in normalized 1024 coordinate space scaled to W
    def s(v): return v / 1024 * W
    def rr(xy, r, fill):
        d.rounded_rectangle([s(v) for v in xy], radius=s(r), fill=fill)
    def circ(cx, cy, r, fill):
        d.ellipse([s(cx - r), s(cy - r), s(cx + r), s(cy + r)], fill=fill)

    palettes = {
        't1': dict(bg=(16, 39, 43, 255), bus=(255, 91, 49, 255), glass=(247, 240, 228, 255), light=(247, 240, 228, 255), accent=(255, 209, 102, 255)),
        't3': dict(bg=(247, 240, 228, 255), pin=(255, 91, 49, 255), inner=(16, 39, 43, 255), bus=(247, 240, 228, 255), glass=(16, 39, 43, 255)),
        't4': dict(bg=(255, 209, 102, 255), bus=(20, 22, 26, 255), glass=(247, 240, 228, 255), light=(255, 209, 102, 255), accent=(255, 91, 49, 255)),
    }
    p = palettes[variant]

    def bus_front(x, y, w, h, r, color, glass, light, accent):
        rr((x, y, x + w, y + h), r, color)
        ww = w * 0.72; wx = x + (w - ww) / 2
        rr((wx, y + h * 0.13, wx + ww, y + h * 0.44), h * 0.06, glass)
        dw = w * 0.34
        rr((x + (w - dw) / 2, y + h * 0.045, x + (w - dw) / 2 + dw, y + h * 0.10), h * 0.02, accent)
        circ(x + w * 0.20, y + h * 0.74, h * 0.075, light)
        circ(x + w * 0.80, y + h * 0.74, h * 0.075, light)
        rr((x + w * 0.34, y + h * 0.70, x + w * 0.66, y + h * 0.78), h * 0.03, glass)

    # scale factor for foreground-only rendering: glyph must fit in 66% safe zone
    g = 1.15 if foreground_only else 1.0
    def GX(v): return 512 + (v - 512) * g
    def GS(v): return v * g

    if variant in ('t1', 't4'):
        if not foreground_only and not background_only:
            d.rectangle([0, 0, W, W], fill=p['bg'])
        elif background_only:
            d.rectangle([0, 0, W, W], fill=p['bg'])
            return im.resize((size, size), Image.Resampling.LANCZOS)
        if not background_only:
            x, y, w, h, r = GX(262), GX(300), GS(500), GS(470), GS(90)
            # re-implement bus with scaled coords inline
            rr((x, y, x + w, y + h), r, p['bus'])
            ww = w * 0.72; wx = x + (w - ww) / 2
            rr((wx, y + h * 0.13, wx + ww, y + h * 0.44), h * 0.06, p['glass'])
            dw = w * 0.34
            rr((x + (w - dw) / 2, y + h * 0.045, x + (w - dw) / 2 + dw, y + h * 0.10), h * 0.02, p['accent'])
            circ(x + w * 0.20, y + h * 0.74, h * 0.075, p['light'])
            circ(x + w * 0.80, y + h * 0.74, h * 0.075, p['light'])
            rr((x + w * 0.34, y + h * 0.70, x + w * 0.66, y + h * 0.78), h * 0.03, p['glass'])
    elif variant == 't3':
        if background_only:
            d.rectangle([0, 0, W, W], fill=p['bg'])
            return im.resize((size, size), Image.Resampling.LANCZOS)
        if not foreground_only:
            d.rectangle([0, 0, W, W], fill=p['bg'])
        if not background_only:
            # pin: circle + tail, scaled
            cx, cy, cr = GX(512), GX(430), GS(225)
            circ(cx, cy, cr, p['pin'])
            d.polygon([(s(GX(512) - GS(135)), s(GX(430) + GS(170))), (s(GX(512) + GS(135)), s(GX(430) + GS(170))), (s(GX(512)), s(GX(430) + GS(330)))], fill=p['pin'])
            circ(cx, cy, GS(165), p['inner'])
            x, y = cx - GS(95), cy - GS(95)
            w = h = GS(190); r = GS(38)
            rr((x, y, x + w, y + h), r, p['bus'])
            ww = w * 0.72; wx = x + (w - ww) / 2
            rr((wx, y + h * 0.13, wx + ww, y + h * 0.44), h * 0.06, p['glass'])
            dw = w * 0.34
            rr((x + (w - dw) / 2, y + h * 0.045, x + (w - dw) / 2 + dw, y + h * 0.10), h * 0.02, (255, 91, 49, 255))
            circ(x + w * 0.20, y + h * 0.74, h * 0.075, p['glass'])
            circ(x + w * 0.80, y + h * 0.74, h * 0.075, p['glass'])
            rr((x + w * 0.34, y + h * 0.70, x + w * 0.66, y + h * 0.78), h * 0.03, p['glass'])
    return im.resize((size, size), Image.Resampling.LANCZOS)

if __name__ == '__main__':
    variant = sys.argv[1] if len(sys.argv) > 1 else 't3'
    out = Path(sys.argv[2]) if len(sys.argv) > 2 else Path('/tmp/logo-test')
    out.mkdir(parents=True, exist_ok=True)
    render(variant, 1024).convert('RGB').save(out / 'full.png')
    render(variant, 432, foreground_only=True).save(out / 'foreground.png')
    render(variant, 432, background_only=True).convert('RGB').save(out / 'background.png')
    print('rendered', variant)
