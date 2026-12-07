//! Onboarding, conflicts, activity and settings.

use drivesync_ipc::*;
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::{Ctx, api, ctx, icon, icons};

#[component]
pub fn Onboarding() -> impl IntoView {
    let c = ctx();
    let signing_in = move || c.state.get().is_some_and(|s| s.signing_in);
    let configured = move || c.state.get().is_some_and(|s| s.client_configured);
    let sign_in = move |_| {
        c.act(async { api::invoke0::<()>(cmd::SIGN_IN).await });
        c.refresh();
    };
    view! {
        <div class="onboarding">
            <img src="logo.svg" alt="" width="96" height="96" />
            <h1>"Drive Sync"</h1>
            <p class="lead">
                "Pick folders on this computer. They stay in two-way sync with folders inside Drive Sync in your Google Drive, the same folders your phone syncs."
            </p>
            <ul class="points">
                <li>{icon(icons::LOCK)}<span>"Your files go only between this computer and your own Google Drive. No account of ours, no server in the middle."</span></li>
                <li>{icon(icons::RESTORE_FROM_TRASH)}<span>"Nothing is ever deleted for good: deletes go to Drive's trash or a recycle folder, and a missing folder pauses instead of deleting."</span></li>
                <li>{icon(icons::DIFFERENCE)}<span>"When a file changed on both sides, both versions are kept."</span></li>
                <li>{icon(icons::INFO)}<span>"Drive Sync only sees files that Drive Sync put in Drive, on any of your devices. Files added from the Drive website stay invisible to it."</span></li>
            </ul>
            {move || {
                if !configured() {
                    view! {
                        <p class="error-text">
                            "This build has no Google sign-in client. Add drivesync.desktopClientId and drivesync.desktopClientSecret to local.properties and rebuild."
                        </p>
                    }
                        .into_any()
                } else if signing_in() {
                    view! {
                        <div class="waiting">
                            <span class="spinner"></span>
                            <span>"Waiting for the browser… Finish signing in there."</span>
                            <button class="text-button" on:click=move |_| c.act(async { api::invoke0(cmd::CANCEL_SIGN_IN).await })>
                                "Cancel"
                            </button>
                        </div>
                    }
                        .into_any()
                } else {
                    view! {
                        <button class="filled-button large" on:click=sign_in>
                            {icon(icons::ACCOUNT_CIRCLE)}
                            "Sign in with Google"
                        </button>
                    }
                        .into_any()
                }
            }}
        </div>
    }
}

fn kind_text(kind: &str) -> &'static str {
    match kind {
        "both_modified" => "Changed on both sides",
        "both_new" => "Added on both sides",
        "local_modified_remote_deleted" => "Changed here, deleted in Drive",
        "local_deleted_remote_modified" => "Deleted here, changed in Drive",
        "destination_modified" => "Changed on the copy side",
        "duplicate_remote_name" => "Two files with one name in Drive",
        "type_mismatch" => "A file on one side, a folder on the other",
        _ => "Conflict",
    }
}

fn resolution_text(r: &str) -> &'static str {
    match r {
        "kept_both" => "Both versions kept",
        "local_won" => "This computer's version kept",
        "remote_won" => "Drive's version kept",
        "kept_modified" => "The changed file was kept",
        _ => "Waiting for your choice",
    }
}

