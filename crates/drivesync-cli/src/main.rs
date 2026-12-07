//! `drivesync`: Drive Sync without a window.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use drivesync_core::{CancelFlag, ConflictPolicy, PairSettings, SyncDirection, SyncProgress};
use drivesync_db::{AppDirs, SyncPair};
use drivesync_platform::network::SystemNetwork;
use drivesync_platform::notify::DesktopNotifier;
use drivesync_service::{AddPair, App, RunResult, Trigger};

const HELP: &str = "drivesync: two-way sync between folders on this computer and Google Drive

USAGE: drivesync <command> [options]

  status                      Account and every synced folder
  sign-in                     Sign in to Google in the browser
  sign-out                    Stop syncing, revoke access, forget everything (files stay)
  drive-folders               Drive Sync folders you can link (e.g. made by the phone)
  add <path> [options]        Sync a folder on this computer
        --link <folder-id>      link an existing Drive Sync folder instead of creating one
        --name <name>           display name
        --direction <d>         two-way (default), upload-only or download-only
        --mirror-deletions      one-way folders: also mirror deletes
        --ask                   ask about conflicts instead of keeping both versions
  remove <folder> [--trash-drive-folder]
                              Stop syncing a folder; files on this computer are never touched
  pause <folder> | resume <folder>
  sync [<folder>] [--confirm-deletes]
                              Sync now, once, and print what happened
  resolve <folder> <path> <keep-local|keep-drive|keep-both>
  run                         Keep syncing in the foreground (file watching + periodic checks) until Ctrl+C
  activity [<folder>] [--limit N]
  conflicts

<folder> is a folder's name or id. Data lives in the usual app folders; DRIVESYNC_HOME overrides them.";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dirs = AppDirs::resolve();
    let _guard = init_logging(&dirs);
    let code = match run(&args, dirs) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("drivesync: {e}");
            1
        }
    };
    std::process::exit(code);
}

fn init_logging(dirs: &AppDirs) -> Option<tracing_appender::non_blocking::WorkerGuard> {
    use tracing_subscriber::prelude::*;
    let filter = tracing_subscriber::EnvFilter::try_from_env("DRIVESYNC_LOG")
        .unwrap_or_else(|_| "info".into());
    let _ = std::fs::create_dir_all(&dirs.logs);
    let appender = tracing_appender::rolling::daily(&dirs.logs, "drivesync-cli.log");
    let (file, guard) = tracing_appender::non_blocking(appender);
    tracing_subscriber::registry()
        .with(filter)
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(file)
                .with_ansi(false),
        )
        .try_init()
        .ok()?;
    Some(guard)
}

type Result<T> = std::result::Result<T, String>;

fn flag(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}

