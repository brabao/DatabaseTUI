//! The mouse in the app (design §6.5): focus, the wheel, tabs, the trees,
//! the grid, Output and Plan, the dividers and the dialogs. Every flow draws
//! first (`screen`) so the app knows where things are, and clicks at the
//! coordinates it finds on that screen.

mod common;

use common::app::{TestApp, TIMEOUT};
use crossterm::event::{KeyCode, KeyModifiers, MouseEvent, MouseEventKind};
use databasetui::app::event::AppEvent;
use databasetui::app::layout::{compute, BottomTab, Focus, PanelSizes};
use databasetui::db::types::StatementKind;
use databasetui::i18n::{tr, Msg};
use databasetui::output::{HistoryEntry, RunSource, RunStatus};
use databasetui::ui::modal::Modal;
use ratatui::layout::Rect;

const CTRL: KeyModifiers = KeyModifiers::CONTROL;

/// A test app that has drawn one 120x40 frame.
fn app() -> TestApp {
    let mut t = TestApp::new();
    t.screen();
    t
}

fn rects(t: &TestApp) -> databasetui::app::layout::Rects {
    compute(
        Rect::new(0, 0, 120, 40),
        t.app.visibility(),
        t.app.panel_sizes(),
    )
}

/// The x of the last `needle` on screen line `y`.
fn last_x(t: &mut TestApp, needle: &str, y: u16) -> u16 {
    let screen = t.screen();
    let line = screen.lines().nth(usize::from(y)).unwrap();
    let byte = line
        .rfind(needle)
        .unwrap_or_else(|| panic!("{needle:?} not in {line:?}"));
    u16::try_from(line[..byte].chars().count()).unwrap()
}

fn history(i: i64, sql: &str) -> HistoryEntry {
    HistoryEntry {
        id: i,
        at: jiff::Timestamp::now(),
        connection_id: "c1".into(),
        connection_name: "fixture".into(),
        sql: sql.into(),
        kind: StatementKind::Select,
        status: RunStatus::Ok,
        rows: Some(1),
        partial: false,
        duration_ms: 3,
        error: None,
        tab_key: None,
        stmt_offset: None,
        error_pos: None,
        database: None,
        source: RunSource::User,
    }
}

/// Runs `sql` on the picked fixture connection and waits for `rows` rows.
fn run(t: &mut TestApp, sql: &str, rows: usize) {
    t.pick_connection();
    t.type_str(sql);
    t.plain(KeyCode::F(5));
    t.pump_until("the result", TIMEOUT, |a| {
        a.tabs().active().running.is_none() && TestApp::result_rows(a) == rows
    });
}

fn grid_state(t: &TestApp) -> databasetui::result::GridState {
    t.app.tabs().active().results.active().unwrap().grid
}

#[test]
fn click_focuses_panel() {
    let mut t = app();
    assert_eq!(t.app.focus(), Focus::Editor);
    t.click(5, 20);
    assert_eq!(t.app.focus(), Focus::Databases);
    t.screen();
    t.click(5, 8);
    assert_eq!(t.app.focus(), Focus::Files);
    t.screen();
    t.click(60, 30);
    assert_eq!(t.app.focus(), Focus::Bottom);
    t.screen();
    t.click(60, 10);
    assert_eq!(t.app.focus(), Focus::Editor);
}

#[test]
fn wheel_scrolls_panel_under_pointer() {
    let mut t = app();
    for i in 0..12 {
        t.send(AppEvent::History(history(i, &format!("select {i}"))));
    }
    t.plain(KeyCode::F(4));
    t.screen();
    t.click(60, 10);
    assert_eq!(t.app.focus(), Focus::Editor);
    assert_eq!(t.app.output().selected, 0);
    t.screen();
    // Over the Output: it scrolls (3 rows) and the focus stays.
    t.wheel(60, 30, false);
    assert_eq!(t.app.output().selected, 3);
    assert_eq!(t.app.focus(), Focus::Editor);
    t.wheel(60, 30, true);
    assert_eq!(t.app.output().selected, 0);
    assert_eq!(t.app.focus(), Focus::Editor);
}

/// The indexes of the tabs `console-N` the first screen line shows.
fn shown_tabs(t: &mut TestApp) -> Vec<usize> {
    let screen = t.screen();
    let line = screen.lines().next().unwrap().to_string();
    (1..=40)
        .filter(|n| {
            line.contains(&format!("console-{n} ")) || line.ends_with(&format!("console-{n}"))
        })
        .map(|n| n - 1)
        .collect()
}

#[test]
fn tabs() {
    let mut t = app();
    t.key(KeyCode::Char('t'), CTRL);
    assert_eq!(t.app.tabs().len(), 2);
    assert_eq!(t.app.tabs().active_index(), 1);
    // A click on the first tab activates it.
    let (x, y) = t.find_on_screen("console-1");
    t.click(x, y);
    assert_eq!(t.app.tabs().active_index(), 0);
    let (x, y) = t.find_on_screen("console-2");
    t.click(x, y);
    assert_eq!(t.app.tabs().active_index(), 1);
    // The middle button on an unchanged tab closes it.
    let (x, y) = t.find_on_screen("console-1");
    t.middle_click(x, y);
    assert_eq!(t.app.tabs().len(), 1);
    assert!(t.app.modal().is_none());
    // On a changed one it asks, as Ctrl+W does.
    t.type_str("x");
    t.screen();
    let (x, y) = t.find_on_screen("console-2");
    t.middle_click(x, y);
    assert_eq!(t.app.tabs().len(), 1);
    assert!(matches!(t.app.modal(), Some(Modal::Confirm { .. })));
}

#[test]
fn tabs_overflow_markers() {
    let mut t = app();
    for _ in 0..13 {
        t.key(KeyCode::Char('t'), CTRL);
    }
    assert_eq!(t.app.tabs().active_index(), 13);
    let shown = shown_tabs(&mut t);
    let (x, y) = t.find_on_screen("‹");
    let lo = *shown.first().unwrap();
    assert!(lo > 0, "{shown:?}");
    t.click(x, y);
    assert_eq!(t.app.tabs().active_index(), lo - 1);
    // Back to the first tab: the hidden ones are on the right.
    while t.app.tabs().active_index() != 0 {
        t.key(KeyCode::PageDown, CTRL);
    }
    let shown = shown_tabs(&mut t);
    let hi = *shown.last().unwrap();
    assert!(hi < 13, "{shown:?}");
    let (x, y) = t.find_on_screen("›");
    t.click(x, y);
    assert_eq!(t.app.tabs().active_index(), hi + 1);
    // The wheel over the bar changes tab too.
    t.screen();
    t.wheel(60, 0, false);
    assert_eq!(t.app.tabs().active_index(), hi + 2);
}