#[component]
pub fn ConflictsPage() -> impl IntoView {
    let c = ctx();
    let items: RwSignal<Vec<ConflictView>> = RwSignal::new(vec![]);
    Effect::new(move |_| {
        c.tick.get();
        spawn_local(async move {
            if let Ok(list) = api::invoke0::<Vec<ConflictView>>(cmd::CONFLICTS).await {
                items.set(list);
            }
        });
    });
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
    let answer = move |folder_id: String, path: String, answer: Answer| {
        c.act(async move {
            api::invoke(
                cmd::ANSWER_CONFLICT,
                &AnswerArgs {
                    folder_id,
                    path,
                    answer,
                },
            )
            .await
        });
    };
    view! {
        <section class="page">
            <header class="page-header">
                <h1>"Conflicts"</h1>
            </header>
            {move || {
                let list = items.get();
                if list.is_empty() {
                    view! {
                        <div class="empty">
                            <span class="cookie">{icon(icons::CHECK_CIRCLE)}</span>
                            <h2>"No conflicts"</h2>
                            <p>"When a file changes on both sides before it syncs, it shows up here. Nothing is lost either way."</p>
                        </div>
                    }
                        .into_any()
                } else {
                    view! {
                        <div class="group">
                            {list
                                .into_iter()
                                .map(|item| {
                                    let pending = item.resolution == "pending";
                                    let can_answer = pending && !matches!(item.kind.as_str(), "type_mismatch" | "duplicate_remote_name");
                                    let modify_delete = item.kind.starts_with("local_modified") || item.kind.starts_with("local_deleted");
                                    let (f1, p1) = (item.folder_id.clone(), item.path.clone());
                                    let (f2, p2) = (item.folder_id.clone(), item.path.clone());
                                    let (f3, p3) = (item.folder_id.clone(), item.path.clone());
                                    let (f4, p4) = (item.folder_id.clone(), item.path.clone());
                                    let other = item.conflict_copy.clone().map(|copy| (item.folder_id.clone(), copy));
                                    view! {
                                        <div class="row conflict">
                                            <div class="row-main">
                                                <strong>{item.path.clone()}</strong>
                                                <span class="quiet">{format!("{} · {}", item.folder_name, kind_text(&item.kind))}</span>
                                                <span class=if pending { "chip warn" } else { "chip" }>
                                                    {resolution_text(&item.resolution)}
                                                </span>
                                                {item.conflict_copy.clone().map(|c| view! { <span class="quiet">{format!("The other version: {c}")}</span> })}
                                                {(pending && !can_answer)
                                                    .then(|| view! { <span class="quiet">"Rename or move one of them, and the next sync sorts it out."</span> })}
                                                <span class="links">
                                                    <button class="text-button small" on:click=move |_| reveal(f4.clone(), p4.clone())>
                                                        "Show in file manager"
                                                    </button>
                                                    {other.map(|(f, copy)| view! {
                                                        <button class="text-button small" on:click=move |_| reveal(f.clone(), copy.clone())>
                                                            "Show the other version"
                                                        </button>
                                                    })}
                                                </span>
                                            </div>
                                            {can_answer
                                                .then(|| {
                                                    if modify_delete {
                                                        view! {
                                                            <div class="segmented">
                                                                <button on:click=move |_| answer(f3.clone(), p3.clone(), Answer::KeepBoth)>"Keep the file"</button>
                                                            </div>
                                                        }
                                                            .into_any()
                                                    } else {
                                                        view! {
                                                            <div class="segmented">
                                                                <button on:click=move |_| answer(f1.clone(), p1.clone(), Answer::KeepLocal)>"This computer's"</button>
                                                                <button on:click=move |_| answer(f2.clone(), p2.clone(), Answer::KeepDrive)>"Drive's"</button>
                                                                <button on:click=move |_| answer(f3.clone(), p3.clone(), Answer::KeepBoth)>"Both"</button>
                                                            </div>
                                                        }
                                                            .into_any()
                                                    }
                                                })}
                                        </div>
                                    }
                                })
                                .collect_view()}
                        </div>
                    }
                        .into_any()
                }
            }}
        </section>
    }
}

fn activity_icon(kind: &str) -> &'static str {
    match kind {
        "uploaded" => icons::CLOUD_UPLOAD,
        "downloaded" => icons::CLOUD_DOWNLOAD,
        "moved" => icons::DRIVE_FILE_MOVE,
        "folder_created" => icons::CREATE_NEW_FOLDER,
        "trashed_on_drive" | "recycled_locally" => icons::DELETE,
        "conflict" => icons::DIFFERENCE,
        "failed" => icons::ERROR,
        _ => icons::PAUSE_CIRCLE,
    }
}

