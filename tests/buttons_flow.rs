//! Flows of the clickable buttons: the setting and its palette toggle.

mod common;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use databasetui::ai::testing::{call, text, FakeFactory, FakeProvider, FakeStep};
use databasetui::app::keys::Action;
use databasetui::app::layout::BottomTab;
use databasetui::app::layout::Focus;
use databasetui::app::Control;
use databasetui::config::connections::ConnectionStore;
use databasetui::db::testing::{register_fake, FakeBehaviour, FakeExec};
use databasetui::db::types::DriverKind;
use databasetui::db::types::{TxMode, TxState};
use databasetui::export::Format;
use databasetui::i18n::{tr, trf, Msg};
use databasetui::ui::button_bar::{ButtonId, FindButton};
use databasetui::ui::hit::Target;
use databasetui::ui::modal::FormField;
use databasetui::ui::modal::{Modal, PromptAction};
use databasetui::ui::statusbar::MessageLevel;

use serde_json::json;
use std::sync::Arc;
use tokio::sync::Notify;

use common::app::{TestApp, TIMEOUT};

#[test]
fn palette_toggles_buttons() {
    let mut t = TestApp::with_buttons();
    assert!(t.app.buttons_on());
    t.key(KeyCode::Char('p'), KeyModifiers::CONTROL);
    assert!(matches!(t.app.modal(), Some(Modal::Palette(_))));
    t.type_str(tr(Msg::KeyToggleButtons));
    t.plain(KeyCode::Enter);
    assert!(!t.app.buttons_on());
    let want = tr(Msg::ButtonsOff);
    assert_eq!(t.app.status_message(), Some((want, MessageLevel::Info)));
}

#[test]
fn toggle_buttons_without_the_mouse_says_so() {
    let mut t = TestApp::with_settings(|s| {
        s.buttons = false;
        s.mouse = false;
    });
    let toggle = |t: &mut TestApp| {
        t.key(KeyCode::Char('p'), KeyModifiers::CONTROL);
        t.type_str(tr(Msg::KeyToggleButtons));
        t.plain(KeyCode::Enter);
    };
    toggle(&mut t);
    assert!(!t.app.buttons_on());
    let want = tr(Msg::ButtonsNeedMouse);
    assert_eq!(t.app.status_message(), Some((want, MessageLevel::Warning)));
    // The setting did change: the next toggle turns it off.
    toggle(&mut t);
    let want = tr(Msg::ButtonsOff);
    assert_eq!(t.app.status_message(), Some((want, MessageLevel::Info)));
}

#[test]
fn mouse_off_hides_buttons() {
    let t = TestApp::with_settings(|s| {
        s.buttons = true;
        s.mouse = false;
    });
    assert!(!t.app.buttons_on());
}

fn status_row(t: &mut TestApp) -> String {
    t.screen().lines().last().unwrap_or_default().to_string()
}

/// The cell of `needle` on the status line (the last screen line).
fn on_status(t: &mut TestApp, needle: &str) -> (u16, u16) {
    let screen = t.screen();
    let last = screen.lines().last().unwrap_or_default();
    let at = last
        .find(needle)
        .unwrap_or_else(|| panic!("{needle:?} is not on the status line: {last:?}"));
    let x = u16::try_from(last[..at].chars().count()).unwrap();
    let y = u16::try_from(screen.lines().count()).unwrap() - 1;
    (x, y)
}

/// The status bar's Files icon.
const FILES: &str = "▤";
/// The status bar's Databases icon.
const DATABASES: &str = "⛁";
/// The status bar's full-screen icon.
const MAX: &str = "⤢";

#[test]
fn status_bar_brings_back_a_hidden_panel() {
    let mut t = TestApp::with_buttons();
    t.plain(KeyCode::F(1));
    t.plain(KeyCode::F(1));
    assert!(!t.app.visibility().files);
    let (x, y) = on_status(&mut t, FILES);
    t.click(x, y);
    assert!(t.app.visibility().files);
    assert_eq!(t.app.focus(), Focus::Files);
}

#[test]
fn status_bar_hides_a_visible_panel() {
    let mut t = TestApp::with_buttons();
    assert_eq!(t.app.focus(), Focus::Editor);
    let (x, y) = on_status(&mut t, DATABASES);
    t.click(x, y);
    assert!(!t.app.visibility().databases);
    assert_eq!(t.app.focus(), Focus::Editor);
}

#[test]
fn palette_and_help_buttons() {
    let mut t = TestApp::with_buttons();
    let (x, y) = on_status(&mut t, "≡");
    t.click(x, y);
    assert!(matches!(t.app.modal(), Some(Modal::Palette(_))));
    t.plain(KeyCode::Esc);
    let (x, y) = on_status(&mut t, "?");
    t.click(x, y);
    assert!(matches!(t.app.modal(), Some(Modal::Help { .. })));
}

#[test]
fn release_elsewhere_does_nothing() {
    let mut t = TestApp::with_buttons();
    let (x, y) = on_status(&mut t, FILES);
    t.drag((x, y), (x, y - 3));
    assert!(t.app.visibility().files);
}

#[test]
fn double_click_on_a_button_is_one_click() {
    let mut t = TestApp::with_buttons();
    let (x, y) = on_status(&mut t, MAX);
    t.double_click(x, y);
    assert!(t.app.visibility().fullscreen);
    // A triple click too.
    let mut t = TestApp::with_buttons();
    let (x, y) = on_status(&mut t, MAX);
    t.triple_click(x, y);
    assert!(t.app.visibility().fullscreen);
}

#[test]
fn release_needs_the_same_button() {
    let mut t = TestApp::with_buttons();
    let (fx, y) = on_status(&mut t, FILES);
    let (dx, _) = on_status(&mut t, DATABASES);
    t.drag((fx, y), (dx, y));
    assert!(t.app.visibility().files && t.app.visibility().databases);
}

#[test]
fn buttons_off_status_bar_is_unchanged() {
    let mut t = TestApp::new();
    let row = status_row(&mut t);
    assert!(!row.contains('[') && !row.contains(FILES), "{row}");
}

#[test]
fn vim_click_clears_a_pending_count() {
    let mut t = TestApp::vim_with_buttons();
    t.plain(KeyCode::Char('3'));
    assert!(status_row(&mut t).contains(" 3"), "{}", status_row(&mut t));
    let (x, y) = on_status(&mut t, MAX);
    t.click(x, y);
    assert!(!status_row(&mut t).contains(" 3"), "{}", status_row(&mut t));
}

fn saved_connections(t: &TestApp) -> usize {
    ConnectionStore::load(t.tmp.path().join("config").join("connections.toml"))
        .unwrap()
        .connections
        .len()
}

/// Opens the "delete connection" question from the Databases panel.
fn open_delete_connection(t: &mut TestApp) {
    t.plain(KeyCode::F(2));
    t.plain(KeyCode::Char('d'));
    assert!(matches!(t.app.modal(), Some(Modal::Confirm { .. })));
}

/// Clicks the first cell of `label` (a dialog button, without its key).
fn click_label(t: &mut TestApp, label: &str) {
    let (x, y) = t.find_on_screen(&format!("[{label}"));
    t.click(x + 1, y);
}

#[test]
fn dialog_cancel_button_closes() {
    let mut t = TestApp::with_buttons();
    open_delete_connection(&mut t);
    let before = saved_connections(&t);
    click_label(&mut t, tr(Msg::BtnCancel));
    assert!(t.app.modal().is_none());
    assert_eq!(saved_connections(&t), before);
    assert!(before > 0);
}

#[test]
fn dialog_confirm_button_deletes() {
    let mut t = TestApp::with_buttons();
    open_delete_connection(&mut t);
    let before = saved_connections(&t);
    click_label(&mut t, tr(Msg::BtnConfirm));
    assert!(t.app.modal().is_none());
    assert_eq!(saved_connections(&t), before - 1);
}

