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
                <span class="title">{folder.name.clone()}</span>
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
    view! {
        <div class="list-detail">
            <section class="list-pane">
                <header class="page-header">
                    <h1>"Folders"</h1>
                    <div class="actions">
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
                                    <button
                                        class="icon-button"
                                        title="Pause syncing for 1 hour"
                                        on:click=move |_| {
                                            c.act(async { api::invoke(cmd::PAUSE_ALL, &PauseArgs { minutes: Some(60) }).await })
                                        }
                                    >
                                        {icon(icons::PAUSE_CIRCLE)}
                                    </button>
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
    view! {
        {move || {
            let Some(folder) = live() else { return view! { <div></div> }.into_any() };
            let live_tab = live.clone();
            let id = folder.id.clone();
            let (id1, id2, id3, id4) = (id.clone(), id.clone(), id.clone(), id.clone());
            let enabled = folder.enabled;
            view! {
                <div class="detail">
                    <header class="page-header">
                        <div>
                            <h1>{folder.name.clone()}</h1>
                            <p class="subtitle">{folder.local_path.clone()}</p>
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
                    <Attention folder=folder.clone() />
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
                        Tab::Overview => view! { <Overview folder=live_tab().unwrap_or(folder.clone()) detail=detail /> }.into_any(),
                        Tab::Files => view! { <Files id=id.clone() detail=detail /> }.into_any(),
                        Tab::Settings => view! { <FolderSettingsForm folder=folder.clone() /> }.into_any(),
                    }}
                </div>
            }
                .into_any()
        }}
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
            let local_problem = lower.contains("computer")
                || lower.contains("not connected")
                || lower.contains("folder can't be read");
            let drive_problem = lower.contains("drive folder");
            let (a, b, d) = (id.clone(), id.clone(), id.clone());
            view! {
                <div class="banner warn">
                    {icon(icons::SYNC_PROBLEM)}
                    <div>
                        <strong>"Syncing is paused for this folder"</strong>
                        <p>{detail}" Nothing was deleted."</p>
                        <div class="actions">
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
        Status::Error => view! {
            <div class="banner">
                {icon(icons::ERROR)}
                <div>
                    <strong>"Some files didn't sync"</strong>
                    <p>{detail}</p>
                </div>
            </div>
        }
        .into_any(),
        _ => view! { <div></div> }.into_any(),
    }
}

#[component]
fn Overview(folder: FolderView, detail: RwSignal<Option<FolderDetail>>) -> impl IntoView {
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
                <span class="row-label">"Watching for changes"</span>
                <span>
                    {if folder.watching { "Yes, changes sync within seconds" } else { "No, checked on a schedule" }}
                </span>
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

#[component]
fn Files(id: String, detail: RwSignal<Option<FolderDetail>>) -> impl IntoView {
    let c = ctx();
    let filter = RwSignal::new(String::new());
    view! {
        <input
            class="field"
            placeholder="Filter files"
            prop:value=move || filter.get()
            on:input=move |ev| filter.set(event_target_value(&ev))
        />
        {move || {
            let f = filter.get().to_lowercase();
            let rows: Vec<FileRow> = detail
                .get()
                .map(|d| d.files)
                .unwrap_or_default()
                .into_iter()
                .filter(|r| f.is_empty() || r.path.to_lowercase().contains(&f))
                .collect();
            let total = rows.len();
            let id = id.clone();
            view! {
                <p class="quiet">{format!("{total} items")}</p>
                <div class="table">
                    {rows
                        .into_iter()
                        .take(500)
                        .map(|r| {
                            let (id, path) = (id.clone(), r.path.clone());
                            view! {
                                <div class="table-row" on:dblclick=move |_| {
                                    let (id, path) = (id.clone(), Some(path.clone()));
                                    c.act(async move { api::invoke(cmd::REVEAL, &RevealArgs { id, path }).await })
                                }>
                                    {icon(if r.is_folder { icons::FOLDER } else { icons::ARTICLE })}
                                    <span class="path">{r.path.clone()}</span>
                                    <span class=format!("chip {}", r.state)>{r.state.clone()}</span>
                                    <span class="note">{r.note.clone().unwrap_or_default()}</span>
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
            ctx().toast.set(Some("Saved".into()));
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
    let choose = move |p: String| {
        let base = p.rsplit(['/', '\\']).next().unwrap_or("").to_string();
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
    let add = move |_| {
        let args = AddFolderArgs {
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
    view! {
        <div class="scrim" on:click=move |_| c.adding.set(false)>
            <div class="dialog" role="dialog" aria-label="Add folder" on:click=|e| e.stop_propagation()>
                <h2>"Add folder"</h2>
                <label class="field-label">"Folder on this computer"</label>
                <div class="pick-row">
                    <input class="field" readonly placeholder="No folder chosen" prop:value=move || path.get() />
                    <button class="tonal-button" on:click=pick>"Choose…"</button>
                </div>
                <label class="field-label">"Folder in Google Drive"</label>
                <div class="choices">
                    <label class="choice">
                        <input type="radio" name="drive" prop:checked=move || link.get().is_none() on:change=move |_| link.set(None) />
                        <span>
                            <strong>"Create a new folder in Drive Sync"</strong>
                            <span class="quiet">"Named after the folder on this computer"</span>
                        </span>
                    </label>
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
                                            <strong>{format!("Link \"{}\"", d.name)}</strong>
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
    }
}
