//! The SSH section of the connection form (design §6.10): what
//! `ssh_config` resolves for the `SSH host` ([`SshPreview`], built off the
//! UI thread), the rows under it, and the hints of the empty SSH fields.

use std::path::Path;

use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::connection_form::{ConnectionFormState, FormField};
use super::cut;
use crate::i18n::{tr, trf, Msg};
use crate::ssh::config::{
    local_forward_target, resolve, AgentSource, ConfigWarning, Overrides, Proxy, ResolvedHost,
};
use crate::ssh::SshEnv;
use crate::ui::theme::Theme;

/// Most warnings the form shows under the resolution line.
const PREVIEW_WARNINGS: usize = 3;

/// What `ssh_config` resolves for the form's `SSH host`, as the form shows
/// it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshPreview {
    /// `→ {user}@{host}:{port} · {agent | key …}`.
    pub line: String,
    /// The hops on the way (`via bastion1 → bastion2`, or the
    /// `ProxyCommand`), when there are any.
    pub via: Option<String>,
    /// The SSH user.
    pub user: String,
    /// Whether `ssh_config` set the user (otherwise it is the local user).
    pub user_from_config: bool,
    /// The SSH port.
    pub port: u16,
    /// Whether `ssh_config` set the port (otherwise it is 22).
    pub port_from_config: bool,
    /// The first key named by the form or by `IdentityFile` (`~` for the
    /// home directory); `None` when only the default keys apply.
    pub key: Option<String>,
    /// `ssh_config` lines ignored or only partly understood
    /// (`file:line: message`).
    pub warnings: Vec<String>,
    /// The destination of the alias's first `LocalForward`, which suggests
    /// the database's host and port.
    pub local_forward: Option<(String, u16)>,
}

impl SshPreview {
    /// Resolves `host` with the form's overrides `ov` through the
    /// `ssh_config` of `env`. Reads files (blocking I/O): call it off the
    /// UI thread. The error is the localized config error.
    pub fn resolve(host: &str, ov: &Overrides, env: &SshEnv) -> Result<SshPreview, String> {
        resolve(host, ov, env)
            .map(|r| SshPreview::of(&r, env))
            .map_err(|e| e.localized())
    }

    /// What the form shows of `r`.
    pub fn of(r: &ResolvedHost, env: &SshEnv) -> SshPreview {
        let host = if r.hostname.contains(':') {
            format!("[{}]", r.hostname)
        } else {
            r.hostname.clone()
        };
        let key = r
            .identity_files
            .iter()
            .find(|k| k.explicit)
            .map(|k| home_relative(&k.path, &env.home));
        let agent = match &r.identity_agent {
            AgentSource::Default => env.agent_socket.is_some(),
            AgentSource::Path(_) => true,
            AgentSource::Disabled => false,
        };
        let mut auth = Vec::new();
        if r.methods.pubkey {
            if agent {
                auth.push(tr(Msg::FormSshAgent).to_string());
            }
            match &key {
                Some(k) => auth.push(trf(Msg::FormSshKeyNamed, &[("key", k)])),
                None if !agent => auth.push(tr(Msg::FormSshDefaultKeys).to_string()),
                None => {}
            }
        }
        let mut line = format!("→ {}@{host}:{}", r.user, r.port);
        if !auth.is_empty() {
            line.push_str(" · ");
            line.push_str(&auth.join(" · "));
        }
        let via = match &r.proxy {
            Proxy::Direct => None,
            Proxy::Jump(hops) => {
                let hops: Vec<String> = hops
                    .iter()
                    .map(|h| {
                        let mut s = String::new();
                        if let Some(u) = &h.user {
                            s.push_str(u);
                            s.push('@');
                        }
                        s.push_str(&h.host);
                        if let Some(p) = h.port {
                            s.push_str(&format!(":{p}"));
                        }
                        s
                    })
                    .collect();
                Some(trf(Msg::FormSshVia, &[("hops", &hops.join(" → "))]))
            }
            Proxy::Command(command) => Some(trf(Msg::FormSshViaCommand, &[("command", command)])),
        };
        SshPreview {
            line,
            via,
            user: r.user.clone(),
            user_from_config: r.user != env.local_user(),
            port: r.port,
            port_from_config: r.port != 22,
            key,
            warnings: r
                .warnings
                .iter()
                .map(|w| warning_text(w, &env.home))
                .collect(),
            local_forward: local_forward_target(r),
        }
    }
}

/// `path` with the home directory written `~`.
fn home_relative(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) if !home.as_os_str().is_empty() => format!("~/{}", rest.display()),
        _ => path.display().to_string(),
    }
}

/// `file:line: message` (no line for the form's own fields).
fn warning_text(w: &ConfigWarning, home: &Path) -> String {
    let file = home_relative(&w.file, home);
    if w.line == 0 {
        format!("{file}: {}", w.message)
    } else {
        format!("{file}:{}: {}", w.line, w.message)
    }
}

/// The rows under the `SSH host` field, `width` columns wide and indented
/// by `indent`: the resolution line, the hops and the warnings, or the
/// config error. None while the tunnel is off or nothing was resolved yet.
pub(super) fn preview_rows(
    f: &ConnectionFormState,
    t: &Theme,
    indent: usize,
    width: usize,
) -> Vec<Line<'static>> {
    let Some(preview) = f.ssh_preview.as_ref().filter(|_| f.ssh_on) else {
        return Vec::new();
    };
    let room = width.saturating_sub(indent);
    let row = |text: &str, style: Style| {
        Line::from(vec![
            Span::raw(" ".repeat(indent)),
            Span::styled(cut(text, room), style),
        ])
    };
    match preview {
        Err(e) => vec![row(e, Style::default().fg(t.error))],
        Ok(p) => {
            let dim = Style::default().fg(t.dim);
            let mut out = vec![row(&p.line, Style::default().fg(t.accent))];
            if let Some(via) = &p.via {
                out.push(row(via, dim));
            }
            for w in p.warnings.iter().take(PREVIEW_WARNINGS) {
                out.push(row(w, Style::default().fg(t.warning)));
            }
            out
        }
    }
}

/// What an empty SSH field shows instead of a value (dim): the value
/// `ssh_config` gives it, or its default.
pub(super) fn placeholder(f: &ConnectionFormState, field: FormField) -> Option<String> {
    let preview = f.ssh_preview.as_ref().and_then(|p| p.as_ref().ok());
    let from = |set: bool, value: &str| {
        let msg = if set {
            Msg::FormSshFromConfig
        } else {
            Msg::FormSshDefault
        };
        trf(msg, &[("value", &value)])
    };
    match field {
        FormField::SshUser if f.ssh_user.trim().is_empty() => {
            preview.map(|p| from(p.user_from_config, &p.user))
        }
        FormField::SshPort if f.ssh_port.trim().is_empty() => {
            preview.map(|p| from(p.port_from_config, &p.port.to_string()))
        }
        FormField::SshKey if f.ssh_key.trim().is_empty() => {
            Some(match preview.and_then(|p| p.key.as_ref()) {
                Some(k) => from(true, k),
                None => tr(Msg::FormSshDefaultKey).to_string(),
            })
        }
        _ => None,
    }
}
