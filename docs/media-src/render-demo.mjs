// Renders demo.html into images/demo.mp4 (1920x1080, 60 fps) and images/demo.gif (the best scenes), frame by frame.
// Needs Google Chrome, ffmpeg and Playwright: NODE_PATH=<the folder playwright is in> node docs/media-src/render-demo.mjs
//   --only mp4|gif            one of the two
//   --sheet out.png           a contact sheet of every scene instead
//   --at 12.5,13 out-folder   single frames instead, at these seconds
import { execFileSync, spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdirSync, mkdtempSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { availableParallelism, tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createRequire } from 'node:module';

const { chromium } = createRequire(import.meta.url)('playwright');
const root = resolve(import.meta.dirname, '../..');
const args = process.argv.slice(2), option = (name, n = 1) => args.includes(name) ? args[args.indexOf(name) + n] : null;
const ffmpeg = (...a) => execFileSync('ffmpeg', ['-y', '-loglevel', 'error', ...a], { stdio: ['ignore', 'inherit', 'inherit'] });

async function open(scale) {
  const browser = await chromium.launch({ executablePath: '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome', args: ['--force-color-profile=srgb'] });
  const page = await browser.newPage({ viewport: { width: 1280, height: 720 }, deviceScaleFactor: scale });
  const errors = [];
  page.on('pageerror', e => errors.push(e.message)); page.on('console', m => m.type() === 'error' && errors.push(m.text()));
  await page.goto('file://' + join(root, 'docs/media-src/demo.html'));
  const { duration, scenes } = await page.evaluate(() => ({ duration: window.DURATION, scenes: window.SCENES }));
  const shoot = async (t, how) => {
    await page.evaluate(t => window.frame(t), t);
    const picture = await page.screenshot(how);
    if (errors.length) throw new Error(`demo.html at ${t} s: ${errors[0]}`);
    return picture;
  };
  return { browser, duration, scenes, shoot };
}
// Several browsers, each with its own stretch: any frame can be drawn without the ones before it.
const stretches = (times, most) => { const n = Math.min(times.length, most); return Array.from({ length: n }, (_, w) => times.slice(Math.floor(w * times.length / n), Math.floor((w + 1) * times.length / n))); };
const BROWSERS = Math.max(2, Math.floor(availableParallelism() * .6));

// A film without losses, at `width`. It's drawn at twice that, so that small letters glide instead of hopping from pixel to pixel.
async function film(times, fps, width, folder) {
  const parts = await Promise.all(stretches(times, BROWSERS).map(async (mine, w) => {
    const file = join(folder, `part${w}.mkv`), { browser, shoot } = await open(width * 2 / 1280);
    const ff = spawn('ffmpeg', ['-y', '-loglevel', 'error', '-f', 'image2pipe', '-c:v', 'mjpeg', '-framerate', String(fps), '-i', '-', '-vf', `scale=${width}:-2:flags=lanczos,format=gbrp`, '-c:v', 'ffv1', file], { stdio: ['pipe', 'inherit', 'inherit'] });
    const done = once(ff, 'close');
    for (const t of mine) if (!ff.stdin.write(await shoot(t, { type: 'jpeg', quality: 98 }))) await once(ff.stdin, 'drain');
    ff.stdin.end();
    const [code] = await done;
    await browser.close();
    if (code) throw new Error('ffmpeg stopped with ' + code);
    return file;
  }));
  writeFileSync(join(folder, 'parts.txt'), parts.map(p => `file '${p}'\n`).join(''));
  return ['-f', 'concat', '-safe', '0', '-i', join(folder, 'parts.txt')];
}
const stills = (times, scale, folder) => Promise.all(stretches(times.map((t, i) => [t, join(folder, `f${String(i).padStart(5, '0')}.png`)]), BROWSERS).map(async mine => {
  const { browser, shoot } = await open(scale);
  for (const [t, path] of mine) await shoot(t, { path });
  await browser.close();
}));

const first = await open(1), { duration, scenes } = first;
await first.browser.close();
const work = mkdtempSync(join(tmpdir(), 'magicinput-demo-'));
try {
  if (option('--at')) {
    mkdirSync(option('--at', 2), { recursive: true });
    await stills(option('--at').split(',').map(Number), 1.5, option('--at', 2));
  } else if (option('--sheet')) {
    const times = scenes.flatMap(({ name, a, b }) => (name === 'title' ? [.5] : name === 'end' ? [.75] : [.17, .34, .5, .66, .83]).map(k => a + (b - a) * k));
    await stills(times, 1, work);
    ffmpeg('-framerate', '1', '-i', join(work, 'f%05d.png'), '-vf', `scale=640:-1:flags=lanczos,tile=5x${Math.ceil(times.length / 5)}:padding=10:margin=10:color=white`, '-frames:v', '1', option('--sheet'));
  } else {
    const only = option('--only'), size = f => console.log(f, (statSync(join(root, f)).size / 1e6).toFixed(1) + ' MB');
    if (only !== 'gif') {
      const input = await film(Array.from({ length: Math.round(duration * 60) }, (_, i) => i / 60), 60, 1920, work);
      ffmpeg(...input, '-vf', 'scale=out_color_matrix=bt709:out_range=tv,format=yuv420p', '-c:v', 'libx264', '-preset', 'slow', '-crf', '18',
        '-colorspace', 'bt709', '-color_primaries', 'bt709', '-color_trc', 'bt709', '-movflags', '+faststart', join(root, 'images/demo.mp4'));
      size('images/demo.mp4');
    }
    if (only !== 'mp4') {
      // The GIF, for the README: the best scenes, smaller and slower, with a palette made for these frames.
      const at = Object.fromEntries(scenes.map(s => [s.name, s])), FPS = 12;
      const cuts = [[at.type.a + .85, at.type.b - .9], [at.drag.a + .1, at.drag.b - .5], [at.airdrop.a + .1, at.airdrop.b - .5], [at.end.a + .1, at.end.b - 1.5]];
      const input = await film(cuts.flatMap(([a, b]) => Array.from({ length: Math.floor((b - a) * FPS) }, (_, i) => a + i / FPS)), FPS, 720, work);
      ffmpeg(...input, '-vf', 'split[a][b];[a]palettegen=max_colors=144:stats_mode=diff[p];[b][p]paletteuse=dither=bayer:bayer_scale=5:diff_mode=rectangle', join(root, 'images/demo.gif'));
      size('images/demo.gif');
    }
  }
} finally { rmSync(work, { recursive: true }); }
console.log('ok', duration.toFixed(2) + ' s');
