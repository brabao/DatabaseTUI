//! Flows of the clickable buttons: the setting and its palette toggle.

mod common;

use crossterm::event::{KeyCode, KeyModifiers};
use databasetui::app::layout::Focus;
use databasetui::config::connections::ConnectionStore;
use databasetui::db::types::TxState;
use databasetui::i18n::{tr, Msg};
use databasetui::ui::modal::Modal;
use databasetui::ui::statusbar::MessageLevel;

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

/// The cell of `needle` on the last screen line.
fn on_status(t: &mut TestApp, needle: &str) -> (u16, u16) {
    let (x, y) = t.find_on_screen(needle);
    let last = u16::try_from(t.screen().lines().count()).unwrap() - 1;
    assert_eq!(y, last, "{needle:?} is not on the status line");
    (x, y)
}

fn files_btn() -> String {
    format!(
        "[{} {}",
        first_char(tr(Msg::FilesTitle)),
        tr(Msg::FilesTitle)
    )
}

fn first_char(s: &str) -> &str {
    &s[..s.chars().next().unwrap().len_utf8()]
}

#[test]
fn status_bar_brings_back_a_hidden_panel() {
    let mut t = TestApp::with_buttons();
    t.plain(KeyCode::F(1));
    t.plain(KeyCode::F(1));
    assert!(!t.app.visibility().files);
    let (x, y) = on_status(&mut t, &files_btn());
    t.click(x + 1, y);
    assert!(t.app.visibility().files);
    assert_eq!(t.app.focus(), Focus::Files);
}

#[test]
fn status_bar_hides_a_visible_panel() {
    let mut t = TestApp::with_buttons();
    assert_eq!(t.app.focus(), Focus::Editor);
    let label = format!(
        "[{} {}",
        first_char(tr(Msg::DbTreeTitle)),
        tr(Msg::DbTreeTitle)
    );
    let (x, y) = on_status(&mut t, &label);
    t.click(x + 1, y);
    assert!(!t.app.visibility().databases);
    assert_eq!(t.app.focus(), Focus::Editor);
}

#[test]
fn palette_and_help_buttons() {
    let mut t = TestApp::with_buttons();
    let (x, y) = on_status(&mut t, &format!("[≡ {}", tr(Msg::BtnPalette)));
    t.click(x + 1, y);
    assert!(matches!(t.app.modal(), Some(Modal::Palette(_))));
    t.plain(KeyCode::Esc);
    let (x, y) = on_status(&mut t, &format!("[? {}", tr(Msg::BtnHelp)));
    t.click(x + 1, y);
    assert!(matches!(t.app.modal(), Some(Modal::Help { .. })));
}

#[test]
fn release_elsewhere_does_nothing() {
    let mut t = TestApp::with_buttons();
    let (x, y) = on_status(&mut t, &files_btn());
    t.drag((x + 1, y), (x + 1, y - 3));
    assert!(t.app.visibility().files);
}

#[test]
fn double_click_runs_once_per_release() {
    let mut t = TestApp::with_buttons();
    let (x, y) = on_status(&mut t, &format!("[M {}", tr(Msg::BtnMax)));
    t.double_click(x + 1, y);
    assert!(!t.app.visibility().fullscreen);
}

#[test]
fn release_needs_the_same_button() {
    let mut t = TestApp::with_buttons();
    let label = format!(
        "[{} {}",
        first_char(tr(Msg::DbTreeTitle)),
        tr(Msg::DbTreeTitle)
    );
    let (fx, y) = on_status(&mut t, &files_btn());
    let (dx, _) = on_status(&mut t, &label);
    t.drag((fx + 1, y), (dx + 1, y));
    assert!(t.app.visibility().files && t.app.visibility().databases);
}

#[test]
fn buttons_off_status_bar_is_unchanged() {
    let mut t = TestApp::new();
    assert!(!status_row(&mut t).contains('['));
}

#[test]
fn vim_click_clears_a_pending_count() {
    let mut t = TestApp::vim_with_buttons();
    t.plain(KeyCode::Char('3'));
    assert!(status_row(&mut t).contains(" 3"), "{}", status_row(&mut t));
    let (x, y) = on_status(&mut t, &format!("[M {}", tr(Msg::BtnMax)));
    t.click(x + 1, y);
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
