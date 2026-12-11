//! A connection that follows a Docker container, in the app: its 🐳 in the
//! editor's header, and the fallback to the saved address when Docker
//! cannot be asked.
//!
//! Its own test binary: it points `DATABASETUI_DOCKER` at a program that
//! does not exist, for every connect of the process.

mod common;

use crossterm::event::KeyCode;
use databasetui::db::testing::{register_fake, FakeBehaviour};
use databasetui::db::types::DriverKind;

use common::app::TestApp;

#[test]
fn header_marks_a_docker_connection_and_falls_back_without_docker() {
    std::env::set_var("DATABASETUI_DOCKER", "databasetui-test-no-such-docker");
    let host = "fake://docker_header";
    register_fake(DriverKind::Postgres, FakeBehaviour::new(host));
    let toml = format!(
        "[[connection]]\nid = \"d1\"\nname = \"loja\"\nkind = \"postgres\"\nhost = \"{host}\"\n\
         port = 5432\nuser = \"u\"\ndatabase = \"app\"\npassword = \"none\"\n\
         [connection.docker]\nproject = \"meuprojeto\"\nservice = \"db\"\n"
    );
    let mut t = TestApp::with_toml_and_settings(&toml, |s| s.buttons = true);
    t.plain(KeyCode::F(6));
    t.plain(KeyCode::Enter);
    t.plain(KeyCode::Enter);
    let screen = t.screen();
    let top = screen
        .lines()
        .find(|l| l.contains("loja"))
        .unwrap_or_default()
        .to_string();
    assert!(top.contains("🐘"), "{screen}");
    assert!(top.contains("loja 🐳"), "{screen}");
    // No Docker error: the connect fell back to the saved address.
    assert!(!screen.contains("meuprojeto"), "{screen}");
}
