//! Credential storage for OAuth tokens
//!
//! Manages a JSON file mapping account IDs to OAuth credentials. All writes
//! use atomic temp-file + rename to prevent corruption on crash. A tokio Mutex
//! serializes concurrent writes from request-time refresh and background refresh.
//! Reads use a different lock, so they never wait for the disk.
//!
//! The credential file is the single source of truth for token data. The pool
//! reads credentials from this store at selection time.

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use tracing::{debug, error, info, warn};

use crate::error::{Error, Result};

/// How long a write may take before it is logged as slow.
const SLOW_WRITE: Duration = Duration::from_secs(10);

/// A single account's OAuth credentials.
///
/// `expires` is a unix timestamp in milliseconds (absolute, not a delta).
/// Computed at storage time from `TokenResponse.expires_in` (seconds delta)
/// plus the current time.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Credential {
    /// Always "oauth" for this gateway
    #[serde(rename = "type")]
    pub credential_type: String,
    /// Refresh token for obtaining new access tokens
    pub refresh: String,
    /// Current access token (Bearer token for API calls)
    pub access: String,
    /// Expiration as unix timestamp in milliseconds
    pub expires: u64,
}

/// Thread-safe credential file manager.
///
/// Changes are made in memory first and then written to disk. `state` is locked
/// only briefly and never during a write, so a volume that hangs does not block
/// request-time reads.
pub struct CredentialStore {
    path: PathBuf,
    state: Mutex<State>,
    /// Held during a write, so that writes run one at a time. When both locks
    /// are needed, this one is taken first.
    writer: Mutex<Writer>,
}

/// The credentials in memory.
struct State {
    credentials: HashMap<String, Credential>,
    /// Counts the changes to `credentials`.
    revision: u64,
}

/// What is known about the file.
struct Writer {
    /// The `State::revision` that the file holds.
    saved_revision: u64,
    /// Whether the last write failed or was abandoned.
    write_failed: bool,
}

impl CredentialStore {
    /// Load credentials from the given file path.
    ///
    /// If the file doesn't exist, creates it as `{}` (cold start with zero
    /// accounts). The pool will report `unhealthy` until accounts are added
    /// via the admin API.
    pub async fn load(path: PathBuf) -> Result<Self> {
        let credentials = if path.exists() {
            let contents = tokio::fs::read_to_string(&path)
                .await
                .map_err(|e| Error::Io(format!("reading credential file: {e}")))?;
            let credentials: HashMap<String, Credential> = serde_json::from_str(&contents)
                .map_err(|e| Error::CredentialParse(format!("parsing credential file: {e}")))?;
            info!(path = %path.display(), accounts = credentials.len(), "loaded credentials");
            credentials
        } else {
            info!(path = %path.display(), "credential file not found, starting with empty store");
            let store = HashMap::new();
            // Create the empty file so future loads don't need the cold-start path
            write_atomic(&path, &store).await?;
            store
        };

        Ok(Self {
            path,
            state: Mutex::new(State {
                credentials,
                revision: 0,
            }),
            writer: Mutex::new(Writer {
                saved_revision: 0,
                write_failed: false,
            }),
        })
    }

    /// Persist the current in-memory state to disk.
    ///
    /// Uses atomic write (temp file + rename) to prevent corruption.
    /// File permissions are set to 0600 (owner read/write only).
    pub async fn save(&self) -> Result<()> {
        let mut writer = self.writer.lock().await;
        self.persist(&mut writer).await
    }

    /// Persist the in-memory state if an earlier write did not reach the disk.
    ///
    /// Returns whether there was anything to save.
    pub async fn save_if_unsaved(&self) -> Result<bool> {
        let mut writer = self.writer.lock().await;
        let revision = self.state.lock().await.revision;
        if !writer.write_failed && writer.saved_revision == revision {
            return Ok(false);
        }
        self.persist(&mut writer).await?;
        Ok(true)
    }

