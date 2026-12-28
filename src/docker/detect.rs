//! What a container is: its engine, the credentials its variables give and
//! where it is published (design §6).

use super::inspect::Container;
use super::Candidate;
use crate::config::connections::{DockerLink, DockerTarget};
use crate::db::types::DriverKind;
use crate::secrets::Secret;

/// The engine's default port.
pub fn default_port(kind: DriverKind) -> u16 {
    kind.caps().default_port.unwrap_or(3306)
}

/// The engine a container runs: by its image's name, else by the port it
/// exposes (and, for 3306, its variables); `None` for anything else. The
/// variables alone are not enough: an application that talks to a
/// database carries them too.
pub fn engine(c: &Container) -> Option<DriverKind> {
    let image = c.config.image.to_lowercase();
    // The last path segment, without tag or digest.
    let base = image.rsplit('/').next().unwrap_or(&image);
    let base = base.split(['@', ':']).next().unwrap_or(base);
    if base.contains("mariadb") {
        return Some(DriverKind::Mariadb);
    }
    if ["postgres", "postgis", "timescale"]
        .iter()
        .any(|n| base.contains(n))
    {
        return Some(DriverKind::Postgres);
    }
    if base.contains("mysql") || base.contains("percona") {
        return Some(DriverKind::Mysql);
    }
    if base.contains("mongo") {
        return Some(DriverKind::Mongodb);
    }
    if c.exposes(5432) {
        return Some(DriverKind::Postgres);
    }
    if c.exposes(27017) {
        return Some(DriverKind::Mongodb);
    }
    if c.exposes(3306) {
        return Some(if c.has_env_prefix("MARIADB_") {
            DriverKind::Mariadb
        } else {
            DriverKind::Mysql
        });
    }
    None
}

/// The database's port inside the container: the engine's default when it
/// exposes it (or exposes nothing), else its only TCP port.
pub fn db_port(c: &Container, kind: DriverKind) -> u16 {
    let default = default_port(kind);
    let exposed = c.exposed_tcp();
    if exposed.is_empty() || exposed.contains(&default) {
        return default;
    }
    match exposed.as_slice() {
        [only] => *only,
        _ => default,
    }
}

/// The first set variable of `keys`, with its name.
fn first<'a>(c: &'a Container, keys: &[&'static str]) -> Option<(&'a str, &'static str)> {
    keys.iter().find_map(|k| c.env(k).map(|v| (v, *k)))
}

/// Credentials the variables give: user, password and database, each with
/// the variable it came from.
struct Creds {
    user: Option<(String, Option<&'static str>)>,
    password: Option<(String, &'static str)>,
    database: Option<(String, Option<&'static str>)>,
}

fn creds(c: &Container, kind: DriverKind) -> Creds {
    let own = |v: (&str, &'static str)| (v.0.to_string(), v.1);
    match kind {
        DriverKind::Postgres | DriverKind::Sqlite => {
            let user = first(c, &["POSTGRES_USER", "POSTGRESQL_USERNAME"])
                .map_or(("postgres".to_string(), None), |(v, k)| {
                    (v.to_string(), Some(k))
                });
            let password = first(c, &["POSTGRES_PASSWORD", "POSTGRESQL_PASSWORD"]).map(own);
            let database = first(c, &["POSTGRES_DB", "POSTGRESQL_DATABASE"])
                .map_or((user.0.clone(), None), |(v, k)| (v.to_string(), Some(k)));
            Creds {
                user: Some(user),
                password,
                database: Some(database),
            }
        }
        DriverKind::Mysql | DriverKind::Mariadb => {
            // MariaDB images read both spellings, theirs first.
            let (users, passwords, roots, dbs): (&[_], &[_], &[_], &[_]) =
                if kind == DriverKind::Mariadb {
                    (
                        &["MARIADB_USER", "MYSQL_USER"],
                        &["MARIADB_PASSWORD", "MYSQL_PASSWORD"],
                        &["MARIADB_ROOT_PASSWORD", "MYSQL_ROOT_PASSWORD"],
                        &["MARIADB_DATABASE", "MYSQL_DATABASE"],
                    )
                } else {
                    (
                        &["MYSQL_USER"],
                        &["MYSQL_PASSWORD"],
                        &["MYSQL_ROOT_PASSWORD"],
                        &["MYSQL_DATABASE"],
                    )
                };
            let (user, password) = match first(c, users) {
                Some((u, k)) => ((u.to_string(), Some(k)), first(c, passwords).map(own)),
                None => (("root".to_string(), None), first(c, roots).map(own)),
            };
            Creds {
                user: Some(user),
                password,
                database: first(c, dbs).map(|(v, k)| (v.to_string(), Some(k))),
            }
        }
        // The image creates the root user only when both variables are set;
        // a bare container has no authentication (no user).
        DriverKind::Mongodb => {
            let user = first(c, &["MONGO_INITDB_ROOT_USERNAME"]);
            let password = first(c, &["MONGO_INITDB_ROOT_PASSWORD"]);
            let database = first(c, &["MONGO_INITDB_DATABASE"]);
            let (user, password) = match (user, password) {
                (Some(u), Some(p)) => (Some((u.0.to_string(), Some(u.1))), Some(own(p))),
                _ => (None, None),
            };
            Creds {
                user,
                password,
                database: database.map(|(v, k)| (v.to_string(), Some(k))),
            }
        }
    }
}

/// The container as the form lists it; `None` when it runs no database.
pub fn candidate(c: &Container) -> Option<Candidate> {
    let kind = engine(c)?;
    let port_in = db_port(c, kind);
    let running = c.state.running;
    // Running: what is published now. Stopped: what a start publishes (a
    // random port is not known until then).
    let binding = if running {
        c.published(port_in).filter(|b| b.port().is_some())
    } else {
        c.configured(port_in)
    };
    let selectable = binding.is_some();
    let host = binding
        .and_then(|b| b.specific_ip())
        .unwrap_or("127.0.0.1")
        .to_string();
    let port = binding.and_then(|b| b.port());
    let (label, suggested_name, target) = match c.compose() {
        Some((project, service)) => (
            format!("{project} · {service}"),
            format!("{project}-{service}"),
            DockerTarget::Compose {
                project: project.to_string(),
                service: service.to_string(),
            },
        ),
        None => (
            c.name().to_string(),
            c.name().to_string(),
            DockerTarget::Container {
                container: c.name().to_string(),
            },
        ),
    };
    let creds = creds(c, kind);
    // Root credentials of the Mongo image live in the `admin` database.
    let auth_source =
        (kind == DriverKind::Mongodb && creds.user.is_some()).then(|| "admin".to_string());
    Some(Candidate {
        kind,
        label,
        suggested_name,
        image: c.config.image.clone(),
        running,
        host,
        port,
        selectable,
        user_from: creds.user.as_ref().and_then(|u| u.1),
        user: creds.user.map(|u| u.0),
        password_from: creds.password.as_ref().map(|p| p.1),
        password: creds.password.map(|p| Secret::new(p.0)),
        database_from: creds.database.as_ref().and_then(|d| d.1),
        database: creds.database.map(|d| d.0),
        auth_source,
        link: DockerLink {
            target,
            container_port: (port_in != default_port(kind)).then_some(port_in),
        },
    })
}