#[test]
fn tx_close_rollback_button() {
    let mut t = TestApp::with_buttons();
    t.pick_connection();
    t.type_str("begin; insert into customers values (3, 'Cid');");
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.plain(KeyCode::F(5));
    t.pump_until("the transaction", TIMEOUT, |a| {
        a.tabs().active().running.is_none() && a.tabs().active().tx == TxState::Open
    });
    let id = t.app.tabs().active().id;
    t.key(KeyCode::Char('w'), KeyModifiers::CONTROL);
    assert!(matches!(t.app.modal(), Some(Modal::TxClose { .. })));
    click_label(&mut t, tr(Msg::BtnRollback));
    // Then the unsaved console asks as usual.
    t.pump_until("the discard question", TIMEOUT, |a| {
        matches!(a.modal(), Some(Modal::Confirm { .. }))
    });
    t.plain(KeyCode::Enter);
    assert!(t.app.tabs().iter().all(|x| x.id != id));
    t.wait_write_lock_free();
    assert_eq!(t.customers_named("Cid"), 0);
}

#[test]
fn close_x_is_esc() {
    let mut t = TestApp::with_buttons();
    t.plain(KeyCode::F(12));
    assert!(matches!(t.app.modal(), Some(Modal::Help { .. })));
    let (x, y) = t.find_on_screen("×");
    t.click(x, y);
    assert!(t.app.modal().is_none());
}

#[test]
fn dialog_button_needs_the_same_release() {
    let mut t = TestApp::with_buttons();
    open_delete_connection(&mut t);
    let (x, y) = t.find_on_screen(&format!("[{}", tr(Msg::BtnConfirm)));
    t.drag((x + 1, y), (x + 1, y - 2));
    assert!(matches!(t.app.modal(), Some(Modal::Confirm { .. })));
}

const LONG_QUERY: &str = "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM c \
     WHERE x < 1000000000) SELECT count(*) FROM c";

/// The button of `action` on the editor, if the last frame registered it.
fn editor_hit(t: &TestApp, action: Action) -> Option<ratatui::layout::Rect> {
    t.app.hits().rect_of(Target::Button {
        id: ButtonId::Action(action),
        panel: Some(Focus::Editor),
    })
}

/// The cell of `needle` on screen row `y`.
fn on_row(t: &mut TestApp, needle: &str, y: u16) -> (u16, u16) {
    let screen = t.screen();
    let line = screen.lines().nth(usize::from(y)).unwrap_or_default();
    let byte = line
        .find(needle)
        .unwrap_or_else(|| panic!("{needle:?} is not on row {y}:\n{screen}"));
    (u16::try_from(line[..byte].chars().count()).unwrap(), y)
}

fn editor_rect(t: &TestApp) -> ratatui::layout::Rect {
    databasetui::app::layout::compute(
        ratatui::layout::Rect::new(0, 0, 120, 40),
        t.app.visibility(),
        t.app.panel_sizes(),
    )
    .editor
}

fn editor_bottom(t: &TestApp) -> u16 {
    editor_rect(t).bottom() - 1
}

#[test]
fn run_button_runs() {
    let mut t = TestApp::with_buttons();
    t.pick_connection();
    t.type_str("select 1");
    t.screen();
    let r = editor_hit(&t, Action::Run).expect("run on the editor");
    // On the top border, after the header.
    assert_eq!(r.y, editor_rect(&t).y);
    t.click(r.x, r.y);
    t.pump_until("the result", TIMEOUT, |a| TestApp::result_rows(a) == 1);
}

#[test]
fn stop_button_is_dim_until_running() {
    let mut t = TestApp::with_buttons();
    t.pick_connection();
    t.screen();
    assert!(editor_hit(&t, Action::Cancel).is_none());
    assert!(editor_hit(&t, Action::Run).is_some());
    t.type_str(LONG_QUERY);
    t.plain(KeyCode::F(5));
    t.pump_until("running", TIMEOUT, |a| a.tabs().active().is_busy());
    t.screen();
    let r = editor_hit(&t, Action::Cancel).expect("stop on the editor");
    t.click(r.x, r.y);
    t.pump_until("cancelled", TIMEOUT, |a| !a.tabs().active().is_busy());
    t.screen();
    assert!(editor_hit(&t, Action::Cancel).is_none());
}

#[test]
fn commit_rollback_only_with_a_transaction() {
    let mut t = TestApp::with_buttons();
    t.pick_connection();
    t.key(KeyCode::Char('p'), KeyModifiers::CONTROL);
    t.type_str(tr(Msg::KeyToggleTxMode));
    t.plain(KeyCode::Enter);
    assert_eq!(t.app.tabs().active().tx_mode, TxMode::Manual);
    t.screen();
    assert!(editor_hit(&t, Action::Commit).is_none());
    assert!(editor_hit(&t, Action::Rollback).is_none());
    t.type_str("insert into customers values (3, 'Cid')");
    t.plain(KeyCode::F(5));
    t.pump_until("the transaction", TIMEOUT, |a| {
        a.tabs().active().tx == TxState::Open && a.tabs().active().running.is_none()
    });
    t.screen();
    assert!(editor_hit(&t, Action::Commit).is_some());
    assert!(editor_hit(&t, Action::Rollback).is_some());
    let r = editor_hit(&t, Action::Commit).expect("commit on the editor");
    t.click(r.x, r.y);
    t.pump_until("committed", TIMEOUT, |a| {
        a.tabs().active().tx == TxState::Idle
    });
    t.wait_write_lock_free();
    assert_eq!(t.customers_named("Cid"), 1);
}

fn keys_app(toml: &str) -> TestApp {
    TestApp::with_settings(|s| {
        s.buttons = true;
        let table: toml::Table = toml.parse().unwrap();
        s.keys = databasetui::config::keys::KeySettings::from_value(&table["keys"]);
    })
}

/// The tip of the editor's button of `action`.
fn editor_tip(t: &mut TestApp, action: Action) -> databasetui::ui::hit::Tip {
    t.screen();
    let r = editor_hit(t, action).expect("the button");
    t.app.hits().tip_at(r.x, r.y).expect("its tip").1.clone()
}

#[test]
fn remapped_key_shows_in_the_tip() {
    let mut t = keys_app("[keys]\nrun = \"F10\"");
    let tip = editor_tip(&mut t, Action::Run);
    assert_eq!(tip.key.as_deref(), Some("F10"));
    assert_eq!(tip.name, tr(Msg::BtnRun));
}

#[test]
fn unbound_action_has_no_key() {
    let mut t = keys_app("[keys]\nrun = []");
    t.pick_connection();
    t.type_str("select 1");
    assert_eq!(editor_tip(&mut t, Action::Run).key, None);
    let r = editor_hit(&t, Action::Run).expect("run on the editor");
    t.click(r.x, r.y);
    t.pump_until("the result", TIMEOUT, |a| TestApp::result_rows(a) == 1);
}

#[test]
fn drag_from_the_border_dashes_still_resizes() {
    let mut t = TestApp::with_buttons();
    t.screen();
    let y = editor_bottom(&t);
    let before = *t.app.panel_sizes();
    // The last cell before the corner, past every button.
    let r = databasetui::app::layout::compute(
        ratatui::layout::Rect::new(0, 0, 120, 40),
        t.app.visibility(),
        t.app.panel_sizes(),
    );
    let x = r.editor.right() - 3;
    t.drag((x, y), (x, y - 4));
    assert_ne!(t.app.panel_sizes(), &before);
}

#[test]
fn header_connection_opens_the_picker() {
    let mut t = TestApp::with_buttons();
    t.pick_connection();
    // Row 0 is the tabs bar, which also shows the connection.
    let (x, y) = on_row(&mut t, "fixture", 1);
    t.click(x, y);
    assert!(matches!(
        t.app.modal(),
        Some(Modal::ConnectionPicker { .. })
    ));
}

#[test]
fn no_connection_shows_choose_connection() {
    let mut t = TestApp::with_buttons();
    let (x, y) = t.find_on_screen(tr(Msg::BtnChooseConnection));
    t.click(x, y);
    assert!(matches!(
        t.app.modal(),
        Some(Modal::ConnectionPicker { .. })
    ));
}

#[test]
fn choose_connection_is_absent_with_buttons_off() {
    let mut t = TestApp::new();
    let s = t.screen();
    // The editor's header (row 1); the status bar's hint names F6 too.
    let header = s.lines().nth(1).unwrap();
    assert!(!header.contains(tr(Msg::BtnChooseConnection)), "{s}");
}

