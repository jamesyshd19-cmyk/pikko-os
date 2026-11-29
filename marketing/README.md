# Marketing

## Trailer (21 s, 1920×1080, 24 fps, motion blur)

`trailer.html` is the whole trailer as one timed animation. Open it in a browser to watch it.

To render it to MP4 (needs Node, ffmpeg and Google Chrome):

```
npm i puppeteer-core@23.11.1
node render.js trailer.html pikko-trailer-21s.mp4 24 21000 8   # 8 blended sub-frames = motion blur
```

Rendered videos are not committed. They are listed in `.gitignore`.

## Demo of the real command (23 s, 1920×1080)

`demo.html` is a short demo of the `pikko` command. Every line in its terminal is real output from pikko 0.3.0, recorded with `agentd --fake-system` (pretend tools and a pretend home folder), and the video says so. The landing page plays a 1280-wide copy.

```
node render.js demo.html pikko-demo-23s.mp4 30 23200 2
```

When the CLI's wording changes, record it again the same way (`agentd --fake-system --socket a.sock`, then `pikko --socket a.sock ask "free up space"` and so on) and update the `STEPS` list.

## Launch posts

`launch-posts.md` has drafts for Show HN, r/LocalLLaMA and r/linux. Fill in the `[…]` parts in your own words before posting.

Wording rules for anything we publish:
- No "world's first" claims.
- Never promise "no malware". Say "no antivirus subscription".
- Label numbers that are design targets as design targets.
- The end card says "Coming soon" until there is a release.