fn activity_text(kind: &str) -> &'static str {
    match kind {
        "uploaded" => "Uploaded",
        "downloaded" => "Downloaded",
        "moved" => "Moved",
        "folder_created" => "Folder created",
        "trashed_on_drive" => "Moved to Drive trash",
        "recycled_locally" => "Moved to the recycle folder",
        "conflict" => "Conflict",
        "failed" => "Failed",
        "paused" => "Paused",
        "waiting_for_confirmation" => "Waiting for confirmation",
        _ => "",
    }
}

#[component]
pub fn ActivityRow(item: ActivityView, show_folder: bool) -> impl IntoView {
    let title = match &item.path {
        Some(p) => p.clone(),
        None => activity_text(&item.kind).to_string(),
    };
    let mut sub = vec![activity_text(&item.kind).to_string()];
    if show_folder && !item.folder_name.is_empty() {
        sub.push(item.folder_name.clone());
    }
    if let Some(d) = &item.detail {
        sub.push(d.clone());
    }
    view! {
        <div class="row activity" class:failed=item.kind == "failed">
            {icon(activity_icon(&item.kind))}
            <div class="row-main">
                <span>{title}</span>
                <span class="quiet">{sub.join(" · ")}</span>
            </div>
            <span class="quiet time" title=api::when(item.time)>{api::ago(item.time)}</span>
        </div>
    }
}

#[component]
pub fn ActivityPage() -> impl IntoView {
    const PAGE: usize = 300;
    let c = ctx();
    let items: RwSignal<Vec<ActivityView>> = RwSignal::new(vec![]);
    let filter = RwSignal::new(String::new());
    let only_problems = RwSignal::new(false);
    let folder: RwSignal<Option<String>> = RwSignal::new(None);
    let limit = RwSignal::new(PAGE);
    Effect::new(move |_| {
        c.tick.get();
        let args = ActivityArgs {
            folder_id: folder.get(),
            limit: limit.get(),
        };
        spawn_local(async move {
            if let Ok(list) = api::invoke::<_, Vec<ActivityView>>(cmd::ACTIVITY, &args).await {
                items.set(list);
            }
        });
    });
    view! {
        <section class="page">
            <header class="page-header">
                <h1>"Activity"</h1>
                <div class="actions">
                    <select
                        aria-label="Folder"
                        on:change=move |ev| {
                            let v = event_target_value(&ev);
                            folder.set(Some(v).filter(|v| !v.is_empty()));
                            limit.set(PAGE);
                        }
                    >
                        <option value="" selected=move || folder.get().is_none()>"All folders"</option>
                        {move || {
                            c.state
                                .get()
                                .map(|s| s.folders)
                                .unwrap_or_default()
                                .into_iter()
                                .map(|f| {
                                    let id = f.id.clone();
                                    view! {
                                        <option value=f.id.clone() selected=move || folder.get().as_deref() == Some(id.as_str())>
                                            {f.name}
                                        </option>
                                    }
                                })
                                .collect_view()
                        }}
                    </select>
                    <label class="switch-row compact">
                        <input type="checkbox" prop:checked=move || only_problems.get() on:change=move |ev| only_problems.set(event_target_checked(&ev)) />
                        <span>"Only problems"</span>
                    </label>
                </div>
            </header>
            <input class="field" placeholder="Search" prop:value=move || filter.get() on:input=move |ev| filter.set(event_target_value(&ev)) />
            {move || {
                let f = filter.get().to_lowercase();
                let problems = only_problems.get();
                let all = items.get();
                let more = all.len() >= limit.get();
                let list: Vec<ActivityView> = all
                    .into_iter()
                    .filter(|a| !problems || matches!(a.kind.as_str(), "failed" | "conflict" | "paused" | "waiting_for_confirmation"))
                    .filter(|a| {
                        f.is_empty()
                            || a.path.as_deref().unwrap_or("").to_lowercase().contains(&f)
                            || a.folder_name.to_lowercase().contains(&f)
                            || a.detail.as_deref().unwrap_or("").to_lowercase().contains(&f)
                    })
                    .collect();
                if list.is_empty() && !more {
                    return view! {
                        <div class="empty">
                            <span class="cookie">{icon(icons::HISTORY)}</span>
                            <p>"Nothing here yet."</p>
                        </div>
                    }
                        .into_any();
                }
                // One group per day, newest first (the list arrives newest first).
                let mut days: Vec<(String, Vec<ActivityView>)> = vec![];
                for a in list {
                    let day = api::day(a.time);
                    match days.last_mut() {
                        Some((d, group)) if *d == day => group.push(a),
                        _ => days.push((day, vec![a])),
                    }
                }
                view! {
                    {days
                        .into_iter()
                        .map(|(day, group)| {
                            view! {
                                <h3 class="section">{day}</h3>
                                <div class="group">
                                    {group.into_iter().map(|a| view! { <ActivityRow item=a show_folder=folder.get_untracked().is_none() /> }).collect_view()}
                                </div>
                            }
                        })
                        .collect_view()}
                    {more
                        .then(|| {
                            view! {
                                <div class="actions end">
                                    <button class="tonal-button" on:click=move |_| limit.update(|l| *l += PAGE)>
                                        "Show older"
                                    </button>
                                </div>
                            }
                        })}
                }
                    .into_any()
            }}
        </section>
    }
}