    /// Write the current in-memory state to disk.
    ///
    /// The caller changes the state before it locks `writer`, so the copy taken
    /// here includes that change, and an older copy never replaces a newer one.
    ///
    /// Operators compare the log lines to know whether a restart is safe, see
    /// docs/runbook/monitoring.md. They are logged while `writer` is locked, so the
    /// last one is about the last write.
    async fn persist(&self, writer: &mut Writer) -> Result<()> {
        let (credentials, revision) = {
            let state = self.state.lock().await;
            (state.credentials.clone(), state.revision)
        };
        // Stays set if this write fails, or if its caller goes away before it ends.
        let earlier_write_failed = std::mem::replace(&mut writer.write_failed, true);
        log_if_slow(write_atomic(&self.path, &credentials))
            .await
            .inspect_err(|e| {
                error!(error = %e, "failed to save credentials; a restart before they are saved can lose the account");
            })?;
        writer.write_failed = false;
        writer.saved_revision = revision;
        if earlier_write_failed {
            info!("saved credentials that an earlier write could not");
        }
        Ok(())
    }

    /// Get a clone of a specific credential.
    pub async fn get(&self, account_id: &str) -> Option<Credential> {
        let state = self.state.lock().await;
        state.credentials.get(account_id).cloned()
    }

    /// List all account IDs.
    pub async fn account_ids(&self) -> Vec<String> {
        let state = self.state.lock().await;
        state.credentials.keys().cloned().collect()
    }

    /// Add or replace a credential and persist to disk.
    pub async fn add(&self, account_id: String, credential: Credential) -> Result<()> {
        {
            let mut state = self.state.lock().await;
            state.credentials.insert(account_id.clone(), credential);
            state.revision += 1;
        }
        debug!(account_id, "added credential");
        self.save().await
    }

    /// Remove a credential and persist to disk.
    ///
    /// Returns the removed credential if it existed.
    pub async fn remove(&self, account_id: &str) -> Result<Option<Credential>> {
        let removed = {
            let mut state = self.state.lock().await;
            let removed = state.credentials.remove(account_id);
            if removed.is_some() {
                state.revision += 1;
            }
            removed
        };
        if removed.is_some() {
            debug!(account_id, "removed credential");
            self.save().await?;
        }
        Ok(removed)
    }

    /// Update tokens for an existing account after a refresh.
    ///
    /// Updates the access token, refresh token, and expiration in-memory
    /// and persists to disk. Returns an error if the account doesn't exist.
    pub async fn update_token(
        &self,
        account_id: &str,
        access: String,
        refresh: String,
        expires: u64,
    ) -> Result<()> {
        {
            let mut state = self.state.lock().await;
            let credential = state.credentials.get_mut(account_id).ok_or_else(|| {
                Error::NotFound(format!("account {account_id} not in credential store"))
            })?;
            credential.access = access;
            credential.refresh = refresh;
            credential.expires = expires;
            state.revision += 1;
        }
        debug!(account_id, "updated token");
        self.save().await
    }

    /// Number of stored credentials.
    pub async fn len(&self) -> usize {
        let state = self.state.lock().await;
        state.credentials.len()
    }

    /// Whether the store is empty.
    pub async fn is_empty(&self) -> bool {
        self.len().await == 0
    }
}

/// Run `write`, and log it if it takes longer than [`SLOW_WRITE`].
///
/// A write that hangs returns no error, so this is the only sign of it.
async fn log_if_slow(write: impl Future<Output = Result<()>>) -> Result<()> {
    let mut write = std::pin::pin!(write);
    if let Ok(result) = tokio::time::timeout(SLOW_WRITE, &mut write).await {
        return result;
    }
    warn!(
        waited_secs = SLOW_WRITE.as_secs(),
        "still saving credentials; a restart before they are saved can lose the account"
    );
    write.await?;
    info!("saved credentials after a slow write");
    Ok(())
}

