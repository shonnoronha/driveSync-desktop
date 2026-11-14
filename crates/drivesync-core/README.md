# drivesync-core

The sync engine, ported from the Android app's `core-sync`: models, the three-way planner, conflict naming,
ignore rules, the executor and the per-pair engine, plus the `RemoteStore`, `LocalStore` and `BaseStore` traits.
No I/O dependencies. In-memory fakes sit behind a `testing` feature. Its tests run every conformance scenario
from the Android repository, so both engines behave the same.

Not built yet. See `docs/PLAN.md`, section 2.4 (milestones D3 and D4).
