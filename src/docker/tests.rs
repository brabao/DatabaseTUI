//! Tests of the Docker module: detection on the `docker inspect` output of
//! real containers (`tests/fixtures/docker/inspect_all.json`) and on
//! hand-written variants, then discovery and resolution with a fake
//! `docker` command.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{json, Value};

use super::*;
use crate::config::connections::{DockerLink, DockerTarget};
use crate::db::types::DriverKind;

const REAL: &str = include_str!("../../tests/fixtures/docker/inspect_all.json");

fn real() -> Vec<inspect::Container> {
    inspect::parse(REAL.as_bytes()).unwrap()
}

fn real_named(name: &str) -> inspect::Container {
    real().into_iter().find(|c| c.name() == name).unwrap()
}

/// A container as `docker inspect` writes it, with only the fields read.
#[allow(clippy::too_many_arguments)]
fn fake(
    name: &str,
    image: &str,
    env: &[&str],
    labels: Value,
    running: bool,
    exposed: &[&str],
    ports: Value,
    bindings: Value,
) -> Value {
    let exposed: serde_json::Map<String, Value> =
        exposed.iter().map(|p| (p.to_string(), json!({}))).collect();
    json!({
        "Id": format!("id-{name}"),
        "Name": format!("/{name}"),
        "Config": {"Image": image, "Env": env, "Labels": labels, "ExposedPorts": exposed},
        "State": {"Running": running, "Status": if running { "running" } else { "exited" }},
        "NetworkSettings": {"Ports": ports},
        "HostConfig": {"PortBindings": bindings},
    })
}

fn parse_one(v: Value) -> inspect::Container {
    inspect::parse(serde_json::to_vec(&json!([v])).unwrap().as_slice())
        .unwrap()
        .remove(0)
}

fn bitnami() -> inspect::Container {
    parse_one(fake(
        "bitpg",
        "docker.io/bitnami/postgresql:16",
        &[
            "POSTGRESQL_USERNAME=bit",
            "POSTGRESQL_PASSWORD=bitpw",
            "POSTGRESQL_DATABASE=bitdb",
        ],
        json!({}),
        true,
        &["5432/tcp"],
        json!({"5432/tcp": [{"HostIp": "::", "HostPort": "6000"}]}),
        json!({}),
    ))
}

#[test]
fn detects_engine_by_image_env_and_port() {
    assert_eq!(
        detect::engine(&real_named("meuprojeto-db-1")),
        Some(DriverKind::Postgres)
    );
    assert_eq!(
        detect::engine(&real_named("meuprojeto-mariadb-1")),
        Some(DriverKind::Mariadb)
    );
    assert_eq!(
        detect::engine(&real_named("legado-mysql")),
        Some(DriverKind::Mysql)
    );
    assert_eq!(detect::engine(&real_named("redis-x")), None);
    assert_eq!(detect::engine(&bitnami()), Some(DriverKind::Postgres));
    // An unknown image is told by the port it exposes, then its variables.
    let custom = parse_one(fake(
        "custom",
        "acme/db:1",
        &["MARIADB_ROOT_PASSWORD=r"],
        json!({}),
        true,
        &["3306/tcp"],
        json!({"3306/tcp": [{"HostIp": "192.168.1.5", "HostPort": "3399"}]}),
        json!({}),
    ));
    assert_eq!(detect::engine(&custom), Some(DriverKind::Mariadb));
    // An application that only talks to a database is no database.
    let app = parse_one(fake(
        "web",
        "acme/web:1",
        &["POSTGRES_PASSWORD=x", "POSTGRES_USER=app"],
        json!({}),
        true,
        &["8080/tcp"],
        json!({"8080/tcp": [{"HostIp": "0.0.0.0", "HostPort": "8080"}]}),
        json!({}),
    ));
    assert_eq!(detect::engine(&app), None);
    assert!(candidate(&app).is_none());
}

