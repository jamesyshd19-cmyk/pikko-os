<p><img src="brand/png/pikko-lockup-on-light.png" alt="Pikko" width="320"></p>

# Pikko OS

**A free, open-source, Linux-based desktop where you ask and the computer does it.**

Windows makes everyday people fight settings, installers, updates and file formats. Pikko OS puts an AI in the dock. You say what you need:

- "My Wi-Fi keeps dropping." It finds the cause and fixes it after you say OK.
- "Free up space." It shows exactly what it will delete, takes a snapshot first, and can undo.
- "Make 3 slides about my bakery." Slides appear, ready to export to PowerPoint or PDF.
- "I need to track my monthly expenses." A small working app is made for you on the spot.

It still feels like a real operating system: wallpaper, windows, a dock, a control centre, desktop icons, a Bin and a lock screen. Built-in apps, web apps and Flatpak apps are all there when you want them.

## Principles

1. **Ask first, undo anything.** Risky actions need your OK, and every system change is snapshotted.
2. **You keep the keys.** The AI never types passwords, approves payments or sends messages on its own.
3. **Private by default.** System control runs on a local model that works offline. Cloud AI is visible, opt-in and can be switched off.
4. **Free for everyday use.** No ads, and no selling your data.
5. **Easy to switch.** Install on top of Ubuntu, or move from Windows with your files carried over.

## Status

**Design stage.** Nothing is installable yet.

- Design: [`docs/design/2026-11-27-pikko-os-design.md`](docs/design/2026-11-27-pikko-os-design.md)
- Concept page: open [`prototype/concept.html`](prototype/concept.html) in a browser

## Roadmap

| Phase | What | How you'll install it |
|---|---|---|
| 1 | AI core: system control with permission tiers and snapshots, local model, basic shell with dock and ask bar | `apt install` on Ubuntu |
| 2 | Make, don't install: AI-made documents, slides, sheets and apps, with Office export | Ubuntu |
| 3 | Full OS feel: built-in apps, control centre, Overview, Bin, lock screen | Ubuntu |
| 4 | Own OS: branded installer, plus a Windows migration assistant | USB installer |

## Contributing

We'd love help, especially from people who know Wayland, Ubuntu packaging, local LLMs, accessibility and installers. Start with [CONTRIBUTING.md](CONTRIBUTING.md).

## License

[Apache-2.0](LICENSE)
