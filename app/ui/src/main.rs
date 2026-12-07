//! The Drive Sync window. Plain Leptos components over the shell's commands; all decisions live in the shell.

mod api;
mod folders;
mod icons;
mod pages;

use drivesync_ipc::*;
use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::JsCast;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    Folders,
    Conflicts,
    Activity,
    Settings,
}

/// Everything the pages share.
#[derive(Clone, Copy)]
pub struct Ctx {
    pub state: RwSignal<Option<AppState>>,
    pub page: RwSignal<Page>,
    pub selected: RwSignal<Option<String>>,
    pub adding: RwSignal<bool>,
    /// A folder dropped on the window, for the add dialog to start from.
    pub add_path: RwSignal<Option<String>>,
    pub toast: RwSignal<Option<String>>,
    /// Bumped on every state change, so open pages can reload their own data.
    pub tick: RwSignal<u64>,
}

pub fn ctx() -> Ctx {
    expect_context::<Ctx>()
}

impl Ctx {
    pub fn refresh(self) {
        spawn_local(async move {
            match api::state().await {
                Ok(s) => {
                    self.state.set(Some(s));
                    self.tick.update(|t| *t += 1);
                }
                Err(e) => self.toast.set(Some(e)),
            }
        });
    }

    /// Runs a command, shows its error, then refreshes.
    pub fn act<F>(self, fut: F)
    where
        F: std::future::Future<Output = Result<(), String>> + 'static,
    {
        spawn_local(async move {
            if let Err(e) = fut.await {
                self.toast.set(Some(e));
            }
            self.refresh();
        });
    }
}

pub fn icon(path: &'static str) -> impl IntoView {
    view! { <span class="icon" inner_html=icons::svg(path)></span> }
}

/// Light, dark or the desktop's preference. The web view's own `prefers-color-scheme` misses some desktops, so
/// the shell passes the desktop's choice along when it knows it.
fn apply_theme(state: &AppState) {
    let s = &state.settings;
    let Some(root) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.document_element())
    else {
        return;
    };
    let theme = match (s.theme, state.system_dark) {
        (ThemeChoice::System, Some(true)) => "dark",
        (ThemeChoice::System, Some(false)) => "light",
        (ThemeChoice::System, None) => "system",
        (ThemeChoice::Light, _) => "light",
        (ThemeChoice::Dark, _) => "dark",
    };
    let _ = root.set_attribute("data-theme", theme);
    let _ = root.set_attribute("data-black", if s.pure_black { "true" } else { "false" });
    if let Ok(el) = root.dyn_into::<web_sys::HtmlElement>() {
        let _ = el
            .style()
            .set_property("--accent", &format!("#{:06x}", s.accent));
    }
}

/// The window's own storage (WebKit's local storage), for small conveniences only: it can be empty or
/// unavailable, and nothing depends on it.
fn local_storage() -> Option<web_sys::Storage> {
    web_sys::window()?.local_storage().ok().flatten()
}

fn remembered(key: &str) -> Option<String> {
    local_storage()?.get_item(key).ok().flatten()
}

fn remember(key: &str, value: Option<&str>) {
    if let Some(s) = local_storage() {
        let _ = match value {
            Some(v) => s.set_item(key, v),
            None => s.remove_item(key),
        };
    }
}

fn page_name(page: Page) -> &'static str {
    match page {
        Page::Folders => "folders",
        Page::Conflicts => "conflicts",
        Page::Activity => "activity",
        Page::Settings => "settings",
    }
}

/// Opens a page by its name from the shell: "conflicts", "activity", "settings", "folder:<id>", or Folders.
fn go(c: Ctx, page: &str) {
    if let Some(id) = page.strip_prefix("folder:") {
        c.page.set(Page::Folders);
        c.selected.set(Some(id.to_string()));
        return;
    }
    c.page.set(match page {
        "conflicts" => Page::Conflicts,
        "activity" => Page::Activity,
        "settings" => Page::Settings,
        _ => Page::Folders,
    });
}

