# Marketing

## Trailer (60 s, 1920×1080, 30 fps)

`trailer.html` is the whole trailer as one timed animation. Open it in a browser to watch it.

To render it to MP4 (needs Node, ffmpeg and Google Chrome):

```
npm i puppeteer-core@23.11.1
node render.js trailer.html pikko-trailer-60s.mp4 30 60000
```

Rendered videos are not committed. They are listed in `.gitignore`.

Wording rules for anything we publish:
- No "world's first" claims.
- Never promise "no malware". Say "no antivirus subscription".
- Label numbers that are design targets as design targets.