/// Write credentials to a file atomically.
///
/// Writes to a temporary file in the same directory, then renames it over
/// the target. This prevents corruption if the process crashes mid-write.
/// The temp file is 0600 (owner read/write only) before any token bytes are
/// written, so the tokens are never readable by other users.
async fn write_atomic(path: &Path, data: &HashMap<String, Credential>) -> Result<()> {
    use tokio::io::AsyncWriteExt;

    let json = serde_json::to_string_pretty(data)
        .map_err(|e| Error::CredentialParse(format!("serializing credentials: {e}")))?;

    let dir = parent_directory(path)?;

    let tmp_path = dir.join(format!(".credentials.tmp.{}", std::process::id()));

    let mut file = create_private_file(&tmp_path).await?;
    file.write_all(json.as_bytes())
        .await
        .map_err(|e| Error::Io(format!("writing temp credential file: {e}")))?;
    // tokio completes file writes in the background; wait for them before the rename.
    file.flush()
        .await
        .map_err(|e| Error::Io(format!("writing temp credential file: {e}")))?;
    // A failing volume can accept a write and lose it afterwards. Report that here,
    // while the tokens are still in memory.
    file.sync_all()
        .await
        .map_err(|e| Error::Io(format!("syncing temp credential file: {e}")))?;
    drop(file);

    tokio::fs::rename(&tmp_path, path)
        .await
        .map_err(|e| Error::Io(format!("renaming temp credential file: {e}")))?;
    sync_directory(dir).await?;

    debug!(path = %path.display(), "persisted credentials");
    Ok(())
}

/// The directory that holds `path`, which is `.` for a bare file name.
fn parent_directory(path: &Path) -> Result<&Path> {
    match path.parent() {
        Some(dir) if dir.as_os_str().is_empty() => Ok(Path::new(".")),
        Some(dir) => Ok(dir),
        None => Err(Error::Io("credential path has no parent directory".into())),
    }
}

/// Make a rename in `dir` durable (unix only).
#[cfg(unix)]
async fn sync_directory(dir: &Path) -> Result<()> {
    let sync = async { tokio::fs::File::open(dir).await?.sync_all().await };
    sync.await
        .map_err(|e| Error::Io(format!("syncing credential directory: {e}")))
}

#[cfg(not(unix))]
async fn sync_directory(_dir: &Path) -> Result<()> {
    Ok(())
}

