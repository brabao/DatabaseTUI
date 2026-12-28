//! From a saved connection to a connected official driver (plan decisions 1, 19–21 and 33).
//!
//! [`client_options`] turns a [`ConnectTarget`] into the driver's [`ClientOptions`]: the
//! string the driver parses holds no credential and no TLS option
//! ([`uri::connection_string`]); the credential, the replica set and TLS are set here.
//! Verified TLS trusts the system's root certificates plus the connection's `tls_ca`, given
//! to the driver as one PEM file ([`ca_bundle`]): the driver without OpenSSL only reads roots
//! from a file. Through an SSH tunnel the driver goes through the lease's SOCKS5 front
//! ([`SocksFront`]), so TLS still runs end to end with the database's own host name.
//! [`open`] does all of it in order.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};

use base64::Engine as _;
use mongodb::options::{AuthMechanism, ClientOptions, Credential, Socks5Proxy, Tls, TlsOptions};

use super::client::{describe, DriverBackend};
use crate::config::connections::{ConnectionParams, MongoParams, TlsMode};
use crate::db::net::redact;
use crate::db::{ConnectTarget, DbError};
use crate::i18n::{tr, Msg};
use crate::mongo::uri::{self, effective_tls, TlsChoice};
use crate::ssh::tunnel::remove_ca_leftovers;
use crate::ssh::tunnel::socks::SocksFront;
use crate::ssh::SshEnv;

/// The application name the server sees (its logs, `$currentOp`).
const APP_NAME: &str = "DatabaseTUI";

/// The least the driver's own limits leave before the connect timeout of `open_session`
/// (see [`driver_limit`]).
const DRIVER_LIMIT_MARGIN: Duration = Duration::from_secs(1);

/// The database a credential is defined in when the connection names none, as in a
/// MongoDB URI.
const DEFAULT_AUTH_SOURCE: &str = "admin";

/// Connects to `target` with the official driver: the CA bundle for verified TLS, the
/// SOCKS5 front through an SSH tunnel, the options, then the client. The backend owns the
/// front, when there is one, so it stays open while any clone of the backend lives.
pub(crate) async fn open(target: &ConnectTarget) -> Result<DriverBackend, DbError> {
    let net = Network::of(target)?;
    let ca_file = match effective_tls(net.tls, &net.mongo) {
        TlsChoice::Full => {
            let tls_ca = net.tls_ca.map(Path::to_path_buf);
            // Reads the system's certificate store and writes a file: blocking I/O.
            let bundle = tokio::task::spawn_blocking(move || {
                let dir = crate::ssh::tunnel::socket_root(&SshEnv::from_process())
                    .map_err(|e| DbError::Connect(e.localized()))?;
                prepare_ca_bundle(&dir, tls_ca.as_deref(), &CA_CLEANED)
                    .map_err(|e| DbError::Connect(e.to_string()))
            })
            .await
            .map_err(|e| DbError::Connect(e.to_string()))??;
            Some(bundle)
        }
        TlsChoice::Off | TlsChoice::Insecure => None,
    };
    let front = match &target.via {
        Some(lease) => Some(
            SocksFront::start(lease.clone(), net.host, net.port)
                .await
                .map_err(|e| DbError::Connect(e.to_string()))?,
        ),
        None => None,
    };
    let opts = client_options(target, front.as_ref(), ca_file).await?;
    DriverBackend::connect(opts, front).await
}

/// The fields of a network connection the driver needs.
struct Network<'a> {
    host: &'a str,
    port: u16,
    user: &'a str,
    database: Option<&'a str>,
    tls: TlsMode,
    tls_ca: Option<&'a Path>,
    /// The MongoDB options, their defaults when the connection has none.
    mongo: MongoParams,
}

