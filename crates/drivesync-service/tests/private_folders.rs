//! Private folders end to end: the real sync engine on two "devices", through the Drive store with the vault
//! codec, against the fake Drive over HTTP. Drive only ever holds encrypted bytes; the devices only ever see
//! real contents.
use std::sync::Arc;

use drivesync_core::engine::no_progress;
use drivesync_core::plan::{ConflictStamp, StampTime};
use drivesync_core::testing::{FakeLocalStore, InMemoryBaseStore};
use drivesync_core::*;
use drivesync_drive::fake::{FAKE_BASE_URL, FakeDrive};
use drivesync_drive::{BackoffPolicy, DriveClient, DriveRemoteStore, Http, StaticToken};
use drivesync_service::private_folder::VaultCodec;
use drivesync_vault::{
    ENCRYPTED_MIME_TYPE, ENCRYPTION_AGE_V1, KEY_ENCRYPTION, KEY_SEALED_META, MasterSecret,
    VaultKeys,
};

struct Rig {
    drive: Arc<FakeDrive>,
    client: Arc<DriveClient>,
    folder: String,
}

fn rig() -> Rig {
    let drive = Arc::new(FakeDrive::new());
    let http = Http::new(
        drive.clone(),
        Arc::new(StaticToken("t".into())),
        BackoffPolicy::immediate(),
        CancelFlag::new(),
    );
    let client = Arc::new(DriveClient::with_base_url(Arc::new(http), FAKE_BASE_URL));
    let folder = drive.add_folder("root", "Private", &[("role", "privatePair")]);
    Rig {
        drive,
        client,
        folder,
    }
}

fn stamp() -> ConflictStamp {
    ConflictStamp {
        time: StampTime {
            year: 2026,
            month: 12,
            day: 7,
            hour: 9,
            minute: 30,
        },
        device_name: "Desk".into(),
    }
}

struct Device {
    local: Arc<FakeLocalStore>,
    engine: SyncEngine,
}

impl Device {
    fn new(r: &Rig, keys: &Arc<VaultKeys>, start: i64) -> Device {
        let local = Arc::new(FakeLocalStore::new(start));
        let remote = DriveRemoteStore::new(r.client.clone(), r.folder.clone())
            .with_codec(Arc::new(VaultCodec::new(keys.clone())));
        let engine = SyncEngine::new(
            local.clone(),
            Arc::new(remote),
            Arc::new(InMemoryBaseStore::default()),
        );
        Device { local, engine }
    }

    fn try_sync(&self) -> (plan::SyncPlan, ExecutionReport) {
        match self
            .engine
            .sync(
                PairSettings::default(),
                stamp(),
                RunOptions::default(),
                &no_progress,
            )
            .unwrap()
        {
            SyncOutcome::Completed { plan, report } => (plan, report),
            other => panic!("{other:?}"),
        }
    }

    fn sync(&self) -> plan::SyncPlan {
        let (plan, report) = self.try_sync();
        assert!(report.all_done(), "{:?}", report.results);
        plan
    }
}

fn keys() -> Arc<VaultKeys> {
    Arc::new(MasterSecret::generate().keys())
}

#[test]
fn two_devices_converge_and_drive_only_holds_encrypted_bytes() {
    let r = rig();
    let k = keys();
    let a = Device::new(&r, &k, 1_000_000);
    let b = Device::new(&r, &k, 5_000_000);
    a.local.write("notes/todo.md", "secret plans");
    a.local.write("big.bin", &"x".repeat(200_000));
    a.sync();

    // What Drive holds: readable names, encrypted contents, the tags.
    let notes = r.drive.children(&r.folder)["notes"].clone();
    let todo = r.drive.children(&notes)["todo.md"].clone();
    let stored = r.drive.bytes(&todo).unwrap();
    assert!(stored.starts_with(b"age-encryption.org/v1"));
    assert!(!stored.windows(12).any(|w| w == b"secret plans"));
    let file = r.drive.file(&todo).unwrap();
    assert_eq!(file.mime_type, ENCRYPTED_MIME_TYPE);
    assert_eq!(
        file.app_properties.get(KEY_ENCRYPTION).map(String::as_str),
        Some(ENCRYPTION_AGE_V1)
    );
    assert!(file.app_properties.contains_key(KEY_SEALED_META));

    // The other device sees the real contents.
    b.sync();
    assert_eq!(a.local.files(), b.local.files());
    assert_eq!(
        b.local.content("notes/todo.md").as_deref(),
        Some("secret plans")
    );

    // A rename is a move on Drive, not a re-upload.
    a.local.rename("notes/todo.md", "notes/done.md");
    r.drive.clear_requests();
    a.sync();
    assert!(
        !r.drive.requests().iter().any(|(_, u)| u.contains("upload")),
        "a rename is not an upload"
    );
    b.sync();
    assert_eq!(
        b.local.content("notes/done.md").as_deref(),
        Some("secret plans")
    );

    // An edit, then a delete, then an edit on both sides: the usual rules.
    b.local.write("notes/done.md", "edited on B");
    b.sync();
    a.sync();
    assert_eq!(
        a.local.content("notes/done.md").as_deref(),
        Some("edited on B")
    );
    b.local.delete("big.bin");
    b.sync();
    a.sync();
    assert!(a.local.recycled().contains_key("big.bin"));
    a.local.write("notes/done.md", "from A");
    b.local.write("notes/done.md", "from B");
    a.sync();
    b.sync();
    a.sync();
    assert_eq!(a.local.files(), b.local.files());
    assert_eq!(a.local.files().len(), 2, "both versions kept");

    assert!(a.sync().actions.is_empty());
    assert!(b.sync().actions.is_empty());
}

#[test]
fn a_device_with_another_key_reads_nothing_and_changes_nothing() {
    let r = rig();
    let a = Device::new(&r, &keys(), 1_000_000);
    a.local.write("a.txt", "A");
    a.sync();

    let stranger = Device::new(&r, &keys(), 5_000_000);
    let plan = stranger.sync();
    assert!(stranger.local.files().is_empty(), "nothing decrypted");
    assert_eq!(plan.skipped.len(), 1, "the file is skipped, not deleted");
    let id = r.drive.children(&r.folder)["a.txt"].clone();
    assert!(!r.drive.file(&id).unwrap().trashed);
}

#[test]
fn a_plain_file_in_a_private_folder_is_skipped_and_kept() {
    let r = rig();
    let a = Device::new(&r, &keys(), 1_000_000);
    a.local.write("mine.txt", "mine");
    let plain = r.drive.add_file(&r.folder, "plain.txt", "not encrypted");
    let plan = a.sync();
    assert!(!a.local.exists("plain.txt"), "never downloaded");
    assert!(plan.skipped.iter().any(|s| s.path.as_str() == "plain.txt"));
    assert!(!r.drive.file(&plain).unwrap().trashed, "never deleted");
    assert!(a.sync().actions.is_empty());
}

#[test]
fn a_tampered_file_fails_and_writes_nothing() {
    let r = rig();
    let k = keys();
    let a = Device::new(&r, &k, 1_000_000);
    a.local.write("a.txt", "the real content");
    a.sync();
    let id = r.drive.children(&r.folder)["a.txt"].clone();
    r.drive.edit(&id, "garbage that is not an age file");

    let b = Device::new(&r, &k, 5_000_000);
    let (_, report) = b.try_sync();
    assert!(!report.all_done(), "the download failed");
    assert!(!b.local.exists("a.txt"), "nothing written");
    assert!(!r.drive.file(&id).unwrap().trashed);
}