fn option(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

fn positional(args: &[String]) -> Vec<String> {
    let takes_value = ["--link", "--name", "--direction", "--limit"];
    let mut out = vec![];
    let mut skip = false;
    for a in args {
        if skip {
            skip = false;
            continue;
        }
        if takes_value.contains(&a.as_str()) {
            skip = true;
        } else if !a.starts_with("--") {
            out.push(a.clone());
        }
    }
    out
}

fn find_pair(app: &App, key: &str) -> Result<SyncPair> {
    let pairs = app.pairs().map_err(|e| e.message)?;
    pairs
        .iter()
        .find(|p| p.id == key)
        .or_else(|| pairs.iter().find(|p| p.name.eq_ignore_ascii_case(key)))
        .cloned()
        .ok_or_else(|| format!("no synced folder called {key:?} (see `drivesync status`)"))
}

fn require_sign_in(app: &App) -> Result<()> {
    if app.is_signed_in() {
        Ok(())
    } else {
        Err("not signed in; run `drivesync sign-in` first".into())
    }
}

fn run(args: &[String], dirs: AppDirs) -> Result<()> {
    let Some(command) = args.first() else {
        println!("{HELP}");
        return Ok(());
    };
    if matches!(command.as_str(), "help" | "--help" | "-h") {
        println!("{HELP}");
        return Ok(());
    }
    let app = App::open(dirs).map_err(|e| e.message)?;
    let rest = &args[1..];
    match command.as_str() {
        "status" => status(&app),
        "sign-in" => {
            let account = app
                .sign_in(
                    |url| {
                        println!("Opening your browser to sign in to Google. If it doesn't open, visit:\n\n  {url}\n");
                        let _ = drivesync_platform::open_url(url);
                        Ok(())
                    },
                    &CancelFlag::new(),
                )
                .map_err(|e| e.message)?;
            println!(
                "Signed in as {}. Your Drive Sync folder is ready.",
                account.email
            );
            Ok(())
        }
        "sign-out" => {
            app.sign_out().map_err(|e| e.message)?;
            println!("Signed out. Your files on this computer and in Drive were not touched.");
            Ok(())
        }
        "drive-folders" => {
            require_sign_in(&app)?;
            let folders = app.drive_folders().map_err(|e| e.message)?;
            if folders.is_empty() {
                println!("No folders in Drive Sync yet.");
            }
            for f in folders {
                let linked = f
                    .linked_by
                    .map(|n| format!("  (linked to {n})"))
                    .unwrap_or_default();
                println!("{:<40} {}{linked}", f.folder.name, f.folder.folder_id);
            }
            Ok(())
        }
        "add" => {
            require_sign_in(&app)?;
            let path = positional(rest)
                .first()
                .cloned()
                .ok_or("add: which folder?")?;
            let direction = match option(rest, "--direction").as_deref() {
                None | Some("two-way") => SyncDirection::TwoWay,
                Some("upload-only") => SyncDirection::UploadOnly,
                Some("download-only") => SyncDirection::DownloadOnly,
                Some(other) => return Err(format!("unknown direction {other:?}")),
            };
            let settings = PairSettings {
                direction,
                mirror_deletions: flag(rest, "--mirror-deletions"),
                conflict_policy: if flag(rest, "--ask") {
                    ConflictPolicy::Ask
                } else {
                    ConflictPolicy::KeepBoth
                },
                ..PairSettings::default()
            };
            let pair = app
                .add_pair(AddPair {
                    private: false,
                    local_path: PathBuf::from(path),
                    name: option(rest, "--name"),
                    link_folder_id: option(rest, "--link"),
                    settings,
                })
                .map_err(|e| e.message)?;
            println!(
                "Added {} ({}). Run `drivesync sync` or `drivesync run` to sync it.",
                pair.name, pair.local_path
            );
            Ok(())
        }
        "remove" => {
            let pair = find_pair(
                &app,
                positional(rest).first().ok_or("remove: which folder?")?,
            )?;
            app.remove_pair(&pair.id, flag(rest, "--trash-drive-folder"))
                .map_err(|e| e.message)?;
            println!(
                "Stopped syncing {}. Files on this computer were not touched.",
                pair.name
            );
            Ok(())
        }
        "pause" | "resume" => {
            let pair = find_pair(&app, positional(rest).first().ok_or("which folder?")?)?;
            app.set_pair_enabled(&pair.id, command == "resume")
                .map_err(|e| e.message)
        }
        "resolve" => {
            let p = positional(rest);
            let [folder, path, answer] = p.as_slice() else {
                return Err("resolve <folder> <path> <keep-local|keep-drive|keep-both>".into());
            };
            let policy = match answer.as_str() {
                "keep-local" => ConflictPolicy::LocalWins,
                "keep-drive" => ConflictPolicy::RemoteWins,
                "keep-both" => ConflictPolicy::KeepBoth,
                other => return Err(format!("unknown answer {other:?}")),
            };
            let pair = find_pair(&app, folder)?;
            app.answer_conflict(&pair.id, path, policy)
                .map_err(|e| e.message)?;
            println!("Saved. The next sync of {} applies it.", pair.name);
            Ok(())
        }
        "sync" => {
            require_sign_in(&app)?;
            let pairs = match positional(rest).first() {
                Some(key) => vec![find_pair(&app, key)?],
                None => app
                    .pairs()
                    .map_err(|e| e.message)?
                    .into_iter()
                    .filter(|p| p.enabled)
                    .collect(),
            };
            if pairs.is_empty() {
                println!("No folders to sync. Add one with `drivesync add <path>`.");
            }
            let trigger = if flag(rest, "--confirm-deletes") {
                Trigger::ConfirmDeletes
            } else {
                Trigger::User
            };
            for pair in pairs {
                let name = pair.name.clone();
                let progress = move |p: SyncProgress| {
                    if let SyncProgress::Transferring { done, total } = p
                        && total > 0
                    {
                        eprint!("\r{name}: {done} / {total}");
                    }
                };
                let result = app.run_pair(&pair.id, trigger, &progress);
                eprint!("\r");
                println!("{}: {}", pair.name, describe(&result));
            }
            Ok(())
        }
        "run" => {
            require_sign_in(&app)?;
            app.set_notifier(Arc::new(DesktopNotifier::new("Drive Sync")));
            app.set_network(Arc::new(SystemNetwork::new()));
            app.subscribe(|e| {
                if let drivesync_service::Event::RunFinished { pair_id } = e {
                    tracing::info!("finished {pair_id}");
                }
            });
            app.start();
            println!(
                "Syncing {} folders. Press Ctrl+C to stop.",
                app.pairs().map(|p| p.len()).unwrap_or(0)
            );
            let stop = Arc::new(AtomicBool::new(false));
            let s = stop.clone();
            let _ = ctrlc_handler(move || s.store(true, Ordering::SeqCst));
            while !stop.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(200));
            }
            println!("Stopping…");
            app.stop();
            Ok(())
        }
        "activity" => {
            let pair = positional(rest)
                .first()
                .map(|k| find_pair(&app, k))
                .transpose()?;
            let limit = option(rest, "--limit")
                .and_then(|l| l.parse().ok())
                .unwrap_or(30);
            for a in app
                .db
                .activity(pair.as_ref().map(|p| p.id.as_str()), limit)
                .map_err(|e| e.message)?
            {
                let when = chrono_like(a.time);
                println!(
                    "{when}  {:<22} {}  {}",
                    format!("{:?}", a.kind),
                    a.path.unwrap_or_default(),
                    a.detail.unwrap_or_default()
                );
            }
            Ok(())
        }
        "conflicts" => {
            let names: std::collections::HashMap<String, String> = app
                .pairs()
                .map_err(|e| e.message)?
                .into_iter()
                .map(|p| (p.id, p.name))
                .collect();
            let conflicts = app.db.conflicts(None).map_err(|e| e.message)?;
            if conflicts.is_empty() {
                println!("No conflicts.");
            }
            for c in conflicts {
                let copy = c
                    .conflict_copy
                    .map(|p| format!(" → {p}"))
                    .unwrap_or_default();
                println!(
                    "{}: {} ({:?}, {:?}){copy}",
                    names.get(&c.pair_id).cloned().unwrap_or(c.pair_id),
                    c.path,
                    c.kind,
                    c.resolution
                );
            }
            Ok(())
        }
        other => Err(format!("unknown command {other:?}; see `drivesync help`")),
    }
}

