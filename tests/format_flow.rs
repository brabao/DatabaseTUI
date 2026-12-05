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

fn vim_mode(t: &TestApp) -> databasetui::editor::vim::Mode {
    t.app.tabs().active().vim.mode()
}

fn cursor(t: &TestApp) -> Pos {
    t.app.tabs().active().buffer.cursor()
}

#[test]
fn vim_visual_lines_format_only_those_and_leave_visual() {
    use databasetui::editor::vim::Mode;
    let mut t = TestApp::vim();
    let src = "select 1 from t;\nselect a,b from u;\nselect 3 from v;\nselect 4 from w;";
    t.keys("i");
    t.type_str(src);
    t.keys("<Esc>ggjVj");
    assert_eq!(vim_mode(&t), Mode::VisualLine);
    format_key(&mut t);
    let out = text(&t);
    assert_eq!(vim_mode(&t), Mode::Normal);
    assert!(out.starts_with("select 1 from t;\n"), "{out}");
    assert!(out.ends_with("\nselect 4 from w;"), "{out}");
    assert!(
        out.contains("SELECT") && !out.contains("select a,b"),
        "{out}"
    );
    assert!(t.app.tabs().active().selected_lines().is_none());
    // The next motion moves the cursor, it does not grow a selection.
    t.keys("j");
    assert_eq!(vim_mode(&t), Mode::Normal);
    assert!(t.app.tabs().active().selected_lines().is_none());
    assert!(!t.app.tabs().active().buffer.in_group());
    // One undo step restores text and cursor.
    t.keys("u");
    assert_eq!(text(&t), src);
}

#[test]
fn vim_visual_format_undo_restores_cursor() {
    let mut t = TestApp::vim();
    t.keys("iselect a,b from t;\nselect 2<Esc>gg");
    let before = cursor(&t);
    t.keys("Vj");
    format_key(&mut t);
    t.keys("u");
    assert_eq!(text(&t), "select a,b from t;\nselect 2");
    assert_eq!(cursor(&t), before);
}

#[test]
fn vim_insert_format_leaves_insert_with_one_undo_step() {
    use databasetui::editor::vim::Mode;
    let mut t = TestApp::vim();
    t.keys("iselect a,b from t");
    assert_eq!(vim_mode(&t), Mode::Insert);
    format_key(&mut t);
    assert_eq!(vim_mode(&t), Mode::Normal);
    assert!(!t.app.tabs().active().buffer.in_group());
    assert!(text(&t).contains("SELECT"));
    // Typed text and format are two steps: first undo drops the format.
    t.keys("u");
    assert_eq!(text(&t), "select a,b from t");
    t.keys("u");
    assert_eq!(text(&t), "");
}

#[test]
fn vim_insert_format_ends_snippet() {
    let mut t = TestApp::vim();
    t.keys("isel");
    t.plain(KeyCode::Tab);
    // The built-in `sel` snippet opens a session with its fields.
    assert!(t.app.tabs().active().snippet.is_some());
    format_key(&mut t);
    assert!(t.app.tabs().active().snippet.is_none());
    assert!(!t.app.tabs().active().buffer.in_group());
}

#[test]
fn explicit_lines_are_formatted_exactly() {
    let mut t = TestApp::new();
    t.type_str("select 1 from t;\n  select a,b from u; select c from v;\nselect 4 from w;");
    t.app.format_active(Some(1..2));
    let out = text(&t);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines[0], "select 1 from t;");
    assert_eq!(*lines.last().unwrap(), "select 4 from w;");
    // Base indent of the first formatted line, both statements formatted.
    assert!(lines[1].starts_with("  SELECT"), "{out}");
    assert_eq!(out.matches("SELECT").count(), 2, "{out}");
    assert!(
        !out.contains("select a,b") && !out.contains("select c"),
        "{out}"
    );
    // A range of a single line leaves the other lines alone.
    assert_eq!(status(&t), tr(Msg::Formatted));
}