#[test]
fn header_tx_indicator_toggles_tx_mode() {
    let mut t = TestApp::with_buttons();
    t.pick_connection();
    t.key(KeyCode::Char('p'), KeyModifiers::CONTROL);
    t.type_str(tr(Msg::KeyToggleTxMode));
    t.plain(KeyCode::Enter);
    assert_eq!(t.app.tabs().active().tx_mode, TxMode::Manual);
    let (x, y) = on_row(&mut t, "MANUAL", 1);
    t.click(x + 1, y);
    t.pump_until("autocommit", TIMEOUT, |a| {
        a.tabs().active().tx_mode == TxMode::Auto
    });
}

/// A restarted app whose only connection is named `name`, with the buttons
/// turned on (the palette's toggle) and the connection chosen.
fn long_name_app(name: &str) -> TestApp {
    let t = TestApp::new();
    let db = t.tmp.path().join("fixture.db");
    let mut t = t.restart(|p| {
        let toml = format!(
            "[[connection]]\nid = \"c1\"\nname = \"{name}\"\nkind = \"sqlite\"\npath = {:?}\n",
            db.to_str().unwrap()
        );
        std::fs::write(p.config_dir.join("connections.toml"), toml).unwrap();
    });
    t.key(KeyCode::Char('p'), KeyModifiers::CONTROL);
    t.type_str(tr(Msg::KeyToggleButtons));
    t.plain(KeyCode::Enter);
    assert!(t.app.buttons_on());
    t.pick_connection();
    t
}

#[test]
fn editor_buttons_120x40() {
    let mut t = TestApp::with_buttons();
    t.pick_connection();
    insta::assert_snapshot!(t.screen_sized(120, 40));
}

#[test]
fn editor_buttons_80x24() {
    let mut t = long_name_app("a-connection-name-of-forty-characters-x");
    insta::assert_snapshot!(t.screen_sized(80, 24));
}

#[test]
fn plus_opens_a_console() {
    let mut t = TestApp::with_buttons();
    assert_eq!(t.app.tabs().len(), 1);
    t.screen();
    let r = t
        .app
        .hits()
        .rect_of(Target::Button {
            id: ButtonId::Action(Action::NewConsole),
            panel: None,
        })
        .expect("the + of the tabs bar");
    t.click(r.x, r.y);
    assert_eq!(t.app.tabs().len(), 2);
}

#[test]
fn x_closes_an_inactive_tab() {
    let mut t = TestApp::with_buttons();
    t.key(KeyCode::Char('t'), KeyModifiers::CONTROL);
    t.key(KeyCode::Char('t'), KeyModifiers::CONTROL);
    assert_eq!(t.app.tabs().len(), 3);
    let active = t.app.tabs().active().title.clone();
    assert_eq!(active, "console-3");
    // The first `×` on the line is the first tab's.
    let (x, y) = t.find_on_screen("×");
    t.click(x, y);
    assert_eq!(t.app.tabs().len(), 2);
    assert_eq!(t.app.tabs().active().title, active);
    assert!(t.app.tabs().iter().all(|tab| tab.title != "console-1"));
}

#[test]
fn x_on_a_dirty_tab_asks() {
    let mut t = TestApp::with_buttons();
    t.type_str("x");
    let (x, y) = t.find_on_screen("×");
    t.click(x, y);
    assert!(matches!(t.app.modal(), Some(Modal::Confirm { .. })));
    assert_eq!(t.app.tabs().len(), 1);
}

/// A replace-capable find bar over "ab ab ab", with `ab` typed.
fn find_open(t: &mut TestApp, ctrl: char) {
    t.type_str("ab ab ab");
    t.key(KeyCode::Char(ctrl), KeyModifiers::CONTROL);
    t.type_str("ab");
}

/// Clicks find bar button `b` where the last frame registered it.
fn click_find(t: &mut TestApp, b: FindButton) {
    t.screen();
    let r = t
        .app
        .hits()
        .rect_of(Target::Button {
            id: ButtonId::Find(b),
            panel: Some(Focus::Editor),
        })
        .unwrap_or_else(|| panic!("{b:?} not registered"));
    t.click(r.x, r.y);
}

#[test]
fn find_next_button() {
    let mut t = TestApp::with_buttons();
    find_open(&mut t, 'f');
    assert!(t.screen().contains("1/3"), "{}", t.screen());
    click_find(&mut t, FindButton::Next);
    assert!(t.screen().contains("2/3"), "{}", t.screen());
    click_find(&mut t, FindButton::Prev);
    assert!(t.screen().contains("1/3"), "{}", t.screen());
}

#[test]
fn find_case_button() {
    let mut t = TestApp::with_buttons();
    find_open(&mut t, 'f');
    assert!(
        !t.app
            .tabs()
            .active()
            .find
            .as_ref()
            .unwrap()
            .query
            .case_sensitive
    );
    click_find(&mut t, FindButton::Case);
    assert!(
        t.app
            .tabs()
            .active()
            .find
            .as_ref()
            .unwrap()
            .query
            .case_sensitive
    );
}

#[test]
fn find_close_button() {
    let mut t = TestApp::with_buttons();
    find_open(&mut t, 'f');
    click_find(&mut t, FindButton::Close);
    assert!(t.app.tabs().active().find.is_none());
}

#[test]
fn replace_buttons() {
    let mut t = TestApp::with_buttons();
    find_open(&mut t, 'h');
    t.plain(KeyCode::Tab);
    t.type_str("x");
    click_find(&mut t, FindButton::ReplaceAll);
    assert_eq!(t.app.tabs().active().buffer.text(), "x x x");
    let n = tr(Msg::ReplacedCount).replace("{n}", "3");
    assert_eq!(
        t.app.status_message(),
        Some((n.as_str(), MessageLevel::Info))
    );
}

#[test]
fn replace_button_replaces_one() {
    let mut t = TestApp::with_buttons();
    find_open(&mut t, 'h');
    t.plain(KeyCode::Tab);
    t.type_str("x");
    click_find(&mut t, FindButton::Replace);
    assert_eq!(t.app.tabs().active().buffer.text(), "x ab ab");
}

/// The enabled button of `action` on `panel`, if the last frame registered it.
fn panel_hit(t: &mut TestApp, action: Action, panel: Focus) -> Option<ratatui::layout::Rect> {
    t.screen();
    t.app.hits().rect_of(Target::Button {
        id: ButtonId::Action(action),
        panel: Some(panel),
    })
}

fn press(t: &mut TestApp, action: Action, panel: Focus) {
    let r = panel_hit(t, action, panel).unwrap_or_else(|| panic!("{action:?} not registered"));
    t.click(r.x, r.y);
}

#[test]
fn files_new_file_button() {
    let mut t = TestApp::with_buttons();
    press(&mut t, Action::FilesNewFile, Focus::Files);
    assert!(matches!(
        t.app.modal(),
        Some(Modal::Prompt {
            on_submit: PromptAction::NewFile(_),
            ..
        })
    ));
}

/// A restarted app over an empty workspace, buttons turned on.
fn empty_workspace_app() -> TestApp {
    let t = TestApp::new().restart(|p| {
        let _ = std::fs::remove_file(p.workspace_dir.join("a.sql"));
    });
    buttons_on(t)
}

fn buttons_on(mut t: TestApp) -> TestApp {
    t.key(KeyCode::Char('p'), KeyModifiers::CONTROL);
    t.type_str(tr(Msg::KeyToggleButtons));
    t.plain(KeyCode::Enter);
    assert!(t.app.buttons_on());
    t
}

#[test]
fn files_delete_disabled_without_selection() {
    let mut t = empty_workspace_app();
    assert!(panel_hit(&mut t, Action::FilesDelete, Focus::Files).is_none());
    assert!(panel_hit(&mut t, Action::FilesRename, Focus::Files).is_none());
    assert!(panel_hit(&mut t, Action::FilesNewFile, Focus::Files).is_some());
    // With a file the same buttons are there.
    let mut t = TestApp::with_buttons();
    assert!(panel_hit(&mut t, Action::FilesDelete, Focus::Files).is_some());
    assert!(panel_hit(&mut t, Action::FilesRename, Focus::Files).is_some());
}

#[test]
fn databases_new_connection_button() {
    let mut t = TestApp::with_buttons();
    press(&mut t, Action::DbNewConnection, Focus::Databases);
    assert!(matches!(t.app.modal(), Some(Modal::ConnectionForm(_))));
}

