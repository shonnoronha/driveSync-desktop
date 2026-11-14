# external

The Android repository will be added here as a git submodule (`external/driveSync`) in milestone D2. This
repository builds its shared sync engine (`core-sync`) and Drive client (`core-drive`) from that checkout's
`shared/` Gradle build, so both apps run the same engine. See `docs/PLAN.md`, section 2.3.
