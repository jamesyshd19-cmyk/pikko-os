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
- *agentd runs brew (picked):* agentd already runs at login under launchd. About every 6 hours (first check 10 minutes after start, ±20% jitter) it asks `api.github.com/repos/pikkoos/pikko-os/releases/latest` with only a `pikko-agentd/<version>` User-Agent (no cookies, tokens or identifiers, 10 s timeout). When the tag is newer it runs `brew upgrade pikkoos/tap/pikko` with a fixed argv, brew from `/opt/homebrew/bin` or `/usr/local/bin` only, `NONINTERACTIVE=1`, a 15-minute limit. The result is kept in `~/Library/Caches/pikko/update-status.json`. Network failures are logged and retried next cycle. A release job bumps the tap formula from `SHA256SUMS-macos.txt`.

## Opting out

`pikko updates status|on|off`. On Mac it writes `auto_updates = true|false` to `~/.config/pikko/updates.toml` (0600). On Ubuntu, `sudo pikko updates off` renames the drop-in to `52pikko-auto-updates.disabled`: apt ignores `.disabled` files, and dpkg treats a conffile the admin removed as a local choice, so it stays off across upgrades. `apt remove` keeps conffiles (inert without the package); `apt purge` removes both names.

## Restarting into the new version

Both package managers replace the agentd file while the old process runs. Every 60 s agentd compares the device, inode and mtime of its own path (symlinks followed, for Homebrew's `opt/` link) with what it saw at start. Once it differs and no request is in flight and brew isn't running, agentd logs a line and exits 0; systemd (`Restart=always`) or launchd (`keep_alive true`) starts the new version. Pending approvals live only in memory and expire after 10 minutes anyway, so agentd waits up to 10 minutes for them to be answered before restarting. A missing file (package removed) is never a reason to exit.

## Safety net

The release only publishes when every test job and both builds pass. The apt pool keeps the previous two releases, so someone can roll back with `sudo pikko updates off`, then `apt list -a pikko` and `sudo apt install pikko=<older version>`. A bad release is fixed forward by releasing a higher version, which every install picks up.

## Mac caveat: permission grants

Mac builds are ad-hoc signed. macOS ties Screen Recording and Accessibility grants to the code signature, so each upgrade resets them and people must grant them again. This stops once releases are signed with a Developer ID (and notarised). Until then, the computer-control features should explain the re-grant plainly after an update.
