# README images

The app icon and every image made from it (`assets/*.icns`, `*.ico`, the menu bar and tray images, the brand icon, the Store logos) come from `installer/make-icons.py`; run `installer/make-art.py` after it for the installer artwork.

The images in `images/` and `assets/brand/` are rendered from these pages with headless Chrome, using sample data (no personal screens or wallpapers). `panel-demo.html` is `src/ui.html` plus sample data; regenerate it after UI changes.

```bash
C="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
r() { "$C" --headless=new --disable-gpu --hide-scrollbars --allow-file-access-from-files \
  --default-background-color=00000000 --force-device-scale-factor=2 --window-size=$2 --virtual-time-budget=4000 \
  --screenshot=$3 "file://$PWD/docs/media-src/$1"; }
r scene.html 1100,586 images/hero-light.png
r "scene.html?dark" 1100,586 images/hero-dark.png
r how.html 1100,440 images/how-it-works.png
r "how.html?dark" 1100,440 images/how-it-works-dark.png
r pairing.html 520,574 images/pairing.png
r logo.html 760,200 assets/brand/magicinput-logo.png
# Microsoft Store screenshots (1920x1080, scale 1):
for s in panel pairing how; do "$C" --headless=new --disable-gpu --hide-scrollbars --allow-file-access-from-files \
  --force-device-scale-factor=1 --window-size=1920,1080 --virtual-time-budget=5000 \
  --screenshot=docs/store/screenshot-$s.png "file://$PWD/docs/media-src/store.html?shot=$s"; done
r "logo.html?dark" 760,200 assets/brand/magicinput-logo-dark.png
# Release / social image for AirDrop to the PC (1200x630):
r airdrop.html 1200,630 images/airdrop-to-pc.png
```

The demo is `demo.html` played frame by frame: `images/demo.mp4` has every scene (1920x1080, 60 fps), `images/demo.gif` the best ones. It needs Google Chrome, ffmpeg and Playwright. Point `NODE_PATH` at the `node_modules` folder Playwright is in:

```bash
NODE_PATH=$(npm root -g)/@playwright/mcp/node_modules node docs/media-src/render-demo.mjs
```

`--sheet sheet.png` makes a contact sheet of every scene in a few seconds, and `--at 12.5,13 folder` single frames. Everything on screen is a function of the time, in `frame(t)`. Each `scene(…)` has its length, its caption and its moves, timed from its own start, so a longer scene just moves the later ones. The light at the edge is the shader of `src/ui/flight.html`: copy it over when that changes.
