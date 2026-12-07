//! Folders: the list, a folder's detail (status, fixes, settings, files, activity) and the add-folder dialog.

use drivesync_ipc::*;
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::{api, ctx, icon, icons};

pub fn status_text(f: &FolderView) -> String {
    match f.status {
        Status::Syncing => match f.progress {
            Some(ProgressView {
                done: Some(d),
                total: Some(t),
            }) if t > 0 => format!("Syncing {d} / {t} files"),
            _ => "Checking…".into(),
        },
        Status::Idle => match f.last_sync_at {
            Some(t) => format!("Up to date · synced {}", api::ago(t)),
            None => "Waiting for the first sync".into(),
        },
        Status::Paused => "Paused".into(),
        Status::NeedsAttention => "Needs attention".into(),
        Status::WaitingForConfirmation => "Waiting for you to confirm deletes".into(),
        Status::Error => "Some files didn't sync".into(),
    }
}

fn status_class(s: Status) -> &'static str {
    match s {
        Status::Idle => "ok",
        Status::Syncing => "busy",
        Status::Paused => "paused",
        Status::NeedsAttention | Status::WaitingForConfirmation => "warn",
        Status::Error => "error",
    }
}

fn direction_text(d: Direction) -> &'static str {
    match d {
        Direction::TwoWay => "Two-way",
        Direction::UploadOnly => "Back up to Drive",
        Direction::DownloadOnly => "Copy from Drive",
    }
}

#[component]
fn FolderCard(folder: FolderView) -> impl IntoView {
    let c = ctx();
    let id = folder.id.clone();
    let selected = {
        let id = id.clone();
        move || c.selected.get().as_deref() == Some(id.as_str())
    };
    let progress = folder.progress.and_then(|p| match (p.done, p.total) {
        (Some(d), Some(t)) if t > 0 => Some(d as f64 / t as f64 * 100.0),
        _ => None,
    });
    let syncing = folder.status == Status::Syncing;
    view! {
        <button class="card folder-card" class:selected=selected on:click=move |_| c.selected.set(Some(id.clone()))>
            <span class="tile">{icon(icons::FOLDER_FILL)}</span>
            <span class="card-body">
                <span class="title">
                    {folder.private.then(|| icon(icons::LOCK))}
                    {folder.name.clone()}
                </span>
                <span class="subtitle">{folder.local_path.clone()}</span>
                <span class=format!("status {}", status_class(folder.status))>
                    <span class="dot"></span>
                    {status_text(&folder)}
                </span>
                {syncing
                    .then(|| {
                        view! {
                            <span class="progress" class:indeterminate=progress.is_none()>
                                <span style=format!("width:{}%", progress.unwrap_or(30.0))></span>
                            </span>
                        }
                    })}
            </span>
            {(folder.pending_conflicts > 0).then(|| view! { <span class="badge">{folder.pending_conflicts}</span> })}
        </button>
    }
}

