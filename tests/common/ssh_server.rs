//! An SSH server, an SSH agent and a TCP echo server, all in process, for
//! the SSH tests (`tests/ssh_tunnel.rs`). Keys are made at test time from
//! fixed seeds; nothing here touches the real `~/.ssh` or agent.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use russh::keys::agent::client::AgentClient;
use russh::keys::ssh_key::certificate::{Builder, CertType};
use russh::keys::ssh_key::private::Ed25519Keypair;
use russh::keys::ssh_key::{Cipher, Kdf, LineEnding};
use russh::keys::{Certificate, PrivateKey, PublicKey};
use russh::server::{self, Auth, Msg, PublicKeyOffer, Session, VerifiedPublicKey};
use russh::{Channel, ChannelOpenFailure, MethodKind, MethodSet};
use tokio::net::{TcpListener, TcpStream, UnixListener};
use tokio::task::JoinHandle;

/// An ed25519 key made from `seed` (the same seed, the same key).
pub fn ed25519(seed: u8) -> PrivateKey {
    PrivateKey::from(Ed25519Keypair::from_seed(&[seed; 32]))
}

/// Writes `key` to `path` in the OpenSSH format (`0600`), encrypted with
/// `passphrase` when given, and its public key to `path.pub`. Encryption
/// uses a single bcrypt round so tests stay fast.
pub fn write_key(path: &Path, key: &PrivateKey, passphrase: Option<&str>) {
    let key = match passphrase {
        Some(p) => key
            .encrypt_with(
                Cipher::Aes256Ctr,
                Kdf::Bcrypt {
                    salt: vec![7; 16],
                    rounds: 1,
                },
                0x1234_5678,
                p,
            )
            .unwrap(),
        None => key.clone(),
    };
    let text = key.to_openssh(LineEnding::LF).unwrap();
    std::fs::write(path, text.as_bytes()).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let public = key.public_key().to_openssh().unwrap();
    let mut pub_path = path.as_os_str().to_owned();
    pub_path.push(".pub");
    std::fs::write(PathBuf::from(pub_path), format!("{public}\n")).unwrap();
}

/// A user certificate for `key`, valid for `principal` for an hour around
/// now, signed by `ca`.
pub fn user_certificate(ca: &PrivateKey, key: &PublicKey, principal: &str) -> Certificate {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let mut b = Builder::new([9u8; 16], key.key_data().clone(), now - 3600, now + 3600).unwrap();
    b.cert_type(CertType::User).unwrap();
    b.key_id("test").unwrap();
    b.valid_principal(principal).unwrap();
    b.sign(ca).unwrap()
}

/// One keyboard-interactive round: what the server asks and the answers
/// it expects.
#[derive(Debug, Clone)]
pub struct KbdRound {
    /// The round's name.
    pub name: String,
    /// The round's instruction.
    pub instruction: String,
    /// The questions, with their echo flag.
    pub prompts: Vec<(String, bool)>,
    /// The expected answers, one per question.
    pub answers: Vec<String>,
}

/// Whether the server opens `direct-tcpip` channels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForwardPolicy {
    /// Connect to the requested `host:port`.
    Allow,
    /// Refuse every channel (`AllowTcpForwarding no`).
    Refuse,
}

/// How a [`TestSshServer`] behaves.
#[derive(Debug, Clone)]
pub struct ServerOpts {
    /// The only user that may log in.
    pub user: String,
    /// The public keys it accepts.
    pub authorized: Vec<PublicKey>,
    /// A CA whose user certificates it accepts (`TrustedUserCAKeys`).
    pub trusted_ca: Option<PublicKey>,
    /// The password it accepts.
    pub password: Option<String>,
    /// Keyboard-interactive rounds; none turns the method off.
    pub kbd_rounds: Vec<KbdRound>,
    /// Methods that must all succeed (`AuthenticationMethods a,b`); empty:
    /// any one is enough.
    pub require: Vec<&'static str>,
    /// What it does with `direct-tcpip`.
    pub forward: ForwardPolicy,
    /// Failed attempts before it disconnects (`MaxAuthTries`).
    pub max_auth_tries: u32,
    /// Disconnects with this message right after refusing a password or
    /// a keyboard-interactive answer (Dropbear's "Max auth tries
    /// reached", appliances that allow one try).
    pub disconnect_after_reject: Option<&'static str>,
}

