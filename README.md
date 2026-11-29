<p><img src="brand/png/pikko-lockup-on-light.png" alt="Pikko" width="320"></p>

# Pikko OS

**A free, open-source, Linux-based desktop where you ask and the computer does it.**

**Website: [pikkoos.github.io](https://pikkoos.github.io)**. Try the interactive desktop mock-up, watch the real `pikko` command, and see how it compares with Windows.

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

**Early preview.** The AI core (`agentd`) and the `pikko` command work on Ubuntu and, as an assistant, on Mac: permission tiers, ask-first approvals, undo, brightness, volume and "free up space". The desktop shell is next.

- AI core: [`core/`](core/)
- Design: [`docs/design/2026-11-27-pikko-os-design.md`](docs/design/2026-11-27-pikko-os-design.md)
- Concept page: open [`prototype/concept.html`](prototype/concept.html) in a browser
- Website: [pikkoos.github.io](https://pikkoos.github.io), from [pikkoos/pikkoos.github.io](https://github.com/pikkoos/pikkoos.github.io)

## Install on Ubuntu (early preview)

The AI core (`agentd`) and the `pikko` command install on top of Ubuntu 26.04 LTS. Your files, apps and settings stay as they are.

```sh
sudo install -d -m 0755 /etc/apt/keyrings
curl -fsSL https://pikkoos.github.io/pikko-os/pikko-archive-keyring.gpg | sudo tee /etc/apt/keyrings/pikko.gpg >/dev/null
printf 'Types: deb\nURIs: https://pikkoos.github.io/pikko-os\nSuites: stable\nComponents: main\nSigned-By: /etc/apt/keyrings/pikko.gpg\n' | sudo tee /etc/apt/sources.list.d/pikko.sources
sudo apt update && sudo apt install pikko
```

Then log out and in again (or run `systemctl --user start pikko-agentd`) and try:

```sh
pikko ask "free up space"     # shows exactly what it would move and waits for: pikko approve <id>
pikko undo                    # after approving: puts it all back
```

Removing Pikko (`sudo apt purge pikko`) never touches your files or settings.

## Install on Mac (assistant only)

On a Mac, Pikko runs as an assistant beside macOS: volume, brightness, "free up space" with approval and undo, your own OpenRouter key kept in the Keychain. It does not replace macOS.

```sh
brew install pikkoos/tap/pikko
brew services start pikko        # starts now and at every login
brew install brightness          # optional: lets Pikko change screen brightness
pikko ask "free up space"
```

## Automatic updates

Pikko keeps itself up to date, so fixes reach you within hours to a day. It is on by default.

- **Ubuntu:** Ubuntu's own `unattended-upgrades` installs Pikko updates along with its security fixes. Turn it off with `sudo pikko updates off` (and back on with `sudo pikko updates on`); you can still update by hand with `sudo apt upgrade`.
- **Mac:** the assistant checks for a new release about every six hours and runs `brew upgrade pikkoos/tap/pikko`. The check sends nothing about you or your computer. Turn it off with `pikko updates off`; update by hand with `brew upgrade pikko`.

`pikko updates` shows whether it is on, the version you have and the last check. After an update the assistant restarts itself once it is idle, never in the middle of a request.

If you installed Pikko 0.2.x, update once by hand (`sudo apt update && sudo apt upgrade`, or `brew update && brew upgrade pikko`); from then on it updates itself.

For maintainers: the release workflow's tap bump runs in the `homebrew-tap` GitHub environment, which is meant to hold the `HOMEBREW_TAP_DEPLOY_KEY` secret limited to `v*` tags.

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