/// Expands the fixture connection and selects its first child.
fn select_child_node(t: &mut TestApp) {
    t.plain(KeyCode::F(2));
    t.plain(KeyCode::Right);
    for _ in 0..100 {
        t.plain(KeyCode::Down);
        if t.app.tree_selected_index() > 0 {
            return;
        }
        t.pump_for(std::time::Duration::from_millis(20));
    }
    panic!("the connection never showed children");
}

#[test]
fn databases_edit_needs_a_connection() {
    let mut t = TestApp::with_buttons();
    assert!(panel_hit(&mut t, Action::DbEditConnection, Focus::Databases).is_some());
    select_child_node(&mut t);
    assert!(panel_hit(&mut t, Action::DbEditConnection, Focus::Databases).is_none());
    assert!(panel_hit(&mut t, Action::DbDeleteConnection, Focus::Databases).is_none());
    // Reload acts on any selected row, as `R` does.
    press(&mut t, Action::DbReload, Focus::Databases);
    t.pump_for(std::time::Duration::from_millis(200));
    let after_button = t.screen();
    let mut u = TestApp::with_buttons();
    select_child_node(&mut u);
    u.plain(KeyCode::Char('R'));
    u.pump_for(std::time::Duration::from_millis(200));
    assert_eq!(after_button, u.screen());
}

#[test]
fn databases_reload_button() {
    let mut t = TestApp::with_buttons();
    t.plain(KeyCode::F(2));
    t.plain(KeyCode::Right);
    t.pump_for(std::time::Duration::from_millis(200));
    press(&mut t, Action::DbReload, Focus::Databases);
    let after_button = t.screen();
    let mut u = TestApp::with_buttons();
    u.plain(KeyCode::F(2));
    u.plain(KeyCode::Right);
    u.plain(KeyCode::Char('R'));
    assert_eq!(after_button, u.screen());
}

#[test]
fn button_focuses_its_panel_first() {
    let mut t = TestApp::with_buttons();
    assert_eq!(t.app.focus(), Focus::Editor);
    press(&mut t, Action::DbEditConnection, Focus::Databases);
    assert_eq!(t.app.focus(), Focus::Databases);
    match t.app.modal() {
        Some(Modal::ConnectionForm(f)) => assert_eq!(f.editing.as_deref(), Some("c1")),
        _ => panic!("no edit form"),
    }
}

#[test]
fn empty_databases_shows_new_connection_label() {
    let t = TestApp::with_connections_toml("ai_notice_accepted = true\n");
    let mut t = buttons_on(t);
    assert!(panel_hit(&mut t, Action::DbNewConnection, Focus::Databases).is_some());
    assert!(panel_hit(&mut t, Action::DbEditConnection, Focus::Databases).is_none());
}

#[test]
fn left_column_at_minimum() {
    let mut t = TestApp::with_buttons();
    // Narrow terminals and short panels must not panic.
    for (w, h) in [(60, 24), (40, 24), (30, 24), (80, 10), (80, 6)] {
        t.screen_sized(w, h);
    }
}

#[test]
fn left_panels_buttons_80x24() {
    let mut t = TestApp::with_buttons();
    insta::assert_snapshot!(t.screen_sized(80, 24));
}

// ---- Dock (Task 9) ----

/// The enabled dock button of `action`, as `panel_hit` finds it.
fn dock_hit(t: &mut TestApp, action: Action) -> Option<ratatui::layout::Rect> {
    panel_hit(t, action, Focus::Bottom)
}

/// Runs `sql` on the fixture connection and waits for its rows.
fn run_query(t: &mut TestApp, sql: &str) {
    t.pick_connection();
    t.type_str(sql);
    t.plain(KeyCode::F(5));
    t.pump_until("the result", TIMEOUT, |a| TestApp::result_rows(a) > 0);
}

/// The dock's top border row on the 120x40 screen.
fn dock_top(t: &TestApp) -> u16 {
    let r = databasetui::app::layout::compute(
        ratatui::layout::Rect::new(0, 0, 120, 40),
        t.app.visibility(),
        t.app.panel_sizes(),
    );
    r.bottom.map_or(0, |b| b.y)
}

fn dock_button(
    t: &TestApp,
    which: BottomTab,
    action: Action,
) -> Option<databasetui::ui::icon_bar::IconButton> {
    t.app
        .dock_buttons(which)
        .into_iter()
        .find(|b| b.id == ButtonId::Action(action))
}

#[test]
fn result_export_button() {
    let mut t = TestApp::with_buttons();
    run_query(&mut t, "select name from customers");
    let r = dock_hit(&mut t, Action::ExportResult).expect("export on the dock");
    assert_eq!(r.y, dock_top(&t));
    t.click(r.x, r.y);
    assert!(matches!(t.app.modal(), Some(Modal::Export(_))));
    assert_eq!(t.app.focus(), Focus::Bottom);
}

#[test]
fn result_copy_button() {
    let mut t = TestApp::with_buttons();
    run_query(&mut t, "select name from customers");
    press(&mut t, Action::CopySelection, Focus::Bottom);
    let want = tr(Msg::CopiedCell);
    assert_eq!(t.app.status_message(), Some((want, MessageLevel::Info)));
}

#[test]
fn result_text_button() {
    let mut t = TestApp::with_buttons();
    run_query(&mut t, "select name from customers");
    let button = |t: &TestApp, a| dock_button(t, BottomTab::Result, a).expect("on the dock");
    assert!(!button(&t, Action::ResultText).active);
    press(&mut t, Action::ResultText, Focus::Bottom);
    assert!(t
        .app
        .tabs()
        .active()
        .results
        .active()
        .unwrap()
        .text
        .is_some());
    assert!(button(&t, Action::ResultText).active);
    // SQL rows read as the JSON export's objects.
    assert!(t.screen().contains("\"name\": "), "{}", t.screen());
    // The grid's own buttons rest; copy and export still work.
    for a in [
        Action::ResultSearch,
        Action::ViewCell,
        Action::ResultSelectAll,
        Action::CopyAs,
    ] {
        assert!(!button(&t, a).enabled, "{a:?}");
    }
    assert!(button(&t, Action::CopySelection).enabled);
    assert!(button(&t, Action::ExportResult).enabled);
    // Copy takes the whole text, and says so.
    let lines = t
        .app
        .tabs()
        .active()
        .results
        .active()
        .unwrap()
        .text
        .as_ref()
        .unwrap()
        .line_count();
    assert!(lines > 1, "{lines}");
    press(&mut t, Action::CopySelection, Focus::Bottom);
    let want = trf(Msg::CopiedText, &[("n", &lines)]);
    assert_eq!(
        t.app.status_message(),
        Some((want.as_str(), MessageLevel::Info))
    );
    press(&mut t, Action::ResultText, Focus::Bottom);
    assert!(t
        .app
        .tabs()
        .active()
        .results
        .active()
        .unwrap()
        .text
        .is_none());
    assert!(button(&t, Action::ResultSearch).enabled);
}

#[test]
fn result_prev_next_only_with_two_results() {
    let mut t = TestApp::with_buttons();
    run_query(&mut t, "select name from customers");
    assert!(dock_hit(&mut t, Action::PrevResultTab).is_none());
    assert!(dock_hit(&mut t, Action::NextResultTab).is_none());
    t.key(KeyCode::Up, KeyModifiers::ALT);
    assert_eq!(t.app.focus(), Focus::Editor);
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.type_str("select name from customers;\nselect count(*) from n;");
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.plain(KeyCode::F(5));
    t.pump_until("two results", TIMEOUT, |a| {
        a.tabs().active().running.is_none() && a.tabs().active().results.len() == 2
    });
    assert_eq!(t.app.tabs().active().results.active_index(), 1);
    press(&mut t, Action::PrevResultTab, Focus::Bottom);
    assert_eq!(t.app.tabs().active().results.active_index(), 0);
    press(&mut t, Action::NextResultTab, Focus::Bottom);
    assert_eq!(t.app.tabs().active().results.active_index(), 1);
}

