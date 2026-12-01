//! The SSH login of one hop against an in-process `russh` server: host key
//! checks, prompts, the pausable time limit, public key authentication
//! (agent, key files, passphrases and certificates), passwords,
//! keyboard-interactive rounds and several factors.

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use databasetui::config::connections::PasswordMode;
use databasetui::i18n::{self, tr, trf, Locale, Msg};
use databasetui::secrets::{MemorySecretStore, Secret, SecretStore, Secrets, SshSecretKind};
use databasetui::ssh::config::{resolve, Overrides, ResolvedHost};
use databasetui::ssh::hop::{login, EstablishCtx, Login};
use databasetui::ssh::known_hosts;
use databasetui::ssh::prompt::ScriptedPrompter;
use databasetui::ssh::{HopLabel, Method, PromptAnswer, PromptRequest, SshEnv, SshError};
use tempfile::TempDir;

use common::ssh_server::{
    ed25519, user_certificate, write_key, KbdRound, ServerOpts, TestAgent, TestSshServer,
};

const CONN: &str = "c";

/// A home directory with an `ssh_config` whose `Host test` points at the
/// server, plus whatever `extra` lines are given.
struct Home {
    dir: TempDir,
    env: SshEnv,
}

impl Home {
    fn new() -> Home {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".ssh")).unwrap();
        let env = SshEnv::isolated(dir.path());
        Home { dir, env }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn known_hosts(&self) -> PathBuf {
        self.path(".ssh/known_hosts")
    }

    fn resolve(&self, server: &TestSshServer, extra: &str) -> ResolvedHost {
        let config = format!(
            "Host test\n  HostName 127.0.0.1\n  Port {}\n  User dbtui\n{extra}",
            server.port()
        );
        std::fs::write(self.path(".ssh/config"), config).unwrap();
        resolve("test", &Overrides::default(), &self.env).unwrap()
    }

    /// Records the server's host key, so no host key question comes up.
    fn trust(&self, server: &TestSshServer) {
        let name = format!("[127.0.0.1]:{}", server.port());
        known_hosts::append(&self.known_hosts(), &name, &server.host_key(), false).unwrap();
    }

    fn ctx(&self, secrets: &Secrets, prompter: &Arc<ScriptedPrompter>) -> EstablishCtx {
        self.ctx_mode(secrets, prompter, PasswordMode::Keyring)
    }

    fn ctx_mode(
        &self,
        secrets: &Secrets,
        prompter: &Arc<ScriptedPrompter>,
        mode: PasswordMode,
    ) -> EstablishCtx {
        EstablishCtx::new(
            self.env.clone(),
            secrets.clone(),
            CONN,
            mode,
            prompter.clone(),
            Duration::from_secs(5),
        )
    }
}

fn secrets() -> Secrets {
    Secrets::new(Arc::new(MemorySecretStore::new()))
}

fn prompter(answers: Vec<PromptAnswer>) -> Arc<ScriptedPrompter> {
    Arc::new(ScriptedPrompter::new(answers))
}

fn secret(s: &str) -> PromptAnswer {
    PromptAnswer::Secret(Secret::new(s.into()))
}

fn hop(server: &TestSshServer) -> HopLabel {
    HopLabel {
        user: "dbtui".into(),
        host: "127.0.0.1".into(),
        port: server.port(),
        via: None,
    }
}

/// A server that accepts the key of seed 1, and that key written to
/// `id_test` in `home`.
async fn key_server(home: &Home) -> (TestSshServer, PathBuf) {
    let key = ed25519(1);
    let server = TestSshServer::start(ServerOpts {
        authorized: vec![key.public_key().clone()],
        ..Default::default()
    })
    .await;
    let path = home.path(".ssh/id_test");
    write_key(&path, &key, None);
    (server, path)
}

fn identity(path: &Path) -> String {
    format!("  IdentityFile {}\n", path.display())
}

async fn try_login(r: &ResolvedHost, ctx: &EstablishCtx) -> Result<Login, SshError> {
    tokio::time::timeout(Duration::from_secs(20), login(r, ctx))
        .await
        .expect("login hung")
}

#[tokio::test]
async fn host_key_unknown_trust_and_decline() {
    let home = Home::new();
    let (server, key) = key_server(&home).await;
    let r = home.resolve(&server, &identity(&key));
    let p = prompter(vec![PromptAnswer::Trust]);
    let login = try_login(&r, &home.ctx(&secrets(), &p)).await.unwrap();
    assert_eq!(login.method(), Some(&Method::Key(key.clone())));
    assert_eq!(login.host_key_algorithm(), "ssh-ed25519");
    let name = format!("[127.0.0.1]:{}", server.port());
    assert_eq!(
        p.requests(),
        vec![PromptRequest::HostKey {
            hop: hop(&server),
            host_key_name: name.clone(),
            algorithm: "ssh-ed25519".into(),
            fingerprint_sha256: known_hosts::fingerprint(&server.host_key()),
            save_to: home.known_hosts(),
        }]
    );
    let saved = std::fs::read_to_string(home.known_hosts()).unwrap();
    assert!(
        saved.starts_with(&format!("{name} ssh-ed25519 ")),
        "{saved}"
    );
    assert_eq!(
        known_hosts::check(&[home.known_hosts()], &name, &server.host_key()),
        known_hosts::HostKeyStatus::Trusted
    );

    let home = Home::new();
    let (server, key) = key_server(&home).await;
    let r = home.resolve(&server, &identity(&key));
    let p = prompter(vec![PromptAnswer::Declined]);
    let err = try_login(&r, &home.ctx(&secrets(), &p))
        .await
        .err()
        .unwrap();
    assert_eq!(err, SshError::HostKeyRejected { hop: hop(&server) });
    assert_eq!(p.requests().len(), 1);
    assert!(!home.known_hosts().exists());
    assert_eq!(server.logins(), 0);
}

