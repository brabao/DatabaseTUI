//! The chain of hops to a host (design §6.5): `ProxyJump` hops are each
//! resolved through `ssh_config` as hosts of their own, whose own
//! `ProxyJump`/`ProxyCommand` is followed in turn, as OpenSSH does. Hop
//! `n + 1` runs over a `direct-tcpip` channel hop `n` opens to it; the
//! first hop runs over TCP or its `ProxyCommand`.

use super::{label, login_over, step_limit, timed_out, EstablishCtx, Login, Transport};
use crate::i18n::{trf, Msg};
use crate::ssh::config::{resolve, JumpSpec, Overrides, Proxy, ResolvedHost};
use crate::ssh::deadline::{Deadline, Elapsed};
use crate::ssh::{HopLabel, SshEnv, SshError};

/// The most SSH servers one chain may go through, the target included
/// (Global Constraints).
pub(crate) const MAX_HOPS: usize = 8;

/// How a hop of the chain is reached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Reach {
    /// Straight over TCP.
    Tcp,
    /// Over this command's stdio (`ProxyCommand`).
    Command(String),
    /// Over a channel of the hop before it (`ProxyJump`).
    Previous,
}

/// One hop of the chain, as `ssh_config` resolved it.
#[derive(Debug, Clone)]
pub(crate) struct PlannedHop {
    /// What `ssh_config` says about it.
    pub(crate) host: ResolvedHost,
    /// How it is reached.
    pub(crate) reach: Reach,
}

/// The hops to `host` (with the form's `ov`), first to last; the last is
/// `host` itself. Reads the config files (blocking). A `ProxyJump` cycle
/// or more than [`MAX_HOPS`] hops is a [`SshError::Config`].
pub(crate) fn plan(host: &str, ov: &Overrides, env: &SshEnv) -> Result<Vec<PlannedHop>, SshError> {
    let mut planner = Planner {
        env,
        path: Vec::new(),
        hops: Vec::new(),
    };
    planner.host(host, ov, None)?;
    Ok(planner.hops)
}

struct Planner<'a> {
    env: &'a SshEnv,
    /// The hosts being resolved, outermost first (to find cycles).
    path: Vec<String>,
    /// The hops planned so far, first to last.
    hops: Vec<PlannedHop>,
}

impl Planner<'_> {
    /// Plans the hops in front of `name`, then `name` itself. `jumps`
    /// replaces the host's own proxy (like `ssh -J`): the hops before it in
    /// a `ProxyJump` list.
    fn host(
        &mut self,
        name: &str,
        ov: &Overrides,
        jumps: Option<&[JumpSpec]>,
    ) -> Result<(), SshError> {
        let key = name.to_ascii_lowercase();
        if self.path.contains(&key) {
            let mut path = self.path.clone();
            path.push(key);
            return Err(self.error(trf(Msg::SshJumpCycle, &[("path", &path.join(" → "))])));
        }
        if self.path.len() + self.hops.len() >= MAX_HOPS {
            return Err(self.error(trf(Msg::SshTooManyHops, &[("max", &MAX_HOPS)])));
        }
        let host = resolve(name, ov, self.env)?;
        let proxy = match jumps {
            Some(list) => Proxy::Jump(list.to_vec()),
            None => host.proxy.clone(),
        };
        self.path.push(key);
        let reach = match proxy {
            Proxy::Direct => Reach::Tcp,
            Proxy::Command(command) => Reach::Command(command),
            Proxy::Jump(list) => {
                let Some((last, before)) = list.split_last() else {
                    // The resolver never makes an empty list; treat it as
                    // no jump.
                    self.path.pop();
                    self.hops.push(PlannedHop {
                        host,
                        reach: Reach::Tcp,
                    });
                    return Ok(());
                };
                let jump_ov = Overrides {
                    user: last.user.clone(),
                    port: last.port,
                    identity_file: None,
                };
                let jumps = (!before.is_empty()).then_some(before);
                self.host(&last.host, &jump_ov, jumps)?;
                Reach::Previous
            }
        };
        self.path.pop();
        self.hops.push(PlannedHop { host, reach });
        Ok(())
    }

    fn error(&self, message: String) -> SshError {
        SshError::Config {
            file: self.env.user_config.clone(),
            line: None,
            message,
        }
    }
}

/// The labels of the planned hops: the ones after the first say `via` the
/// first one's alias.
pub(crate) fn labels(hops: &[PlannedHop]) -> Vec<HopLabel> {
    let via = (hops.len() > 1).then(|| hops[0].host.alias.clone());
    hops.iter()
        .enumerate()
        .map(|(i, h)| label(&h.host, if i == 0 { None } else { via.clone() }))
        .collect()
}

