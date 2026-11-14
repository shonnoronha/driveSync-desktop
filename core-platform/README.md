# core-platform

Operating-system integration behind small interfaces: tray, start on login, single instance, notifications,
network and metered connections, sleep and resume, the folder picker, "show in file manager", and system theme
and accent. One package per OS: `linux/` (D-Bus: StatusNotifierItem, Secret Service, NetworkManager, logind,
XDG portal), `windows/`, `macos/`.

Not built yet. See `docs/PLAN.md`, sections 5 and 9 (milestone D7).
