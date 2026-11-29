# Remote tests

Runs a shell command on a GitHub Actions runner instead of your own machine.

## When to use it

Any test that needs Docker, the rig, or QEMU, especially when your disk is nearly full.

## How

1. Push your branch (the script refuses if you have unpushed commits, and never pushes for you).
2. Run: `tools/remote-test.sh [--ref REF] [--label TEXT] -- COMMAND...`

   Example: `tools/remote-test.sh --label rig-smoke -- desktop/docker/rig-run.sh ./test.sh`

The script prints the run URL, waits, prints the last 200 lines of the command's log, and exits with the run's status. Logs and any `**/test-artifacts/**` or `os/target/out/**` files are kept as an artifact for 7 days (`gh run download <id>`).

## Limits

- About 14 GB or more of free disk after cleanup.
- 5-hour cap per run.
- KVM may or may not be available; the log says "KVM: usable" or "NOT usable".
- Only people with write access can start runs.

## Public results

This repo is public, so run logs and artifacts are public. Never put secrets in a command or in test output.
