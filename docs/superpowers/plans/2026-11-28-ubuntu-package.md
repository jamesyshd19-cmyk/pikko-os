# Ubuntu package Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Anyone on Ubuntu can run `sudo apt install pikko` and get `agentd` and the `pikko` command, with agentd starting automatically at login.

**Architecture:** `cargo-deb` builds a `pikko` .deb from the workspace. A systemd **user** service runs agentd per user. GitHub Actions builds and tests on every push. On a `v*` tag it builds amd64 and arm64 packages inside `ubuntu:26.04`, installs them in a clean container, and publishes a signed static apt repository to GitHub Pages.

**Tech Stack:** cargo-deb 2.x, systemd user units, Docker `ubuntu:26.04`, GitHub Actions (`ubuntu-24.04`, `ubuntu-24.04-arm` runners), `apt-ftparchive`, GnuPG.

**Spec:** `docs/design/2026-11-27-pikko-os-design.md` section 8.4 (Ubuntu quick path: `apt install` adds Pikko; files, apps and settings stay) and section 9 (free, open source).

## Global Constraints
- The package is named `pikko`, version `0.1.0`, licensed Apache-2.0.
  - **Binaries:** `/usr/bin/agentd`, `/usr/bin/pikko`.
  - **User unit:** `/usr/lib/systemd/user/pikko-agentd.service`.
- **Depends:** only what the binaries link against (from `$auto`). **Recommends:** `brightnessctl, wireplumber`. **Suggests:** `snapper`.
- **Removing or purging the package never touches user data:**
  - `~/.local/share/pikko` (staging, history);
  - `~/.config/pikko` (settings).
- The service runs as the logged-in user, never as root. The socket is `$XDG_RUNTIME_DIR/pikko/agentd.sock`.
- **apt repository:**
  - Signed with a dedicated Pikko signing key.
  - The private key lives only in the GitHub Actions secret `PIKKO_APT_SIGNING_KEY`, plus an offline backup in the macOS Keychain. It is never printed, committed or pasted.
  - Clients use `Signed-By` with a deb822 `.sources` file.
- No Claude attribution in commits or files.

## Review Focus
1. **Purge with staged files present:** user files in staging must survive `apt purge pikko`. Tested in Task 2.
2. **Upgrade while agentd is running:** the new binary is used at the next login, and the running daemon isn't killed mid-approval. The unit uses `ExecReload=` none, with no restart in postinst. Tested in Task 2 by reinstalling with agentd running.
3. **Install on a machine without a graphical session (server):** install succeeds, and nothing fails because there's no user session bus. postinst only runs `systemctl --global enable`, which needs no running user manager. Tested in Task 2 (container has no session).
4. **Missing recommends (no brightnessctl):** `pikko ask "brightness up"` gives a plain-words error, not a crash. Tested in Task 2.

---

### Task 1: Package metadata, user service, maintainer scripts
**Files:**
- Modify: `core/agentd/Cargo.toml`, adding a `[package.metadata.deb]` section with `name = "pikko"`, assets for both binaries, the unit and the docs, and `maintainer-scripts = "packaging/debian/"`.
- Create: `core/packaging/pikko-agentd.service`, `core/packaging/debian/postinst`, `core/packaging/debian/prerm`, `core/packaging/debian/postrm`, `core/packaging/copyright`.

**Interfaces:**
- **Unit:** `ExecStart=/usr/bin/agentd`, `Restart=on-failure`, `WantedBy=default.target`, with `Description=Pikko assistant`.
- **postinst** (`configure`): `systemctl --global enable pikko-agentd.service || true`, then a one-line message telling the user it starts at next login, or now with `systemctl --user start pikko-agentd`.
- **prerm** (`remove`): `systemctl --global disable pikko-agentd.service || true`.
- **postrm:** never removes anything under any home directory.

- [ ] Step 1: Write the files, then run `cargo deb -p agentd --no-build` inside the container (Task 2 script) and list the contents with `dpkg-deb -c`. Expected: the 2 binaries, the unit, `copyright` and `README`.
- [ ] Step 2: Commit.