#[test]
fn result_search_arrows_only_while_searching() {
    let mut t = TestApp::with_buttons();
    run_query(&mut t, "select name from customers");
    assert!(dock_hit(&mut t, Action::ResultPrevMatch).is_none());
    assert!(dock_hit(&mut t, Action::ResultNextMatch).is_none());
    press(&mut t, Action::ResultSearch, Focus::Bottom);
    t.type_str("a");
    t.plain(KeyCode::Enter);
    assert!(dock_hit(&mut t, Action::ResultPrevMatch).is_some());
    press(&mut t, Action::ResultNextMatch, Focus::Bottom);
    let nothing = tr(Msg::GridNoSearch);
    assert_ne!(t.app.status_message().map(|m| m.0), Some(nothing));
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
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    t
}

fn explain(t: &mut TestApp) {
    t.type_str("select 1");
    t.key(KeyCode::Char('e'), KeyModifiers::CONTROL);
    t.pump_until("the plan", TIMEOUT, |a| {
        a.tabs().active().running.is_none()
            && a.tabs()
                .active()
                .results
                .active()
                .is_some_and(|r| r.plan.is_some())
    });
}

fn plan_raw(t: &TestApp) -> bool {
    t.app
        .tabs()
        .active()
        .results
        .active()
        .and_then(|r| r.plan.as_deref())
        .is_some_and(|p| p.raw)
}

#[test]
fn plan_buttons() {
    let mut t = fake_pg_app("buttons_plan_buttons");
    explain(&mut t);
    assert!(!plan_raw(&t));
    let b = dock_button(&t, BottomTab::Result, Action::PlanRaw).expect("tree/text button");
    assert!(!b.active);
    let expand = |t: &TestApp| {
        dock_button(t, BottomTab::Result, Action::PlanToggle)
            .expect("expand button")
            .enabled
    };
    let details = |t: &TestApp| {
        dock_button(t, BottomTab::Result, Action::PlanDetails)
            .expect("details button")
            .enabled
    };
    assert!(expand(&t) && details(&t));
    press(&mut t, Action::PlanRaw, Focus::Bottom);
    assert!(plan_raw(&t));
    let b = dock_button(&t, BottomTab::Result, Action::PlanRaw).expect("tree/text button");
    assert!(b.active);
    // Folding does nothing in the raw text; details still open the node.
    assert!(!expand(&t));
    assert!(details(&t));
    press(&mut t, Action::PlanDetails, Focus::Bottom);
    assert!(matches!(t.app.modal(), Some(Modal::TextView(_))));
    t.plain(KeyCode::Esc);
    assert!(dock_hit(&mut t, Action::PlanCopyRaw).is_some());
    assert!(dock_hit(&mut t, Action::CopySelection).is_none());
}

#[test]
fn empty_result_has_run() {
    let mut t = TestApp::with_buttons();
    t.pick_connection();
    t.type_str("select 1");
    let r = dock_hit(&mut t, Action::Run).expect("run on the dock");
    assert_eq!(r.y, dock_top(&t));
    assert!(t
        .screen()
        .lines()
        .nth(usize::from(r.y))
        .unwrap()
        .contains("╭ ▶ "));
    t.click(r.x, r.y);
    t.pump_until("the result", TIMEOUT, |a| TestApp::result_rows(a) == 1);
}

/// What the Output filter's tooltip says (it names the current value).
fn output_label(t: &TestApp) -> Option<String> {
    t.app
        .dock_buttons(BottomTab::Output)
        .into_iter()
        .find(|b| b.id == ButtonId::Action(Action::OutputFilter))
        .map(|b| b.description)
}

#[test]
fn output_filter_button_cycles() {
    let mut t = TestApp::with_buttons();
    t.plain(KeyCode::F(4));
    t.screen();
    let before = output_label(&t).expect("filter button");
    // The tip names the current value, "all" too.
    assert!(before.contains(tr(Msg::BtnFilterAll)), "{before}");
    press(&mut t, Action::OutputFilter, Focus::Bottom);
    let after = output_label(&t).expect("filter button");
    assert_ne!(before, after);
    let mut u = TestApp::with_buttons();
    u.plain(KeyCode::F(4));
    u.plain(KeyCode::Char('f'));
    assert_eq!(output_label(&u), Some(after));
    assert!(dock_button(&t, BottomTab::Output, Action::OutputFilter).is_some_and(|b| b.active));
}

#[test]
fn output_actions_need_a_selection() {
    let mut t = TestApp::with_buttons();
    t.plain(KeyCode::F(4));
    assert!(dock_hit(&mut t, Action::OutputViewSql).is_none());
    assert!(dock_hit(&mut t, Action::OutputCopySql).is_none());
    assert!(dock_hit(&mut t, Action::OutputFilter).is_some());
    t.key(KeyCode::Up, KeyModifiers::ALT);
    assert_eq!(t.app.focus(), Focus::Editor);
    run_query(&mut t, "select name from customers");
    t.pump_until("the history", TIMEOUT, |a| !a.output().entries.is_empty());
    t.plain(KeyCode::F(4));
    press(&mut t, Action::OutputViewSql, Focus::Bottom);
    assert!(matches!(t.app.modal(), Some(Modal::TextView(_))));
}

/// An app with a scripted AI, an API key and the fixture connection.
fn ai_buttons_app(script: Vec<FakeStep>) -> TestApp {
    let mut t = TestApp::with_buttons();
    let fake = FakeProvider::new(script);
    t.app.set_provider_factory(Arc::new(FakeFactory(fake)));
    t.app.set_ai_env_key(Some("test-key".into()));
    t.pick_connection();
    t.key(KeyCode::Char('5'), KeyModifiers::ALT);
    t
}

#[test]
fn ai_send_button() {
    let mut t = ai_buttons_app(vec![FakeStep::Reply(text("oi"))]);
    t.screen();
    // No text: disabled.
    assert!(dock_hit(&mut t, Action::AiSend).is_none());
    t.type_str("hello");
    let r = dock_hit(&mut t, Action::AiSend).expect("send button");
    assert_eq!(r.y, dock_top(&t));
    t.click(r.x, r.y);
    t.pump_until("the answer", TIMEOUT, |a| {
        a.ai_conversation().is_some_and(|c| c.turns.len() >= 2)
    });
}

#[test]
fn ai_stop_button_cancels() {
    let hold = Arc::new(Notify::new());
    let mut t = ai_buttons_app(vec![FakeStep::Hold(hold, text("tarde"))]);
    t.type_str("hello");
    t.plain(KeyCode::Enter);
    t.pump_until("asking", TIMEOUT, |a| a.ai_question_id().is_some());
    press(&mut t, Action::Cancel, Focus::Bottom);
    assert!(t.app.ai_question_id().is_none());
}

#[test]
fn editor_stop_button_also_stops_the_ai() {
    let hold = Arc::new(Notify::new());
    let mut t = ai_buttons_app(vec![FakeStep::Hold(hold, text("tarde"))]);
    t.type_str("hello");
    t.plain(KeyCode::Enter);
    t.pump_until("asking", TIMEOUT, |a| a.ai_question_id().is_some());
    // The editor's [■] is enabled while the AI answers.
    press(&mut t, Action::Cancel, Focus::Editor);
    assert_eq!(t.app.focus(), Focus::Editor);
    assert!(t.app.ai_question_id().is_none());
}

#[test]
fn ai_mode_button_toggles() {
    let mut t = ai_buttons_app(vec![]);
    t.screen();
    let b = dock_button(&t, BottomTab::Ai, Action::AiToggleMode).expect("mode button");
    assert_eq!(b.label, tr(Msg::AiModeReadOnly));
    assert!(!b.active);
    press(&mut t, Action::AiToggleMode, Focus::Bottom);
    let b = dock_button(&t, BottomTab::Ai, Action::AiToggleMode).expect("mode button");
    assert_eq!(b.label, tr(Msg::AiModeFree));
    assert!(b.active);
}

/// The AI bar in Free mode after the agent wrote: Commit and Rollback act on
/// the agent's transaction (as F7 and F8 with the AI tab focused).
fn ai_with_agent_write() -> TestApp {
    let mut t = ai_buttons_app(vec![
        FakeStep::Reply(call(
            "c1",
            "run_sql",
            json!({ "sql": "create table ai_t (x integer)" }),
        )),
        FakeStep::Reply(text("feito")),
    ]);
    press(&mut t, Action::AiToggleMode, Focus::Bottom);
    t.type_str("crie");
    t.plain(KeyCode::Enter);
    t.pump_until("the agent's transaction", TIMEOUT, |a| {
        a.ai_transaction().is_some()
    });
    t.screen();
    t
}

