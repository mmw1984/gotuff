# Wheels layout spec (measured from screen recording)

Source: `screen-20261121-151027-1795244989750.mp4`, 960×2142 px, 120 fps, frames extracted at 2 fps (`ffmpeg -i … -vf fps=2 f_%03d.png`).
Measurements were taken programmatically (luminance/colour runs along rows and columns), not by eye.

- Conversion: CSS px = device px ÷ 2.4615 (960 px → 390 px logical width). Logical height = 870 px.
- `vw` = % of screen width (960), `vh` = % of screen height (2142).
- Font sizes are derived from glyph cap height (Latin, ≈0.72 em) or CJK glyph height (≈0.88–0.9 em); treat them as ±1px.
- Annotated frames in `docs/frames/` (magenta boxes = measured bounds). Original frame numbers: f011 = 5.0 s, f019 = 9.0 s, f037 = 18.0 s, f055 = 27.0 s.
- Status-bar band is an estimate (Android draws content under it); prefer `env(safe-area-inset-top)`.
- No reference CSS values from the app bundle were provided with this task, so every value here is derived from the video only.

## Home screen (top → bottom, incl. floating controls)

| Element | Measurement | Device px | CSS px @390 | % | Source frame | Notes |
|---|---|---|---|---|---|---|
| Status bar band | height (estimate: 2× glyph centre y=77.5) | 155 | 63.0 | 7.24vh | `frames/home-map-f011.jpg` | edge-to-edge; map draws under it. Use env(safe-area-inset-top) in app |
| Map area | height (top of screen → sheet top edge) | 1286 | 522.4 | 60.04vh | `frames/home-map-f011.jpg` | full-bleed, starts at y=0 |
| Gift/promo FAB | diameter | 128 | 52.0 | 13.33vw | `frames/home-map-f011.jpg` | fill #F7F5F3 |
| Gift/promo FAB | left offset | 63 | 25.6 | 6.56vw | `frames/home-map-f011.jpg` |  |
| Gift/promo FAB | top offset | 230 | 93.4 | 10.74vh | `frames/home-map-f011.jpg` |  |
| Filter chip | height | 104 | 42.2 | 4.86vh | `frames/home-map-f011.jpg` | bg #FFFFFF, radius = height/2 (pill) |
| Filter chip | width (巴士 / 地鐵) | 219 | 89.0 | 22.81vw | `frames/home-map-f011.jpg` | content-sized |
| Filter chip | gap between chips | 26 | 10.6 | 2.71vw | `frames/home-map-f011.jpg` |  |
| Filter chip | row left margin | 40 | 16.2 | 4.17vw | `frames/home-map-f011.jpg` | row scrolls horizontally, overflows right edge |
| Filter chip | padding-left (edge → icon) | 35 | 14.2 | 3.65vw | `frames/home-map-f011.jpg` |  |
| Filter chip | padding-right (text → edge) | 40 | 16.2 | 4.17vw | `frames/home-map-f011.jpg` |  |
| Filter chip | icon size | 56 | 22.8 | 5.83vw | `frames/home-map-f011.jpg` | emoji/logo |
| Filter chip | icon → label gap | 18 | 7.3 | 1.88vw | `frames/home-map-f011.jpg` |  |
| Filter chip | label CJK glyph height (→ font-size ≈16px, weight 400, #222) | 35 | 14.2 | 1.63vh | `frames/home-map-f011.jpg` |  |
| Filter chip | bottom → sheet top | 42 | 17.1 | 1.96vh | `frames/home-map-f011.jpg` | chips float over map |
| Filter chip | shadow | — | — | — | `frames/home-map-f011.jpg` | ≈ 0 2px 6px rgba(0,0,0,.12) |
| Sheet | top border/shadow band | 9 | 3.7 | 0.42vh | `frames/home-map-f011.jpg` | #E4E4E4 line; sheet bg #F3F5F5 |
| Page dots | dot diameter | 16 | 6.5 | 1.67vw | `frames/home-map-f011.jpg` | 2 dots, 457–502px; active #9E9E9E, inactive #D0D0D0 |
| Page dots | centre y below sheet top | 49 | 19.9 | 2.29vh | `frames/home-map-f011.jpg` |  |
| Departure row | row pitch (divider → divider) | 377.5 | 153.4 | 17.62vh | `frames/home-list-f055.jpg` | 4 consecutive rows, ±1px |
| Departure row | padding-top (divider → route-no. cap top) | 76 | 30.9 | 3.55vh | `frames/home-list-f055.jpg` |  |
| Departure row | padding-bottom (dest. baseline → divider) | 86 | 34.9 | 4.01vh | `frames/home-list-f055.jpg` |  |
| Departure row | padding-left / right | 73 | 29.7 | 7.60vw | `frames/home-list-f055.jpg` | same both sides |
| Route number | cap height (→ font-size ≈50px, weight 800) | 90 | 36.6 | 4.20vh | `frames/home-list-f055.jpg` | bus: operator colour e.g. KMB #ED151E |
| Direction line | height (arrow icon Ø ≈16px + text ≈16px #555) | 41 | 16.7 | 1.91vh | `frames/home-list-f055.jpg` |  |
| Direction line | gap below route number | 26 | 10.6 | 1.21vh | `frames/home-list-f055.jpg` |  |
| Destination/stop | CJK glyph height (→ font-size ≈20px, weight 500, #111) | 45 | 18.3 | 2.10vh | `frames/home-list-f055.jpg` |  |
| Destination/stop | gap below direction line | 16 | 6.5 | 0.75vh | `frames/home-list-f055.jpg` |  |
| Minutes number | cap height (→ font-size ≈48px, weight 800, #111) | 88 | 35.8 | 4.11vh | `frames/home-list-f055.jpg` | right-aligned, live-signal arc top-right |
| Minutes unit 分鐘 | glyph height (→ font-size ≈15px, #555) | 33 | 13.4 | 1.54vh | `frames/home-list-f055.jpg` |  |
| Minutes unit 分鐘 | gap below number | 23 | 9.3 | 1.07vh | `frames/home-list-f055.jpg` |  |
| Divider | thickness | 2.5 | 1.0 | 0.12vh | `frames/home-list-f055.jpg` | 1 css px, colour #E5E5E5 |
| Divider | inset left / right | 72 | 29.2 | 7.50vw | `frames/home-list-f055.jpg` | spans 72–887px |
| MTR row badge | line-name pill height | 99 | 40.2 | 4.62vh | `frames/home-map-f011.jpg` | bg = line colour, white text ≈20px, radius ≈8px |
| MTR row badge | line-name pill width (觀塘線) | 211 | 85.7 | 21.98vw | `frames/home-map-f011.jpg` |  |
| MTR row badge | MTR logo diameter | 70 | 28.4 | 7.29vw | `frames/home-map-f011.jpg` |  |
| MTR row badge | logo → pill gap | 28 | 11.4 | 2.92vw | `frames/home-map-f011.jpg` |  |
| Bottom FAB (bookmark, add-home) | diameter | 168 | 68.2 | 17.50vw | `frames/home-list-f055.jpg` | fill #F7F5F3 → slight vertical gradient |
| Search pill | width | 411 | 167.0 | 42.81vw | `frames/home-list-f055.jpg` |  |
| Search pill | height | 168 | 68.2 | 7.84vh | `frames/home-list-f055.jpg` | radius = height/2 |
| Search pill | padding-left (edge → search icon) | 75 | 30.5 | 7.81vw | `frames/home-map-f011.jpg` | placeholder ≈17px #BDBDBD |
| Bottom cluster | gap between FAB and pill | 41.5 | 16.9 | 4.32vw | `frames/home-list-f055.jpg` |  |
| Bottom cluster | left / right margin | 63 | 25.6 | 6.56vw | `frames/home-list-f055.jpg` |  |
| Bottom cluster | bottom edge → screen bottom | 92 | 37.4 | 4.30vh | `frames/home-list-f055.jpg` |  |
| Bottom cluster | bottom edge → gesture-bar top | 57 | 23.2 | 2.66vh | `frames/home-list-f055.jpg` | use calc(env(safe-area-inset-bottom) + this) |
| Bottom cluster | shadow | — | — | — | `frames/home-list-f055.jpg` | ≈ 0 4px 16px rgba(0,0,0,.12), visible ~13px above too |
| Scroll-to-top FAB | diameter | 118 | 47.9 | 12.29vw | `frames/home-list-f055.jpg` | appears once list is scrolled |
| Scroll-to-top FAB | right margin | 57 | 23.2 | 5.94vw | `frames/home-list-f055.jpg` |  |
| Scroll-to-top FAB | gap above add-home FAB | 29 | 11.8 | 1.35vh | `frames/home-list-f055.jpg` |  |

## Search screen keypad

| Element | Measurement | Device px | CSS px @390 | % | Source frame | Notes |
|---|---|---|---|---|---|---|
| Header bar | title centre y | 222 | 90.2 | 10.36vh | `frames/search-keypad-f019.jpg` | back chevron at x=61px; title ≈20px #111 |
| Route banner | height | 225 | 91.4 | 10.50vh | `frames/search-keypad-f019.jpg` | full-width, operator colour, top y=297px |
| Keypad | row pitch | 154.7 | 62.8 | 7.22vh | `frames/search-keypad-f019.jpg` | rows centred at y=1452/1607/1761/1916px |
| Keypad | column pitch | 275.5 | 111.9 | 28.70vw | `frames/search-keypad-f019.jpg` | columns centred at x=206/486/757px |
| Keypad | digit cap height (→ font-size ≈24px, weight 700, #BDBDBD when disabled) | 43 | 17.5 | 2.01vh | `frames/search-keypad-f019.jpg` |  |
| Keypad | last row centre → gesture bar top | 191 | 77.6 | 8.92vh | `frames/search-keypad-f019.jpg` |  |

## Route-detail stop list

| Element | Measurement | Device px | CSS px @390 | % | Source frame | Notes |
|---|---|---|---|---|---|---|
| Direction card | width | 880 | 357.5 | 91.67vw | `frames/route-stops-f037.jpg` | x=40–919px; bg #EF4F4F, radius ≈16px |
| Direction card | height | 219 | 89.0 | 10.22vh | `frames/route-stops-f037.jpg` |  |
| Direction card | side margin | 40 | 16.2 | 4.17vw | `frames/route-stops-f037.jpg` |  |
| Stop row | row pitch | 125.5 | 51.0 | 5.86vh | `frames/route-stops-f037.jpg` | 7 dividers, ±1px |
| Timeline | line width | 10 | 4.1 | 1.04vw | `frames/route-stops-f037.jpg` | colour = operator red |
| Timeline | line centre x | 92.5 | 37.6 | 9.64vw | `frames/route-stops-f037.jpg` |  |
| Stop marker | ring outer diameter | 40 | 16.2 | 4.17vw | `frames/route-stops-f037.jpg` | white fill |
| Stop marker | ring stroke | 7 | 2.8 | 0.73vw | `frames/route-stops-f037.jpg` |  |
| Stop name | left x | 152 | 61.8 | 15.83vw | `frames/route-stops-f037.jpg` |  |
| Stop name | CJK glyph height (→ font-size ≈17px, #111) | 37 | 15.0 | 1.73vh | `frames/route-stops-f037.jpg` |  |
| Stop offset (+3m) | glyph height (→ font-size ≈14px, #9E9E9E) | 25 | 10.2 | 1.17vh | `frames/route-stops-f037.jpg` | right-aligned |
| Stop offset (+3m) | right padding | 64 | 26.0 | 6.67vw | `frames/route-stops-f037.jpg` |  |
| Stop divider | inset left / right | 155 | 63.0 | 16.15vw | `frames/route-stops-f037.jpg` | right inset 61px (25 css); 1px #E5E5E5 |

## CSS variables

See `docs/wheels-layout-spec.css` — paste the `:root` block into `assets/main.css`.
