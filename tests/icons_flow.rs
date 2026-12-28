//! Flows of the icon bars: where they sit on the top borders, what each
//! panel shows, the narrow dock's name and the clean bottom borders.

mod common;

use crossterm::event::{KeyCode, KeyModifiers};
use databasetui::ai::testing::{text, FakeFactory, FakeProvider, FakeStep};
use databasetui::app::keys::Action;
use databasetui::app::layout::{BottomTab, Focus};
use databasetui::db::testing::{register_fake, FakeBehaviour, FakeConnect, FakeExec};
use databasetui::db::types::DriverKind;
use databasetui::db::types::Value;
use databasetui::i18n::{tr, trf, Msg};
use databasetui::ui::button_bar::ButtonId;
use databasetui::ui::hit::Target;
use databasetui::ui::modal::Modal;
use databasetui::ui::tabs_bar::SPINNER;
use databasetui::ui::Theme;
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
    assert!(
        dbs.contains("+ ❯ ✎ ✗ ↻ ⌕ ╮") || dbs.contains("+ ❯ ✎ ✗ ↻ ╮"),
        "{dbs}"
    );
}

#[test]
fn result_border_starts_with_grouped_icons_and_no_title() {
    let mut t = TestApp::with_buttons();
    run_query(&mut t, "select name from customers");
    let top = dock_top(&mut t);
    assert!(top.starts_with("╭ ¶ ⧉ ⎘  ⌕  ⊡ ⬚  ⤓ ─"), "{top}");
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
    fake_pg_app_with(name, |b| b)
}

/// [`fake_pg_app`] with the fake server set up by `tweak`.
fn fake_pg_app_with(name: &str, tweak: impl FnOnce(FakeBehaviour) -> FakeBehaviour) -> TestApp {
    let host = format!("fake://{name}");
    register_fake(DriverKind::Postgres, tweak(FakeBehaviour::new(&host)));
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
    assert!(top.starts_with("╭ ➤ ■  ✚ ◐  ❖ ⚿ ─"), "{top}");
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
            let border: String = rest[i..]
                .chars()
                .skip(1)
                .take_while(|c| *c != '╯')
                .collect();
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
        t.app
            .hits()
            .find(x, y, |t| matches!(t, Target::Button { .. })),
        Some(Target::Button {
            id: ButtonId::Action(Action::ExportResult),
            panel: Some(Focus::Bottom),
        })
    );
}

// ---- Hover and tooltip (Task 4) ----

/// The first cell (scanning the 120x40 screen row by row) whose tip is
/// named `name`.
fn tip_cell(t: &mut TestApp, name: &str) -> (u16, u16) {
    t.screen();
    for y in 0..40 {
        for x in 0..120 {
            if t.app
                .hits()
                .tip_at(x, y)
                .is_some_and(|(_, tip)| tip.name == name)
            {
                return (x, y);
            }
        }
    }
    panic!("no tip named {name:?}");
}

/// The 120x40 frame as a buffer (colors included).
fn frame(t: &mut TestApp) -> ratatui::buffer::Buffer {
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 40)).unwrap();
    term.draw(|f| t.app.draw(f)).unwrap();
    term.backend().buffer().clone()
}

/// An app with a result on screen and the mouse clock started.
fn hover_app() -> TestApp {
    let mut t = TestApp::with_buttons();
    run_query(&mut t, "select name from customers");
    t.mouse_wait(0);
    t
}

/// Rests the pointer on `(x, y)` past the tooltip's delay.
fn rest_on(t: &mut TestApp, x: u16, y: u16) {
    t.app.pointer_moved(x, y);
    t.mouse_wait(300);
    let now = t.app.mouse_clock().expect("the mouse clock");
    t.app.poll_timers(now);
}

/// Whether the tooltip of Export (named `name`) is on screen: its icon and
/// name on the box's first line.
fn tooltip_shown(t: &mut TestApp, name: &str) -> bool {
    t.screen()
        .lines()
        .any(|l| l.contains(&format!("│ ⤓ {name}")))
}

