//! Private key files: which identity files exist, their public keys and
//! certificates (`key_files`), and reading a key, asking for its
//! passphrase when it is encrypted (`unlock`).
//!
//! A passphrase comes from [`Secrets`](crate::secrets::Secrets) when one is stored for that very
//! key (owner: its canonical path), else from the user, at most
//! [`PASSPHRASE_TRIES`] times; a passphrase that decrypts the key is kept
//! in memory at once.

use std::path::{Path, PathBuf};

use russh::keys::{Certificate, PrivateKey, PublicKey};
use zeroize::Zeroizing;

use super::auth::{Asked, AuthCtx};
use super::config::ResolvedHost;
use super::deadline::Deadline;
use super::hop::{blocking, warning};
use super::prompt::{PromptAnswer, PromptRequest};
use super::HopLabel;
use crate::i18n::{trf, Msg};
use crate::secrets::{Secret, SshSecretKind};

/// How many passphrases the user may type for one key.
pub const PASSPHRASE_TRIES: usize = 3;

/// The first line of a key in OpenSSH's own format.
const OPENSSH_KEY: &str = "-----BEGIN OPENSSH PRIVATE KEY-----";

/// One private key file that exists, as [`plan`](super::auth::plan) sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyFile {
    /// The private key.
    pub path: PathBuf,
    /// Its public key, when it can be read without the passphrase (from
    /// an OpenSSH key or the `.pub` next to it).
    pub public: Option<PublicKey>,
    /// The certificate that goes with it.
    pub cert: Option<PathBuf>,
}

/// Reads the OpenSSH certificate in `path`.
pub(crate) async fn load_certificate(path: &Path) -> Result<Certificate, String> {
    let path = path.to_path_buf();
    blocking(move || russh::keys::load_openssh_certificate(&path).map_err(|e| e.to_string()))
        .await
        .and_then(|loaded| loaded)
}

/// Reads and, when encrypted, decrypts the key in `path`. Returns the key,
/// plus the passphrase (with its owner) when it has to be stored: the user
/// typed it, or it was only kept in memory for a `keyring` connection
/// ([`AuthCtx::stored`]); a stored passphrase that worked as the keyring
/// holds it is not handed back. `None` when the key cannot be used:
/// unreadable or in a format or cipher we cannot decrypt (one warning, no
/// question), or no passphrase that works (none stored, the user declined,
/// `secrets = none`, `BatchMode`, or [`PASSPHRASE_TRIES`] wrong ones). The
/// [`Asked`] tells whether the user was asked, or would have been but may
/// not be. Decryption is local work (bcrypt is slow by design), so the
/// deadline is paused while it runs.
pub(crate) async fn unlock(
    hop: &HopLabel,
    path: &Path,
    r: &ResolvedHost,
    ctx: &AuthCtx<'_>,
    warnings: &mut Vec<String>,
) -> (Option<(PrivateKey, Option<(String, Secret)>)>, Asked) {
    let p = path.to_path_buf();
    let text = match blocking(move || std::fs::read_to_string(p).map(Zeroizing::new)).await {
        Ok(Ok(text)) => text,
        Ok(Err(e)) => {
            warnings.push(unusable(hop, path, &e.to_string()));
            return (None, Asked::No);
        }
        Err(message) => {
            warnings.push(unusable(hop, path, &message));
            return (None, Asked::No);
        }
    };
    match decode_in_background(&text, None, ctx.deadline).await {
        Ok(key) => return (Some((key, None)), Asked::No),
        Err(Decode::Encrypted | Decode::Wrong) => {}
        Err(Decode::Bad(message)) => {
            warnings.push(unusable(hop, path, &message));
            return (None, Asked::No);
        }
    }

    let owner = {
        let p = path.to_path_buf();
        blocking(move || std::fs::canonicalize(&p).unwrap_or(p))
            .await
            .unwrap_or_else(|_| path.to_path_buf())
            .display()
            .to_string()
    };
    let kind = SshSecretKind::Passphrase;
    let mut stored = ctx.stored(kind, &owner).await;
    let may_ask = ctx.may_ask(r);
    let mut typed = 0;
    let mut retry = false;
    let asked = |typed: usize| if typed > 0 { Asked::Yes } else { Asked::No };
    loop {
        let (passphrase, settled) = match stored.take() {
            Some(found) => found,
            None if !may_ask => return (None, Asked::Barred),
            None if typed < PASSPHRASE_TRIES => {
                typed += 1;
                let req = PromptRequest::Passphrase {
                    hop: hop.clone(),
                    key_path: path.to_path_buf(),
                    retry,
                };
                let answer = {
                    let _asking = ctx.deadline.pause();
                    ctx.prompter.ask(req).await
                };
                match answer {
                    PromptAnswer::Secret(s) => (s, false),
                    _ => return (None, Asked::Declined),
                }
            }
            None => return (None, asked(typed)),
        };
        match decode_in_background(&text, Some(&passphrase), ctx.deadline).await {
            Ok(key) => {
                // Proven right: kept in memory now, so a retry after the
                // server gives up does not ask again.
                let copy = Secret::new(passphrase.expose().to_owned());
                ctx.secrets.ssh_remember(ctx.conn_id, kind, &owner, copy);
                let to_store = (!settled).then_some((owner, passphrase));
                return (Some((key, to_store)), asked(typed));
            }
            Err(Decode::Encrypted | Decode::Wrong) => retry = true,
            Err(Decode::Bad(message)) => {
                warnings.push(unusable(hop, path, &message));
                return (None, asked(typed));
            }
        }
    }
}