#[test]
fn bottom_and_result_tabs() {
    let mut t = app();
    assert_eq!(t.app.visibility().bottom, Some(BottomTab::Result));
    let x = last_x(&mut t, tr(Msg::OutputTitle), 24);
    t.click(x, 24);
    assert_eq!(t.app.visibility().bottom, Some(BottomTab::Output));
    assert_eq!(t.app.focus(), Focus::Bottom);
    t.screen();
    let x = last_x(&mut t, tr(Msg::ResultTitleEmpty), 24);
    t.click(x, 24);
    assert_eq!(t.app.visibility().bottom, Some(BottomTab::Result));
    // Two statements make two result tabs; a click on the second shows it.
    t.screen();
    t.click(60, 10);
    t.pick_connection();
    t.type_str("select 1; select 2;");
    t.key(KeyCode::Char('a'), CTRL);
    t.plain(KeyCode::F(5));
    t.pump_until("both results", TIMEOUT, |a| {
        a.tabs().active().running.is_none() && a.tabs().active().results.len() == 2
    });
    assert_eq!(t.app.tabs().active().results.active_index(), 1);
    let (x, y) = t.find_on_screen("#1");
    t.click(x, y);
    assert_eq!(t.app.tabs().active().results.active_index(), 0);
    let (x, y) = t.find_on_screen("#2");
    t.click(x, y);
    assert_eq!(t.app.tabs().active().results.active_index(), 1);
}

#[test]
fn result_tab_click_focuses_the_dock() {
    let mut t = app();
    t.click(60, 10);
    t.pick_connection();
    t.type_str("select 1; select 2;");
    t.key(KeyCode::Char('a'), CTRL);
    t.plain(KeyCode::F(5));
    t.pump_until("both results", TIMEOUT, |a| {
        a.tabs().active().running.is_none() && a.tabs().active().results.len() == 2
    });
    t.screen();
    // Focus is elsewhere; a click on the first result tab shows it and
    // moves focus to the dock.
    assert_ne!(t.app.focus(), Focus::Bottom);
    let (x, y) = t.find_on_screen("#1");
    t.click(x, y);
    assert_eq!(t.app.tabs().active().results.active_index(), 0);
    assert_eq!(t.app.focus(), Focus::Bottom);
}

fn files_app() -> TestApp {
    let mut t = TestApp::new().restart(|p| {
        std::fs::create_dir(p.workspace_dir.join("zdir")).unwrap();
        std::fs::write(p.workspace_dir.join("zdir").join("x.sql"), "select 2;\n").unwrap();
    });
    t.screen();
    t
}

#[test]
fn trees() {
    let mut t = files_app();
    // Files: a click selects.
    let (x, y) = t.find_on_screen("a.sql");
    t.click(x, y);
    assert_eq!(t.app.focus(), Focus::Files);
    let s = t.app.files().selected;
    t.screen();
    let (zx, zy) = t.find_on_screen("zdir");
    t.click(zx, zy);
    assert_ne!(t.app.files().selected, s);
    // The `▸` opens the folder.
    t.screen();
    let (mx, my) = t.find_on_screen("▸");
    assert_eq!(my, zy);
    t.click(mx, my);
    assert!(t.screen().contains("x.sql"));
    // A double click on the file opens it in a tab.
    let tabs = t.app.tabs().len();
    let (fx, fy) = t.find_on_screen("x.sql");
    t.double_click(fx, fy);
    assert_eq!(t.app.tabs().len(), tabs + 1);
    assert_eq!(t.app.tabs().active().title, "x.sql");
    // Databases: a double click expands the connection.
    t.screen();
    let (dx, dy) = t.find_on_screen("fixture");
    t.double_click(dx, dy);
    assert_eq!(t.app.focus(), Focus::Databases);
    // The engine icon sits between the marker and the name.
    assert!(t.screen().contains("▾ 🪶  fixture"));
}

#[test]
fn grid() {
    let mut t = app();
    run(&mut t, "select x, x * 2 as y from five limit 20;", 20);
    t.screen();
    // Header on y=25, rows from y=26; the columns start at x=27 and x=34.
    t.click(27, 28);
    assert_eq!(t.app.focus(), Focus::Bottom);
    let g = grid_state(&t);
    assert_eq!((g.row, g.col, g.anchor), (2, 0, None));
    t.click_with(34, 30, KeyModifiers::SHIFT);
    let g = grid_state(&t);
    assert_eq!((g.row, g.col, g.anchor), (4, 1, Some((2, 0))));
    // A drag selects the range, which `y` copies.
    t.drag((27, 26), (34, 28));
    let g = grid_state(&t);
    assert_eq!((g.row, g.col, g.anchor), (2, 1, Some((0, 0))));
    t.take_osc();
    t.plain(KeyCode::Char('y'));
    let copied = t.take_osc();
    assert!(
        copied
            .contains(&databasetui::clipboard::osc52_sequence("x\ty\n1\t2\n2\t4\n3\t6\n").unwrap()),
        "{copied:?}"
    );
    // A double click opens the value.
    t.screen();
    t.double_click(27, 27);
    assert!(matches!(t.app.modal(), Some(Modal::TextView(_))));
    t.plain(KeyCode::Esc);
    // Shift+wheel walks the columns.
    t.screen();
    t.click(27, 27);
    t.wheel_with(40, 30, false, KeyModifiers::SHIFT);
    assert_eq!(grid_state(&t).col, 1);
    t.wheel_with(40, 30, true, KeyModifiers::SHIFT);
    assert_eq!(grid_state(&t).col, 0);
    // The plain wheel walks the rows.
    t.wheel(40, 30, false);
    assert_eq!(grid_state(&t).row, 4);
}

