# Launch posts (drafts)

**On hold.** Don't post these yet. The launch waits until computer control ("use my computer for me", with its hard stops) works through the `pikko` command. Brightness and volume are not a 2026 headline. When it lands, rewrite the "What works today" paragraphs around it, and record a new demo.

Drafts for the first public launch, aimed at developers and open-source people (see the marketing plan: launch to technical people now, build the audience for the full OS in parallel). The founder posts these himself, from his own accounts.

Before posting:
- Fill in every `[…]` in your own words. Don't post a story that isn't yours.
- Check the claims against the release you're linking to. Every claim below was checked against pikko 0.3.0 on 29 November 2026.
- Follow the wording rules in `README.md`: no "world's first", never promise "no malware", and label targets as targets.
- Post on one site per day, and stay around for the first two hours to answer comments.

Link to share: https://pikkoos.github.io (it has the interactive mock-up, the real demo video and the install steps).

---

## Hacker News (Show HN)

**Title** (80 characters at most):

> Show HN: Pikko – an AI that runs your computer, asks first, and can undo

**Text:**

> Hi HN. I'm building Pikko OS, a free, open-source (Apache-2.0) Linux desktop where you say what you need and the computer does it.
>
> [One or two sentences, in your own words, on why you started it.]
>
> What works today is the core: agentd, a small Rust service, and the `pikko` command, on Ubuntu 26.04 and, as an assistant beside macOS, on Mac. Say "free up space" and it shows exactly what it would move, waits for your OK, and `pikko undo` puts it all back.
>
> The part I care most about is safety:
>
> - Every action has a permission tier. Small things just happen. Risky things wait for `pikko approve`. Some things, like signing in and payments, the AI can never do at all (`pikko tiers` lists them).
> - Before a system change it takes a snapshot (btrfs/snapper where available, a file-level fallback otherwise), so `pikko undo` puts it back. "Free up space" moves files to a staging area for 7 days instead of deleting them.
> - Simple commands are matched by fixed patterns and never reach a model. Everything else goes to a small local model through Ollama (llama3.2:3b by default). A cloud model through your own OpenRouter key is optional, capped at $5 a month by default, and `pikko device-only on` turns it off.
> - The model can only choose from a fixed set of typed tools. It never gets a shell.
>
> The desktop shell (a dock with an ask bar, windows, a control centre) comes next. The site has an interactive mock-up of it, labelled as a mock-up, and a 28-second video of the real CLI.
>
> I'd love feedback on the permission-tier model, on the undo design, and from anyone who knows Wayland or Ubuntu packaging.
>
> Site: https://pikkoos.github.io
> Code: https://github.com/pikkoos/pikko-os

---

## r/LocalLLaMA

**Title:**

> I'm building a Linux desktop where a 3B local model runs the system, with permission tiers and undo

**Text:**

> Pikko is an open-source (Apache-2.0) AI core for Linux, with a Mac assistant mode. The idea is that a small local model is enough to run your computer, provided it can't do anything dangerous by accident.
>
> How it's set up:
> - **Fixed patterns first.** Simple requests such as "free up space" or a volume change never reach a model.
> - **Then a small local model** (llama3.2:3b through Ollama by default; `PIKKO_LOCAL_MODEL` changes it). It can only call typed tools (display, audio, storage), never a shell.
> - **The cloud is optional:** your own OpenRouter key, capped at $5 a month by default, and off completely with `pikko device-only on`.
> - **Safety lives outside the model.** Permission tiers decide what just happens, what waits for `pikko approve` and what the AI can never do. Every system change is snapshotted, so `pikko undo` works.
>
> [What you'd like to learn from this community, for example which small models people find reliable at tool calling.]
>
> Demo and install: https://pikkoos.github.io
> Code: https://github.com/pikkoos/pikko-os

---

## r/linux

**Title:**

> Pikko: an open-source AI core for Ubuntu that asks before risky changes and snapshots everything (early preview)

**Text:**

> [One or two sentences, in your own words, on who you are and why you're building it.]
>
> Pikko OS is meant to become a Linux desktop for people who find Windows hard: you ask, it does. Today it's an early preview of the core, a Rust service plus the `pikko` command, packaged as a signed apt repository for Ubuntu 26.04. It works with btrfs/snapper snapshots, PipeWire (`wpctl`) and `brightnessctl`. Removing it (`sudo apt purge pikko`) never touches your files or settings.
>
> It's Apache-2.0, and I'm looking for help with Wayland (the shell comes next), packaging and accessibility. There are some good first issues on GitHub.
>
> https://pikkoos.github.io, https://github.com/pikkoos/pikko-os

---

## After launch

- Reply to every comment in the first day, especially critical ones. Say plainly what isn't built yet.
- Point newcomers who want to help to the issues labelled "good first issue".
- Note which post brought visitors. GitHub's Insights › Traffic shows referrers for the repository.