#[tokio::test]
async fn host_key_changed_never_asks() {
    let home = Home::new();
    let (server, key) = key_server(&home).await;
    let name = format!("[127.0.0.1]:{}", server.port());
    let other = ed25519(99).public_key().clone();
    known_hosts::append(&home.known_hosts(), &name, &other, false).unwrap();
    let r = home.resolve(&server, &identity(&key));
    let p = prompter(vec![PromptAnswer::Trust]);
    let err = try_login(&r, &home.ctx(&secrets(), &p))
        .await
        .err()
        .unwrap();
    match err {
        SshError::HostKeyChanged { hop: h, change } => {
            assert_eq!(h, hop(&server));
            assert_eq!(change.file, home.known_hosts());
            assert_eq!(change.line, 1);
            assert_eq!(
                change.fingerprint,
                known_hosts::fingerprint(&server.host_key())
            );
            assert_eq!(change.known, vec![known_hosts::fingerprint(&other)]);
        }
        other => panic!("{other:?}"),
    }
    assert!(p.requests().is_empty());
}

#[tokio::test]
async fn host_key_revoked_is_an_error() {
    let home = Home::new();
    let (server, key) = key_server(&home).await;
    let name = format!("[127.0.0.1]:{}", server.port());
    let line = format!(
        "@revoked {name} {}\n",
        server.host_key().to_openssh().unwrap()
    );
    std::fs::write(home.known_hosts(), line).unwrap();
    let r = home.resolve(&server, &identity(&key));
    let p = prompter(vec![PromptAnswer::Trust]);
    let err = try_login(&r, &home.ctx(&secrets(), &p))
        .await
        .err()
        .unwrap();
    assert!(matches!(err, SshError::HostKeyRevoked { .. }), "{err:?}");
    assert!(p.requests().is_empty());
}

#[tokio::test]
async fn strict_yes_and_accept_new() {
    let home = Home::new();
    let (server, key) = key_server(&home).await;
    let r = home.resolve(
        &server,
        &format!("{}  StrictHostKeyChecking yes\n", identity(&key)),
    );
    let p = prompter(vec![PromptAnswer::Trust]);
    let err = try_login(&r, &home.ctx(&secrets(), &p))
        .await
        .err()
        .unwrap();
    assert_eq!(
        err,
        SshError::HostKeyUnknown {
            hop: hop(&server),
            fingerprint: known_hosts::fingerprint(&server.host_key()),
        }
    );
    assert!(p.requests().is_empty());
    assert!(!home.known_hosts().exists());

    let r = home.resolve(
        &server,
        &format!("{}  StrictHostKeyChecking accept-new\n", identity(&key)),
    );
    let login = try_login(&r, &home.ctx(&secrets(), &p)).await.unwrap();
    assert_eq!(login.method(), Some(&Method::Key(key)));
    assert!(p.requests().is_empty());
    let name = format!("[127.0.0.1]:{}", server.port());
    assert_eq!(
        known_hosts::check(&[home.known_hosts()], &name, &server.host_key()),
        known_hosts::HostKeyStatus::Trusted
    );
}

#[tokio::test]
async fn unsaved_host_key_is_trusted_for_this_run_with_a_warning() {
    i18n::init(Locale::PtBr);
    let home = Home::new();
    let (server, key) = key_server(&home).await;
    // A directory where the file should be: the write fails.
    std::fs::create_dir_all(home.path("kh-dir")).unwrap();
    let r = home.resolve(
        &server,
        &format!(
            "{}  StrictHostKeyChecking accept-new\n  UserKnownHostsFile {}\n",
            identity(&key),
            home.path("kh-dir").display()
        ),
    );
    let p = prompter(vec![]);
    let ctx = home.ctx(&secrets(), &p);
    let login = try_login(&r, &ctx).await.unwrap();
    let w = login.warnings();
    assert_eq!(w.len(), 1, "{w:?}");
    assert!(
        w[0].contains(&home.path("kh-dir").display().to_string()),
        "{w:?}"
    );

    // Still trusted on the next login of this run, with `ask` and no
    // question.
    let r = home.resolve(
        &server,
        &format!(
            "{}  UserKnownHostsFile {}\n",
            identity(&key),
            home.path("kh-dir").display()
        ),
    );
    try_login(&r, &ctx).await.unwrap();
    assert!(p.requests().is_empty());
}

#[tokio::test]
async fn agent_key_auth() {
    let home = Home::new();
    let key = ed25519(1);
    let server = TestSshServer::start(ServerOpts {
        authorized: vec![key.public_key().clone()],
        ..Default::default()
    })
    .await;
    let agent = TestAgent::start(home.dir.path()).await;
    agent.add(&ed25519(5)).await;
    agent.add(&key).await;
    home.trust(&server);
    let r = home.resolve(
        &server,
        &format!("  IdentityAgent {}\n", agent.path().display()),
    );
    let p = prompter(vec![]);
    let login = try_login(&r, &home.ctx(&secrets(), &p)).await.unwrap();
    assert_eq!(login.method(), Some(&Method::Agent));
    assert!(login.warnings().is_empty(), "{:?}", login.warnings());
    assert_eq!(server.logins(), 1);
    assert!(!login.is_closed());
}