#[test]
fn ai_commit_and_rollback_buttons_only_with_the_agents_transaction() {
    let mut t = ai_buttons_app(vec![]);
    t.screen();
    for a in [Action::Commit, Action::Rollback] {
        assert!(
            dock_button(&t, BottomTab::Ai, a).is_none(),
            "{a:?} without a transaction"
        );
    }
    let mut t = ai_with_agent_write();
    for a in [Action::Commit, Action::Rollback] {
        let b = dock_button(&t, BottomTab::Ai, a).expect("button");
        assert!(b.enabled, "{a:?}");
        assert!(dock_hit(&mut t, a).is_some(), "{a:?} is clickable");
    }
}

#[test]
fn ai_commit_button_commits_the_agents_transaction() {
    let mut t = ai_with_agent_write();
    let table = "select count(*) from sqlite_master where name = 'ai_t'";
    assert_eq!(t.fixture_scalar(table), 0);
    let r = dock_hit(&mut t, Action::Commit).expect("commit button");
    t.click(r.x, r.y);
    t.pump_until("the commit", TIMEOUT, |a| {
        a.status_message()
            .is_some_and(|(m, _)| m == tr(Msg::TxCommitted))
    });
    assert_eq!(t.fixture_scalar(table), 1);
    t.screen();
    assert!(dock_button(&t, BottomTab::Ai, Action::Commit).is_none());
}

#[test]
fn ai_blocker_buttons() {
    // No connection: only the way out of it.
    let mut t = TestApp::with_buttons();
    t.key(KeyCode::Char('5'), KeyModifiers::ALT);
    t.screen();
    let all = t.app.dock_buttons(BottomTab::Ai);
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].label, tr(Msg::BtnChooseConnection));
    press(&mut t, Action::ChooseConnection, Focus::Bottom);
    assert!(matches!(
        t.app.modal(),
        Some(Modal::ConnectionPicker { .. })
    ));
    // No key: only the dialog that sets it.
    let mut t = ai_buttons_app(vec![]);
    t.app.set_ai_env_key(None);
    t.type_str("oi");
    t.plain(KeyCode::Enter);
    t.pump_until("the key dialog", TIMEOUT, |a| {
        matches!(a.modal(), Some(Modal::AiKey { .. }))
    });
    t.plain(KeyCode::Esc);
    t.screen();
    let all = t.app.dock_buttons(BottomTab::Ai);
    assert_eq!(all.len(), 1, "{all:?}");
    assert_eq!(all[0].label, tr(Msg::BtnSetKey));
    press(&mut t, Action::AiSetKey, Focus::Bottom);
    assert!(matches!(t.app.modal(), Some(Modal::AiKey { .. })));
}

#[test]
fn dock_result_80x24() {
    let mut t = TestApp::with_buttons();
    run_query(&mut t, "select name from customers");
    insta::assert_snapshot!(t.screen_sized(80, 24));
}

#[test]
fn dock_plan_80x24() {
    let mut t = fake_pg_app("buttons_dock_plan");
    explain(&mut t);
    insta::assert_snapshot!(t.screen_sized(80, 24));
}

#[test]
fn dock_ai_80x24() {
    let mut t = ai_buttons_app(vec![]);
    t.type_str("hello");
    insta::assert_snapshot!(t.screen_sized(80, 24));
}

// ---- Clickable form fields (Task 10) ----

#[test]
fn click_focuses_a_form_field() {
    let mut t = TestApp::with_buttons();
    press(&mut t, Action::DbNewConnection, Focus::Databases);
    focus_port(&mut t);
}

#[test]
fn form_fields_click_without_buttons() {
    let mut t = TestApp::new();
    press_new_connection_by_key(&mut t);
    focus_port(&mut t);
}

/// Clicks the `Port` row of the open form (a network engine first: the
/// default one, SQLite, has none) and checks it took the focus.
fn focus_port(t: &mut TestApp) {
    let (x, y) = t.find_on_screen(tr(Msg::FormKind));
    t.click(x, y);
    t.plain(KeyCode::Right);
    let (x, y) = t.find_on_screen(tr(Msg::FormPort));
    t.click(x, y);
    let Some(Modal::ConnectionForm(f)) = t.app.modal() else {
        panic!("no form");
    };
    assert_eq!(f.field, FormField::Port);
}

/// Opens the connection form from the Databases panel with keys.
fn press_new_connection_by_key(t: &mut TestApp) {
    t.plain(KeyCode::F(2));
    t.plain(KeyCode::Char('a'));
    assert!(matches!(t.app.modal(), Some(Modal::ConnectionForm(_))));
}

/// Runs a query and opens the Export dialog from the dock button.
fn open_export(t: &mut TestApp) {
    run_query(t, "select name from customers");
    let r = dock_hit(t, Action::ExportResult).expect("export on the dock");
    t.click(r.x, r.y);
    assert!(matches!(t.app.modal(), Some(Modal::Export(_))));
}

/// Points the open export dialog at a file in the app's own temporary
/// directory, so an export never writes to (or finds a file in) the home
/// directory, and the field is back on the format.
fn export_to_tmp(t: &mut TestApp) {
    use databasetui::ui::modal::ExportField;
    let form = |t: &TestApp| match t.app.modal() {
        Some(Modal::Export(st)) => st.clone(),
        other => panic!("{other:?}"),
    };
    let field = form(t).field;
    while form(t).field != ExportField::Path {
        t.plain(KeyCode::Tab);
    }
    for _ in 0..form(t).path.chars().count() {
        t.plain(KeyCode::Backspace);
    }
    let out = t.tmp.path().join("export.csv");
    t.type_str(out.to_str().unwrap());
    while form(t).field != field {
        t.plain(KeyCode::Tab);
    }
    assert_eq!(form(t).path, out.to_str().unwrap());
}

/// The cell of the `◀` or `▶` that frames the format name of the open
/// dialog (the dock has arrows of its own).
fn arrow(t: &mut TestApp, which: &str) -> (u16, u16) {
    let screen = t.screen();
    let (y, line) = screen
        .lines()
        .enumerate()
        .find(|(_, l)| l.contains('◀') && l.contains('▶') && !l.contains('['))
        .unwrap_or_else(|| panic!("no format row:\n{screen}"));
    let col = line
        .chars()
        .position(|c| c.to_string() == which)
        .unwrap_or(0);
    (u16::try_from(col).unwrap(), u16::try_from(y).unwrap())
}

fn export_state(t: &TestApp) -> databasetui::ui::modal::ExportFormState {
    match t.app.modal() {
        Some(Modal::Export(st)) => st.clone(),
        _ => panic!("no export dialog"),
    }
}

#[test]
fn click_picks_an_export_format() {
    let mut t = TestApp::with_buttons();
    open_export(&mut t);
    let before = export_state(&t);
    assert_eq!(before.format, Format::Csv);
    // The `▶` of the format row steps forward, as `→` does.
    for want in [Format::Tsv, Format::Json] {
        let (x, y) = arrow(&mut t, "▶");
        t.click(x, y);
        let st = export_state(&t);
        assert_eq!(st.format, want);
        assert!(st.path.ends_with(want.extension()), "{}", st.path);
    }
    // The `◀` steps back.
    let (x, y) = arrow(&mut t, "◀");
    t.click(x, y);
    assert_eq!(export_state(&t).format, Format::Tsv);
}

#[test]
fn click_toggles_headers() {
    let mut t = TestApp::with_buttons();
    open_export(&mut t);
    let before = export_state(&t).headers;
    let (x, y) = t.find_on_screen(if before { "[x]" } else { "[ ]" });
    t.click(x, y);
    let st = export_state(&t);
    assert_eq!(st.headers, !before);
    assert_eq!(st.field, databasetui::ui::modal::ExportField::Headers);
}

#[test]
fn click_focuses_an_export_path_field() {
    let mut t = TestApp::with_buttons();
    open_export(&mut t);
    let (x, y) = t.find_on_screen(tr(Msg::FormPath));
    t.click(x, y);
    assert_eq!(
        export_state(&t).field,
        databasetui::ui::modal::ExportField::Path
    );
}

