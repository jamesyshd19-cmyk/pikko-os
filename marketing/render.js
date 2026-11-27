// Usage: node render.js <page.html> <out.mp4> [fps] [durationMs] [subframes]
// subframes > 1 renders extra in-between frames; half of them are blended per frame (a 180-degree film shutter).
// Output is tagged BT.709, limited range, so every player shows the same colours.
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
  const ff = spawn('ffmpeg', ['-y', '-loglevel', 'error', '-f', 'image2pipe', '-framerate', String(fps * sub), '-i', '-', '-vf', [sub > 1 ? `tmix=frames=${Math.max(1, sub / 2)},fps=${fps}` : null, 'scale=in_range=pc:out_range=tv:in_color_matrix=bt601:out_color_matrix=bt709', 'format=yuv420p'].filter(Boolean).join(','), '-colorspace', 'bt709', '-color_primaries', 'bt709', '-color_trc', 'bt709', '-color_range', 'tv', '-c:v', 'libx264', '-pix_fmt', 'yuv420p', '-bsf:v', 'h264_metadata=colour_primaries=1:transfer_characteristics=1:matrix_coefficients=1:video_full_range_flag=0', '-preset', 'medium', '-crf', '18', '-movflags', '+faststart', out], { stdio: ['pipe', 'inherit', 'inherit'] });
  const cdp = await page.createCDPSession();
  const n = Math.round(dur / 1000 * fps * sub);
  for (let i = 0; i < n; i++) {
    await page.evaluate((t) => window.seek(t), i * 1000 / (fps * sub));
    const { data } = await cdp.send('Page.captureScreenshot', { format: 'jpeg', quality: 95 });
    if (!ff.stdin.write(Buffer.from(data, 'base64'))) await new Promise((r) => ff.stdin.once('drain', r));
    if (i % 600 === 0) process.stdout.write(`frame ${i}/${n}\n`);
  }
  ff.stdin.end(); await new Promise((r) => ff.on('close', r));
  await browser.close(); fs.unlinkSync(wrapped);
  console.log('done', out);
})().catch((e) => { console.error(e); process.exit(1); });