#[test]
fn moving_within_a_button_needs_no_redraw() {
    let mut t = hover_app();
    let (x, y) = tip_cell(&mut t, tr(Msg::BtnExport));
    assert!(t.app.pointer_moved(x, y));
    assert!(!t.app.pointer_moved(x, y));
}

#[test]
fn entering_and_leaving_buttons_redraws_once_each() {
    let mut t = hover_app();
    let (x, y) = tip_cell(&mut t, tr(Msg::BtnExport));
    // Somewhere with no button: nothing to redraw.
    assert!(!t.app.pointer_moved(60, 20));
    assert!(!t.app.pointer_moved(61, 20));
    assert!(t.app.pointer_moved(x, y));
    // The hovered icon is drawn inverted.
    let buf = frame(&mut t);
    assert_eq!(buf[(x, y)].bg, t.app.theme().accent);
    assert!(t.app.pointer_moved(60, 20));
    assert!(!t.app.pointer_moved(62, 20));
    let buf = frame(&mut t);
    assert_ne!(buf[(x, y)].bg, t.app.theme().accent);
}

#[test]
fn tooltip_appears_after_delay_and_hides_on_key_click_scroll() {
    let mut t = hover_app();
    let name = tr(Msg::BtnExport);
    let (x, y) = tip_cell(&mut t, name);
    t.app.pointer_moved(x, y);
    // Before the delay: no box, and a wake-up is asked for.
    assert!(t.app.next_wakeup().is_some());
    t.mouse_wait(200);
    let now = t.app.mouse_clock().unwrap();
    t.app.poll_timers(now);
    assert!(!tooltip_shown(&mut t, name));
    t.mouse_wait(100);
    let now = t.app.mouse_clock().unwrap();
    t.app.poll_timers(now);
    assert!(tooltip_shown(&mut t, name), "{}", t.screen());
    // Its key is on the box's first line.
    let key = t.app.hits().tip_at(x, y).unwrap().1.key.clone().unwrap();
    let screen = t.screen();
    let line = screen
        .lines()
        .find(|l| l.contains(&format!(" {name} ")) && l.contains('│'))
        .unwrap();
    assert!(line.contains(&key), "{line}");
    // A key hides it.
    t.key(KeyCode::Char('l'), KeyModifiers::NONE);
    assert!(!tooltip_shown(&mut t, name));
    // A click elsewhere.
    rest_on(&mut t, x, y);
    assert!(tooltip_shown(&mut t, name));
    t.click(60, 20);
    assert!(!tooltip_shown(&mut t, name));
    // The wheel.
    rest_on(&mut t, x, y);
    assert!(tooltip_shown(&mut t, name));
    t.wheel(60, 20, false);
    assert!(!tooltip_shown(&mut t, name));
}

#[test]
fn tooltip_hidden_under_modal() {
    let mut t = hover_app();
    let name = tr(Msg::BtnExport);
    let (x, y) = tip_cell(&mut t, name);
    rest_on(&mut t, x, y);
    assert!(tooltip_shown(&mut t, name));
    t.key(KeyCode::Char('p'), KeyModifiers::CONTROL);
    assert!(t.app.modal().is_some());
    assert!(!tooltip_shown(&mut t, name));
    // Under a dialog the pointer hovers nothing.
    assert!(!t.app.pointer_moved(x, y));
    t.mouse_wait(300);
    let now = t.app.mouse_clock().unwrap();
    t.app.poll_timers(now);
    assert!(!tooltip_shown(&mut t, name));
}

#[test]
fn resize_hides_tooltip() {
    let mut t = hover_app();
    let name = tr(Msg::BtnExport);
    let (x, y) = tip_cell(&mut t, name);
    rest_on(&mut t, x, y);
    assert!(tooltip_shown(&mut t, name));
    t.send(databasetui::app::event::AppEvent::Input(
        crossterm::event::Event::Resize(120, 40),
    ));
    assert!(!tooltip_shown(&mut t, name));
}