#[tokio::test]
async fn unreachable_agent_warns_and_login_goes_on() {
    i18n::init(Locale::PtBr);
    let home = Home::new();
    let (server, key) = key_server(&home).await;
    home.trust(&server);
    let r = home.resolve(
        &server,
        &format!(
            "{}  IdentityAgent {}\n",
            identity(&key),
            home.path("no-agent.sock").display()
        ),
    );
    let p = prompter(vec![]);
    let login = try_login(&r, &home.ctx(&secrets(), &p)).await.unwrap();
    assert_eq!(login.method(), Some(&Method::Key(key)));
    let prefix = trf(Msg::SshAgentFailed, &[("msg", &"")]);
    assert!(
        login
            .warnings()
            .iter()
            .any(|w| w.contains(prefix.trim_end())),
        "{:?}",
        login.warnings()
    );
}

#[tokio::test]
async fn encrypted_key_passphrase() {
    let home = Home::new();
    let key = ed25519(1);
    let server = TestSshServer::start(ServerOpts {
        authorized: vec![key.public_key().clone()],
        ..Default::default()
    })
    .await;
    let path = home.path(".ssh/id_test");
    write_key(&path, &key, Some("certa"));
    home.trust(&server);
    let r = home.resolve(&server, &identity(&path));
    let p = prompter(vec![secret("errada"), secret("certa")]);
    let s = secrets();
    let mut login = try_login(&r, &home.ctx(&s, &p)).await.unwrap();
    assert_eq!(login.method(), Some(&Method::Key(path.clone())));
    let asked = |retry| PromptRequest::Passphrase {
        hop: hop(&server),
        key_path: path.clone(),
        retry,
    };
    assert_eq!(p.requests(), vec![asked(false), asked(true)]);

    let owner = std::fs::canonicalize(&path).unwrap().display().to_string();
    let kept = s
        .ssh_lookup(CONN, SshSecretKind::Passphrase, &owner)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(kept.expose(), "certa");
    let to_store = login.take_secrets();
    assert_eq!(to_store.len(), 1);
    assert_eq!(to_store[0].0, SshSecretKind::Passphrase);
    assert_eq!(to_store[0].1, owner);
    assert_eq!(to_store[0].2.expose(), "certa");
}

#[tokio::test]
async fn stored_passphrase_is_used_without_asking() {
    let home = Home::new();
    let key = ed25519(1);
    let server = TestSshServer::start(ServerOpts {
        authorized: vec![key.public_key().clone()],
        ..Default::default()
    })
    .await;
    let path = home.path(".ssh/id_test");
    write_key(&path, &key, Some("certa"));
    home.trust(&server);
    let owner = std::fs::canonicalize(&path).unwrap().display().to_string();
    let s = secrets();
    s.ssh_store(
        CONN,
        SshSecretKind::Passphrase,
        &owner,
        Secret::new("certa".into()),
    )
    .await
    .unwrap();
    let r = home.resolve(&server, &identity(&path));
    let p = prompter(vec![]);
    let mut login = try_login(&r, &home.ctx(&s, &p)).await.unwrap();
    assert!(p.requests().is_empty());
    assert!(
        login.take_secrets().is_empty(),
        "unchanged: nothing to store again"
    );
}

#[tokio::test]
async fn wrong_stored_passphrase_then_declined_fails_without_looping() {
    let home = Home::new();
    let key = ed25519(1);
    let server = TestSshServer::start(ServerOpts {
        authorized: vec![key.public_key().clone()],
        ..Default::default()
    })
    .await;
    let path = home.path(".ssh/id_test");
    write_key(&path, &key, Some("certa"));
    home.trust(&server);
    let owner = std::fs::canonicalize(&path).unwrap().display().to_string();
    let s = secrets();
    s.ssh_remember(
        CONN,
        SshSecretKind::Passphrase,
        &owner,
        Secret::new("velha".into()),
    );
    let r = home.resolve(&server, &identity(&path));
    let p = prompter(vec![PromptAnswer::Declined]);
    let err = try_login(&r, &home.ctx(&s, &p)).await.err().unwrap();
    assert!(matches!(err, SshError::AuthFailed { .. }), "{err:?}");
    assert_eq!(
        p.requests(),
        vec![PromptRequest::Passphrase {
            hop: hop(&server),
            key_path: path,
            retry: true,
        }]
    );
}

#[tokio::test]
async fn certificate_auth() {
    let home = Home::new();
    let ca = ed25519(40);
    let key = ed25519(41);
    let server = TestSshServer::start(ServerOpts {
        trusted_ca: Some(ca.public_key().clone()),
        ..Default::default()
    })
    .await;
    let path = home.path(".ssh/id_cert");
    write_key(&path, &key, None);
    let cert = user_certificate(&ca, key.public_key(), "dbtui");
    std::fs::write(
        home.path(".ssh/id_cert-cert.pub"),
        cert.to_openssh().unwrap() + "\n",
    )
    .unwrap();
    home.trust(&server);
    let r = home.resolve(&server, &identity(&path));
    let p = prompter(vec![]);
    let login = try_login(&r, &home.ctx(&secrets(), &p)).await.unwrap();
    assert_eq!(login.method(), Some(&Method::Certificate(path)));
}