#[test]
fn header_selects_the_column_and_the_status_bar_sums_it() {
    let mut t = app();
    run(&mut t, "select x, x * 2 as y from five limit 20;", 20);
    t.screen();
    // Header on y=25; the columns start at x=27 and x=34.
    t.click(27, 25);
    let g = grid_state(&t);
    assert_eq!((g.row, g.col, g.anchor), (0, 0, Some((19, 0))));
    let (sum, avg, min, max, count) = (
        tr(Msg::AggSum),
        tr(Msg::AggAvg),
        tr(Msg::AggMin),
        tr(Msg::AggMax),
        tr(Msg::AggCount),
    );
    let status = t.status_line();
    assert!(
        status.contains(&format!(
            "{sum} 210 · {avg} 10.5 · {min} 1 · {max} 20 · {count} 20"
        )),
        "{status:?}"
    );
    // Shift+click on the next header takes both columns.
    t.click_with(34, 25, KeyModifiers::SHIFT);
    let g = grid_state(&t);
    assert_eq!((g.row, g.col, g.anchor), (0, 1, Some((19, 0))));
    let status = t.status_line();
    assert!(status.contains(&format!("{sum} 630 ·")), "{status:?}");
    // One cell: no aggregates.
    t.click(27, 27);
    assert!(!t.status_line().contains(sum));
    // Ctrl+Space selects the cursor's column again.
    t.key(KeyCode::Char(' '), CTRL);
    assert_eq!(grid_state(&t).anchor, Some((19, 0)));
    assert!(t.status_line().contains(&format!("{sum} 210 ·")));
}

#[test]
fn a_column_of_an_unfinished_result_is_partial() {
    let mut t = app();
    // `n` has 1200 rows: the first page loads 500.
    t.pick_connection();
    t.type_str("select x from n;");
    t.plain(KeyCode::F(5));
    t.pump_until("first page", TIMEOUT, |a| TestApp::result_rows(a) >= 500);
    t.screen();
    t.click(27, 25);
    let status = t.status_line();
    assert!(
        status.contains(&format!("{} 125250 ·", tr(Msg::AggSum))),
        "{status:?}"
    );
    assert!(status.contains(tr(Msg::AggPartial)), "{status:?}");
}

#[test]
fn output_and_plan() {
    let mut t = app();
    t.pick_connection();
    t.type_str("select 1;");
    t.plain(KeyCode::Enter);
    t.type_str("select nope from customers;");
    t.key(KeyCode::Char('a'), CTRL);
    t.plain(KeyCode::F(5));
    t.pump_until("the failure", TIMEOUT, |a| {
        a.tabs().active().running.is_none()
            && a.output()
                .entries
                .iter()
                .any(|e| e.status == RunStatus::Error)
    });
    t.key(KeyCode::Char('t'), CTRL);
    t.plain(KeyCode::F(4));
    t.screen();
    let (x, y) = t.find_on_screen("select nope");
    // A click selects the entry; a double click goes to the error.
    t.click(x, y);
    assert_eq!(t.app.output().selected, 0);
    t.screen();
    t.double_click(x, y);
    assert_eq!(t.app.focus(), Focus::Editor);
    assert_eq!(t.app.tabs().active().buffer.cursor().line, 1);
    assert_eq!(t.app.tabs().len(), 2);

    // Plan: run EXPLAIN of a statement with a subquery (a node with a
    // child) in the other tab, fold with a click on the marker, scroll the
    // text.
    t.key(KeyCode::PageDown, CTRL);
    t.pick_connection();
    t.type_str("select * from customers where id in (select x from n);");
    t.plain(KeyCode::F(3));
    t.key(KeyCode::Char('e'), CTRL);
    t.pump_until("the plan", TIMEOUT, |a| {
        a.tabs().active().running.is_none()
            && a.tabs()
                .active()
                .results
                .active()
                .is_some_and(|r| r.plan.is_some())
    });
    t.screen();
    let plan = |t: &TestApp| {
        t.app
            .tabs()
            .active()
            .results
            .active()
            .unwrap()
            .plan
            .as_deref()
            .unwrap()
            .clone()
    };
    assert!(plan(&t).collapsed.is_empty());
    let (mx, my) = t.find_on_screen("▾");
    t.click(mx, my);
    assert_eq!(plan(&t).collapsed.len(), 1);
    t.screen();
    t.click(mx, my);
    assert!(plan(&t).collapsed.is_empty());
    // The raw text: the wheel scrolls it.
    t.plain(KeyCode::Char('r'));
    assert!(plan(&t).raw);
    assert_eq!(plan(&t).raw_scroll, 0);
    t.screen();
    t.wheel(60, 30, false);
    assert!(plan(&t).raw_scroll > 0);
}

#[test]
fn dividers() {
    let mut t = app();
    assert_eq!(rects(&t).files.unwrap().width, 26);
    // The left border (the editor's, at x=26): the column gets the width
    // of the pointer.
    t.drag((26, 5), (40, 5));
    assert_eq!(rects(&t).files.unwrap().width, 40);
    t.screen();
    // The bottom dock's top border.
    let h = rects(&t).bottom.unwrap().height;
    t.drag((40, 24), (40, 14));
    assert!(
        rects(&t).bottom.unwrap().height >= h + 9,
        "{:?}",
        rects(&t).bottom
    );
    // Files' bottom border.
    t.screen();
    let files = rects(&t).files.unwrap();
    let edge = files.y + files.height - 1;
    t.drag((10, edge), (10, edge - 4));
    assert!(rects(&t).files.unwrap().height < files.height);
    // A double click on each goes back to the default.
    t.screen();
    let d = rects(&t).dividers;
    let (left, bottom, files_edge) = (d.left.unwrap(), d.bottom.unwrap(), d.files.unwrap());
    t.double_click(left.x, 5);
    assert_eq!(t.app.panel_sizes().left_pct, None);
    t.screen();
    t.double_click(40, bottom.y);
    assert_eq!(
        t.app.panel_sizes().bottom_pct,
        PanelSizes::default().bottom_pct
    );
    t.screen();
    t.double_click(10, files_edge.y);
    assert_eq!(*t.app.panel_sizes(), PanelSizes::default());
}

#[test]
fn modal() {
    let mut t = app();
    t.key(KeyCode::Char('p'), CTRL);
    let Some(Modal::Palette(p)) = t.app.modal() else {
        panic!("{:?}", t.app.modal());
    };
    assert_eq!(p.selected, 0);
    t.screen();
    // The wheel scrolls the list.
    let (qx, qy) = t.find_on_screen("> ");
    t.wheel(qx + 5, qy + 2, false);
    let Some(Modal::Palette(p)) = t.app.modal() else {
        panic!()
    };
    assert_eq!(p.selected, 3);
    t.screen();
    // A click chooses without confirming.
    t.click(qx + 5, qy + 3);
    let Some(Modal::Palette(p)) = t.app.modal() else {
        panic!("{:?}", t.app.modal());
    };
    assert_eq!(p.selected, 2);
    // Outside the dialog nothing happens, nor underneath.
    let focus = t.app.focus();
    t.screen();
    t.click(5, 20);
    t.double_click(5, 20);
    t.wheel(5, 20, false);
    t.middle_click(60, 0);
    assert!(matches!(t.app.modal(), Some(Modal::Palette(_))));
    assert_eq!(t.app.focus(), focus);
    // A double click confirms, as Enter: the console is new.
    t.type_str(tr(Msg::KeyNewConsole));
    t.screen();
    let (qx, qy) = t.find_on_screen("> ");
    assert_eq!(t.app.tabs().len(), 1);
    t.double_click(qx + 5, qy + 1);
    assert!(t.app.modal().is_none());
    assert_eq!(t.app.tabs().len(), 2);
}

