//! The computer side of a pair: [`store::FsLocalStore`] (the engine's `LocalStore` on `std::fs`) and
//! [`watch::PairWatcher`] (debounced recursive file watching).

pub mod store;
pub mod watch;

pub use store::{FsLocalStore, is_desktop_junk, volume_id};
pub use watch::{PairWatcher, WatchError, inotify_watch_limit};
