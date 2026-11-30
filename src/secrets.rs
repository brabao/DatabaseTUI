//! Connection passwords: an in-process memory layer over the OS keyring.
//!
//! A password travels as a [`Secret`], which never prints and wipes its
//! memory when dropped. [`Secrets`] is the handle the rest of the app uses:
//! it answers from memory first and only then asks the keyring, always off
//! the calling thread (`spawn_blocking`) and with a [`KEYRING_TIMEOUT`]. The
//! first time a keyring call fails (unavailable, an error or a timeout), the
//! keyring is switched off for the rest of the process and passwords live
//! in memory only; [`Secrets::take_unavailable_notice`] tells the UI once.
//!
//! Best effort only: the bytes are wiped when a [`Secret`] is dropped, but
//! copies made elsewhere (the keyring backends, the drivers' connection
//! options) are out of reach.

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use zeroize::{Zeroize, ZeroizeOnDrop};

/// How long one keyring call may take (the Secret Service can sit waiting
/// for the user to unlock the keyring).
pub const KEYRING_TIMEOUT: Duration = Duration::from_secs(5);

/// The keyring service name; the keyring user is the connection id.
pub const KEYRING_SERVICE: &str = "databasetui";

/// A password. `Debug` and `Display` print `***`, and the text is wiped
/// from memory on drop. There is deliberately no `Clone`: a copy is made
/// explicitly with `Secret::new(s.expose().to_owned())`.
pub struct Secret(String);

impl Secret {
    /// Wraps a password.
    pub fn new(password: String) -> Secret {
        Secret(password)
    }

    /// The password text. Never log, format or persist it.
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// An explicit copy (kept private so copies stay visible in review).
    fn duplicate(&self) -> Secret {
        Secret::new(self.0.clone())
    }

    /// Whether the password is empty.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Number of characters (for masked display).
    pub fn char_count(&self) -> usize {
        self.0.chars().count()
    }

    /// Appends a character (typing into a masked field). The text moves to
    /// a bigger buffer by hand so the old one is wiped, not just freed.
    pub fn push(&mut self, c: char) {
        if self.0.capacity() - self.0.len() < c.len_utf8() {
            let mut grown = String::with_capacity((self.0.capacity() * 2).max(32));
            grown.push_str(&self.0);
            self.0.zeroize();
            self.0 = grown;
        }
        self.0.push(c);
    }

    /// Removes the last character (backspace in a masked field), wiping
    /// the buffer that held it.
    pub fn pop(&mut self) {
        let mut shorter = String::with_capacity(self.0.capacity());
        let mut chars = self.0.chars();
        chars.next_back();
        shorter.push_str(chars.as_str());
        self.0.zeroize();
        self.0 = shorter;
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

impl fmt::Display for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

impl Zeroize for Secret {
    fn zeroize(&mut self) {
        self.0.zeroize();
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        self.zeroize();
    }
}

impl ZeroizeOnDrop for Secret {}

/// Why a password could not be read, written or deleted. The messages never
/// contain the password.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SecretError {
    /// There is no usable keyring (no backend on this platform, no Secret
    /// Service, or access refused).
    #[error("keyring unavailable: {0}")]
    Unavailable(String),
    /// The keyring did not answer within [`KEYRING_TIMEOUT`].
    #[error("keyring did not answer in time")]
    Timeout,
    /// The keyring answered with an error.
    #[error("keyring error: {0}")]
    Backend(String),
}

impl SecretError {
    /// The interface text for this error (its `Display` is English only,
    /// for logs, and quotes backend details).
    pub fn msg(&self) -> crate::i18n::Msg {
        use crate::i18n::Msg;
        match self {
            SecretError::Unavailable(_) => Msg::SecretUnavailable,
            SecretError::Timeout => Msg::SecretTimeout,
            SecretError::Backend(_) => Msg::SecretBackend,
        }
    }

    /// Localized, user-facing text of the error.
    pub fn localized(&self) -> String {
        crate::i18n::tr(self.msg()).to_string()
    }
}

/// A password store keyed by connection id. Calls may block (the OS
/// keyring does I/O), so they are only made from `spawn_blocking`.
pub trait SecretStore: Send + Sync {
    /// The password saved for `conn_id`, if any.
    fn get(&self, conn_id: &str) -> Result<Option<Secret>, SecretError>;
    /// Saves (or replaces) the password for `conn_id`.
    fn set(&self, conn_id: &str, s: &Secret) -> Result<(), SecretError>;
    /// Deletes the password for `conn_id`; deleting a missing one is fine.
    fn delete(&self, conn_id: &str) -> Result<(), SecretError>;
}

/// Passwords kept in process memory only: the memory layer of [`Secrets`]
/// and the keyring stand-in for tests.
#[derive(Default)]
pub struct MemorySecretStore {
    map: Mutex<HashMap<String, Secret>>,
}

impl MemorySecretStore {
    /// An empty store.
    pub fn new() -> MemorySecretStore {
        MemorySecretStore::default()
    }