impl Default for ServerOpts {
    fn default() -> ServerOpts {
        ServerOpts {
            user: "dbtui".into(),
            authorized: Vec::new(),
            trusted_ca: None,
            password: None,
            kbd_rounds: Vec::new(),
            require: Vec::new(),
            forward: ForwardPolicy::Allow,
            max_auth_tries: 6,
            disconnect_after_reject: None,
        }
    }
}

/// An SSH server on `127.0.0.1`, with a host key of its own.
pub struct TestSshServer {
    addr: SocketAddr,
    host_key: PublicKey,
    logins: Arc<AtomicUsize>,
    open: Arc<AtomicUsize>,
    sessions: Arc<Mutex<Vec<server::Handle>>>,
    give_up: Arc<Mutex<Option<Duration>>>,
    accept: JoinHandle<()>,
}

/// Makes each server's host key different.
static NEXT_HOST_SEED: AtomicU8 = AtomicU8::new(200);

impl TestSshServer {
    /// Starts a server on `127.0.0.1:0`.
    pub async fn start(opts: ServerOpts) -> TestSshServer {
        let host = ed25519(NEXT_HOST_SEED.fetch_add(1, Ordering::Relaxed));
        let host_key = host.public_key().clone();
        let opts = Arc::new(opts);
        let config = Arc::new(server::Config {
            keys: vec![host],
            methods: method_set(&offered(&opts, &[])),
            auth_rejection_time: Duration::from_millis(5),
            auth_rejection_time_initial: Some(Duration::ZERO),
            max_auth_attempts: opts.max_auth_tries as usize,
            inactivity_timeout: None,
            ..Default::default()
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let logins = Arc::new(AtomicUsize::new(0));
        let open = Arc::new(AtomicUsize::new(0));
        let sessions = Arc::new(Mutex::new(Vec::new()));
        let give_up = Arc::new(Mutex::new(None));
        let accept = {
            let logins = logins.clone();
            let open = open.clone();
            let sessions = sessions.clone();
            let give_up = give_up.clone();
            tokio::spawn(async move {
                while let Ok((stream, _)) = listener.accept().await {
                    let own_handle = Arc::new(Mutex::new(None));
                    let handler = Conn {
                        opts: opts.clone(),
                        logins: logins.clone(),
                        done: Vec::new(),
                        round: 0,
                        give_up: give_up.clone(),
                        handle: own_handle.clone(),
                    };
                    let config = config.clone();
                    let sessions = sessions.clone();
                    let open = open.clone();
                    open.fetch_add(1, Ordering::SeqCst);
                    tokio::spawn(async move {
                        if let Ok(running) = server::run_stream(config, stream, handler).await {
                            *own_handle.lock().unwrap() = Some(running.handle());
                            sessions.lock().unwrap().push(running.handle());
                            let _ = running.await;
                        }
                        open.fetch_sub(1, Ordering::SeqCst);
                    });
                }
            })
        };
        TestSshServer {
            addr,
            host_key,
            logins,
            open,
            sessions,
            give_up,
            accept,
        }
    }

    /// Where it listens.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Its port.
    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    /// Its host key.
    pub fn host_key(&self) -> PublicKey {
        self.host_key.clone()
    }

    /// Successful logins so far.
    pub fn logins(&self) -> usize {
        self.logins.load(Ordering::SeqCst)
    }

    /// Connections accepted that have not ended yet.
    pub fn connections(&self) -> usize {
        self.open.load(Ordering::SeqCst)
    }

    /// Waits until no connection is open, for at most `limit`; whether
    /// none is.
    pub async fn wait_closed(&self, limit: Duration) -> bool {
        let start = tokio::time::Instant::now();
        while self.connections() > 0 {
            if start.elapsed() > limit {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        true
    }

    /// From now on, closes each connection `after` sending it a
    /// keyboard-interactive round (sshd's `LoginGraceTime` running out
    /// while the user answers); `None` stops it.
    pub fn give_up_after_round(&self, after: Option<Duration>) {
        *self.give_up.lock().unwrap() = after;
    }

    /// Drops every open connection.
    pub async fn kill_connections(&self) {
        let sessions: Vec<server::Handle> = self.sessions.lock().unwrap().drain(..).collect();
        for s in sessions {
            let _ = s
                .disconnect(
                    russh::Disconnect::ByApplication,
                    "killed".into(),
                    String::new(),
                )
                .await;
        }
    }
}

impl Drop for TestSshServer {
    fn drop(&mut self) {
        self.accept.abort();
    }
}

/// The methods the server lists after `done` succeeded, like sshd's
/// `AuthenticationMethods`: without `require`, every configured method;
/// with it, only the next method of the chain.
fn offered(opts: &ServerOpts, done: &[&'static str]) -> Vec<&'static str> {
    let configured = |m: &str| match m {
        "publickey" => !opts.authorized.is_empty() || opts.trusted_ca.is_some(),
        "keyboard-interactive" => !opts.kbd_rounds.is_empty(),
        "password" => opts.password.is_some(),
        _ => false,
    };
    if opts.require.is_empty() {
        ["publickey", "keyboard-interactive", "password"]
            .into_iter()
            .filter(|m| configured(m))
            .collect()
    } else {
        opts.require
            .iter()
            .copied()
            .find(|m| !done.contains(m))
            .filter(|m| configured(m))
            .into_iter()
            .collect()
    }
}

fn method_set(names: &[&str]) -> MethodSet {
    let kinds: Vec<MethodKind> = names
        .iter()
        .filter_map(|m| match *m {
            "publickey" => Some(MethodKind::PublicKey),
            "keyboard-interactive" => Some(MethodKind::KeyboardInteractive),
            "password" => Some(MethodKind::Password),
            _ => None,
        })
        .collect();
    MethodSet::from(&kinds[..])
}

/// One client connection.
struct Conn {
    opts: Arc<ServerOpts>,
    logins: Arc<AtomicUsize>,
    /// Methods that succeeded (for `require`).
    done: Vec<&'static str>,
    /// The keyboard-interactive round being answered.
    round: usize,
    /// See [`TestSshServer::give_up_after_round`].
    give_up: Arc<Mutex<Option<Duration>>>,
    /// This connection's session, once running.
    handle: Arc<Mutex<Option<server::Handle>>>,
}

impl Conn {
    fn reject(&self) -> Auth {
        Auth::Reject {
            proceed_with_methods: Some(method_set(&offered(&self.opts, &self.done))),
            partial_success: false,
        }
    }

    /// Refuses a password or keyboard-interactive answer, then hangs up
    /// when [`ServerOpts::disconnect_after_reject`] says so (the refusal
    /// goes out first: the session sends it before it reads the handle's
    /// disconnect).
    fn refuse_answer(&self) -> Auth {
        if let Some(message) = self.opts.disconnect_after_reject {
            let handle = self.handle.lock().unwrap().clone();
            if let Some(h) = handle {
                tokio::spawn(async move {
                    let _ = h
                        .disconnect(
                            russh::Disconnect::ByApplication,
                            message.into(),
                            String::new(),
                        )
                        .await;
                });
            }
        }
        self.reject()
    }

    /// Whether `method` may be tried now (listed in the current offer).
    fn allowed(&self, method: &str) -> bool {
        offered(&self.opts, &self.done).contains(&method)
    }

    /// `method` succeeded: in, on to the next method of the chain (partial
    /// success), or refused when the chain does not want it now.
    fn passed(&mut self, method: &'static str) -> Auth {
        if !self.allowed(method) {
            return self.reject();
        }
        if self.opts.require.is_empty() {
            return Auth::Accept;
        }
        self.done.push(method);
        if self.opts.require.iter().all(|m| self.done.contains(m)) {
            Auth::Accept
        } else {
            Auth::Reject {
                proceed_with_methods: Some(method_set(&offered(&self.opts, &self.done))),
                partial_success: true,
            }
        }
    }

    fn round_prompt(&self) -> Auth {
        if let Some(after) = *self.give_up.lock().unwrap() {
            let handle = self.handle.clone();
            tokio::spawn(async move {
                tokio::time::sleep(after).await;
                let handle = handle.lock().unwrap().clone();
                if let Some(h) = handle {
                    let _ = h
                        .disconnect(
                            russh::Disconnect::ByApplication,
                            "Timeout before authentication".into(),
                            String::new(),
                        )
                        .await;
                }
            });
        }
        let r = &self.opts.kbd_rounds[self.round];
        Auth::Partial {
            name: r.name.clone().into(),
            instructions: r.instruction.clone().into(),
            prompts: r
                .prompts
                .iter()
                .map(|(p, echo)| (p.clone().into(), *echo))
                .collect::<Vec<_>>()
                .into(),
        }
    }
}

impl server::Handler for Conn {
    type Error = russh::Error;

    async fn auth_none(&mut self, _user: &str) -> Result<Auth, Self::Error> {
        Ok(self.reject())
    }

    async fn auth_publickey_offered(
        &mut self,
        user: &str,
        offer: PublicKeyOffer<'_>,
    ) -> Result<Auth, Self::Error> {
        // A certificate is offered by the key it certifies: let it through
        // to the certificate check when a CA is trusted.
        let known = self
            .opts
            .authorized
            .iter()
            .any(|k| k.key_data() == offer.public_key.key_data());
        let candidate = known || self.opts.trusted_ca.is_some();
        if user == self.opts.user && candidate && self.allowed("publickey") {
            Ok(Auth::Accept)
        } else {
            Ok(self.reject())
        }
    }

    async fn auth_publickey(
        &mut self,
        user: &str,
        key: VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        let known = self
            .opts
            .authorized
            .iter()
            .any(|k| k.key_data() == key.public_key.key_data());
        if user == self.opts.user && known {
            Ok(self.passed("publickey"))
        } else {
            Ok(self.reject())
        }
    }

    async fn auth_openssh_certificate(
        &mut self,
        user: &str,
        cert: &Certificate,
    ) -> Result<Auth, Self::Error> {
        let signed = self
            .opts
            .trusted_ca
            .as_ref()
            .is_some_and(|ca| ca.key_data() == cert.signature_key());
        let named = cert.valid_principals().iter().any(|p| p == user);
        if user == self.opts.user && signed && named {
            Ok(self.passed("publickey"))
        } else {
            Ok(self.reject())
        }
    }

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        if user == self.opts.user && self.opts.password.as_deref() == Some(password) {
            Ok(self.passed("password"))
        } else {
            Ok(self.refuse_answer())
        }
    }

    async fn auth_keyboard_interactive<'a>(
        &'a mut self,
        user: &str,
        _submethods: &str,
        response: Option<server::Response<'a>>,
    ) -> Result<Auth, Self::Error> {
        if user != self.opts.user || !self.allowed("keyboard-interactive") {
            return Ok(self.reject());
        }
        let Some(response) = response else {
            self.round = 0;
            return Ok(self.round_prompt());
        };
        let given: Vec<String> = response
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .collect();
        if given != self.opts.kbd_rounds[self.round].answers {
            return Ok(self.refuse_answer());
        }
        self.round += 1;
        if self.round < self.opts.kbd_rounds.len() {
            Ok(self.round_prompt())
        } else {
            Ok(self.passed("keyboard-interactive"))
        }
    }

    async fn auth_succeeded(&mut self, _session: &mut Session) -> Result<(), Self::Error> {
        self.logins.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<Msg>,
        host_to_connect: &str,
        port_to_connect: u32,
        _originator_address: &str,
        _originator_port: u32,
        reply: server::ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        if self.opts.forward == ForwardPolicy::Refuse {
            reply
                .reject(ChannelOpenFailure::AdministrativelyProhibited)
                .await;
            return Ok(());
        }
        let target = format!("{host_to_connect}:{port_to_connect}");
        match TcpStream::connect(target).await {
            Ok(mut tcp) => {
                reply.accept().await;
                tokio::spawn(async move {
                    let mut stream = channel.into_stream();
                    let _ = tokio::io::copy_bidirectional(&mut stream, &mut tcp).await;
                });
            }
            Err(_) => reply.reject(ChannelOpenFailure::ConnectFailed).await,
        }
        Ok(())
    }
}

/// An SSH agent on a Unix socket.
pub struct TestAgent {
    path: PathBuf,
    serve: JoinHandle<()>,
}

impl TestAgent {
    /// Starts an empty agent listening on `dir/agent.sock`.
    pub async fn start(dir: &Path) -> TestAgent {
        let path = dir.join("agent.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let incoming = Box::pin(futures_util::stream::unfold(listener, |l| async move {
            let next = l.accept().await.map(|(s, _)| s);
            Some((next, l))
        }));
        let serve = tokio::spawn(async move {
            let _ = russh::keys::agent::server::serve(incoming, ()).await;
        });
        TestAgent { path, serve }
    }

    /// The socket.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Adds `key` to the agent.
    pub async fn add(&self, key: &PrivateKey) {
        let mut client = AgentClient::connect_uds(&self.path).await.unwrap();
        client.add_identity(key, &[]).await.unwrap();
    }
}

impl Drop for TestAgent {
    fn drop(&mut self) {
        self.serve.abort();
    }
}

/// A TCP server that sends back whatever it receives.
pub async fn echo_server() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            tokio::spawn(async move {
                let (mut r, mut w) = s.split();
                let _ = tokio::io::copy(&mut r, &mut w).await;
            });
        }
    });
    addr
}
