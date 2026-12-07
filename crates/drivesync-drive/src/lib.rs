//! Google Drive for Drive Sync: the REST v3 client with resumable uploads ([`client`]), the HTTP layer with
//! tokens, error mapping and retries ([`http`]), and the Drive side of a pair plus the "Drive Sync" folders
//! ([`store`]). A port of the phone's `core-drive`, minus its Android sign-in.

pub mod client;
pub mod http;
pub mod store;

#[cfg(feature = "testing")]
pub mod fake;

pub use client::{DriveClient, DriveFile, StorageQuota, UploadExtras};
pub use http::{AuthProvider, BackoffPolicy, Http, ReqwestTransport, StaticToken, Transport};
pub use store::{ContentCodec, DriveRemoteStore, DriveSyncFolders, FolderStatus, PairFolder};

use std::sync::Arc;

use drivesync_core::CancelFlag;

/// A ready-to-use client against real Drive.
pub fn real_client(auth: Arc<dyn AuthProvider>, cancel: CancelFlag) -> Arc<DriveClient> {
    let http = Http::new(
        Arc::new(ReqwestTransport::new()),
        auth,
        BackoffPolicy::default(),
        cancel,
    );
    Arc::new(DriveClient::new(Arc::new(http)))
}