fn status(app: &App) -> Result<()> {
    let s = app.settings();
    match (&s.account_email, app.is_signed_in()) {
        (Some(email), true) => println!("Signed in as {email}"),
        _ => println!("Not signed in. Run `drivesync sign-in`."),
    }
    let pairs = app.pairs().map_err(|e| e.message)?;
    if pairs.is_empty() {
        println!("No synced folders yet.");
    }
    for p in pairs {
        let state = if !p.enabled {
            "paused".to_string()
        } else {
            format!("{:?}", p.status)
        };
        let last = p
            .last_sync_at
            .map(chrono_like)
            .unwrap_or_else(|| "never".into());
        println!(
            "{:<20} {:<12} last sync {last}\n  {}\n  id {}",
            p.name, state, p.local_path, p.id
        );
        if let Some(d) = p.status_detail {
            println!("  {d}");
        }
    }
    Ok(())
}

fn describe(result: &RunResult) -> String {
    match result {
        RunResult::Completed {
            transfers: 0,
            new_conflicts: 0,
            failed: 0,
        } => "up to date".into(),
        RunResult::Completed {
            transfers,
            new_conflicts,
            failed,
        } => {
            format!("{transfers} changes, {new_conflicts} conflicts, {failed} failed")
        }
        RunResult::NeedsUser(d) => format!("needs attention: {d}"),
        RunResult::Retry(d) => format!("will retry: {d}"),
        RunResult::Skipped => "paused".into(),
        RunResult::Cancelled => "stopped".into(),
    }
}

fn chrono_like(ms: i64) -> String {
    let secs = ms / 1000;
    let (days, rem) = (secs / 86_400, secs % 86_400);
    let (h, m) = (rem / 3600, (rem % 3600) / 60);
    // Civil date from days since 1970 (UTC).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(mo <= 2);
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{m:02} UTC")
}

/// Ctrl+C without an extra crate: a self-pipe would be nicer; polling SIGINT via the default handler is not
/// possible, so on Unix we install a minimal handler with `signal`.
fn ctrlc_handler(f: impl Fn() + Send + 'static) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::sync::OnceLock;
        static HANDLER: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();
        let f = std::sync::Mutex::new(f);
        let _ = HANDLER.set(Box::new(move || (f.lock().unwrap())()));
        extern "C" fn on_signal(_: i32) {
            if let Some(h) = HANDLER.get() {
                h();
            }
        }
        unsafe extern "C" {
            fn signal(signum: i32, handler: extern "C" fn(i32)) -> usize;
        }
        unsafe {
            signal(2, on_signal); // SIGINT
            signal(15, on_signal); // SIGTERM
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let _ = f;
        Ok(())
    }
}