#[test]
fn click_picks_a_copy_format() {
    let mut t = TestApp::with_buttons();
    run_query(&mut t, "select name from customers");
    press(&mut t, Action::CopyAs, Focus::Bottom);
    let Some(Modal::CopyAs(st)) = t.app.modal() else {
        panic!("no copy-as dialog");
    };
    let first = st.format;
    let (x, y) = arrow(&mut t, "▶");
    t.click(x, y);
    let Some(Modal::CopyAs(st)) = t.app.modal() else {
        panic!("no copy-as dialog");
    };
    assert_ne!(st.format, first);
    let headers = st.headers;
    let (x, y) = t.find_on_screen(if headers { "[x]" } else { "[ ]" });
    t.click(x, y);
    let Some(Modal::CopyAs(st)) = t.app.modal() else {
        panic!("no copy-as dialog");
    };
    assert_eq!(st.headers, !headers);
}

// ---- Whole screen (Task 11) ----

/// Buttons on, connection chosen, a result with rows and Databases expanded.
fn full_screen_app() -> TestApp {
    let mut t = TestApp::with_buttons();
    run_query(&mut t, "select name from customers");
    t.pump_until("the end of the run", TIMEOUT, |a| {
        a.tabs().active().running.is_none() && !a.tabs().active().is_busy()
    });
    t.key(KeyCode::Char('2'), KeyModifiers::ALT);
    t.plain(KeyCode::Right);
    // The schema under the connection, so nothing is caught half done.
    let loading = tr(Msg::DbTreeLoading);
    let deadline = std::time::Instant::now() + TIMEOUT;
    loop {
        let screen = t.screen();
        if !screen.contains(loading) && screen.contains("customers") {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for the schema:\n{screen}"
        );
        t.pump_for(std::time::Duration::from_millis(20));
    }
    t
}

