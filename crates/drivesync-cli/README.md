# drivesync-cli

`drivesync`, the command-line client. It runs the same service as the desktop app, without a window:
sign in, add folders, sync once, or keep syncing in the foreground. Also the quickest way to try the engine
against your real Google Drive.

```
drivesync sign-in
drivesync add ~/Notes                 # creates Drive Sync/Notes
drivesync drive-folders               # folders the phone (or another computer) created
drivesync add ~/Phone --link <id>     # links one of them
drivesync sync                        # every folder, once
drivesync run                         # keep syncing until Ctrl+C
```

Run `drivesync help` for everything.