#[test]
fn disabled() {
    let mut t = TestApp::with_settings(|s| s.mouse = false);
    t.screen();
    t.click(5, 20);
    t.double_click(5, 20);
    t.drag((26, 5), (40, 5));
    t.wheel(60, 30, false);
    assert_eq!(t.app.focus(), Focus::Editor);
    assert_eq!(*t.app.panel_sizes(), PanelSizes::default());
}

#[test]
fn moved_is_ignored() {
    let mut t = app();
    let before = t.screen();
    t.mouse(MouseEvent {
        kind: MouseEventKind::Moved,
        column: 5,
        row: 20,
        modifiers: KeyModifiers::NONE,
    });
    assert_eq!(t.app.focus(), Focus::Editor);
    assert_eq!(t.screen(), before);
}

#[test]
fn editor_click_focuses_and_wheel_scrolls_the_view() {
    let mut t = app();
    for _ in 0..59 {
        t.plain(KeyCode::Enter);
    }
    t.screen();
    let top = t.app.tabs().active().view.top_line;
    assert_eq!(t.app.tabs().active().buffer.cursor().line, 59);
    assert!(top > 0);
    // Up: the view scrolls three lines; the cursor goes only as far as the
    // last line still on screen. (A click on the cursor's line keeps it.)
    let at = cell(&mut t, 59, 0);
    t.click(at.0, at.1);
    assert_eq!(t.app.tabs().active().buffer.cursor().line, 59);
    t.wheel(60, 10, true);
    assert_eq!(t.app.tabs().active().view.top_line, top - 3);
    let rows = rects(&t).editor.height as usize - 2;
    assert_eq!(
        t.app.tabs().active().buffer.cursor().line,
        top - 3 + rows - 1
    );
    // Down: the cursor is in view, so it stays.
    let line = t.app.tabs().active().buffer.cursor().line;
    t.wheel(60, 10, false);
    assert_eq!(t.app.tabs().active().view.top_line, top);
    assert_eq!(t.app.tabs().active().buffer.cursor().line, line);
    assert_eq!(t.app.focus(), Focus::Editor);
}

/// Sends `n` history entries, the last one with `last` as its SQL.
fn fill_output(t: &mut TestApp, n: i64, last: &str) {
    for i in 0..n - 1 {
        t.send(AppEvent::History(history(i, &format!("select {i}"))));
    }
    t.send(AppEvent::History(history(n - 1, last)));
}

#[test]
fn files_shrink_after_collapse_keeps_rows_visible() {
    let mut t = TestApp::new().restart(|p| {
        for (dir, n) in [("adir", 30), ("zdir", 3)] {
            let d = p.workspace_dir.join(dir);
            std::fs::create_dir(&d).unwrap();
            for i in 0..n {
                std::fs::write(d.join(format!("{dir}-{i:02}.sql")), "select 1;\n").unwrap();
            }
        }
    });
    t.screen();
    // Expand zdir (the second folder), then adir above it.
    let (mx, my) = t.find_on_screen("▸");
    t.click(mx, my + 1);
    t.screen();
    t.click(mx, my);
    t.screen();
    // The last row selected: the list is scrolled to its end.
    t.plain(KeyCode::End);
    t.screen();
    let files = rects(&t).files.unwrap();
    let (zx, zy) = t.find_on_screen("zdir");
    // A click on the `▾` of zdir collapses it while the list is scrolled.
    t.click(zx - 2, zy);
    let screen = t.screen();
    let rows = (files.y + 1..files.y + files.height - 1)
        .filter(|&y| {
            line_text(&screen, y).contains(".sql") || line_text(&screen, y).contains("dir")
        })
        .count();
    assert_eq!(rows, usize::from(files.height) - 2, "{screen}");
}

/// The first `select ...` entry the dock shows.
fn first_visible(screen: &str, dock: Rect) -> String {
    let l = screen.lines().nth(usize::from(dock.y) + 1).unwrap();
    let at = l.find("select").unwrap();
    l[at..]
        .split_whitespace()
        .take(2)
        .collect::<Vec<_>>()
        .join(" ")
}

/// The text of line `y` of `screen`.
fn line_text(screen: &str, y: u16) -> String {
    screen.lines().nth(usize::from(y)).unwrap().to_string()
}

#[test]
fn keyboard_scrolling_is_sticky() {
    let mut t = app();
    fill_output(&mut t, 30, "select last");
    t.plain(KeyCode::F(4));
    t.click(60, 30);
    t.screen();
    let dock = rects(&t).bottom.unwrap();
    let h = usize::from(dock.height) - 2;
    // Down past the window scrolls it at the bottom edge only.
    for _ in 0..h + 3 {
        t.plain(KeyCode::Down);
        t.screen();
    }
    let selected = t.app.output().selected;
    assert_eq!(selected, h + 3);
    let top = first_visible(&t.screen(), dock);
    // Up moves the highlight inside the window: the rows stay put.
    t.plain(KeyCode::Up);
    t.plain(KeyCode::Up);
    assert_eq!(t.app.output().selected, selected - 2);
    assert_eq!(first_visible(&t.screen(), dock), top);
    // At the top edge it scrolls.
    for _ in 0..h {
        t.plain(KeyCode::Up);
        t.screen();
    }
    assert_ne!(first_visible(&t.screen(), dock), top);
}

#[test]
fn click_in_a_scrolled_list_does_not_shift_it() {
    let mut t = app();
    fill_output(&mut t, 30, "select last");
    t.plain(KeyCode::F(4));
    t.screen();
    for _ in 0..8 {
        t.wheel(60, 30, false);
        t.screen();
    }
    let dock = rects(&t).bottom.unwrap();
    let screen = t.screen();
    let top = first_visible(&screen, dock);
    assert_ne!(top, "select last");
    let y = dock.y + 3;
    let clicked = line_text(&screen, y);
    t.click(60, y);
    let after = t.screen();
    assert_eq!(first_visible(&after, dock), top);
    let sql = t.app.output().visible()[t.app.output().selected]
        .sql
        .clone();
    assert!(clicked.contains(&sql), "{clicked:?} / {sql}");
}