#[test]
fn credentials_from_env() {
    let pg = candidate(&real_named("meuprojeto-db-1")).unwrap();
    assert_eq!(pg.user.as_deref(), Some("app"));
    assert_eq!(pg.user_from, Some("POSTGRES_USER"));
    assert_eq!(pg.password.as_ref().map(Secret::expose), Some("segredo"));
    assert_eq!(pg.password_from, Some("POSTGRES_PASSWORD"));
    assert_eq!(pg.database.as_deref(), Some("app"));
    assert_eq!(pg.database_from, Some("POSTGRES_DB"));

    let maria = candidate(&real_named("meuprojeto-mariadb-1")).unwrap();
    assert_eq!(maria.user.as_deref(), Some("loja"));
    assert_eq!(maria.password.as_ref().map(Secret::expose), Some("loja123"));
    assert_eq!(maria.password_from, Some("MARIADB_PASSWORD"));
    assert_eq!(maria.database.as_deref(), Some("loja"));

    // No user of its own: root with the root password.
    let mysql = candidate(&real_named("legado-mysql")).unwrap();
    assert_eq!(mysql.user.as_deref(), Some("root"));
    assert_eq!(mysql.user_from, None);
    assert_eq!(mysql.password.as_ref().map(Secret::expose), Some("velha"));
    assert_eq!(mysql.password_from, Some("MYSQL_ROOT_PASSWORD"));
    assert_eq!(mysql.database.as_deref(), Some("legado"));

    // A password in a file is not read; the user defaults to `postgres`.
    let cache = candidate(&real_named("api-cache")).unwrap();
    assert!(cache.password.is_none());
    assert_eq!(cache.user.as_deref(), Some("postgres"));

    let bit = candidate(&bitnami()).unwrap();
    assert_eq!(bit.user.as_deref(), Some("bit"));
    assert_eq!(bit.user_from, Some("POSTGRESQL_USERNAME"));
    assert_eq!(bit.password.as_ref().map(Secret::expose), Some("bitpw"));
    assert_eq!(bit.database.as_deref(), Some("bitdb"));
}

#[test]
fn ports_running_stopped_unpublished() {
    let pg = candidate(&real_named("meuprojeto-db-1")).unwrap();
    assert!(pg.running && pg.selectable);
    assert_eq!(pg.port, Some(32768));

    // Stopped with a fixed port: the configured binding.
    let mysql = candidate(&real_named("legado-mysql")).unwrap();
    assert!(!mysql.running && mysql.selectable);
    assert_eq!(mysql.port, Some(3308));

    // Running without a published port: listed, not selectable.
    let cache = candidate(&real_named("api-cache")).unwrap();
    assert!(cache.running && !cache.selectable);
    assert_eq!(cache.port, None);

    // Stopped with a random port: selectable, the port is not known yet.
    let stopped = parse_one(fake(
        "loja-pg-1",
        "postgres:15",
        &["POSTGRES_PASSWORD=x"],
        json!({"com.docker.compose.project": "loja", "com.docker.compose.service": "pg",
               "com.docker.compose.container-number": "1"}),
        false,
        &["5432/tcp"],
        json!({}),
        json!({"5432/tcp": [{"HostIp": "", "HostPort": ""}]}),
    ));
    let c = candidate(&stopped).unwrap();
    assert!(c.selectable);
    assert_eq!(c.port, None);
}

#[test]
fn host_of_binding() {
    assert_eq!(
        candidate(&real_named("meuprojeto-db-1")).unwrap().host,
        "127.0.0.1"
    );
    assert_eq!(candidate(&bitnami()).unwrap().host, "127.0.0.1");
    let custom = parse_one(fake(
        "custom",
        "mariadb:11",
        &[],
        json!({}),
        true,
        &["3306/tcp"],
        json!({"3306/tcp": [{"HostIp": "192.168.1.5", "HostPort": "3399"}]}),
        json!({}),
    ));
    let c = candidate(&custom).unwrap();
    assert_eq!((c.host.as_str(), c.port), ("192.168.1.5", Some(3399)));
}

#[test]
fn labels_names_and_links() {
    let pg = candidate(&real_named("meuprojeto-db-1")).unwrap();
    assert_eq!(pg.label, "meuprojeto · db");
    assert_eq!(pg.suggested_name, "meuprojeto-db");
    assert_eq!(pg.image, "postgres:16-alpine");
    assert_eq!(
        pg.link,
        DockerLink {
            target: DockerTarget::Compose {
                project: "meuprojeto".into(),
                service: "db".into(),
            },
            container_port: None,
        }
    );
    let mysql = candidate(&real_named("legado-mysql")).unwrap();
    assert_eq!(mysql.label, "legado-mysql");
    assert_eq!(mysql.suggested_name, "legado-mysql");
    assert_eq!(
        mysql.link.target,
        DockerTarget::Container {
            container: "legado-mysql".into()
        }
    );
}

#[test]
fn candidates_sort_running_first_then_label() {
    let mut list: Vec<Candidate> = real().iter().filter_map(candidate).collect();
    sort(&mut list);
    let labels: Vec<&str> = list.iter().map(|c| c.label.as_str()).collect();
    assert_eq!(
        labels,
        vec![
            "api-cache",
            "meuprojeto · db",
            "meuprojeto · mariadb",
            "legado-mysql"
        ]
    );
}

/// Answers each `docker` call with the next canned answer and records the
/// arguments.
struct FakeRunner {
    answers: Mutex<VecDeque<Result<Vec<u8>, Unavailable>>>,
    calls: Mutex<Vec<Vec<String>>>,
    delay: Option<Duration>,
}