/// Why background syncs wait, for the sidebar and the Folders header.
pub fn waiting_text(why: &str) -> &'static str {
    match why {
        "metered" => "Waiting: metered network",
        "low_battery" => "Waiting: battery low",
        _ => "Waiting",
    }
}

#[component]
fn NavItem(
    page: Page,
    label: &'static str,
    icon_path: &'static str,
    #[prop(optional)] badge: Option<Signal<usize>>,
) -> impl IntoView {
    let c = ctx();
    view! {
        <button
            class="nav-item"
            class:active=move || c.page.get() == page
            title=label
            on:click=move |_| {
                c.page.set(page);
                c.selected.set(None);
            }
        >
            {icon(icon_path)}
            <span class="nav-label">{label}</span>
            {move || {
                badge
                    .map(|b| b.get())
                    .filter(|n| *n > 0)
                    .map(|n| view! { <span class="badge">{n}</span> })
            }}
        </button>
    }
}

#[component]
fn Shell() -> impl IntoView {
    let c = ctx();
    let conflicts = Signal::derive(move || c.state.get().map(|s| s.pending_conflicts).unwrap_or(0));
    let status = move || {
        let s = c.state.get()?;
        let syncing = s
            .folders
            .iter()
            .filter(|f| f.status == Status::Syncing)
            .count();
        let attention = s
            .folders
            .iter()
            .filter(|f| {
                matches!(
                    f.status,
                    Status::NeedsAttention | Status::WaitingForConfirmation
                )
            })
            .count();
        Some(if s.paused {
            match s.paused_until {
                Some(t) => ("paused", format!("Paused until {}", api::clock(t))),
                None => ("paused", "Paused".to_string()),
            }
        } else if syncing > 0 {
            ("busy", format!("Syncing {syncing}…"))
        } else if attention > 0 {
            ("warn", format!("{attention} need attention"))
        } else if let Some(why) = s.waiting.as_deref() {
            ("paused", waiting_text(why).to_string())
        } else {
            ("ok", "Up to date".to_string())
        })
    };
    view! {
        <div class="shell">
            <nav class="sidebar">
                <div class="brand">
                    <img src="logo.svg" alt="" width="32" height="32" />
                    <span class="nav-label">"Drive Sync"</span>
                </div>
                <NavItem page=Page::Folders label="Folders" icon_path=icons::FOLDER />
                <NavItem page=Page::Conflicts label="Conflicts" icon_path=icons::DIFFERENCE badge=conflicts />
                <NavItem page=Page::Activity label="Activity" icon_path=icons::HISTORY />
                <NavItem page=Page::Settings label="Settings" icon_path=icons::SETTINGS />
                <div class="grow"></div>
                {move || {
                    status()
                        .map(|(kind, text)| {
                            view! {
                                <div class=format!("global-status {kind}")>
                                    <span class="dot"></span>
                                    <span class="nav-label">{text}</span>
                                </div>
                            }
                        })
                }}
                {move || {
                    c.state
                        .get()
                        .and_then(|s| s.update)
                        .map(|v| {
                            view! {
                                <button class="update-chip nav-label" on:click=move |_| c.page.set(Page::Settings)>
                                    {format!("Update {v} ready")}
                                </button>
                            }
                        })
                }}
                <div class="account nav-label">
                    {move || c.state.get().and_then(|s| s.email).unwrap_or_default()}
                </div>
            </nav>
            <main class="content">
                {move || match c.page.get() {
                    Page::Folders => view! { <folders::FoldersPage /> }.into_any(),
                    Page::Conflicts => view! { <pages::ConflictsPage /> }.into_any(),
                    Page::Activity => view! { <pages::ActivityPage /> }.into_any(),
                    Page::Settings => view! { <pages::SettingsPage /> }.into_any(),
                }}
            </main>
            <Show when=move || c.adding.get()>
                <folders::AddFolderDialog />
            </Show>
        </div>
    }
}