#[test]
fn long_output_search_keeps_the_tab_titles() {
    let mut t = TestApp::new();
    t.screen_sized(120, 30);
    t.plain(KeyCode::F(4));
    fill_output(&mut t, 3, "select 1");
    t.plain(KeyCode::Char('/'));
    t.type_str("short");
    let screen = t.screen_sized(120, 30);
    // With room for both, the dock's tab titles are on the border.
    assert!(screen.contains("Result │"), "{screen}");
    let long =
        "a-very-long-search-text-that-fills-the-whole-border-line-of-the-dock-panel-and-more";
    t.type_str(long);
    // The search is in the panel's input line, not on the border: the
    // dock's tab titles stay.
    let screen = t.screen_sized(120, 30);
    assert!(screen.contains("Result │"), "{screen}");
    assert!(screen.contains("a-very-long-search-text"), "{screen}");
}

#[test]
fn middle_click_on_a_non_tab_and_right_click_do_nothing() {
    let mut t = app();
    t.screen();
    let tabs = t.app.tabs().len();
    let focus = t.app.focus();
    let n = t.app.output().entries.len();
    t.middle_click(60, 30);
    t.middle_click(5, 20);
    assert_eq!(t.app.tabs().len(), tabs);
    assert_eq!(t.app.focus(), focus);
    t.screen();
    t.click_button(
        crossterm::event::MouseButton::Right,
        5,
        20,
        KeyModifiers::NONE,
    );
    t.click_button(
        crossterm::event::MouseButton::Right,
        60,
        30,
        KeyModifiers::NONE,
    );
    assert_eq!(t.app.focus(), focus);
    assert_eq!(t.app.tabs().len(), tabs);
    assert_eq!(t.app.output().entries.len(), n);
}

// ---- The editor (design §6.5: both keymaps) ----

/// The screen cell of `(line, col)` in the active editor after drawing it
/// (ASCII text: one cell per char).
fn cell(t: &mut TestApp, line: usize, col: usize) -> (u16, u16) {
    t.screen();
    let r = rects(t).editor;
    let tab = t.app.tabs().active();
    // The digits, the run mark column and a space.
    let gutter = tab.buffer.line_count().to_string().len() + 2;
    let x = usize::from(r.x) + 1 + gutter + col - tab.view.left_col;
    let y = usize::from(r.y) + 1 + line - tab.view.top_line;
    (u16::try_from(x).unwrap(), u16::try_from(y).unwrap())
}

fn cursor(t: &TestApp) -> (usize, usize) {
    let c = t.app.tabs().active().buffer.cursor();
    (c.line, c.col)
}

fn editor_text(t: &TestApp) -> String {
    t.app.tabs().active().buffer.text()
}

fn vim_mode(t: &TestApp) -> databasetui::editor::vim::Mode {
    t.app.tabs().active().vim.mode()
}

fn vim_selected(t: &TestApp) -> Option<String> {
    let tab = t.app.tabs().active();
    tab.vim.selected_text(&tab.buffer)
}

/// The status bar (the screen's last line).
fn status_line(t: &mut TestApp) -> String {
    t.screen().lines().last().unwrap().to_string()
}

#[test]
fn editor_standard() {
    let mut t = app();
    t.type_str("select a_b, c\nfrom t\nwhere x");
    // A click moves the cursor and drops the selection.
    t.key(KeyCode::Home, KeyModifiers::SHIFT);
    let at = cell(&mut t, 0, 3);
    t.click(at.0, at.1);
    assert_eq!(cursor(&t), (0, 3));
    assert_eq!(t.app.tabs().active().buffer.selection(), None);
    // After the end of a line: its end.
    let at = cell(&mut t, 1, 30);
    t.click(at.0, at.1);
    assert_eq!(cursor(&t), (1, 6));
    // `Shift`+click extends.
    let at = cell(&mut t, 2, 2);
    t.click_with(at.0, at.1, KeyModifiers::SHIFT);
    let buf = &t.app.tabs().active().buffer;
    assert_eq!(buf.selected_text().as_deref(), Some("\nwh"));
    // Dragging selects from the press to the pointer.
    let (from, to) = (cell(&mut t, 0, 7), cell(&mut t, 1, 4));
    t.drag(from, to);
    let buf = &t.app.tabs().active().buffer;
    assert_eq!(buf.selected_text().as_deref(), Some("a_b, c\nfrom"));
    // A double click selects the word, a triple the line.
    let at = cell(&mut t, 0, 8);
    t.double_click(at.0, at.1);
    let buf = &t.app.tabs().active().buffer;
    assert_eq!(buf.selected_text().as_deref(), Some("a_b"));
    let at = cell(&mut t, 1, 1);
    t.triple_click(at.0, at.1);
    let buf = &t.app.tabs().active().buffer;
    assert_eq!(buf.selected_text().as_deref(), Some("from t\n"));
    // The mouse never changes the text.
    assert_eq!(editor_text(&t), "select a_b, c\nfrom t\nwhere x");
    assert_eq!(t.app.focus(), Focus::Editor);
}

#[test]
fn editor_click_from_another_panel_focuses_and_moves() {
    let mut t = app();
    t.type_str("abc\ndef");
    t.click(5, 20);
    assert_eq!(t.app.focus(), Focus::Databases);
    let at = cell(&mut t, 0, 1);
    t.click(at.0, at.1);
    assert_eq!(t.app.focus(), Focus::Editor);
    assert_eq!(cursor(&t), (0, 1));
}