    fn map(&self) -> MutexGuard<'_, HashMap<String, Secret>> {
        // The map is valid after any panic (each operation is one call).
        self.map.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn insert(&self, conn_id: &str, s: Secret) {
        self.map().insert(conn_id.to_owned(), s);
    }

    fn lookup(&self, conn_id: &str) -> Option<Secret> {
        self.map().get(conn_id).map(Secret::duplicate)
    }

    /// Keeps `s` unless a password is already there; returns a copy of the
    /// one kept.
    fn insert_if_absent(&self, conn_id: &str, s: Secret) -> Secret {
        self.map()
            .entry(conn_id.to_owned())
            .or_insert(s)
            .duplicate()
    }

    fn remove(&self, conn_id: &str) {
        self.map().remove(conn_id);
    }
}

impl SecretStore for MemorySecretStore {
    fn get(&self, conn_id: &str) -> Result<Option<Secret>, SecretError> {
        Ok(self.lookup(conn_id))
    }

    fn set(&self, conn_id: &str, s: &Secret) -> Result<(), SecretError> {
        self.insert(conn_id, s.duplicate());
        Ok(())
    }

    fn delete(&self, conn_id: &str) -> Result<(), SecretError> {
        self.remove(conn_id);
        Ok(())
    }
}

/// The OS keyring: the Secret Service on Linux (pure Rust over D-Bus), the
/// login keychain on macOS, and always [`SecretError::Unavailable`]
/// elsewhere. Entries use the service [`KEYRING_SERVICE`] and the
/// connection id as user. Creating one does no I/O: the backend connects on
/// first use.
#[derive(Default)]
pub struct KeyringStore {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    store: Mutex<Option<Arc<keyring_core::CredentialStore>>>,
}

impl KeyringStore {
    /// A keyring store; connects to the backend lazily.
    pub fn new() -> KeyringStore {
        KeyringStore::default()
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl KeyringStore {
    /// The backend, created on first use. A failure is not cached: the
    /// [`Secrets`] handle stops calling after the first `Unavailable`.
    fn backend(&self) -> Result<Arc<keyring_core::CredentialStore>, SecretError> {
        let mut slot = self.store.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(store) = slot.as_ref() {
            return Ok(store.clone());
        }
        #[cfg(target_os = "linux")]
        let created = zbus_secret_service_keyring_store::Store::new();
        #[cfg(target_os = "macos")]
        let created = apple_native_keyring_store::keychain::Store::new();
        let store: Arc<keyring_core::CredentialStore> =
            created.map_err(|e| SecretError::Unavailable(keyring_error(e).to_string()))?;
        *slot = Some(store.clone());
        Ok(store)
    }

    fn entry(&self, conn_id: &str) -> Result<keyring_core::Entry, SecretError> {
        keyring_core::Entry::new_in_store(&self.backend()?, KEYRING_SERVICE, conn_id)
            .map_err(keyring_error)
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl SecretStore for KeyringStore {
    fn get(&self, conn_id: &str) -> Result<Option<Secret>, SecretError> {
        match self.entry(conn_id)?.get_password() {
            Ok(password) => Ok(Some(Secret::new(password))),
            Err(keyring_core::Error::NoEntry) => Ok(None),
            Err(e) => Err(keyring_error(e)),
        }
    }

    fn set(&self, conn_id: &str, s: &Secret) -> Result<(), SecretError> {
        self.entry(conn_id)?
            .set_password(s.expose())
            .map_err(keyring_error)
    }

    fn delete(&self, conn_id: &str) -> Result<(), SecretError> {
        match self.entry(conn_id)?.delete_credential() {
            Ok(()) | Err(keyring_core::Error::NoEntry) => Ok(()),
            Err(e) => Err(keyring_error(e)),
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
impl SecretStore for KeyringStore {
    fn get(&self, _: &str) -> Result<Option<Secret>, SecretError> {
        Err(no_backend())
    }

    fn set(&self, _: &str, _: &Secret) -> Result<(), SecretError> {
        Err(no_backend())
    }

    fn delete(&self, _: &str) -> Result<(), SecretError> {
        Err(no_backend())
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn no_backend() -> SecretError {
    SecretError::Unavailable("no keyring backend on this platform".into())
}

/// Maps a keyring error, never formatting the payloads that may hold the
/// secret (`BadEncoding`, `BadDataFormat`).
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn keyring_error(e: keyring_core::Error) -> SecretError {
    use keyring_core::Error as K;
    match e {
        K::NoStorageAccess(err) => SecretError::Unavailable(err.to_string()),
        K::NoDefaultStore => SecretError::Unavailable("no keyring store".into()),
        K::PlatformFailure(err) => SecretError::Backend(err.to_string()),
        K::NoEntry => SecretError::Backend("no keyring entry".into()),
        K::BadEncoding(_) => SecretError::Backend("the saved password is not UTF-8".into()),
        K::BadDataFormat(..) => {
            SecretError::Backend("the saved password has an unexpected format".into())
        }
        K::Ambiguous(entries) => {
            SecretError::Backend(format!("{} matching keyring entries", entries.len()))
        }
        K::BadStoreFormat(msg) => SecretError::Backend(msg),
        K::TooLong(name, limit) => {
            SecretError::Backend(format!("{name} is longer than {limit} bytes"))
        }
        K::Invalid(name, reason) => SecretError::Backend(format!("invalid {name}: {reason}")),
        K::NotSupportedByStore(msg) => SecretError::Backend(msg),
        _ => SecretError::Backend("unknown keyring error".into()),
    }
}

/// The app's password handle: memory first, then the keyring. Cheap to
/// clone; all clones share the memory and the keyring state.
#[derive(Clone)]
pub struct Secrets {
    inner: Arc<Inner>,
}

struct Inner {
    memory: MemorySecretStore,
    /// Bumped by every `forget` of a connection id. A `lookup` or `store`
    /// that started before a `forget` sees a newer generation and does not
    /// bring the password back (in memory or in the keyring). Locked
    /// before `memory` whenever both are held.
    generations: Mutex<HashMap<String, u64>>,
    /// Per connection id: the sequence number of the last `store` and the
    /// lock its keyring write takes. Writes of one id run one at a time and
    /// a store that is no longer the last one skips its write, so an older
    /// password never overwrites (or deletes) a newer one.
    writes: Mutex<HashMap<String, WriteSlot>>,
    keyring: Arc<dyn SecretStore>,
    /// Set after the first failed keyring call; the keyring is not called
    /// again in this process.
    keyring_off: AtomicBool,
    /// The error that switched the keyring off, until the UI takes it (see
    /// [`Secrets::take_unavailable_notice`]).
    off_notice: Mutex<Option<SecretError>>,
}

/// The keyring-write state of one connection id.
#[derive(Default)]
struct WriteSlot {
    /// Sequence number of the last `store` started.
    last: u64,
    /// Held while a keyring write (and the delete that may follow it) runs.
    lock: Arc<tokio::sync::Mutex<()>>,
}

impl Secrets {
    /// A handle over `keyring` ([`KeyringStore`] in the app, a
    /// [`MemorySecretStore`] or a fake in tests).
    pub fn new(keyring: Arc<dyn SecretStore>) -> Secrets {
        Secrets {
            inner: Arc::new(Inner {
                memory: MemorySecretStore::new(),
                generations: Mutex::new(HashMap::new()),
                writes: Mutex::new(HashMap::new()),
                keyring,
                keyring_off: AtomicBool::new(false),
                off_notice: Mutex::new(None),
            }),
        }
    }

    /// The password for `conn_id`: from memory, else from the keyring (and
    /// then kept in memory). `Ok(None)` when neither has one, or when the
    /// keyring was switched off earlier. A failed keyring call is reported
    /// once and switches the keyring off. A password the
    /// keyring returns after a [`Secrets::forget`] of the same id is
    /// dropped (`Ok(None)`).
    pub async fn lookup(&self, conn_id: &str) -> Result<Option<Secret>, SecretError> {
        if let Some(s) = self.inner.memory.lookup(conn_id) {
            return Ok(Some(s));
        }
        if self.keyring_unavailable() {
            return Ok(None);
        }
        let generation = self.generation(conn_id);
        let id = conn_id.to_owned();
        let found = self.keyring_call(move |k| k.get(&id)).await?;
        let Some(found) = found else {
            return Ok(None);
        };
        let gens = self.generations();
        if gens.get(conn_id).copied().unwrap_or(0) != generation {
            return Ok(None);
        }
        // A password stored or remembered meanwhile is newer: keep it.
        Ok(Some(self.inner.memory.insert_if_absent(conn_id, found)))
    }

    /// The password for `conn_id` from memory only; never asks the
    /// keyring (for `ask` connections). Never blocks.
    pub fn recall(&self, conn_id: &str) -> Option<Secret> {
        self.inner.memory.lookup(conn_id)
    }

    /// Keeps `s` in memory only (an `ask` password, or one the keyring
    /// could not take). Never blocks.
    pub fn remember(&self, conn_id: &str, s: Secret) {
        self.inner.memory.insert(conn_id, s);
    }

    /// Keeps `s` in memory at once and returns the future that saves it in
    /// the keyring (spawn it; the memory part needs no await). On error the
    /// password still stays in memory for this process; with the keyring
    /// switched off this reports [`SecretError::Unavailable`]. When the id
    /// is forgotten before the write, nothing is written; when that happens
    /// during the write, the entry is deleted again. Stores of one id write
    /// one at a time, and a store overtaken by a newer one of the same id
    /// writes nothing: the keyring ends with the newest password.
    pub fn store(
        &self,
        conn_id: &str,
        s: Secret,
    ) -> impl Future<Output = Result<(), SecretError>> + Send + 'static {
        let copy = s.duplicate();
        let generation = {
            let gens = self.generations();
            self.inner.memory.insert(conn_id, s);
            gens.get(conn_id).copied().unwrap_or(0)
        };
        let (seq, lock) = {
            let mut writes = self.writes();
            let slot = writes.entry(conn_id.to_owned()).or_default();
            slot.last += 1;
            (slot.last, slot.lock.clone())
        };
        let this = self.clone();
        let id = conn_id.to_owned();
        async move {
            let _turn = lock.lock_owned().await;
            if this.last_write(&id) != seq || this.generation(&id) != generation {
                // A newer store (already in memory) writes, or the password
                // was forgotten.
                return Ok(());
            }
            if this.keyring_unavailable() {
                return Err(SecretError::Unavailable(
                    "switched off after an earlier failure".into(),
                ));
            }
            let key = id.clone();
            let result = this.keyring_call(move |k| k.set(&key, &copy)).await;
            if this.generation(&id) != generation {
                // Forgotten while writing: the delete may have run first.
                let key = id.clone();
                let _ = this.keyring_call(move |k| k.delete(&key)).await;
                return Ok(());
            }
            result
        }
    }

    /// Drops the password from memory at once and returns the future that
    /// deletes it from the keyring (keyring errors are ignored). Lookups
    /// and stores of `conn_id` still running never bring it back.
    pub fn forget(&self, conn_id: &str) -> impl Future<Output = ()> + Send + 'static {
        self.forget_in_memory(conn_id);
        let this = self.clone();
        let id = conn_id.to_owned();
        async move {
            if this.keyring_unavailable() {
                return;
            }
            let _ = this.keyring_call(move |k| k.delete(&id)).await;
        }
    }

    /// Drops the password from memory only (connections whose password is
    /// never in the keyring). Like [`Secrets::forget`], lookups and stores
    /// still running never bring it back. Never blocks.
    pub fn forget_in_memory(&self, conn_id: &str) {
        let mut gens = self.generations();
        *gens.entry(conn_id.to_owned()).or_insert(0) += 1;
        self.inner.memory.remove(conn_id);
    }

    fn generations(&self) -> MutexGuard<'_, HashMap<String, u64>> {
        // A plain counter map: valid after any panic.
        self.inner
            .generations
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// How many times the password of `conn_id` was forgotten. A caller
    /// holding on to a password can compare it later to learn that the
    /// password was forgotten meanwhile.
    pub fn generation(&self, conn_id: &str) -> u64 {
        self.generations().get(conn_id).copied().unwrap_or(0)
    }

    fn writes(&self) -> MutexGuard<'_, HashMap<String, WriteSlot>> {
        // Counters and lock handles: valid after any panic.
        self.inner.writes.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Sequence number of the last `store` of `conn_id`.
    fn last_write(&self, conn_id: &str) -> u64 {
        self.writes().get(conn_id).map_or(0, |w| w.last)
    }

    /// Whether the keyring was switched off (a call failed or timed out).
    pub fn keyring_unavailable(&self) -> bool {
        self.inner.keyring_off.load(Ordering::Relaxed)
    }

    /// The error that switched the keyring off, returned once (the first
    /// call after it happened); `None` before and afterwards. The UI uses it
    /// to warn a single time that passwords live in memory only.
    pub fn take_unavailable_notice(&self) -> Option<SecretError> {
        self.inner
            .off_notice
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }

    /// Runs `call` against the keyring in the blocking pool, bounded by
    /// [`KEYRING_TIMEOUT`]. A call that times out keeps running in the
    /// background; its result is dropped. Any failure (the design treats
    /// every keyring error as "unavailable") switches the keyring off.
    async fn keyring_call<T: Send + 'static>(
        &self,
        call: impl FnOnce(&dyn SecretStore) -> Result<T, SecretError> + Send + 'static,
    ) -> Result<T, SecretError> {
        let keyring = self.inner.keyring.clone();
        let task = tokio::task::spawn_blocking(move || call(keyring.as_ref()));
        let result = match tokio::time::timeout(KEYRING_TIMEOUT, task).await {
            Ok(Ok(result)) => result,
            // A panic message could quote anything; keep it out.
            Ok(Err(_)) => Err(SecretError::Backend("keyring call panicked".into())),
            Err(_) => Err(SecretError::Timeout),
        };
        if let Err(e) = &result {
            if !self.inner.keyring_off.swap(true, Ordering::Relaxed) {
                *self
                    .inner
                    .off_notice
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some(e.clone());
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{mpsc, Mutex};
    use std::time::Duration;

    /// A keyring double: a map, a call counter and an optional gate that
    /// blocks `get` until the test releases it.
    #[derive(Default)]
    struct FakeKeyring {
        map: Mutex<HashMap<String, String>>,
        calls: AtomicUsize,
        gate: Option<Mutex<mpsc::Receiver<()>>>,
        /// Like `gate`, for `set`.
        set_gate: Option<Mutex<mpsc::Receiver<()>>>,
        /// When set, `set_gate` only holds writes of this password.
        gate_only: Option<String>,
    }

    impl FakeKeyring {
        fn with(id: &str, password: &str) -> Self {
            let fake = FakeKeyring::default();
            fake.map
                .lock()
                .unwrap()
                .insert(id.to_owned(), password.to_owned());
            fake
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    impl SecretStore for FakeKeyring {
        fn get(&self, conn_id: &str) -> Result<Option<Secret>, SecretError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if let Some(gate) = &self.gate {
                // Stands in for a keyring that hangs (locked, waiting for
                // an unlock prompt): blocks until the test lets it go.
                let _ = gate.lock().unwrap().recv();
            }
            Ok(self
                .map
                .lock()
                .unwrap()
                .get(conn_id)
                .cloned()
                .map(Secret::new))
        }

        fn set(&self, conn_id: &str, s: &Secret) -> Result<(), SecretError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let gated = self.gate_only.as_deref().is_none_or(|p| p == s.expose());
            if let (Some(gate), true) = (&self.set_gate, gated) {
                let _ = gate.lock().unwrap().recv();
            }
            self.map
                .lock()
                .unwrap()
                .insert(conn_id.to_owned(), s.expose().to_owned());
            Ok(())
        }

        fn delete(&self, conn_id: &str) -> Result<(), SecretError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.map.lock().unwrap().remove(conn_id);
            Ok(())
        }
    }

    /// A keyring whose every call reports `Unavailable`.
    struct DeadKeyring(AtomicUsize);

    impl SecretStore for DeadKeyring {
        fn get(&self, _: &str) -> Result<Option<Secret>, SecretError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(SecretError::Unavailable("no secret service".into()))
        }
        fn set(&self, _: &str, _: &Secret) -> Result<(), SecretError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(SecretError::Unavailable("no secret service".into()))
        }
        fn delete(&self, _: &str) -> Result<(), SecretError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(SecretError::Unavailable("no secret service".into()))
        }
    }

    fn exposed(r: Result<Option<Secret>, SecretError>) -> Option<String> {
        r.unwrap().map(|s| s.expose().to_owned())
    }

    #[test]
    fn secret_never_prints() {
        let s = Secret::new("hunter2".into());
        let shown = format!("{:?} {} {:#?}", s, s, Some(&s));
        assert!(!shown.contains("hunter2"), "{shown}");
        assert!(shown.contains("***"), "{shown}");
        assert_eq!(s.expose(), "hunter2");
    }

    #[test]
    fn secret_zeroizes() {
        let mut s = Secret::new("hunter2".into());
        s.zeroize();
        assert_eq!(s.expose(), "");
    }

    #[test]
    fn memory_store_get_set_delete() {
        let m = MemorySecretStore::new();
        assert!(m.get("a").unwrap().is_none());
        m.set("a", &Secret::new("x".into())).unwrap();
        assert_eq!(exposed(m.get("a")).as_deref(), Some("x"));
        m.delete("a").unwrap();
        m.delete("a").unwrap();
        assert!(m.get("a").unwrap().is_none());
    }

    #[tokio::test]
    async fn lookup_order_and_cache() {
        let fake = Arc::new(FakeKeyring::with("a", "k"));
        let secrets = Secrets::new(fake.clone());
        secrets.remember("b", Secret::new("m".into()));

        assert_eq!(exposed(secrets.lookup("a").await).as_deref(), Some("k"));
        assert_eq!(fake.calls(), 1);
        assert_eq!(exposed(secrets.lookup("a").await).as_deref(), Some("k"));
        assert_eq!(fake.calls(), 1, "the keyring answer is kept in memory");
        assert_eq!(exposed(secrets.lookup("b").await).as_deref(), Some("m"));
        assert_eq!(fake.calls(), 1, "memory wins over the keyring");
        assert!(!secrets.keyring_unavailable());
    }

    #[tokio::test]
    async fn store_and_forget_reach_both_layers() {
        let fake = Arc::new(FakeKeyring::default());
        let secrets = Secrets::new(fake.clone());
        secrets.store("a", Secret::new("p".into())).await.unwrap();
        assert_eq!(
            fake.map.lock().unwrap().get("a").map(String::as_str),
            Some("p")
        );
        assert_eq!(exposed(secrets.lookup("a").await).as_deref(), Some("p"));
        assert_eq!(fake.calls(), 1, "store also fills the memory layer");

        secrets.forget("a").await;
        assert!(fake.map.lock().unwrap().get("a").is_none());
        assert_eq!(secrets.lookup("a").await.unwrap().map(|_| ()), None);

        // `remember` never touches the keyring.
        let before = fake.calls();
        secrets.remember("c", Secret::new("q".into()));
        assert_eq!(fake.calls(), before);
        assert!(fake.map.lock().unwrap().get("c").is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn keyring_timeout_falls_back() {
        assert_eq!(KEYRING_TIMEOUT, Duration::from_secs(5));
        let (release, gate) = mpsc::channel();
        let fake = Arc::new(FakeKeyring {
            gate: Some(Mutex::new(gate)),
            ..FakeKeyring::with("a", "k")
        });
        let secrets = Secrets::new(fake.clone());
        let start = tokio::time::Instant::now();
        let pending = tokio::spawn({
            let secrets = secrets.clone();
            async move { secrets.lookup("a").await }
        });
        // Wait (without moving the paused clock) until the keyring call is
        // stuck inside the blocking pool, so the timeout is armed.
        while fake.calls() == 0 {
            tokio::task::yield_now().await;
        }
        // `spawn_blocking` keeps the paused clock from auto-advancing, so
        // time only moves when the test says so.
        tokio::time::advance(Duration::from_millis(4_900)).await;
        assert!(!pending.is_finished(), "gave up before 5 s");
        tokio::time::advance(Duration::from_millis(100)).await;
        let result = pending.await.unwrap();
        assert!(matches!(result, Err(SecretError::Timeout)), "{result:?}");
        assert_eq!(start.elapsed(), Duration::from_secs(5));

        assert!(secrets.keyring_unavailable());
        assert_eq!(secrets.lookup("b").await.unwrap().map(|_| ()), None);
        assert_eq!(fake.calls(), 1, "a timed-out keyring is not asked again");
        // Memory keeps working.
        secrets.remember("b", Secret::new("m".into()));
        assert_eq!(exposed(secrets.lookup("b").await).as_deref(), Some("m"));
        // Let the stuck blocking call finish so the runtime can shut down.
        release.send(()).unwrap();
    }

    #[tokio::test]
    async fn unavailable_keyring_is_not_asked_again() {
        let dead = Arc::new(DeadKeyring(AtomicUsize::new(0)));
        let secrets = Secrets::new(dead.clone());
        assert!(matches!(
            secrets.lookup("a").await,
            Err(SecretError::Unavailable(_))
        ));
        assert!(secrets.keyring_unavailable());
        assert_eq!(dead.0.load(Ordering::SeqCst), 1);
        assert_eq!(secrets.lookup("a").await.unwrap().map(|_| ()), None);
        // Store keeps the password in memory and reports that it could not
        // reach the keyring; forget ignores the keyring.
        assert!(matches!(
            secrets.store("a", Secret::new("p".into())).await,
            Err(SecretError::Unavailable(_))
        ));
        assert_eq!(exposed(secrets.lookup("a").await).as_deref(), Some("p"));
        secrets.forget("a").await;
        assert_eq!(secrets.lookup("a").await.unwrap().map(|_| ()), None);
        assert_eq!(dead.0.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn secret_push_and_pop() {
        let mut s = Secret::new(String::new());
        assert!(s.is_empty());
        for c in "pásswörd-longer-than-thirty-two-bytes".chars() {
            s.push(c);
        }
        assert_eq!(s.expose(), "pásswörd-longer-than-thirty-two-bytes");
        assert_eq!(s.char_count(), 37);
        s.pop();
        s.pop();
        assert_eq!(s.expose(), "pásswörd-longer-than-thirty-two-byt");
        let mut t = Secret::new("ö".into());
        t.pop();
        t.pop();
        assert!(t.is_empty());
    }

    #[tokio::test]
    async fn recall_never_asks_the_keyring() {
        let fake = Arc::new(FakeKeyring::with("a", "k"));
        let secrets = Secrets::new(fake.clone());
        assert!(secrets.recall("a").is_none());
        secrets.remember("a", Secret::new("m".into()));
        assert_eq!(
            secrets
                .recall("a")
                .map(|s| s.expose().to_owned())
                .as_deref(),
            Some("m")
        );
        assert_eq!(fake.calls(), 0);
    }

    #[tokio::test]
    async fn forget_wins_over_a_slow_lookup() {
        let (release, gate) = mpsc::channel();
        let fake = Arc::new(FakeKeyring {
            gate: Some(Mutex::new(gate)),
            ..FakeKeyring::with("a", "k")
        });
        let secrets = Secrets::new(fake.clone());
        let pending = tokio::spawn({
            let secrets = secrets.clone();
            async move { secrets.lookup("a").await }
        });
        while fake.calls() == 0 {
            tokio::task::yield_now().await;
        }
        // Deleted while the keyring is still answering.
        let forget = secrets.forget("a");
        release.send(()).unwrap();
        let found = pending.await.unwrap().unwrap();
        assert!(found.is_none(), "a forgotten password is not handed out");
        forget.await;
        assert!(secrets.recall("a").is_none(), "nor kept in memory");
        assert!(fake.map.lock().unwrap().get("a").is_none());
    }

    #[tokio::test]
    async fn forget_wins_over_a_slow_store() {
        let (release, gate) = mpsc::channel();
        let fake = Arc::new(FakeKeyring {
            set_gate: Some(Mutex::new(gate)),
            ..FakeKeyring::default()
        });
        let secrets = Secrets::new(fake.clone());
        let pending = tokio::spawn(secrets.store("a", Secret::new("p".into())));
        while fake.calls() == 0 {
            tokio::task::yield_now().await;
        }
        // The delete runs (and finds nothing) before the write lands.
        secrets.forget("a").await;
        release.send(()).unwrap();
        pending.await.unwrap().unwrap();
        assert!(
            fake.map.lock().unwrap().get("a").is_none(),
            "the late write was deleted again"
        );
        assert!(secrets.recall("a").is_none());

        // A store that starts after the forget is kept.
        let (release, gate) = mpsc::channel();
        let fake = Arc::new(FakeKeyring {
            set_gate: Some(Mutex::new(gate)),
            ..FakeKeyring::default()
        });
        let secrets = Secrets::new(fake.clone());
        let forget = secrets.forget("a");
        let store = secrets.store("a", Secret::new("q".into()));
        release.send(()).unwrap();
        forget.await;
        store.await.unwrap();
        assert_eq!(
            fake.map.lock().unwrap().get("a").map(String::as_str),
            Some("q")
        );
        assert_eq!(
            secrets
                .recall("a")
                .map(|s| s.expose().to_owned())
                .as_deref(),
            Some("q")
        );
    }

    #[tokio::test]
    async fn store_not_started_before_forget_writes_nothing() {
        let fake = Arc::new(FakeKeyring::default());
        let secrets = Secrets::new(fake.clone());
        let store = secrets.store("a", Secret::new("p".into()));
        secrets.forget("a").await;
        store.await.unwrap();
        assert!(fake.map.lock().unwrap().get("a").is_none());
        assert!(secrets.recall("a").is_none());
    }

    #[tokio::test]
    async fn lookup_keeps_a_newer_password_in_memory() {
        let (release, gate) = mpsc::channel();
        let fake = Arc::new(FakeKeyring {
            gate: Some(Mutex::new(gate)),
            ..FakeKeyring::with("a", "old")
        });
        let secrets = Secrets::new(fake.clone());
        let pending = tokio::spawn({
            let secrets = secrets.clone();
            async move { secrets.lookup("a").await }
        });
        while fake.calls() == 0 {
            tokio::task::yield_now().await;
        }
        secrets.remember("a", Secret::new("new".into()));
        release.send(()).unwrap();
        assert_eq!(exposed(pending.await.unwrap()).as_deref(), Some("new"));
        assert_eq!(
            secrets
                .recall("a")
                .map(|s| s.expose().to_owned())
                .as_deref(),
            Some("new")
        );
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn keyring_errors_never_carry_the_secret() {
        use keyring_core::Error as K;
        let e = keyring_error(K::BadEncoding(b"hunter2".to_vec()));
        assert!(matches!(e, SecretError::Backend(_)));
        assert!(!format!("{e} {e:?}").contains("hunter2"));
        let e = keyring_error(K::BadDataFormat(
            b"hunter2".to_vec(),
            Box::new(std::io::Error::other("bad")),
        ));
        assert!(!format!("{e} {e:?}").contains("hunter2"));
        assert!(matches!(
            keyring_error(K::NoStorageAccess(Box::new(std::io::Error::other(
                "locked"
            )))),
            SecretError::Unavailable(_)
        ));
        assert!(matches!(
            keyring_error(K::NoDefaultStore),
            SecretError::Unavailable(_)
        ));
        assert!(matches!(
            keyring_error(K::PlatformFailure(Box::new(std::io::Error::other("x")))),
            SecretError::Backend(_)
        ));
    }

    /// A keyring whose every call fails with a backend error.
    struct BrokenKeyring(AtomicUsize);

    impl SecretStore for BrokenKeyring {
        fn get(&self, _: &str) -> Result<Option<Secret>, SecretError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(SecretError::Backend("dbus said no".into()))
        }
        fn set(&self, _: &str, _: &Secret) -> Result<(), SecretError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(SecretError::Backend("dbus said no".into()))
        }
        fn delete(&self, _: &str) -> Result<(), SecretError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(SecretError::Backend("dbus said no".into()))
        }
    }

    #[tokio::test]
    async fn backend_error_switches_the_keyring_off() {
        let broken = Arc::new(BrokenKeyring(AtomicUsize::new(0)));
        let secrets = Secrets::new(broken.clone());
        assert!(secrets.take_unavailable_notice().is_none());
        assert!(matches!(
            secrets.lookup("a").await,
            Err(SecretError::Backend(_))
        ));
        assert!(secrets.keyring_unavailable());
        // Reported once, with the error that switched it off.
        assert!(matches!(
            secrets.take_unavailable_notice(),
            Some(SecretError::Backend(_))
        ));
        assert!(secrets.take_unavailable_notice().is_none());
        // Never asked again.
        assert_eq!(secrets.lookup("a").await.unwrap().map(|_| ()), None);
        assert!(matches!(
            secrets.store("a", Secret::new("p".into())).await,
            Err(SecretError::Unavailable(_))
        ));
        secrets.forget("b").await;
        assert_eq!(broken.0.load(Ordering::SeqCst), 1);
        assert!(secrets.take_unavailable_notice().is_none());
    }

    #[tokio::test]
    async fn an_older_store_never_overwrites_a_newer_one() {
        let (release, gate) = mpsc::channel();
        let fake = Arc::new(FakeKeyring {
            set_gate: Some(Mutex::new(gate)),
            gate_only: Some("old".into()),
            ..FakeKeyring::default()
        });
        let secrets = Secrets::new(fake.clone());
        // The first write hangs inside the keyring...
        let old = tokio::spawn(secrets.store("a", Secret::new("old".into())));
        while fake.calls() == 0 {
            tokio::task::yield_now().await;
        }
        // ...while a newer password is stored.
        let new = tokio::spawn(secrets.store("a", Secret::new("new".into())));
        tokio::time::sleep(Duration::from_millis(50)).await;
        release.send(()).unwrap();
        old.await.unwrap().unwrap();
        new.await.unwrap().unwrap();
        assert_eq!(
            fake.map.lock().unwrap().get("a").map(String::as_str),
            Some("new")
        );
        assert_eq!(
            secrets
                .recall("a")
                .map(|s| s.expose().to_owned())
                .as_deref(),
            Some("new")
        );

        // A store overtaken before its turn writes nothing at all.
        let fake = Arc::new(FakeKeyring::default());
        let secrets = Secrets::new(fake.clone());
        let first = secrets.store("a", Secret::new("one".into()));
        let second = secrets.store("a", Secret::new("two".into()));
        second.await.unwrap();
        first.await.unwrap();
        assert_eq!(
            fake.map.lock().unwrap().get("a").map(String::as_str),
            Some("two")
        );
        assert_eq!(fake.calls(), 1, "the overtaken store skipped its write");
    }

    #[test]
    fn secret_errors_have_interface_text() {
        crate::i18n::init(crate::i18n::Locale::PtBr);
        use crate::i18n::{tr, Msg};
        let cases = [
            (SecretError::Unavailable("x".into()), Msg::SecretUnavailable),
            (SecretError::Timeout, Msg::SecretTimeout),
            (SecretError::Backend("x".into()), Msg::SecretBackend),
        ];
        for (e, m) in cases {
            assert_eq!(e.msg(), m);
            assert_eq!(e.localized(), tr(m));
        }
    }
}