/// Opens a web page in the browser. Takes the context: it is only available while a view is being built, not
/// in event handlers or after an `await`.
pub fn open_url(c: Ctx, url: &'static str) {
    c.act(async move {
        api::invoke(
            cmd::OPEN_URL,
            &UrlArgs {
                url: url.to_string(),
            },
        )
        .await
    });
}

/// The account's storage, asked of the shell (which asks Drive at most every few minutes).
fn load_storage(into: RwSignal<Option<Result<StorageView, String>>>) {
    spawn_local(async move {
        into.set(Some(api::invoke0::<StorageView>(cmd::STORAGE).await));
    });
}

/// "97% of 15 GB used · 1.2 GB in Drive's trash"
fn storage_text(s: &StorageView) -> String {
    let mut text = match s.limit {
        // A share, not "15 GB of 15 GB": sizes are rounded, and the share is what matters here.
        Some(limit) => format!(
            "{}% of {} used",
            (s.fraction() * 100.0).floor() as u32,
            format_size(limit)
        ),
        None => format!("{} used, no limit", format_size(s.used)),
    };
    if s.trash > 0 {
        text.push_str(&format!(" · {} in Drive's trash", format_size(s.trash)));
    }
    text
}

/// Settings: how full the Google account's storage is.
#[component]
fn StorageRow() -> impl IntoView {
    let c = ctx();
    let storage = RwSignal::new(None);
    load_storage(storage);
    view! {
        <div class="row">
            {icon(icons::CLOUD_DONE)}
            <span class="row-main">
                <span>"Google storage"</span>
                {move || match storage.get() {
                    None => view! { <span class="quiet">"Checking…"</span> }.into_any(),
                    Some(Err(_)) => view! { <span class="quiet">"Can't check right now"</span> }.into_any(),
                    Some(Ok(s)) => {
                        let full = s.nearly_full();
                        view! {
                            <span class="quiet">{storage_text(&s)}</span>
                            {s.limit.map(|_| view! {
                                <span class="progress meter" class:warn=full>
                                    <span style=format!("width:{:.1}%", s.fraction() * 100.0)></span>
                                </span>
                            })}
                            {full.then(|| view! {
                                <span class="warn-text">"Almost full. Syncing stops when the storage is full; emptying Drive's trash frees space."</span>
                            })}
                        }
                            .into_any()
                    }
                }}
            </span>
            <div class="actions">
                {move || {
                    storage
                        .get()
                        .and_then(|s| s.ok())
                        .filter(|s| s.trash > 0)
                        .map(|_| view! { <button class="text-button" on:click=move |_| open_url(c, DRIVE_TRASH_URL)>"Drive's trash"</button> })
                }}
                <button class="text-button" on:click=move |_| open_url(c, MANAGE_STORAGE_URL)>"Manage"</button>
            </div>
        </div>
    }
}