#[test]
fn editor_drag_past_the_edge_scrolls_a_line_per_event() {
    let mut t = app();
    let text: Vec<String> = (0..80).map(|i| format!("line {i}")).collect();
    t.send(AppEvent::Input(crossterm::event::Event::Paste(
        text.join("\n"),
    )));
    let top = t.app.tabs().active().view.top_line;
    t.screen();
    let top = t.app.tabs().active().view.top_line.max(top);
    assert!(top > 10);
    let r = rects(&t).editor;
    let from = cell(&mut t, top + 2, 2);
    let above = (from.0, r.y);
    // Three drag events above the text: three lines up.
    t.drag_through(&[from, above, above, above]);
    assert_eq!(t.app.tabs().active().view.top_line, top - 3);
    assert_eq!(cursor(&t).0, top - 3);
    let buf = &t.app.tabs().active().buffer;
    let sel = buf.selection().unwrap();
    assert_eq!((sel.1.line, sel.1.col), (top + 2, 2));
    // The view stays there once drawn.
    t.screen();
    assert_eq!(t.app.tabs().active().view.top_line, top - 3);
    // Below the text: one line down per event.
    let top = top - 3;
    let rows = usize::from(r.height) - 2;
    let from = cell(&mut t, top + 1, 0);
    let below = (from.0, r.bottom() - 1);
    t.drag_through(&[from, below, below]);
    assert_eq!(t.app.tabs().active().view.top_line, top + 2);
    assert_eq!(cursor(&t).0, top + 2 + rows - 1);
}

#[test]
fn vim_modes() {
    use databasetui::editor::vim::Mode;
    let mut t = TestApp::vim();
    t.keys("iselect a_b, c<CR>from t<Esc>gg0");
    t.screen();
    // Normal: a click past the end goes to the last char.
    let at = cell(&mut t, 1, 30);
    t.click(at.0, at.1);
    assert_eq!((cursor(&t), vim_mode(&t)), ((1, 5), Mode::Normal));
    assert!(status_line(&mut t).contains(tr(Msg::VimNormal)));
    // Insert stays insert, the cursor after the last char.
    t.keys("i");
    let at = cell(&mut t, 0, 30);
    t.click(at.0, at.1);
    assert_eq!((cursor(&t), vim_mode(&t)), ((0, 13), Mode::Insert));
    assert!(status_line(&mut t).contains(tr(Msg::VimInsert)));
    // Typing there, then dragging: visual, the text kept, and `.` types
    // it again.
    t.keys("!");
    let (from, to) = (cell(&mut t, 0, 0), cell(&mut t, 0, 5));
    t.drag(from, to);
    assert_eq!(vim_mode(&t), Mode::Visual);
    assert_eq!(vim_selected(&t).as_deref(), Some("select"));
    assert!(status_line(&mut t).contains(tr(Msg::VimVisual)));
    assert_eq!(editor_text(&t), "select a_b, c!\nfrom t");
    t.keys("<Esc>j0.");
    assert_eq!(editor_text(&t), "select a_b, c!\n!from t");
    // Visual + click: normal.
    t.keys("vl");
    let at = cell(&mut t, 0, 2);
    t.click(at.0, at.1);
    assert_eq!((cursor(&t), vim_mode(&t)), ((0, 2), Mode::Normal));
    // A double click selects the word, a triple the line.
    let at = cell(&mut t, 0, 8);
    t.double_click(at.0, at.1);
    assert_eq!(vim_mode(&t), Mode::Visual);
    assert_eq!(vim_selected(&t).as_deref(), Some("a_b"));
    t.triple_click(at.0, at.1);
    assert_eq!(vim_mode(&t), Mode::VisualLine);
    assert!(status_line(&mut t).contains(tr(Msg::VimVisualLine)));
    // `gv` after a click selects the line again.
    let at = cell(&mut t, 1, 0);
    t.click(at.0, at.1);
    assert_eq!(vim_mode(&t), Mode::Normal);
    t.keys("gv");
    assert_eq!(vim_mode(&t), Mode::VisualLine);
    assert_eq!(vim_selected(&t).as_deref(), Some("select a_b, c!\n"));
    t.keys("<Esc>");
    // `3d` pending + a click: cancelled.
    t.keys("3d");
    assert!(status_line(&mut t).contains("3d"));
    let at = cell(&mut t, 0, 1);
    t.click(at.0, at.1);
    assert!(!status_line(&mut t).contains("3d"));
    t.keys("x");
    assert_eq!(editor_text(&t), "slect a_b, c!\n!from t");
    // `.` repeats the `x`, not the click; `u` does not undo clicks.
    let at = cell(&mut t, 1, 3);
    t.click(at.0, at.1);
    t.keys(".");
    assert_eq!(editor_text(&t), "slect a_b, c!\n!frm t");
    let at = cell(&mut t, 0, 8);
    t.click(at.0, at.1);
    t.keys("u");
    assert_eq!(editor_text(&t), "slect a_b, c!\n!from t");
    assert_eq!(cursor(&t), (1, 3));
}

#[test]
fn wheel_moves_cursor_only_when_needed() {
    for vim in [false, true] {
        let mut t = if vim { TestApp::vim() } else { app() };
        // Long and short lines in turn.
        let text: Vec<&str> = (0..60)
            .map(|i| if i % 2 == 0 { "long line text" } else { "ab" })
            .collect();
        t.send(AppEvent::Input(crossterm::event::Event::Paste(
            text.join("\n"),
        )));
        if vim {
            t.keys("gg10j6l");
        } else {
            t.key(KeyCode::Home, CTRL);
            for _ in 0..10 {
                t.plain(KeyCode::Down);
            }
            for _ in 0..6 {
                t.plain(KeyCode::Right);
            }
        }
        t.screen();
        assert_eq!(t.app.tabs().active().view.top_line, 0, "vim {vim}");
        assert_eq!(cursor(&t), (10, 6));
        let (x, y) = cell(&mut t, 5, 0);
        // The cursor in the middle stays.
        t.wheel(x, y, false);
        assert_eq!(t.app.tabs().active().view.top_line, 3);
        assert_eq!(cursor(&t), (10, 6), "vim {vim}");
        t.screen();
        assert_eq!(t.app.tabs().active().view.top_line, 3);
        // Scrolled past it: it goes to the first line on screen, a short
        // one (vim's normal mode keeps it on the last char).
        for _ in 0..3 {
            t.wheel(x, y, false);
        }
        assert_eq!(t.app.tabs().active().view.top_line, 12);
        let col = if vim { 1 } else { 2 };
        assert_eq!(cursor(&t), (12, 6), "vim {vim}");
        t.wheel(x, y, false);
        assert_eq!(cursor(&t), (15, col), "vim {vim}");
        t.screen();
        assert_eq!(t.app.tabs().active().view.top_line, 15);
        for _ in 0..5 {
            t.wheel(x, y, false);
        }
        assert_eq!(cursor(&t).0, 30);
        // Up: the last line on screen.
        let rows = usize::from(rects(&t).editor.height) - 2;
        assert!(rows < 27, "{rows}");
        for _ in 0..(rows / 3 + 1) {
            t.wheel(x, y, true);
        }
        let top = t.app.tabs().active().view.top_line;
        assert_eq!(top, 30 - 3 * (rows / 3 + 1));
        assert_eq!(cursor(&t).0, top + rows - 1, "vim {vim}");
        if vim {
            assert_eq!(vim_mode(&t), databasetui::editor::vim::Mode::Normal);
        }
        assert_eq!(t.app.focus(), Focus::Editor);
    }
}