/// Logs in to every hop of `hops`, first to last, each over the transport
/// its [`Reach`] says. `before` runs before each hop (progress), `after`
/// right after each login (its index, whether it is the last hop, the
/// login). The logins of a chain stay alive together: hop `n + 1` runs
/// through hop `n`.
pub(crate) async fn establish(
    hops: &[PlannedHop],
    ctx: &EstablishCtx,
    mut before: impl FnMut(&HopLabel),
    mut after: impl FnMut(usize, bool, &mut Login),
) -> Result<Vec<Login>, SshError> {
    let labels = labels(hops);
    let mut logins: Vec<Login> = Vec::with_capacity(hops.len());
    for (i, (planned, hop)) in hops.iter().zip(&labels).enumerate() {
        before(hop);
        let transport = match (&planned.reach, logins.last()) {
            (Reach::Tcp, _) => Transport::Tcp,
            (Reach::Command(command), _) => Transport::Command(command.clone()),
            (Reach::Previous, Some(previous)) => {
                Transport::Stream(open_to(previous, &planned.host, hop, ctx).await?)
            }
            (Reach::Previous, None) => {
                // Invariant of `plan`: a hop reached through the previous
                // one is never first.
                return Err(SshError::Unsupported("ProxyJump without a first hop"));
            }
        };
        let mut login = login_over(transport, &planned.host, hop, ctx).await?;
        after(i, i + 1 == hops.len(), &mut login);
        logins.push(login);
    }
    Ok(logins)
}

/// A channel from `previous` to the next hop `r`, within `r`'s step limit;
/// a refusal means `r` cannot be reached.
async fn open_to(
    previous: &Login,
    r: &ResolvedHost,
    hop: &HopLabel,
    ctx: &EstablishCtx,
) -> Result<russh::ChannelStream<russh::client::Msg>, SshError> {
    let limit = step_limit(r, ctx);
    match Deadline::new(limit)
        .run(previous.open_direct(&r.hostname, r.port))
        .await
    {
        Ok(Ok(channel)) => Ok(channel.into_stream()),
        Ok(Err(russh::Error::ChannelOpenFailure(failure))) => Err(SshError::Connect {
            hop: hop.clone(),
            message: failure.description().to_owned(),
        }),
        Ok(Err(e)) => Err(SshError::Connect {
            hop: hop.clone(),
            message: e.to_string(),
        }),
        Err(Elapsed) => Err(timed_out(hop, limit)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_with(config: &str) -> (tempfile::TempDir, SshEnv) {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join(".ssh")).unwrap();
        std::fs::write(d.path().join(".ssh/config"), config).unwrap();
        let env = SshEnv::isolated(d.path());
        (d, env)
    }

    fn names(hops: &[PlannedHop]) -> Vec<(String, Reach)> {
        hops.iter()
            .map(|h| (h.host.alias.clone(), h.reach.clone()))
            .collect()
    }

    #[test]
    fn jump_list_and_nested_jumps() {
        let (_d, env) = env_with(
            "Host target\n  ProxyJump b,c\n\
             Host b\n  ProxyJump a\n\
             Host c\n  ProxyJump ignored\n\
             Host a\n  ProxyCommand nc %h %p\n  HostName 10.0.0.1\n",
        );
        let hops = plan("target", &Overrides::default(), &env).unwrap();
        assert_eq!(
            names(&hops),
            vec![
                ("a".to_string(), Reach::Command("nc 10.0.0.1 22".into())),
                ("b".to_string(), Reach::Previous),
                // `c` is reached through `b` (the list), not its own
                // ProxyJump.
                ("c".to_string(), Reach::Previous),
                ("target".to_string(), Reach::Previous),
            ]
        );
        let labels = labels(&hops);
        assert_eq!(labels[0].via, None);
        assert_eq!(labels[3].via.as_deref(), Some("a"));
    }

    #[test]
    fn jump_user_and_port_override_the_config() {
        let (_d, env) =
            env_with("Host t\n  ProxyJump admin@gw:2200\nHost gw\n  User x\n  Port 22\n");
        let hops = plan("t", &Overrides::default(), &env).unwrap();
        assert_eq!(hops[0].host.user, "admin");
        assert_eq!(hops[0].host.port, 2200);
        assert_eq!(hops[0].reach, Reach::Tcp);
    }

    #[test]
    fn cycles_and_too_many_hops_are_config_errors() {
        let (_d, env) = env_with("Host a\n  ProxyJump b\nHost b\n  ProxyJump a\n");
        match plan("a", &Overrides::default(), &env) {
            Err(SshError::Config { message, .. }) => {
                assert!(message.contains("a → b → a"), "{message}")
            }
            other => panic!("{other:?}"),
        }

        let chain = |n: usize| {
            (1..n)
                .map(|i| format!("Host h{i}\n  ProxyJump h{}\n", i + 1))
                .collect::<String>()
        };
        let (_d, env) = env_with(&chain(MAX_HOPS));
        assert_eq!(
            plan("h1", &Overrides::default(), &env).unwrap().len(),
            MAX_HOPS
        );
        let (_d, env) = env_with(&chain(MAX_HOPS + 1));
        assert!(matches!(
            plan("h1", &Overrides::default(), &env),
            Err(SshError::Config { .. })
        ));
    }
}
