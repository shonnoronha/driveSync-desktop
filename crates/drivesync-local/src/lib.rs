//! The computer side of a pair: [`store::FsLocalStore`] (the engine's `LocalStore` on `std::fs`) and
//! [`watch::PairWatcher`] (debounced recursive file watching) and [`summary::summarize`] (a folder's size before
//! it is added).

pub mod store;
pub mod summary;
pub mod watch;

pub use store::{FsLocalStore, is_desktop_junk, volume_id};
pub use summary::{FolderSummary, summarize};
pub use watch::{PairWatcher, WatchError, inotify_watch_limit};