#[component]
fn App() -> impl IntoView {
    let c = Ctx {
        state: RwSignal::new(None),
        page: RwSignal::new(Page::Folders),
        selected: RwSignal::new(None),
        adding: RwSignal::new(false),
        add_path: RwSignal::new(None),
        toast: RwSignal::new(None),
        tick: RwSignal::new(0),
    };
    provide_context(c);
    // Reopening the window (it is destroyed when closed) comes back to the page and folder last shown.
    if let Some(page) = remembered("page") {
        go(c, &page);
    }
    if let Some(id) = remembered("folder") {
        c.selected.set(Some(id));
    }
    Effect::new(move |_| {
        remember("page", Some(page_name(c.page.get())));
        remember("folder", c.selected.get().as_deref());
    });
    c.refresh();
    api::listen::<()>(EVENT_STATE, move |_| c.refresh());
    api::listen::<ProgressEvent>(EVENT_PROGRESS, move |e| {
        c.state.update(|s| {
            if let Some(s) = s
                && let Some(f) = s.folders.iter_mut().find(|f| f.id == e.folder_id)
            {
                f.progress = e.progress;
                if e.progress.is_some() && f.enabled {
                    f.status = Status::Syncing;
                }
            }
        });
    });
    api::listen::<String>(EVENT_ADD_FOLDER, move |path| {
        if c.state.get_untracked().is_some_and(|s| s.signed_in) {
            c.page.set(Page::Folders);
            c.add_path.set(Some(path));
            c.adding.set(true);
        }
    });
    api::listen::<String>(EVENT_NAVIGATE, move |page| go(c, &page));
    // Opened from a notification: the shell kept the page for this window.
    spawn_local(async move {
        if let Ok(Some(page)) = api::invoke0::<Option<String>>(cmd::TAKE_PAGE).await {
            go(c, &page);
        }
    });
    Effect::new(move |_| {
        if let Some(s) = c.state.get() {
            apply_theme(&s);
        }
    });
    // Keyboard: Ctrl+N add folder, Ctrl+R / F5 sync now, Ctrl+, settings, Ctrl+1..4 sections, Ctrl+Q quit.
    let keys = window_event_listener(leptos::ev::keydown, move |e| {
        let ctrl = e.ctrl_key() || e.meta_key();
        let key = e.key();
        if ctrl && key == "q" {
            e.prevent_default();
            c.act(async { api::invoke0::<()>(cmd::QUIT).await });
            return;
        }
        let signed_in = c.state.get_untracked().is_some_and(|s| s.signed_in);
        if !signed_in {
            return;
        }
        match (ctrl, key.as_str()) {
            (true, "n") => c.adding.set(true),
            (true, "r") | (_, "F5") => {
                e.prevent_default();
                c.act(async {
                    api::invoke::<_, ()>(cmd::SYNC_NOW, &SyncNowArgs { id: None }).await
                });
            }
            (true, ",") => c.page.set(Page::Settings),
            (true, "1") => c.page.set(Page::Folders),
            (true, "2") => c.page.set(Page::Conflicts),
            (true, "3") => c.page.set(Page::Activity),
            (true, "4") => c.page.set(Page::Settings),
            (false, "Escape") => c.adding.set(false),
            _ => {}
        }
    });
    on_cleanup(move || keys.remove());

    // Which screen: rebuilt only when this changes, not on every state update (that would reset open tabs,
    // filters and dialogs whenever a sync reports progress).
    let screen = Memo::new(move |_| match c.state.get() {
        None => 0,
        Some(s) if !s.signed_in => 1,
        Some(_) => 2,
    });
    view! {
        {move || match screen.get() {
            0 => view! { <div class="loading">"Loading…"</div> }.into_any(),
            1 => view! { <pages::Onboarding /> }.into_any(),
            _ => view! { <Shell /> }.into_any(),
        }}
        {move || {
            c.toast
                .get()
                .map(|t| {
                    view! {
                        <div class="toast" role="alert">
                            <span>{t}</span>
                            <button class="text-button" on:click=move |_| c.toast.set(None)>
                                "Dismiss"
                            </button>
                        </div>
                    }
                })
        }}
    }
}

fn main() {
    console_error_panic_hook::set_once();
    leptos::mount::mount_to_body(App);
}
