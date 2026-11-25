# scripts

- `build-locked.sh <command>`: runs a build with the shared build lock (`/tmp/drivesync-build.lock`) and only
  while memory use is below 60 %, so builds never overlap or starve a small machine. Example:
  `scripts/build-locked.sh cargo test -p drivesync-core`.
