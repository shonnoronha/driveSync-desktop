# core-service

The sync service that runs in the background: the in-process scheduler (periodic scans, file-watcher triggers,
remote polling, sync now, resume and network-back catch-ups), one run per folder at a time, a concurrency limit,
backoff, error mapping to folder status and notifications, and the update checker.

Not built yet. See `docs/PLAN.md`, section 5.1 (milestone D6).
