// Usage: node render.js <page.html> <out.mp4> [fps] [durationMs] [subframes]
// subframes > 1 renders extra in-between frames and blends them into real motion blur.
const puppeteer = require('puppeteer-core');
const { spawn } = require('child_process');
const fs = require('fs'); const path = require('path');
(async () => {
  const [src, out, fpsArg, durArg] = process.argv.slice(2);
  const fps = +(fpsArg || 30), dur = +(durArg || 60000), sub = +(process.argv[6] || 1);
  const wrapped = path.join(path.dirname(path.resolve(src)), '_render.html');
  fs.writeFileSync(wrapped, '<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=1920"></head><body>' + fs.readFileSync(src, 'utf8') + '</body></html>');
  const browser = await puppeteer.launch({ executablePath: '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome', headless: 'new', args: ['--hide-scrollbars', '--force-color-profile=srgb'] });
  const page = await browser.newPage();
  await page.setViewport({ width: 1920, height: 1080, deviceScaleFactor: 1 });
  await page.goto('file://' + wrapped + (process.env.HASH || '#capture'), { waitUntil: 'networkidle0' });
  await page.evaluate(() => document.fonts.ready);
  const ff = spawn('ffmpeg', ['-y', '-loglevel', 'error', '-f', 'image2pipe', '-framerate', String(fps * sub), '-i', '-', ...(sub > 1 ? ['-vf', `tmix=frames=${sub},fps=${fps}`] : []), '-c:v', 'libx264', '-pix_fmt', 'yuv420p', '-preset', 'medium', '-crf', '18', '-movflags', '+faststart', out], { stdio: ['pipe', 'inherit', 'inherit'] });
  const cdp = await page.createCDPSession();
  const n = Math.round(dur / 1000 * fps * sub);
  for (let i = 0; i < n; i++) {
    await page.evaluate((t) => window.seek(t), i * 1000 / (fps * sub));
    const { data } = await cdp.send('Page.captureScreenshot', { format: 'jpeg', quality: 92 });
    if (!ff.stdin.write(Buffer.from(data, 'base64'))) await new Promise((r) => ff.stdin.once('drain', r));
    if (i % 600 === 0) process.stdout.write(`frame ${i}/${n}\n`);
  }
  ff.stdin.end(); await new Promise((r) => ff.on('close', r));
  await browser.close(); fs.unlinkSync(wrapped);
  console.log('done', out);
})().catch((e) => { console.error(e); process.exit(1); });