fn keys_app(toml: &str) -> TestApp {
    TestApp::with_settings(|s| {
        s.buttons = true;
        let table: toml::Table = toml.parse().unwrap();
        s.keys = databasetui::config::keys::KeySettings::from_value(&table["keys"]);
    })
}

#[test]
fn tooltip_shows_remapped_key_and_none() {
    let run = tr(Msg::BtnRun);
    let mut t = keys_app("[keys]\nrun = \"F10\"");
    t.mouse_wait(0);
    let (x, y) = tip_cell(&mut t, run);
    rest_on(&mut t, x, y);
    let screen = t.screen();
    let line = screen
        .lines()
        .find(|l| l.contains(&format!("▶ {run} ")))
        .unwrap_or_else(|| panic!("{screen}"));
    assert!(line.contains("F10"), "{line}");
    let mut t = keys_app("[keys]\nrun = []");
    t.mouse_wait(0);
    let (x, y) = tip_cell(&mut t, run);
    rest_on(&mut t, x, y);
    let screen = t.screen();
    let line = screen
        .lines()
        .find(|l| l.contains(&format!("▶ {run} ")))
        .unwrap_or_else(|| panic!("{screen}"));
    // The name, then blanks to the border.
    let after = line.split(&format!("▶ {run}")).nth(1).unwrap();
    let inside: String = after.chars().take_while(|c| *c != '│').collect();
    assert!(inside.trim().is_empty(), "{line}");
}

#[test]
fn disabled_button_shows_dim_tooltip() {
    let mut t = TestApp::with_buttons();
    t.pick_connection();
    t.mouse_wait(0);
    // Stop is disabled while nothing runs.
    let stop = tr(Msg::BtnStop);
    let (x, y) = tip_cell(&mut t, stop);
    assert!(!t.app.hits().tip_at(x, y).unwrap().1.enabled);
    rest_on(&mut t, x, y);
    let buf = frame(&mut t);
    let screen = t.screen();
    let (ty, line) = screen
        .lines()
        .enumerate()
        .find(|(_, l)| l.contains(&format!("■ {stop}")))
        .unwrap_or_else(|| panic!("{screen}"));
    let byte = line.find(&format!("■ {stop}")).unwrap();
    let tx = u16::try_from(line[..byte].chars().count()).unwrap() + 2;
    let ty = u16::try_from(ty).unwrap();
    assert_eq!(buf[(tx, ty)].fg, t.app.theme().dim);
}

#[test]
fn toggle_buttons_flips_pointer_motion() {
    let mut t = TestApp::with_buttons();
    assert!(t.app.wants_pointer_motion());
    t.key(KeyCode::Char('p'), KeyModifiers::CONTROL);
    t.type_str(tr(Msg::KeyToggleButtons));
    t.plain(KeyCode::Enter);
    assert!(!t.app.wants_pointer_motion());
    let t = TestApp::new();
    assert!(!t.app.wants_pointer_motion());
}

// ---- Editor header and tabs (Task 5) ----

/// The editor's top border on the 120x40 screen.
fn editor_top(t: &mut TestApp) -> String {
    let r = databasetui::app::layout::compute(
        ratatui::layout::Rect::new(0, 0, 120, 40),
        t.app.visibility(),
        t.app.panel_sizes(),
    );
    let screen = t.screen();
    screen
        .lines()
        .nth(usize::from(r.editor.y))
        .unwrap()
        .chars()
        .skip(usize::from(r.editor.x))
        .collect()
}