#[test]
fn click_closes_completion_and_ends_snippet() {
    for vim in [false, true] {
        let mut t = if vim { TestApp::vim() } else { app() };
        if vim {
            t.keys("i");
        }
        t.type_str("sel");
        t.key(KeyCode::Char(' '), CTRL);
        assert!(t.app.tabs().active().completion.is_some(), "vim {vim}");
        let at = cell(&mut t, 0, 1);
        t.click(at.0, at.1);
        assert!(t.app.tabs().active().completion.is_none(), "vim {vim}");
        // A snippet: "SELECT *\nFROM table;", `table` the active placeholder.
        let at = cell(&mut t, 0, 3);
        t.click(at.0, at.1);
        t.plain(KeyCode::Tab);
        assert_eq!(editor_text(&t), "SELECT *\nFROM table;", "vim {vim}");
        assert!(t.app.tabs().active().snippet.is_some());
        // Inside the placeholder: the session goes on.
        let at = cell(&mut t, 1, 7);
        t.click(at.0, at.1);
        assert_eq!(cursor(&t), (1, 7));
        assert!(t.app.tabs().active().snippet.is_some(), "vim {vim}");
        // Outside it (still in the snippet): it ends.
        let at = cell(&mut t, 0, 7);
        t.click(at.0, at.1);
        assert!(t.app.tabs().active().snippet.is_none(), "vim {vim}");
        assert_eq!(cursor(&t), (0, 7));
        if !vim {
            assert!(!t.app.tabs().active().buffer.in_group());
        }
        if vim {
            assert_eq!(vim_mode(&t), databasetui::editor::vim::Mode::Insert);
        }
        assert_eq!(editor_text(&t), "SELECT *\nFROM table;");
    }
}

// ---- Review fixes: completion edits in `.`, the completion list, Shift+click ----

fn list(t: &TestApp) -> Option<&databasetui::editor::completion::CompletionState> {
    t.app.tabs().active().completion.as_ref()
}

fn selected_label(t: &TestApp) -> Option<String> {
    list(t)
        .and_then(|l| l.selected_item())
        .map(|i| i.label.clone())
}

#[test]
fn vim_dot_repeats_a_snippet_expanded_after_a_click() {
    use databasetui::editor::vim::Mode;
    let mut t = TestApp::vim();
    t.keys("iz;<CR>sel y<Esc>ggI");
    // Typed, then a click after the other `sel`: that insert ends there.
    t.type_str("sel");
    let at = cell(&mut t, 1, 3);
    t.click(at.0, at.1);
    // Tab expands the snippet there; the defaults kept, a click outside.
    t.plain(KeyCode::Tab);
    assert!(t.app.tabs().active().snippet.is_some());
    assert_eq!(editor_text(&t), "selz;\nSELECT *\nFROM table; y");
    let at = cell(&mut t, 0, 0);
    t.click(at.0, at.1);
    assert!(t.app.tabs().active().snippet.is_none());
    assert_eq!(vim_mode(&t), Mode::Insert);
    // `.` is the expansion, not the `sel` typed before the first click.
    t.keys("<Esc>03l.");
    assert_eq!(
        editor_text(&t),
        "SELECT *\nFROM table;z;\nSELECT *\nFROM table; y"
    );
}

#[test]
fn completion_list_takes_the_mouse() {
    use databasetui::editor::vim::Mode;
    for vim in [false, true] {
        let mut t = if vim { TestApp::vim() } else { app() };
        if vim {
            t.keys("i");
        }
        t.type_str("select 1;\n\ns");
        t.key(KeyCode::Char(' '), CTRL);
        assert_eq!(selected_label(&t).as_deref(), Some("sel"), "vim {vim}");
        let text = editor_text(&t);
        let at = cursor(&t);
        // A click on an item selects it, as the arrows would; the text,
        // the cursor and the mode stay.
        let (x, y) = t.find_on_screen("k SELECT");
        t.click(x + 4, y);
        assert_eq!(selected_label(&t).as_deref(), Some("SELECT"), "vim {vim}");
        assert_eq!((editor_text(&t), cursor(&t)), (text.clone(), at));
        // On its border: nothing.
        let (bx, by) = t.find_on_screen("8/38");
        t.click(bx - 2, by);
        assert_eq!(selected_label(&t).as_deref(), Some("SELECT"), "vim {vim}");
        assert_eq!((editor_text(&t), cursor(&t)), (text.clone(), at));
        // The wheel moves the selection, not the text.
        t.wheel(x + 4, y, false);
        assert_eq!(list(&t).map(|l| l.selected), Some(10), "vim {vim}");
        t.wheel(x + 4, y, true);
        assert_eq!(list(&t).map(|l| l.selected), Some(7), "vim {vim}");
        assert_eq!(t.app.tabs().active().view.top_line, 0);
        // A double click accepts the item.
        let (x, y) = t.find_on_screen("k SET");
        t.double_click(x + 4, y);
        assert!(list(&t).is_none(), "vim {vim}");
        // The keyword in the case typed.
        assert_eq!(editor_text(&t), "select 1;\n\nset", "vim {vim}");
        if vim {
            // Never a split of the insert: one undo step.
            assert_eq!(vim_mode(&t), Mode::Insert);
            t.keys("<Esc>u");
            assert_eq!(editor_text(&t), "");
        }
    }
}

#[test]
fn vim_shift_click_extends() {
    use databasetui::editor::vim::Mode;
    let mut t = TestApp::vim();
    t.keys("iselect a_b, c<Esc>0l");
    let at = cell(&mut t, 0, 8);
    t.click_with(at.0, at.1, KeyModifiers::SHIFT);
    assert_eq!(vim_mode(&t), Mode::Visual);
    assert_eq!(vim_selected(&t).as_deref(), Some("elect a_"));
    let at = cell(&mut t, 0, 0);
    t.click_with(at.0, at.1, KeyModifiers::SHIFT);
    assert_eq!(vim_selected(&t).as_deref(), Some("se"));
    assert_eq!(cursor(&t), (0, 0));
}