/// Lines 1..=3 sit inside the literal that opens on line 0 (line 2 is
/// blank, so `ip` stops there).
const IN_LITERAL: &str =
    "select 'first line\nselect a,b from t where x=1\n\nselect c,d from u where y=2\nend' as s;";

#[test]
fn selection_starting_inside_a_literal_is_refused() {
    let mut t = TestApp::new();
    t.type_str(IN_LITERAL);
    // Select line 1 (inside the literal).
    t.key(KeyCode::Home, KeyModifiers::CONTROL);
    t.plain(KeyCode::Down);
    t.plain(KeyCode::Home);
    t.key(KeyCode::Down, KeyModifiers::SHIFT);
    format_key(&mut t);
    assert_eq!(text(&t), IN_LITERAL);
    assert_eq!(status(&t), tr(Msg::FormatStartsInsideToken));
    // Explicit lines too.
    let mut t = TestApp::new();
    t.type_str(IN_LITERAL);
    t.app.format_active(Some(3..4));
    assert_eq!(text(&t), IN_LITERAL);
    assert_eq!(status(&t), tr(Msg::FormatStartsInsideToken));
    // A range that starts outside it keeps the literal whole (one
    // token); the whole file formats as usual.
    let mut t = TestApp::new();
    t.type_str(IN_LITERAL);
    t.app.format_active(Some(0..2));
    assert_ne!(status(&t), tr(Msg::FormatStartsInsideToken));
    assert!(text(&t).contains("'first line\nselect a,b from t where x=1\n\nselect c,d"));
    let mut t = TestApp::new();
    t.type_str(IN_LITERAL);
    format_key(&mut t);
    assert_eq!(status(&t), tr(Msg::Formatted));
    assert_eq!(text(&t), default_format(IN_LITERAL));
}

#[test]
fn vim_format_inside_a_literal_is_refused() {
    use databasetui::editor::vim::Mode;
    for keys in ["j==", "jjj=ip", "jVj="] {
        let mut t = TestApp::vim();
        t.keys("i");
        t.type_str(IN_LITERAL);
        t.keys("<Esc>gg0");
        t.keys(keys);
        assert_eq!(text(&t), IN_LITERAL, "{keys}");
        assert_eq!(status(&t), tr(Msg::FormatStartsInsideToken), "{keys}");
        assert_eq!(vim_mode(&t), Mode::Normal, "{keys}");
        assert!(!t.app.tabs().active().buffer.in_group(), "{keys}");
        // `.` refuses again.
        t.keys(".");
        assert_eq!(text(&t), IN_LITERAL, "{keys}");
        // No empty undo step: the first `u` undoes the typed text.
        t.keys("u");
        assert_eq!(text(&t), "", "{keys}");
    }
}

/// Keyword phrases change case together through the app, names keep theirs,
/// and a stray `;` stays glued.
#[test]
fn phrases_and_keyword_named_columns() {
    let mut t = TestApp::new();
    t.type_str(
        "create table t (key int, at timestamp with time zone, ok bool default true);;\n\
         select key, at at time zone 'UTC' from t lock in share mode",
    );
    format_key(&mut t);
    assert_eq!(
        text(&t),
        "CREATE TABLE t (key int, at timestamp WITH TIME ZONE, ok bool DEFAULT TRUE);;\n\n\
         SELECT key, at AT TIME ZONE 'UTC'\nFROM t LOCK IN SHARE MODE"
    );
    assert_eq!(status(&t), tr(Msg::Formatted));
}

#[test]
fn format_from_files_panel_names_tab() {
    use databasetui::app::layout::Focus;
    let mut t = TestApp::new();
    t.type_str("select a,b from t");
    t.plain(KeyCode::F(1));
    assert_eq!(t.app.focus(), Focus::Files);
    format_key(&mut t);
    assert_eq!(text(&t), default_format("select a,b from t"));
    let title = t.app.tabs().active().title.clone();
    assert_eq!(status(&t), trf(Msg::FormattedTab, &[("name", &title)]));
    assert!(status(&t).contains(&title));
}