#[test]
fn editor_header_engine_name_tx_then_buttons() {
    let mut t = fake_pg_app("icons_editor_header");
    t.key(KeyCode::Char('p'), KeyModifiers::CONTROL);
    t.type_str(tr(Msg::KeyToggleTxMode));
    t.plain(KeyCode::Enter);
    let top = editor_top(&mut t);
    assert!(top.starts_with("╭ 🐘"), "{top}");
    // No database chosen yet: the name alone, as the old header showed.
    assert!(top.contains(" fake MANUAL ─ ▶ ■  ◇ ◆ ≡  ✓ ↺  ⌕ ─"), "{top}");
    assert!(!top.contains('['), "{top}");
}

#[test]
fn editor_header_without_connection_is_dim_choose_connection() {
    let mut t = TestApp::with_buttons();
    let choose = tr(Msg::BtnChooseConnection);
    let top = editor_top(&mut t);
    assert!(top.starts_with(&format!("╭ {choose} ─ ▶")), "{top}");
    let (x, y) = t.find_on_screen(choose);
    let buf = frame(&mut t);
    assert_eq!(buf[(x, y)].fg, t.app.theme().dim);
    t.click(x, y);
    assert!(matches!(
        t.app.modal(),
        Some(Modal::ConnectionPicker { .. })
    ));
}

#[test]
fn clicking_connection_name_opens_chooser_with_tooltip_text() {
    let mut t = TestApp::with_buttons();
    t.pick_connection();
    let (x, y) = t.find_on_screen("fixture ─");
    let (_, tip) = t.app.hits().tip_at(x, y).expect("the connection's tip");
    assert!(tip.description.contains("fixture"), "{}", tip.description);
    assert!(tip.description.contains("SQLite"), "{}", tip.description);
    t.click(x, y);
    assert!(matches!(
        t.app.modal(),
        Some(Modal::ConnectionPicker { .. })
    ));
}

#[test]
fn clicking_dirty_dot_saves_active_tab() {
    let mut t = TestApp::with_buttons();
    t.open_first_and_pick();
    t.key(KeyCode::Right, KeyModifiers::ALT);
    t.type_str("x");
    assert!(t.app.tabs().active().buffer.is_dirty());
    t.screen();
    let save = Target::Button {
        id: ButtonId::Action(Action::Save),
        panel: Some(Focus::Editor),
    };
    let r = t.app.hits().rect_of(save).expect("the dirty dot");
    let (_, tip) = t.app.hits().tip_at(r.x, r.y).expect("its tip");
    assert_eq!(tip.name, tr(Msg::BtnSave));
    t.click(r.x, r.y);
    assert!(!t.app.tabs().active().buffer.is_dirty());
}

#[test]
fn tab_label_has_no_connection() {
    let mut t = TestApp::with_buttons();
    t.pick_connection();
    let tabs = t.screen().lines().next().unwrap().to_string();
    assert!(!tabs.contains("[fixture"), "{tabs}");
    assert!(tabs.contains("console-1"), "{tabs}");
}

// ---- Task 6: the status bar ----

/// The status bar's cell under the first `needle` on it.
fn status_cell(t: &mut TestApp, needle: &str) -> ratatui::buffer::Cell {
    let line = t.status_line();
    let at = line
        .find(needle)
        .unwrap_or_else(|| panic!("no {needle} in {line:?}"));
    let x = line[..at].chars().count() as u16;
    let buf = frame(t);
    buf[(x, buf.area.height - 1)].clone()
}

/// "✓ 2 rows" in the test locale.
fn ok_rows(n: usize) -> String {
    format!("✓ {}", trf(Msg::ResultTitle, &[("n", &n), ("more", &"")]))
}