/// Why a key could not be decoded.
enum Decode {
    /// It is encrypted and no passphrase was given.
    Encrypted,
    /// The passphrase does not decrypt it.
    Wrong,
    /// It is not a key we can read.
    Bad(String),
}

/// Decodes (and decrypts, which is slow by design) off the async threads,
/// with `deadline` paused: it is local work, not the network.
async fn decode_in_background(
    text: &Zeroizing<String>,
    passphrase: Option<&Secret>,
    deadline: &Deadline,
) -> Result<PrivateKey, Decode> {
    let text = text.clone();
    let passphrase = passphrase.map(|s| Secret::new(s.expose().to_owned()));
    let _local = deadline.pause();
    blocking(move || decode(&text, passphrase.as_ref().map(Secret::expose)))
        .await
        .unwrap_or_else(|message| Err(Decode::Bad(message)))
}

/// Decodes a private key file's text, decrypting it with `passphrase`.
fn decode(text: &str, passphrase: Option<&str>) -> Result<PrivateKey, Decode> {
    if text.contains(OPENSSH_KEY) {
        let key = PrivateKey::from_openssh(text).map_err(|e| Decode::Bad(e.to_string()))?;
        if !key.is_encrypted() {
            return Ok(key);
        }
        let Some(passphrase) = passphrase else {
            return Err(Decode::Encrypted);
        };
        return key.decrypt(passphrase).map_err(decrypt_error);
    }
    // PEM and PKCS#8 keys (`ssh-keygen -m PEM`, older OpenSSH).
    let legacy = text.contains("Proc-Type: 4,ENCRYPTED");
    if legacy {
        // `russh` decrypts only AES-128-CBC legacy PEM keys: anything else
        // can never work, whatever the passphrase.
        let cipher = text
            .lines()
            .find_map(|l| l.strip_prefix("DEK-Info:"))
            .and_then(|v| v.trim().split(',').next())
            .unwrap_or("");
        if cipher != "AES-128-CBC" {
            return Err(Decode::Bad(format!("unsupported cipher {cipher:?}")));
        }
    }
    let encrypted = legacy || text.contains("BEGIN ENCRYPTED PRIVATE KEY");
    // A failed PEM/PKCS#8 decryption cannot be told apart from a wrong
    // passphrase: it counts as one.
    match (encrypted, passphrase) {
        (true, None) => Err(Decode::Encrypted),
        (true, Some(p)) => russh::keys::decode_secret_key(text, Some(p)).map_err(|_| Decode::Wrong),
        (false, _) => {
            russh::keys::decode_secret_key(text, None).map_err(|e| Decode::Bad(e.to_string()))
        }
    }
}

