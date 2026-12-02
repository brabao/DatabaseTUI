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
//! A connection may also have SSH secrets (the tunnel's password and its
//! key's passphrase). Each is bound to an owner (`user@host:port` of the
//! SSH server, or the key's canonical path) and only handed out for that
//! owner. In the keyring they live next to the database password, under the
//! users `{conn_id}:ssh-password` and `{conn_id}:ssh-passphrase`, as the
//! text `dbtui-ssh-v1\n{owner}\n{secret}`.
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

/// The keyring service name; the keyring user is the connection id (and
/// `{conn_id}:ssh-password` or `{conn_id}:ssh-passphrase` for the SSH
/// secrets).
pub const KEYRING_SERVICE: &str = "databasetui";

/// First line of an SSH secret's keyring value.
const SSH_VALUE_TAG: &str = "dbtui-ssh-v1";

/// Which SSH secret of a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SshSecretKind {
    /// The SSH server's password (owner: `user@host:port`).
    Password,
    /// The private key's passphrase (owner: the key's canonical path).
    Passphrase,
}

impl SshSecretKind {
    /// The keyring user holding this secret of connection `conn_id`.
    fn keyring_user(self, conn_id: &str) -> String {
        match self {
            SshSecretKind::Password => format!("{conn_id}:ssh-password"),
            SshSecretKind::Passphrase => format!("{conn_id}:ssh-passphrase"),
        }
    }
}

/// The keyring value of an SSH secret: `dbtui-ssh-v1\n{owner}\n{secret}`,
/// built in one buffer of the final size so no partial copy is left behind.
fn ssh_value(owner: &str, s: &Secret) -> Secret {
    let mut text = String::with_capacity(SSH_VALUE_TAG.len() + owner.len() + s.expose().len() + 2);
    text.push_str(SSH_VALUE_TAG);
    text.push('\n');
    text.push_str(owner);
    text.push('\n');
    text.push_str(s.expose());
    Secret::new(text)
}

/// The secret in an SSH keyring value when it belongs to `owner`; `None`
/// when the owner differs or the value does not follow the format.
fn ssh_secret_for(value: &Secret, owner: &str) -> Option<Secret> {
    let rest = value
        .expose()
        .strip_prefix(SSH_VALUE_TAG)?
        .strip_prefix('\n')?;
    let (stored_owner, secret) = rest.split_once('\n')?;
    (stored_owner == owner).then(|| Secret::new(secret.to_owned()))
}

/// Which secrets of a connection a forget drops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scope {
    /// The database password and the SSH secrets.
    All,
    /// The database password only.
    Database,
    /// The SSH secrets only.
    Ssh,
}

impl Scope {
    /// The keyring users of connection `conn_id` in this scope.
    fn keyring_users(self, conn_id: &str) -> Vec<String> {
        let ssh =
            [SshSecretKind::Password, SshSecretKind::Passphrase].map(|k| k.keyring_user(conn_id));
        match self {
            Scope::All => std::iter::once(conn_id.to_owned()).chain(ssh).collect(),
            Scope::Database => vec![conn_id.to_owned()],
            Scope::Ssh => ssh.to_vec(),
        }
    }
}

/// Where an SSH secret is kept in memory.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct SshKey {
    conn_id: String,
    kind: SshSecretKind,
    owner: String,
}

/// An SSH secret kept in memory.
struct SshEntry {
    secret: Secret,
    /// The keyring record of its kind holds this very value (read from
    /// there, or handed to [`Secrets::ssh_store`]).
    in_keyring: bool,
}

impl SshEntry {
    fn found(&self) -> SshFound {
        SshFound {
            secret: self.secret.duplicate(),
            in_keyring: self.in_keyring,
        }
    }
}

/// A stored SSH secret, as [`Secrets::ssh_find`] returns it.
#[derive(Debug)]
pub struct SshFound {
    /// The secret.
    pub secret: Secret,
    /// Whether the keyring holds it (read from there, or stored there by
    /// [`Secrets::ssh_store`]); `false` for a secret only remembered in
    /// memory ([`Secrets::ssh_remember`]), which a caller that keeps
    /// secrets in the keyring still has to store.
    pub in_keyring: bool,
}