#[test]
fn status_left_priority() {
    let mut t = fake_pg_app_with("icons_status_priority", |b| {
        b.respond(
            "select 1",
            FakeExec::Rows {
                columns: vec!["a".into()],
                rows: vec![vec![Value::Int(1)]],
            },
        )
        .respond("select 2", FakeExec::UntilCancelled)
    });
    // Nothing ran yet: the hint.
    let s = t.status_line();
    assert!(s.contains(tr(Msg::KeyRun)), "{s}");
    // A run: its summary.
    t.type_str("select 1");
    t.plain(KeyCode::F(5));
    t.pump_until("the result", TIMEOUT, |a| {
        a.tabs().active().running.is_none() && TestApp::result_rows(a) == 1
    });
    let s = t.status_line();
    assert!(s.contains(&format!("{} · ", ok_rows(1))), "{s}");
    assert!(!s.contains(tr(Msg::KeyRun)), "{s}");
    // Running beats the summary: the spinner, the time.
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.type_str("select 2");
    t.plain(KeyCode::F(5));
    t.pump_until("the run", TIMEOUT, |a| a.tabs().active().running.is_some());
    let s = t.status_line();
    assert!(
        s.contains(&format!("{} 0 s", tr(Msg::ResultRunning))),
        "{s}"
    );
    assert!(SPINNER.iter().any(|g| s.contains(&format!("{g} "))), "{s}");
    assert!(!s.contains('✓'), "{s}");
    // A message beats running.
    t.plain(KeyCode::F(7));
    let (msg, _) = t.app.status_message().expect("a message");
    let msg = msg.to_string();
    let s = t.status_line();
    assert!(s.contains(&msg), "{s}");
    assert!(!s.contains(tr(Msg::ResultRunning)), "{s}");
    t.plain(KeyCode::F(9));
    t.pump_until("the stop", TIMEOUT, |a| a.tabs().active().running.is_none());
}

#[test]
fn connecting_shows_in_the_warning_color() {
    let mut t = fake_pg_app_with("icons_status_connecting", |b| b.connect(FakeConnect::Hang));
    t.type_str("select 1");
    t.plain(KeyCode::F(5));
    t.pump_until("the attempt", TIMEOUT, |a| a.tabs().active().connecting);
    let want = trf(Msg::ConnectingHint, &[("key", &"F9")]);
    let s = t.status_line();
    assert!(s.contains(&want), "{s}");
    let cell = status_cell(&mut t, &want);
    assert_eq!(cell.fg, t.app.theme().warning);
    t.plain(KeyCode::F(9));
}

#[test]
fn vim_badge_comes_first() {
    let mut t = TestApp::vim_with_buttons();
    let s = t.status_line();
    assert!(s.starts_with(&format!(" {} ", tr(Msg::VimNormal))), "{s}");
}

#[test]
fn summary_survives_a_key_message_does_not() {
    let mut t = TestApp::with_buttons();
    run_query(&mut t, "select name from customers order by id;");
    t.pump_until("the end", TIMEOUT, |a| a.tabs().active().running.is_none());
    let s = t.status_line();
    assert!(s.contains(&ok_rows(2)), "{s}");
    // F7 with no transaction: a message covers the summary...
    t.plain(KeyCode::F(7));
    let s = t.status_line();
    assert!(s.contains(tr(Msg::NoTransaction)), "{s}");
    assert!(!s.contains(&ok_rows(2)), "{s}");
    // ...until the next key.
    t.plain(KeyCode::Left);
    let s = t.status_line();
    assert!(s.contains(&ok_rows(2)), "{s}");
}

#[test]
fn switching_tabs_switches_summary() {
    let mut t = TestApp::with_buttons();
    run_query(&mut t, "select name from customers order by id;");
    t.pump_until("the end", TIMEOUT, |a| a.tabs().active().running.is_none());
    t.key(KeyCode::Char('t'), KeyModifiers::CONTROL);
    let s = t.status_line();
    assert!(!s.contains('✓'), "{s}");
    assert!(s.contains(tr(Msg::KeyRun)), "{s}");
    t.key(KeyCode::PageUp, KeyModifiers::CONTROL);
    let s = t.status_line();
    assert!(s.contains(&ok_rows(2)), "{s}");
}

