//! Flows of the clickable buttons: the setting and its palette toggle.

mod common;

use crossterm::event::{KeyCode, KeyModifiers};
use databasetui::i18n::{tr, Msg};
use databasetui::ui::modal::Modal;
use databasetui::ui::statusbar::MessageLevel;

use common::app::TestApp;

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