impl FakeRunner {
    fn new(answers: Vec<Result<Vec<u8>, Unavailable>>) -> Self {
        FakeRunner {
            answers: Mutex::new(answers.into()),
            calls: Mutex::new(Vec::new()),
            delay: None,
        }
    }

    fn calls(&self) -> Vec<Vec<String>> {
        self.calls.lock().unwrap().clone()
    }
}

#[async_trait]
impl Runner for FakeRunner {
    async fn run(&self, args: &[String]) -> Result<Vec<u8>, Unavailable> {
        self.calls.lock().unwrap().push(args.to_vec());
        if let Some(d) = self.delay {
            tokio::time::sleep(d).await;
        }
        self.answers
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| Err(Unavailable("no answer".into())))
    }
}

fn ok(s: &str) -> Result<Vec<u8>, Unavailable> {
    Ok(s.as_bytes().to_vec())
}

fn inspect_of(values: Vec<Value>) -> Result<Vec<u8>, Unavailable> {
    Ok(serde_json::to_vec(&Value::Array(values)).unwrap())
}

fn compose_db(number: u32, running: bool, port: &str) -> Value {
    fake(
        &format!("meuprojeto-db-{number}"),
        "postgres:16",
        &[],
        json!({"com.docker.compose.project": "meuprojeto", "com.docker.compose.service": "db",
               "com.docker.compose.container-number": number.to_string()}),
        running,
        &["5432/tcp"],
        if running && !port.is_empty() {
            json!({"5432/tcp": [{"HostIp": "0.0.0.0", "HostPort": port}]})
        } else {
            json!({})
        },
        json!({"5432/tcp": [{"HostIp": "", "HostPort": ""}]}),
    )
}

fn compose_link() -> DockerLink {
    DockerLink {
        target: DockerTarget::Compose {
            project: "meuprojeto".into(),
            service: "db".into(),
        },
        container_port: None,
    }
}

#[tokio::test]
async fn discover_lists_database_containers() {
    let r = FakeRunner::new(vec![ok("a\nb\n"), ok(REAL)]);
    let list = discover(&r).await.unwrap();
    assert_eq!(list.len(), 4);
    assert_eq!(
        r.calls(),
        vec![vec!["ps", "-a", "-q"], vec!["inspect", "a", "b"]]
    );
}

#[tokio::test]
async fn discover_unavailable() {
    let r = FakeRunner::new(vec![Err(Unavailable("daemon down".into()))]);
    assert!(discover(&r).await.is_err());
}

#[tokio::test(start_paused = true)]
async fn discover_times_out() {
    let mut r = FakeRunner::new(vec![ok("a\n"), ok(REAL)]);
    r.delay = Some(Duration::from_secs(10));
    let started = tokio::time::Instant::now();
    assert!(discover(&r).await.is_err());
    assert!(started.elapsed() <= TIMEOUT + Duration::from_millis(10));
}

#[tokio::test]
async fn discover_empty_runs_one_command() {
    let r = FakeRunner::new(vec![ok("\n")]);
    assert!(discover(&r).await.unwrap().is_empty());
    assert_eq!(r.calls().len(), 1);
}

#[tokio::test]
async fn resolve_compose_picks_running_lowest_number() {
    let r = FakeRunner::new(vec![
        ok("x\ny\nz\n"),
        inspect_of(vec![
            compose_db(3, true, "40003"),
            compose_db(1, false, ""),
            compose_db(2, true, "40002"),
        ]),
    ]);
    let got = resolve(&r, &compose_link(), DriverKind::Postgres, "127.0.0.1")
        .await
        .unwrap();
    assert_eq!(
        got,
        Resolved::At {
            host: "127.0.0.1".into(),
            port: 40002
        }
    );
    assert_eq!(
        r.calls()[0],
        vec![
            "ps",
            "-a",
            "-q",
            "--filter",
            "label=com.docker.compose.project=meuprojeto",
            "--filter",
            "label=com.docker.compose.service=db"
        ]
    );
    assert_eq!(r.calls()[1], vec!["inspect", "x", "y", "z"]);
}

#[tokio::test]
async fn resolve_reads_port_again() {
    let r = FakeRunner::new(vec![
        ok("x\n"),
        inspect_of(vec![compose_db(1, true, "55432")]),
        ok("y\n"),
        inspect_of(vec![compose_db(1, true, "55999")]),
    ]);
    for port in [55432, 55999] {
        let got = resolve(&r, &compose_link(), DriverKind::Postgres, "127.0.0.1")
            .await
            .unwrap();
        assert_eq!(
            got,
            Resolved::At {
                host: "127.0.0.1".into(),
                port
            }
        );
    }
}