impl<'a> Network<'a> {
    /// The network fields of `target`'s connection.
    fn of(target: &'a ConnectTarget) -> Result<Network<'a>, DbError> {
        match &target.config.params {
            ConnectionParams::Network {
                host,
                port,
                user,
                database,
                tls,
                tls_ca,
                mongo,
                ..
            } => Ok(Network {
                host,
                port: *port,
                user,
                database: database.as_deref(),
                tls: *tls,
                tls_ca: tls_ca.as_deref(),
                mongo: mongo.clone().unwrap_or_default(),
            }),
            ConnectionParams::Sqlite { .. } => {
                Err(DbError::Connect("not a network connection".into()))
            }
        }
    }
}

/// The driver options for `target`: the connection string of [`uri::connection_string`]
/// (parsed by the driver, which resolves `mongodb+srv://` here), then the credential (none
/// for an empty user name; defined in `auth_source`, else the SRV TXT record's
/// `authSource`, else the connection's database, else `admin`: [`credential_source`]), the
/// replica set when the connection names one (else the TXT record's, if any), the
/// application name, the server selection and connect limits of [`driver_limit`] (a little
/// under `target.timeout`, and the connect one under that), and TLS by [`effective_tls`]
/// (verified TLS trusts only `ca_file`, the driver's built-in roots when `None`). With
/// `proxy`, the driver connects through that SOCKS5 front to the one server named, never
/// discovering others.
///
/// The result holds the password; the driver's `Debug` hides it (and the front's), but it
/// is never logged anyway.
pub(crate) async fn client_options(
    target: &ConnectTarget,
    proxy: Option<&SocksFront>,
    ca_file: Option<PathBuf>,
) -> Result<ClientOptions, DbError> {
    let Network {
        host,
        port,
        user,
        database,
        tls,
        mongo: params,
        ..
    } = Network::of(target)?;
    if params.srv && target.via.is_some() {
        return Err(DbError::Connect(tr(Msg::MongoSrvWithSsh).into()));
    }
    let secret = target.password.as_ref();
    let mut uri = uri::connection_string(host, port, &params, database);
    if !user.is_empty() {
        // A placeholder user (no password; replaced below, never sent) makes the driver
        // resolve the credential's database as it would for the pasted URI: with
        // `mongodb+srv://` it only applies the TXT record's `authSource` to a credential
        // present when it parses.
        uri = uri.replacen("://", &format!("://{PLACEHOLDER_USER}@"), 1);
    }
    let mut o = ClientOptions::parse(uri)
        .await
        .map_err(|e| DbError::Connect(redact(&describe(&e), secret)))?;
    o.credential = if user.is_empty() {
        None
    } else {
        let mechanism = uri::option(&params.options, "authMechanism")
            .map(|m| AuthMechanism::from_str(&m))
            .transpose()
            .map_err(|e| DbError::Connect(describe(&e)))?;
        let resolved = o.credential.as_ref().and_then(|c| c.source.as_deref());
        let source = credential_source(params.auth_source.as_deref(), resolved, database);
        Some(
            Credential::builder()
                .username(user.to_owned())
                .password(secret.map(|s| s.expose().to_owned()))
                .source(source)
                .mechanism(mechanism)
                .build(),
        )
    };
    // Only when the connection names one: with SRV the TXT record may give it.
    if let Some(name) = &params.replica_set {
        o.repl_set_name = Some(name.clone());
    }
    o.app_name = Some(APP_NAME.to_owned());
    // Each limit under the next: a connect that hangs ends inside server selection, and
    // server selection inside `open_session`'s timeout, so the driver's reason gets out.
    let selection = driver_limit(target.timeout);
    o.server_selection_timeout = Some(selection);
    o.connect_timeout = Some(driver_limit(selection));
    o.tls = Some(match effective_tls(tls, &params) {
        TlsChoice::Off => Tls::Disabled,
        TlsChoice::Insecure => Tls::Enabled(
            TlsOptions::builder()
                .allow_invalid_certificates(true)
                .build(),
        ),
        TlsChoice::Full => Tls::Enabled(TlsOptions::builder().ca_file_path(ca_file).build()),
    });
    if let Some(front) = proxy {
        o.socks5_proxy = Some(
            Socks5Proxy::builder()
                .host("127.0.0.1")
                .port(front.addr().port())
                .authentication((front.username().to_owned(), front.password().to_owned()))
                .build(),
        );
        o.direct_connection = Some(true);
    }
    Ok(o)
}

/// The user name of the credential [`client_options`] parses the connection string with,
/// only to learn which database the driver would authenticate against; never sent.
const PLACEHOLDER_USER: &str = "x";

/// The database a credential is defined in: the connection's `auth_source` (`explicit`),
/// else `resolved`, the driver's answer for the connection string (the SRV TXT record's
/// `authSource`, else the string's database, else `admin`: `ClientOptions::parse` fills
/// the source of any credential it parses, in `from_connection_string`, and the TXT record
/// overrides it), else the connection's `database`, else `admin` (plan decision 20, as
/// amended; the last two only matter when the driver gave no answer).
fn credential_source(
    explicit: Option<&str>,
    resolved: Option<&str>,
    database: Option<&str>,
) -> String {
    [explicit, resolved, database]
        .into_iter()
        .flatten()
        .find(|s| !s.is_empty())
        .unwrap_or(DEFAULT_AUTH_SOURCE)
        .to_owned()
}

/// A limit under `timeout` for the driver, so it ends first: `timeout` less a tenth of it,
/// or less [`DRIVER_LIMIT_MARGIN`] when that is more, but never under half of `timeout`.
/// The driver retries server selection until its limit and only then says why no server
/// was usable (a refused port, an untrusted certificate, a wrong host name); ending before
/// `open_session`'s own timeout lets that reason reach the user instead of a bare "timed
/// out". The connect limit is this applied again to the selection limit.
fn driver_limit(timeout: Duration) -> Duration {
    timeout
        .saturating_sub((timeout / 10).max(DRIVER_LIMIT_MARGIN))
        .max(timeout / 2)
}

/// Set once per process, by the first connect with verified TLS, when the stale CA bundle
/// files have been removed.
static CA_CLEANED: OnceLock<()> = OnceLock::new();

/// Removes the stale CA bundle files from `dir` (once, tracked by `cleaned`), then returns
/// [`ca_bundle`]. The files are born here, so the cleanup lives here and not only with the
/// SSH tunnels' leftovers, which most connections never open.
fn prepare_ca_bundle(
    dir: &Path,
    tls_ca: Option<&Path>,
    cleaned: &OnceLock<()>,
) -> std::io::Result<PathBuf> {
    cleaned.get_or_init(|| remove_ca_leftovers(dir));
    ca_bundle(dir, tls_ca)
}

/// Writes the CA bundle verified TLS trusts and returns its path: the system's root
/// certificates as PEM, then the text of `tls_ca` (which must hold at least one
/// certificate), in `dir/mongo-ca-<the first 16 hex digits of the SHA-256 of the
/// contents>.pem`, owner-only (0600). The file is written to a temporary name and renamed,
/// so a reader never sees half of it; when a file of that name exists, it is kept as is and
/// only its modification time is renewed, which keeps `remove_ca_leftovers` (files unused for
/// 24 hours) from removing a bundle in use.
/// Fails with [`std::io::ErrorKind::InvalidData`] when there is no root at all (no system
/// roots and no `tls_ca`) or `tls_ca` holds no certificate. Blocking I/O.
pub(crate) fn ca_bundle(dir: &Path, tls_ca: Option<&Path>) -> std::io::Result<PathBuf> {
    let invalid = |msg: String| std::io::Error::new(std::io::ErrorKind::InvalidData, msg);
    let mut pem = String::new();
    for cert in rustls_native_certs::load_native_certs().certs {
        pem.push_str(&der_to_pem(cert.as_ref()));
    }
    if let Some(path) = tls_ca {
        let text = std::fs::read_to_string(path)
            .map_err(|e| std::io::Error::new(e.kind(), format!("{}: {e}", path.display())))?;
        if !has_certificate(&text) {
            return Err(invalid(format!(
                "{}: no PEM certificate in the file",
                path.display()
            )));
        }
        pem.push_str(&text);
    }
    if pem.is_empty() {
        return Err(invalid(
            "no root certificates: the system has none and the connection gives no CA file".into(),
        ));
    }
    let digest = ring::digest::digest(&ring::digest::SHA256, pem.as_bytes());
    let hex: String = digest.as_ref()[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let name = format!("mongo-ca-{hex}.pem");
    let path = dir.join(&name);
    if path.exists() {
        // Renewed so the cleanup of unused bundles leaves it; a failure only risks that.
        if let Ok(file) = std::fs::File::options().write(true).open(&path) {
            let _ = file.set_modified(SystemTime::now());
        }
        return Ok(path);
    }
    // A name of this process and call: two connects writing the same bundle at once each
    // write their own file, and the second rename replaces the first with the same bytes.
    static WRITES: AtomicU64 = AtomicU64::new(0);
    let tmp = dir.join(format!(
        "{name}.{}-{}.tmp",
        std::process::id(),
        WRITES.fetch_add(1, Ordering::Relaxed)
    ));
    let written = write_private(&tmp, pem.as_bytes()).and_then(|()| std::fs::rename(&tmp, &path));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written.map(|()| path)
}

/// Whether `text` holds at least one PEM certificate.
fn has_certificate(text: &str) -> bool {
    use rustls::pki_types::{pem::PemObject, CertificateDer};
    CertificateDer::pem_slice_iter(text.as_bytes()).any(|c| c.is_ok())
}

/// A DER certificate as PEM (64 base64 characters a line).
fn der_to_pem(der: &[u8]) -> String {
    let b64 = base64::engine::general_purpose::STANDARD.encode(der);
    let mut out = String::from("-----BEGIN CERTIFICATE-----\n");
    for line in b64.as_bytes().chunks(64) {
        // Base64 is ASCII.
        out.push_str(std::str::from_utf8(line).unwrap_or_default());
        out.push('\n');
    }
    out.push_str("-----END CERTIFICATE-----\n");
    out
}

/// Creates `path` (which must not exist) owner-only and writes `bytes` to it.
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::connections::{
        ConnectionConfig, ConnectionParams, MongoParams, PasswordMode, TlsMode, TxDefault,
    };
    use crate::db::mongo::backend::MongoBackend;
    use crate::db::types::DriverKind;
    use crate::i18n::{tr, Msg};
    use crate::secrets::Secret;
    use crate::ssh::tunnel::paths_only_lease;
    use mongodb::options::{AuthMechanism, ServerAddress, Tls};
    use std::sync::Arc;

    /// A connection to `db:27017`, database `loja`.
    fn target(user: &str, tls: TlsMode, mongo: MongoParams) -> ConnectTarget {
        ConnectTarget {
            config: ConnectionConfig {
                id: "m".into(),
                name: "m".into(),
                group: None,
                kind: DriverKind::Mongodb,
                production: false,
                transactions: TxDefault::Default,
                ai_notice_accepted: false,
                ai_notice_accepted_for: Vec::new(),
                params: ConnectionParams::Network {
                    host: "db".into(),
                    port: 27017,
                    user: user.into(),
                    database: Some("loja".into()),
                    password: PasswordMode::Keyring,
                    tls,
                    tls_ca: None,
                    ssh: None,
                    docker: None,
                    mongo: Some(mongo),
                },
            },
            database: None,
            password: Some(Secret::new("user-pw-7d1c".into())),
            timeout: Duration::from_secs(7),
            via: None,
            read_only: false,
            agent: false,
            attended: false,
            mongo: crate::config::settings::MongoSettings::default(),
        }
    }

    #[tokio::test]
    async fn options_follow_the_connection() {
        let o = client_options(
            &target(
                "app",
                TlsMode::VerifyFull,
                MongoParams {
                    auth_source: Some("admin".into()),
                    replica_set: Some("rs0".into()),
                    ..Default::default()
                },
            ),
            None,
            Some("/x/ca.pem".into()),
        )
        .await
        .unwrap();
        let cred = o.credential.as_ref().unwrap();
        assert_eq!(
            (cred.username.as_deref(), cred.source.as_deref()),
            (Some("app"), Some("admin"))
        );
        assert_eq!(cred.password.as_deref(), Some("user-pw-7d1c"));
        assert_eq!(o.repl_set_name.as_deref(), Some("rs0"));
        assert_eq!(o.app_name.as_deref(), Some("DatabaseTUI"));
        assert_eq!(
            (o.connect_timeout, o.server_selection_timeout),
            (Some(Duration::from_secs(5)), Some(Duration::from_secs(6)))
        );
        assert_eq!(
            o.hosts,
            [ServerAddress::Tcp {
                host: "db".into(),
                port: Some(27017)
            }]
        );
        assert!(o.socks5_proxy.is_none() && o.direct_connection.is_none());
        let Some(Tls::Enabled(t)) = &o.tls else {
            panic!("{:?}", o.tls)
        };
        assert_eq!(
            (t.ca_file_path.as_deref(), t.allow_invalid_certificates),
            (Some(Path::new("/x/ca.pem")), None)
        );
        let o = client_options(
            &target(
                "app",
                TlsMode::Prefer,
                MongoParams {
                    options: "authMechanism=SCRAM-SHA-256&w=1".into(),
                    ..Default::default()
                },
            ),
            None,
            None,
        )
        .await
        .unwrap();
        let cred = o.credential.as_ref().unwrap();
        assert_eq!(
            (cred.source.as_deref(), cred.mechanism.clone()),
            (Some("loja"), Some(AuthMechanism::ScramSha256))
        );
        // No database anywhere: `admin`. No replica set named: none set.
        let mut t = target("app", TlsMode::Prefer, MongoParams::default());
        if let ConnectionParams::Network { database, .. } = &mut t.config.params {
            *database = None;
        }
        let o = client_options(&t, None, None).await.unwrap();
        let cred = o.credential.as_ref().unwrap();
        assert_eq!(
            (cred.username.as_deref(), cred.source.as_deref()),
            (Some("app"), Some("admin"))
        );
        assert_eq!(o.repl_set_name, None);
        let o = client_options(
            &target("", TlsMode::Prefer, MongoParams::default()),
            None,
            None,
        )
        .await
        .unwrap();
        assert!(o.credential.is_none());
        assert!(matches!(o.tls, None | Some(Tls::Disabled)));
        let o = client_options(
            &target("a", TlsMode::Require, MongoParams::default()),
            None,
            None,
        )
        .await
        .unwrap();
        assert!(
            matches!(&o.tls, Some(Tls::Enabled(t)) if t.allow_invalid_certificates == Some(true))
        );
    }

    #[test]
    fn the_driver_gives_up_before_the_connect_timeout() {
        let limit = |ms| driver_limit(Duration::from_millis(ms)).as_millis();
        // A tenth, at least a second, at most half.
        assert_eq!(limit(30_000), 27_000);
        assert_eq!(limit(10_000), 9_000);
        assert_eq!(limit(7_000), 6_000);
        assert_eq!(limit(1_500), 750);
        assert_eq!(limit(500), 250);
        assert_eq!(limit(0), 0);
    }

    #[test]
    fn the_credential_source_follows_the_uri_rules() {
        // The connection's own `auth_source` first, then the driver's answer (with SRV, the
        // TXT record's `authSource`; live: an Atlas `mongodb+srv://` URI with a database in
        // its path authenticates against `admin` from TXT), then the database, then `admin`.
        assert_eq!(
            credential_source(Some("users"), Some("admin"), Some("loja")),
            "users"
        );
        assert_eq!(
            credential_source(None, Some("admin"), Some("loja")),
            "admin"
        );
        assert_eq!(credential_source(None, None, Some("loja")), "loja");
        assert_eq!(credential_source(Some(""), None, None), "admin");
        assert_eq!(credential_source(None, None, None), "admin");
    }

    #[tokio::test]
    async fn the_backend_owns_the_front() {
        let dir = tempfile::tempdir().unwrap();
        let lease = paths_only_lease(dir.path(), 27017);
        let front = SocksFront::start(lease, "db", 27017).await.unwrap();
        let addr = front.addr();
        // A closed local port: the driver's monitors, which start at once, are refused
        // there without resolving a name.
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .and_then(|l| l.local_addr())
            .unwrap()
            .port();
        let opts = ClientOptions::parse(format!("mongodb://127.0.0.1:{port}"))
            .await
            .unwrap();
        let backend: Arc<dyn MongoBackend> = Arc::new(DriverBackend::offline(opts, Some(front)));
        let clone = backend.clone(); // as an engine or a cancel handle holds it
        drop(backend);
        assert!(
            tokio::net::TcpStream::connect(addr).await.is_ok(),
            "open while a clone lives"
        );
        drop(clone);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while tokio::net::TcpStream::connect(addr).await.is_ok() {
            assert!(
                std::time::Instant::now() < deadline,
                "the front is still open"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    #[tokio::test]
    async fn the_ssh_proxy_and_srv() {
        let dir = tempfile::tempdir().unwrap();
        let lease = paths_only_lease(dir.path(), 27017);
        let front = SocksFront::start(lease.clone(), "db", 27017).await.unwrap();
        let mut t = target("app", TlsMode::VerifyFull, MongoParams::default());
        t.via = Some(lease.clone());
        let o = client_options(&t, Some(&front), Some("/x/ca.pem".into()))
            .await
            .unwrap();
        // The driver talks to the front, with its credentials, and to that one server only.
        let proxy = o.socks5_proxy.as_ref().unwrap();
        assert_eq!(
            (proxy.host.as_str(), proxy.port),
            ("127.0.0.1", Some(front.addr().port()))
        );
        assert_eq!(
            proxy.authentication,
            Some((front.username().to_owned(), front.password().to_owned()))
        );
        assert_eq!(o.direct_connection, Some(true));
        // The server's address (and so the certificate's name) stays the database's host.
        assert_eq!(
            o.hosts,
            [ServerAddress::Tcp {
                host: "db".into(),
                port: Some(27017)
            }]
        );
        assert!(matches!(&o.tls, Some(Tls::Enabled(_))));
        // Neither password shows when the options are formatted.
        let shown = format!("{o:?}");
        assert!(!shown.contains("user-pw-7d1c"), "{shown}");
        assert!(!shown.contains(front.password()), "{shown}");
        // SRV resolves to hosts the tunnel does not reach.
        let mut t = target(
            "app",
            TlsMode::VerifyFull,
            MongoParams {
                srv: true,
                ..Default::default()
            },
        );
        t.via = Some(lease);
        assert_eq!(
            client_options(&t, Some(&front), None).await.unwrap_err(),
            DbError::Connect(tr(Msg::MongoSrvWithSsh).into())
        );
    }

    #[test]
    fn ca_bundle_adds_the_connection_ca_to_the_system_roots() {
        if rustls_native_certs::load_native_certs().certs.is_empty() {
            eprintln!(
                "skipped: this machine has no system root certificates, which the bundle starts \
                 from"
            );
            return;
        }
        let ca_pem = include_str!("../../../tests/fixtures/tls/ca.pem");
        let dir = tempfile::tempdir().unwrap();
        let ca = test_ca(dir.path());
        let a = ca_bundle(dir.path(), Some(&ca)).unwrap();
        let name = a.file_name().unwrap().to_str().unwrap();
        assert!(
            name.len() == "mongo-ca-.pem".len() + 16
                && name.starts_with("mongo-ca-")
                && name.ends_with(".pem"),
            "{name}"
        );
        let text = std::fs::read_to_string(&a).unwrap();
        assert!(text.ends_with(ca_pem));
        assert!(text.matches("BEGIN CERTIFICATE").count() >= 2);
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&a).unwrap().permissions().mode() & 0o777,
            0o600
        );
        // Same contents, same file: reused, only its time renewed.
        assert_eq!(ca_bundle(dir.path(), Some(&ca)).unwrap(), a);
        assert_eq!(std::fs::read_to_string(&a).unwrap(), text);
        assert_ne!(ca_bundle(dir.path(), None).unwrap(), a);
        // No temporary file is left behind.
        assert!(std::fs::read_dir(dir.path()).unwrap().all(|e| !e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .ends_with(".tmp")));
        // A `tls_ca` without a certificate is an error, not a bundle that trusts nothing new.
        let junk = dir.path().join("junk.pem");
        std::fs::write(&junk, "not a certificate").unwrap();
        let e = ca_bundle(dir.path(), Some(&junk)).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::InvalidData);
        assert!(e.to_string().contains("junk.pem"), "{e}");
    }

    fn test_ca(dir: &Path) -> PathBuf {
        let ca = dir.join("mine.pem");
        std::fs::write(&ca, include_str!("../../../tests/fixtures/tls/ca.pem")).unwrap();
        ca
    }

    #[test]
    fn a_reused_bundle_is_touched() {
        let dir = tempfile::tempdir().unwrap();
        let ca = test_ca(dir.path());
        let path = ca_bundle(dir.path(), Some(&ca)).unwrap();
        let day_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(25 * 3600);
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(day_ago)
            .unwrap();
        assert_eq!(ca_bundle(dir.path(), Some(&ca)).unwrap(), path);
        let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
        assert!(modified.elapsed().unwrap() < std::time::Duration::from_secs(60));
    }

    #[test]
    fn a_connect_without_a_tunnel_removes_stale_bundles_once() {
        let dir = tempfile::tempdir().unwrap();
        let ca = test_ca(dir.path());
        let stale = |name: &str| {
            let p = dir.path().join(name);
            std::fs::write(&p, "x").unwrap();
            let day_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(25 * 3600);
            std::fs::File::options()
                .write(true)
                .open(&p)
                .unwrap()
                .set_modified(day_ago)
                .unwrap();
            p
        };
        let first = stale("mongo-ca-0123456789abcdef.pem");
        let cleaned = OnceLock::new();
        let bundle = prepare_ca_bundle(dir.path(), Some(&ca), &cleaned).unwrap();
        assert!(!first.exists() && bundle.exists());
        // Once per process: a later connect does not walk the directory again.
        let second = stale("mongo-ca-fedcba9876543210.pem");
        prepare_ca_bundle(dir.path(), Some(&ca), &cleaned).unwrap();
        assert!(second.exists());
    }
}
