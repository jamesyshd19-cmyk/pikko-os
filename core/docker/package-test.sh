#!/bin/sh
# Installs the pikko .deb into a clean Ubuntu and checks the promises in
# docs/superpowers/plans/2026-11-28-ubuntu-package.md (Review Focus 1-4).
set -eu
fail() { echo "FAIL: $*"; exit 1; }
DEB=$(ls /debs/pikko_*.deb | head -1)
apt-get update -qq >/dev/null
apt-get install -y -qq "$DEB" >/tmp/install.log 2>&1 || { cat /tmp/install.log; fail "install"; }

[ -x /usr/bin/agentd ] || fail "agentd missing"
[ -x /usr/bin/pikko ] || fail "pikko missing"
pikko --help >/dev/null || fail "pikko --help"
[ "$(systemctl --global is-enabled pikko-agentd.service 2>/dev/null)" = "enabled" ] || fail "user service not enabled"

useradd -m tester
as_tester() { su tester -c "$1"; }

# Automatic updates: a conffile adds Pikko's origin to unattended-upgrades.
DROPIN=/etc/apt/apt.conf.d/52pikko-auto-updates
[ -f "$DROPIN" ] || fail "auto-updates drop-in missing"
dpkg-query -W -f='${Conffiles}\n' pikko | grep -q "$DROPIN" || fail "the drop-in is not a conffile"
apt-config dump | grep -q 'origin=Pikko' || fail "unattended-upgrades does not include Pikko"
[ -x /usr/bin/unattended-upgrade ] || fail "unattended-upgrades was not installed (Recommends)"
pikko updates status | grep -q "Automatic updates: on" || fail "updates status"
OUT=$(as_tester 'pikko updates off' 2>&1) && fail "a normal user turned updates off"
echo "$OUT" | grep -q "sudo pikko updates off" || fail "no sudo hint: $OUT"
sudo pikko updates off >/dev/null || fail "sudo pikko updates off"
[ ! -e "$DROPIN" ] && [ -f "$DROPIN.disabled" ] || fail "updates off left the drop-in active"
apt-config dump | grep -q 'origin=Pikko' && fail "Pikko still in unattended-upgrades after off"
pikko updates status | grep -q "Automatic updates: off" || fail "status after off"
sudo pikko updates on >/dev/null || fail "sudo pikko updates on"
apt-config dump | grep -q 'origin=Pikko' || fail "updates on did not restore Pikko"
sudo pikko updates off >/dev/null
as_tester 'mkdir -p /tmp/pk && (agentd --socket /tmp/pk/a.sock --fake-system >/tmp/pk/log 2>&1 &) ; sleep 2'
as_tester 'pikko --socket /tmp/pk/a.sock ask "brightness up"' | grep -q "Set brightness" || fail "brightness"
ID=$(as_tester 'pikko --socket /tmp/pk/a.sock ask "free up space"' | grep -o -E "[0-9a-f]{8}-[0-9a-f-]{27}" | head -1)
[ -n "$ID" ] || fail "no approval id"
as_tester "pikko --socket /tmp/pk/a.sock approve $ID" >/dev/null || fail "approve"
PID=$(pgrep -u tester -x agentd)

# Upgrade/reinstall while running must not kill the daemon.
apt-get install -y -qq --reinstall "$DEB" >/dev/null 2>&1 || fail "reinstall"
kill -0 "$PID" 2>/dev/null || fail "reinstall killed the running agentd"
[ ! -e "$DROPIN" ] || fail "reinstall turned automatic updates back on"

# ...but once idle, it exits cleanly so systemd starts the new version.
# (PID 1 here is this script, which never reaps, so a zombie counts as exited.)
running() { [ "$(ps -o stat= -p "$1" 2>/dev/null | cut -c1)" ] && [ "$(ps -o stat= -p "$1" | cut -c1)" != Z ]; }
i=0
while running "$PID"; do
    i=$((i + 1)); [ "$i" -le 90 ] || fail "agentd did not restart after being replaced"
    sleep 1
done
grep -q "A new version of agentd was installed" /tmp/pk/log || fail "no restart log line"
grep -q "^Restart=always" /usr/lib/systemd/user/pikko-agentd.service || fail "unit does not restart after an update"
grep -q "^SuccessExitStatus=75" /usr/lib/systemd/user/pikko-agentd.service || fail "unit logs the update restart as a failure"

# Purge must leave the user's data untouched.
BEFORE=$(cd /home/tester && find .local/share/pikko .config/pikko -type f 2>/dev/null -exec sha256sum {} + | sort)
apt-get purge -y -qq pikko >/dev/null 2>&1 || fail "purge"
AFTER=$(cd /home/tester && find .local/share/pikko .config/pikko -type f 2>/dev/null -exec sha256sum {} + | sort)
[ "$BEFORE" = "$AFTER" ] || fail "purge changed user data"
[ ! -e /usr/bin/agentd ] && [ ! -e /usr/bin/pikko ] || fail "binaries left after purge"
[ ! -e "$DROPIN" ] && [ ! -e "$DROPIN.disabled" ] || fail "purge left the auto-updates drop-in"

# Without brightnessctl and with real tools, the answer is plain words, not a crash.
apt-get install -y -qq "$DEB" >/dev/null 2>&1
[ -f "$DROPIN" ] || fail "a fresh install after purge did not turn updates on"
as_tester 'mkdir -p /tmp/pr && (XDG_RUNTIME_DIR=/tmp/pr agentd --socket /tmp/pr/a.sock >/tmp/pr/log 2>&1 &) ; sleep 2'
OUT=$(as_tester 'pikko --socket /tmp/pr/a.sock ask "brightness up"' 2>&1 || true)
echo "$OUT" | grep -q -i "panicked" && fail "panic: $OUT"
[ -n "$OUT" ] || fail "no message without brightnessctl"
echo "without brightnessctl: $OUT"

echo "PACKAGE TEST OK"