#[tokio::test]
async fn resolve_by_container_name() {
    let r = FakeRunner::new(vec![
        ok("x\n"),
        inspect_of(vec![compose_db(1, true, "41000")]),
    ]);
    let link = DockerLink {
        target: DockerTarget::Container {
            container: "legado".into(),
        },
        container_port: None,
    };
    let got = resolve(&r, &link, DriverKind::Postgres, "").await.unwrap();
    assert_eq!(
        got,
        Resolved::At {
            host: "127.0.0.1".into(),
            port: 41000
        }
    );
    assert_eq!(
        r.calls()[0],
        vec!["ps", "-a", "-q", "--filter", "name=^/legado$"]
    );
}

#[tokio::test]
async fn resolve_not_found() {
    let r = FakeRunner::new(vec![ok("")]);
    let got = resolve(&r, &compose_link(), DriverKind::Postgres, "127.0.0.1").await;
    assert_eq!(got, Err(LinkError::NotFound("meuprojeto · db".into())));
}

#[tokio::test]
async fn resolve_not_running() {
    let r = FakeRunner::new(vec![ok("x\n"), inspect_of(vec![compose_db(1, false, "")])]);
    let got = resolve(&r, &compose_link(), DriverKind::Postgres, "127.0.0.1").await;
    assert_eq!(got, Err(LinkError::NotRunning("meuprojeto · db".into())));
}

#[tokio::test]
async fn resolve_not_published() {
    let r = FakeRunner::new(vec![ok("x\n"), inspect_of(vec![compose_db(1, true, "")])]);
    let got = resolve(&r, &compose_link(), DriverKind::Postgres, "127.0.0.1").await;
    assert_eq!(
        got,
        Err(LinkError::NotPublished("meuprojeto · db".into(), 5432))
    );
}

#[tokio::test]
async fn resolve_unavailable_is_fallback() {
    let r = FakeRunner::new(vec![Err(Unavailable("daemon down".into()))]);
    let got = resolve(&r, &compose_link(), DriverKind::Postgres, "127.0.0.1").await;
    assert!(matches!(got, Ok(Resolved::Unavailable(_))), "{got:?}");
}

#[tokio::test]
async fn resolve_wildcard_keeps_saved_host() {
    let r = FakeRunner::new(vec![
        ok("x\n"),
        inspect_of(vec![compose_db(1, true, "40001")]),
    ]);
    let got = resolve(&r, &compose_link(), DriverKind::Postgres, "10.0.0.7")
        .await
        .unwrap();
    assert_eq!(
        got,
        Resolved::At {
            host: "10.0.0.7".into(),
            port: 40001
        }
    );
}

/// A container of `image` with `env` and `exposed` ports, published on the
/// host as the engine's own port.
fn container(image: &str, env: &[&str], exposed: &[u16]) -> inspect::Container {
    let exposed: Vec<String> = exposed.iter().map(|p| format!("{p}/tcp")).collect();
    let exposed: Vec<&str> = exposed.iter().map(String::as_str).collect();
    let ports: serde_json::Map<String, Value> = exposed
        .iter()
        .map(|p| {
            (
                p.to_string(),
                json!([{"HostIp": "0.0.0.0", "HostPort": "40000"}]),
            )
        })
        .collect();
    parse_one(fake(
        "box",
        image,
        env,
        json!({}),
        true,
        &exposed,
        Value::Object(ports),
        json!({}),
    ))
}

#[test]
fn mongo_images_and_credentials() {
    for image in [
        "mongo:8.0",
        "mongodb/mongodb-community-server:7.0-ubi8",
        "bitnami/mongodb:6.0",
        "registry.x/mongo@sha256:ab",
    ] {
        assert_eq!(
            detect::engine(&container(image, &[], &[])),
            Some(DriverKind::Mongodb),
            "{image}"
        );
    }
    assert_eq!(
        detect::engine(&container("custom/db", &[], &[27017])),
        Some(DriverKind::Mongodb)
    );
    let c = container(
        "mongo:8.0",
        &[
            "MONGO_INITDB_ROOT_USERNAME=root",
            "MONGO_INITDB_ROOT_PASSWORD=pw",
            "MONGO_INITDB_DATABASE=app",
        ],
        &[27017],
    );
    let cand = candidate(&c).unwrap();
    assert_eq!(
        (cand.user.as_deref(), cand.auth_source.as_deref()),
        (Some("root"), Some("admin"))
    );
    assert_eq!(cand.password.as_ref().map(Secret::expose), Some("pw"));
    assert_eq!(cand.database.as_deref(), Some("app"));
    assert_eq!(cand.port, Some(40000));
    let bare = candidate(&container("mongo:6.0", &[], &[27017])).unwrap();
    assert_eq!(
        (bare.user.as_deref(), bare.auth_source.as_deref()),
        (Some(""), None)
    );
}
