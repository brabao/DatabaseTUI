//! Resizable panels in the app: the `Alt+Shift+arrows` keys, the palette's
//! reset and the sizes kept in the session.

mod common;

use common::app::TestApp;
use crossterm::event::{KeyCode, KeyModifiers};
use databasetui::app::layout::{compute, Focus, PanelSizes};
use databasetui::app::Control;
use databasetui::i18n::{tr, Msg};
use databasetui::ui::modal::Modal;

const ALT_SHIFT: KeyModifiers = KeyModifiers::ALT.union(KeyModifiers::SHIFT);

/// A test app that has drawn one 120x40 frame (so it knows its area).
fn app() -> TestApp {
    let mut t = TestApp::new();
    t.screen();
    t
}

fn rects(t: &TestApp) -> databasetui::app::layout::Rects {
    compute(
        ratatui::layout::Rect::new(0, 0, 120, 40),
        t.app.visibility(),
        t.app.panel_sizes(),
    )
}

fn resize(t: &mut TestApp, code: KeyCode) {
    assert_eq!(t.key(code, ALT_SHIFT), Control::Continue);
}

#[test]
fn resize_keys_by_focus() {
    let mut t = app();
    let editor_h = rects(&t).editor.height;
    let left_w = rects(&t).files.unwrap().width;
    let files_h = rects(&t).files.unwrap().height;
    let bottom_h = rects(&t).bottom.unwrap().height;

    // Editor: Down grows the editor (the bottom dock shrinks), Right the column.
    assert_eq!(t.app.focus(), Focus::Editor);
    resize(&mut t, KeyCode::Down);
    assert_eq!(rects(&t).editor.height, editor_h + 1);
    assert_eq!(rects(&t).bottom.unwrap().height, bottom_h - 1);
    resize(&mut t, KeyCode::Right);
    assert_eq!(rects(&t).files.unwrap().width, left_w + 2);
    resize(&mut t, KeyCode::Left);
    assert_eq!(rects(&t).files.unwrap().width, left_w);
    // Focus did not move.
    assert_eq!(t.app.focus(), Focus::Editor);

    // Files: Down grows Files.
    t.plain(KeyCode::F(1));
    assert_eq!(t.app.focus(), Focus::Files);
    resize(&mut t, KeyCode::Down);
    assert_eq!(rects(&t).files.unwrap().height, files_h + 1);
    // Databases: Up shrinks Files.
    t.plain(KeyCode::F(2));
    assert_eq!(t.app.focus(), Focus::Databases);
    resize(&mut t, KeyCode::Up);
    assert_eq!(rects(&t).files.unwrap().height, files_h);

    // Bottom: Up grows the bottom dock.
    t.plain(KeyCode::F(3));
    assert_eq!(t.app.focus(), Focus::Bottom);
    let b = rects(&t).bottom.unwrap().height;
    resize(&mut t, KeyCode::Up);
    assert_eq!(rects(&t).bottom.unwrap().height, b + 1);

    // Alt+Left still moves the focus.
    t.key(KeyCode::Left, KeyModifiers::ALT);
    assert_eq!(t.app.focus(), Focus::Databases);
    t.key(KeyCode::Right, KeyModifiers::ALT);
    assert_eq!(t.app.focus(), Focus::Editor);

    // With the column hidden, Alt+Shift+Left does nothing.
    t.plain(KeyCode::F(1));
    t.plain(KeyCode::F(1));
    t.plain(KeyCode::F(2));
    t.plain(KeyCode::F(2));
    assert!(rects(&t).files.is_none() && rects(&t).databases.is_none());
    let before = *t.app.panel_sizes();
    resize(&mut t, KeyCode::Left);
    resize(&mut t, KeyCode::Right);
    assert_eq!(*t.app.panel_sizes(), before);
}

#[test]
fn reset_layout() {
    let mut t = app();
    resize(&mut t, KeyCode::Right);
    resize(&mut t, KeyCode::Up);
    assert_ne!(*t.app.panel_sizes(), PanelSizes::default());
    t.key(KeyCode::Char('p'), KeyModifiers::CONTROL);
    assert!(matches!(t.app.modal(), Some(Modal::Palette(_))));
    t.type_str(tr(Msg::KeyResetLayout));
    t.plain(KeyCode::Enter);
    assert_eq!(*t.app.panel_sizes(), PanelSizes::default());
}

#[test]
fn sizes_survive_restart() {
    let mut t = app();
    resize(&mut t, KeyCode::Right);
    resize(&mut t, KeyCode::Right);
    resize(&mut t, KeyCode::Up);
    let sizes = *t.app.panel_sizes();
    assert_ne!(sizes, PanelSizes::default());
    let t = t.restart(|_| {});
    assert_eq!(*t.app.panel_sizes(), sizes);

    // An older session file without `sizes` opens with the defaults.
    let t = t.restart(|p| {
        std::fs::write(
            p.data_dir.join("session.toml"),
            "version = 1\n\n[panels]\nfiles = true\ndatabases = true\nbottom = \"result\"\n",
        )
        .unwrap();
    });
    assert_eq!(*t.app.panel_sizes(), PanelSizes::default());
}

/// The drawn rects of the app at 80x24.
fn rects_80(t: &TestApp) -> databasetui::app::layout::Rects {
    compute(
        ratatui::layout::Rect::new(0, 0, 80, 24),
        t.app.visibility(),
        t.app.panel_sizes(),
    )
}

#[test]
fn resize_stops_at_the_limits_at_80x24() {
    let mut t = TestApp::new();
    t.screen_sized(80, 24);
    // Editor focus: the column goes down to 16 and up to leave 40.
    for _ in 0..40 {
        resize(&mut t, KeyCode::Left);
    }
    assert_eq!(rects_80(&t).files.unwrap().width, 16);
    for _ in 0..40 {
        resize(&mut t, KeyCode::Right);
    }
    assert_eq!(rects_80(&t).files.unwrap().width, 80 - 40);
    // Files focus: Up/Down stop at the minimum height of either tree.
    t.plain(KeyCode::F(1));
    for _ in 0..40 {
        resize(&mut t, KeyCode::Up);
    }
    assert_eq!(rects_80(&t).files.unwrap().height, 3);
    for _ in 0..40 {
        resize(&mut t, KeyCode::Down);
    }
    assert_eq!(rects_80(&t).databases.unwrap().height, 3);
    // Bottom focus: the dock stops at its minimum and at the editor's.
    t.plain(KeyCode::F(3));
    for _ in 0..40 {
        resize(&mut t, KeyCode::Down);
    }
    assert_eq!(rects_80(&t).bottom.unwrap().height, 5);
    for _ in 0..40 {
        resize(&mut t, KeyCode::Up);
    }
    assert_eq!(rects_80(&t).editor.height, 3);
}

#[test]
fn resize_up_down_with_databases_hidden_is_a_noop() {
    let mut t = app();
    // The first F2 focuses Databases, the second hides it.
    t.plain(KeyCode::F(2));
    t.plain(KeyCode::F(2));
    assert!(rects(&t).databases.is_none());
    t.plain(KeyCode::F(1));
    assert_eq!(t.app.focus(), Focus::Files);
    let before = *t.app.panel_sizes();
    resize(&mut t, KeyCode::Up);
    resize(&mut t, KeyCode::Down);
    assert_eq!(*t.app.panel_sizes(), before);
}