#[tokio::test]
async fn certificate_file_is_paired_with_its_key() {
    let home = Home::new();
    let ca = ed25519(40);
    let key = ed25519(42);
    let server = TestSshServer::start(ServerOpts {
        trusted_ca: Some(ca.public_key().clone()),
        ..Default::default()
    })
    .await;
    let path = home.path(".ssh/id_other");
    write_key(&path, &key, None);
    let cert = user_certificate(&ca, key.public_key(), "dbtui");
    let cert_path = home.path("certs/mine.pub");
    std::fs::create_dir_all(home.path("certs")).unwrap();
    std::fs::write(&cert_path, cert.to_openssh().unwrap() + "\n").unwrap();
    home.trust(&server);
    let r = home.resolve(
        &server,
        &format!(
            "{}  CertificateFile {}\n",
            identity(&path),
            cert_path.display()
        ),
    );
    let p = prompter(vec![]);
    let login = try_login(&r, &home.ctx(&secrets(), &p)).await.unwrap();
    assert_eq!(login.method(), Some(&Method::Certificate(path)));
}

#[tokio::test]
async fn too_many_failures_hint() {
    i18n::init(Locale::PtBr);
    let home = Home::new();
    let server = TestSshServer::start(ServerOpts {
        authorized: vec![ed25519(1).public_key().clone()],
        max_auth_tries: 2,
        ..Default::default()
    })
    .await;
    let agent = TestAgent::start(home.dir.path()).await;
    for seed in [11, 12, 13] {
        agent.add(&ed25519(seed)).await;
    }
    home.trust(&server);
    let r = home.resolve(
        &server,
        &format!("  IdentityAgent {}\n", agent.path().display()),
    );
    let p = prompter(vec![]);
    let err = try_login(&r, &home.ctx(&secrets(), &p))
        .await
        .err()
        .unwrap();
    assert!(matches!(err, SshError::AuthFailed { .. }), "{err:?}");
    let text = err.localized();
    assert!(text.contains(tr(Msg::SshAuthTooMany)), "{text}");
    assert!(tr(Msg::SshAuthTooMany).contains("IdentitiesOnly"));
}

#[tokio::test]
async fn deadline_pauses_while_prompting() {
    let home = Home::new();
    let key = ed25519(1);
    let server = TestSshServer::start(ServerOpts {
        authorized: vec![key.public_key().clone()],
        ..Default::default()
    })
    .await;
    let path = home.path(".ssh/id_test");
    write_key(&path, &key, Some("certa"));
    let r = home.resolve(&server, &format!("{}  ConnectTimeout 1\n", identity(&path)));
    // Each answer takes longer than the whole time limit.
    let p = Arc::new(
        ScriptedPrompter::new(vec![PromptAnswer::Trust, secret("certa")])
            .with_delay(Duration::from_millis(1500)),
    );
    let login = try_login(&r, &home.ctx(&secrets(), &p)).await.unwrap();
    assert_eq!(login.method(), Some(&Method::Key(path)));
    assert_eq!(p.requests().len(), 2);
}

/// A bare `russh` client that trusts any host key, to look at what the
/// test server offers.
struct AnyHost;

impl russh::client::Handler for AnyHost {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        _key: &russh::keys::PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        Ok(true)
    }
}