/// Folders: a warning while the Google storage is nearly full (syncing stops when it is full).
#[component]
pub fn StorageWarning() -> impl IntoView {
    let c = ctx();
    let storage = RwSignal::new(None);
    load_storage(storage);
    move || {
        storage
            .get()
            .and_then(|s| s.ok())
            .filter(|s| s.nearly_full())
            .map(|s| {
                view! {
                    <div class="banner warn">
                        {icon(icons::WARNING)}
                        <div>
                            <strong>"Your Google storage is almost full"</strong>
                            <p>{format!("{}. When it is full, nothing more can be uploaded.", storage_text(&s))}</p>
                            <div class="actions">
                                <button class="tonal-button" on:click=move |_| open_url(c, DRIVE_TRASH_URL)>"Open Drive's trash"</button>
                                <button class="text-button" on:click=move |_| open_url(c, MANAGE_STORAGE_URL)>"Manage storage"</button>
                            </div>
                        </div>
                    </div>
                }
            })
    }
}

/// Settings: this version, a newer one if there is, "Check now" and "Install and restart".
#[component]
fn UpdatesRow() -> impl IntoView {
    let c = ctx();
    let checking = RwSignal::new(false);
    let installing = RwSignal::new(false);
    let note: RwSignal<Option<String>> = RwSignal::new(None);
    let check = move |_| {
        checking.set(true);
        note.set(None);
        spawn_local(async move {
            match api::invoke0::<Option<String>>(cmd::CHECK_UPDATES).await {
                Ok(None) => note.set(Some("Drive Sync is up to date.".into())),
                Ok(Some(_)) => c.refresh(),
                Err(e) => note.set(Some(e)),
            }
            checking.set(false);
        });
    };
    let install = move |_| {
        installing.set(true);
        note.set(Some("Downloading and checking the update…".into()));
        spawn_local(async move {
            // On success the app restarts and this never returns.
            if let Err(e) = api::invoke0::<()>(cmd::INSTALL_UPDATE).await {
                note.set(Some(e));
            }
            installing.set(false);
        });
    };
    let update = move || c.state.get().and_then(|s| s.update);
    view! {
        <div class="row">
            {icon(icons::SYNC)}
            <span class="row-main">
                <span>
                    {move || match update() {
                        Some(v) => format!("Version {v} is ready to install"),
                        None => "Updates".to_string(),
                    }}
                </span>
                <span class="quiet">
                    {move || note.get().unwrap_or_else(|| match update() {
                        Some(_) => "Signed by the project; your password may be asked to install it. Drive Sync restarts afterwards.".into(),
                        None => format!("You have version {}.", c.state.get().map(|s| s.version).unwrap_or_default()),
                    })}
                </span>
            </span>
            {move || {
                if update().is_some() {
                    view! {
                        <button class="filled-button" disabled=move || installing.get() on:click=install>
                            {move || if installing.get() { "Installing…" } else { "Install and restart" }}
                        </button>
                    }
                        .into_any()
                } else {
                    view! {
                        <button class="tonal-button" disabled=move || checking.get() on:click=check>
                            {move || if checking.get() { "Checking…" } else { "Check now" }}
                        </button>
                    }
                        .into_any()
                }
            }}
        </div>
    }
}

