//! The evaluator: walks the files line by line, keeps the first value of
//! each keyword that applies to the host, then expands tokens and fills
//! in the defaults.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::parse::{
    duration, flag, glob, host_matches, jump_list, local_forward, pattern_list_matches, port,
    split_args, split_line,
};
use super::{
    AgentSource, ConfigFiles, ConfigWarning, IdentityFile, Methods, Overrides, Proxy, ResolvedHost,
    StrictMode,
};
use crate::i18n::{tr, trf, Msg};
use crate::ssh::{SshEnv, SshError};

/// OpenSSH's `READCONF_MAX_DEPTH`.
const MAX_INCLUDE_DEPTH: usize = 16;

/// The default keepalive interval (the app's, not OpenSSH's 0).
const DEFAULT_ALIVE_INTERVAL: Duration = Duration::from_secs(30);

/// Which file a line comes from: it decides what relative `Include`s are
/// relative to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    User,
    System,
}

/// Where a line is.
#[derive(Clone)]
struct Loc {
    file: PathBuf,
    line: usize,
}

/// A raw value and its line, expanded at the end.
struct Located<T> {
    value: T,
    loc: Loc,
}

/// The values obtained so far (first one wins, except the lists).
#[derive(Default)]
struct Settings {
    hostname: Option<String>,
    port: Option<u16>,
    user: Option<String>,
    host_key_alias: Option<String>,
    identity_files: Vec<Located<String>>,
    certificate_files: Vec<Located<String>>,
    identities_only: Option<bool>,
    identity_agent: Option<Located<String>>,
    pubkey: Option<bool>,
    kbd_interactive: Option<bool>,
    password: Option<bool>,
    preferred: Option<Vec<String>>,
    batch_mode: Option<bool>,
    password_prompts: Option<u32>,
    proxy_jump: Option<Located<String>>,
    proxy_command: Option<Located<String>>,
    user_known_hosts: Option<Located<Vec<String>>>,
    global_known_hosts: Option<Vec<String>>,
    strict: Option<StrictMode>,
    hash_known_hosts: Option<bool>,
    connect_timeout: Option<Duration>,
    alive_interval: Option<Duration>,
    alive_count: Option<u32>,
    local_forwards: Vec<(String, u16)>,
    /// Unsupported keywords whose first value was already seen.
    unsupported_seen: Vec<String>,
}

fn first<T>(slot: &mut Option<T>, value: T) {
    if slot.is_none() {
        *slot = Some(value);
    }
}

struct Resolver<'a> {
    alias: &'a str,
    env: &'a SshEnv,
    files: &'a dyn ConfigFiles,
    s: Settings,
    warnings: Vec<ConfigWarning>,
    /// The files being read, outermost first (cycle detection).
    stack: Vec<PathBuf>,
}

/// [`super::resolve`] over any file source.
pub(super) fn resolve_in(
    host: &str,
    ov: &Overrides,
    env: &SshEnv,
    files: &dyn ConfigFiles,
) -> Result<ResolvedHost, SshError> {
    let mut r = Resolver {
        alias: host,
        env,
        files,
        s: Settings {
            // The form's fields are obtained before any file is read.
            user: ov.user.clone(),
            port: ov.port,
            ..Settings::default()
        },
        warnings: Vec::new(),
        stack: Vec::new(),
    };
    r.read_file(&env.user_config, Scope::User, 0, false, &mut true)?;
    r.read_file(&env.system_config, Scope::System, 0, false, &mut true)?;
    r.finish(ov)
}

/// An error at line `loc`.
fn config_error(loc: &Loc, message: String) -> SshError {
    SshError::Config {
        file: loc.file.clone(),
        line: Some(loc.line),
        message,
    }
}

/// Keywords that decide where the connection goes or how host keys are
/// checked: a value of theirs that cannot be used is an error, never a
/// fallback to something weaker (another route, no `known_hosts`).
fn decides_route_or_host_keys(kw: &str) -> bool {
    matches!(
        kw,
        "hostname"
            | "port"
            | "proxyjump"
            | "proxycommand"
            | "userknownhostsfile"
            | "stricthostkeychecking"
    )
}

