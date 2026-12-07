//! The background sync service: the per-pair runner ([`runner`]), the scheduler ([`scheduler`]) and the app graph
//! that wires everything together ([`app`]).

pub mod app;
pub mod diagnostics;
pub mod private_folder;
pub mod runner;
pub mod scheduler;

pub use app::{
    AddPair, App, DriveFolderChoice, Event, NetworkStatus, Notice, NoticeKind, Notifier, Overall,
    PowerStatus, RecentFile, WaitReason,
};
pub use runner::{PairRunner, RunResult, SyncStores};
pub use scheduler::{Host, Scheduler, SchedulerConfig, Trigger};