#[component]
pub fn SettingsPage() -> impl IntoView {
    let c = ctx();
    let edit = move |change: Box<dyn FnOnce(&mut SettingsView)>| {
        let Some(mut s) = c.state.get_untracked().map(|s| s.settings) else {
            return;
        };
        change(&mut s);
        c.state.update(|st| {
            if let Some(st) = st {
                st.settings = s.clone();
            }
        });
        c.act(async move { api::invoke(cmd::UPDATE_SETTINGS, &s).await });
    };
    let s = move || c.state.get().map(|s| s.settings).unwrap_or_default();
    let hide_names = RwSignal::new(true);
    let switch = move |label: &'static str,
                       hint: &'static str,
                       get: fn(&SettingsView) -> bool,
                       set: fn(&mut SettingsView, bool)| {
        view! {
            <label class="row switch">
                <span class="row-main">
                    <span>{label}</span>
                    <span class="quiet">{hint}</span>
                </span>
                <input
                    type="checkbox"
                    class="toggle"
                    prop:checked=move || get(&s())
                    on:change=move |ev| {
                        let v = event_target_checked(&ev);
                        edit(Box::new(move |s| set(s, v)));
                    }
                />
            </label>
        }
    };
    let confirm_sign_out = RwSignal::new(false);
    view! {
        <section class="page settings">
            <header class="page-header">
                <h1>"Settings"</h1>
            </header>

            <h3 class="section">"Account"</h3>
            <div class="group">
                <div class="row">
                    {icon(icons::ACCOUNT_CIRCLE)}
                    <span class="row-main">
                        <span>{move || c.state.get().and_then(|s| s.email).unwrap_or_default()}</span>
                        <span class="quiet">"Google Drive, drive.file access: only files Drive Sync creates"</span>
                    </span>
                    {move || {
                        if confirm_sign_out.get() {
                            view! {
                                <button class="danger-button" on:click=move |_| c.act(async { api::invoke0(cmd::SIGN_OUT).await })>
                                    "Sign out and stop syncing"
                                </button>
                            }
                                .into_any()
                        } else {
                            view! { <button class="tonal-button" on:click=move |_| confirm_sign_out.set(true)>"Sign out…"</button> }.into_any()
                        }
                    }}
                </div>
                <StorageRow />
            </div>

            <h3 class="section">"Syncing"</h3>
            <div class="group">
                <div class="row">
                    <span class="row-main">
                        <span>"Check every folder every"</span>
                        <span class="quiet">"Changes on this computer sync within seconds; this catches changes made on other devices"</span>
                    </span>
                    <select on:change=move |ev| {
                        let v: u32 = event_target_value(&ev).parse().unwrap_or(15);
                        edit(Box::new(move |s| s.sync_interval_minutes = v));
                    }>
                        {[5u32, 15, 30, 60, 180, 720, 1440]
                            .into_iter()
                            .map(|m| {
                                let label = if m < 60 { format!("{m} minutes") } else if m == 60 { "hour".into() } else { format!("{} hours", m / 60) };
                                view! { <option value=m.to_string() selected=move || s().sync_interval_minutes == m>{label}</option> }
                            })
                            .collect_view()}
                    </select>
                </div>
                <Show when=move || s().metered_supported>
                    {switch("Pause on metered connections", "Mobile hotspots and capped networks. \"Sync now\" still works.", |s| s.pause_on_metered, |s, v| s.pause_on_metered = v)}
                </Show>
                <Show when=move || s().battery_supported>
                    {switch("Pause when the battery is low", "Below 20% and not charging. \"Sync now\" still works.", |s| s.pause_on_low_battery, |s, v| s.pause_on_low_battery = v)}
                </Show>
                <div class="row">
                    <span class="row-main">
                        <span>"Device name"</span>
                        <span class="quiet">"Used in the names of conflict copies"</span>
                    </span>
                    <input
                        class="field inline"
                        placeholder=move || s().device_name_default
                        prop:value=move || s().device_name
                        on:change=move |ev| {
                            let v = event_target_value(&ev);
                            edit(Box::new(move |s| s.device_name = v));
                        }
                    />
                </div>
            </div>

            <h3 class="section">"This computer"</h3>
            <div class="group">
                {switch("Start Drive Sync when you log in", "Starts in the tray, without a window", |s| s.start_on_login, |s, v| s.start_on_login = v)}
                {switch("Keep syncing when the window is closed", "Drive Sync stays in the tray; quit it from the tray menu", |s| s.keep_running_when_closed, |s, v| s.keep_running_when_closed = v)}
                {switch("Notifications", "Only when a folder needs you, or files changed on both sides", |s| s.notifications, |s, v| s.notifications = v)}
            </div>

            <h3 class="section">"Appearance"</h3>
            <div class="group">
                <div class="row">
                    <span class="row-main">"Theme"</span>
                    <div class="segmented">
                        {[(ThemeChoice::System, "System"), (ThemeChoice::Light, "Light"), (ThemeChoice::Dark, "Dark")]
                            .into_iter()
                            .map(|(t, label)| {
                                view! {
                                    <button class:active=move || s().theme == t on:click=move |_| edit(Box::new(move |s| s.theme = t))>
                                        {label}
                                    </button>
                                }
                            })
                            .collect_view()}
                    </div>
                </div>
                <div class="row">
                    <span class="row-main">"Accent"</span>
                    <div class="swatches">
                        {ACCENTS
                            .into_iter()
                            .map(|(color, name)| {
                                view! {
                                    <button
                                        class="swatch"
                                        class:active=move || s().accent == color
                                        title=name
                                        aria-label=name
                                        style=format!("background:#{color:06x}")
                                        on:click=move |_| edit(Box::new(move |s| s.accent = color))
                                    ></button>
                                }
                            })
                            .collect_view()}
                    </div>
                </div>
                {switch("Pure black in dark mode", "For OLED screens", |s| s.pure_black, |s, v| s.pure_black = v)}
            </div>

            <h3 class="section">"Logs"</h3>
            <div class="group">
                <div class="row">
                    <span class="row-main">
                        <span>"Keep activity and logs for"</span>
                    </span>
                    <select on:change=move |ev| {
                        let v: u32 = event_target_value(&ev).parse().unwrap_or(30);
                        edit(Box::new(move |s| s.log_retention_days = v));
                    }>
                        {[7u32, 30, 90, 365]
                            .into_iter()
                            .map(|d| view! { <option value=d.to_string() selected=move || s().log_retention_days == d>{format!("{d} days")}</option> })
                            .collect_view()}
                    </select>
                </div>
                <button class="row link" on:click=move |_| {
                    let hide_names = hide_names.get_untracked();
                    spawn_local(async move {
                        match api::invoke::<_, Option<String>>(cmd::EXPORT_LOGS, &ExportLogsArgs { hide_names }).await {
                            Ok(Some(path)) => c.toast.set(Some(format!("Saved {path}"))),
                            Ok(None) => {}
                            Err(e) => c.toast.set(Some(e)),
                        }
                    });
                }>
                    {icon(icons::BUG_REPORT)}
                    <span class="row-main">
                        <span>"Export logs"</span>
                        <span class="quiet">"A zip for bug reports: logs, activity and folder status. Folder locations and your account are left out; logs never contain file contents or passwords."</span>
                    </span>
                    {icon(icons::CHEVRON_RIGHT)}
                </button>
                <label class="row switch">
                    <span class="row-main">
                        <span>"Hide file and folder names in the export"</span>
                    </span>
                    <input
                        type="checkbox"
                        class="toggle"
                        prop:checked=move || hide_names.get()
                        on:change=move |ev| hide_names.set(event_target_checked(&ev))
                    />
                </label>
                <button class="row link" on:click=move |_| c.act(async { api::invoke0(cmd::OPEN_LOGS).await })>
                    {icon(icons::FOLDER_OPEN)}
                    <span class="row-main">
                        <span>"Open the logs folder"</span>
                    </span>
                    {icon(icons::CHEVRON_RIGHT)}
                </button>
            </div>

            <h3 class="section">"About"</h3>
            <div class="group">
                <UpdatesRow />
                {switch("Check for updates automatically", "Asks GitHub for a newer release every few hours. Updates are signed and installed only when you say so.", |s| s.check_for_updates, |s, v| s.check_for_updates = v)}
                <div class="row">
                    <img src="logo.svg" alt="" width="32" height="32" />
                    <span class="row-main">
                        <span>{move || format!("Drive Sync {}", c.state.get().map(|s| s.version).unwrap_or_default())}</span>
                        <span class="quiet">"Open source. No ads, no tracking, no server in the middle."</span>
                    </span>
                </div>
                <div class="row">
                    <span class="row-main">
                        <span>"Data folder"</span>
                        <span class="quiet">{move || c.state.get().map(|s| s.data_folder).unwrap_or_default()}</span>
                    </span>
                </div>
                <div class="row">
                    <span class="row-main quiet">"Fonts: Google Sans Flex (SIL OFL 1.1). Icons: Material Symbols (Apache 2.0)."</span>
                </div>
            </div>
        </section>
    }
}