impl Resolver<'_> {
    fn warn(&mut self, loc: &Loc, message: String) {
        self.warnings.push(ConfigWarning {
            file: loc.file.clone(),
            line: loc.line,
            message,
        });
    }

    /// Reads one file. `active` is whether its first lines apply; with
    /// `never_match`, no `Host`/`Match` in it applies (an `Include` from a
    /// block that does not apply).
    fn read_file(
        &mut self,
        path: &Path,
        scope: Scope,
        depth: usize,
        never_match: bool,
        active: &mut bool,
    ) -> Result<(), SshError> {
        let bytes = self.files.read(path).map_err(|e| SshError::Config {
            file: path.to_path_buf(),
            line: None,
            message: trf(Msg::SshConfigReadFailed, &[("msg", &e)]),
        })?;
        let Some(bytes) = bytes else {
            return Ok(());
        };
        let text = String::from_utf8(bytes).map_err(|e| {
            let valid = &e.as_bytes()[..e.utf8_error().valid_up_to()];
            SshError::Config {
                file: path.to_path_buf(),
                line: Some(valid.iter().filter(|b| **b == b'\n').count() + 1),
                message: tr(Msg::SshConfigNotUtf8).to_string(),
            }
        })?;
        self.stack.push(path.to_path_buf());
        for (i, line) in text.split('\n').enumerate() {
            let loc = Loc {
                file: path.to_path_buf(),
                line: i + 1,
            };
            self.line(line, &loc, scope, depth, never_match, active)?;
        }
        self.stack.pop();
        Ok(())
    }

    fn line(
        &mut self,
        text: &str,
        loc: &Loc,
        scope: Scope,
        depth: usize,
        never_match: bool,
        active: &mut bool,
    ) -> Result<(), SshError> {
        let Some((keyword, rest)) = split_line(text) else {
            return Ok(());
        };
        if keyword.is_empty() {
            return Ok(());
        }
        let kw = keyword.to_ascii_lowercase();
        // A broken `Host`/`Match`/`Include` line would change which lines
        // apply, and a broken route or host-key line what they mean: both
        // are errors (as in OpenSSH, which rejects the whole file for
        // any). Other broken lines only warn.
        let fatal = matches!(kw.as_str(), "host" | "match" | "include")
            || (*active && decides_route_or_host_keys(&kw));
        let problem = match split_args(rest) {
            None => Err(tr(Msg::SshConfigBadQuotes).to_string()),
            Some(args) if args.is_empty() => {
                Err(trf(Msg::SshConfigMissingArgument, &[("keyword", &keyword)]))
            }
            Some(args) => Ok(args),
        };
        let args = match problem {
            Ok(args) => args,
            Err(message) if fatal => return Err(config_error(loc, message)),
            Err(message) => {
                self.warn(loc, message);
                return Ok(());
            }
        };
        match kw.as_str() {
            "host" => *active = !never_match && host_matches(self.alias, &args),
            "match" => {
                let matched = self.match_line(&args, loc)?;
                *active = !never_match && matched;
            }
            "include" => self.include(&args, loc, scope, depth, *active, never_match)?,
            _ if *active => self.apply(&kw, keyword, &args, rest, loc)?,
            _ => {}
        }
        Ok(())
    }

    /// The host `Match host` sees: the `HostName` obtained so far (with
    /// `%h` expanded), else the alias.
    fn current_host(&self) -> String {
        match &self.s.hostname {
            Some(h) => expand_hostname(h, self.alias),
            None => self.alias.to_string(),
        }
    }

    /// Whether a `Match` line applies. `canonical` and `final` are true
    /// (this single pass is the final one: hosts are never
    /// canonicalized). Other unsupported criteria make it not apply, with
    /// a warning when the supported ones matched. A malformed line is an
    /// error.
    fn match_line(&mut self, args: &[String], loc: &Loc) -> Result<bool, SshError> {
        let mut result = true;
        let mut unsupported: Vec<String> = Vec::new();
        let mut bad = false;
        let mut i = 0;
        while i < args.len() {
            let attr = args[i].as_str();
            i += 1;
            let (negated, name) = match attr.strip_prefix('!') {
                Some(n) => (true, n),
                None => (false, attr),
            };
            let lname = name.to_ascii_lowercase();
            let matched = match lname.as_str() {
                "all" => {
                    let alone = args.iter().all(|a| {
                        a == attr
                            || matches!(a.to_ascii_lowercase().as_str(), "canonical" | "final")
                    });
                    if !alone {
                        bad = true;
                        break;
                    }
                    true
                }
                "canonical" | "final" => true,
                "host" | "originalhost" | "user" | "localuser" => {
                    let Some(list) = args.get(i) else {
                        bad = true;
                        break;
                    };
                    i += 1;
                    match lname.as_str() {
                        "host" => pattern_list_matches(&self.current_host(), list, true),
                        "originalhost" => pattern_list_matches(self.alias, list, true),
                        "user" => {
                            let user = self.s.user.as_deref().unwrap_or(self.env.local_user());
                            pattern_list_matches(user, list, false)
                        }
                        _ => pattern_list_matches(self.env.local_user(), list, false),
                    }
                }
                "exec" | "localnetwork" | "tagged" => {
                    if args.get(i).is_none() {
                        bad = true;
                        break;
                    }
                    i += 1;
                    unsupported.push(name.to_string());
                    continue;
                }
                _ => {
                    // Unknown: its argument count is unknown too.
                    unsupported.push(name.to_string());
                    break;
                }
            };
            if matched == negated {
                result = false;
            }
        }
        if bad {
            return Err(config_error(loc, tr(Msg::SshConfigBadMatch).to_string()));
        }
        if !unsupported.is_empty() {
            if result {
                for criterion in unsupported {
                    self.warn(
                        loc,
                        trf(Msg::SshConfigMatchUnsupported, &[("criterion", &criterion)]),
                    );
                }
            }
            return Ok(false);
        }
        Ok(result)
    }

    fn include(
        &mut self,
        args: &[String],
        loc: &Loc,
        scope: Scope,
        depth: usize,
        active: bool,
        never_match: bool,
    ) -> Result<(), SshError> {
        for arg in args {
            let Some(pattern) = self.include_path(arg, scope) else {
                return Err(config_error(
                    loc,
                    trf(
                        Msg::SshConfigBadValue,
                        &[("keyword", &"Include"), ("value", arg)],
                    ),
                ));
            };
            for file in glob(self.files, &pattern) {
                if self.stack.contains(&file) {
                    return Err(config_error(
                        loc,
                        trf(Msg::SshConfigIncludeCycle, &[("path", &file.display())]),
                    ));
                }
                if depth + 1 > MAX_INCLUDE_DEPTH {
                    return Err(config_error(
                        loc,
                        trf(Msg::SshConfigIncludeDepth, &[("max", &MAX_INCLUDE_DEPTH)]),
                    ));
                }
                // A Host/Match inside the file does not change the state
                // of the including file.
                let mut file_active = active;
                self.read_file(
                    &file,
                    scope,
                    depth + 1,
                    never_match || !active,
                    &mut file_active,
                )?;
            }
        }
        Ok(())
    }

    /// An `Include` argument as a path: `~/…` (user file only), absolute,
    /// or relative to `~/.ssh` / the system file's directory.
    fn include_path(&self, arg: &str, scope: Scope) -> Option<PathBuf> {
        if arg.starts_with('~') {
            return match scope {
                Scope::User => Some(PathBuf::from(tilde(arg, &self.env.home))),
                Scope::System => None,
            };
        }
        let path = Path::new(arg);
        if path.is_absolute() {
            return Some(path.to_path_buf());
        }
        Some(match scope {
            Scope::User => self.env.home.join(".ssh").join(path),
            Scope::System => system_dir(self.env).join(path),
        })
    }

    /// Applies one line of a block that applies. A value that cannot be
    /// used is an error for the keywords of [`decides_route_or_host_keys`]
    /// and a warning for the others.
    fn apply(
        &mut self,
        kw: &str,
        keyword: &str,
        args: &[String],
        rest: &str,
        loc: &Loc,
    ) -> Result<(), SshError> {
        let a0 = args[0].as_str();
        let located = |value: String| Located {
            value,
            loc: loc.clone(),
        };
        let bad_value = || {
            trf(
                Msg::SshConfigBadValue,
                &[("keyword", &keyword), ("value", &rest)],
            )
        };
        let ok = match kw {
            "hostname" => {
                // Only `%h` and `%%`; checked now, expanded later.
                percent(a0, &[('h', "")]).map_err(|m| config_error(loc, m))?;
                first(&mut self.s.hostname, a0.to_string());
                true
            }
            "port" => {
                let p = port(a0).ok_or_else(|| config_error(loc, bad_value()))?;
                first(&mut self.s.port, p);
                true
            }
            "user" => {
                first(&mut self.s.user, a0.to_string());
                true
            }
            "hostkeyalias" => {
                first(&mut self.s.host_key_alias, a0.to_string());
                true
            }
            "identityfile" => {
                self.s.identity_files.push(located(a0.to_string()));
                true
            }
            "certificatefile" => {
                self.s.certificate_files.push(located(a0.to_string()));
                true
            }
            "identitiesonly" => flag(a0)
                .map(|v| first(&mut self.s.identities_only, v))
                .is_some(),
            "identityagent" => {
                first(&mut self.s.identity_agent, located(a0.to_string()));
                true
            }
            "pubkeyauthentication" => {
                let v = match a0.to_ascii_lowercase().as_str() {
                    "unbound" | "host-bound" => Some(true),
                    other => flag(other),
                };
                v.map(|v| first(&mut self.s.pubkey, v)).is_some()
            }
            "kbdinteractiveauthentication" | "challengeresponseauthentication" => flag(a0)
                .map(|v| first(&mut self.s.kbd_interactive, v))
                .is_some(),
            "passwordauthentication" => flag(a0).map(|v| first(&mut self.s.password, v)).is_some(),
            "preferredauthentications" => {
                let list = a0
                    .split(',')
                    .filter(|m| !m.is_empty())
                    .map(str::to_ascii_lowercase)
                    .collect();
                first(&mut self.s.preferred, list);
                true
            }
            "batchmode" => flag(a0).map(|v| first(&mut self.s.batch_mode, v)).is_some(),
            "numberofpasswordprompts" => a0
                .parse::<u32>()
                .map(|v| first(&mut self.s.password_prompts, v))
                .is_ok(),
            "proxyjump" => {
                let none = a0.eq_ignore_ascii_case("none");
                if args.len() != 1 || !(none || jump_list(a0).is_some()) {
                    return Err(config_error(loc, bad_value()));
                }
                // ProxyJump and ProxyCommand: the first one obtained wins
                // (OpenSSH's `parse_jump`).
                if self.s.proxy_jump.is_none() && self.s.proxy_command.is_none() {
                    if none {
                        self.s.proxy_jump = Some(located("none".to_string()));
                    } else {
                        self.s.proxy_jump = Some(located(a0.to_string()));
                        self.s.proxy_command = Some(located("none".to_string()));
                    }
                }
                true
            }
            "proxycommand" => {
                // Like OpenSSH's `oProxyCommand`: skipped once any
                // ProxyJump, `none` included, was obtained. The raw rest of
                // the line, quotes included: it goes to sh.
                if self.s.proxy_jump.is_none() {
                    first(&mut self.s.proxy_command, located(rest.to_string()));
                }
                true
            }
            "userknownhostsfile" => {
                first(
                    &mut self.s.user_known_hosts,
                    Located {
                        value: args.to_vec(),
                        loc: loc.clone(),
                    },
                );
                true
            }
            "globalknownhostsfile" => {
                first(&mut self.s.global_known_hosts, args.to_vec());
                true
            }
            "stricthostkeychecking" => {
                let mode = match a0.to_ascii_lowercase().as_str() {
                    "yes" | "true" => Some(StrictMode::Yes),
                    "ask" => Some(StrictMode::Ask),
                    "accept-new" | "no" | "off" | "false" => Some(StrictMode::AcceptNew),
                    _ => None,
                };
                let mode = mode.ok_or_else(|| config_error(loc, bad_value()))?;
                first(&mut self.s.strict, mode);
                true
            }
            "hashknownhosts" => flag(a0)
                .map(|v| first(&mut self.s.hash_known_hosts, v))
                .is_some(),
            "connecttimeout" => duration(a0)
                .map(|d| first(&mut self.s.connect_timeout, d))
                .is_some(),
            "serveraliveinterval" => duration(a0)
                .map(|d| first(&mut self.s.alive_interval, d))
                .is_some(),
            "serveralivecountmax" => a0
                .parse::<u32>()
                .map(|v| first(&mut self.s.alive_count, v))
                .is_ok(),
            "localforward" => match local_forward(args) {
                Ok(Some(target)) => {
                    self.s.local_forwards.push(target);
                    true
                }
                Ok(None) => true,
                Err(()) => false,
            },
            "controlmaster" | "controlpath" | "proxyusefdpass" | "canonicalizehostname" => {
                self.unsupported(kw, keyword, a0, loc);
                true
            }
            // They decide whether a host key is trusted, and nothing here
            // consults them: fail closed instead of trusting a revoked key
            // or prompting for a key the command would pin.
            "revokedhostkeys" | "knownhostscommand" => {
                if !a0.eq_ignore_ascii_case("none") {
                    let message = trf(Msg::SshConfigRefused, &[("keyword", &keyword)]);
                    return Err(config_error(loc, message));
                }
                true
            }
            // AddKeysToAgent is ignored on purpose (keys are never added),
            // and so is GSSAPIAuthentication (stock Debian/Ubuntu turn it on
            // for every host; OpenSSH skips it too when GSSAPI is not
            // available), like every keyword that does not matter here.
            _ => true,
        };
        if !ok {
            let message = bad_value();
            self.warn(loc, message);
        }
        Ok(())
    }

    /// Warns about an unsupported keyword whose first value would change
    /// the connection.
    fn unsupported(&mut self, kw: &str, keyword: &str, value: &str, loc: &Loc) {
        if self.s.unsupported_seen.iter().any(|k| k == kw) {
            return;
        }
        self.s.unsupported_seen.push(kw.to_string());
        let v = value.to_ascii_lowercase();
        let changes = match kw {
            "controlmaster" => !matches!(v.as_str(), "no" | "false"),
            "canonicalizehostname" => matches!(v.as_str(), "yes" | "always" | "true"),
            "controlpath" => v != "none",
            _ => flag(&v) == Some(true),
        };
        if changes {
            self.warn(
                loc,
                trf(Msg::SshConfigUnsupported, &[("keyword", &keyword)]),
            );
        }
    }

    /// Expands the tokens and fills in the defaults. A `ProxyCommand`,
    /// `ProxyJump` or `UserKnownHostsFile` that cannot be expanded is an
    /// error.
    fn finish(mut self, ov: &Overrides) -> Result<ResolvedHost, SshError> {
        let s = std::mem::take(&mut self.s);
        let env = self.env;
        let hostname = match &s.hostname {
            Some(h) => expand_hostname(h, self.alias),
            None => self.alias.to_string(),
        };
        let port = s.port.unwrap_or(22);
        let user = s
            .user
            .clone()
            .unwrap_or_else(|| env.local_user().to_string());
        let short_host = env
            .local_host
            .split('.')
            .next()
            .unwrap_or_default()
            .to_string();
        let port_text = port.to_string();
        let home = env.home.display().to_string();
        let uid = env.uid().to_string();
        let key_alias = s.host_key_alias.as_deref().unwrap_or(&hostname);
        let jump = match &s.proxy_jump {
            Some(j) if j.value != "none" => j.value.as_str(),
            _ => "",
        };
        let tokens: [(char, &str); 11] = [
            ('h', &hostname),
            ('p', &port_text),
            ('r', &user),
            ('u', env.local_user()),
            ('n', self.alias),
            ('d', &home),
            ('l', &env.local_host),
            ('L', &short_host),
            ('i', &uid),
            ('k', key_alias),
            ('j', jump),
        ];
        let proxy_tokens: [(char, &str); 4] = [
            ('h', &hostname),
            ('n', self.alias),
            ('p', &port_text),
            ('r', &user),
        ];
        let path = |raw: &str| -> Result<PathBuf, String> {
            let t = tilde(raw, &env.home);
            let t = dollar(&t, &env.vars)?;
            Ok(PathBuf::from(percent(&t, &tokens)?))
        };

        let mut identity_files: Vec<IdentityFile> = Vec::new();
        if let Some(k) = &ov.identity_file {
            let p = match k.to_str() {
                Some(t) => path(t).unwrap_or_else(|_| PathBuf::from(tilde(t, &env.home))),
                None => k.clone(),
            };
            identity_files.push(IdentityFile {
                path: p,
                explicit: true,
            });
        }
        for l in &s.identity_files {
            match path(&l.value) {
                Ok(p) => identity_files.push(IdentityFile {
                    path: p,
                    explicit: true,
                }),
                Err(m) => self.warn(&l.loc, m),
            }
        }
        if ov.identity_file.is_none() && s.identity_files.is_empty() {
            let ssh = env.home.join(".ssh");
            for name in [
                "id_rsa",
                "id_ecdsa",
                "id_ecdsa_sk",
                "id_ed25519",
                "id_ed25519_sk",
            ] {
                identity_files.push(IdentityFile {
                    path: ssh.join(name),
                    explicit: false,
                });
            }
        }
        let mut seen: Vec<PathBuf> = Vec::new();
        identity_files.retain(|id| {
            let new = !seen.contains(&id.path);
            seen.push(id.path.clone());
            new
        });

        let mut certificate_files = Vec::new();
        for l in &s.certificate_files {
            match path(&l.value) {
                Ok(p) => certificate_files.push(p),
                Err(m) => self.warn(&l.loc, m),
            }
        }

        let identity_agent = match &s.identity_agent {
            None => AgentSource::Default,
            Some(l) if l.value == "none" => AgentSource::Disabled,
            Some(l) if l.value == "SSH_AUTH_SOCK" => AgentSource::Default,
            Some(l) => {
                // `$VAR` names a variable holding the socket; `${VAR}/…` is
                // an ordinary path with a variable in it.
                let variable = l.value.strip_prefix('$').filter(|n| !n.starts_with('{'));
                let resolved = match variable {
                    Some("SSH_AUTH_SOCK") => Ok(None),
                    Some(name) => env
                        .vars
                        .get(name)
                        .map(|v| Some(PathBuf::from(v)))
                        .ok_or_else(|| {
                            trf(
                                Msg::SshConfigUnsetVariable,
                                &[("name", &name), ("value", &l.value)],
                            )
                        }),
                    None => path(&l.value).map(Some),
                };
                match resolved {
                    Ok(Some(p)) => AgentSource::Path(p),
                    Ok(None) => AgentSource::Default,
                    Err(m) => {
                        self.warn(&l.loc, m);
                        AgentSource::Disabled
                    }
                }
            }
        };

        let proxy = match (&s.proxy_command, &s.proxy_jump) {
            (Some(c), _) if c.value != "none" => Proxy::Command(
                percent(&c.value, &proxy_tokens).map_err(|m| config_error(&c.loc, m))?,
            ),
            (_, Some(j)) if j.value != "none" => {
                let list = percent(&j.value, &proxy_tokens).and_then(|v| {
                    jump_list(&v).ok_or_else(|| {
                        trf(
                            Msg::SshConfigBadValue,
                            &[("keyword", &"ProxyJump"), ("value", &v)],
                        )
                    })
                });
                Proxy::Jump(list.map_err(|m| config_error(&j.loc, m))?)
            }
            _ => Proxy::Direct,
        };

        let user_known_hosts = match &s.user_known_hosts {
            Some(l) if l.value == ["none"] => Vec::new(),
            Some(l) => {
                let mut files = Vec::new();
                for raw in &l.value {
                    files.push(path(raw).map_err(|m| config_error(&l.loc, m))?);
                }
                files
            }
            None => {
                let ssh = env.home.join(".ssh");
                vec![ssh.join("known_hosts"), ssh.join("known_hosts2")]
            }
        };
        let global_known_hosts = match &s.global_known_hosts {
            Some(list) if list == &["none"] => Vec::new(),
            Some(list) => list
                .iter()
                .map(|raw| PathBuf::from(tilde(raw, &env.home)))
                .collect(),
            None => {
                let dir = system_dir(env);
                vec![dir.join("ssh_known_hosts"), dir.join("ssh_known_hosts2")]
            }
        };

        Ok(ResolvedHost {
            alias: self.alias.to_string(),
            hostname,
            port,
            user,
            host_key_alias: s.host_key_alias,
            identity_files,
            certificate_files,
            identities_only: s.identities_only.unwrap_or(false),
            identity_agent,
            proxy,
            user_known_hosts,
            global_known_hosts,
            strict: s.strict.unwrap_or(StrictMode::Ask),
            hash_known_hosts: s.hash_known_hosts.unwrap_or(false),
            methods: Methods {
                pubkey: s.pubkey.unwrap_or(true),
                kbd_interactive: s.kbd_interactive.unwrap_or(true),
                password: s.password.unwrap_or(true),
                preferred: s.preferred.unwrap_or_else(|| {
                    ["publickey", "keyboard-interactive", "password"]
                        .map(str::to_string)
                        .to_vec()
                }),
            },
            batch_mode: s.batch_mode.unwrap_or(false),
            password_prompts: s.password_prompts.unwrap_or(3),
            connect_timeout: s.connect_timeout.filter(|d| !d.is_zero()),
            alive_interval: s.alive_interval.unwrap_or(DEFAULT_ALIVE_INTERVAL),
            alive_count: s.alive_count.unwrap_or(3),
            local_forwards: s.local_forwards,
            warnings: self.warnings,
        })
    }
}

