//! Table tests of the resolver: strings through an in-memory file set,
//! plus a few through the real file system.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tempfile::TempDir;

use super::*;
use crate::i18n::{self, trf, Locale, Msg};

/// Config files kept in memory.
#[derive(Default)]
struct MemFiles(BTreeMap<PathBuf, Vec<u8>>);

impl ConfigFiles for MemFiles {
    fn read(&self, path: &Path) -> io::Result<Option<Vec<u8>>> {
        Ok(self.0.get(path).cloned())
    }

    fn list_dir(&self, dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = self
            .0
            .keys()
            .filter_map(|p| p.strip_prefix(dir).ok())
            .filter_map(|rest| rest.components().next())
            .filter_map(|c| c.as_os_str().to_str().map(str::to_string))
            .collect();
        names.dedup();
        names
    }
}

struct Fx {
    dir: TempDir,
    env: SshEnv,
    files: MemFiles,
}

fn fx() -> Fx {
    i18n::init(Locale::PtBr);
    let dir = tempfile::tempdir().unwrap();
    let env = SshEnv::isolated(dir.path());
    Fx {
        dir,
        env,
        files: MemFiles::default(),
    }
}

impl Fx {
    fn home(&self) -> &Path {
        self.dir.path()
    }

    fn ssh(&self, rel: &str) -> PathBuf {
        self.home().join(".ssh").join(rel)
    }

    fn user(&mut self, text: &str) -> &mut Self {
        let p = self.env.user_config.clone();
        self.files.0.insert(p, text.as_bytes().to_vec());
        self
    }

    fn system(&mut self, text: &str) -> &mut Self {
        let p = self.env.system_config.clone();
        self.files.0.insert(p, text.as_bytes().to_vec());
        self
    }

    fn put(&mut self, path: PathBuf, text: &str) -> &mut Self {
        self.files.0.insert(path, text.as_bytes().to_vec());
        self
    }

    fn try_resolve(&self, host: &str, ov: &Overrides) -> Result<ResolvedHost, SshError> {
        resolve::resolve_in(host, ov, &self.env, &self.files)
    }

    fn resolve(&self, host: &str) -> ResolvedHost {
        self.try_resolve(host, &Overrides::default()).unwrap()
    }

    /// The line of the `Config` error resolving `host` gives (user file).
    fn error_line(&self, host: &str) -> usize {
        match self.try_resolve(host, &Overrides::default()) {
            Err(SshError::Config {
                file,
                line: Some(line),
                ..
            }) if file == self.env.user_config => line,
            other => panic!("{other:?}"),
        }
    }
}

const DESIGN_ALIAS: &str = "Host tunel-7lagoas-db
  HostName 177.128.224.191
  Port 22222
  User srvmgf
  LocalForward 33306 db:3306
";

