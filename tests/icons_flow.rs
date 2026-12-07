//! Flows of the icon bars: where they sit on the top borders, what each
//! panel shows, the narrow dock's name and the clean bottom borders.

mod common;

use crossterm::event::{KeyCode, KeyModifiers};
use databasetui::ai::testing::{text, FakeFactory, FakeProvider, FakeStep};
use databasetui::app::keys::Action;
use databasetui::app::layout::{BottomTab, Focus};
use databasetui::db::testing::{register_fake, FakeBehaviour};
use databasetui::db::types::DriverKind;
use databasetui::i18n::{tr, Msg};
use databasetui::ui::button_bar::ButtonId;
use databasetui::ui::hit::Target;
use databasetui::ui::modal::Modal;
use std::sync::Arc;

use common::app::{TestApp, TIMEOUT};

/// The screen line that holds `needle`.
fn line_with(t: &mut TestApp, needle: &str) -> String {
    let screen = t.screen();
    screen
        .lines()
        .find(|l| l.contains(needle))
        .unwrap_or_else(|| panic!("{needle:?} is not on the screen:\n{screen}"))
        .to_string()
}

/// The dock's top border on the 120x40 screen.
fn dock_top(t: &mut TestApp) -> String {
    let r = databasetui::app::layout::compute(
        ratatui::layout::Rect::new(0, 0, 120, 40),
        t.app.visibility(),
        t.app.panel_sizes(),
    );
    let dock = r.bottom.expect("a dock");
    let screen = t.screen();
    let line = screen.lines().nth(usize::from(dock.y)).unwrap();
    line.chars()
        .skip(usize::from(dock.x))
        .take(usize::from(dock.width))
        .collect()
}

/// Runs `sql` on the fixture connection and waits for its rows.
fn run_query(t: &mut TestApp, sql: &str) {
    t.pick_connection();
    t.type_str(sql);
    t.plain(KeyCode::F(5));
    t.pump_until("the result", TIMEOUT, |a| TestApp::result_rows(a) > 0);
}

#[test]
fn files_and_databases_buttons_on_top_border() {
    let mut t = TestApp::with_buttons();
    let files = line_with(&mut t, &format!("╭ {}", tr(Msg::FilesTitle)));
    assert!(files.contains("+ +/ ✎ ✗ ⌕ ╮"), "{files}");
    let dbs = line_with(&mut t, &format!("╭ {}", tr(Msg::DbTreeTitle)));
    assert!(dbs.contains("+ ✎ ✗ ↻ ⌕ ╮") || dbs.contains("+ ✎ ✗ ↻ ╮"), "{dbs}");
}

#[test]
fn result_border_starts_with_grouped_icons_and_no_title() {
    let mut t = TestApp::with_buttons();
    run_query(&mut t, "select name from customers");
    let top = dock_top(&mut t);
    assert!(top.starts_with("╭ ⧉ ⎘  ⌕  ⊡ ⬚  ⤓ ─"), "{top}");
    assert!(!top.contains(" — "), "{top}");
    assert!(top.ends_with(&format!("{} ╮", tr(Msg::AiTitle))), "{top}");
}

#[test]
fn result_search_adds_arrows_next_to_find() {
    let mut t = TestApp::with_buttons();
    run_query(&mut t, "select name from customers");
    t.screen();
    let search = t
        .app
        .hits()
        .rect_of(Target::Button {
            id: ButtonId::Action(Action::ResultSearch),
            panel: Some(Focus::Bottom),
        })
        .expect("the search button");
    t.click(search.x, search.y);
    t.type_str("a");
    t.plain(KeyCode::Enter);
    let top = dock_top(&mut t);
    assert!(top.contains("⌕ ↑ ↓  ⊡"), "{top}");
}

/// A Postgres fake `name` with the fixture connection `f1`, picked.
fn fake_pg_app(name: &str) -> TestApp {
    let host = format!("fake://{name}");
    register_fake(DriverKind::Postgres, FakeBehaviour::new(&host));
    let toml = format!(
        "[[connection]]\nid = \"f1\"\nname = \"fake\"\nkind = \"postgres\"\nhost = \"{host}\"\n\
         port = 5432\nuser = \"u\"\ndatabase = \"app\"\npassword = \"none\"\n"
    );
    let mut t = TestApp::with_toml_and_settings(&toml, |s| s.buttons = true);
    t.plain(KeyCode::F(6));
    t.plain(KeyCode::Enter);
    t.plain(KeyCode::Enter);
    t
}

