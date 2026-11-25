#!/usr/bin/env bash
# Runs a build command (cargo, trunk, cargo tauri) on this small machine without starving it:
# - waits for the shared build lock, so this repo's builds never overlap other projects' builds (Gradle);
# - waits until memory use is below 60 %, and gives up if it never gets there.
#
# Usage: scripts/build-locked.sh cargo test -p drivesync-core
set -euo pipefail

LOCK=/tmp/drivesync-build.lock
MAX_USED_PERCENT=60

used_percent() {
  awk '/MemTotal/ {t=$2} /MemAvailable/ {a=$2} END {printf "%d", (t-a)*100/t}' /proc/meminfo
}

exec 9>"$LOCK"
flock 9
for _ in $(seq 1 60); do
  if [ "$(used_percent)" -lt "$MAX_USED_PERCENT" ]; then
    exec "$@"
  fi
  sleep 5
done
echo "build-locked: memory stayed above ${MAX_USED_PERCENT}% for 5 minutes; not building" >&2
exit 1