/// The system config's directory (`/etc/ssh`).
fn system_dir(env: &SshEnv) -> PathBuf {
    env.system_config
        .parent()
        .map_or_else(|| PathBuf::from("/etc/ssh"), Path::to_path_buf)
}

/// `HostName` accepts `%h` (the alias) and `%%` (checked when the line is
/// read; anything else is kept as written).
fn expand_hostname(raw: &str, alias: &str) -> String {
    percent(raw, &[('h', alias)]).unwrap_or_else(|_| raw.to_string())
}

/// `~` and `~/…` become the home directory.
fn tilde(raw: &str, home: &Path) -> String {
    if raw == "~" {
        home.display().to_string()
    } else if let Some(rest) = raw.strip_prefix("~/") {
        home.join(rest).display().to_string()
    } else {
        raw.to_string()
    }
}

/// `${VAR}` becomes the variable's value; an unset one is an error.
fn dollar(raw: &str, vars: &BTreeMap<String, String>) -> Result<String, String> {
    let mut out = String::new();
    let mut rest = raw;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find('}') else {
            return Err(trf(Msg::SshConfigBadVariable, &[("value", &raw)]));
        };
        let name = &after[..end];
        match vars.get(name) {
            Some(v) => out.push_str(v),
            None => {
                return Err(trf(
                    Msg::SshConfigUnsetVariable,
                    &[("name", &name), ("value", &raw)],
                ))
            }
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

/// `%x` tokens from `tokens`, and `%%`; any other is an error (`%C`, the
/// connection hash, is not supported yet).
fn percent(raw: &str, tokens: &[(char, &str)]) -> Result<String, String> {
    let mut out = String::new();
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('%') => out.push('%'),
            Some(t) => match tokens.iter().find(|(k, _)| *k == t) {
                Some((_, v)) => out.push_str(v),
                None if t == 'C' => {
                    return Err(trf(
                        Msg::SshConfigTokenUnsupported,
                        &[("token", &"%C"), ("value", &raw)],
                    ))
                }
                None => {
                    return Err(trf(
                        Msg::SshConfigUnknownToken,
                        &[("token", &format!("%{t}")), ("value", &raw)],
                    ))
                }
            },
            None => {
                return Err(trf(
                    Msg::SshConfigUnknownToken,
                    &[("token", &"%"), ("value", &raw)],
                ))
            }
        }
    }
    Ok(out)
}
