"""Generate all Android launcher icon assets for the chosen goTuff logo variant."""
import sys
from pathlib import Path
from PIL import Image, ImageDraw
sys.path.insert(0, str(Path(__file__).parent))
from render_bus_logo import render

REPO = Path(__file__).resolve().parent.parent
RES = REPO / 'android/src/main/res'
VARIANT = sys.argv[1] if len(sys.argv) > 1 else 't3'
BG_COLOR = {'t1': '#10272B', 't3': '#F7F0E4', 't4': '#FFD166'}[VARIANT]

DENSITIES = {'mdpi': 1, 'hdpi': 1.5, 'xhdpi': 2, 'xxhdpi': 3, 'xxxhdpi': 4}

def rounded(im, radius_frac=0.28):
    size = im.width
    mask = Image.new('L', (size, size), 0)
    d = ImageDraw.Draw(mask)
    d.rounded_rectangle([0, 0, size - 1, size - 1], radius=int(size * radius_frac), fill=255)
    out = Image.new('RGBA', (size, size), (0, 0, 0, 0))
    out.paste(im, (0, 0), mask)
    return out

def circle(im):
    size = im.width
    mask = Image.new('L', (size, size), 0)
    d = ImageDraw.Draw(mask)
    d.ellipse([0, 0, size - 1, size - 1], fill=255)
    out = Image.new('RGBA', (size, size), (0, 0, 0, 0))
    out.paste(im, (0, 0), mask)
    return out

for density, scale in DENSITIES.items():
    d = RES / f'mipmap-{density}'
    d.mkdir(parents=True, exist_ok=True)
    # adaptive foreground: 108dp per density unit
    fg_size = int(108 * scale)
    fg = render(VARIANT, fg_size, foreground_only=True)
    fg.save(d / 'ic_launcher_foreground.webp', 'WEBP', quality=95)
    # legacy icons: 48dp
    legacy_size = int(48 * scale)
    full = render(VARIANT, legacy_size)
    rounded(full).save(d / 'ic_launcher.webp', 'WEBP', quality=95)
    circle(render(VARIANT, legacy_size)).save(d / 'ic_launcher_round.webp', 'WEBP', quality=95)

# splash glyph (transparent foreground, used by MainActivity)
nodpi = RES / 'drawable-nodpi'
nodpi.mkdir(parents=True, exist_ok=True)
render(VARIANT, 432, foreground_only=True).save(nodpi / 'konggo_foreground.png', 'PNG')

# remove old vector assets
for f in ['drawable/konggo_foreground.xml', 'drawable/konggo_icon_bg.xml']:
    p = RES / f
    if p.exists(): p.unlink()

# colors
(RES / 'values/colors.xml').write_text(f'''<?xml version="1.0" encoding="utf-8"?>
<resources>
    <color name="gotuff_icon_bg">{BG_COLOR}</color>
</resources>
''')

# adaptive icon xml
for name in ['ic_launcher.xml', 'ic_launcher_round.xml']:
    (RES / f'mipmap-anydpi-v26/{name}').write_text(f'''<?xml version="1.0" encoding="utf-8"?>
<adaptive-icon xmlns:android="http://schemas.android.com/apk/res/android">
    <background android:drawable="@color/gotuff_icon_bg" />
    <foreground android:drawable="@mipmap/ic_launcher_foreground" />
</adaptive-icon>
''')
print('icons generated for', VARIANT)
