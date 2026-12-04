//! Formatting from the editor (`Ctrl+Alt+L`, `Alt+Shift+F`): what is
//! formatted, where the cursor ends up and what the status bar says.

mod common;

use crossterm::event::{KeyCode, KeyModifiers};
use databasetui::config::settings::Settings;
use databasetui::editor::buffer::Pos;
use databasetui::format::{format, FormatOptions, KeywordCase};
use databasetui::i18n::{tr, trf, Msg};
use databasetui::sql::Dialect;

use common::app::TestApp;

const CTRL_ALT: KeyModifiers = KeyModifiers::CONTROL.union(KeyModifiers::ALT);

fn format_key(t: &mut TestApp) {
    t.key(KeyCode::Char('l'), CTRL_ALT);
}

fn text(t: &TestApp) -> String {
    t.app.tabs().active().buffer.text()
}

fn status(t: &TestApp) -> String {
    t.app
        .status_message()
        .map(|(m, _)| m.to_string())
        .unwrap_or_default()
}

/// Same as the app's defaults: 4 spaces, 120 columns, upper case.
fn default_format(src: &str) -> String {
    format(src, Dialect::Generic, &FormatOptions::default()).text
}

#[test]
fn whole_file_without_selection() {
    let mut t = TestApp::new();
    let src = "select a,b from t where a=1;\nselect 2";
    t.type_str(src);
    format_key(&mut t);
    let want = default_format(src);
    assert_ne!(want, src);
    assert_eq!(text(&t), want);
    assert!(text(&t).contains("SELECT"));
    assert_eq!(status(&t), tr(Msg::Formatted));
}

#[test]
fn alt_shift_f_formats_too() {
    let mut t = TestApp::new();
    t.type_str("select a from t");
    t.key(KeyCode::Char('F'), KeyModifiers::ALT | KeyModifiers::SHIFT);
    assert_eq!(text(&t), default_format("select a from t"));
    // Plain Alt+f is not the format key.
    let mut t = TestApp::new();
    t.type_str("select a from t");
    t.key(KeyCode::Char('f'), KeyModifiers::ALT);
    assert_eq!(text(&t), "select a from t");
}

#[test]
fn selection_extends_to_lines() {
    let mut t = TestApp::new();
    t.type_str("select 1 from t;\nselect a,b from u;\nselect 3 from v;\nselect 4 from w;");
    t.key(KeyCode::Home, KeyModifiers::CONTROL);
    t.plain(KeyCode::Down);
    for _ in 0..3 {
        t.plain(KeyCode::Right);
    }
    t.key(KeyCode::Down, KeyModifiers::SHIFT);
    format_key(&mut t);
    let out = text(&t);
    assert!(out.starts_with("select 1 from t;\n"), "{out}");
    assert!(out.ends_with("\nselect 4 from w;"), "{out}");
    // Both touched lines, whole, were formatted.
    assert!(out.contains("SELECT") && out.contains("FROM v;"), "{out}");
    assert!(
        !out.contains("select a,b") && !out.contains("select 3"),
        "{out}"
    );
    assert_eq!(status(&t), tr(Msg::Formatted));
}

#[test]
fn base_indent_of_first_line() {
    let mut t = TestApp::new();
    t.type_str("select 1;\n    select a,b from t where x=1;");
    t.key(KeyCode::Up, KeyModifiers::NONE);
    t.plain(KeyCode::Down);
    t.plain(KeyCode::Home);
    t.key(KeyCode::End, KeyModifiers::SHIFT);
    // Home may stop after the indent: select the whole line explicitly.
    format_key(&mut t);
    let out = text(&t);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines[0], "select 1;");
    assert!(lines.len() > 2, "{out}");
    for l in &lines[1..] {
        assert!(l.is_empty() || l.starts_with("    "), "{l:?} in {out}");
    }
    assert!(lines[1].starts_with("    SELECT"), "{out}");
}

#[test]
fn cursor_stays_on_token() {
    let mut t = TestApp::new();
    t.type_str("select a,b from t where x = 1");
    // Inside `where`, after "wh".
    t.key(KeyCode::Home, KeyModifiers::NONE);
    for _ in 0..("select a,b from t wh".len()) {
        t.plain(KeyCode::Right);
    }
    format_key(&mut t);
    let tab = t.app.tabs().active();
    let at = tab.buffer.char_index(tab.buffer.cursor());
    let out = tab.buffer.text();
    let word: String = out.chars().skip(at - 2).take(5).collect();
    assert_eq!(word, "WHERE", "{out:?} cursor {at}");
}

#[test]
fn messages() {
    let mut t = TestApp::new();
    t.type_str("select a,b from t");
    format_key(&mut t);
    assert_eq!(status(&t), tr(Msg::Formatted));
    format_key(&mut t);
    assert_eq!(status(&t), tr(Msg::AlreadyFormatted));

    let mut t = TestApp::new();
    t.type_str("select a,b from t;\ngrant select on t to u;");
    format_key(&mut t);
    assert_eq!(status(&t), trf(Msg::FormattedSkipped, &[("n", &1)]));
    assert!(text(&t).ends_with("grant select on t to u;"));

    let mut t = TestApp::new();
    t.type_str("grant select on t to u;");
    format_key(&mut t);
    assert_eq!(status(&t), tr(Msg::NothingToFormat));
    assert_eq!(text(&t), "grant select on t to u;");
}

#[test]
fn console_uses_config_defaults() {
    let mut t = TestApp::with_settings(|s: &mut Settings| {
        s.format.keyword_case = KeywordCase::Lower;
        s.format.max_line_length = 40;
        s.format.lines_between_statements = 2;
        s.editor.indent_size = 2;
    });
    let src = "SELECT alpha_column, beta_column, gamma_column FROM some_table;\nSELECT 1";
    t.type_str(src);
    format_key(&mut t);
    let opts = FormatOptions {
        indent: databasetui::format::Indent {
            tabs: false,
            size: 2,
            tab_width: 2,
        },
        max_line_length: Some(40),
        keyword_case: KeywordCase::Lower,
        lines_between_statements: 2,
        base_indent: String::new(),
    };
    let want = format(src, Dialect::Generic, &opts).text;
    assert_eq!(text(&t), want);
    assert!(text(&t).contains("select") && !text(&t).contains("SELECT"));
    assert!(text(&t).contains(";\n\n\nselect 1"), "{}", text(&t));
}

#[test]
fn formatting_with_a_cursor_after_the_text_keeps_it_at_the_end() {
    let mut t = TestApp::new();
    t.type_str("select a,b from t");
    format_key(&mut t);
    let tab = t.app.tabs().active();
    let end = tab.buffer.pos_at_char(tab.buffer.len_chars());
    assert_eq!(tab.buffer.cursor(), end);
    assert_ne!(end, Pos::default());
}