/// Open `path` for writing, truncated, with 0600 permissions (unix only)
/// applied before the caller writes anything.
///
/// A new file is created 0600 rather than with the umask default. A stale
/// file left by an earlier failed write keeps its old mode on open, so the
/// mode is also set explicitly.
async fn create_private_file(path: &Path) -> Result<tokio::fs::File> {
    let mut options = tokio::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    options.mode(0o600);
    let file = options
        .open(path)
        .await
        .map_err(|e| Error::Io(format!("creating temp credential file: {e}")))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))
            .await
            .map_err(|e| Error::Io(format!("setting credential file permissions: {e}")))?;
    }

    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_credential(suffix: &str) -> Credential {
        Credential {
            credential_type: "oauth".into(),
            refresh: format!("rt_{suffix}"),
            access: format!("at_{suffix}"),
            expires: 1735500000000,
        }
    }

    #[tokio::test]
    async fn roundtrip_save_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("credentials.json");

        // Create store, add credential, save
        let store = CredentialStore::load(path.clone()).await.unwrap();
        store
            .add("claude-max-1".into(), test_credential("1"))
            .await
            .unwrap();

        // Load into a new store instance
        let store2 = CredentialStore::load(path).await.unwrap();
        let cred = store2.get("claude-max-1").await.unwrap();
        assert_eq!(cred.access, "at_1");
        assert_eq!(cred.refresh, "rt_1");
        assert_eq!(cred.credential_type, "oauth");
    }

    #[tokio::test]
    async fn cold_start_creates_empty_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("credentials.json");

        assert!(!path.exists());
        let store = CredentialStore::load(path.clone()).await.unwrap();
        assert!(store.is_empty().await);
        assert!(path.exists());

        // Verify the file contains valid empty JSON
        let contents = tokio::fs::read_to_string(&path).await.unwrap();
        let parsed: HashMap<String, Credential> = serde_json::from_str(&contents).unwrap();
        assert!(parsed.is_empty());
    }

    #[tokio::test]
    async fn add_and_remove() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("credentials.json");

        let store = CredentialStore::load(path).await.unwrap();
        store
            .add("acct-1".into(), test_credential("1"))
            .await
            .unwrap();
        store
            .add("acct-2".into(), test_credential("2"))
            .await
            .unwrap();
        assert_eq!(store.len().await, 2);

        let removed = store.remove("acct-1").await.unwrap();
        assert!(removed.is_some());
        assert_eq!(store.len().await, 1);

        let removed_again = store.remove("acct-1").await.unwrap();
        assert!(removed_again.is_none());
    }

    #[tokio::test]
    async fn update_token() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("credentials.json");

        let store = CredentialStore::load(path).await.unwrap();
        store
            .add("acct-1".into(), test_credential("1"))
            .await
            .unwrap();

        store
            .update_token("acct-1", "at_new".into(), "rt_new".into(), 9999999999999)
            .await
            .unwrap();

        let cred = store.get("acct-1").await.unwrap();
        assert_eq!(cred.access, "at_new");
        assert_eq!(cred.refresh, "rt_new");
        assert_eq!(cred.expires, 9999999999999);
    }

    #[tokio::test]
    async fn update_nonexistent_account_errors() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("credentials.json");

        let store = CredentialStore::load(path).await.unwrap();
        let result = store
            .update_token("nonexistent", "at".into(), "rt".into(), 0)
            .await;

        assert!(result.is_err());
    }

    /// Refresh tokens rotate, so a refresh that only updated memory would
    /// leave a spent refresh token on disk and lose the account on restart.
    #[tokio::test]
    async fn update_token_persists_across_reload() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("credentials.json");

        let store = CredentialStore::load(path.clone()).await.unwrap();
        store
            .add("acct-1".into(), test_credential("1"))
            .await
            .unwrap();
        store
            .update_token("acct-1", "at_new".into(), "rt_new".into(), 9999999999999)
            .await
            .unwrap();

        let reloaded = CredentialStore::load(path).await.unwrap();
        let cred = reloaded.get("acct-1").await.unwrap();
        assert_eq!(
            (cred.access.as_str(), cred.refresh.as_str(), cred.expires),
            ("at_new", "rt_new", 9999999999999)
        );
    }

    #[tokio::test]
    async fn remove_persists_across_reload() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("credentials.json");

        let store = CredentialStore::load(path.clone()).await.unwrap();
        store
            .add("acct-1".into(), test_credential("1"))
            .await
            .unwrap();
        store
            .add("acct-2".into(), test_credential("2"))
            .await
            .unwrap();
        store.remove("acct-1").await.unwrap();

        let reloaded = CredentialStore::load(path).await.unwrap();
        assert_eq!(reloaded.account_ids().await, vec!["acct-2"]);
    }

    /// A malformed file must fail loudly; replacing it with the cold-start
    /// `{}` would silently discard every stored account.
    #[tokio::test]
    async fn load_rejects_malformed_file_without_overwriting_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("credentials.json");
        tokio::fs::write(&path, b"{not json").await.unwrap();

        let result = CredentialStore::load(path.clone()).await;

        assert!(matches!(result, Err(Error::CredentialParse(_))));
        let contents = tokio::fs::read_to_string(&path).await.unwrap();
        assert_eq!(contents, "{not json");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn file_permissions_are_0600() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("credentials.json");

        let store = CredentialStore::load(path.clone()).await.unwrap();
        store
            .add("acct-1".into(), test_credential("1"))
            .await
            .unwrap();

        let metadata = tokio::fs::metadata(&path).await.unwrap();
        let mode = metadata.permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "credential file must be 0600, got {mode:o}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn temp_file_is_private_before_tokens_are_written() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let fresh = dir.path().join("fresh.tmp");
        let stale = dir.path().join("stale.tmp");
        std::fs::write(&stale, "leftover").unwrap();
        std::fs::set_permissions(&stale, std::fs::Permissions::from_mode(0o644)).unwrap();

        for path in [&fresh, &stale] {
            let file = create_private_file(path).await.unwrap();
            let metadata = file.metadata().await.unwrap();
            let mode = metadata.permissions().mode() & 0o777;
            assert_eq!(
                (mode, metadata.len()),
                (0o600, 0),
                "{} must be empty and 0600 before writing, got {mode:o}",
                path.display()
            );
        }
    }

    #[tokio::test]
    async fn account_ids_returns_all_keys() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("credentials.json");

        let store = CredentialStore::load(path).await.unwrap();
        store
            .add("b-acct".into(), test_credential("b"))
            .await
            .unwrap();
        store
            .add("a-acct".into(), test_credential("a"))
            .await
            .unwrap();

        let mut ids = store.account_ids().await;
        ids.sort();
        assert_eq!(ids, vec!["a-acct", "b-acct"]);
    }

    #[tokio::test]
    async fn concurrent_writes_dont_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("credentials.json");
        let store = std::sync::Arc::new(CredentialStore::load(path.clone()).await.unwrap());

        // Spawn multiple concurrent writes
        let mut handles = vec![];
        for i in 0..10 {
            let store = store.clone();
            handles.push(tokio::spawn(async move {
                store
                    .add(format!("acct-{i}"), test_credential(&i.to_string()))
                    .await
                    .unwrap();
            }));
        }

        for h in handles {
            h.await.unwrap();
        }

        // All 10 accounts should be present
        assert_eq!(store.len().await, 10);

        // File should be valid JSON
        let contents = tokio::fs::read_to_string(&path).await.unwrap();
        let parsed: HashMap<String, Credential> = serde_json::from_str(&contents).unwrap();
        assert_eq!(parsed.len(), 10);
    }

    /// Records, in order, the log lines about failed and made-up saves.
    struct SaveLines(std::sync::Arc<std::sync::Mutex<Vec<&'static str>>>);

    impl tracing::Subscriber for SaveLines {
        fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }
        fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
        fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
        fn event(&self, event: &tracing::Event<'_>) {
            struct Message(String);
            impl tracing::field::Visit for Message {
                fn record_debug(
                    &mut self,
                    field: &tracing::field::Field,
                    value: &dyn std::fmt::Debug,
                ) {
                    if field.name() == "message" {
                        self.0 = format!("{value:?}");
                    }
                }
            }
            let mut message = Message(String::new());
            event.record(&mut message);
            if message.0.starts_with("failed to save credentials") {
                self.0.lock().unwrap().push("failed");
            } else if message.0 == "saved credentials that an earlier write could not" {
                self.0.lock().unwrap().push("saved");
            } else if message.0.starts_with("still saving credentials") {
                self.0.lock().unwrap().push("slow");
            } else if message.0 == "saved credentials after a slow write" {
                self.0.lock().unwrap().push("saved after slow");
            }
        }
        fn enter(&self, _: &tracing::span::Id) {}
        fn exit(&self, _: &tracing::span::Id) {}
    }

    /// The runbook tells operators to restart only when the last of these lines
    /// says that the credentials are saved, so the store has to log both, in order,
    /// whichever write it is.
    #[tokio::test]
    async fn every_failed_write_and_the_one_that_makes_up_for_it_are_logged() {
        let lines = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let _logging = tracing::subscriber::set_default(SaveLines(lines.clone()));
        let dir = tempfile::tempdir().unwrap();
        let store = CredentialStore::load(dir.path().join("credentials.json"))
            .await
            .unwrap();
        store.add("a".into(), test_credential("a")).await.unwrap();
        assert!(lines.lock().unwrap().is_empty(), "nothing had failed");

        // Without its directory, the file can't be written.
        std::fs::remove_dir_all(dir.path()).unwrap();
        store
            .update_token("a", "at_new".into(), "rt_new".into(), 1)
            .await
            .unwrap_err();
        store.save_if_unsaved().await.unwrap_err();
        assert_eq!(*lines.lock().unwrap(), ["failed", "failed"]);

        std::fs::create_dir(dir.path()).unwrap();
        store.add("b".into(), test_credential("b")).await.unwrap();
        assert_eq!(*lines.lock().unwrap(), ["failed", "failed", "saved"]);

        store.save().await.unwrap();
        assert_eq!(lines.lock().unwrap().len(), 3, "it was already saved");
    }

    /// Makes every write to a store in `dir` hang, like a volume that stops
    /// answering: opening a FIFO for writing blocks until something reads it.
    #[cfg(unix)]
    struct HungVolume(PathBuf);

    #[cfg(unix)]
    impl HungVolume {
        fn new(dir: &Path) -> Self {
            let fifo = dir.join(format!(".credentials.tmp.{}", std::process::id()));
            let status = std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap();
            assert!(status.success());
            Self(fifo)
        }
    }

    /// Also runs when a test fails; the blocked write would otherwise keep the
    /// test runtime from shutting down.
    #[cfg(unix)]
    impl Drop for HungVolume {
        fn drop(&mut self) {
            let reader = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&self.0);
            let _ = std::fs::remove_file(&self.0);
            drop(reader);
        }
    }

    /// Every proxied request reads a credential, so a volume that hangs must not
    /// hold up reads, nor keep a refreshed token of another account from them.
    #[cfg(unix)]
    #[tokio::test]
    async fn reads_do_not_wait_for_a_write_that_hangs() {
        let lines = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let _logging = tracing::subscriber::set_default(SaveLines(lines.clone()));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("credentials.json");
        let store = std::sync::Arc::new(CredentialStore::load(path.clone()).await.unwrap());
        store.add("a".into(), test_credential("a")).await.unwrap();
        store.add("b".into(), test_credential("b")).await.unwrap();

        let volume = HungVolume::new(dir.path());
        let writes = ["a", "b"].map(|id| {
            let store = store.clone();
            tokio::spawn(async move {
                store
                    .update_token(id, format!("new_{id}"), format!("rt_new_{id}"), 1)
                    .await
            })
        });
        for id in ["a", "b"] {
            tokio::time::timeout(Duration::from_secs(5), async {
                while store.get(id).await.unwrap().access != format!("new_{id}") {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap_or_else(|_| panic!("reading {id} waited for the disk"));
        }
        assert!(writes.iter().all(|write| !write.is_finished()));

        tokio::time::pause();
        tokio::time::advance(SLOW_WRITE).await;
        tokio::time::resume();
        tokio::time::timeout(Duration::from_secs(5), async {
            while lines.lock().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("a write that hangs must be logged");
        assert_eq!(*lines.lock().unwrap(), ["slow"]);

        drop(volume);
        for write in writes {
            // The write that hung may fail; the next one makes up for it.
            let _ = write.await.unwrap();
        }
        store.save_if_unsaved().await.unwrap();
        let reloaded = CredentialStore::load(path).await.unwrap();
        for id in ["a", "b"] {
            assert_eq!(
                reloaded.get(id).await.unwrap().refresh,
                format!("rt_new_{id}")
            );
        }
    }

    /// A change is visible in memory before its write starts, so it must count as
    /// unsaved if the caller goes away while an earlier write holds it up.
    #[tokio::test]
    async fn a_change_whose_write_never_started_is_saved_later() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("credentials.json");
        let store = CredentialStore::load(path.clone()).await.unwrap();

        let earlier_write = store.writer.lock().await;
        let add = store.add("a".into(), test_credential("a"));
        tokio::time::timeout(Duration::from_millis(20), add)
            .await
            .unwrap_err();
        drop(earlier_write);

        assert!(store.save_if_unsaved().await.unwrap());
        assert!(!store.save_if_unsaved().await.unwrap());
        let reloaded = CredentialStore::load(path).await.unwrap();
        assert_eq!(reloaded.account_ids().await, ["a"]);
    }

    /// The runbook tells operators to wait for the second line before a restart.
    #[tokio::test(start_paused = true)]
    async fn a_slow_write_is_logged_and_so_is_its_end() {
        let lines = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let _logging = tracing::subscriber::set_default(SaveLines(lines.clone()));
        let write_taking = |duration| async move {
            tokio::time::sleep(duration).await;
            Ok(())
        };

        log_if_slow(write_taking(SLOW_WRITE / 2)).await.unwrap();
        assert!(lines.lock().unwrap().is_empty());

        log_if_slow(write_taking(SLOW_WRITE * 2)).await.unwrap();
        assert_eq!(*lines.lock().unwrap(), ["slow", "saved after slow"]);
    }

    #[tokio::test]
    async fn a_relative_credential_path_has_a_directory_to_sync() {
        for path in ["credentials.json", "./credentials.json"] {
            let dir = parent_directory(Path::new(path)).unwrap();
            assert_eq!(dir, Path::new("."), "{path}");
            sync_directory(dir).await.unwrap();
        }
    }
}
