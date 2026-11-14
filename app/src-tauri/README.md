# app/src-tauri

The Tauri shell: `main`, the tray, plugins (autostart, single instance, notifications, dialog, updater, window
state), and the commands and events that connect the UI to the sync service. The service keeps running when the
window is closed; the window is destroyed to free the webview's memory.

Not built yet. See `docs/PLAN.md`, sections 5 and 7 (milestones D2 and D9).