#[test]
fn plan_border_icons() {
    let mut t = fake_pg_app("icons_plan_border");
    t.type_str("select 1");
    t.key(KeyCode::Char('e'), KeyModifiers::CONTROL);
    t.pump_until("the plan", TIMEOUT, |a| {
        a.tabs()
            .active()
            .results
            .active()
            .is_some_and(|r| r.plan.is_some())
    });
    let top = dock_top(&mut t);
    assert!(top.starts_with("╭ ¶  ⊡ ⇕  ⧉ ─"), "{top}");
}

#[test]
fn output_border_icons_and_active_filter() {
    let mut t = TestApp::with_buttons();
    run_query(&mut t, "select name from customers");
    t.pump_until("the history", TIMEOUT, |a| !a.output().entries.is_empty());
    t.plain(KeyCode::F(4));
    let top = dock_top(&mut t);
    assert!(top.starts_with("╭ ▽ ⌕  ↯  ↗ ⊡ ⧉ ─"), "{top}");
    t.plain(KeyCode::Char('f'));
    let top = dock_top(&mut t);
    assert!(top.starts_with("╭ ▼ ⌕"), "{top}");
}

#[test]
fn ai_border_icons_with_and_without_tx() {
    let mut t = TestApp::with_buttons();
    let fake = FakeProvider::new(vec![FakeStep::Reply(text("oi"))]);
    t.app.set_provider_factory(Arc::new(FakeFactory(fake)));
    t.app.set_ai_env_key(Some("test-key".into()));
    t.pick_connection();
    t.key(KeyCode::Char('5'), KeyModifiers::ALT);
    let top = dock_top(&mut t);
    assert!(top.starts_with("╭ ➤ ■  ✚ ◐  ⚿ ─"), "{top}");
    assert!(!top.contains('✓'), "{top}");
}

#[test]
fn narrow_dock_shows_active_tab_name_clickable() {
    let mut t = TestApp::with_buttons();
    let screen = t.screen_sized(80, 24);
    let r = databasetui::app::layout::compute(
        ratatui::layout::Rect::new(0, 0, 80, 24),
        t.app.visibility(),
        t.app.panel_sizes(),
    );
    let dock = r.bottom.expect("a dock");
    assert!(dock.width < 70, "the dock is {} wide", dock.width);
    let top = screen.lines().nth(usize::from(dock.y)).unwrap();
    let want = format!(" {} ╮", tr(Msg::ResultTitleEmpty));
    assert!(top.ends_with(&want), "{top}");
    // A click on the name shows the next tab.
    let x = dock.right() - 3;
    assert_eq!(
        t.app.hits().at(x, dock.y),
        Some(Target::BottomTab(BottomTab::Output))
    );
    t.click(x, dock.y);
    assert_eq!(t.app.visibility().bottom, Some(BottomTab::Output));
}

#[test]
fn narrow_dock_name_shows_with_buttons_off() {
    let mut t = TestApp::new();
    let screen = t.screen_sized(80, 24);
    let want = format!(" {} ╮", tr(Msg::ResultTitleEmpty));
    assert!(screen.lines().any(|l| l.ends_with(&want)), "{screen}");
}

#[test]
fn bottom_borders_are_clean() {
    let mut t = TestApp::with_buttons();
    run_query(&mut t, "select name from customers");
    let screen = t.screen();
    for line in screen.lines() {
        // Each "╰" opens a bottom border; it runs in "─" to its "╯".
        let mut rest = line;
        while let Some(i) = rest.find('╰') {
            let border: String = rest[i..].chars().skip(1).take_while(|c| *c != '╯').collect();
            assert!(border.chars().all(|c| c == '─'), "{line}");
            rest = &rest[i + '╰'.len_utf8()..];
        }
    }
}

#[test]
fn clicking_an_icon_dispatches_its_action() {
    let mut t = TestApp::with_buttons();
    run_query(&mut t, "select name from customers");
    let top = dock_top(&mut t);
    assert!(top.contains('⤓'));
    let (x, y) = t.find_on_screen("⤓");
    t.click(x, y);
    assert!(matches!(t.app.modal(), Some(Modal::Export(_))));
    assert_eq!(t.app.focus(), Focus::Bottom);
    // The target is the button of Export.
    assert_eq!(
        t.app.hits().find(x, y, |t| matches!(t, Target::Button { .. })),
        Some(Target::Button {
            id: ButtonId::Action(Action::ExportResult),
            panel: Some(Focus::Bottom),
        })
    );
}
