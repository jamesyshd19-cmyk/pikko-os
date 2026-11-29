# Automatic updates

Status: approved by the founder · 29 November 2026

## Intent

A fix we release should reach every installed Pikko within hours, without anyone typing a command, and without interrupting a request or a pending approval. People can turn it off.

## Approaches considered

**Ubuntu**
- *Our own systemd timer running `apt-get install pikko`:* full control over timing, but it duplicates what Ubuntu already does, needs a root service of our own and fights apt locks.
- *unattended-upgrades (picked):* installed and enabled on Ubuntu by default, already runs as root on a timer, handles locks, logs and conffile prompts. The package ships `/etc/apt/apt.conf.d/52pikko-auto-updates`, a conffile adding `origin=Pikko,codename=stable` (the Release file sets `Origin: Pikko`, `Codename: stable`) to `Unattended-Upgrade::Origins-Pattern`, and recommends `unattended-upgrades`. Cost: timing follows Ubuntu's `apt-daily-upgrade.timer` (once a day, randomised), so Ubuntu fixes arrive within about a day rather than hours.

**Mac**
- *`brew autoupdate` (the homebrew-autoupdate tap):* upgrades every formula on the machine, which is not ours to decide, and needs an extra tap and its own launchd job.
- *agentd runs brew (picked):* agentd already runs at login under launchd. About every 6 hours (first check 10 minutes after start, ±20% jitter) it asks `api.github.com/repos/pikkoos/pikko-os/releases/latest` with only a `pikko-agentd/<version>` User-Agent (no cookies, tokens or identifiers, 10 s timeout). When the tag is a newer full release (pre-releases are ignored) it runs `brew upgrade pikkoos/tap/pikko` with a fixed argv, brew from `/opt/homebrew/bin` or `/usr/local/bin` only, `NONINTERACTIVE=1` and `HOMEBREW_AUTO_UPDATE_SECS=300`, so brew refreshes the tap instead of trusting a copy up to a day old. brew runs in its own process group, which is killed as a whole after 15 minutes. brew exits 0 with "already installed" when its tap is behind, so the result counts as an update only when `brew list --versions pikko` then shows the new version; otherwise the status reads "the tap doesn't have <version> yet" and the next check tries again. The updater only runs when agentd itself lives under that brew's `opt/pikko` or `Cellar/pikko`, never for a developer build. The result is kept in `~/Library/Caches/pikko/update-status.json`. Network failures are logged and retried next cycle. A release job bumps the tap formula from `SHA256SUMS-macos.txt`.

## Opting out

`pikko updates status|on|off`. On Mac it writes `auto_updates = true|false` to `~/.config/pikko/updates.toml` (0600). On Ubuntu, `sudo pikko updates off` renames the drop-in to `52pikko-auto-updates.disabled`: apt ignores `.disabled` files, and dpkg treats a conffile the admin removed as a local choice, so it stays off across upgrades. `sudo pikko updates on` writes the drop-in shipped with the installed version (never an old copy back, so dpkg sees an unmodified conffile), first under the `.disabled` name and then renamed into place, and removes the `.disabled` file. `pikko updates status` also warns when Ubuntu's own `APT::Periodic::Unattended-Upgrade` isn't "1". `apt remove` keeps conffiles (inert without the package); `apt purge` removes both names.

## Restarting into the new version

Both package managers replace the agentd file while the old process runs. Every 60 s agentd compares the device, inode and mtime of its own path (symlinks followed, for Homebrew's `opt/` link) with what it saw at start. Once it differs and no request is in flight (from receiving a request until its answer is written) and brew isn't running, agentd logs a line and exits with code 75 (EX_TEMPFAIL). systemd starts the new version under `Restart=always`, and also under an older unit's `Restart=on-failure`; launchd (`keep_alive true`) restarts it either way. Pending approvals live only in memory and expire after 10 minutes anyway, so agentd waits up to 10 minutes for them to be answered before restarting. A missing file (package removed) is never a reason to exit.

## Safety net

The release only runs when the tag is `v` plus the workspace version in `core/Cargo.toml`. `vX.Y.Z` is a release; a `vX.Y.Z-suffix` tag is published on GitHub as a pre-release only: no apt repository, no Homebrew tap, and the Mac updater ignores it. It only publishes when every test job and both builds pass. Before pushing, the tap bump downloads every file the formula points at and checks its sha256. The bump job runs in the `homebrew-tap` environment: the founder moves `HOMEBREW_TAP_DEPLOY_KEY` into that environment and limits it to `v*` tags; until then the repository-level secret works.

Installs of 0.2.x predate this and need one update by hand (`sudo apt update && sudo apt upgrade`, or `brew update && brew upgrade pikko`); after that they update themselves. The release notes say so. The apt pool keeps the previous two releases, so someone can roll back with `sudo pikko updates off`, then `apt list -a pikko` and `sudo apt install pikko=<older version>`. A bad release is fixed forward by releasing a higher version, which every install picks up.

## Mac caveat: permission grants

Mac builds are ad-hoc signed. macOS ties Screen Recording and Accessibility grants to the code signature, so each upgrade resets them and people must grant them again. This stops once releases are signed with a Developer ID (and notarised). Until then, the computer-control features should explain the re-grant plainly after an update.