#[tokio::test]
async fn test_server_offers_one_step_of_the_chain_at_a_time() {
    use russh::client::{AuthResult, KeyboardInteractiveAuthResponse as Kbd};
    use russh::keys::PrivateKeyWithHashAlg;
    use russh::MethodKind;

    let key = ed25519(1);
    let server = TestSshServer::start(ServerOpts {
        authorized: vec![key.public_key().clone()],
        password: Some("pw".into()),
        kbd_rounds: vec![KbdRound {
            name: String::new(),
            instruction: String::new(),
            prompts: vec![("Verification code: ".into(), false)],
            answers: vec!["123456".into()],
        }],
        require: vec!["publickey", "keyboard-interactive"],
        ..Default::default()
    })
    .await;
    let mut c = russh::client::connect(
        Arc::new(russh::client::Config::default()),
        server.addr(),
        AnyHost,
    )
    .await
    .unwrap();
    let offered = |r: AuthResult| match r {
        AuthResult::Failure {
            remaining_methods,
            partial_success,
        } => (remaining_methods.to_vec(), partial_success),
        AuthResult::Success => panic!("let in too early"),
    };

    // Only the first step of the chain is offered.
    let none = c.authenticate_none("dbtui").await.unwrap();
    assert_eq!(offered(none), (vec![MethodKind::PublicKey], false));
    // Methods out of order, or outside the chain, are refused even with
    // the right credentials, and the offer does not move.
    let pw = c.authenticate_password("dbtui", "pw").await.unwrap();
    assert_eq!(offered(pw), (vec![MethodKind::PublicKey], false));
    match c
        .authenticate_keyboard_interactive_start("dbtui", None)
        .await
        .unwrap()
    {
        Kbd::Failure {
            remaining_methods,
            partial_success,
        } => assert_eq!(
            (remaining_methods.to_vec(), partial_success),
            (vec![MethodKind::PublicKey], false)
        ),
        other => panic!("{other:?}"),
    }

    // The key passes the first step: partial success, then only the
    // second step is offered.
    let signed = PrivateKeyWithHashAlg::new(Arc::new(key), None);
    let pk = c.authenticate_publickey("dbtui", signed).await.unwrap();
    assert_eq!(offered(pk), (vec![MethodKind::KeyboardInteractive], true));
    let pw = c.authenticate_password("dbtui", "pw").await.unwrap();
    assert_eq!(offered(pw), (vec![MethodKind::KeyboardInteractive], false));
    assert_eq!(server.logins(), 0);

    let round = c
        .authenticate_keyboard_interactive_start("dbtui", None)
        .await
        .unwrap();
    assert!(matches!(round, Kbd::InfoRequest { .. }), "{round:?}");
    let done = c
        .authenticate_keyboard_interactive_respond(vec!["123456".into()])
        .await
        .unwrap();
    assert!(matches!(done, Kbd::Success), "{done:?}");
    // `auth_succeeded` runs in the server's session task.
    for _ in 0..100 {
        if server.logins() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(server.logins(), 1);
}

/// `user@host:port` of the test server's hop: the owner of its password.
fn password_owner(server: &TestSshServer) -> String {
    format!("dbtui@127.0.0.1:{}", server.port())
}

fn round(prompt: &str, answer: &str) -> KbdRound {
    KbdRound {
        name: String::new(),
        instruction: String::new(),
        prompts: vec![(prompt.into(), false)],
        answers: vec![answer.into()],
    }
}

fn otp_request(server: &TestSshServer) -> PromptRequest {
    PromptRequest::KeyboardInteractive {
        hop: hop(server),
        name: String::new(),
        instruction: String::new(),
        prompts: vec![("Verification code: ".into(), false)],
    }
}

fn otp(code: &str) -> PromptAnswer {
    PromptAnswer::Answers(vec![Secret::new(code.into())])
}

/// The stored secrets, as `(kind, owner, secret)` triples.
fn exposed(secrets: Vec<(SshSecretKind, String, Secret)>) -> Vec<(SshSecretKind, String, String)> {
    secrets
        .into_iter()
        .map(|(kind, owner, s)| (kind, owner, s.expose().to_owned()))
        .collect()
}

async fn password_server(home: &Home) -> TestSshServer {
    let server = TestSshServer::start(ServerOpts {
        password: Some("pw".into()),
        ..Default::default()
    })
    .await;
    home.trust(&server);
    server
}

#[tokio::test]
async fn password_auth_and_store() {
    let home = Home::new();
    let server = password_server(&home).await;
    let r = home.resolve(&server, "");
    let p = prompter(vec![secret("pw")]);
    let s = secrets();
    let mut login = try_login(&r, &home.ctx(&s, &p)).await.unwrap();
    assert_eq!(login.method(), Some(&Method::Password));
    assert_eq!(
        p.requests(),
        vec![PromptRequest::Password {
            hop: hop(&server),
            retry: false,
        }]
    );
    assert_eq!(
        exposed(login.take_secrets()),
        vec![(
            SshSecretKind::Password,
            password_owner(&server),
            "pw".into()
        )]
    );
    assert_eq!(server.logins(), 1);
}

#[tokio::test]
async fn password_retries_follow_number_of_password_prompts() {
    let home = Home::new();
    let server = password_server(&home).await;
    let owner = password_owner(&server);
    let s = secrets();
    s.ssh_store(
        CONN,
        SshSecretKind::Password,
        &owner,
        Secret::new("old".into()),
    )
    .await
    .unwrap();
    let asked = |retry| PromptRequest::Password {
        hop: hop(&server),
        retry,
    };

    // The stored one is refused: the question says so, and the new one
    // is handed back.
    let r = home.resolve(&server, "");
    let p = prompter(vec![secret("pw")]);
    let mut login = try_login(&r, &home.ctx(&s, &p)).await.unwrap();
    assert_eq!(p.requests(), vec![asked(true)]);
    assert_eq!(
        exposed(login.take_secrets()),
        vec![(SshSecretKind::Password, owner.clone(), "pw".into())]
    );

    // `NumberOfPasswordPrompts 2`: two wrong ones, then it stops.
    let r = home.resolve(&server, "  NumberOfPasswordPrompts 2\n");
    let p = prompter(vec![secret("x"), secret("y"), secret("z")]);
    let err = try_login(&r, &home.ctx(&secrets(), &p))
        .await
        .err()
        .unwrap();
    assert_eq!(
        err,
        SshError::AuthFailed {
            hop: hop(&server),
            tried: vec![Method::Password],
            too_many: false,
            non_interactive: false,
        }
    );
    assert_eq!(p.requests(), vec![asked(false), asked(true)]);
}

#[tokio::test]
async fn kbd_password_round_used_as_password() {
    let home = Home::new();
    let server = TestSshServer::start(ServerOpts {
        kbd_rounds: vec![round("Password: ", "pw")],
        ..Default::default()
    })
    .await;
    home.trust(&server);
    let owner = password_owner(&server);
    let r = home.resolve(&server, "");

    // Stored in the keyring: used without asking, nothing to store.
    let s = secrets();
    s.ssh_store(
        CONN,
        SshSecretKind::Password,
        &owner,
        Secret::new("pw".into()),
    )
    .await
    .unwrap();
    let p = prompter(vec![]);
    let mut login = try_login(&r, &home.ctx(&s, &p)).await.unwrap();
    assert_eq!(login.method(), Some(&Method::KeyboardInteractive));
    assert!(p.requests().is_empty(), "{:?}", p.requests());
    assert!(login.take_secrets().is_empty());

    // Nothing stored: asked like a password, and kept like one.
    let p = prompter(vec![secret("pw")]);
    let mut login = try_login(&r, &home.ctx(&secrets(), &p)).await.unwrap();
    assert_eq!(
        p.requests(),
        vec![PromptRequest::Password {
            hop: hop(&server),
            retry: false,
        }]
    );
    assert_eq!(
        exposed(login.take_secrets()),
        vec![(SshSecretKind::Password, owner, "pw".into())]
    );
}

async fn pubkey_and_otp_server(home: &Home) -> (TestSshServer, TestAgent) {
    let key = ed25519(1);
    let server = TestSshServer::start(ServerOpts {
        authorized: vec![key.public_key().clone()],
        kbd_rounds: vec![round("Verification code: ", "123456")],
        require: vec!["publickey", "keyboard-interactive"],
        ..Default::default()
    })
    .await;
    let agent = TestAgent::start(home.dir.path()).await;
    agent.add(&key).await;
    home.trust(&server);
    (server, agent)
}

#[tokio::test]
async fn pubkey_then_otp_partial_success() {
    let home = Home::new();
    let (server, agent) = pubkey_and_otp_server(&home).await;
    let r = home.resolve(
        &server,
        &format!("  IdentityAgent {}\n", agent.path().display()),
    );
    let p = prompter(vec![otp("123456")]);
    let login = try_login(&r, &home.ctx(&secrets(), &p)).await.unwrap();
    assert_eq!(login.method(), Some(&Method::KeyboardInteractive));
    assert_eq!(p.requests(), vec![otp_request(&server)]);
    assert_eq!(server.logins(), 1);
}

#[tokio::test]
async fn otp_never_remembered() {
    // Review Focus 5: a one-time code is never kept, in memory or in the
    // keyring, nor handed back to be stored.
    let home = Home::new();
    let (server, agent) = pubkey_and_otp_server(&home).await;
    let r = home.resolve(
        &server,
        &format!("  IdentityAgent {}\n", agent.path().display()),
    );
    let keyring = Arc::new(MemorySecretStore::new());
    let s = Secrets::new(keyring.clone());
    let p = prompter(vec![otp("123456")]);
    let mut login = try_login(&r, &home.ctx(&s, &p)).await.unwrap();
    assert!(login.take_secrets().is_empty());
    let owner = password_owner(&server);
    assert!(s
        .ssh_recall(CONN, SshSecretKind::Password, &owner)
        .is_none());
    assert!(s.recall(CONN).is_none());
    for user in [
        CONN.to_owned(),
        format!("{CONN}:ssh-password"),
        format!("{CONN}:ssh-passphrase"),
    ] {
        assert!(keyring.get(&user).unwrap().is_none(), "{user}");
    }
    // A second login asks again.
    let p = prompter(vec![otp("123456")]);
    try_login(&r, &home.ctx(&s, &p)).await.unwrap();
    assert_eq!(p.requests(), vec![otp_request(&server)]);
}

#[tokio::test]
async fn passphrase_from_the_first_factor_is_kept() {
    let home = Home::new();
    let key = ed25519(1);
    let server = TestSshServer::start(ServerOpts {
        authorized: vec![key.public_key().clone()],
        kbd_rounds: vec![round("Verification code: ", "123456")],
        require: vec!["publickey", "keyboard-interactive"],
        ..Default::default()
    })
    .await;
    home.trust(&server);
    let path = home.path(".ssh/id_test");
    write_key(&path, &key, Some("certa"));
    let r = home.resolve(&server, &identity(&path));
    let p = prompter(vec![secret("certa"), otp("123456")]);
    let mut login = try_login(&r, &home.ctx(&secrets(), &p)).await.unwrap();
    assert_eq!(login.method(), Some(&Method::KeyboardInteractive));
    let owner = std::fs::canonicalize(&path).unwrap().display().to_string();
    assert_eq!(
        exposed(login.take_secrets()),
        vec![(SshSecretKind::Passphrase, owner, "certa".into())]
    );
}

#[tokio::test]
async fn batch_mode_never_prompts() {
    i18n::init(Locale::PtBr);
    let home = Home::new();
    let server = password_server(&home).await;
    let r = home.resolve(&server, "  BatchMode yes\n");
    let p = prompter(vec![secret("pw")]);
    let err = try_login(&r, &home.ctx(&secrets(), &p))
        .await
        .err()
        .unwrap();
    assert_eq!(
        err,
        SshError::AuthFailed {
            hop: hop(&server),
            tried: vec![],
            too_many: false,
            non_interactive: true,
        }
    );
    assert!(err.localized().contains(tr(Msg::SshAuthNonInteractive)));
    assert!(p.requests().is_empty());

    // `secrets = none`: not even a stored password is used.
    let s = secrets();
    let owner = password_owner(&server);
    s.ssh_store(
        CONN,
        SshSecretKind::Password,
        &owner,
        Secret::new("pw".into()),
    )
    .await
    .unwrap();
    let r = home.resolve(&server, "");
    let err = try_login(&r, &home.ctx_mode(&s, &p, PasswordMode::None))
        .await
        .err()
        .unwrap();
    assert!(
        matches!(
            err,
            SshError::AuthFailed {
                non_interactive: true,
                ..
            }
        ),
        "{err:?}"
    );
    assert!(p.requests().is_empty());
    assert_eq!(server.logins(), 0);
}

#[tokio::test]
async fn server_gives_up_while_prompting() {
    let home = Home::new();
    let server = TestSshServer::start(ServerOpts {
        kbd_rounds: vec![round("Verification code: ", "123456")],
        ..Default::default()
    })
    .await;
    home.trust(&server);
    server.give_up_after_round(Some(Duration::from_millis(200)));
    let r = home.resolve(&server, "");
    let p = Arc::new(ScriptedPrompter::new(vec![otp("123456")]).with_delay(Duration::from_secs(1)));
    let err = try_login(&r, &home.ctx(&secrets(), &p))
        .await
        .err()
        .unwrap();
    assert_eq!(err, SshError::ServerGaveUp { hop: hop(&server) });
    assert_eq!(p.requests(), vec![otp_request(&server)]);
}

#[tokio::test]
async fn password_typed_before_the_server_gave_up_is_stored_after_the_retry() {
    // The password passes the first factor, then the server gives up while
    // the code is asked. The retry does not ask for the password again,
    // and still hands it back to be stored: it never reached the keyring.
    let home = Home::new();
    let server = TestSshServer::start(ServerOpts {
        password: Some("pw".into()),
        kbd_rounds: vec![round("Verification code: ", "123456")],
        require: vec!["password", "keyboard-interactive"],
        ..Default::default()
    })
    .await;
    home.trust(&server);
    server.give_up_after_round(Some(Duration::from_millis(200)));
    let r = home.resolve(&server, "");
    let s = secrets();
    let p = Arc::new(
        ScriptedPrompter::new(vec![secret("pw"), otp("123456")])
            .with_delay(Duration::from_millis(600)),
    );
    let err = try_login(&r, &home.ctx(&s, &p)).await.err().unwrap();
    assert_eq!(err, SshError::ServerGaveUp { hop: hop(&server) });

    server.give_up_after_round(None);
    let p = prompter(vec![otp("123456")]);
    let mut login = try_login(&r, &home.ctx(&s, &p)).await.unwrap();
    assert_eq!(p.requests(), vec![otp_request(&server)]);
    assert_eq!(
        exposed(login.take_secrets()),
        vec![(
            SshSecretKind::Password,
            password_owner(&server),
            "pw".into()
        )]
    );
}

#[tokio::test]
async fn refused_answer_then_hang_up_is_an_auth_failure() {
    // The server refuses the answer, then disconnects with a message
    // that does not say "too many": the login failed, the server did not
    // give up waiting.
    for (opts, answer, tried) in [
        (
            ServerOpts {
                password: Some("pw".into()),
                disconnect_after_reject: Some("Max auth tries reached - user dbtui"),
                ..Default::default()
            },
            secret("wrong"),
            Method::Password,
        ),
        (
            ServerOpts {
                kbd_rounds: vec![round("Verification code: ", "123456")],
                disconnect_after_reject: Some("Max auth tries reached - user dbtui"),
                ..Default::default()
            },
            otp("000000"),
            Method::KeyboardInteractive,
        ),
    ] {
        let home = Home::new();
        let server = TestSshServer::start(opts).await;
        home.trust(&server);
        let r = home.resolve(&server, "");
        for _ in 0..5 {
            let p = prompter(vec![answer_copy(&answer)]);
            let err = try_login(&r, &home.ctx(&secrets(), &p))
                .await
                .err()
                .unwrap();
            assert_eq!(
                err,
                SshError::AuthFailed {
                    hop: hop(&server),
                    tried: vec![tried.clone()],
                    too_many: false,
                    non_interactive: false,
                },
                "{tried:?}"
            );
        }
    }
}

fn answer_copy(a: &PromptAnswer) -> PromptAnswer {
    match a {
        PromptAnswer::Secret(s) => secret(s.expose()),
        PromptAnswer::Answers(v) => {
            PromptAnswer::Answers(v.iter().map(|s| Secret::new(s.expose().into())).collect())
        }
        PromptAnswer::Trust => PromptAnswer::Trust,
        PromptAnswer::Declined => PromptAnswer::Declined,
    }
}

async fn password_and_otp_round_server(home: &Home) -> TestSshServer {
    let server = TestSshServer::start(ServerOpts {
        kbd_rounds: vec![
            round("Password: ", "pw"),
            round("Verification code: ", "123456"),
        ],
        ..Default::default()
    })
    .await;
    home.trust(&server);
    server
}

#[tokio::test]
async fn stored_password_and_otp_in_one_exchange() {
    let home = Home::new();
    let server = password_and_otp_round_server(&home).await;
    let owner = password_owner(&server);
    let r = home.resolve(&server, "");

    // Right stored password: only the code is asked, nothing to store,
    // and the code is kept nowhere.
    let keyring = Arc::new(MemorySecretStore::new());
    let s = Secrets::new(keyring.clone());
    s.ssh_store(
        CONN,
        SshSecretKind::Password,
        &owner,
        Secret::new("pw".into()),
    )
    .await
    .unwrap();
    let p = prompter(vec![otp("123456")]);
    let mut login = try_login(&r, &home.ctx(&s, &p)).await.unwrap();
    assert_eq!(login.method(), Some(&Method::KeyboardInteractive));
    assert_eq!(p.requests(), vec![otp_request(&server)]);
    assert!(login.take_secrets().is_empty());
    let kept = s.ssh_recall(CONN, SshSecretKind::Password, &owner).unwrap();
    assert_eq!(kept.expose(), "pw");
    assert_eq!(
        keyring
            .get(&format!("{CONN}:ssh-password"))
            .unwrap()
            .unwrap()
            .expose(),
        format!("dbtui-ssh-v1\n{owner}\npw")
    );
    assert!(keyring
        .get(&format!("{CONN}:ssh-passphrase"))
        .unwrap()
        .is_none());

    // Wrong stored password: the next exchange asks for it again.
    let s = secrets();
    s.ssh_store(
        CONN,
        SshSecretKind::Password,
        &owner,
        Secret::new("old".into()),
    )
    .await
    .unwrap();
    let p = prompter(vec![secret("pw"), otp("123456")]);
    let mut login = try_login(&r, &home.ctx(&s, &p)).await.unwrap();
    assert_eq!(
        p.requests(),
        vec![
            PromptRequest::Password {
                hop: hop(&server),
                retry: true,
            },
            otp_request(&server),
        ]
    );
    assert_eq!(
        exposed(login.take_secrets()),
        vec![(SshSecretKind::Password, owner, "pw".into())]
    );
}

#[tokio::test]
async fn batch_mode_kbd_with_stored_password_and_otp_is_barred() {
    let home = Home::new();
    let server = password_and_otp_round_server(&home).await;
    let owner = password_owner(&server);
    let s = secrets();
    s.ssh_store(
        CONN,
        SshSecretKind::Password,
        &owner,
        Secret::new("pw".into()),
    )
    .await
    .unwrap();
    let r = home.resolve(&server, "  BatchMode yes\n");
    let p = prompter(vec![otp("123456")]);
    let err = try_login(&r, &home.ctx(&s, &p)).await.err().unwrap();
    assert_eq!(
        err,
        SshError::AuthFailed {
            hop: hop(&server),
            tried: vec![Method::KeyboardInteractive],
            too_many: false,
            non_interactive: true,
        }
    );
    assert!(p.requests().is_empty());
    assert_eq!(server.logins(), 0);
}

#[tokio::test]
async fn stored_password_of_another_owner_is_not_offered() {
    let home = Home::new();
    let server = password_server(&home).await;
    let s = secrets();
    // The right password, but stored for another host and user.
    for other in [
        format!("dbtui@127.0.0.2:{}", server.port()),
        format!("root@127.0.0.1:{}", server.port()),
    ] {
        s.ssh_remember(
            CONN,
            SshSecretKind::Password,
            &other,
            Secret::new("pw".into()),
        );
    }
    let r = home.resolve(&server, "");
    let p = prompter(vec![]);
    let err = try_login(&r, &home.ctx(&s, &p)).await.err().unwrap();
    assert!(matches!(err, SshError::AuthFailed { .. }), "{err:?}");
    assert_eq!(
        p.requests(),
        vec![PromptRequest::Password {
            hop: hop(&server),
            retry: false,
        }]
    );
    assert_eq!(server.logins(), 0);
}

#[tokio::test]
async fn only_the_first_password_round_is_the_password() {
    // PAM's expired-password flow: the later password rounds are asked
    // with the server's text, and never stored nor remembered.
    let home = Home::new();
    let server = TestSshServer::start(ServerOpts {
        kbd_rounds: vec![
            round("Password: ", "pw"),
            round("New password: ", "new"),
            round("Retype new password: ", "new"),
        ],
        ..Default::default()
    })
    .await;
    home.trust(&server);
    let owner = password_owner(&server);
    let s = secrets();
    s.ssh_store(
        CONN,
        SshSecretKind::Password,
        &owner,
        Secret::new("pw".into()),
    )
    .await
    .unwrap();
    let r = home.resolve(&server, "");
    let p = prompter(vec![otp("new"), otp("new")]);
    let mut login = try_login(&r, &home.ctx(&s, &p)).await.unwrap();
    let kbd = |text: &str| PromptRequest::KeyboardInteractive {
        hop: hop(&server),
        name: String::new(),
        instruction: String::new(),
        prompts: vec![(text.into(), false)],
    };
    assert_eq!(
        p.requests(),
        vec![kbd("New password: "), kbd("Retype new password: ")]
    );
    assert!(login.take_secrets().is_empty());
    let kept = s.ssh_recall(CONN, SshSecretKind::Password, &owner).unwrap();
    assert_eq!(kept.expose(), "pw");
}

#[tokio::test]
async fn no_password_prompts_skips_keyboard_interactive() {
    let home = Home::new();
    let server = TestSshServer::start(ServerOpts {
        kbd_rounds: vec![round("Verification code: ", "123456")],
        ..Default::default()
    })
    .await;
    home.trust(&server);
    let r = home.resolve(&server, "  NumberOfPasswordPrompts 0\n");
    let p = prompter(vec![otp("123456")]);
    let err = try_login(&r, &home.ctx(&secrets(), &p))
        .await
        .err()
        .unwrap();
    assert_eq!(
        err,
        SshError::AuthFailed {
            hop: hop(&server),
            tried: vec![],
            too_many: false,
            non_interactive: false,
        }
    );
    assert!(p.requests().is_empty());

    // A stored password still answers a password round.
    let server = TestSshServer::start(ServerOpts {
        kbd_rounds: vec![round("Password: ", "pw")],
        ..Default::default()
    })
    .await;
    home.trust(&server);
    let s = secrets();
    s.ssh_store(
        CONN,
        SshSecretKind::Password,
        &password_owner(&server),
        Secret::new("pw".into()),
    )
    .await
    .unwrap();
    let r = home.resolve(&server, "  NumberOfPasswordPrompts 0\n");
    let p = prompter(vec![]);
    let login = try_login(&r, &home.ctx(&s, &p)).await.unwrap();
    assert_eq!(login.method(), Some(&Method::KeyboardInteractive));
    assert!(p.requests().is_empty());
}