/// An SSH secret a scratch store kept for itself (see
/// [`Secrets::scratch`] and [`Secrets::ssh_kept`]): typed during a trial
/// run, or first used then. `Debug` never shows the secret.
pub struct SshKept {
    /// Which secret.
    pub kind: SshSecretKind,
    /// Its owner (`user@host:port`, or the key's canonical path).
    pub owner: String,
    /// The secret.
    pub secret: Secret,
    /// Whether it went to the scratch store's keyring: the trial verified
    /// it on the last hop of a connection that keeps its SSH secrets in
    /// the keyring, where the real store keeps it too.
    pub in_keyring: bool,
}

impl Clone for SshKept {
    fn clone(&self) -> Self {
        SshKept {
            kind: self.kind,
            owner: self.owner.clone(),
            // An explicit copy: `Secret` has no `Clone` on purpose.
            secret: self.secret.duplicate(),
            in_keyring: self.in_keyring,
        }
    }
}

impl PartialEq for SshKept {
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind
            && self.owner == other.owner
            && self.secret.expose() == other.secret.expose()
            && self.in_keyring == other.in_keyring
    }
}

impl Eq for SshKept {}

impl fmt::Debug for SshKept {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SshKept")
            .field("kind", &self.kind)
            .field("owner", &self.owner)
            .field("in_keyring", &self.in_keyring)
            .finish_non_exhaustive()
    }
}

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

