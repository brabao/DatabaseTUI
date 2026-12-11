//! Connections that follow a Docker container, against the `pg18` server of
//! `compose.yaml`: finding it, connecting through its Compose link (with a
//! wrong saved address) and a link to a service that does not exist.
//! Skipped unless `DBTUI_IT=1` (run `scripts/it.sh pg18`).

mod common;

use std::time::Duration;

use databasetui::config::connections::{ConnectionParams, DockerLink, DockerTarget};
use databasetui::db::types::DriverKind;
use databasetui::db::types::SinkMsg;
use databasetui::db::{open_session, DbError};
use databasetui::docker::{discover, Candidate, LinkError, SystemRunner};
use tokio::runtime::Runtime;
use tokio::sync::mpsc as tmpsc;

use common::net::{config, ctx, enabled, running, PG};

const CONNECT: Duration = Duration::from_secs(10);

/// Whether the tests run: `DBTUI_IT=1` and `pg18` among the services.
fn on() -> bool {
    enabled() && running(&PG).iter().any(|t| t.name == "pg18")
}

/// The candidate of service `pg18`, found through the real `docker`.
fn pg18(rt: &Runtime) -> Candidate {
    let found = rt
        .block_on(discover(&SystemRunner))
        .expect("docker answers");
    found
        .into_iter()
        .find(|c| {
            matches!(&c.link.target, DockerTarget::Compose { service, .. } if service == "pg18")
        })
        .expect("the pg18 container is found")
}

/// The Compose project the `pg18` container belongs to (from its label).
fn project(c: &Candidate) -> String {
    match &c.link.target {
        DockerTarget::Compose { project, .. } => project.clone(),
        DockerTarget::Container { .. } => panic!("pg18 runs under Compose"),
    }
}

/// The name of the `pg18` container, as `docker ps` gives it.
fn pg18_name() -> String {
    let out = std::process::Command::new(SystemRunner::program())
        .args([
            "ps",
            "--filter",
            "label=com.docker.compose.service=pg18",
            "--format",
            "{{.Names}}",
        ])
        .output()
        .expect("docker runs");
    let names = String::from_utf8(out.stdout).unwrap();
    names
        .lines()
        .next()
        .expect("a pg18 container")
        .trim()
        .to_string()
}

/// [`config`] for `pg18`, following `service` of `project`, with a saved
/// address that answers nothing.
fn linked(project: &str, service: &str) -> databasetui::config::connections::ConnectionConfig {
    with_target(DockerTarget::Compose {
        project: project.into(),
        service: service.into(),
    })
}

/// [`config`] for `pg18` following `target`, with a saved address that
/// answers nothing.
fn with_target(target: DockerTarget) -> databasetui::config::connections::ConnectionConfig {
    let pg18 = PG.iter().find(|t| t.name == "pg18").unwrap();
    let mut cfg = config(pg18);
    if let ConnectionParams::Network {
        host, port, docker, ..
    } = &mut cfg.params
    {
        *host = "127.0.0.1".into();
        *port = 1;
        *docker = Some(DockerLink {
            target,
            container_port: None,
        });
    }
    cfg
}

#[test]
fn discovers_compose_postgres() {
    if !on() {
        return;
    }
    let rt = Runtime::new().unwrap();
    let c = pg18(&rt);
    assert_eq!(c.kind, DriverKind::Postgres);
    assert_eq!(c.label, format!("{} · pg18", project(&c)));
    assert!(c.running);
    assert!(c.selectable);
    assert_eq!(c.port, Some(54318));
    assert_eq!(c.user.as_deref(), Some("dbtui"));
    assert_eq!(c.database.as_deref(), Some("dbtui"));
}

/// Opens a session on `cfg` and runs `SELECT 1`.
fn select_one(rt: &Runtime, cfg: &databasetui::config::connections::ConnectionConfig) {
    rt.block_on(async {
        let mut s = open_session(cfg, None, &ctx(), CONNECT, false)
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        let (tx, mut rx) = tmpsc::channel(4);
        let collect = async move {
            let mut rows = Vec::new();
            while let Some(m) = rx.recv().await {
                if let SinkMsg::Rows(r) = m {
                    rows.extend(r);
                }
            }
            rows
        };
        let (res, rows) = tokio::join!(s.execute("SELECT 1", tx), collect);
        res.unwrap();
        assert_eq!(rows.len(), 1);
    });
}

#[test]
fn connects_through_a_compose_link() {
    if !on() {
        return;
    }
    let rt = Runtime::new().unwrap();
    let project = project(&pg18(&rt));
    select_one(&rt, &linked(&project, "pg18"));
}

#[test]
fn connects_through_a_container_name() {
    if !on() {
        return;
    }
    let rt = Runtime::new().unwrap();
    let container = pg18_name();
    select_one(&rt, &with_target(DockerTarget::Container { container }));
}

#[test]
fn missing_container_is_a_docker_error() {
    if !on() {
        return;
    }
    let rt = Runtime::new().unwrap();
    let project = project(&pg18(&rt));
    let cfg = linked(&project, "no-such-service");
    let err = rt
        .block_on(open_session(&cfg, None, &ctx(), CONNECT, false))
        .err()
        .expect("no container, no session");
    assert!(
        matches!(err, DbError::Docker(LinkError::NotFound(_))),
        "{err}"
    );
}
