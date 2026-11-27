# No-App OS: design

Status: draft for founder approval · 27 November 2026
Working name: "No-App OS". The final name is still open (see Open questions).

## 1. Why this exists

Windows and Microsoft Office are hard to use and cost money. Everyday people end up fighting settings, installers, updates and file formats instead of getting things done.

No-App OS is a free, Linux-based desktop where you **ask, and the computer does it**. The AI either runs the machine for you ("my Wi-Fi keeps dropping", "free up space") or makes what you need ("make 3 slides about my bakery", "track my monthly expenses"). Apps still exist, but you rarely have to find, install or learn one.

## 2. Who it is for

- **Primary:** everyday, non-technical people on Windows who are tired of it: families, small shop owners, students.
- **Secondary:** Ubuntu users who want an AI-first desktop without reinstalling.
- **First version:** *open question* (founder's own laptop, or a small group of non-technical testers). Proposal: the founder's laptop first, then 5 to 10 testers.

## 3. Goals, non-goals, anti-goals

**Goals**
1. One place to ask (typed or spoken) that can control the system and make documents, slides, sheets and small apps.
2. Feels like a real OS: wallpaper, windows, dock, menu bar, control centre, desktop icons, Bin, lock screen.
3. Every system change is safe: the AI asks before risky actions, and a snapshot taken first makes the change undoable.
4. Easy to switch: install on top of existing Ubuntu, or migrate from Windows with files and settings carried over.
5. Free for everyday use. Heavy cloud AI use can be a paid tier.
6. Open source (Apache-2.0).

**Non-goals (for now)**
- Writing a kernel, drivers or a new OS from scratch. Ubuntu provides those.
- Running Windows `.exe` programs. Wine or Proton may come later as an optional extra.
- Phones and tablets.
- Gaming as a focus.

**Anti-goals (failure even if it "works")**
- The AI does something destructive or irreversible without the user's clear OK.
- The AI types passwords, approves payments or sends messages on its own.
- A user loses files during migration or install.
- The basic experience needs a paid subscription or a constant internet connection.
- It looks like a web app in a browser instead of an operating system.

## 4. Decisions made with the founder

| Decision | Choice | Rejected alternatives and why |
|---|---|---|
| Base | AI layer on **Ubuntu LTS**, later shipped as its own branded distro | OS from scratch: years of work for no user benefit |
| App model | **Generated apps** (made by the AI on request) + **built-in apps** + **pinned web apps** + **Flatpak** for the rest | Web-apps only: blocks real desktop software. Classic app stores only: nothing new for users |
| Office | **AI-generated documents** with reliable export to .docx/.xlsx/.pptx/.pdf; OnlyOffice bundled for heavy editing | LibreOffice as default: dated look. Building an office suite: too big |
| Where the AI runs | **Hybrid**: small local model for system control and quick answers (free, offline, private); cloud model for making things | Cloud only: costs money per request and needs internet. Local only: too weak on most laptops |
| Interface | OS-style desktop with the **AI in the dock** (see the interface prototype) | Dashboard or web-page layout: founder rejected it as "not like an OS" |
| License | **Apache-2.0** | GPL-3.0: keeps forks open but discourages company contributors |
| Migration | **Ubuntu: install on top. Windows: migration assistant + installer** (section 7) | Fresh install only: too much friction for switchers |

## 5. Architecture

```
            ┌───────────────────────────── Desktop shell (UI) ──────────────────────────────┐
            │ wallpaper · windows · dock with ask bar · menu bar · control centre · Bin     │
            └──────────────┬──────────────────────────────────────────────┬─────────────────┘
                           │ requests / results                           │ opens
                 ┌─────────▼─────────┐                         ┌──────────▼──────────┐
                 │  agentd (AI core) │                         │  App runtime        │
                 │  router · planner │                         │  generated apps     │
                 │  permission tiers │                         │  (sandboxed web)    │
                 └──┬─────────┬──────┘                         └─────────────────────┘
        local model │         │ cloud model (opt-in, paid for heavy use)
                 ┌──▼──┐   ┌──▼──────────┐
                 │ LLM │   │ Claude API  │
                 └─────┘   └─────────────┘
                           │ typed tool calls only
            ┌──────────────▼──────────────────────────────────────────────────────────────┐
            │ System tools: NetworkManager · BlueZ · PipeWire · UPower · CUPS · PackageKit │
            │ Flatpak · systemd · files · snapshots (btrfs + snapper)                      │
            └──────────────────────────────────────────────────────────────────────────────┘
```

### 5.1 Desktop shell
- A Wayland session. Proposal: a wlroots-based compositor (for example labwc) with the shell UI (dock, menu bar, control centre, launcher, notifications) built in web technology through a layer-shell WebView. *Builder's call.*
- It must feel native: real windows for all apps, keyboard shortcuts, multi-monitor support, a lock screen.

### 5.2 agentd: the AI core (system service)
- **Router:** the local model classifies each request as a system job or quick answer (handled locally) or a make-something job (sent to the cloud if allowed).
- **Tools:** a fixed, typed registry (`wifi.connect`, `display.set_brightness`, `storage.cleanup_plan`, `apps.install`, ...). Each tool talks to a system API over D-Bus. **The AI never runs free-form shell commands.**
- **Permission tiers** (user-adjustable in the control centre):
  - *Just does it:* volume, brightness, Wi-Fi, Bluetooth, text size, printers.
  - *Asks first:* deleting files, installing or removing apps, network changes that drop the connection, sending anything online.
  - *User only:* passwords, payments, account sign-ins, disk encryption.
- **Snapshots:** taken before every "asks first" action, using btrfs + snapper. "Undo that" rolls back the last change, and Overview shows a timeline. The installer must create btrfs (Ubuntu defaults to ext4).
- **Without btrfs (most existing Ubuntu installs, Phase 1):** *my call.* Undo still works, at a smaller scope:
  - deleted files go to a recoverable staging area, never removed outright;
  - settings changes store the previous value;
  - package changes are reversed from the package manager's history.
  
  Any "asks first" action that has none of these undo paths is refused on ext4, and the AI explains why. Users never get an irreversible change by accident.
- **Untrusted content:** web pages, files and emails the AI reads are data, never instructions. An action suggested by content always needs the user's OK.

### 5.3 Models
- **Local:** a small open model (roughly 3B to 8B parameters, quantised) through llama.cpp or Ollama. It must work on an 8 GB RAM laptop without a GPU. *Model choice is the builder's call; benchmark tool-calling accuracy.*
- **Cloud:** Claude through the Anthropic API for documents, slides and app generation. The menu bar always shows when a request goes to the cloud. A "This device only" switch disables cloud entirely.
- **What the cloud may see:** *my call.* Only what the request is about: the user's words plus the specific files or text they point at. It never sees the whole disk, screenshots without asking, passwords or system logs. The first cloud request for a given file asks permission ("Send *budget.xlsx* to the cloud to make the chart?") and offers "always for this folder".
- **Without cloud:** system control, quick answers, Notes, Files and every built-in app work fully offline. Making documents and apps without cloud is best-effort: simple templates filled by the local model.
- **Voice:** *my call.* On-device speech recognition with whisper.cpp (small model). English first, then Tamil and Hindi.

### 5.4 Generated apps and documents
- A generated app is a folder: `app.json` manifest, HTML/CSS/JS, its data and its version history. It runs in a sandboxed WebView with a capability API (its own data folder only; no network unless the user grants it).
- Users change an app by asking. Every version is kept.
- Documents, slides and sheets are generated in an internal format and exported to .docx/.xlsx/.pptx/.pdf. Office-format fidelity is a release blocker.
- **Fidelity bar:** *my call.* An exported file must:
  - open without warnings in current Microsoft Office and OnlyOffice;
  - keep text, headings, lists, tables, images, fonts (with embedded or standard fallbacks), basic charts and slide layouts.
  
  Animations, macros and tracked changes are out of scope for v1. A test suite of 30 real-world sample files is checked in both suites before each release.

### 5.6 Platform target
*My call:* Ubuntu 26.04 LTS on x86_64 first, arm64 later. Minimum 8 GB RAM; no GPU required.

### 5.5 Built-in apps
Files, Browser, Docs, Sheets, Slides, Photos, Music, Calculator, Notes, Camera, Messages and Settings. Proposal: wrap proven open-source apps where they exist (Firefox or Chromium, OnlyOffice) and build the simple ones in the shell's web stack.

## 6. Interface

The prototype canvas (5 screens: Lock, Desktop, Control centre, Overview, Apps) is the reference. Key rules:
- The dock *is* the AI: an ask bar with voice, plus pinned apps.
- Desktop icons include Home, Downloads, quick items, Wallpaper and **Bin**.
- Blue means the AI is working on this device; coral means it is working in the cloud.
- Every AI action names what it changed and offers Undo.

`prototype/concept.html` is the first concept page. The full interface prototype (5 screens) is shared on request and will be added to `prototype/` as screenshots.

## 7. Installer and migration

### 7.1 From Ubuntu (first path to ship)
- Add the project's apt repository, then `apt install noapp-desktop`. This installs agentd, the shell and the built-in apps as a new login session.
- Existing files, apps and settings stay. The user picks "No-App OS" at the login screen and can switch back any time.
- Snapshots need btrfs. On ext4, the first-run assistant explains that undo is limited and offers a guided conversion later.

### 7.2 From Windows
**Migration assistant (a small Windows app, run before switching):**
1. **Checks the PC:** 64-bit CPU, RAM, free disk space, Secure Boot state, and whether BitLocker is on. BitLocker must be suspended before resizing, so the assistant explains and guides this step.
2. **Backs up:** strongly recommends a full backup to an external drive or the cloud before anything else.
3. **Collects what to carry over** (user picks):
   - Documents, Desktop, Pictures, Music, Videos, Downloads
   - Browser bookmarks
   - Wallpaper
   - Wi-Fi network names (passwords only if the user agrees)
   - A list of installed programs, which first boot maps to built-in apps, Flatpak or web-app equivalents
   
   Passwords stay with the user's password manager or browser sync and are never exported by the assistant.
4. **Makes the install USB** with the downloaded image, verified by checksum.
5. **Turns off Windows Fast Startup** (with permission) so the Windows drive can be read safely afterwards.

**Installer (boots from the USB):**
- **Try it** without installing (live session).
- **Install beside Windows:** dual boot. Windows is shrunk safely and nothing is deleted.
- **Replace Windows:** only after a typed confirmation that names the disk, plus a check that a backup exists.
- Creates btrfs with snapshots, sets up the user account, and on first boot imports the files the assistant collected (or reads them from the Windows partition).

Proposal for the installer engine: **Calamares** (brandable, used by many distros, supports dual boot). Alternative: Ubuntu's own installer. *Builder's call after a spike.*

### 7.3 Migration safety rules
- Never delete or overwrite a partition without explicit, specific confirmation.
- Never touch an encrypted (BitLocker) volume without the user unlocking or suspending it themselves.
- A failed install must leave Windows bootable.

## 8. Privacy and business
- On-device by default. Cloud requests are visible, opt-in and switchable off.
- Free: the whole OS plus local AI. Paid: higher cloud usage (pricing open).
- No ads, and no selling of user data.

## 9. Roadmap

| Phase | What | Install path |
|---|---|---|
| 1 | AI core: agentd, tool registry, permission tiers, snapshots, local model; basic shell with dock and ask bar | `apt install` on Ubuntu |
| 2 | Make, don't install: generated documents, slides, sheets and apps; Office export | Ubuntu |
| 3 | Full OS feel: built-in apps, control centre, Overview, Bin, lock screen; browser and Flatpak | Ubuntu |
| 4 | Own OS: branded ISO, Calamares installer, Windows migration assistant | USB installer + Windows assistant |

## 10. Open questions (founder)
1. Final project name, and a trademark check on it.
2. Who uses the first version. If outside testers come before Phase 4, they need a ready-made install image and a way to send feedback much earlier.
3. How cloud AI is paid for: user brings their own API key, the project runs a metered service with a free monthly allowance, or both. A metered service needs accounts, rate limits and abuse controls built in Phase 2.

## 11. Left to the builder
- Compositor and WebView stack for the shell.
- Local model and runtime choice, based on benchmarks.
- Internal document format and export libraries.
- Installer engine, after a spike.
- Packaging layout (deb packages, apt repository hosting).