/// Blanks the run time in the status bar's summary (` · 3 ms `), which
/// varies per run: blanks take the time's place, so the row is the same
/// whatever the time (always in ms, any number of digits).
fn without_timing(screen: &str) -> String {
    screen
        .lines()
        .map(|line| match line.find(" · ").zip(line.find(" ms ")) {
            Some((a, b))
                if a < b && line[a + " · ".len()..b].chars().all(|c| c.is_ascii_digit()) =>
            {
                let pad = line[a..b + " ms".len()].chars().count();
                let rest = &line[b + " ms ".len()..];
                format!("{} {}{}", &line[..a], " ".repeat(pad), rest)
            }
            _ => line.to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn without_timing_ignores_the_time() {
    let line = |ms: &str| {
        let summary = format!(" ✓ 2 linhas · {ms} ms ");
        let fill = 40 - summary.chars().count();
        format!("{summary}{}≡ ?", " ".repeat(fill))
    };
    assert_eq!(without_timing(&line("3")), without_timing(&line("12345")));
    assert_eq!(
        without_timing(&line("3")),
        format!(" ✓ 2 linhas {}≡ ?", " ".repeat(28))
    );
}

// The test process fixes the locale to pt-BR, so only the pt snapshots exist.
#[test]
fn full_screen_80x24_pt() {
    let mut t = full_screen_app();
    insta::assert_snapshot!(without_timing(&t.screen_sized(80, 24)));
}

#[test]
fn full_screen_120x40_pt() {
    let mut t = full_screen_app();
    insta::assert_snapshot!(without_timing(&t.screen_sized(120, 40)));
}

// ---- Final review: a click does what the key does ----

/// A click (press and release) at `(x, y)`, returning what the release did
/// to the main loop.
fn click_control(t: &mut TestApp, x: u16, y: u16) -> Control {
    let ev = |kind| MouseEvent {
        kind,
        column: x,
        row: y,
        modifiers: KeyModifiers::NONE,
    };
    t.mouse_wait(1000);
    let down = t.mouse(ev(MouseEventKind::Down(MouseButton::Left)));
    assert_eq!(down, Control::Continue);
    t.mouse_wait(20);
    t.mouse(ev(MouseEventKind::Up(MouseButton::Left)))
}

/// What a dialog button must leave as its key would: the dialog, the
/// status line, the focus, the panels and the tabs.
fn modal_state(t: &TestApp) -> String {
    let tab = t.app.tabs().active();
    let s = format!(
        "{:?}\n{:?}\n{:?}\n{:?}\n{}\n{}\n{:?}",
        t.app.modal(),
        t.app.status_message(),
        t.app.focus(),
        t.app.visibility(),
        t.app.tabs().len(),
        tab.buffer.text(),
        tab.is_busy(),
    );
    s.replace(&*t.tmp.path().to_string_lossy(), "<tmp>")
}

/// For every button of the dialog `open` shows (and its close mark),
/// checks that a click gives the same `Control` and the same state as its
/// key on an app opened the same way. `open` gets a name unique to each
/// app (for fake servers). Returns the `Control` of each button's click.
fn click_is_key(name: &str, open: impl Fn(&str) -> TestApp) -> Vec<Control> {
    let probe = open(&format!("{name}_probe"));
    assert!(probe.app.modal().is_some(), "{name}: no dialog");
    let buttons = probe.app.modal_buttons();
    assert!(!buttons.is_empty(), "{name}: no buttons");
    drop(probe);
    // The close mark is `Esc`.
    let esc = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
    let targets: Vec<(Target, KeyEvent)> = buttons
        .iter()
        .enumerate()
        .map(|(i, b)| (Target::ModalButton(i), b.key))
        .chain(std::iter::once((Target::ModalClose, esc)))
        .collect();
    let mut controls = Vec::new();
    for (n, (target, key)) in targets.into_iter().enumerate() {
        let mut by_key = open(&format!("{name}_k{n}"));
        by_key.screen();
        let want = by_key.key(key.code, key.modifiers);
        let mut by_click = open(&format!("{name}_c{n}"));
        by_click.screen();
        let r = by_click
            .app
            .hits()
            .rect_of(target)
            .unwrap_or_else(|| panic!("{name}: {target:?} not on screen"));
        let got = click_control(&mut by_click, r.x, r.y);
        assert_eq!(got, want, "{name}: {target:?} ({key:?})");
        assert_eq!(
            modal_state(&by_click),
            modal_state(&by_key),
            "{name}: {target:?} ({key:?})"
        );
        controls.push(got);
    }
    controls
}

/// A dirty file (consoles are kept by the session) and `Ctrl+Q`.
fn quit_dialog(_: &str) -> TestApp {
    let mut t = TestApp::with_buttons();
    t.key(KeyCode::Left, KeyModifiers::ALT);
    t.plain(KeyCode::Enter);
    t.plain(KeyCode::Char('x'));
    t.key(KeyCode::Char('q'), KeyModifiers::CONTROL);
    assert!(matches!(t.app.modal(), Some(Modal::Confirm { .. })));
    t
}

#[test]
fn quit_dialog_confirm_click_quits() {
    let controls = click_is_key("quit", quit_dialog);
    assert_eq!(controls[0], Control::Quit);
}

#[test]
fn palette_run_click_quits() {
    let controls = click_is_key("palette", |_| {
        let mut t = TestApp::with_buttons();
        t.key(KeyCode::Char('p'), KeyModifiers::CONTROL);
        t.type_str(tr(Msg::KeyQuit));
        assert!(matches!(t.app.modal(), Some(Modal::Palette(_))));
        t
    });
    assert_eq!(controls[0], Control::Quit);
}

#[test]
fn delete_connection_click_is_key() {
    click_is_key("delete_connection", |_| {
        let mut t = TestApp::with_buttons();
        open_delete_connection(&mut t);
        t
    });
}

#[test]
fn copy_as_and_export_clicks_are_keys() {
    click_is_key("copy_as", |_| {
        let mut t = TestApp::with_buttons();
        run_query(&mut t, "select name from customers");
        t.key(KeyCode::Down, KeyModifiers::ALT);
        let action = Action::CopyAs;
        let r = panel_hit(&mut t, action, Focus::Bottom).expect("copy as");
        t.click(r.x, r.y);
        assert!(matches!(t.app.modal(), Some(Modal::CopyAs(_))));
        t
    });
    click_is_key("export", |_| {
        let mut t = TestApp::with_buttons();
        open_export(&mut t);
        export_to_tmp(&mut t);
        t
    });
}

#[test]
fn confirm_analyze_click_is_key() {
    click_is_key("buttons_confirm_analyze", |name| {
        let mut t = fake_pg_app(name);
        t.type_str("delete from t");
        t.key(KeyCode::Char('e'), KeyModifiers::ALT);
        assert!(matches!(t.app.modal(), Some(Modal::ConfirmAnalyze { .. })));
        t
    });
}

#[test]
fn password_click_is_key() {
    click_is_key("buttons_password", |name| {
        let host = format!("fake://{name}");
        register_fake(
            DriverKind::Postgres,
            FakeBehaviour::new(&host).password("ok"),
        );
        let toml = format!(
            "[[connection]]\nid = \"f1\"\nname = \"fake\"\nkind = \"postgres\"\n\
             host = \"{host}\"\nport = 5432\nuser = \"u\"\ndatabase = \"app\"\n"
        );
        let mut t = TestApp::with_toml_and_settings(&toml, |s| s.buttons = true);
        t.plain(KeyCode::F(6));
        t.plain(KeyCode::Enter);
        t.plain(KeyCode::Enter);
        t.type_str("select 1");
        t.plain(KeyCode::F(5));
        t.pump_until("the password dialog", TIMEOUT, |a| {
            matches!(a.modal(), Some(Modal::Password { .. }))
        });
        t.type_str("ok");
        t
    });
}

#[test]
fn ai_confirm_click_is_key() {
    click_is_key("buttons_ai_confirm", |name| {
        let delete = "delete from pedidos";
        let host = format!("fake://{name}");
        register_fake(
            DriverKind::Postgres,
            FakeBehaviour::new(&host).respond(delete, FakeExec::Affected(3)),
        );
        let toml = format!(
            "[[connection]]\nid = \"f1\"\nname = \"fake\"\nkind = \"postgres\"\n\
             host = \"{host}\"\nport = 5432\nuser = \"u\"\ndatabase = \"app\"\n\
             password = \"none\"\nai_notice_accepted = true\nproduction = true\n"
        );
        let mut t = TestApp::with_toml_and_settings(&toml, |s| s.buttons = true);
        let fake = FakeProvider::new(vec![
            FakeStep::Reply(call("c1", "run_sql", json!({ "sql": delete }))),
            FakeStep::Reply(text("apagado")),
        ]);
        t.app.set_provider_factory(Arc::new(FakeFactory(fake)));
        t.app.set_ai_env_key(Some("test-key".into()));
        t.plain(KeyCode::F(6));
        t.plain(KeyCode::Enter);
        t.plain(KeyCode::Enter);
        t.key(KeyCode::Char('5'), KeyModifiers::ALT);
        t.key(KeyCode::Char('l'), KeyModifiers::CONTROL);
        t.type_str("apague tudo");
        t.plain(KeyCode::Enter);
        t.pump_until("the question", TIMEOUT, |a| {
            matches!(a.modal(), Some(Modal::AiConfirm { .. }))
        });
        t
    });
}

// ---- Final review: a double click is one click ----

#[test]
fn double_click_on_run_runs_once() {
    let mut t = TestApp::with_buttons();
    t.pick_connection();
    t.type_str("select 1");
    t.screen();
    let r = editor_hit(&t, Action::Run).expect("run on the editor");
    t.double_click(r.x, r.y);
    t.pump_until("the result", TIMEOUT, |a| {
        TestApp::result_rows(a) == 1 && !a.tabs().active().is_busy()
    });
    t.pump_until("the history", TIMEOUT, |a| !a.output().entries.is_empty());
    t.pump_for(std::time::Duration::from_millis(200));
    assert_eq!(t.app.output().entries.len(), 1, "{:?}", t.app.output());
}

#[test]
fn double_click_on_a_dialog_button_does_not_fall_through() {
    let mut t = TestApp::with_buttons();
    t.pick_connection();
    t.type_str("select 1");
    let cursor = t.app.tabs().active().buffer.cursor();
    // The delete-file question over the Files panel.
    t.key(KeyCode::Left, KeyModifiers::ALT);
    t.plain(KeyCode::Char('d'));
    assert!(matches!(t.app.modal(), Some(Modal::Confirm { .. })));
    t.screen();
    // Near the end of [Confirmar Enter], over the editor's text (checked
    // below, once the dialog is gone).
    let r = t
        .app
        .hits()
        .rect_of(Target::ModalButton(0))
        .expect("the confirm button");
    let (x, y) = (r.right() - 2, r.y);
    let ev = |kind| MouseEvent {
        kind,
        column: x,
        row: y,
        modifiers: KeyModifiers::NONE,
    };
    // First click: confirms and closes the dialog.
    t.mouse_wait(1000);
    t.mouse(ev(MouseEventKind::Down(MouseButton::Left)));
    t.mouse_wait(20);
    t.mouse(ev(MouseEventKind::Up(MouseButton::Left)));
    assert!(t.app.modal().is_none());
    let focus = t.app.focus();
    assert_ne!(focus, Focus::Editor);
    // The screen is drawn again, with the editor's text under the pointer.
    t.screen();
    assert_eq!(t.app.hits().at(x, y), Some(Target::EditorText));
    // Second press of the double click: swallowed.
    t.mouse_wait(100);
    t.mouse(ev(MouseEventKind::Down(MouseButton::Left)));
    t.mouse_wait(20);
    t.mouse(ev(MouseEventKind::Up(MouseButton::Left)));
    assert_eq!(t.app.focus(), focus);
    assert_eq!(t.app.tabs().active().buffer.cursor(), cursor);
}

// ---- Final review: the status message keeps its room ----

/// A failed run on the fixture, which leaves its long error on the status
/// line.
fn long_status_message(mut t: TestApp) -> TestApp {
    t.pick_connection();
    t.type_str("select * from a_table_whose_name_is_long_enough");
    t.plain(KeyCode::F(5));
    t.pump_until("the error", TIMEOUT, |a| {
        a.status_message()
            .is_some_and(|(_, l)| l == MessageLevel::Error)
    });
    t
}

#[test]
fn status_message_keeps_its_room_80x24() {
    let mut off = long_status_message(TestApp::new());
    let mut on = long_status_message(TestApp::with_buttons());
    let (msg, _) = on.app.status_message().expect("a message");
    let msg = msg.to_string();
    assert!(msg.chars().count() > 40, "{msg}");
    let off_line = off.screen_sized(80, 24).lines().last().unwrap().to_string();
    let on_line = on.screen_sized(80, 24).lines().last().unwrap().to_string();
    // The whole message, as without buttons.
    assert!(off_line.contains(&msg), "{off_line}");
    assert!(on_line.contains(&msg), "on:  {on_line}\noff: {off_line}");
    // Every icon stays, at the end.
    assert!(on_line.ends_with("▤ ⛁ ▦ ▭ ✦  ⤢  ≡ ? "), "{on_line}");
}

// ---- Final review: controls that can act are not dim ----

/// The foreground color of the cell at `(x, y)` of the 120x40 screen.
fn fg_at(t: &mut TestApp, x: u16, y: u16) -> ratatui::style::Color {
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 40)).unwrap();
    term.draw(|f| t.app.draw(f)).unwrap();
    term.backend().buffer()[(x, y)].fg
}

#[test]
fn clickable_marks_use_the_button_color() {
    let theme = databasetui::ui::Theme::default();
    let mut t = TestApp::with_buttons();
    // "Escolher conexão" in the editor's header is dim, as a hint.
    let (x, y) = t.find_on_screen(tr(Msg::BtnChooseConnection));
    assert_eq!(fg_at(&mut t, x, y), theme.dim);
    // A tab's `×`.
    let (x, y) = t.find_on_screen("×");
    assert_eq!(y, 0);
    assert_eq!(fg_at(&mut t, x, y), theme.text);
    // A dialog's `×`.
    t.plain(KeyCode::F(12));
    t.screen();
    let r = t
        .app
        .hits()
        .rect_of(Target::ModalClose)
        .expect("close mark");
    assert_eq!(fg_at(&mut t, r.x, r.y), theme.text);
}