#[test]
fn left_side_truncates_with_ellipsis_at_80_columns() {
    let mut t = TestApp::with_buttons();
    let screen = t.screen_sized(80, 24);
    let s = screen.lines().last().unwrap();
    assert!(s.ends_with("▤ ⛁ ▦ ▭ ✦  ⤢  ≡ ? "), "{s:?}");
    let left = s.trim_end_matches("▤ ⛁ ▦ ▭ ✦  ⤢  ≡ ? ");
    assert!(left.trim_end().ends_with('…'), "{s:?}");
}

#[test]
fn hint_drops_help_and_quit_with_buttons_on() {
    let mut t = TestApp::with_buttons();
    let s = t.status_line();
    assert!(!s.contains(tr(Msg::KeyHelp)), "{s}");
    assert!(!s.contains(tr(Msg::KeyQuit)), "{s}");
    assert!(
        s.contains(&format!(" F5 / Ctrl+Enter {}", tr(Msg::KeyRun))),
        "{s}"
    );
    // The key in the text color, the name dim.
    let theme = Theme::default();
    let key = status_cell(&mut t, "F5");
    assert_eq!(key.fg, theme.text);
    let name = status_cell(&mut t, tr(Msg::KeyRun));
    assert_eq!(name.fg, theme.dim);
}

#[test]
fn buttons_off_keeps_mode_help_and_dock_name() {
    let mut t = TestApp::new();
    let s = t.status_line();
    assert!(s.contains(tr(Msg::KeyHelp)), "{s}");
    assert!(!s.contains('▤'), "{s}");
    // The AI header keeps the mode, which has no button here.
    let fake = FakeProvider::new(vec![FakeStep::Reply(text("oi"))]);
    t.app.set_provider_factory(Arc::new(FakeFactory(fake)));
    t.app.set_ai_env_key(Some("test-key".into()));
    t.pick_connection();
    t.key(KeyCode::Char('5'), KeyModifiers::ALT);
    let mode = format!("{}: ●", tr(Msg::AiModeLabel));
    let screen = t.screen();
    assert!(screen.contains(&mode), "{screen}");
}

#[test]
fn buttons_off_output_border_names_its_filter() {
    // With the buttons off no ▼ says a filter is on: the border names it.
    let mut t = TestApp::new();
    run_query(&mut t, "select name from customers");
    t.pump_until("the history", TIMEOUT, |a| !a.output().entries.is_empty());
    t.plain(KeyCode::F(4));
    let top = dock_top(&mut t);
    assert!(!top.contains(tr(Msg::OutputFilterTab)), "{top}");
    t.plain(KeyCode::Char('f'));
    let top = dock_top(&mut t);
    // Named, and the border goes on after it.
    let named = format!("╭ {} ─", tr(Msg::OutputFilterTab));
    assert!(top.starts_with(&named), "{top}");
    // With the buttons on, the ▼ says it and the border stays as it was.
    let mut t = TestApp::with_buttons();
    run_query(&mut t, "select name from customers");
    t.pump_until("the history", TIMEOUT, |a| !a.output().entries.is_empty());
    t.plain(KeyCode::F(4));
    t.plain(KeyCode::Char('f'));
    let top = dock_top(&mut t);
    assert!(!top.contains(tr(Msg::OutputFilterTab)), "{top}");
}

#[test]
fn ai_header_shows_only_provider_and_model_with_buttons() {
    let mut t = TestApp::with_buttons();
    let fake = FakeProvider::new(vec![FakeStep::Reply(text("oi"))]);
    t.app.set_provider_factory(Arc::new(FakeFactory(fake)));
    t.app.set_ai_env_key(Some("test-key".into()));
    t.pick_connection();
    t.key(KeyCode::Char('5'), KeyModifiers::ALT);
    let screen = t.screen();
    assert!(!screen.contains(tr(Msg::AiModeLabel)), "{screen}");
}

