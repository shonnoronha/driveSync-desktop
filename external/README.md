# external

The Android repository will be added here as a git submodule (`external/driveSync`) in milestone D2. Its
conformance scenarios (the sync engine's expected behaviour, written as data) are run against this repository's
Rust engine, so the phone and the computer sync the same way. See `docs/PLAN.md`, section 2.4.