/// A password store keyed by keyring user: the connection id for the
/// database password, `{conn_id}:ssh-password` and
/// `{conn_id}:ssh-passphrase` for the SSH secrets (see [`Secrets`]). Calls
/// may block (the OS keyring does I/O), so they are only made from
/// `spawn_blocking`.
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
/// elsewhere. Entries use the service [`KEYRING_SERVICE`] and the keyring
/// user given (see [`SecretStore`]). Creating one does no I/O: the backend
/// connects on first use.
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
    /// The store a scratch one reads SSH secrets from (see
    /// [`Secrets::scratch`]); never written through it.
    parent: Option<Secrets>,
    memory: MemorySecretStore,
    /// SSH secrets kept in memory, by connection, kind and owner (the
    /// intermediate hops of a `ProxyJump` are only ever here).
    ssh_memory: Mutex<HashMap<SshKey, SshEntry>>,
    /// Bumped by every forget of a connection id (of any of its secrets,
    /// database or SSH). A lookup or store that started before a forget
    /// sees a newer generation and does not bring the secret back (in
    /// memory or in the keyring). Locked before `memory` and `ssh_memory`
    /// whenever both are held.
    generations: Mutex<HashMap<String, u64>>,
    /// Per keyring user (see [`KEYRING_SERVICE`]): the sequence number of
    /// the last store and the lock its keyring write takes. Writes of one
    /// user run one at a time and a store that is no longer the last one
    /// skips its write, so an older secret never overwrites (or deletes) a
    /// newer one.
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
        Secrets::with_parent(keyring, None)
    }

    /// A store for a trial run ("Test connection"): it writes only to
    /// itself (memory, and a keyring stand-in in memory), and when it has
    /// no SSH secret of its own for a lookup it reads this store's (memory,
    /// then the keyring, as [`Secrets::ssh_find`] does). Database passwords
    /// are never read through: the trial puts the one it uses in.
    pub fn scratch(&self) -> Secrets {
        Secrets::with_parent(Arc::new(MemorySecretStore::new()), Some(self.clone()))
    }

    fn with_parent(keyring: Arc<dyn SecretStore>, parent: Option<Secrets>) -> Secrets {
        Secrets {
            inner: Arc::new(Inner {
                parent,
                memory: MemorySecretStore::new(),
                ssh_memory: Mutex::new(HashMap::new()),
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
    /// during the write, the entry is deleted again (even when the write
    /// lands after its timeout). Stores of one id write one at a time, and
    /// a store overtaken by a newer one of the same id writes nothing: the
    /// keyring ends with the newest password.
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
        self.write_keyring(conn_id, conn_id.to_owned(), copy, generation)
    }

    /// The SSH secret `kind` of connection `conn_id` for `owner`: from
    /// memory, else from the keyring when the entry there belongs to
    /// `owner` (then kept in memory). `Ok(None)` when neither has one for
    /// that owner, when the keyring value does not follow the format, or
    /// when the keyring was switched off earlier. Keyring failures and
    /// forgets behave as in [`Secrets::lookup`].
    pub async fn ssh_lookup(
        &self,
        conn_id: &str,
        kind: SshSecretKind,
        owner: &str,
    ) -> Result<Option<Secret>, SecretError> {
        Ok(self
            .ssh_find(conn_id, kind, owner)
            .await?
            .map(|found| found.secret))
    }

    /// Like [`Secrets::ssh_lookup`], telling also whether the keyring
    /// holds the secret ([`SshFound::in_keyring`]). A scratch store
    /// ([`Secrets::scratch`]) looks in its own memory, then in the store it
    /// reads from, then in its own keyring stand-in.
    pub async fn ssh_find(
        &self,
        conn_id: &str,
        kind: SshSecretKind,
        owner: &str,
    ) -> Result<Option<SshFound>, SecretError> {
        let key = SshKey {
            conn_id: conn_id.to_owned(),
            kind,
            owner: owner.to_owned(),
        };
        if let Some(found) = self.ssh_memory().get(&key).map(SshEntry::found) {
            return Ok(Some(found));
        }
        if let Some(parent) = &self.inner.parent {
            // Boxed: the parent is a `Secrets` too.
            let found = Box::pin(parent.ssh_find(conn_id, kind, owner)).await?;
            if found.is_some() {
                return Ok(found);
            }
        }
        if self.keyring_unavailable() {
            return Ok(None);
        }
        let generation = self.generation(conn_id);
        let user = kind.keyring_user(conn_id);
        let found = self.keyring_call(move |k| k.get(&user)).await?;
        let Some(secret) = found.and_then(|v| ssh_secret_for(&v, owner)) else {
            return Ok(None);
        };
        let gens = self.generations();
        if gens.get(conn_id).copied().unwrap_or(0) != generation {
            return Ok(None);
        }
        // A secret stored or remembered meanwhile is newer: keep it.
        let kept = self
            .ssh_memory()
            .entry(key)
            .or_insert(SshEntry {
                secret,
                in_keyring: true,
            })
            .found();
        Ok(Some(kept))
    }

    /// The SSH secret `kind` of `conn_id` for `owner` from memory only
    /// (for a scratch store, its own, else the one it reads from); never
    /// asks the keyring (for `ask` connections). Never blocks.
    pub fn ssh_recall(&self, conn_id: &str, kind: SshSecretKind, owner: &str) -> Option<Secret> {
        let key = SshKey {
            conn_id: conn_id.to_owned(),
            kind,
            owner: owner.to_owned(),
        };
        let own = self.ssh_memory().get(&key).map(|e| e.secret.duplicate());
        own.or_else(|| {
            self.inner
                .parent
                .as_ref()
                .and_then(|p| p.ssh_recall(conn_id, kind, owner))
        })
    }

    /// The SSH secrets of `conn_id` this store holds itself, sorted by kind
    /// and owner: for a scratch store ([`Secrets::scratch`]), those its
    /// trial run typed or first used. A secret the store it reads from
    /// already holds in memory with the same value is left out.
    pub fn ssh_kept(&self, conn_id: &str) -> Vec<SshKept> {
        let own: Vec<SshKept> = self
            .ssh_memory()
            .iter()
            .filter(|(k, _)| k.conn_id == conn_id)
            .map(|(k, e)| SshKept {
                kind: k.kind,
                owner: k.owner.clone(),
                secret: e.secret.duplicate(),
                in_keyring: e.in_keyring,
            })
            .collect();
        let mut kept: Vec<SshKept> = own
            .into_iter()
            .filter(|s| {
                let known = self.inner.parent.as_ref().and_then(|p| {
                    p.ssh_memory()
                        .get(&SshKey {
                            conn_id: conn_id.to_owned(),
                            kind: s.kind,
                            owner: s.owner.clone(),
                        })
                        .map(|e| e.secret.expose() == s.secret.expose())
                });
                known != Some(true)
            })
            .collect();
        kept.sort_by(|a, b| (a.kind as u8, &a.owner).cmp(&(b.kind as u8, &b.owner)));
        kept
    }

    /// Keeps the SSH secret `kind` of `conn_id` for `owner` in memory only
    /// (an `ask` secret, an intermediate hop, or one not verified yet).
    /// Remembering the value the keyring already holds keeps it marked as
    /// such ([`SshFound::in_keyring`]). Never blocks.
    pub fn ssh_remember(&self, conn_id: &str, kind: SshSecretKind, owner: &str, s: Secret) {
        let key = SshKey {
            conn_id: conn_id.to_owned(),
            kind,
            owner: owner.to_owned(),
        };
        let mut memory = self.ssh_memory();
        let in_keyring = memory
            .get(&key)
            .is_some_and(|e| e.in_keyring && e.secret.expose() == s.expose());
        memory.insert(
            key,
            SshEntry {
                secret: s,
                in_keyring,
            },
        );
    }

    /// Keeps the SSH secret `kind` of `conn_id` for `owner` in memory at
    /// once and returns the future that saves it, with its owner, in the
    /// keyring entry of that kind (replacing the one there). It behaves
    /// like [`Secrets::store`], sharing the connection's forgets. An owner
    /// containing a new line is never written: the secret stays in memory
    /// and the future does nothing.
    pub fn ssh_store(
        &self,
        conn_id: &str,
        kind: SshSecretKind,
        owner: &str,
        s: Secret,
    ) -> impl Future<Output = Result<(), SecretError>> + Send + 'static {
        self.ssh_store_at(conn_id, kind, owner, s, None)
    }

    /// [`Secrets::ssh_store`] for a secret obtained while the connection
    /// was at `generation` ([`Secrets::generation`], read when the work
    /// started): when the connection's secrets were forgotten since, the
    /// secret is dropped (in memory and in the keyring alike). `None`
    /// takes the generation now.
    pub fn ssh_store_at(
        &self,
        conn_id: &str,
        kind: SshSecretKind,
        owner: &str,
        s: Secret,
        started_at: Option<u64>,
    ) -> impl Future<Output = Result<(), SecretError>> + Send + 'static {
        let value = (!owner.contains('\n')).then(|| ssh_value(owner, &s));
        let write = {
            let gens = self.generations();
            let current = gens.get(conn_id).copied().unwrap_or(0);
            if started_at.is_some_and(|g| g != current) {
                // Forgotten since the work started: nothing is kept.
                None
            } else {
                let mut memory = self.ssh_memory();
                // The keyring keeps one record per kind: the other owners'
                // secrets are no longer there.
                for (k, e) in memory.iter_mut() {
                    if k.conn_id == conn_id && k.kind == kind {
                        e.in_keyring = false;
                    }
                }
                memory.insert(
                    SshKey {
                        conn_id: conn_id.to_owned(),
                        kind,
                        owner: owner.to_owned(),
                    },
                    SshEntry {
                        secret: s,
                        in_keyring: value.is_some() && !self.keyring_unavailable(),
                    },
                );
                value.map(|v| self.write_keyring(conn_id, kind.keyring_user(conn_id), v, current))
            }
        };
        async move {
            match write {
                Some(write) => write.await,
                None => Ok(()),
            }
        }
    }

    /// Writes `value` to the keyring as `user` (an entry of connection
    /// `conn_id`), unless a newer store of `user` came after it or the
    /// connection was forgotten since `generation`. The generation is
    /// checked again inside the keyring call, right before and right after
    /// the write: a write that starts late writes nothing, and one that
    /// lands after a forget (even after its own timeout, when the keyring
    /// is already switched off and the forget sent no delete) is deleted
    /// again.
    fn write_keyring(
        &self,
        conn_id: &str,
        user: String,
        value: Secret,
        generation: u64,
    ) -> impl Future<Output = Result<(), SecretError>> + Send + 'static {
        let (seq, lock) = {
            let mut writes = self.writes();
            let slot = writes.entry(user.clone()).or_default();
            slot.last += 1;
            (slot.last, slot.lock.clone())
        };
        let this = self.clone();
        let id = conn_id.to_owned();
        async move {
            let _turn = lock.lock_owned().await;
            if this.last_write(&user) != seq || this.generation(&id) != generation {
                // A newer store (already in memory) writes, or the secret
                // was forgotten.
                return Ok(());
            }
            if this.keyring_unavailable() {
                return Err(SecretError::Unavailable(
                    "switched off after an earlier failure".into(),
                ));
            }
            let check = this.clone();
            let conn = id.clone();
            let result = this
                .keyring_call(move |k| {
                    if check.generation(&conn) != generation {
                        return Ok(());
                    }
                    let written = k.set(&user, &value);
                    if check.generation(&conn) != generation {
                        // Forgotten while writing: the forget's delete may
                        // have run first, or not at all.
                        let _ = k.delete(&user);
                    }
                    written
                })
                .await;
            if this.generation(&id) != generation {
                return Ok(());
            }
            result
        }
    }

    /// Drops every secret of the connection (its database password and
    /// its SSH secrets) from memory at once and returns the future that
    /// deletes them from the keyring (keyring errors are ignored). Lookups
    /// and stores of `conn_id` still running never bring them back.
    pub fn forget(&self, conn_id: &str) -> impl Future<Output = ()> + Send + 'static {
        self.forget_scope(conn_id, Scope::All)
    }

    /// Like [`Secrets::forget`], for the database password only.
    pub fn forget_password(&self, conn_id: &str) -> impl Future<Output = ()> + Send + 'static {
        self.forget_scope(conn_id, Scope::Database)
    }

    /// Like [`Secrets::forget`], for the SSH secrets only (both kinds,
    /// every owner).
    pub fn forget_ssh(&self, conn_id: &str) -> impl Future<Output = ()> + Send + 'static {
        self.forget_scope(conn_id, Scope::Ssh)
    }

    /// Drops the database password from memory only (connections whose
    /// password is never in the keyring). Like [`Secrets::forget`], lookups
    /// and stores still running never bring it back. Never blocks.
    pub fn forget_in_memory(&self, conn_id: &str) {
        self.forget_memory(conn_id, Scope::Database);
    }

    /// Like [`Secrets::forget_in_memory`], for the SSH secrets.
    pub fn forget_ssh_in_memory(&self, conn_id: &str) {
        self.forget_memory(conn_id, Scope::Ssh);
    }

    fn forget_scope(
        &self,
        conn_id: &str,
        scope: Scope,
    ) -> impl Future<Output = ()> + Send + 'static {
        self.forget_memory(conn_id, scope);
        let this = self.clone();
        let users = scope.keyring_users(conn_id);
        async move {
            if this.keyring_unavailable() {
                return;
            }
            let _ = this
                .keyring_call(move |k| users.iter().try_for_each(|u| k.delete(u)))
                .await;
        }
    }

    /// Bumps the generation of `conn_id` and drops its secrets in `scope`
    /// from memory.
    fn forget_memory(&self, conn_id: &str, scope: Scope) {
        let mut gens = self.generations();
        *gens.entry(conn_id.to_owned()).or_insert(0) += 1;
        if scope != Scope::Ssh {
            self.inner.memory.remove(conn_id);
        }
        if scope != Scope::Database {
            self.ssh_memory().retain(|k, _| k.conn_id != conn_id);
        }
    }

    fn ssh_memory(&self) -> MutexGuard<'_, HashMap<SshKey, SshEntry>> {
        // The map is valid after any panic (each operation is one call).
        self.inner
            .ssh_memory
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    fn generations(&self) -> MutexGuard<'_, HashMap<String, u64>> {
        // A plain counter map: valid after any panic.
        self.inner
            .generations
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// How many times secrets of `conn_id` (its database password or its
    /// SSH secrets) were forgotten. A caller holding on to a secret can
    /// compare it later to learn that it was forgotten meanwhile.
    pub fn generation(&self, conn_id: &str) -> u64 {
        self.generations().get(conn_id).copied().unwrap_or(0)
    }

    fn writes(&self) -> MutexGuard<'_, HashMap<String, WriteSlot>> {
        // Counters and lock handles: valid after any panic.
        self.inner.writes.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Sequence number of the last store of keyring user `user`.
    fn last_write(&self, user: &str) -> u64 {
        self.writes().get(user).map_or(0, |w| w.last)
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

    fn keyring_value(fake: &FakeKeyring, user: &str) -> Option<String> {
        fake.map.lock().unwrap().get(user).cloned()
    }

    #[tokio::test]
    async fn ssh_owner_must_match() {
        use SshSecretKind::{Passphrase, Password};
        let fake = Arc::new(FakeKeyring::default());
        let secrets = Secrets::new(fake.clone());
        secrets
            .ssh_store("c", Password, "u@a:22", Secret::new("x".into()))
            .await
            .unwrap();
        assert_eq!(
            keyring_value(&fake, "c:ssh-password").as_deref(),
            Some("dbtui-ssh-v1\nu@a:22\nx")
        );
        assert_eq!(
            exposed(secrets.ssh_lookup("c", Password, "u@b:22").await),
            None
        );
        assert_eq!(
            exposed(secrets.ssh_lookup("c", Password, "u@a:22").await).as_deref(),
            Some("x")
        );
        assert_eq!(
            exposed(secrets.ssh_lookup("c", Passphrase, "u@a:22").await),
            None
        );
        assert_eq!(
            exposed(secrets.lookup("c").await),
            None,
            "not a DB password"
        );

        // A new process reads the owner back from the keyring.
        let fresh = Secrets::new(fake.clone());
        assert_eq!(
            exposed(fresh.ssh_lookup("c", Password, "u@b:22").await),
            None
        );
        assert_eq!(
            exposed(fresh.ssh_lookup("c", Password, "u@a:22").await).as_deref(),
            Some("x")
        );

        // Values that do not follow the format are absent.
        for junk in ["lixo", "dbtui-ssh-v1\nu@a:22", "dbtui-ssh-v2\nu@a:22\nx"] {
            let secrets = Secrets::new(Arc::new(FakeKeyring::with("c:ssh-password", junk)));
            assert_eq!(
                exposed(secrets.ssh_lookup("c", Password, "u@a:22").await),
                None,
                "{junk:?}"
            );
            assert!(!secrets.keyring_unavailable());
        }

        // A secret may hold new lines; an owner never does.
        secrets
            .ssh_store("d", Passphrase, "/k/id", Secret::new("a\nb".into()))
            .await
            .unwrap();
        let fresh = Secrets::new(fake.clone());
        assert_eq!(
            exposed(fresh.ssh_lookup("d", Passphrase, "/k/id").await).as_deref(),
            Some("a\nb")
        );
        secrets
            .ssh_store("e", Password, "u@a\n:22", Secret::new("y".into()))
            .await
            .unwrap();
        assert_eq!(keyring_value(&fake, "e:ssh-password"), None);
        assert_eq!(
            exposed(secrets.ssh_lookup("e", Password, "u@a\n:22").await).as_deref(),
            Some("y"),
            "kept in memory only"
        );

        // `ssh_remember` never touches the keyring.
        let before = fake.calls();
        secrets.ssh_remember("f", Password, "u@h:22", Secret::new("z".into()));
        assert_eq!(fake.calls(), before);
        assert_eq!(
            exposed(secrets.ssh_lookup("f", Password, "u@h:22").await).as_deref(),
            Some("z")
        );
        assert_eq!(fake.calls(), before, "answered from memory");

        // `ssh_recall` reads memory only, by owner.
        let fresh = Secrets::new(fake.clone());
        assert!(fresh.ssh_recall("c", Password, "u@a:22").is_none());
        assert_eq!(fake.calls(), before, "the keyring was not asked");
        assert_eq!(
            secrets
                .ssh_recall("f", Password, "u@h:22")
                .as_ref()
                .map(Secret::expose),
            Some("z")
        );
        assert!(secrets.ssh_recall("f", Password, "u@g:22").is_none());
    }

    #[tokio::test]
    async fn scratch_reads_ssh_secrets_through_and_writes_only_itself() {
        use SshSecretKind::{Passphrase, Password};
        let fake = Arc::new(FakeKeyring::default());
        let real = Secrets::new(fake.clone());
        // In the real keyring only, and in its memory only.
        real.ssh_store("c", Password, "u@h:22", Secret::new("kp".into()))
            .await
            .unwrap();
        let reopened = Secrets::new(fake.clone());
        reopened.ssh_remember("c", Passphrase, "/k/id", Secret::new("mp".into()));
        reopened.remember("c", Secret::new("db".into()));
        let scratch = reopened.scratch();
        // Read through: the keyring's password, the remembered passphrase.
        let found = scratch.ssh_find("c", Password, "u@h:22").await.unwrap();
        let found = found.expect("read through");
        assert_eq!(found.secret.expose(), "kp");
        assert!(found.in_keyring);
        assert_eq!(
            scratch
                .ssh_recall("c", Passphrase, "/k/id")
                .as_ref()
                .map(Secret::expose),
            Some("mp")
        );
        // Database passwords are not read through.
        assert!(scratch.recall("c").is_none());
        // Nothing of its own yet: what was read stays out.
        assert!(scratch.ssh_kept("c").is_empty());
        // Writes stay in the scratch store.
        let calls = fake.calls();
        scratch.ssh_remember("c", Passphrase, "/k/id", Secret::new("mp".into()));
        scratch.ssh_remember("c", Passphrase, "/k/other", Secret::new("np".into()));
        scratch
            .ssh_store("c", Password, "v@g:22", Secret::new("typed".into()))
            .await
            .unwrap();
        assert_eq!(fake.calls(), calls, "the real keyring is never written");
        assert!(reopened.ssh_recall("c", Password, "v@g:22").is_none());
        assert!(reopened.ssh_recall("c", Passphrase, "/k/other").is_none());
        // Its own secrets, sorted, without the one the real store holds.
        let kept = scratch.ssh_kept("c");
        let summary: Vec<(SshSecretKind, &str, &str, bool)> = kept
            .iter()
            .map(|k| (k.kind, k.owner.as_str(), k.secret.expose(), k.in_keyring))
            .collect();
        assert_eq!(
            summary,
            vec![
                (Password, "v@g:22", "typed", true),
                (Passphrase, "/k/other", "np", false),
            ]
        );
        assert!(scratch.ssh_kept("other").is_empty());
        assert!(!format!("{kept:?}").contains("typed"), "Debug hides it");
    }

    #[tokio::test]
    async fn ssh_find_tells_whether_the_keyring_has_it() {
        use SshSecretKind::{Passphrase, Password};
        let found = |f: Result<Option<SshFound>, SecretError>| {
            f.unwrap()
                .map(|f| (f.secret.expose().to_owned(), f.in_keyring))
        };
        let fake = Arc::new(FakeKeyring::default());
        let secrets = Secrets::new(fake.clone());

        // Remembered only: memory, not the keyring.
        secrets.ssh_remember("c", Password, "u@h:22", Secret::new("a".into()));
        assert_eq!(
            found(secrets.ssh_find("c", Password, "u@h:22").await),
            Some(("a".into(), false))
        );
        // Stored: on its way to the keyring.
        secrets
            .ssh_store("c", Password, "u@h:22", Secret::new("b".into()))
            .await
            .unwrap();
        assert_eq!(
            found(secrets.ssh_find("c", Password, "u@h:22").await),
            Some(("b".into(), true))
        );
        // Remembering the same value again keeps it marked; a new value
        // is memory only.
        secrets.ssh_remember("c", Password, "u@h:22", Secret::new("b".into()));
        assert_eq!(
            found(secrets.ssh_find("c", Password, "u@h:22").await),
            Some(("b".into(), true))
        );
        secrets.ssh_remember("c", Password, "u@h:22", Secret::new("c".into()));
        assert_eq!(
            found(secrets.ssh_find("c", Password, "u@h:22").await),
            Some(("c".into(), false))
        );
        // Read from the keyring by a new process.
        secrets
            .ssh_store("d", Passphrase, "/k/id", Secret::new("p".into()))
            .await
            .unwrap();
        let fresh = Secrets::new(fake.clone());
        assert_eq!(
            found(fresh.ssh_find("d", Passphrase, "/k/id").await),
            Some(("p".into(), true))
        );
        // The keyring keeps one owner per kind: storing another owner's
        // secret unmarks the first.
        secrets
            .ssh_store("d", Passphrase, "/k/other", Secret::new("q".into()))
            .await
            .unwrap();
        assert_eq!(
            found(secrets.ssh_find("d", Passphrase, "/k/id").await),
            Some(("p".into(), false))
        );
        // An owner with a new line is never written.
        secrets
            .ssh_store("e", Password, "u@a\n:22", Secret::new("y".into()))
            .await
            .unwrap();
        assert_eq!(
            found(secrets.ssh_find("e", Password, "u@a\n:22").await),
            Some(("y".into(), false))
        );
    }

    #[tokio::test]
    async fn ssh_entries_named_and_forgotten() {
        use SshSecretKind::{Passphrase, Password};
        let fake = Arc::new(FakeKeyring::default());
        let secrets = Secrets::new(fake.clone());
        let store_all = || async {
            secrets.store("c", Secret::new("db".into())).await.unwrap();
            secrets
                .ssh_store("c", Password, "u@h:22", Secret::new("pw".into()))
                .await
                .unwrap();
            secrets
                .ssh_store("c", Passphrase, "/k/id", Secret::new("pp".into()))
                .await
                .unwrap();
        };
        let users = |fake: &FakeKeyring| {
            let mut v: Vec<String> = fake.map.lock().unwrap().keys().cloned().collect();
            v.sort();
            v
        };
        store_all().await;
        assert_eq!(users(&fake), ["c", "c:ssh-passphrase", "c:ssh-password"]);

        // `forget_ssh` leaves the database password alone.
        secrets.forget_ssh("c").await;
        assert_eq!(users(&fake), ["c"]);
        assert_eq!(
            secrets
                .recall("c")
                .map(|s| s.expose().to_owned())
                .as_deref(),
            Some("db")
        );
        assert_eq!(
            exposed(secrets.ssh_lookup("c", Password, "u@h:22").await),
            None
        );

        // `forget` drops all three.
        store_all().await;
        secrets.forget("c").await;
        assert!(users(&fake).is_empty(), "{:?}", users(&fake));
        assert!(secrets.recall("c").is_none());
        assert_eq!(
            exposed(secrets.ssh_lookup("c", Passphrase, "/k/id").await),
            None
        );

        // The memory-only variants never touch the keyring.
        store_all().await;
        let before = fake.calls();
        secrets.forget_ssh_in_memory("c");
        assert_eq!(fake.calls(), before);
        assert_eq!(users(&fake).len(), 3);
        // (The keyring still has it, so a lookup finds it there again.)
        assert_eq!(
            exposed(secrets.ssh_lookup("c", Password, "u@h:22").await).as_deref(),
            Some("pw")
        );
    }

    #[tokio::test]
    async fn ssh_store_waits_for_forget_like_store() {
        let fake = Arc::new(FakeKeyring::default());
        let secrets = Secrets::new(fake.clone());
        let store = secrets.ssh_store(
            "c",
            SshSecretKind::Password,
            "u@h:22",
            Secret::new("pw".into()),
        );
        // A forget of the database password alone counts too: one
        // generation per connection.
        secrets.forget_in_memory("c");
        store.await.unwrap();
        assert_eq!(keyring_value(&fake, "c:ssh-password"), None);
    }

    #[tokio::test(start_paused = true)]
    async fn late_store_after_forget_is_dropped() {
        let (release, gate) = mpsc::channel();
        let fake = Arc::new(FakeKeyring {
            set_gate: Some(Mutex::new(gate)),
            ..FakeKeyring::default()
        });
        let secrets = Secrets::new(fake.clone());
        let store = tokio::spawn(secrets.store("a", Secret::new("p".into())));
        while fake.calls() == 0 {
            tokio::task::yield_now().await;
        }
        // The write hangs past the timeout: the keyring is switched off.
        tokio::time::advance(KEYRING_TIMEOUT).await;
        let result = store.await.unwrap();
        assert!(matches!(result, Err(SecretError::Timeout)), "{result:?}");
        assert!(secrets.keyring_unavailable());
        // Forgotten while the keyring is off: no delete is sent...
        secrets.forget("a").await;
        assert_eq!(fake.calls(), 1);
        // ...and then the write lands after all.
        release.send(()).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while (fake.calls() < 2 || keyring_value(&fake, "a").is_some())
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(keyring_value(&fake, "a"), None, "the late write was undone");
        assert!(secrets.recall("a").is_none());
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