### Task 2: Clean-container install test
**Files:**
- Create: `core/docker/package.Dockerfile` (from `ubuntu:26.04`; builds with cargo-deb), `core/docker/package-test.sh`.

**What it does, in a fresh `ubuntu:26.04` container:**
1. `apt-get install -y ./pikko_0.1.0-1_<arch>.deb`.
2. Check that `/usr/bin/agentd` and `/usr/bin/pikko` exist, and that `pikko --help` exits 0.
3. Check that `systemctl --global is-enabled pikko-agentd.service` prints `enabled`.
4. As a non-root user `tester`, start `agentd --fake-system` with a short socket path.
   - `pikko ask "brightness up"` prints `Set brightness`.
   - `pikko ask "free up space"` followed by `pikko approve <id>` stages files.
5. Reinstall the same .deb while agentd is running. agentd is still alive afterwards.
6. `apt-get purge -y pikko`. The tester's `~/.local/share/pikko` staging content is byte-identical before and after, and both binaries are gone.
7. Without brightnessctl and without `--fake-system`, `pikko ask "brightness up"` exits non-zero with a plain message and no panic text.

- [ ] Step 1: Write the script with all assertions. Run it before the Task 1 files exist and watch it fail.
- [ ] Step 2: Run `docker build -f core/docker/package.Dockerfile -t pikko-pkg . && docker run --rm pikko-pkg`. Expected output: `PACKAGE TEST OK`.
- [ ] Step 3: Commit.

### Task 3: CI and release workflows
**Files:**
- Create: `.github/workflows/ci.yml`, `.github/workflows/release.yml`.

**ci.yml** (push and pull request): run `cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings` in `core/` on `ubuntu-24.04`.

**release.yml** (tag `v*`):
1. A matrix of `{amd64: ubuntu-24.04, arm64: ubuntu-24.04-arm}`. Each runs the Task 2 Dockerfile, so it builds inside `ubuntu:26.04` and runs the package test, then uploads the .deb.
2. A `publish` job:
   - gathers the debs into `pool/main/p/pikko/`;
   - runs `apt-ftparchive packages` and `apt-ftparchive release` for `dists/stable/main/binary-{amd64,arm64}`;
   - signs with `gpg` from the `PIKKO_APT_SIGNING_KEY` secret, producing `InRelease` and `Release.gpg`;
   - exports `pikko-archive-keyring.gpg`;
   - deploys to GitHub Pages;
   - attaches the debs to the GitHub Release.

- [ ] Step 1: Validate both files with `actionlint` (run through Docker: `rhysd/actionlint:1.7.7`). Expected: no errors.
- [ ] Step 2: Commit and push. CI must go green on main.

### Task 4: Signing key, Pages, first release, install docs
- [ ] Step 1: Generate a dedicated ed25519 signing key, `Pikko OS apt signing key`, with no passphrase, in a temporary GNUPGHOME. Pipe the armored private key straight into `gh secret set PIKKO_APT_SIGNING_KEY` and into the macOS Keychain (`security add-generic-password -s pikko-apt-signing-key -w "$(cat …)"` via a file, never echoed). Delete the temporary GNUPGHOME.
- [ ] Step 2: Enable Pages with source "GitHub Actions" (`gh api -X POST repos/pikkoos/pikko-os/pages -f build_type=workflow`).
- [ ] Step 3: Add the install section to `README.md`. These are the exact commands users run:

```
sudo install -d -m 0755 /etc/apt/keyrings
curl -fsSL https://pikkoos.github.io/pikko-os/pikko-archive-keyring.gpg | sudo tee /etc/apt/keyrings/pikko.gpg >/dev/null
printf 'Types: deb\nURIs: https://pikkoos.github.io/pikko-os\nSuites: stable\nComponents: main\nSigned-By: /etc/apt/keyrings/pikko.gpg\n' | sudo tee /etc/apt/sources.list.d/pikko.sources
sudo apt update && sudo apt install pikko
```

- [ ] Step 4: Tag `v0.1.0` and push. The release workflow goes green.
- [ ] Step 5: In a fresh `ubuntu:26.04` container, run exactly the README commands. `pikko --help` works.