/// What a failed decryption of an OpenSSH key means: only a failed check
/// (`checkint` or the cipher's tag) is a wrong passphrase; anything else
/// (a cipher or KDF we cannot run) will never work.
fn decrypt_error(e: russh::keys::ssh_key::Error) -> Decode {
    match e {
        russh::keys::ssh_key::Error::Crypto => Decode::Wrong,
        e => Decode::Bad(e.to_string()),
    }
}

/// The identity files of `r` that exist, each with its public key and
/// certificate, plus localized warnings: a named file that does not exist
/// (the default `~/.ssh/id_*` are skipped quietly) and files that cannot
/// be read. Reads the files.
pub(crate) fn key_files(r: &ResolvedHost, hop: &HopLabel) -> (Vec<KeyFile>, Vec<String>) {
    let mut warnings = Vec::new();
    let certs: Vec<(PathBuf, Certificate)> = r
        .certificate_files
        .iter()
        .filter_map(|path| match russh::keys::load_openssh_certificate(path) {
            Ok(cert) => Some((path.clone(), cert)),
            Err(e) => {
                warnings.push(unusable(hop, path, &e.to_string()));
                None
            }
        })
        .collect();
    let mut files: Vec<KeyFile> = Vec::new();
    for id in &r.identity_files {
        if files.iter().any(|f| f.path == id.path) {
            continue;
        }
        let text = match std::fs::read_to_string(&id.path) {
            Ok(text) => Zeroizing::new(text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if id.explicit {
                    let text = trf(Msg::SshIdentityMissing, &[("path", &id.path.display())]);
                    warnings.push(warning(hop, &text));
                }
                continue;
            }
            Err(e) => {
                warnings.push(unusable(hop, &id.path, &e.to_string()));
                continue;
            }
        };
        let public = public_of(&text, &id.path);
        let cert = certificate_for(&id.path, public.as_ref(), &certs);
        files.push(KeyFile {
            path: id.path.clone(),
            public,
            cert,
        });
    }
    (files, warnings)
}

/// The public key of a private key file: inside it (OpenSSH format, even
/// encrypted), else in `<path>.pub`.
fn public_of(text: &str, path: &Path) -> Option<PublicKey> {
    if text.contains(OPENSSH_KEY) {
        if let Ok(key) = PrivateKey::from_openssh(text) {
            return Some(key.public_key().clone());
        }
    }
    russh::keys::load_public_key(with_suffix(path, ".pub")).ok()
}