#[test]
fn status_right_icons_lit_for_shown_panels() {
    let mut t = TestApp::with_buttons();
    let theme = Theme::default();
    let s = t.status_line();
    assert!(s.ends_with("▤ ⛁ ▦ ▭ ✦  ⤢  ≡ ? "), "{s:?}");
    // Files and Result show; Output does not.
    let files = status_cell(&mut t, "▤");
    assert_eq!(files.fg, theme.accent);
    let result = status_cell(&mut t, "▦");
    assert_eq!(result.fg, theme.accent);
    let output = status_cell(&mut t, "▭");
    assert_eq!(output.fg, theme.dim);
    // Clicking Files hides it: its icon goes dim.
    let line = t.status_line();
    let x = line[..line.find('▤').unwrap()].chars().count() as u16;
    t.click(x, 39);
    assert!(!t.app.visibility().is_visible(Focus::Files));
    let files = status_cell(&mut t, "▤");
    assert_eq!(files.fg, theme.dim);
}

// ---- Task 7: tree and file icons ----

/// A buttons-on app in icon set `set`, with the fixture connection picked
/// and opened in the Databases panel down to its tables.
fn tree_app(set: databasetui::ui::icons::IconSet) -> TestApp {
    let mut t = TestApp::with_settings(|s| {
        s.buttons = true;
        s.icons = set;
    });
    t.pick_connection();
    // Databases (F2), open the connection, then its first schema.
    t.plain(KeyCode::F(2));
    t.plain(KeyCode::Right);
    t.pump_until("the schemas", TIMEOUT, |a| {
        a.db_tree_rows().iter().any(|r| r.depth == 1)
    });
    t.plain(KeyCode::Down);
    t.plain(KeyCode::Right);
    t.pump_until("the tables", TIMEOUT, |a| {
        let rows = a.db_tree_rows();
        rows.iter().any(|r| r.depth == 2) && rows.iter().all(|r| !r.loading)
    });
    t
}

#[test]
fn none_set_draws_no_emoji_anywhere() {
    use unicode_width::UnicodeWidthStr;
    let mut t = tree_app(databasetui::ui::icons::IconSet::None);
    let buf = frame(&mut t);
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            let sym = buf[(x, y)].symbol();
            assert!(sym.width() < 2, "a wide {sym:?} at ({x},{y})");
        }
    }
}

#[test]
fn tree_snapshot_emoji_nerd_none() {
    use databasetui::ui::icons::IconSet;
    for (set, tag) in [
        (IconSet::Emoji, "emoji"),
        (IconSet::Nerd, "nerd"),
        (IconSet::None, "none"),
    ] {
        let mut t = tree_app(set);
        insta::assert_snapshot!(format!("tree_icons_{tag}"), t.screen());
    }
}

#[test]
fn every_enabled_button_is_inverted_under_the_pointer() {
    let mut t = hover_app();
    // The find bar's buttons too, and the tab's ● (unsaved changes).
    t.key(KeyCode::Char('x'), KeyModifiers::NONE);
    t.key(KeyCode::Char('f'), KeyModifiers::CONTROL);
    t.screen();
    let mut rects = Vec::new();
    for y in 0..40 {
        for x in 0..120 {
            if let Some((r, tip)) = t.app.hits().tip_at(x, y) {
                if tip.enabled && !rects.iter().any(|(q, _)| *q == r) {
                    rects.push((r, tip.name.clone()));
                }
            }
        }
    }
    let names: Vec<&str> = rects.iter().map(|(_, n)| n.as_str()).collect();
    for want in [
        tr(Msg::KeyCloseTab),
        tr(Msg::KeyNewConsole),
        tr(Msg::BtnSave),
    ] {
        assert!(names.contains(&want), "{want:?} not in {names:?}");
    }
    let accent = t.app.theme().accent;
    let mut missing = Vec::new();
    for (r, name) in &rects {
        t.app.pointer_moved(r.x, r.y);
        let buf = frame(&mut t);
        if (r.x..r.right()).any(|x| buf[(x, r.y)].bg != accent) {
            missing.push(name.clone());
        }
    }
    assert!(missing.is_empty(), "not inverted: {missing:?}");
}