#[test]
fn vim_drag_on_the_char_pressed_keeps_the_snippet() {
    use databasetui::editor::vim::Mode;
    let mut t = TestApp::vim();
    t.keys("i");
    t.type_str("sel");
    t.plain(KeyCode::Tab);
    // `*` the active placeholder, at the end of its line.
    t.plain(KeyCode::Tab);
    assert_eq!(
        t.app.tabs().active().buffer.selected_text().as_deref(),
        Some("*")
    );
    // Pressed past the end (in the placeholder), dragged onto its char:
    // no drag yet, so the snippet goes on.
    let (from, to) = (cell(&mut t, 0, 30), cell(&mut t, 0, 7));
    t.drag(from, to);
    assert_eq!(vim_mode(&t), Mode::Insert);
    assert!(t.app.tabs().active().snippet.is_some());
}

#[test]
fn wheel_out_of_the_placeholder_ends_the_snippet() {
    for vim in [false, true] {
        let mut t = if vim { TestApp::vim() } else { app() };
        let text: Vec<String> = (0..60).map(|i| format!("line {i}")).collect();
        t.send(AppEvent::Input(crossterm::event::Event::Paste(
            text.join("\n"),
        )));
        if vim {
            t.keys("ggO");
        } else {
            t.key(KeyCode::Home, CTRL);
            t.plain(KeyCode::Enter);
            t.plain(KeyCode::Up);
        }
        t.type_str("sel");
        t.plain(KeyCode::Tab);
        assert!(t.app.tabs().active().snippet.is_some(), "vim {vim}");
        let (x, y) = cell(&mut t, 5, 0);
        t.wheel(x, y, false);
        assert_eq!(cursor(&t).0, 3, "vim {vim}");
        assert!(t.app.tabs().active().snippet.is_none(), "vim {vim}");
        if vim {
            // The insert so far ended with the snippet in it; `.` repeats
            // what is typed after the wheel.
            t.keys("Q<Esc>j0.");
            assert_eq!(t.app.tabs().active().buffer.line(3), "line 1Q");
            assert_eq!(t.app.tabs().active().buffer.line(4), "Qline 2");
        }
    }
}

#[test]
fn click_after_the_gutter_grew_lands_on_the_char() {
    for vim in [false, true] {
        let mut t = if vim { TestApp::vim() } else { app() };
        let text: Vec<String> = (0..9).map(|i| format!("line {i}")).collect();
        t.send(AppEvent::Input(crossterm::event::Event::Paste(
            text.join("\n"),
        )));
        t.screen();
        // Ten lines, not drawn yet: the gutter takes one more cell.
        t.send(AppEvent::Input(crossterm::event::Event::Paste(
            "\nline 9".into(),
        )));
        assert_eq!(t.app.tabs().active().buffer.line_count(), 10);
        let r = rects(&t).editor;
        let (x, y) = (r.x + 1 + 4 + 2, r.y + 1 + 1);
        t.click(x, y);
        assert_eq!(cursor(&t), (1, 2), "vim {vim}");
    }
}

/// The cell of the first `needle` on an 80x24 screen, drawn now.
fn find_small(t: &mut TestApp, needle: &str) -> (u16, u16) {
    let screen = t.screen_sized(80, 24);
    for (y, line) in screen.lines().enumerate() {
        if let Some(b) = line.find(needle) {
            let x = line[..b].chars().count();
            return (u16::try_from(x).unwrap(), u16::try_from(y).unwrap());
        }
    }
    panic!("{needle:?} not on\n{screen}");
}

#[test]
fn completion_click_in_a_short_list_does_not_slide_it() {
    use crossterm::event::MouseButton;
    let mut t = app();
    t.type_str("s");
    t.key(KeyCode::Char(' '), CTRL);
    // On 80x24 the list shows 9 rows; the selection past them slides the
    // rows drawn.
    for _ in 0..10 {
        t.plain(KeyCode::Down);
    }
    let (x, y) = find_small(&mut t, "+ selw");
    t.click(x + 2, y);
    assert_eq!(selected_label(&t).as_deref(), Some("selw"));
    // Drawn again, the item clicked is still under the pointer, and the
    // second press of a double click accepts it.
    assert_eq!(find_small(&mut t, "+ selw"), (x, y));
    t.mouse_wait(100);
    for kind in [
        MouseEventKind::Down(MouseButton::Left),
        MouseEventKind::Up(MouseButton::Left),
    ] {
        t.mouse(MouseEvent {
            kind,
            column: x + 2,
            row: y,
            modifiers: KeyModifiers::NONE,
        });
    }
    assert!(list(&t).is_none());
    assert!(editor_text(&t).contains("WHERE"), "{}", editor_text(&t));
}

#[test]
fn completion_double_click_in_a_clipped_popup_accepts_the_item_under_the_pointer() {
    use databasetui::editor::completion::VISIBLE_ROWS;
    let mut t = app();
    // The cursor low in the editor leaves the popup fewer rows than
    // VISIBLE_ROWS.
    for _ in 0..8 {
        t.plain(KeyCode::Enter);
    }
    t.type_str("s");
    t.key(KeyCode::Char(' '), CTRL);
    let len = list(&t).unwrap().items.len();
    assert!(len > VISIBLE_ROWS, "{len}");
    // The last item is selected (the first Up wraps to it).
    t.plain(KeyCode::Up);
    let last = selected_label(&t).unwrap();
    assert_eq!(list(&t).unwrap().selected, len - 1);
    // On 80x24 the screen clips the popup to fewer rows than VISIBLE_ROWS.
    let screen = t.screen_sized(80, 24);
    let rows = screen.lines().filter(|l| l.contains("│k ")).count();
    assert!(rows < VISIBLE_ROWS, "{rows}\n{screen}");
    let (y, line) = screen
        .lines()
        .enumerate()
        .find(|(_, l)| l.contains(&format!("k {last}")))
        .unwrap_or_else(|| panic!("{last:?} not on\n{screen}"));
    let x = line.find(&format!("k {last}")).unwrap();
    let x = u16::try_from(line[..x].chars().count()).unwrap() + 2;
    let y = u16::try_from(y).unwrap();
    // Click a row above the selected one, then press again on it.
    t.click(x, y - 1);
    let above = selected_label(&t).unwrap();
    assert_ne!(above, last);
    t.screen_sized(80, 24);
    t.double_click(x, y - 1);
    assert!(list(&t).is_none());
    // Keywords are inserted in the case typed (lower here).
    let text = editor_text(&t).to_lowercase();
    assert!(text.contains(&above.to_lowercase()), "{text}");
}
