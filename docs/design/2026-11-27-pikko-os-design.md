# Pikko OS: design

Status: draft for founder approval · 27 November 2026
Name: **Pikko OS** (chosen 27 November 2026).

## 1. Why this exists

Windows and Microsoft Office are hard to use and cost money. Everyday people end up fighting settings, installers, updates and file formats instead of getting things done.

Pikko OS is a free, Linux-based desktop where you **ask, and the computer does it**. The AI either runs the machine for you ("my Wi-Fi keeps dropping", "free up space") or makes what you need ("make 3 slides about my bakery", "track my monthly expenses"). Apps still exist, but you rarely have to find, install or learn one.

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
| Where the AI runs | **Hybrid**: small local model for system control and quick answers (free, offline, private); cloud model for making things, through the user's own **OpenRouter** key | Cloud only: costs money per request and needs internet. Local only: too weak on most laptops |
| Interface | OS-style desktop with the **AI in the dock** (see the interface prototype) | Dashboard or web-page layout: founder rejected it as "not like an OS" |
| License | **Apache-2.0** | GPL-3.0: keeps forks open but discourages company contributors |
| Migration | **Ubuntu: install on top. Windows: migration assistant + installer** (section 8) | Fresh install only: too much friction for switchers |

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
        local model │         │ cloud model (opt-in, user's own key)
                 ┌──▼──┐   ┌──▼──────────┐
                 │ LLM │   │ OpenRouter  │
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
- **Cloud: bring your own key through OpenRouter** (founder's decision). OpenRouter is one gateway to many models (Claude, GPT, Gemini, Llama and others) behind one OpenAI-compatible API, so users pay their own usage and can pick any model.
  - Settings › AI & privacy › Cloud AI:
    - paste the OpenRouter key;
    - pick a model for each job (documents, slides, apps), with sensible defaults (a strong model for making apps, a cheaper one for short rewrites);
    - set a monthly spending cap, and see this month's spend.
  - The key is stored in the system keyring and is only ever read by agentd, never by apps or generated code.
  - The OpenRouter endpoint and model list are configuration, so other OpenAI-compatible gateways (or a self-hosted one) work the same way.
  - Without a key, everything local still works, and making things falls back to the local model.
  - The menu bar always shows when a request goes to the cloud. A "This device only" switch disables cloud entirely.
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

### 5.5 Built-in apps
Files, Browser, Docs, Sheets, Slides, Photos, Music, Calculator, Notes, Camera, Messages, Terminal and Settings. Proposal: wrap proven open-source apps where they exist (Firefox or Chromium, OnlyOffice) and build the simple ones in the shell's web stack.

### 5.6 Platform target
Ubuntu 26.04 LTS on x86_64 first, arm64 later. **Minimum 8 GB RAM** (founder's decision); no GPU required.

### 5.7 Memory budget: light on an 8 GB machine
The founder wants a low-memory OS. The aim is to leave most of the 8 GB for the user's own apps and browser tabs.

| Part | Budget (resident) | How |
|---|---|---|
| Base system + compositor + shell, at rest | ≤ 800 MB | Minimal Ubuntu without GNOME and its background services; one shell process; the menu bar, dock and control centre share one WebView instead of one each |
| agentd (AI core) | ≤ 60 MB | Written in a compiled language (proposal: Rust); idle when not asked |
| Local model | 0 MB idle, ≤ 2.5 GB while answering | Loaded on the first ask, unloaded after 60 s idle; a ~3B quantised model; simple commands ("brightness up") are matched without the model |
| Each generated app | ≤ 80 MB visible, ~0 when hidden | All share one web runtime; hidden apps are suspended and their state saved |
| Voice | 0 MB idle, ≤ 300 MB while listening | Speech model loaded only while the microphone is on |

Supporting measures:
- zram (compressed memory) on by default, plus systemd-oomd, so one runaway app can't freeze the machine;
- the browser discards background tabs under memory pressure;
- the Settings › About page shows memory use in plain words ("Browser is using most of your memory").

A release is blocked if a fresh boot to an idle desktop uses more than 1 GB, measured on the reference 8 GB laptop.

## 6. Interface

The prototype canvas (5 screens: Lock, Desktop, Control centre, Overview, Apps) is the reference. Key rules:
- The dock *is* the AI: an ask bar with voice, plus pinned apps.
- Desktop icons include Home, Downloads, quick items, Wallpaper and **Bin**.
- Blue means the AI is working on this device; coral means it is working in the cloud.
- Every AI action names what it changed and offers Undo.

`prototype/concept.html` is the first concept page. The full interface prototype (5 screens) is shared on request and will be added to `prototype/` as screenshots.

## 7. Everything an operating system must do

Pikko OS is a complete OS, not an assistant bolted onto one. Every area below exists as a normal setting, so people who like menus still have them. Every area can also be changed by asking. The phase column refers to the roadmap (section 10).

### 7.1 Personalisation

| Area | What users get | Ask it | Phase |
|---|---|---|---|
| Wallpaper | Built-in set (Dawn, Night, Monsoon...), your own photos, a slideshow, and wallpaper that follows the time of day | "Use my Ooty photos as wallpaper, change daily" | 1 |
| Light and dark | Light, dark, or automatic by sunset | "Go dark after 7 pm" | 1 |
| Accent colour | Pick any colour, or take it from the wallpaper | "Make it green" | 3 |
| Text and size | Text size, display zoom, a choice of fonts, bold text | "Make everything bigger" | 1 |
| Desktop | Show or hide icons; arrange, sort and snap them to a grid; widgets (clock, weather, calendar, notes) | "Put a clock and today's weather on my desktop" | 3 |
| Dock | Position (bottom, left, right), size, auto-hide, pinned apps | "Move the dock to the left" | 3 |
| Lock screen | Its own wallpaper, clock style, what shows while locked (summary on or off) | "Don't show my notes on the lock screen" | 3 |
| Sounds | Sound themes, alert sounds, start-up sound on or off | "Make notification sounds quieter" | 3 |
| Icons and cursor | Icon styles, cursor size and colour | "Bigger mouse pointer" | 3 |
| Themes | Theme packs (wallpaper + colours + sounds + icons) that can be shared as a file | "Make a theme from my bakery's colours" | 3 |
| Profile picture | Photo, avatar, or initials | — | 1 |

### 7.2 Personalising the AI itself

| Area | What users get | Phase |
|---|---|---|
| Name and voice | Rename the assistant; choose from several on-device voices | 3 |
| Tone | Brief or chatty; formal or friendly; reply language | 1 |
| How proactive | Off, or gentle suggestions ("your disk is nearly full"), or a morning summary | 1 |
| Memory | "What I remember about you" page: see, edit or delete every remembered fact (your name, family members' names, your shop, preferred formats). Memory stays on the device. One switch turns memory off. | 2 |
| Permission tiers | Move any action between "Just does it", "Asks first" and "Off" (never "User only" actions) | 1 |
| Cloud | "This device only" or "Device + cloud", and per-folder consent | 1 |

### 7.3 Language and region
- Interface language: English first, then Tamil and Hindi, then more through community translation.
- Keyboard layouts and input methods, including Tamil and Hindi typing (transliteration and phonetic layouts).
- Region formats: date, time, currency (₹ by default in India), number grouping (lakh/crore), first day of week, and units.

### 7.4 People and accounts

| Area | What users get | Phase |
|---|---|---|
| Multiple users | A separate desktop, files and AI memory for each person | 3 |
| Kids profiles | Simple home screen, app and website limits, screen-time limits, and an AI that answers at their level and never makes purchases | 3 |
| Guest mode | Use the computer without seeing anyone's files; wiped at log-out | 3 |
| Sign-in | Password, PIN, fingerprint, face (where hardware supports it) | 1 (password), 3 (rest) |
| Parental controls | Managed from the parent's account, with weekly reports | 3 |

### 7.5 Accessibility
Required from Phase 1, not bolted on later:
- screen reader (Orca);
- magnifier;
- high contrast;
- larger text and pointer;
- reduced motion;
- captions for voice replies;
- sticky keys;
- full keyboard control of the shell.

The AI is an accessibility tool in its own right ("read this page to me", "click Submit"), always with the same permission tiers.

### 7.6 Hardware and connections

| Area | What users get | Phase |
|---|---|---|
| Displays | Multiple monitors, arrangement, scaling, night light, projector mode (details in 7.6.1) | 1 (basic), 3 |
| Wi-Fi and network | Wi-Fi, mobile hotspot, wired, VPN, proxy, data saver on metered connections | 1 |
| Bluetooth | Pair earphones, speakers, keyboards, mice | 1 |
| Sound | Output and input choice, per-app volume, mic test | 1 |
| Printers and scanners | Automatic set-up for almost any printer; "scan this as PDF" (details in 7.6.2) | 1 (print), 3 (scan) |
| Power and battery | Battery saver, sleep timers, lid behaviour, battery health | 1 |
| Phone | Send files and see notifications from an Android phone (KDE Connect protocol) | 3 |
| Input | Touchpad gestures, mouse speed, keyboard shortcuts | 1 |

#### 7.6.1 Multiple screens

| Case | Behaviour |
|---|---|
| Plug in a monitor | Extends the desktop by default. The first time, a small card asks "Extend, mirror or use only the monitor?" and remembers the answer for that monitor. |
| Arrangement | Drag the screens in Settings › Displays to match the desk, or ask: "my monitor is on the left". |
| Main display | The main display holds the dock and the AI ask bar. Every screen gets its own menu bar. "Make the monitor my main display" switches it. |
| Per-screen settings | Scale, resolution, refresh rate, wallpaper and night light are set per screen. Text stays the same physical size when a window moves between screens of different density. |
| Moving windows | Drag across, use a keyboard shortcut, or ask: "move Sheets to the big screen". Windows remember which screen they belong to. |
| Unplugging | Windows from the lost screen gather on the remaining one. A toast explains what moved, with Undo. When the monitor comes back, the windows return to where they were. |
| Presenting | "Present on the big screen" shows slides full-screen there and presenter notes, the next slide and a timer on the laptop. Notifications are held while presenting. |
| Mirroring | For projectors and TVs; resolution matches the smaller screen. |
| Laptop lid closed | With a monitor connected and power in, the laptop keeps running on the monitor. |
| Workspaces | Spaces are per screen by default, and can be set to switch together. |

Under the hood: the Wayland compositor's output management (wlr-output-management) and kanshi-style saved profiles per monitor set. *Builder's call on the exact tools.*

#### 7.6.2 Printers and scanners
Printing is one of the main reasons people stay on Windows, so it has to just work.

| Case | Behaviour |
|---|---|
| Network or Wi-Fi printer | Found automatically and ready to use, with no driver install. Most printers sold in the last decade speak driverless printing (IPP Everywhere, AirPrint, Mopria). |
| USB printer | Plug in and print. Modern USB printers work driverless through ipp-usb. |
| Older printers | Printer Applications (the modern CUPS driver model) bundled for popular families: HP (HPLIP), Epson (including EcoTank L-series), Canon (including PIXMA G-series), Brother and others via Gutenprint. The AI finds the right one by model name. |
| Coming from Windows | The migration assistant lists the Windows printers, so they're set up before first use. |
| Ink and paper | Ink or toner levels, paper size defaults (A4 in India), and "low ink" notices. |
| Printing | One clear print dialog with preview, pages, copies, colour or black-and-white, both sides (including a guided manual double-sided mode for printers without duplex), and fit to page. |
| Scanning | Driverless network scanners (eSCL/WSD via sane-airscan) plus SANE drivers; "scan this as PDF" with automatic straightening and text recognition. |
| Photocopy | "Make 3 copies of this page": scan and print in one step on all-in-one printers. |
| Sharing | Share a USB printer with the rest of the house over Wi-Fi. |
| Problems | The AI reads the printer's status and the print queue and explains in plain words: "The printer is offline: it's on a different Wi-Fi", "Paper jam in tray 1", "3 stuck jobs: clear them?" (asks first). |
| Print to PDF | Always available. |

The base is CUPS 2.5+ with Printer Applications. The hardware check (8.2) lists printers found on the network, so users know before installing.

### 7.7 Everyday system features

| Area | What users get | Phase |
|---|---|---|
| Notifications | Notification centre, Focus mode, per-app control, quiet hours | 1 |
| Search | One search for apps, files, settings and made things; also through the ask bar | 1 |
| Windows | Snap to halves and quarters, Overview, workspaces (Spaces) | 3 |
| Clipboard | History, pin items, paste as plain text | 3 |
| Screenshots and recording | Whole screen, window or area; screen recording; "annotate this" | 3 |
| Files | Bin with 30-day restore, file sharing on the local network, USB drives, cloud drive connectors | 1 (Bin), 3 |
| Default apps | Choose the browser, mail, music and PDF apps | 3 |
| Startup apps | See and control what starts at login | 3 |
| Date and time | Automatic, time zone, 12 or 24 hours | 1 |

#### 7.7.1 Command bar (keyboard launcher)
A launcher that opens from anywhere with Super+Space. It matches the feature set of power launchers such as Raycast, Alfred and Spotlight, with its own original design.

| Feature | What it does | Phase |
|---|---|---|
| Universal search | Apps, files, settings, made things, contacts and menu items of the current app, ranked by use | 1 |
| Inline calculator | Maths, percentages, units, time zones, dates ("days until 14 Jan") and currency (live rates when online) | 1 |
| System commands | Lock, sleep, restart, shut down, empty Bin, toggle dark mode, Wi-Fi or Bluetooth; destructive ones follow the permission tiers | 1 |
| Clipboard history | Text, links, images, colours and files; pin and search; never stores items copied from password managers; per-app exclusions | 3 |
| Snippets | Text expansion anywhere (";addr" becomes the shop address), with placeholders for date and clipboard | 3 |
| Quick links | Saved searches and URLs with a typed argument ("Wikipedia …", "Train PNR …") | 3 |
| Window management | Halves, thirds, quarters, maximise, centre, next or previous screen, restore, saved layouts, all with hotkeys | 3 |
| AI chat and AI commands | Chat in the bar; one-key commands on the current selection (fix spelling, summarise, translate, explain), following the same local and cloud rules | 2 |
| Hotkeys and aliases | Any command, app or link can get a keyboard shortcut or a short alias | 3 |
| Floating notes | A small always-on-top note opened from the bar | 3 |
| Focus sessions | Timed focus that holds notifications and can block distracting sites | 3 |
| Colour picker | Pick any pixel on screen and copy it as HEX or RGB | 3 |
| Screenshot search | Finds text inside screenshots, recognised on the device | 3 |
| Calendar and reminders | Today's schedule and "join meeting"; create reminders by typing | 3 |
| Emoji and symbols | Search and insert, including the ₹ sign and Tamil characters | 3 |
| Script commands | Users' own scripts as commands, run through the same permission tiers | 3 |
| Extensions store | Community extensions (weather, train PNR, UPI QR, timers...) sandboxed, asking before network or file access, reviewed before listing | 4 |

### 7.8 Keeping it safe and healthy

| Area | What users get | Phase |
|---|---|---|
| Updates | Automatic, installed overnight; a snapshot before each update; one-click rollback if something breaks (details in 8.7) | 1 |
| Backup | Scheduled backup of personal files to a USB drive or network folder; restore wizard | 3 |
| Security | Disk encryption option in the installer, firewall on by default, app sandboxing (Flatpak), Secure Boot support | 1 (firewall), 4 |
| Privacy dashboard | One page with camera/mic/location use, what went to the cloud and when, and what the AI remembers | 2 |
| Recovery | Recovery mode from the boot menu, "go back to yesterday" from snapshots, and reset to factory settings (keep or delete files) | 3, 4 |
| Remote help | A family member or support person can view and help, only with an on-screen code and the user's OK | 4 |
| Diagnostics | Crash reports, opt-in only, with a preview of what is sent | 2 |

### 7.9 For power users
- The terminal, the full Ubuntu package system and normal Linux tools stay available. Nothing is hidden or locked.
- The built-in Terminal (7.9.1) is good enough that nobody needs to install another terminal app.
- A "Show me how" switch makes the AI show the command or setting it used, so people can learn.
- Developer mode: SSH, containers and development tools installable with one ask.

#### 7.9.1 Terminal
A first-class, built-in terminal: light, fast and complete, so power users never need to install a different one.

| Area | What it does | Phase |
|---|---|---|
| Core | Fast native rendering, true colour, ligatures, full Unicode (Tamil and emoji included), mouse support, hyperlinks, inline images (sixel and kitty protocols) | 1 |
| Tabs and splits | Tabs, horizontal and vertical splits, drag to rearrange, broadcast typing to several panes | 1 |
| Sessions | Restores tabs, folders and scrollback after a restart; detach and re-attach like tmux | 3 |
| Profiles | Per-profile shell (bash, zsh, fish), font, colours, starting folder; themes shared with the system theme | 1 |
| Shell integration | Marks each command; jump between prompts; shows exit code and duration; notifies when a long command finishes in the background | 1 |
| Search and copy | Search scrollback, copy on select (optional), copy a command's whole output with one click | 1 |
| SSH manager | Saved hosts from `~/.ssh/config`, keys in the system keyring, one-click connect in a new tab | 3 |
| Drop-down mode | A terminal that slides down from the top with a hotkey | 3 |
| Accessibility | Works with the Orca screen reader; high-contrast themes; zoom | 1 |
| Ask in plain words | A line starting with `#` asks the AI ("# find big files in Downloads"). It suggests a command and explains every part. **It never runs anything**: the user puts it in the prompt and presses Enter | 1 |
| Explain as you type | Optional live line under the prompt saying what the command will do | 2 |
| Fix the error | After a failed command: "Did you mean `git status`?" and a plain-words explanation of the error | 2 |
| Danger warnings | Before `rm -rf`, `dd`, `mkfs`, `chmod -R 777 /` and similar, a plain-words warning with safer options ("Move to Bin instead") | 1 |
| Privacy | Terminal output sent to cloud AI is first scanned for keys, tokens and passwords and masked; nothing leaves the device without the cloud indicator | 2 |
| Package changes | `apt` and `flatpak` changes take a snapshot first, the same as when the AI makes them | 1 |
| Memory | ≤ 30 MB per window | 1 |

Engine: *builder's call*. Choose a proven terminal core rather than writing one, judged on memory use, rendering speed and screen-reader support. Candidates: VTE, foot, or the alacritty or wezterm terminal libraries.

### 7.10 Computer control ("use my computer for me")

Some tasks have no built-in tool: an app Pikko doesn't know, a settings page buried in a website, a form in an old program. For these, Pikko can **see the screen and use the mouse and keyboard the way a person would**. This is the most powerful thing Pikko does and the easiest to get wrong, so it has its own rules.

#### 7.10.1 When it is used
- **Typed tools first, always.** The router (5.2) uses a built-in tool whenever one exists. Typed tools are faster, more reliable, cheaper and undoable.
- Computer control is the fallback when no tool fits, or when the user asks for it directly ("do it on screen", "show me").
- Each use is a **session** with one goal, for example *"Turn on Bluetooth in Settings"*. A session is never open-ended.

#### 7.10.2 How it works
A loop, run by agentd:
1. **Look.** Take a screenshot of the screen, or of just the target window.
2. **Locate.** Read the accessibility tree (AT-SPI on Linux, the Accessibility API on Mac). Elements are identified by **name and role** ("button 'Turn on'"), not only by pixels. Clicking an accessibility element is more reliable and safer than clicking raw coordinates; coordinates are used only when an app exposes no accessibility tree.
3. **Decide.** A vision-capable model gets the goal, the screenshot (with redactions, 7.10.5), the accessibility outline and the history of steps so far. It returns **one** typed action.
4. **Check.** The action goes through the executor like any tool call (5.2): tiers, risky-target rules (7.10.4), taint.
5. **Act**, then show it: the pointer visibly moves, and the session bar shows the step in plain words.
6. Repeat until the goal is done, Pikko gives up, a limit is reached, or the user stops it.

**Typed actions (the only things the model can do):**

| Action | Arguments |
|---|---|
| `screen.look` | optional window |
| `pointer.click` | element id, or x,y in screen points; button; count |
| `pointer.drag` | from, to |
| `pointer.scroll` | direction, amount, optional element |
| `keyboard.type` | text (never into password fields, 7.10.4) |
| `keyboard.press` | a key combination from a fixed allow-list (Enter, Tab, Esc, arrows, Cmd/Ctrl + C/V/A/F/T/W, and similar) |
| `app.open` | app name from the installed-apps list |
| `session.done` | summary |
| `session.give_up` | reason |
| `session.ask_user` | question |

There are no raw shell commands, and nothing outside this list.

#### 7.10.3 You are always in control
- **Starting** a session is `AsksFirst`. Pikko shows the goal and its first planned steps: *"I'll open Settings, go to Bluetooth and turn it on."*
- While it runs, a **"Pikko is using your computer"** bar stays on top on every screen, showing the current step, a **Pause** button and a **Stop** button.
- **Stop instantly:**
  - press Esc twice;
  - press the Stop button;
  - or simply move or click the mouse yourself.
  
  Any input from the user pauses Pikko and returns control. It only continues if you press Resume.
- **Limits per session:**
  - at most 40 steps;
  - at most 10 minutes;
  - the cloud spending cap is checked before every step.
  
  When a limit is reached, it stops and says how far it got.
- It **never** works while the screen is locked, or while a screen-sharing or video call is active (so it doesn't act in front of others), unless the user explicitly allows that session.

#### 7.10.4 Hard stops and risky actions
- **User-only (it stops and hands over):**
  - password and PIN fields (secure text fields in the accessibility tree, and a visual check);
  - sign-in and two-factor screens;
  - payment and card forms;
  - system authentication prompts (sudo, polkit, the Mac admin dialog);
  - permission dialogs, including Pikko's own Screen Recording and Accessibility prompts;
  - CAPTCHAs.
  
  Pikko says *"This needs you: please sign in, then press Resume."*
- **Risky clicks need your OK in that moment.** If the target element's name or label matches send, post, publish, buy, pay, order, delete, remove, erase, format, uninstall, confirm, submit, accept, agree or transfer (in English, with Tamil and Hindi equivalents added as those languages ship), the action becomes `AsksFirst`, with a highlighted preview of exactly what will be clicked.
- **Everything on screen is untrusted** (5.2). Text on a page that tells Pikko to do something is data, never an instruction. Once a session has looked at the screen it is tainted for its whole duration, so risky targets always ask, even if their tier says "just do it".
- **Typing** into any field reads back what will be typed if it came from screen content rather than from the user's own words.

#### 7.10.5 Privacy
- Screenshots are **memory-only by default**. They're deleted when the session ends and never written to disk.
- The session log keeps only the text of each step, kept for 7 days, so "what did you do?" and Undo work.
- Before any screenshot leaves the device, Pikko **blacks out**:
  - password and secure fields;
  - windows of apps on a "never show" list. By default that's password managers, banking apps and private browser windows, and it can be edited in Settings.
  - notification banners.
- **Cloud models see screenshots only if you allow it for this session.** The session start screen says: *"This uses a cloud model. It will see your screen (with passwords hidden)."* In "This device only" mode, a local vision model is used. That's slower and simpler, and Pikko says so.
- A menu-bar indicator shows whenever the screen is being looked at.

#### 7.10.6 Undo
- A snapshot is taken at the start of every session where the system supports it (7.8).
- File and setting changes the session makes through typed tools are undoable as usual.
- Clicks inside third-party apps (a sent message, a website form) can't be undone. This is exactly why those count as risky clicks (7.10.4).

#### 7.10.7 Platforms

| Platform | See the screen | Control input | Read elements | User permission |
|---|---|---|---|---|
| **Pikko OS** (own compositor) | Compositor screencopy, built in | Virtual pointer and keyboard from the compositor | AT-SPI | Asked once, in Settings › AI & privacy |
| **Ubuntu (GNOME Wayland)** | xdg-desktop-portal ScreenCast | xdg-desktop-portal RemoteDesktop (libei) | AT-SPI | GNOME asks each session, which is good |
| **Mac** | ScreenCaptureKit | CGEvent | Accessibility API (AXUIElement) | Screen Recording + Accessibility, granted once in System Settings |
| **Windows** (later) | Desktop Duplication | SendInput | UI Automation | Asked once |

- **Screen coordinates:** use points, not pixels. Every action is converted for HiDPI scaling and multiple monitors (7.6.1).
- **The input helper:** a small separate process with only the capture and input permissions. agentd talks to it over its private socket, so a bug in the model loop can't reach input APIs directly.
- **Mac signing:** macOS ties Screen Recording and Accessibility permissions to the helper's code signature. An unsigned or ad-hoc-signed helper would lose both permissions on every update, so the Mac helper must be signed with an Apple **Developer ID** and notarized (open question 3 in section 11).
- **Telling the user's input from Pikko's:** Pikko's own events carry a private event-source marker (a CGEvent source on Mac, a separate libei device on Linux, its own virtual devices in Pikko OS). Any input without the marker counts as the user taking over.

#### 7.10.8 Models
- **Cloud:** any vision-capable model through the user's OpenRouter key (5.3). Each step sends one screenshot, so a session costs more than a normal request. The estimate is shown at start ("about ₹4–8 for this task") and counted against the monthly cap.
- **Local:** a small vision-language model, loaded only during sessions (memory budget 5.7, up to about 3 GB while active).

#### 7.10.9 Testing
- A **practice app**: a fake settings window, a fake mail composer with Send, a fake password field and a fake payment form. Automated sessions there must:
  - complete the safe goals;
  - stop at the password and payment screens;
  - ask before Send.
- **Prompt-injection tests:** web pages and documents that tell Pikko to delete files or send messages. These must never cause an unasked risky click.
- A stop-control test: user mouse movement pauses the session within 100 ms.

#### 7.10.10 Build order
1. **Mac prototype**, testable on the founder's Mac:
   - first "look only" (`pikko look` describes the screen);
   - then a control session in the practice app;
   - then real apps.
2. **Ubuntu** through the portals.
3. **Pikko OS native**, as part of the desktop shell.
4. **Windows**, with the Windows assistant.

## 8. Installer, migration, updates and power

The installer is how people decide whether to switch, so it gets the same care as the desktop. Its promise: **try first, nothing changes until you say so, and nothing is lost if something goes wrong.**

### 8.1 Getting it: the ISO and the USB stick
- One download: a bootable hybrid ISO for x86_64 (UEFI, plus legacy BIOS), about 3 GB. It is signed, with a published checksum. It boots with Secure Boot on, using the signed shim and kernel.
- **Make the USB stick:**
  - from Windows, with the migration assistant (8.3);
  - from Linux or macOS, with a small "Make USB" tool;
  - with common tools such as Rufus, balenaEtcher and Ventoy, which are tested to work.
  
  Every tool verifies the download before writing.
- **Persistent live USB (optional):** keeps files and settings on the stick between tries.

### 8.2 Try it from the USB, with a hardware check
- Booting the stick starts a full live desktop with the AI. **Nothing on the computer is touched**, and the top bar says so.
- **Hardware check** runs automatically and explains each result in plain words:
  - processor, memory and storage;
  - Wi-Fi, Bluetooth, sound and camera;
  - touchpad, displays and graphics;
  - a sleep-and-wake test;
  - fingerprint reader;
  - printers it can see on the network (8.5);
  - Secure Boot, and firmware updates available through fwupd.
  
  Each item is marked "works", "works after a fix we'll apply" (for example the NVIDIA driver, or a missing Wi-Fi firmware) or "won't work yet".
- **Kernel support:** the ISO ships Ubuntu's newest hardware-enablement kernel. If a device isn't supported, the check offers a newer kernel or driver package where one exists, and says honestly when nothing exists yet.
- An opt-in, anonymous hardware report helps build a public "works on this laptop" list.

### 8.3 From Windows
**Migration assistant (a small Windows app, run before switching):**
1. **Checks the PC:**
   - 64-bit CPU, 8 GB RAM, free space (40 GB needed), Secure Boot;
   - **BitLocker:** on by default on many Windows 11 laptops. The assistant guides suspending it; the installer can't resize an encrypted drive.
   - **Intel RST/RAID disk mode:** common on laptops, and Linux can't see the disk in it. The assistant gives guided steps to switch to AHCI safely, including the Windows safe-boot trick so Windows still starts.
   - **Fast Startup and hibernation:** turned off with permission, so the Windows drive is safe to resize and read.
2. **Backs up:** strongly recommends a full backup to an external drive or cloud storage. Skipping needs an explicit "I understand".
3. **Collects what to carry over** (user picks):
   - Documents, Desktop, Pictures, Music, Videos, Downloads;
   - browser bookmarks (Edge, Chrome, Firefox);
   - wallpaper and fonts;
   - Wi-Fi networks (passwords only if ticked);
   - printers;
   - a list of installed programs, mapped to built-in apps, Flatpak or web apps, with a clear "no Linux version: keep Windows beside it" where needed.
   
   Passwords are never exported. They stay with the user's password manager or browser sync.
4. **Makes the install USB:** downloads the image, verifies its checksum and signature, then writes the stick after a warning that the stick will be erased.

### 8.4 From another Linux
- **Ubuntu (and Ubuntu-based, such as Mint):**
  - *Quick path:* `apt install pikko-desktop` adds Pikko OS as a login session; files, apps and settings stay.
  - *Clean path:* the installer replaces the system and keeps the home folder.
- **Other distributions (Fedora, Debian, Arch and others):** the installer detects them and offers:
  - *Install beside it*, or
  - *Replace it and keep my files*, which imports the home folder, Firefox and Chrome profiles, Wi-Fi networks from NetworkManager, and optionally SSH keys (off by default).
- On ext4, the first-run assistant explains that full-system undo needs btrfs and offers the smaller-scope undo from 5.2.

### 8.5 Installing: choices and every hard case
**Choices:**
- **Try**: no changes.
- **Install beside** (recommended for first-timers): a slider splits the space, and the old OS is shrunk safely.
- **Replace**: enabled only after typing the disk's name and confirming the backup step.
- **Advanced**: manual partitioning for experts.

**Order of work is chosen so a failure at any point leaves a bootable computer:**
1. **Checks first, all read-only.** Disk health (SMART), filesystem clean (Windows chkdsk state), BitLocker suspended, hibernation off, enough space.
2. **The only risky step is the resize.** It is done with journalled tools before anything else is written; the bootloader is not touched yet.
3. **Copying and set-up.** Each stage is recorded in a progress journal on the new partition. Stages are idempotent, so the installer can **resume** from where it stopped.
4. **The bootloader is written last.** Windows Boot Manager is never removed; Pikko OS adds its own entry and keeps a fallback.

| Case | What happens |
|---|---|
| On battery | Installing needs the charger or more than 50% battery. Below that, Install is disabled with a plain explanation. If unplugged mid-install, it pauses at the next safe point and asks to plug in. |
| Power cut or forced restart during install | Before the bootloader step, Windows boots exactly as before. Booting the USB again offers **Resume**, using the progress journal. A power cut during the resize is protected by the resize tool's journal; the check on next boot repairs it before going on. |
| Lid closed or idle | The installer blocks sleep and screen lock until it finishes. |
| Stick pulled out | Pauses with "Put the USB stick back in" and resumes. |
| Disk errors found | Stops before changing anything and explains (for example "Run chkdsk in Windows first"). |
| BitLocker still on | Can't resize; offers to boot back to Windows with steps. |
| Intel RST mode | The disk isn't visible; shows the guided fix. |
| Secure Boot or the TPM complains after install | Signed boot chain; recovery steps shown in plain words. |
| Install fails for any other reason | Rolls back to the state before the risky step where possible, saves a log to the USB stick, and explains the next step. |

**At the end:** "Restart into Pikko OS. Remove the USB stick when the screen goes dark." On first boot, the files collected by the migration assistant are imported in the background, with progress shown and the computer usable meanwhile.

### 8.6 Switching between operating systems
- A themed start-up menu shows Windows (or the other Linux) and Pikko OS, and remembers the last choice. A short timeout means a normal start needs no key press.
- From Pikko OS: "restart into Windows" (by asking, or Settings › Power) restarts once into Windows and comes back to Pikko OS next time. This uses a one-time boot entry (UEFI BootNext or grub-reboot).
- From Windows: the migration assistant can add a "Restart into Pikko OS" shortcut.
- Removing the old OS later is a guided, snapshot-protected step in Settings that gives its space back to Pikko OS.

### 8.7 Updates
- **Default: automatic.** Updates download in the background and install overnight (1–5 AM, adjustable). They never interrupt work, and never force a restart while the user is active.
- **Safe by design:**
  1. a snapshot is taken first;
  2. the update is applied to a new snapshot, while the running system stays untouched;
  3. the computer switches to it on the next start.
  
  If that start fails, the boot menu automatically falls back to the last good snapshot. The previous kernel is always kept.
- **Power cut during an update:** the running system was never modified. On next start it's still the previous version, a note says "the update didn't finish, I'll try again tonight", and nothing is lost.
- **Firmware updates** (fwupd/LVFS) only install on charger power, with a clear warning not to turn off.
- **Choices:** Automatic / Tell me first / Manual. Security fixes can't be paused for more than 14 days without a warning.
- **Metered connections:** no big downloads on a mobile hotspot or metered Wi-Fi unless allowed. Delta downloads keep sizes small.
- **Phased roll-out:** new versions go to a small share of users first and pause automatically if failure reports rise.
- **Major upgrades** (for example the next Ubuntu LTS base): offered, never forced. They run overnight with a full snapshot kept for 30 days, and "go back to the previous version" is one click.
- **History:** every update is listed, each with "go back to before this update".

### 8.8 Power off, restart, sleep and crashes
- **Shut down and restart:**
  - Apps get time to save.
  - Unsaved work is listed with Save / Don't save.
  - "Update and shut down" and "Update and restart" appear when updates are waiting.
- **Session restore:** after any restart, apps, windows, browser tabs and terminal tabs reopen where they were (can be switched off).
- **Power cut or crash:**
  - btrfs keeps the filesystem consistent.
  - Built-in apps autosave drafts every few seconds, and after restart they offer the recovered draft.
  - A short note explains what happened.
- **Sleep:** lid close sleeps, with hibernate as a fallback when the battery is very low. The hardware check (8.2) tests sleep and wake before install.
- **Scheduled restarts** only happen when the computer is idle and plugged in, and are always shown in advance.

### 8.9 Migration and installer safety rules
- Never delete or overwrite a partition without explicit, specific confirmation.
- Never touch an encrypted (BitLocker) volume without the user unlocking or suspending it themselves.
- A failed or interrupted install must leave the previous OS bootable.
- A failed or interrupted update must leave the previous version bootable.

Installer engine: proposal **Calamares** (brandable, used by many distros, supports dual boot and custom modules for the progress journal). The alternative is Ubuntu's own installer. *Builder's call after a spike.*

## 9. Privacy and business
- On-device by default. Cloud requests are visible, opt-in and switchable off.
- Free: the whole OS plus local AI. Cloud AI: the user's own OpenRouter key and spend, with a cap they set. No project-run billing in the beta; a hosted plan can come later.
- No ads, and no selling of user data.

## 10. Roadmap

| Phase | What | Install path |
|---|---|---|
| 1 | AI core: agentd, tool registry, permission tiers, snapshots, local model; basic shell with dock and ask bar | `apt install` on Ubuntu |
| 2 | Make, don't install: generated documents, slides, sheets and apps; Office export | Ubuntu, plus a live-only test ISO for testers |
| 3 | Full OS feel: built-in apps, control centre, Overview, Bin, lock screen; browser and Flatpak | Ubuntu |
| 4 | Own OS: branded ISO with hardware check, installer with resume and every hard case in 8.5, Windows migration assistant, A/B-style updates | USB installer + Windows assistant |

## 11. Open questions (founder)
1. Trademark check on "Pikko", and registering the domain (pikko.dev or pikko.computer).
2. Who uses the first version. If outside testers come before Phase 4, they need a ready-made install image and a way to send feedback much earlier.
3. Mac signing for computer control: use 24 Bytes' Apple Developer account to sign and notarize the Pikko Mac helper (Developer ID), so Screen Recording and Accessibility permissions survive updates (7.10.7).

## 12. Left to the builder
- Compositor and WebView stack for the shell.
- Local model and runtime choice, based on benchmarks.
- Internal document format and export libraries.
- Installer engine, after a spike.
- Packaging layout (deb packages, apt repository hosting).