/// The certificate for the key in `path`: a `CertificateFile` of the same
/// key, else `<path>-cert.pub` (when it certifies that key, or when the
/// key's public part is unknown).
fn certificate_for(
    path: &Path,
    public: Option<&PublicKey>,
    certs: &[(PathBuf, Certificate)],
) -> Option<PathBuf> {
    if let Some(public) = public {
        if let Some((cert_path, _)) = certs
            .iter()
            .find(|(_, c)| c.public_key() == public.key_data())
        {
            return Some(cert_path.clone());
        }
    }
    let own = with_suffix(path, "-cert.pub");
    match russh::keys::load_openssh_certificate(&own) {
        Ok(c) if public.is_none_or(|p| c.public_key() == p.key_data()) => Some(own),
        _ => None,
    }
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// A warning about a key or certificate file that cannot be used.
pub(crate) fn unusable(hop: &HopLabel, path: &Path, message: &str) -> String {
    let text = trf(
        Msg::SshKeyUnusable,
        &[("path", &path.display()), ("msg", &message)],
    );
    warning(hop, &text)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use super::*;
    use crate::config::connections::PasswordMode;
    use crate::secrets::{MemorySecretStore, Secrets};
    use crate::ssh::config::{resolve, Overrides};
    use crate::ssh::prompt::ScriptedPrompter;
    use crate::ssh::SshEnv;
    use russh::keys::ssh_key::private::Ed25519Keypair;
    use russh::keys::ssh_key::{Cipher, Kdf, LineEnding};

    fn host(config: &str) -> ResolvedHost {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join(".ssh")).unwrap();
        std::fs::write(d.path().join(".ssh/config"), config).unwrap();
        resolve("h", &Overrides::default(), &SshEnv::isolated(d.path())).unwrap()
    }

    fn hop() -> HopLabel {
        HopLabel {
            user: "u".into(),
            host: "h".into(),
            port: 22,
            via: None,
        }
    }

    /// An ed25519 key encrypted with `passphrase` in `dir/id`, and its
    /// canonical path (the owner of its passphrase).
    fn encrypted_key(dir: &Path, passphrase: &str) -> (PathBuf, String) {
        encrypted_key_rounds(dir, passphrase, 1)
    }

    /// Like [`encrypted_key`], with `rounds` of bcrypt (slow on purpose).
    fn encrypted_key_rounds(dir: &Path, passphrase: &str, rounds: u32) -> (PathBuf, String) {
        let key = PrivateKey::from(Ed25519Keypair::from_seed(&[4; 32]))
            .encrypt_with(
                Cipher::Aes256Ctr,
                Kdf::Bcrypt {
                    salt: vec![1; 16],
                    rounds,
                },
                7,
                passphrase,
            )
            .unwrap();
        let path = dir.join("id");
        std::fs::write(&path, key.to_openssh(LineEnding::LF).unwrap().as_bytes()).unwrap();
        let owner = std::fs::canonicalize(&path).unwrap().display().to_string();
        (path, owner)
    }

    fn secrets() -> Secrets {
        Secrets::new(Arc::new(MemorySecretStore::new()))
    }

    async fn try_unlock(
        path: &Path,
        secrets: &Secrets,
        mode: PasswordMode,
        prompter: &ScriptedPrompter,
    ) -> Option<Option<(String, String)>> {
        let (unlocked, warnings) = unlock_with(path, secrets, mode, prompter).await;
        assert!(warnings.is_empty(), "{warnings:?}");
        unlocked
    }

    /// `unlock` with a fresh 5 s deadline: the key's passphrase to store
    /// (owner, text), if any, and the warnings.
    async fn unlock_with(
        path: &Path,
        secrets: &Secrets,
        mode: PasswordMode,
        prompter: &ScriptedPrompter,
    ) -> (Option<Option<(String, String)>>, Vec<String>) {
        let deadline = Deadline::new(Duration::from_secs(5));
        let ctx = AuthCtx {
            secrets,
            conn_id: "c",
            mode,
            prompter,
            deadline: &deadline,
            agent: None,
        };
        let mut warnings = Vec::new();
        let (unlocked, _) = unlock(&hop(), path, &host("Host h\n"), &ctx, &mut warnings).await;
        let unlocked =
            unlocked.map(|(_, pass)| pass.map(|(owner, s)| (owner, s.expose().to_owned())));
        (unlocked, warnings)
    }

    fn asked(path: &Path, retry: bool) -> PromptRequest {
        PromptRequest::Passphrase {
            hop: hop(),
            key_path: path.to_path_buf(),
            retry,
        }
    }

    #[tokio::test]
    async fn wrong_stored_passphrase_reprompts_once() {
        let d = tempfile::tempdir().unwrap();
        let (path, owner) = encrypted_key(d.path(), "certa");
        let s = secrets();
        let old = || Secret::new("velha".into());
        s.ssh_remember("c", SshSecretKind::Passphrase, &owner, old());

        let p = ScriptedPrompter::new(vec![PromptAnswer::Secret(Secret::new("certa".into()))]);
        let got = try_unlock(&path, &s, PasswordMode::Keyring, &p).await;
        assert_eq!(got, Some(Some((owner.clone(), "certa".to_owned()))));
        assert_eq!(p.requests(), vec![asked(&path, true)]);
        let kept = s
            .ssh_recall("c", SshSecretKind::Passphrase, &owner)
            .unwrap();
        assert_eq!(kept.expose(), "certa", "kept in memory once it decrypted");

        // Declining gives up on the key: one question, no loop.
        s.ssh_remember("c", SshSecretKind::Passphrase, &owner, old());
        let p = ScriptedPrompter::new(vec![PromptAnswer::Declined]);
        assert_eq!(try_unlock(&path, &s, PasswordMode::Keyring, &p).await, None);
        assert_eq!(p.requests(), vec![asked(&path, true)]);
    }

    #[tokio::test]
    async fn stored_secret_wrong_owner_not_sent() {
        let d = tempfile::tempdir().unwrap();
        let (path, owner) = encrypted_key(d.path(), "certa");
        let s = secrets();
        // The right passphrase, but stored for another key: never used.
        s.ssh_remember(
            "c",
            SshSecretKind::Passphrase,
            "/elsewhere/id",
            Secret::new("certa".into()),
        );
        let p = ScriptedPrompter::new(vec![PromptAnswer::Secret(Secret::new("certa".into()))]);
        let got = try_unlock(&path, &s, PasswordMode::Ask, &p).await;
        assert_eq!(got, Some(Some((owner, "certa".to_owned()))));
        assert_eq!(p.requests(), vec![asked(&path, false)]);
    }

    #[tokio::test]
    async fn three_wrong_passphrases_then_give_up() {
        let d = tempfile::tempdir().unwrap();
        let (path, _) = encrypted_key(d.path(), "certa");
        let wrong = || PromptAnswer::Secret(Secret::new("errada".into()));
        let p = ScriptedPrompter::new(vec![wrong(), wrong(), wrong(), wrong()]);
        assert_eq!(
            try_unlock(&path, &secrets(), PasswordMode::Keyring, &p).await,
            None
        );
        assert_eq!(
            p.requests(),
            vec![asked(&path, false), asked(&path, true), asked(&path, true)]
        );
    }

    #[tokio::test]
    async fn secrets_none_never_asks_nor_uses_stored() {
        let d = tempfile::tempdir().unwrap();
        let (path, owner) = encrypted_key(d.path(), "certa");
        let s = secrets();
        s.ssh_remember(
            "c",
            SshSecretKind::Passphrase,
            &owner,
            Secret::new("certa".into()),
        );
        let p = ScriptedPrompter::new(vec![PromptAnswer::Secret(Secret::new("certa".into()))]);
        assert_eq!(try_unlock(&path, &s, PasswordMode::None, &p).await, None);
        assert!(p.requests().is_empty());
    }

    #[test]
    fn decode_tells_encrypted_wrong_and_bad_apart() {
        let d = tempfile::tempdir().unwrap();
        let (path, _) = encrypted_key(d.path(), "certa");
        let text = std::fs::read_to_string(path).unwrap();
        assert!(matches!(decode(&text, None), Err(Decode::Encrypted)));
        assert!(matches!(decode(&text, Some("x")), Err(Decode::Wrong)));
        assert!(decode(&text, Some("certa")).is_ok());
        assert!(matches!(decode("not a key", None), Err(Decode::Bad(_))));
    }

    #[tokio::test]
    async fn stored_passphrase_that_works_is_not_handed_back() {
        let d = tempfile::tempdir().unwrap();
        let (path, owner) = encrypted_key(d.path(), "certa");
        let s = secrets();
        s.ssh_store(
            "c",
            SshSecretKind::Passphrase,
            &owner,
            Secret::new("certa".into()),
        )
        .await
        .unwrap();
        let p = ScriptedPrompter::new(vec![]);
        // Unlocked, with nothing new to store.
        assert_eq!(
            try_unlock(&path, &s, PasswordMode::Keyring, &p).await,
            Some(None)
        );
        assert!(p.requests().is_empty());
        // `ask` keeps secrets in memory: one found there is where it
        // belongs.
        let s = secrets();
        s.ssh_remember(
            "c",
            SshSecretKind::Passphrase,
            &owner,
            Secret::new("certa".into()),
        );
        assert_eq!(
            try_unlock(&path, &s, PasswordMode::Ask, &p).await,
            Some(None)
        );
    }

    #[tokio::test]
    async fn passphrase_only_in_memory_is_handed_back_for_the_keyring() {
        // Typed in an earlier login that did not finish (the server gave
        // up): in memory, never written to the keyring.
        let d = tempfile::tempdir().unwrap();
        let (path, owner) = encrypted_key(d.path(), "certa");
        let s = secrets();
        s.ssh_remember(
            "c",
            SshSecretKind::Passphrase,
            &owner,
            Secret::new("certa".into()),
        );
        let p = ScriptedPrompter::new(vec![]);
        assert_eq!(
            try_unlock(&path, &s, PasswordMode::Keyring, &p).await,
            Some(Some((owner, "certa".to_owned())))
        );
        assert!(p.requests().is_empty(), "not asked again");
    }

    #[tokio::test]
    async fn undecryptable_key_warns_once_and_is_skipped() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("id_pem");
        std::fs::write(
            &path,
            "-----BEGIN RSA PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\n\
             DEK-Info: DES-EDE3-CBC,0123456789ABCDEF\n\nAAAA\n\
             -----END RSA PRIVATE KEY-----\n",
        )
        .unwrap();
        let answer = || PromptAnswer::Secret(Secret::new("x".into()));
        let p = ScriptedPrompter::new(vec![answer(), answer(), answer()]);
        let (unlocked, warnings) = unlock_with(&path, &secrets(), PasswordMode::Keyring, &p).await;
        assert_eq!(unlocked, None);
        assert!(
            p.requests().is_empty(),
            "never asked for a key it cannot read"
        );
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("id_pem"), "{warnings:?}");
    }

    #[test]
    fn only_a_failed_check_means_a_wrong_passphrase() {
        use russh::keys::ssh_key::Error;
        assert!(matches!(decrypt_error(Error::Crypto), Decode::Wrong));
        assert!(matches!(
            decrypt_error(Error::AlgorithmUnknown),
            Decode::Bad(_)
        ));
        assert!(matches!(decrypt_error(Error::Decrypted), Decode::Bad(_)));
    }

    #[tokio::test]
    async fn decryption_time_does_not_count() {
        let d = tempfile::tempdir().unwrap();
        // Enough bcrypt rounds to take well over the limit below.
        let (path, owner) = encrypted_key_rounds(d.path(), "certa", 64);
        let s = secrets();
        s.ssh_remember(
            "c",
            SshSecretKind::Passphrase,
            &owner,
            Secret::new("certa".into()),
        );
        let p = ScriptedPrompter::new(vec![]);
        let deadline = Deadline::new(Duration::from_millis(300));
        let ctx = AuthCtx {
            secrets: &s,
            conn_id: "c",
            mode: PasswordMode::Keyring,
            prompter: &p,
            deadline: &deadline,
            agent: None,
        };
        let started = std::time::Instant::now();
        let (unlocked, _) = unlock(&hop(), &path, &host("Host h\n"), &ctx, &mut Vec::new()).await;
        assert!(unlocked.is_some());
        assert!(
            started.elapsed() > Duration::from_millis(400),
            "decryption too fast to tell: {:?}",
            started.elapsed()
        );
        assert!(deadline.run(async {}).await.is_ok(), "budget left");
    }
}