fn write(path: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

#[test]
fn alias_from_design() {
    // Through the real file system.
    i18n::init(Locale::PtBr);
    let dir = tempfile::tempdir().unwrap();
    let env = SshEnv::isolated(dir.path());
    write(&env.user_config, DESIGN_ALIAS.as_bytes());
    let r = super::resolve("tunel-7lagoas-db", &Overrides::default(), &env).unwrap();
    assert_eq!(r.alias, "tunel-7lagoas-db");
    assert_eq!(r.hostname, "177.128.224.191");
    assert_eq!(r.port, 22222);
    assert_eq!(r.user, "srvmgf");
    assert_eq!(local_forward_target(&r), Some(("db".to_string(), 3306)));
    assert_eq!(r.proxy, Proxy::Direct);
    assert!(r.warnings.is_empty(), "{:?}", r.warnings);
}

#[test]
fn first_value_wins_and_host_star_first() {
    let mut f = fx();
    f.user("Host *\n User a\nHost x\n User b\n");
    assert_eq!(f.resolve("x").user, "a");
    // The user file comes before the system file.
    let mut f = fx();
    f.user("Host x\n Port 2201\n");
    f.system("Host *\n Port 2202\n User sys\n");
    let r = f.resolve("x");
    assert_eq!(r.port, 2201);
    assert_eq!(r.user, "sys");
    // Lines before any Host apply to every host.
    let mut f = fx();
    f.user("Port 2203\nHost x\n Port 2204\n");
    assert_eq!(f.resolve("x").port, 2203);
}

#[test]
fn overrides_win() {
    let mut f = fx();
    f.user("Host x\n User c\n Port 2200\n IdentityFile ~/.ssh/from_config\n");
    let k = f.ssh("form_key");
    let ov = Overrides {
        user: Some("o".into()),
        port: Some(2),
        identity_file: Some(k.clone()),
    };
    let r = f.try_resolve("x", &ov).unwrap();
    assert_eq!(r.user, "o");
    assert_eq!(r.port, 2);
    assert_eq!(
        r.identity_files,
        vec![
            IdentityFile {
                path: k,
                explicit: true
            },
            IdentityFile {
                path: f.ssh("from_config"),
                explicit: true
            },
        ]
    );
    // A `~` in the form's key is expanded too.
    let ov = Overrides {
        identity_file: Some(PathBuf::from("~/.ssh/id_x")),
        ..Overrides::default()
    };
    let r = f.try_resolve("x", &ov).unwrap();
    assert_eq!(r.identity_files[0].path, f.ssh("id_x"));
}

#[test]
fn patterns_and_negation() {
    let mut f = fx();
    f.user("Host *.prod !bastion.prod\n User p\nHost db?\n User q\n");
    assert_eq!(f.resolve("db.prod").user, "p");
    assert_eq!(f.resolve("bastion.prod").user, "dbtui");
    assert_eq!(f.resolve("db1").user, "q");
    assert_eq!(f.resolve("db12").user, "dbtui");
    // Host patterns ignore case.
    assert_eq!(f.resolve("DB.Prod").user, "p");
    // A negated pattern alone never selects the block.
    let mut f = fx();
    f.user("Host !x\n User n\n");
    assert_eq!(f.resolve("y").user, "dbtui");
}

#[test]
fn match_supported_and_unsupported() {
    let mut f = fx();
    f.user("Match host x user u\n Port 2300\n");
    let ov = Overrides {
        user: Some("u".into()),
        ..Overrides::default()
    };
    assert_eq!(f.try_resolve("x", &ov).unwrap().port, 2300);
    assert_eq!(f.resolve("x").port, 22);

    let mut f = fx();
    f.user("Host x\n User u\nMatch exec \"true\"\n Port 2301\nMatch all\n Port 2302\n");
    let r = f.resolve("x");
    assert_eq!(r.port, 2302);
    let path = f.env.user_config.clone();
    assert_eq!(
        r.warnings,
        vec![ConfigWarning {
            file: path,
            line: 3,
            message: trf(Msg::SshConfigMatchUnsupported, &[("criterion", &"exec")]),
        }]
    );
    // An unsupported criterion next to one that does not match: no
    // warning, the block could not apply anyway.
    let mut f = fx();
    f.user("Match host other exec \"true\"\n Port 2303\n");
    let r = f.resolve("x");
    assert_eq!(r.port, 22);
    assert!(r.warnings.is_empty(), "{:?}", r.warnings);
    // `final` and `canonical` are true: this pass is the final one.
    let mut f = fx();
    f.user(
        "Match final host x
 Port 2304
Match canonical all
 User c
Match !final
 User n
",
    );
    let r = f.resolve("x");
    assert_eq!((r.port, r.user.as_str()), (2304, "c"));
    assert!(r.warnings.is_empty(), "{:?}", r.warnings);
}

#[test]
fn match_host_sees_hostname_and_originalhost_sees_alias() {
    let mut f = fx();
    f.user(
        "Host alias\n HostName real.example\n\
         Match host real.example\n User by-hostname\n\
         Match originalhost alias\n Port 2400\n\
         Match !localuser dbtui\n Port 1\n\
         Match localuser dbtui\n IdentitiesOnly yes\n",
    );
    let r = f.resolve("alias");
    assert_eq!(r.hostname, "real.example");
    assert_eq!(r.user, "by-hostname");
    assert_eq!(r.port, 2400);
    assert!(r.identities_only);
    // `%h` in HostName is the alias, and `Match host` sees the expansion.
    let mut f = fx();
    f.user("Host web\n HostName %h.internal\nMatch host web.internal\n User w\n");
    let r = f.resolve("web");
    assert_eq!(r.hostname, "web.internal");
    assert_eq!(r.user, "w");
    // Pattern lists: comma separated, a negated match excludes.
    let mut f = fx();
    f.user("Match host *.a,!db.a\n User l\n");
    assert_eq!(f.resolve("x.a").user, "l");
    assert_eq!(f.resolve("db.a").user, "dbtui");
}

#[test]
fn include_glob_relative_and_cycle() {
    // Through the real file system.
    i18n::init(Locale::PtBr);
    let dir = tempfile::tempdir().unwrap();
    let env = SshEnv::isolated(dir.path());
    let ssh = dir.path().join(".ssh");
    write(
        &env.user_config,
        b"Include conf.d/*.conf\nHost x\n Port 9\n",
    );
    write(
        &ssh.join("conf.d/b.conf"),
        b"Host x\n User from-b\n Port 2200\n",
    );
    write(&ssh.join("conf.d/a.conf"), b"Host x\n User from-a\n");
    write(&ssh.join("conf.d/c.txt"), b"Host x\n HostName nope\n");
    let r = super::resolve("x", &Overrides::default(), &env).unwrap();
    assert_eq!(r.user, "from-a");
    assert_eq!(r.port, 2200);
    assert_eq!(r.hostname, "x");

    // The system file's includes are relative to its directory.
    let etc = env.system_config.parent().unwrap().to_path_buf();
    write(&env.system_config, b"Include extra\n");
    write(&etc.join("extra"), b"Host y\n User sys-extra\n");
    let r = super::resolve("y", &Overrides::default(), &env).unwrap();
    assert_eq!(r.user, "sys-extra");

    // Two files that include each other.
    write(&env.user_config, b"Include loop1\n");
    write(&ssh.join("loop1"), b"Include loop2\n");
    write(&ssh.join("loop2"), b"Include loop1\n");
    let err = super::resolve("x", &Overrides::default(), &env).unwrap_err();
    match err {
        SshError::Config { file, line, .. } => {
            assert_eq!(file, ssh.join("loop2"));
            assert_eq!(line, Some(1));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn include_state_and_depth() {
    let mut f = fx();
    // An Include in a block that does not apply never matches anything;
    // a Host inside an included file does not leak into the includer.
    f.user("Host other\nInclude inc\nHost x\nInclude inc2\n Port 2500\n");
    f.put(f.ssh("inc"), "Host *\n User from-inactive\n");
    f.put(f.ssh("inc2"), "Host nothing\n User n\n");
    let r = f.resolve("x");
    assert_eq!(r.user, "dbtui");
    assert_eq!(r.port, 2500);

    // 16 levels are fine, 17 are not.
    let chain = |f: &mut Fx, levels: usize| {
        f.user("Include l1\n");
        for i in 1..levels {
            let next = format!("Include l{}\n", i + 1);
            f.put(f.ssh(&format!("l{i}")), &next);
        }
        f.put(f.ssh(&format!("l{levels}")), "User deep\n");
    };
    let mut f = fx();
    chain(&mut f, 16);
    assert_eq!(f.resolve("x").user, "deep");
    let mut f = fx();
    chain(&mut f, 17);
    assert!(matches!(
        f.try_resolve("x", &Overrides::default()),
        Err(SshError::Config { .. })
    ));
}

#[test]
fn tokens_and_tilde() {
    let mut f = fx();
    f.user(&format!(
        "{DESIGN_ALIAS}  IdentityFile ~/.ssh/%r@%h\n  IdentityFile ~/k/%%%n-%p-%u-%d-%l-%L-%i\n  ProxyCommand nc %h %p\n  CertificateFile ${{CERTS}}/c.pub\n"
    ));
    f.env.vars.insert("CERTS".into(), "/certs".into());
    f.env.local_host = "box.example".into();
    let r = f.resolve("tunel-7lagoas-db");
    let home = f.home().display().to_string();
    assert_eq!(r.identity_files[0].path, f.ssh("srvmgf@177.128.224.191"));
    assert_eq!(
        r.identity_files[1].path,
        f.home().join(format!(
            "k/%tunel-7lagoas-db-22222-dbtui-{home}-box.example-box-{}",
            f.env.uid()
        ))
    );
    assert_eq!(r.proxy, Proxy::Command("nc 177.128.224.191 22222".into()));
    assert_eq!(r.certificate_files, vec![PathBuf::from("/certs/c.pub")]);
    assert!(r.warnings.is_empty(), "{:?}", r.warnings);

    // `%k` is HostKeyAlias (else the host name), `%j` the ProxyJump value
    // (empty without one).
    let mut f = fx();
    f.user(
        "Host x\n HostName real\n UserKnownHostsFile ~/kh-%k-[%j]\n IdentityFile ~/id-%k\n\
         HostKeyAlias ka\n ProxyJump gw:2200\n",
    );
    let r = f.resolve("x");
    assert_eq!(r.user_known_hosts, vec![f.home().join("kh-ka-[gw:2200]")]);
    assert_eq!(r.identity_files[0].path, f.home().join("id-ka"));
    let mut f = fx();
    f.user("UserKnownHostsFile ~/kh-%k-[%j]\n");
    assert_eq!(
        f.resolve("x").user_known_hosts,
        vec![f.home().join("kh-x-[]")]
    );

    // Unknown tokens and unset variables in a key path: a warning, the
    // value is skipped.
    let mut f = fx();
    f.user("IdentityFile ~/a%C\nIdentityFile ${NOPE}/b\nIdentityFile ~/ok\n");
    let r = f.resolve("x");
    assert_eq!(r.identity_files.len(), 1);
    assert_eq!(r.identity_files[0].path, f.home().join("ok"));
    assert_eq!(r.warnings.len(), 2);
    assert_eq!(r.warnings[0].line, 1);
    assert_eq!(
        r.warnings[0].message,
        trf(
            Msg::SshConfigTokenUnsupported,
            &[
                ("token", &"%C"),
                ("value", &format!("{}/a%C", f.home().display()))
            ]
        )
    );
    assert_eq!(r.warnings[1].line, 2);
}

#[test]
fn unusable_route_and_host_key_values_are_errors() {
    // Each line, in a block that applies, is an error at that line (never
    // a fallback to another route or to no known_hosts).
    for (text, line) in [
        ("Port 2222x\n", 1),
        ("Host x\n Port\n", 2),
        ("HostName h%p\n", 1),
        ("ProxyJump a:99999\nProxyJump b\n", 1),
        ("ProxyJump a b\n", 1),
        ("ProxyJump @:\n", 1),
        ("ProxyJump \"a\n", 1),
        ("ProxyJump a-%u\n", 1),
        ("ProxyCommand nc %x %p\n", 1),
        ("ProxyCommand nc %C\n", 1),
        ("UserKnownHostsFile ~/ok ${NOPE}/kh\n", 1),
        ("UserKnownHostsFile ~/kh-%C\n", 1),
        ("UserKnownHostsFile ${\n", 1),
        ("StrictHostKeyChecking maybe\nStrictHostKeyChecking no\n", 1),
        ("Host x\n User a\nHost \"y\n Port 2700\n", 3),
        ("Host\n", 1),
        ("Match host\n", 1),
        ("Match all host x\n", 1),
        ("Include\n", 1),
    ] {
        let mut f = fx();
        f.user(text);
        assert_eq!(f.error_line("x"), line, "{text:?}");
    }
    // The same values in a block that does not apply only warn when they
    // are malformed, and are otherwise not looked at.
    let mut f = fx();
    f.user(
        "Host other\n Port 2222x\n ProxyJump a b\n ProxyCommand nc %x\n Port\n\
         UserKnownHostsFile ${NOPE}\n StrictHostKeyChecking maybe\n",
    );
    let r = f.resolve("x");
    assert_eq!((r.port, &r.proxy), (22, &Proxy::Direct));
    let lines: Vec<usize> = r.warnings.iter().map(|w| w.line).collect();
    assert_eq!(lines, vec![5]);
}

#[test]
fn proxyjump_parsing() {
    let mut f = fx();
    f.user("Host x\n ProxyJump u@a:2200,b\n ProxyCommand ignored\n");
    assert_eq!(
        f.resolve("x").proxy,
        Proxy::Jump(vec![
            JumpSpec {
                user: Some("u".into()),
                host: "a".into(),
                port: Some(2200)
            },
            JumpSpec {
                user: None,
                host: "b".into(),
                port: None
            },
        ])
    );
    let mut f = fx();
    f.user("Host x\n ProxyJump none\nHost *\n ProxyJump a\n");
    assert_eq!(f.resolve("x").proxy, Proxy::Direct);
    let mut f = fx();
    f.user("Host x\n ProxyCommand ssh -W %h:%p gw\n ProxyJump a\n");
    assert_eq!(
        f.resolve("x").proxy,
        Proxy::Command("ssh -W x:22 gw".into())
    );
    // `ProxyCommand none` turns proxies off for the later lines too.
    let mut f = fx();
    f.user("Host x\n ProxyCommand none\nHost *\n ProxyJump a\n");
    assert_eq!(f.resolve("x").proxy, Proxy::Direct);
    // ssh:// form and bracketed IPv6.
    let mut f = fx();
    f.user("ProxyJump ssh://me@[::1]:2022,[fe80::2]\n");
    assert_eq!(
        f.resolve("x").proxy,
        Proxy::Jump(vec![
            JumpSpec {
                user: Some("me".into()),
                host: "::1".into(),
                port: Some(2022)
            },
            JumpSpec {
                user: None,
                host: "fe80::2".into(),
                port: None
            },
        ])
    );
    // `ProxyJump none` also skips a later ProxyCommand (OpenSSH's
    // oProxyCommand), but a ProxyCommand before it still wins.
    let mut f = fx();
    f.user("Host x\n ProxyJump none\nHost *\n ProxyCommand ssh -W %h:%p gw\n");
    assert_eq!(f.resolve("x").proxy, Proxy::Direct);
    assert_eq!(
        f.resolve("y").proxy,
        Proxy::Command("ssh -W y:22 gw".into())
    );
}

#[test]
fn strict_and_hash() {
    for (value, want) in [
        ("no", StrictMode::AcceptNew),
        ("off", StrictMode::AcceptNew),
        ("accept-new", StrictMode::AcceptNew),
        ("yes", StrictMode::Yes),
        ("ask", StrictMode::Ask),
    ] {
        let mut f = fx();
        f.user(&format!("StrictHostKeyChecking {value}\n"));
        assert_eq!(f.resolve("x").strict, want, "{value}");
    }
    let mut f = fx();
    f.system("HashKnownHosts yes\n");
    let r = f.resolve("x");
    assert_eq!(r.strict, StrictMode::Ask);
    assert!(r.hash_known_hosts);
}

#[test]
fn defaults() {
    let f = fx();
    let r = f.resolve("db.example");
    assert_eq!(r.hostname, "db.example");
    assert_eq!(r.port, 22);
    assert_eq!(r.user, f.env.local_user());
    let ids: Vec<IdentityFile> = [
        "id_rsa",
        "id_ecdsa",
        "id_ecdsa_sk",
        "id_ed25519",
        "id_ed25519_sk",
    ]
    .iter()
    .map(|n| IdentityFile {
        path: f.ssh(n),
        explicit: false,
    })
    .collect();
    assert_eq!(r.identity_files, ids);
    assert_eq!(
        r.user_known_hosts,
        vec![f.ssh("known_hosts"), f.ssh("known_hosts2")]
    );
    let etc = f.env.system_config.parent().unwrap();
    assert_eq!(
        r.global_known_hosts,
        vec![etc.join("ssh_known_hosts"), etc.join("ssh_known_hosts2")]
    );
    assert_eq!(r.alive_interval, Duration::from_secs(30));
    assert_eq!(r.alive_count, 3);
    assert_eq!(r.password_prompts, 3);
    assert_eq!(r.connect_timeout, None);
    assert_eq!(r.identity_agent, AgentSource::Default);
    assert_eq!(r.proxy, Proxy::Direct);
    assert_eq!(r.strict, StrictMode::Ask);
    assert_eq!(
        r.methods,
        Methods {
            pubkey: true,
            kbd_interactive: true,
            password: true,
            preferred: vec![
                "publickey".into(),
                "keyboard-interactive".into(),
                "password".into()
            ],
        }
    );
    assert!(!r.batch_mode && !r.identities_only && !r.hash_known_hosts);
    assert_eq!(r.host_key_alias, None);
    assert!(r.certificate_files.is_empty() && r.local_forwards.is_empty());
    assert!(r.warnings.is_empty());
}

#[test]
fn other_keywords() {
    let mut f = fx();
    f.user(
        "Host x\n HostKeyAlias alias-key\n IdentitiesOnly yes\n IdentityAgent none\n\
         PubkeyAuthentication no\n KbdInteractiveAuthentication no\n PasswordAuthentication no\n\
         PreferredAuthentications Password,publickey\n BatchMode yes\n NumberOfPasswordPrompts 1\n\
         UserKnownHostsFile ~/kh1 /abs/kh2\n GlobalKnownHostsFile none\n ConnectTimeout 1m30s\n\
         ServerAliveInterval 0\n ServerAliveCountMax 5\n AddKeysToAgent yes\n Ciphers aes128-ctr\n",
    );
    let r = f.resolve("x");
    assert_eq!(r.host_key_alias.as_deref(), Some("alias-key"));
    assert!(r.identities_only);
    assert_eq!(r.identity_agent, AgentSource::Disabled);
    assert_eq!(
        r.methods,
        Methods {
            pubkey: false,
            kbd_interactive: false,
            password: false,
            preferred: vec!["password".into(), "publickey".into()],
        }
    );
    assert!(r.batch_mode);
    assert_eq!(r.password_prompts, 1);
    assert_eq!(
        r.user_known_hosts,
        vec![f.home().join("kh1"), PathBuf::from("/abs/kh2")]
    );
    assert!(r.global_known_hosts.is_empty());
    assert_eq!(r.connect_timeout, Some(Duration::from_secs(90)));
    assert_eq!(r.alive_interval, Duration::ZERO);
    assert_eq!(r.alive_count, 5);
    assert!(r.warnings.is_empty(), "{:?}", r.warnings);

    // IdentityAgent forms.
    let mut f = fx();
    f.env
        .vars
        .insert("MY_AGENT".into(), "/run/agent.sock".into());
    f.user("Host a\n IdentityAgent $MY_AGENT\nHost b\n IdentityAgent SSH_AUTH_SOCK\nHost c\n IdentityAgent ~/agent\nHost d\n IdentityAgent $UNSET\n");
    assert_eq!(
        f.resolve("a").identity_agent,
        AgentSource::Path("/run/agent.sock".into())
    );
    assert_eq!(f.resolve("b").identity_agent, AgentSource::Default);
    assert_eq!(
        f.resolve("c").identity_agent,
        AgentSource::Path(f.home().join("agent"))
    );
    let r = f.resolve("d");
    assert_eq!(r.identity_agent, AgentSource::Disabled);
    assert_eq!(r.warnings.len(), 1);
    // `${VAR}/…` is a path with a variable in it, not the `$VAR` form.
    let mut f = fx();
    f.env
        .vars
        .insert("XDG_RUNTIME_DIR".into(), "/run/user/1000".into());
    f.user("IdentityAgent ${XDG_RUNTIME_DIR}/ssh-agent.socket\n");
    let r = f.resolve("x");
    assert_eq!(
        r.identity_agent,
        AgentSource::Path("/run/user/1000/ssh-agent.socket".into())
    );
    assert!(r.warnings.is_empty(), "{:?}", r.warnings);
}

#[test]
fn unsupported_keywords_warn_by_first_value() {
    let mut f = fx();
    f.user(
        "Host x\n ControlMaster no\n ControlPath none\n GSSAPIAuthentication no\n\
         CanonicalizeHostname no\nHost *\n ControlMaster auto\n ControlPath ~/.ssh/cm-%r\n\
         GSSAPIAuthentication yes\n ProxyUseFdpass yes\n CanonicalizeHostname yes\n",
    );
    let r = f.resolve("x");
    let lines: Vec<usize> = r.warnings.iter().map(|w| w.line).collect();
    assert_eq!(lines, vec![10]);
    assert_eq!(
        r.warnings[0].message,
        trf(Msg::SshConfigUnsupported, &[("keyword", &"ProxyUseFdpass")])
    );
    let r = f.resolve("y");
    let lines: Vec<usize> = r.warnings.iter().map(|w| w.line).collect();
    // GSSAPIAuthentication (line 9) is ignored without a warning.
    assert_eq!(lines, vec![7, 8, 10, 11]);
    let mut f = fx();
    f.user("RevokedHostKeys none\nKnownHostsCommand none\n");
    assert!(f.resolve("x").warnings.is_empty());
}

#[test]
fn revoked_host_keys_and_known_hosts_command_are_refused() {
    for body in [
        "RevokedHostKeys ~/.ssh/revoked\n",
        "KnownHostsCommand /bin/kh %H\n",
    ] {
        let mut f = fx();
        f.user(body);
        let err = f.try_resolve("x", &Overrides::default()).expect_err(body);
        match err {
            SshError::Config { line, message, .. } => {
                assert_eq!(line, Some(1));
                assert!(
                    message.contains(body.split(' ').next().unwrap()),
                    "{message}"
                );
            }
            other => panic!("{other:?}"),
        }
    }
    // A block that does not apply is not looked at.
    let mut f = fx();
    f.user("Host other\n RevokedHostKeys /x\n");
    assert!(f.try_resolve("x", &Overrides::default()).is_ok());
}

#[test]
fn local_forwards() {
    let mut f = fx();
    f.user(
        "LocalForward /tmp/l.sock db:5432\nLocalForward 5000 /run/pg.sock\n\
         LocalForward 127.0.0.1:5001 [fe80::1]:5432\nLocalForward 5002 pg:5433\n",
    );
    let r = f.resolve("x");
    assert_eq!(
        r.local_forwards,
        vec![("fe80::1".to_string(), 5432), ("pg".to_string(), 5433)]
    );
    assert_eq!(
        local_forward_target(&r),
        Some(("fe80::1".to_string(), 5432))
    );
}

#[test]
fn messy_real_world_files() {
    let mut f = fx();
    f.user(
        "# comment\r\n\
         \r\n\
         Host\tx\r\n\
         \tHostName=real.example\r\n\
         \tPort = 2600\r\n\
         \tUser\t\"some user\"   # trailing comment\r\n\
         \tIdentityFile \"~/.ssh/my key\"\r\n\
         \tInclude does-not-exist.conf missing/*.conf\r\n\
         \tHostKeyAlias\r\n\
         \tLocalForward 1 db:2\r\n",
    );
    let r = f.resolve("x");
    assert_eq!(r.hostname, "real.example");
    assert_eq!(r.port, 2600);
    assert_eq!(r.user, "some user");
    assert_eq!(r.identity_files[0].path, f.ssh("my key"));
    assert_eq!(r.host_key_alias, None);
    let path = f.env.user_config.clone();
    assert_eq!(
        r.warnings,
        vec![ConfigWarning {
            file: path,
            line: 9,
            message: trf(
                Msg::SshConfigMissingArgument,
                &[("keyword", &"HostKeyAlias")]
            ),
        }]
    );

    // Garbage that does not decide the route or host keys warns and never
    // panics (the fatal kinds are in unusable_route_and_host_key_values_are_errors).
    let mut f = fx();
    f.user(
        "=\n\"\nIdentityFile %\nIdentityFile ${\nUser \"unterminated\nLocalForward 1\n\
         LocalForward x y:z\nConnectTimeout 5q\nServerAliveCountMax -3\nInclude ../../../../*\n\
         HostName ü\u{0}\nMatch nonsense\nHost other\n Port -1\n ProxyJump\n### \t\r\n   \t\n",
    );
    let r = f.resolve("x");
    assert_eq!(r.hostname, "ü\u{0}");
    assert!(r.warnings.len() >= 8, "{:?}", r.warnings);

    // Not UTF-8: an error naming the file and the line.
    let dir = tempfile::tempdir().unwrap();
    let env = SshEnv::isolated(dir.path());
    write(&env.user_config, b"Host x\n User \xff\xfe\n");
    match super::resolve("x", &Overrides::default(), &env) {
        Err(SshError::Config {
            file,
            line,
            message,
        }) => {
            assert_eq!(file, env.user_config);
            assert_eq!(line, Some(2));
            assert_eq!(message, crate::i18n::tr(Msg::SshConfigNotUtf8));
        }
        other => panic!("{other:?}"),
    }
}