#[component]
pub fn FoldersPage() -> impl IntoView {
    let c = ctx();
    let folders = move || c.state.get().map(|s| s.folders).unwrap_or_default();
    let paused = move || c.state.get().is_some_and(|s| s.paused);
    let pause_menu = RwSignal::new(false);
    let pause = move |minutes: Option<u32>| {
        pause_menu.set(false);
        c.act(async move { api::invoke(cmd::PAUSE_ALL, &PauseArgs { minutes }).await });
    };
    // "Paused until 15:30", or why background syncs wait.
    let note = move || {
        let s = c.state.get()?;
        if s.paused {
            Some(match s.paused_until {
                Some(t) => format!("Paused until {}", api::clock(t)),
                None => "Paused until you resume".into(),
            })
        } else {
            s.waiting
                .as_deref()
                .map(|w| crate::waiting_text(w).to_string())
        }
    };
    view! {
        <div class="list-detail">
            <section class="list-pane">
                <header class="page-header">
                    <h1>"Folders"</h1>
                    <div class="actions">
                        {move || note().map(|n| view! { <span class="chip">{icon(icons::SCHEDULE)}{n}</span> })}
                        <button
                            class="icon-button"
                            title="Sync all now (Ctrl+R)"
                            on:click=move |_| c.act(async { api::invoke(cmd::SYNC_NOW, &SyncNowArgs { id: None }).await })
                        >
                            {icon(icons::SYNC)}
                        </button>
                        {move || {
                            if paused() {
                                view! {
                                    <button class="tonal-button" on:click=move |_| c.act(async { api::invoke0(cmd::RESUME_ALL).await })>
                                        "Resume"
                                    </button>
                                }
                                    .into_any()
                            } else {
                                view! {
                                    <div class="menu-anchor">
                                        <button
                                            class="icon-button"
                                            title="Pause syncing"
                                            aria-haspopup="menu"
                                            aria-expanded=move || pause_menu.get().to_string()
                                            on:click=move |_| pause_menu.update(|o| *o = !*o)
                                        >
                                            {icon(icons::PAUSE_CIRCLE)}
                                        </button>
                                        <Show when=move || pause_menu.get()>
                                            <div class="menu-scrim" on:click=move |_| pause_menu.set(false)></div>
                                            <div class="menu" role="menu">
                                                <span class="menu-title">"Pause syncing"</span>
                                                <button role="menuitem" on:click=move |_| pause(Some(30))>"For 30 minutes"</button>
                                                <button role="menuitem" on:click=move |_| pause(Some(60))>"For 1 hour"</button>
                                                <button role="menuitem" on:click=move |_| pause(Some(8 * 60))>"For 8 hours"</button>
                                                <button role="menuitem" on:click=move |_| pause(None)>"Until I resume"</button>
                                            </div>
                                        </Show>
                                    </div>
                                }
                                    .into_any()
                            }
                        }}
                        <button class="filled-button" title="Add folder (Ctrl+N)" on:click=move |_| c.adding.set(true)>
                            {icon(icons::ADD)}
                            "Add folder"
                        </button>
                    </div>
                </header>
                <crate::pages::StorageWarning />
                {move || {
                    let list = folders();
                    if list.is_empty() {
                        view! {
                            <div class="empty">
                                <span class="cookie">{icon(icons::CREATE_NEW_FOLDER)}</span>
                                <h2>"No folders yet"</h2>
                                <p>
                                    "Add a folder on this computer. It gets its own folder inside Drive Sync in your Google Drive, or links one your phone already syncs."
                                </p>
                                <button class="filled-button" on:click=move |_| c.adding.set(true)>
                                    "Add folder"
                                </button>
                            </div>
                        }
                            .into_any()
                    } else {
                        view! {
                            <div class="cards">
                                {list.into_iter().map(|f| view! { <FolderCard folder=f /> }).collect_view()}
                            </div>
                        }
                            .into_any()
                    }
                }}
            </section>
            <section class="detail-pane">
                {move || match c.selected.get() {
                    Some(id) => view! { <FolderDetailView id=id /> }.into_any(),
                    None => {
                        view! {
                            <div class="empty quiet">
                                <span class="cookie">{icon(icons::FOLDER_OPEN)}</span>
                                <p>"Choose a folder to see its files, activity and settings."</p>
                            </div>
                        }
                            .into_any()
                    }
                }}
            </section>
        </div>
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Overview,
    Files,
    Settings,
}

#[component]
fn FolderDetailView(id: String) -> impl IntoView {
    let c = ctx();
    let detail: RwSignal<Option<FolderDetail>> = RwSignal::new(None);
    let tab = RwSignal::new(Tab::Overview);
    let load_id = id.clone();
    Effect::new(move |_| {
        c.tick.get();
        let id = load_id.clone();
        spawn_local(async move {
            match api::invoke::<_, FolderDetail>(cmd::FOLDER_DETAIL, &FolderArgs { id }).await {
                Ok(d) => detail.set(Some(d)),
                Err(_) => c.selected.set(None),
            }
        });
    });
    let live = {
        let id = id.clone();
        move || {
            c.state
                .get()
                .and_then(|s| s.folders.into_iter().find(|f| f.id == id))
        }
    };
    // Only the header and the problem banner follow every state change (progress, other folders...). The tabs
    // keep their own state (the open tab, filters, half-edited settings) across those changes.
    let tab_id = id.clone();
    view! {
        <div class="detail">
            {move || {
                live()
                    .map(|folder| {
                        let id = folder.id.clone();
                        let (id1, id2, id3, id4) = (id.clone(), id.clone(), id.clone(), id.clone());
                        let enabled = folder.enabled;
                        view! {
                            <header class="page-header">
                                <div>
                                    <h1>{folder.name.clone()}</h1>
                                    <p class="subtitle">{folder.local_path.clone()}</p>
                                    {folder.private.then(|| view! {
                                        <span class="chip private" title="Google Drive stores only encrypted contents. Preview, not independently audited.">
                                            {icon(icons::LOCK)}"Private · preview"
                                        </span>
                                    })}
                                </div>
                                <div class="actions">
                                    <button
                                        class="icon-button"
                                        title="Show in file manager"
                                        on:click=move |_| {
                                            let id = id1.clone();
                                            c.act(async move { api::invoke(cmd::REVEAL, &RevealArgs { id, path: None }).await })
                                        }
                                    >
                                        {icon(icons::FOLDER_OPEN)}
                                    </button>
                                    <button
                                        class="icon-button"
                                        title="Open in Google Drive"
                                        on:click=move |_| {
                                            let id = id2.clone();
                                            c.act(async move { api::invoke(cmd::OPEN_IN_DRIVE, &FolderArgs { id }).await })
                                        }
                                    >
                                        {icon(icons::CLOUD_DONE)}
                                    </button>
                                    <button
                                        class="tonal-button"
                                        on:click=move |_| {
                                            let id = id3.clone();
                                            c.act(async move {
                                                api::invoke(cmd::SET_FOLDER_ENABLED, &EnableArgs { id, enabled: !enabled }).await
                                            })
                                        }
                                    >
                                        {if enabled { "Pause" } else { "Resume" }}
                                    </button>
                                    <button
                                        class="filled-button"
                                        disabled=!enabled
                                        on:click=move |_| {
                                            let id = id4.clone();
                                            c.act(async move { api::invoke(cmd::SYNC_NOW, &SyncNowArgs { id: Some(id) }).await })
                                        }
                                    >
                                        {icon(icons::SYNC)}
                                        "Sync now"
                                    </button>
                                </div>
                            </header>
                            <Attention folder=folder />
                        }
                    })
            }}
            <div class="tabs" role="tablist">
                <button class:active=move || tab.get() == Tab::Overview on:click=move |_| tab.set(Tab::Overview)>
                    "Overview"
                </button>
                <button class:active=move || tab.get() == Tab::Files on:click=move |_| tab.set(Tab::Files)>
                    "Files"
                </button>
                <button class:active=move || tab.get() == Tab::Settings on:click=move |_| tab.set(Tab::Settings)>
                    "Settings"
                </button>
            </div>
            {move || match tab.get() {
                Tab::Overview => view! { <Overview id=tab_id.clone() detail=detail /> }.into_any(),
                Tab::Files => view! { <Files id=tab_id.clone() detail=detail /> }.into_any(),
                Tab::Settings => {
                    // The form starts from the folder as it is now and then keeps the user's edits.
                    let id = tab_id.clone();
                    match c
                        .state
                        .get_untracked()
                        .and_then(|s| s.folders.into_iter().find(|f| f.id == id))
                    {
                        Some(folder) => view! { <FolderSettingsForm folder=folder /> }.into_any(),
                        None => ().into_any(),
                    }
                }
            }}
        </div>
    }
}

/// What went wrong and the fixes, first thing on the page.
#[component]
fn Attention(folder: FolderView) -> impl IntoView {
    let c = ctx();
    let fix = move |id: String, fix: Fix, path: Option<String>| {
        c.act(async move { api::invoke(cmd::FIX_FOLDER, &FixArgs { id, fix, path }).await })
    };
    let detail = folder.status_detail.clone().unwrap_or_default();
    let id = folder.id.clone();
    match folder.status {
        Status::WaitingForConfirmation => {
            let (a, b) = (id.clone(), id.clone());
            view! {
                <div class="banner warn">
                    {icon(icons::WARNING)}
                    <div>
                        <strong>"Many files would be deleted"</strong>
                        <p>{detail}". Deleted files go to Google Drive's trash or the folder's recycle folder."</p>
                        <div class="actions">
                            <button class="filled-button" on:click=move |_| fix(a.clone(), Fix::ConfirmDeletes, None)>
                                "Delete them"
                            </button>
                            <button class="tonal-button" on:click=move |_| fix(b.clone(), Fix::RestoreInsteadOfDeleting, None)>
                                "Restore instead"
                            </button>
                        </div>
                    </div>
                </div>
            }
                .into_any()
        }
        Status::NeedsAttention => {
            let lower = detail.to_lowercase();
            let phrase_problem = lower.contains("recovery phrase");
            let local_problem = !phrase_problem
                && (lower.contains("computer")
                    || lower.contains("not connected")
                    || lower.contains("folder can't be read"));
            let drive_problem = lower.contains("drive folder");
            let entering = RwSignal::new(false);
            let entered = Callback::new(move |_| entering.set(false));
            let (a, b, d) = (id.clone(), id.clone(), id.clone());
            view! {
                <div class="banner warn">
                    {icon(icons::SYNC_PROBLEM)}
                    <div>
                        <strong>"Syncing is paused for this folder"</strong>
                        <p>{detail}" Nothing was deleted."</p>
                        <div class="actions">
                            {phrase_problem
                                .then(|| {
                                    view! {
                                        <button class="filled-button" on:click=move |_| entering.set(true)>
                                            "Enter recovery phrase"
                                        </button>
                                    }
                                })}
                            <Show when=move || entering.get()>
                                <div class="scrim" on:click=move |_| entering.set(false)>
                                    <div class="dialog" role="dialog" aria-label="Enter recovery phrase" on:click=|e| e.stop_propagation()>
                                        <EnterPhrase on_done=entered on_cancel=entered />
                                    </div>
                                </div>
                            </Show>
                            {local_problem
                                .then(|| {
                                    let a = a.clone();
                                    view! {
                                        <button
                                            class="filled-button"
                                            on:click=move |_| {
                                                let id = a.clone();
                                                spawn_local(async move {
                                                    if let Ok(Some(path)) = api::invoke0::<Option<String>>(cmd::PICK_FOLDER).await {
                                                        fix(id, Fix::ChooseFolderAgain, Some(path));
                                                    }
                                                });
                                            }
                                        >
                                            "Choose the folder again"
                                        </button>
                                    }
                                })}
                            {drive_problem
                                .then(|| {
                                    let d = d.clone();
                                    view! {
                                        <button class="filled-button" on:click=move |_| fix(d.clone(), Fix::RecreateDriveFolder, None)>
                                            "Recreate the Drive folder"
                                        </button>
                                    }
                                })}
                            <button class="tonal-button" on:click=move |_| fix(b.clone(), Fix::TryAgain, None)>
                                "Try again"
                            </button>
                        </div>
                    </div>
                </div>
            }
                .into_any()
        }
        Status::Error => {
            let id = id.clone();
            view! {
                <div class="banner">
                    {icon(icons::ERROR)}
                    <div>
                        <strong>"Some files didn't sync"</strong>
                        <p>
                            {if detail.trim().is_empty() {
                                "They are tried again on the next sync.".to_string()
                            } else {
                                format!("{}. They are tried again on the next sync.", detail.trim().trim_end_matches('.'))
                            }}
                        </p>
                        <div class="actions">
                            <button class="tonal-button" on:click=move |_| fix(id.clone(), Fix::TryAgain, None)>
                                "Try again now"
                            </button>
                        </div>
                    </div>
                </div>
            }
            .into_any()
        }
        _ => view! { <div></div> }.into_any(),
    }
}

/// "1,234 files in 56 folders", from the folder's synced paths.
fn synced_text(detail: RwSignal<Option<FolderDetail>>) -> String {
    let Some(d) = detail.get() else {
        return "…".into();
    };
    let synced = d.files.iter().filter(|f| f.state != "skipped");
    let (folders, files): (Vec<_>, Vec<_>) = synced.partition(|f| f.is_folder);
    let plural = |n: usize, one: &str, many: &str| {
        format!(
            "{} {}",
            format_count(n as u64),
            if n == 1 { one } else { many }
        )
    };
    if folders.is_empty() {
        plural(files.len(), "file", "files")
    } else {
        format!(
            "{} in {}",
            plural(files.len(), "file", "files"),
            plural(folders.len(), "folder", "folders")
        )
    }
}

#[component]
fn Overview(id: String, detail: RwSignal<Option<FolderDetail>>) -> impl IntoView {
    let c = ctx();
    let recycled: RwSignal<Option<FolderSummaryView>> = RwSignal::new(None);
    {
        let id = id.clone();
        Effect::new(move |_| {
            c.tick.get();
            let id = id.clone();
            spawn_local(async move {
                if let Ok(s) = api::invoke(cmd::RECYCLED, &FolderArgs { id }).await {
                    recycled.set(Some(s));
                }
            });
        });
    }
    let recycle_id = id.clone();
    let live = move || {
        c.state
            .get()
            .and_then(|s| s.folders.into_iter().find(|f| f.id == id))
    };
    view! {
        {move || {
            live()
                .map(|folder| {
                    view! {
                        <div class="group">
                            <div class="row">
                                <span class="row-label">"Status"</span>
                                <span>{status_text(&folder)}</span>
                            </div>
                            <div class="row">
                                <span class="row-label">"Direction"</span>
                                <span>{direction_text(folder.settings.direction)}</span>
                            </div>
                            <div class="row">
                                <span class="row-label">"Synced"</span>
                                <span>{move || synced_text(detail)}</span>
                            </div>
                            <div class="row">
                                <span class="row-label">"Next full check"</span>
                                <span>
                                    {if !folder.enabled {
                                        "Not while this folder is paused".to_string()
                                    } else {
                                        c.state
                                            .get_untracked()
                                            .and_then(|s| s.next_check_at)
                                            .map(api::until)
                                            .unwrap_or_else(|| "When syncing resumes".into())
                                    }}
                                </span>
                            </div>
                            <div class="row">
                                <span class="row-label">"Watching for changes"</span>
                                <span>
                                    {if folder.watching { "Yes, changes sync within seconds" } else { "No, checked on a schedule" }}
                                </span>
                            </div>
                        </div>
                        {folder
                            .watch_limit
                            .clone()
                            .map(|limit| {
                                let now = limit
                                    .current
                                    .map(|n| format!(" (now {})", format_count(n)))
                                    .unwrap_or_default();
                                view! {
                                    <div class="banner">
                                        {icon(icons::INFO)}
                                        <div>
                                            <strong>"Linux's limit on watched folders was reached"</strong>
                                            <p>
                                                {format!("This folder has more subfolders than the system lets one user watch{now}, so its changes are picked up by the regular check instead of within seconds. To raise the limit, run this in a terminal:")}
                                            </p>
                                            <code class="command">{limit.command}</code>
                                            <p class="quiet">"Drive Sync starts watching again after its next sync."</p>
                                        </div>
                                    </div>
                                }
                            })}
                    }
                })
        }}
        <h3 class="section">"Deleted files"</h3>
        <div class="group">
            <div class="row">
                {icon(icons::DELETE)}
                <span class="row-main">
                    <span>"Deleted in Google Drive"</span>
                    <span class="quiet">
                        {move || match recycled.get() {
                            Some(s) if s.files > 0 => format!(
                                "{} {} ({}) kept on this computer in the folder's .drivesync-recycle folder",
                                format_count(s.files),
                                if s.files == 1 { "file" } else { "files" },
                                format_size(s.bytes),
                            ),
                            _ => "Kept on this computer in the folder's .drivesync-recycle folder. Nothing there now.".to_string(),
                        }}
                    </span>
                </span>
                {move || {
                    let id = recycle_id.clone();
                    recycled
                        .get()
                        .filter(|s| s.files > 0)
                        .map(|_| {
                            view! {
                                <button
                                    class="text-button"
                                    on:click=move |_| {
                                        let id = id.clone();
                                        c.act(async move {
                                            api::invoke(cmd::REVEAL, &RevealArgs { id, path: Some(".drivesync-recycle".into()) }).await
                                        })
                                    }
                                >
                                    "Show"
                                </button>
                            }
                        })
                }}
            </div>
            <div class="row">
                {icon(icons::CLOUD_DONE)}
                <span class="row-main">
                    <span>"Deleted on this computer"</span>
                    <span class="quiet">"Go to Google Drive's trash, which keeps them for 30 days."</span>
                </span>
                <button class="text-button" on:click=move |_| crate::pages::open_url(c, DRIVE_TRASH_URL)>"Drive's trash"</button>
            </div>
        </div>
        <h3 class="section">"Recent activity"</h3>
        {move || {
            let items = detail.get().map(|d| d.activity).unwrap_or_default();
            if items.is_empty() {
                view! { <p class="quiet">"Nothing yet."</p> }.into_any()
            } else {
                view! {
                    <div class="group">
                        {items.into_iter().take(15).map(|a| view! { <crate::pages::ActivityRow item=a show_folder=false /> }).collect_view()}
                    </div>
                }
                    .into_any()
            }
        }}
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FileSort {
    Name,
    State,
}

#[component]
fn Files(id: String, detail: RwSignal<Option<FolderDetail>>) -> impl IntoView {
    let c = ctx();
    let filter = RwSignal::new(String::new());
    let sort = RwSignal::new(FileSort::Name);
    let problems = RwSignal::new(false);
    let reveal = move |id: String, path: String| {
        c.act(async move {
            api::invoke(
                cmd::REVEAL,
                &RevealArgs {
                    id,
                    path: Some(path),
                },
            )
            .await
        })
    };
    view! {
        <div class="files-bar">
            <input
                class="field"
                placeholder="Filter files"
                prop:value=move || filter.get()
                on:input=move |ev| filter.set(event_target_value(&ev))
            />
            <div class="segmented" role="group" aria-label="Sort">
                <button class:active=move || sort.get() == FileSort::Name on:click=move |_| sort.set(FileSort::Name)>"By name"</button>
                <button class:active=move || sort.get() == FileSort::State on:click=move |_| sort.set(FileSort::State)>"By state"</button>
            </div>
            <label class="switch-row compact">
                <input type="checkbox" prop:checked=move || problems.get() on:change=move |ev| problems.set(event_target_checked(&ev)) />
                <span>"Only problems"</span>
            </label>
        </div>
        {move || {
            let f = filter.get().to_lowercase();
            let only_problems = problems.get();
            let mut rows: Vec<FileRow> = detail
                .get()
                .map(|d| d.files)
                .unwrap_or_default()
                .into_iter()
                .filter(|r| !only_problems || r.state != "synced")
                .filter(|r| f.is_empty() || r.path.to_lowercase().contains(&f))
                .collect();
            if sort.get() == FileSort::State {
                // Problems first, then by name (the list arrives sorted by name, and the sort is stable).
                rows.sort_by_key(|r| match r.state.as_str() {
                    "conflict" => 0,
                    "skipped" => 1,
                    _ => 2,
                });
            }
            let total = rows.len();
            let id = id.clone();
            view! {
                <p class="quiet">
                    {if total > 500 { format!("{} items, the first 500 shown", format_count(total as u64)) } else { format!("{} items", format_count(total as u64)) }}
                </p>
                <div class="table">
                    {rows
                        .into_iter()
                        .take(500)
                        .map(|r| {
                            let (id1, path1) = (id.clone(), r.path.clone());
                            let (id2, path2) = (id.clone(), r.path.clone());
                            let drive = r.drive_url.clone();
                            view! {
                                <div class="table-row" on:dblclick=move |_| reveal(id1.clone(), path1.clone())>
                                    {icon(if r.is_folder { icons::FOLDER } else { icons::ARTICLE })}
                                    <span class="path" title=r.path.clone()>{r.path.clone()}</span>
                                    <span class=format!("chip {}", r.state)>{r.state.clone()}</span>
                                    <span class="note" title=r.note.clone().unwrap_or_default()>{r.note.clone().unwrap_or_default()}</span>
                                    <span class="row-actions">
                                        <button class="icon-button small" title="Show in file manager" on:click=move |_| reveal(id2.clone(), path2.clone())>
                                            {icon(icons::FOLDER_OPEN)}
                                        </button>
                                        {drive.map(|url| view! {
                                            <button
                                                class="icon-button small"
                                                title="Open in Google Drive"
                                                on:click=move |_| {
                                                    let url = url.clone();
                                                    c.act(async move { api::invoke(cmd::OPEN_URL, &UrlArgs { url }).await })
                                                }
                                            >
                                                {icon(icons::CLOUD_DONE)}
                                            </button>
                                        })}
                                    </span>
                                </div>
                            }
                        })
                        .collect_view()}
                </div>
            }
        }}
    }
}

#[component]
pub fn DirectionPicker(value: RwSignal<Direction>) -> impl IntoView {
    let option = move |d: Direction, label: &'static str| {
        view! {
            <button class:active=move || value.get() == d on:click=move |_| value.set(d)>
                {label}
            </button>
        }
    };
    view! {
        <div class="segmented">
            {option(Direction::TwoWay, "Two-way")}
            {option(Direction::UploadOnly, "Back up to Drive")}
            {option(Direction::DownloadOnly, "Copy from Drive")}
        </div>
    }
}

#[component]
fn FolderSettingsForm(folder: FolderView) -> impl IntoView {
    let c = ctx();
    let name = RwSignal::new(folder.name.clone());
    let direction = RwSignal::new(folder.settings.direction);
    let policy = RwSignal::new(folder.settings.conflict_policy);
    let mirror = RwSignal::new(folder.settings.mirror_deletions);
    let confirm_remove = RwSignal::new(false);
    let trash_drive = RwSignal::new(false);
    let id = folder.id.clone();
    let id_save = id.clone();
    let save = move |_| {
        let args = UpdateFolderArgs {
            id: id_save.clone(),
            name: name.get_untracked(),
            settings: FolderSettings {
                direction: direction.get_untracked(),
                conflict_policy: policy.get_untracked(),
                mirror_deletions: mirror.get_untracked(),
            },
        };
        c.act(async move {
            api::invoke::<_, ()>(cmd::UPDATE_FOLDER, &args).await?;
            c.toast.set(Some("Saved".into()));
            Ok(())
        });
    };
    view! {
        <div class="form">
            <label class="field-label">"Name"</label>
            <input class="field" prop:value=move || name.get() on:input=move |ev| name.set(event_target_value(&ev)) />
            <label class="field-label">"Direction"</label>
            <DirectionPicker value=direction />
            <Show when=move || direction.get() != Direction::TwoWay>
                <label class="switch-row">
                    <input type="checkbox" prop:checked=move || mirror.get() on:change=move |ev| mirror.set(event_target_checked(&ev)) />
                    <span>"Mirror deletions (a delete on the source side also deletes on the other side)"</span>
                </label>
            </Show>
            <label class="field-label">"When a file changed on both sides"</label>
            <select on:change=move |ev| {
                policy.set(match event_target_value(&ev).as_str() {
                    "ask" => Policy::Ask,
                    "local" => Policy::LocalWins,
                    "remote" => Policy::RemoteWins,
                    "newest" => Policy::NewestWins,
                    _ => Policy::KeepBoth,
                })
            }>
                <option value="both" selected=move || policy.get() == Policy::KeepBoth>"Keep both versions (recommended)"</option>
                <option value="ask" selected=move || policy.get() == Policy::Ask>"Ask me"</option>
                <option value="local" selected=move || policy.get() == Policy::LocalWins>"Keep this computer's version"</option>
                <option value="remote" selected=move || policy.get() == Policy::RemoteWins>"Keep Drive's version"</option>
                <option value="newest" selected=move || policy.get() == Policy::NewestWins>"Keep the newest (by clock time)"</option>
            </select>
            <div class="actions">
                <button class="filled-button" on:click=save>"Save"</button>
            </div>
            <h3 class="section danger">"Stop syncing"</h3>
            <p class="quiet">"Removing a folder never deletes files on this computer."</p>
            {move || {
                if confirm_remove.get() {
                    let id = id.clone();
                    view! {
                        <label class="switch-row">
                            <input type="checkbox" prop:checked=move || trash_drive.get() on:change=move |ev| trash_drive.set(event_target_checked(&ev)) />
                            <span>"Also move its Drive folder to Google Drive's trash"</span>
                        </label>
                        <div class="actions">
                            <button
                                class="danger-button"
                                on:click=move |_| {
                                    let args = RemoveFolderArgs { id: id.clone(), trash_drive_folder: trash_drive.get_untracked() };
                                    c.selected.set(None);
                                    c.act(async move { api::invoke(cmd::REMOVE_FOLDER, &args).await });
                                }
                            >
                                "Remove folder"
                            </button>
                            <button class="text-button" on:click=move |_| confirm_remove.set(false)>"Cancel"</button>
                        </div>
                    }
                        .into_any()
                } else {
                    view! { <button class="tonal-button" on:click=move |_| confirm_remove.set(true)>"Remove…"</button> }.into_any()
                }
            }}
        </div>
    }
}

/// Pick a folder on this computer or link an existing Drive Sync folder, name it, pick a direction, done.
#[component]
pub fn AddFolderDialog() -> impl IntoView {
    let c = ctx();
    let path = RwSignal::new(String::new());
    let name = RwSignal::new(String::new());
    let link: RwSignal<Option<String>> = RwSignal::new(None);
    let direction = RwSignal::new(Direction::TwoWay);
    let drive: RwSignal<Option<Vec<DriveFolderView>>> = RwSignal::new(None);
    let busy = RwSignal::new(false);
    let error: RwSignal<Option<String>> = RwSignal::new(None);
    let private = RwSignal::new(false);
    // The key step a private folder needs first: the recovery kit (a new key) or the phrase (another computer).
    let step = RwSignal::new(KeyStep::None);
    // What the chosen folder holds: `None` while counting.
    let summary: RwSignal<Option<Result<FolderSummaryView, String>>> = RwSignal::new(None);
    let choose = move |p: String| {
        let base = p.rsplit(['/', '\\']).next().unwrap_or("").to_string();
        summary.set(None);
        let counted = p.clone();
        spawn_local(async move {
            let result = api::invoke::<_, FolderSummaryView>(
                cmd::FOLDER_SUMMARY,
                &PathArgs {
                    path: counted.clone(),
                },
            )
            .await;
            // Only if the user hasn't picked another folder meanwhile.
            if path.get_untracked() == counted {
                summary.set(Some(result));
            }
        });
        path.set(p);
        if name.get_untracked().is_empty() {
            name.set(base.clone());
        }
        // Link the same-named Drive Sync folder by default, like the phone.
        if link.get_untracked().is_none()
            && let Some(m) = drive
                .get_untracked()
                .unwrap_or_default()
                .into_iter()
                .find(|d| d.linked_by.is_none() && d.name == base)
        {
            link.set(Some(m.id));
        }
    };
    spawn_local(async move {
        match api::invoke0::<Vec<DriveFolderView>>(cmd::DRIVE_FOLDERS).await {
            Ok(list) => drive.set(Some(list)),
            Err(e) => error.set(Some(e)),
        }
        // A folder dropped on the window (after the Drive list, so a same-named folder is linked).
        if let Some(p) = c.add_path.get_untracked() {
            c.add_path.set(None);
            choose(p);
        }
    });
    let pick = move |_| {
        spawn_local(async move {
            if let Ok(Some(p)) = api::invoke0::<Option<String>>(cmd::PICK_FOLDER).await {
                choose(p);
            }
        });
    };
    let do_add = move || {
        let args = AddFolderArgs {
            private: link.get_untracked().is_none() && private.get_untracked(),
            local_path: path.get_untracked(),
            name: Some(name.get_untracked()).filter(|n| !n.trim().is_empty()),
            link_folder_id: link.get_untracked(),
            settings: FolderSettings {
                direction: direction.get_untracked(),
                ..FolderSettings::default()
            },
        };
        busy.set(true);
        spawn_local(async move {
            match api::invoke::<_, FolderView>(cmd::ADD_FOLDER, &args).await {
                Ok(f) => {
                    c.adding.set(false);
                    c.selected.set(Some(f.id));
                    c.refresh();
                }
                Err(e) => error.set(Some(e)),
            }
            busy.set(false);
        });
    };
    let linked_private = move || {
        let id = link.get()?;
        drive
            .get()?
            .into_iter()
            .find(|d| d.id == id)
            .map(|d| d.private)
    };
    let add = move |_| {
        error.set(None);
        let has_key = c.state.get_untracked().is_some_and(|s| s.has_private_key);
        let new_private = link.get_untracked().is_none() && private.get_untracked();
        if !has_key && new_private {
            step.set(KeyStep::Kit);
        } else if !has_key && linked_private() == Some(true) {
            step.set(KeyStep::Phrase);
        } else {
            do_add();
        }
    };
    let key_done = Callback::new(move |_| {
        step.set(KeyStep::None);
        do_add();
    });
    let key_cancel = Callback::new(move |_| step.set(KeyStep::None));
    view! {
        <div class="scrim" on:click=move |_| c.adding.set(false)>
            <div class="dialog" role="dialog" aria-label="Add folder" on:click=|e| e.stop_propagation()>
                {move || match step.get() {
                    KeyStep::Kit => Some(view! { <RecoveryKit on_done=key_done on_cancel=key_cancel /> }.into_any()),
                    KeyStep::Phrase => Some(view! { <EnterPhrase on_done=key_done on_cancel=key_cancel /> }.into_any()),
                    KeyStep::None => None,
                }}
                <div class="add-form" class:hidden=move || step.get() != KeyStep::None>
                <h2>"Add folder"</h2>
                <label class="field-label">"Folder on this computer"</label>
                <div class="pick-row">
                    <input class="field" readonly placeholder="No folder chosen" prop:value=move || path.get() />
                    <button class="tonal-button" on:click=pick>"Choose…"</button>
                </div>
                {move || {
                    if path.get().is_empty() {
                        return None;
                    }
                    Some(match summary.get() {
                        None => view! { <p class="quiet summary"><span class="spinner small"></span>"Counting files…"</p> }.into_any(),
                        Some(Err(e)) => view! { <p class="error-text">{e}</p> }.into_any(),
                        Some(Ok(s)) => {
                            let more = if s.complete { "" } else { " or more" };
                            let text = if s.files == 0 && s.folders == 0 {
                                "The folder is empty.".to_string()
                            } else {
                                format!(
                                    "{} files{more} in {} folders, {}{more}",
                                    format_count(s.files),
                                    format_count(s.folders),
                                    format_size(s.bytes),
                                )
                            };
                            let big = !s.complete || s.files > 100_000 || s.bytes > 50_000_000_000;
                            view! {
                                <p class="quiet summary">{text}</p>
                                {big.then(|| view! {
                                    <p class="warn-text">"That's a lot to sync. Make sure it's the folder you meant; a smaller folder syncs sooner."</p>
                                })}
                            }
                                .into_any()
                        }
                    })
                }}
                <label class="field-label">"Folder in Google Drive"</label>
                <div class="choices">
                    <label class="choice">
                        <input type="radio" name="drive" prop:checked=move || link.get().is_none() on:change=move |_| link.set(None) />
                        <span>
                            <strong>"Create a new folder in Drive Sync"</strong>
                            <span class="quiet">"Named after the folder on this computer"</span>
                        </span>
                    </label>
                    <Show when=move || link.get().is_none()>
                        <label class="switch-row private-row">
                            <input type="checkbox" prop:checked=move || private.get() on:change=move |ev| private.set(event_target_checked(&ev)) />
                            <span>
                                <strong>{icon(icons::LOCK)}" Private: end-to-end encrypted"</strong>
                                <span class="quiet">
                                    "Google Drive stores only scrambled file contents; names stay readable. You'll save a 24-word recovery phrase. Preview, not independently audited."
                                </span>
                            </span>
                        </label>
                    </Show>
                    {move || {
                        drive
                            .get()
                            .unwrap_or_default()
                            .into_iter()
                            .map(|d| {
                                let id = d.id.clone();
                                let id2 = d.id.clone();
                                let taken = d.linked_by.is_some();
                                view! {
                                    <label class="choice" class:disabled=taken>
                                        <input
                                            type="radio"
                                            name="drive"
                                            disabled=taken
                                            prop:checked=move || link.get().as_deref() == Some(id.as_str())
                                            on:change=move |_| link.set(Some(id2.clone()))
                                        />
                                        <span>
                                            <strong>
                                                {d.private.then(|| icon(icons::LOCK))}
                                                {format!("Link \"{}\"", d.name)}
                                                {d.private.then_some(" (private)")}
                                            </strong>
                                            <span class="quiet">
                                                {match d.linked_by {
                                                    Some(n) => format!("Already synced with {n}"),
                                                    None => "Existing files on both sides are merged; nothing is deleted".into(),
                                                }}
                                            </span>
                                        </span>
                                    </label>
                                }
                            })
                            .collect_view()
                    }}
                </div>
                <label class="field-label">"Name"</label>
                <input class="field" prop:value=move || name.get() on:input=move |ev| name.set(event_target_value(&ev)) />
                <label class="field-label">"Direction"</label>
                <DirectionPicker value=direction />
                <p class="quiet">
                    "The first sync only copies and links files. Files that are on both sides with different content are kept as two copies."
                </p>
                {move || error.get().map(|e| view! { <p class="error-text">{e}</p> })}
                <div class="actions end">
                    <button class="text-button" on:click=move |_| c.adding.set(false)>"Cancel"</button>
                    <button class="filled-button" disabled=move || path.get().is_empty() || busy.get() on:click=add>
                        {move || if busy.get() { "Adding…" } else { "Add folder" }}
                    </button>
                </div>
                </div>
            </div>
        </div>
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum KeyStep {
    None,
    Kit,
    Phrase,
}

/// The mandatory recovery kit: the 24 words of a new key, then three of them typed back. The key is kept only
/// after the check passes.
#[component]
fn RecoveryKit(on_done: Callback<()>, on_cancel: Callback<()>) -> impl IntoView {
    let c = ctx();
    let kit: RwSignal<Option<Result<RecoveryKitView, String>>> = RwSignal::new(None);
    let saved = RwSignal::new(false);
    let answers: RwSignal<Vec<String>> = RwSignal::new(vec![String::new(); 3]);
    let error: RwSignal<Option<String>> = RwSignal::new(None);
    spawn_local(async move {
        kit.set(Some(
            api::invoke0::<RecoveryKitView>(cmd::VAULT_BEGIN).await,
        ));
    });
    let check = move |_| {
        let Some(Ok(k)) = kit.get_untracked() else {
            return;
        };
        let args = VaultConfirmArgs {
            answers: k
                .quiz
                .iter()
                .copied()
                .zip(answers.get_untracked())
                .collect(),
        };
        spawn_local(async move {
            match api::invoke::<_, ()>(cmd::VAULT_CONFIRM, &args).await {
                Ok(()) => {
                    c.refresh();
                    on_done.run(());
                }
                Err(e) => error.set(Some(e)),
            }
        });
    };
    view! {
        <div class="key-step">
            <h2>{icon(icons::LOCK)}" Your recovery phrase"</h2>
            {move || match kit.get() {
                None => view! { <p class="quiet">"Making your key…"</p> }.into_any(),
                Some(Err(e)) => view! { <p class="error-text">{e}</p> }.into_any(),
                Some(Ok(k)) if !saved.get() => view! {
                    <p>
                        "These 24 words are the key to all your private folders. Write them down, in order, or keep them in a password manager. You'll need them on every other computer."
                    </p>
                    <ol class="phrase-words">
                        {k.words.into_iter().map(|w| view! { <li>{w}</li> }).collect_view()}
                    </ol>
                    <p class="warn-text">
                        "Anyone with these words can read your private folders. If you lose all your computers and these words, the files can't be recovered: not by us, not by Google."
                    </p>
                    <div class="actions end">
                        <button class="text-button" on:click=move |_| on_cancel.run(())>"Cancel"</button>
                        <button class="filled-button" on:click=move |_| saved.set(true)>"I've saved them"</button>
                    </div>
                }
                .into_any(),
                Some(Ok(k)) => view! {
                    <p>"To be sure your copy is right, type these words from it."</p>
                    {k.quiz
                        .iter()
                        .enumerate()
                        .map(|(n, &pos)| {
                            view! {
                                <label class="field-label">{format!("Word {}", pos + 1)}</label>
                                <input
                                    class="field"
                                    autocomplete="off"
                                    spellcheck="false"
                                    prop:value=move || answers.get()[n].clone()
                                    on:input=move |ev| {
                                        let v = event_target_value(&ev);
                                        answers.update(|a| a[n] = v);
                                    }
                                />
                            }
                        })
                        .collect_view()}
                    {move || error.get().map(|e| view! { <p class="error-text">{e}</p> })}
                    <div class="actions end">
                        <button class="text-button" on:click=move |_| { error.set(None); saved.set(false) }>"Show the words again"</button>
                        <button class="filled-button" on:click=check>"Check and continue"</button>
                    </div>
                }
                .into_any(),
            }}
        </div>
    }
}

/// Another computer: the 24 words bring the account's key back.
#[component]
pub fn EnterPhrase(on_done: Callback<()>, on_cancel: Callback<()>) -> impl IntoView {
    let c = ctx();
    let phrase = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let error: RwSignal<Option<String>> = RwSignal::new(None);
    let submit = move |_| {
        let args = VaultRestoreArgs {
            phrase: phrase.get_untracked(),
        };
        busy.set(true);
        spawn_local(async move {
            match api::invoke::<_, ()>(cmd::VAULT_RESTORE, &args).await {
                Ok(()) => {
                    phrase.set(String::new());
                    c.refresh();
                    on_done.run(());
                }
                Err(e) => error.set(Some(e)),
            }
            busy.set(false);
        });
    };
    view! {
        <div class="key-step">
            <h2>{icon(icons::LOCK)}" Enter your recovery phrase"</h2>
            <p>"Private folders open with the 24 words you saved when you made your first private folder."</p>
            <textarea
                class="field phrase-input"
                rows="4"
                autocomplete="off"
                spellcheck="false"
                placeholder="word1 word2 word3 …"
                prop:value=move || phrase.get()
                on:input=move |ev| phrase.set(event_target_value(&ev))
            ></textarea>
            {move || error.get().map(|e| view! { <p class="error-text">{e}</p> })}
            <div class="actions end">
                <button class="text-button" on:click=move |_| on_cancel.run(())>"Cancel"</button>
                <button class="filled-button" disabled=move || busy.get() on:click=submit>
                    {move || if busy.get() { "Checking…" } else { "Continue" }}
                </button>
            </div>
        </div>
    }
}
