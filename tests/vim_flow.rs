//! End-to-end flows of the vim keymap in the `App`.

mod common;

use crossterm::event::{KeyCode, KeyModifiers};
use databasetui::app::layout::Focus;
use databasetui::config::settings::Keymap;
use databasetui::db::types::TxState;
use databasetui::editor::vim::{CursorShape, Mode};
use databasetui::i18n::{tr, trf, Msg};
use databasetui::output::RunStatus;
use databasetui::sql::safety::DestructiveReason;
use databasetui::ui::modal::Modal;

use common::app::{TestApp, TIMEOUT};

/// The active tab's vim mode.
fn mode(t: &TestApp) -> Mode {
    t.app.tabs().active().vim.mode()
}

/// The active tab's text.
fn text(t: &TestApp) -> String {
    t.app.tabs().active().buffer.text()
}

/// Runs the palette action titled `title`.
fn palette(t: &mut TestApp, title: Msg) {
    t.key(KeyCode::Char('p'), KeyModifiers::CONTROL);
    assert!(matches!(t.app.modal(), Some(Modal::Palette(_))));
    t.type_str(tr(title));
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none());
}

/// Switches the keymap as the palette's "Toggle standard/vim keymap"
/// does, for a test in vim's insert mode, where `Ctrl+P` opens the
/// completion list instead of the palette (design §6.6 of M6).
fn toggle_in_insert(t: &mut TestApp) {
    let next = match t.app.keymap() {
        Keymap::Standard => Keymap::Vim,
        Keymap::Vim => Keymap::Standard,
    };
    t.app.set_keymap(next);
}

#[test]
fn config_vim_starts_in_normal() {
    let mut t = TestApp::vim();
    assert_eq!(t.app.keymap(), Keymap::Vim);
    t.keys("xyz");
    assert_eq!(text(&t), "");
    assert_eq!(mode(&t), Mode::Normal);
    let screen = t.screen();
    assert!(screen.contains(tr(Msg::VimNormal)), "{screen}");
    // The label shows in the status bar and on the editor's top border.
    let lines: Vec<&str> = screen.lines().collect();
    assert!(lines[lines.len() - 1].contains(tr(Msg::VimNormal)));
    assert!(screen.matches(tr(Msg::VimNormal)).count() >= 2, "{screen}");
    t.keys("i");
    assert!(t.screen().contains(tr(Msg::VimInsert)));
}

#[test]
fn standard_keymap_shows_no_mode() {
    let mut t = TestApp::new();
    assert_eq!(t.app.keymap(), Keymap::Standard);
    let screen = t.screen();
    assert!(!screen.contains(tr(Msg::VimNormal)), "{screen}");
}

#[test]
fn palette_toggles_keymap() {
    let mut t = TestApp::new();
    palette(&mut t, Msg::KeyToggleKeymap);
    assert_eq!(t.app.keymap(), Keymap::Vim);
    let want = trf(Msg::KeymapNow, &[("name", &tr(Msg::KeymapVimName))]);
    assert_eq!(t.app.status_message().map(|(m, _)| m), Some(want.as_str()));
    assert_eq!(mode(&t), Mode::Normal);
    t.type_str("x");
    assert_eq!(text(&t), "");

    palette(&mut t, Msg::KeyToggleKeymap);
    assert_eq!(t.app.keymap(), Keymap::Standard);
    let want = trf(Msg::KeymapNow, &[("name", &tr(Msg::KeymapStandardName))]);
    assert_eq!(t.app.status_message().map(|(m, _)| m), Some(want.as_str()));
    t.type_str("x");
    assert_eq!(text(&t), "x");
}

#[test]
fn cursor_shape_follows_mode() {
    let mut t = TestApp::vim();
    assert_eq!(t.app.cursor_shape(), CursorShape::Block);
    t.keys("i");
    assert_eq!(t.app.cursor_shape(), CursorShape::Bar);
    t.keys("<Esc>");
    assert_eq!(t.app.cursor_shape(), CursorShape::Block);
    // Inputs take a bar: a modal, the find bar.
    t.key(KeyCode::Char('p'), KeyModifiers::CONTROL);
    assert_eq!(t.app.cursor_shape(), CursorShape::Bar);
    t.plain(KeyCode::Esc);
    t.key(KeyCode::Char('f'), KeyModifiers::CONTROL);
    assert_eq!(t.app.cursor_shape(), CursorShape::Bar);
    t.plain(KeyCode::Esc);
    assert_eq!(t.app.cursor_shape(), CursorShape::Block);
    // Focus on a panel: the terminal's own shape.
    t.plain(KeyCode::F(1));
    assert_eq!(t.app.cursor_shape(), CursorShape::Default);

    let t = TestApp::new();
    assert_eq!(t.app.cursor_shape(), CursorShape::Default);
}

#[test]
fn global_keys_work_in_insert() {
    let mut t = TestApp::vim();
    t.pick_connection();
    t.keys("iselect 1;");
    assert_eq!(mode(&t), Mode::Insert);
    t.plain(KeyCode::F(5));
    t.pump_until("result with 1", TIMEOUT, |a| {
        a.tabs()
            .active()
            .results
            .active()
            .is_some_and(|r| r.rs.row_count() == 1)
    });
    assert_eq!(mode(&t), Mode::Insert);

    // Switching tabs leaves insert mode in the tab left: its insert is one
    // undo step of its own.
    t.keys("<C-t>");
    assert_eq!(t.app.tabs().len(), 2);
    assert_eq!(mode(&t), Mode::Normal);
    assert_eq!(t.app.tabs().iter().next().unwrap().vim.mode(), Mode::Normal);
    t.keys("<C-PageUp>");
    assert_eq!(t.app.tabs().active_index(), 0);
    assert_eq!(mode(&t), Mode::Normal);
    assert!(!t.app.tabs().active().buffer.in_group());
    t.keys("A x<Esc>");
    assert_eq!(text(&t), "select 1; x");
    t.keys("u");
    assert_eq!(text(&t), "select 1;");
    t.keys("u");
    assert_eq!(text(&t), "");
}

#[test]
fn leaving_the_editor_goes_back_to_normal() {
    let mut t = TestApp::vim();
    t.keys("iab");
    assert_eq!(mode(&t), Mode::Insert);
    // A panel takes the focus: the editor leaves insert mode, as `Esc`
    // would, and the status bar no longer says INSERT.
    t.plain(KeyCode::F(1));
    assert_eq!(t.app.focus(), Focus::Files);
    assert_eq!(mode(&t), Mode::Normal);
    assert!(!t.app.tabs().active().buffer.in_group());
    let screen = t.screen();
    let last = screen.lines().last().unwrap().to_string();
    assert!(last.contains(tr(Msg::VimNormal)), "{last}");
    assert!(!screen.contains(tr(Msg::VimInsert)), "{screen}");
    // Back in the editor: still normal, and the insert is one undo step
    // that `.` repeats.
    t.key(KeyCode::Right, KeyModifiers::ALT);
    assert_eq!(t.app.focus(), Focus::Editor);
    assert_eq!(mode(&t), Mode::Normal);
    t.keys("x");
    assert_eq!(text(&t), "a");
    t.keys("u");
    assert_eq!(text(&t), "ab");
    t.keys("u");
    assert_eq!(text(&t), "");
}

#[test]
fn leaving_the_editor_keeps_a_visual_selection() {
    let mut t = TestApp::vim();
    t.keys("iabc<Esc>0vl");
    assert_eq!(mode(&t), Mode::Visual);
    // Away from the editor the selection stays (a run or the AI's editor
    // context still read it); the status bar shows the panel's mode.
    t.plain(KeyCode::F(2));
    assert_eq!(t.app.focus(), Focus::Databases);
    assert_eq!(mode(&t), Mode::Visual);
    assert_eq!(
        t.app.tabs().active().run_selection(),
        Some(("ab".to_string(), 0))
    );
    let last = t.screen().lines().last().unwrap().to_string();
    assert!(last.trim_start().starts_with(tr(Msg::VimNormal)), "{last}");
    // Back: the same visual mode and selection.
    t.key(KeyCode::Right, KeyModifiers::ALT);
    assert_eq!(t.app.focus(), Focus::Editor);
    assert_eq!(mode(&t), Mode::Visual);
    t.keys("d");
    assert_eq!(text(&t), "c");
}

#[test]
fn leaving_ends_a_counted_or_block_insert_as_esc_does() {
    let mut t = TestApp::vim();
    // A count: the text is repeated.
    t.keys("3ia");
    t.plain(KeyCode::F(1));
    assert_eq!(mode(&t), Mode::Normal);
    assert_eq!(text(&t), "aaa");
    // A block insert: copied to every line of the block, and `.` repeats
    // the whole command.
    let mut t = TestApp::vim();
    t.keys("ix<CR>y<CR>z<Esc>gg<C-v>jjI-- ");
    t.plain(KeyCode::F(1));
    assert_eq!(mode(&t), Mode::Normal);
    assert_eq!(text(&t), "-- x\n-- y\n-- z");
    t.key(KeyCode::Right, KeyModifiers::ALT);
    t.keys("u");
    assert_eq!(text(&t), "x\ny\nz");
}

#[test]
fn a_modal_keeps_insert_mode() {
    let mut t = TestApp::vim();
    t.keys("iab");
    t.plain(KeyCode::F(12));
    assert!(matches!(t.app.modal(), Some(Modal::Help { .. })));
    t.plain(KeyCode::Esc);
    assert!(t.app.modal().is_none());
    assert_eq!(mode(&t), Mode::Insert);
    t.keys("c<Esc>");
    assert_eq!(text(&t), "abc");
}

#[test]
fn standard_keymap_keeps_the_editor_as_it_was() {
    let mut t = TestApp::new();
    t.type_str("abc");
    t.key(KeyCode::Left, KeyModifiers::SHIFT);
    let before = t.app.tabs().active().buffer.selection();
    assert!(before.is_some());
    t.plain(KeyCode::F(1));
    assert_eq!(t.app.focus(), Focus::Files);
    assert_eq!(t.app.tabs().active().buffer.selection(), before);
}

#[test]
fn toggle_mid_insert_closes_group() {
    let mut t = TestApp::vim();
    t.keys("iab");
    assert_eq!(mode(&t), Mode::Insert);
    toggle_in_insert(&mut t);
    assert_eq!(t.app.keymap(), Keymap::Standard);
    assert!(!t.app.tabs().active().buffer.in_group());
    // Typing in the standard keymap is a step of its own.
    t.type_str("c");
    t.key(KeyCode::Char('z'), KeyModifiers::CONTROL);
    assert_eq!(text(&t), "ab");
    t.key(KeyCode::Char('z'), KeyModifiers::CONTROL);
    assert_eq!(text(&t), "");
}

#[test]
fn toggle_puts_every_tab_in_normal() {
    let mut t = TestApp::vim();
    t.keys("ia<C-t>ib");
    assert_eq!(t.app.tabs().len(), 2);
    toggle_in_insert(&mut t);
    palette(&mut t, Msg::KeyToggleKeymap);
    assert_eq!(t.app.keymap(), Keymap::Vim);
    for tab in t.app.tabs().iter() {
        assert_eq!(tab.vim.mode(), Mode::Normal);
        assert!(!tab.buffer.in_group());
    }
}

#[test]
fn escape_in_normal_never_leaves_the_editor() {
    let mut t = TestApp::vim();
    t.keys("<Esc><Esc><C-c>");
    assert!(t.app.modal().is_none());
    assert_eq!(mode(&t), Mode::Normal);
    assert_eq!(t.app.focus(), databasetui::app::layout::Focus::Editor);
}

#[test]
fn yank_reaches_terminal_clipboard() {
    use databasetui::clipboard::osc52_sequence;
    let mut t = TestApp::vim();
    t.keys("iselect 1<Esc>yy");
    let out = t.app.take_terminal_output();
    assert!(
        out.contains(&osc52_sequence("select 1\n").unwrap()),
        "{out:?}"
    );
}

#[test]
fn paste_text_copied_elsewhere() {
    let mut t = TestApp::vim();
    t.pick_connection();
    t.keys("iselect name from customers order by id;<Esc>");
    t.plain(KeyCode::F(5));
    t.pump_until("result loaded", TIMEOUT, |a| TestApp::result_rows(a) > 0);
    t.key(KeyCode::Down, KeyModifiers::ALT);
    assert_eq!(t.app.focus(), databasetui::app::layout::Focus::Bottom);
    // The grid copies the cell `Ana` to the clipboard.
    t.plain(KeyCode::Char('y'));
    t.key(KeyCode::Up, KeyModifiers::ALT);
    assert_eq!(t.app.focus(), databasetui::app::layout::Focus::Editor);
    // `p` reads the clipboard, not the register (which is empty).
    t.keys("G$p");
    assert!(text(&t).ends_with("Ana"), "{}", text(&t));
    assert_eq!(mode(&t), Mode::Normal);
}

#[test]
fn async_paste_after_close_is_ignored() {
    use databasetui::app::event::AppEvent;
    use databasetui::clipboard::PasteTarget;
    use databasetui::editor::vim::PasteRequest;
    let mut t = TestApp::vim();
    t.keys("iab<Esc>");
    let req = PasteRequest {
        before: false,
        count: 1,
        version: t.app.tabs().active().buffer.version(),
        visual: None,
    };
    t.send(AppEvent::ClipboardText {
        tab_id: 999,
        target: PasteTarget::Vim(req),
        text: Some("x".into()),
    });
    assert_eq!(text(&t), "ab");
    // The same request for a live tab whose text changed is dropped with a
    // message; for one that did not change, it goes in.
    let id = t.app.tabs().active().id;
    t.keys("x");
    t.send(AppEvent::ClipboardText {
        tab_id: id,
        target: PasteTarget::Vim(req),
        text: Some("x".into()),
    });
    assert_eq!(text(&t), "a");
    let msg = t.app.status_message().map(|(m, _)| m.to_string());
    assert_eq!(msg.as_deref(), Some(tr(Msg::VimPasteStale)));
    let req = PasteRequest {
        version: t.app.tabs().active().buffer.version(),
        ..req
    };
    t.send(AppEvent::ClipboardText {
        tab_id: id,
        target: PasteTarget::Vim(req),
        text: Some("x".into()),
    });
    assert_eq!(text(&t), "ax");
}

#[test]
fn terminal_paste_in_normal_mode() {
    use crossterm::event::Event;
    use databasetui::app::event::AppEvent;
    let mut t = TestApp::vim();
    t.send(AppEvent::Input(Event::Paste("ab".into())));
    assert_eq!(text(&t), "ab");
    assert_eq!(mode(&t), Mode::Normal);
    t.keys("u");
    assert_eq!(text(&t), "");
    // In insert mode it is typed.
    t.keys("i");
    t.send(AppEvent::Input(Event::Paste("cd".into())));
    assert_eq!(text(&t), "cd");
    assert_eq!(mode(&t), Mode::Insert);
}

#[test]
fn visual_line_runs_selection() {
    let mut t = TestApp::vim();
    t.pick_connection();
    t.keys("iselect name from customers;<CR>select count(*) from n;<Esc>ggVj");
    assert_eq!(mode(&t), Mode::VisualLine);
    let done = |a: &databasetui::app::App| {
        let tab = a.tabs().active();
        tab.running.is_none() && tab.results.len() == 2
    };
    t.plain(KeyCode::F(5));
    t.pump_until("both statements ran", TIMEOUT, done);
    assert_eq!(mode(&t), Mode::VisualLine);
    // The leader runs the selection again, still in visual mode.
    let before = t.app.tabs().active().running;
    t.keys("<Space>r");
    assert_ne!(t.app.tabs().active().running, before);
    t.pump_until("both statements ran again", TIMEOUT, done);
    assert_eq!(mode(&t), Mode::VisualLine);
    // Ctrl+Enter runs a charwise selection: from the end of the second
    // statement back into the first, both run (the statement under the
    // cursor alone would give one result).
    t.keys("<Esc>$vgg");
    assert_eq!(t.app.tabs().active().buffer.cursor().line, 0);
    t.key(KeyCode::Enter, KeyModifiers::CONTROL);
    t.pump_until("the selection ran", TIMEOUT, done);
    assert_eq!(mode(&t), Mode::Visual);
    // Out of visual mode, only the statement under the cursor runs.
    t.keys("<Esc>");
    t.key(KeyCode::Enter, KeyModifiers::CONTROL);
    t.pump_until("one statement ran", TIMEOUT, |a| {
        let tab = a.tabs().active();
        tab.running.is_none() && tab.results.len() == 1
    });
}

#[test]
fn save_in_visual_keeps_mode() {
    let mut t = TestApp::vim();
    t.key(KeyCode::Left, KeyModifiers::ALT);
    t.plain(KeyCode::Enter);
    assert_eq!(text(&t), "select 1;\n");
    t.keys("x");
    t.keys("vl");
    assert_eq!(mode(&t), Mode::Visual);
    t.key(KeyCode::Char('s'), KeyModifiers::CONTROL);
    let saved = std::fs::read_to_string(t.workspace().join("a.sql")).unwrap();
    assert_eq!(saved, "elect 1;\n");
    assert!(!t.app.tabs().active().buffer.is_dirty());
    assert_eq!(mode(&t), Mode::Visual);
    // The selection is still there and still acts.
    t.keys("d");
    assert_eq!(text(&t), "ect 1;\n");
}

#[test]
fn toggle_keymap_leaves_visual() {
    let mut t = TestApp::vim();
    t.keys("iab<Esc>0vl");
    let span = t
        .app
        .tabs()
        .active()
        .vim
        .visual_span(&t.app.tabs().active().buffer);
    assert!(span.is_some());
    assert!(t.screen().contains(tr(Msg::VimVisual)));
    // Switching the keymap leaves visual mode.
    palette(&mut t, Msg::KeyToggleKeymap);
    assert_eq!(mode(&t), Mode::Normal);
    palette(&mut t, Msg::KeyToggleKeymap);
    t.keys("gvd");
    assert_eq!(text(&t), "");
}

#[test]
fn block_turns_list_into_sql() {
    let mut t = TestApp::vim();
    t.keys("i10<CR>20<CR>300<Esc>gg<C-v>G");
    assert_eq!(mode(&t), Mode::VisualBlock);
    assert!(t.screen().contains(tr(Msg::VimVisualBlock)));
    t.keys("I'<Esc>gv$A',<Esc>G$x");
    assert_eq!(text(&t), "'10',\n'20',\n'300'");
    assert_eq!(mode(&t), Mode::Normal);
    // One `u` takes back the `x` only.
    t.keys("u");
    assert_eq!(text(&t), "'10',\n'20',\n'300',");
}

#[test]
fn keymap_toggle_in_block_mode() {
    let mut t = TestApp::vim();
    t.keys("ia<CR>b<Esc>gg<C-v>jI");
    assert_eq!(mode(&t), Mode::Insert);
    t.keys("-");
    toggle_in_insert(&mut t);
    assert_eq!(t.app.keymap(), Keymap::Standard);
    // The insert ends as `Esc` would, without replicating half-way.
    assert_eq!(text(&t), "-a\nb");
    assert!(!t.app.tabs().active().buffer.in_group());
    t.key(KeyCode::Char('z'), KeyModifiers::CONTROL);
    assert_eq!(text(&t), "a\nb");
}

#[test]
fn search_highlights_on_screen() {
    use databasetui::ui::Theme;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;
    let mut t = TestApp::vim();
    t.keys("iselect a from t where b from<Esc>");
    t.keys("/fr");
    // The line takes the editor's last line, with a bar cursor.
    assert_eq!(t.app.tabs().active().vim.cmdline(), Some(('/', "fr")));
    assert_eq!(t.app.cursor_shape(), CursorShape::Bar);
    assert!(
        t.screen().lines().any(|l| l.contains("│/fr ")),
        "{}",
        t.screen()
    );
    t.keys("om<CR>");
    assert_eq!(t.app.tabs().active().vim.cmdline(), None);
    assert_eq!(t.app.cursor_shape(), CursorShape::Block);
    // From the end, the search wrapped to the first `from`.
    assert_eq!(t.app.tabs().active().buffer.cursor().col, 9);
    assert_eq!(
        t.app.status_message().map(|(m, _)| m),
        Some(tr(Msg::VimSearchWrapped))
    );
    let mut term = Terminal::new(TestBackend::new(120, 40)).unwrap();
    term.draw(|f| t.app.draw(f)).unwrap();
    let buf = term.backend().buffer();
    let theme = Theme::default();
    let rows: Vec<String> = (0..40)
        .map(|y| (0..120).map(|x| buf[(x, y)].symbol()).collect())
        .collect();
    let y = rows
        .iter()
        .position(|r| r.contains("select a from t where b from"))
        .unwrap();
    let row: Vec<char> = rows[y].chars().collect();
    let line: String = row.iter().collect();
    let start = line.find("select").unwrap();
    let x0 = line[..start].chars().count();
    let hits = [x0 + 9, x0 + 24];
    for x in hits {
        for dx in 0..4 {
            let bg = buf[(u16::try_from(x + dx).unwrap(), u16::try_from(y).unwrap())].bg;
            assert!(
                bg == theme.search_bg || bg == theme.search_current_bg,
                "cell {} of `from` at {x}: {bg:?}",
                dx
            );
        }
    }
    // `select` is not a match.
    let bg = buf[(u16::try_from(x0).unwrap(), u16::try_from(y).unwrap())].bg;
    assert!(bg != theme.search_bg && bg != theme.search_current_bg);
    // The line is gone from the editor's last line.
    assert!(!rows.iter().any(|r| r.contains("/from")), "{rows:#?}");
}

#[test]
fn global_keys_with_cmdline_open() {
    use databasetui::app::Control;
    let mut t = TestApp::vim();
    t.keys(":");
    assert_eq!(t.app.tabs().active().vim.cmdline(), Some((':', "")));
    assert_eq!(
        t.key(KeyCode::Char('q'), KeyModifiers::CONTROL),
        Control::Quit
    );

    let mut t = TestApp::vim();
    t.pick_connection();
    t.keys("iselect 1;<Esc>:ab");
    t.plain(KeyCode::F(5));
    t.pump_until("result with 1", TIMEOUT, |a| {
        a.tabs()
            .active()
            .results
            .active()
            .is_some_and(|r| r.rs.row_count() == 1)
    });
    assert_eq!(t.app.tabs().active().vim.cmdline(), Some((':', "ab")));
    // Keys the table does not know are not typed twice nor reach vim.
    t.keys("<A-z><F10>c");
    assert_eq!(t.app.tabs().active().vim.cmdline(), Some((':', "abc")));
    assert_eq!(text(&t), "select 1;");
    // Esc closes it, leaving normal mode as it was.
    t.keys("<Esc>");
    assert_eq!(t.app.tabs().active().vim.cmdline(), None);
    assert_eq!(mode(&t), Mode::Normal);
    // A terminal paste goes on the line.
    use crossterm::event::Event;
    use databasetui::app::event::AppEvent;
    t.keys("/");
    t.send(AppEvent::Input(Event::Paste("select".into())));
    assert_eq!(t.app.tabs().active().vim.cmdline(), Some(('/', "select")));
    assert_eq!(text(&t), "select 1;");
}

#[test]
fn hlsearch_survives_and_find_bar_wins() {
    let mut t = TestApp::vim();
    t.keys("iab ab<Esc>0/b<CR>");
    assert!(t.app.tabs().active().vim.cmdline().is_none());
    // The command line and the find bar both open: both drawn, the find bar
    // takes the keys.
    t.keys("/a");
    t.key(KeyCode::Char('f'), KeyModifiers::CONTROL);
    assert!(t.app.tabs().active().find.is_some());
    t.type_str("x");
    assert_eq!(t.app.tabs().active().vim.cmdline(), Some(('/', "a")));
    let screen = t.screen();
    assert!(screen.contains("│/a "), "{screen}");
    t.plain(KeyCode::Esc);
    assert!(t.app.tabs().active().find.is_none());
    t.keys("<Esc>");
    assert_eq!(t.app.tabs().active().vim.cmdline(), None);
    assert_eq!(text(&t), "ab ab");
}

#[test]
fn cmdline_closes_when_tab_or_focus_changes() {
    use databasetui::app::layout::Focus;
    let mut t = TestApp::vim();
    t.keys("iab<Esc>0d/b");
    assert_eq!(t.app.tabs().active().vim.cmdline(), Some(('/', "b")));
    // Another tab and back: the line and its `d` are gone.
    t.keys("<C-t>");
    assert_eq!(t.app.tabs().len(), 2);
    t.keys("<C-PageUp>");
    assert_eq!(t.app.tabs().active_index(), 0);
    assert_eq!(t.app.tabs().active().vim.cmdline(), None);
    assert_eq!(t.app.tabs().active().vim.pending_keys(), "");
    t.keys("x");
    assert_eq!(text(&t), "b");
    // Focus on a panel and back: the same.
    t.keys("2/zz");
    assert_eq!(t.app.tabs().active().vim.cmdline(), Some(('/', "zz")));
    t.plain(KeyCode::F(1));
    assert_ne!(t.app.focus(), Focus::Editor);
    assert_eq!(t.app.tabs().active().vim.cmdline(), None);
    t.key(KeyCode::Right, KeyModifiers::ALT);
    assert_eq!(t.app.focus(), Focus::Editor);
    assert_eq!(t.app.tabs().active().vim.pending_keys(), "");
    t.keys("ic<Esc>");
    assert_eq!(text(&t), "cb");
    // A modal (the palette) does not close it.
    t.keys("/q");
    t.key(KeyCode::Char('p'), KeyModifiers::CONTROL);
    t.plain(KeyCode::Esc);
    assert_eq!(t.app.tabs().active().vim.cmdline(), Some(('/', "q")));
}

/// Opens the workspace's `a.sql` (`select 1;\n`) from the Files panel.
fn open_a(t: &mut TestApp) {
    t.key(KeyCode::Left, KeyModifiers::ALT);
    t.plain(KeyCode::Enter);
    assert_eq!(t.app.tabs().active().title, "a.sql");
    assert_eq!(text(t), "select 1;\n");
}

/// The status bar's message.
fn status(t: &TestApp) -> Option<String> {
    t.app.status_message().map(|(m, _)| m.to_string())
}

/// Waits (bounded) until `cond` holds, polling the filesystem.
fn wait_until(what: &str, cond: impl Fn() -> bool) {
    let start = std::time::Instant::now();
    while !cond() {
        assert!(start.elapsed() < TIMEOUT, "timed out waiting for {what}");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
fn ex_write_saves_file() {
    let mut t = TestApp::vim();
    open_a(&mut t);
    t.keys("A x<Esc>:w<CR>");
    let saved = std::fs::read_to_string(t.workspace().join("a.sql")).unwrap();
    assert_eq!(saved, "select 1; x\n");
    assert!(!t.app.tabs().active().buffer.is_dirty());
    // `:w a.sql` names the tab's own file: a plain save.
    t.keys("A y<Esc>:w a.sql<CR>");
    let saved = std::fs::read_to_string(t.workspace().join("a.sql")).unwrap();
    assert_eq!(saved, "select 1; x y\n");
    assert!(!t.app.tabs().active().buffer.is_dirty());
}

#[test]
fn ex_write_as_from_console() {
    let mut t = TestApp::vim();
    assert!(t.app.tabs().active().path.is_none());
    t.keys("iselect 2<Esc>:w novo.sql<CR>");
    let path = t.workspace().join("novo.sql");
    let saved = std::fs::read_to_string(&path).unwrap();
    assert!(saved.starts_with("select 2"), "{saved:?}");
    let tab = t.app.tabs().active();
    assert_eq!(
        tab.path.as_ref().map(|p| p.canonicalize().unwrap()),
        Some(path.canonicalize().unwrap())
    );
    assert!(!tab.buffer.is_dirty());
    assert!(t.app.modal().is_none());
    // `:w!` never overwrites another file: the "Save as" rule.
    t.keys("<C-t>iselect 3<Esc>:w! novo.sql<CR>");
    assert_eq!(status(&t).as_deref(), Some(tr(Msg::WsExists)));
    assert!(std::fs::read_to_string(&path)
        .unwrap()
        .starts_with("select 2"));
    assert!(t.app.tabs().active().buffer.is_dirty());
}

#[test]
fn ex_write_outside_workspace_fails() {
    let mut t = TestApp::vim();
    t.keys("iselect 2<Esc>:w ../fora.sql<CR>");
    assert_eq!(status(&t).as_deref(), Some(tr(Msg::WsOutside)));
    assert!(!t.workspace().join("../fora.sql").exists());
    assert!(t.app.tabs().active().path.is_none());
    assert!(t.app.tabs().active().buffer.is_dirty());
    assert!(t.app.modal().is_none());
    let abs = t.tmp.path().join("abs.sql");
    t.keys(&format!(":w {}<CR>", abs.display()));
    assert_eq!(status(&t).as_deref(), Some(tr(Msg::WsOutside)));
    assert!(!abs.exists());
}

#[test]
fn ex_quit_asks_when_dirty_and_force_discards() {
    let mut t = TestApp::vim();
    // A dirty console that must survive the `:q!` of another tab.
    t.keys("iother<Esc>");
    open_a(&mut t);
    t.keys("A x<Esc>");
    assert_eq!(t.app.tabs().len(), 2);
    t.app.autosave_now();
    let drafts = t.tmp.path().join("data").join("drafts");
    let key = t.app.tabs().active().key.clone();
    let draft = drafts.join(format!("{key}.sql"));
    wait_until("draft", || draft.exists());
    let other = t
        .app
        .tabs()
        .iter()
        .find(|x| x.key != key)
        .unwrap()
        .key
        .clone();
    let other_draft = drafts.join(format!("{other}.sql"));
    wait_until("other draft", || other_draft.exists());

    t.keys(":q<CR>");
    assert!(matches!(t.app.modal(), Some(Modal::Confirm { .. })));
    assert_eq!(t.app.tabs().len(), 2);
    t.plain(KeyCode::Esc);
    assert!(t.app.modal().is_none());
    assert_eq!(t.app.tabs().len(), 2);

    t.keys(":q!<CR>");
    assert!(t.app.modal().is_none());
    assert_eq!(t.app.tabs().len(), 1);
    assert!(t.app.tabs().iter().all(|x| x.key != key));
    wait_until("draft removal", || !draft.exists());
    // The other tab and its draft are untouched; the file too.
    assert_eq!(text(&t), "other");
    assert!(t.app.tabs().active().buffer.is_dirty());
    assert!(other_draft.exists());
    let on_disk = std::fs::read_to_string(t.workspace().join("a.sql")).unwrap();
    assert_eq!(on_disk, "select 1;\n");
}

#[test]
fn ex_quit_last_clean_tab_quits() {
    use databasetui::app::Control;
    let mut t = TestApp::vim();
    assert_eq!(t.app.tabs().len(), 1);
    assert_eq!(t.keys(":q<CR>"), Control::Quit);

    // `:q!` on the last, dirty tab quits without asking, and discards it:
    // the session keeps no text of it.
    let mut t = TestApp::vim();
    t.keys("igone<Esc>");
    assert_eq!(t.keys(":q!<CR>"), Control::Quit);
    assert!(t.app.modal().is_none());
    assert!(t
        .app
        .tabs()
        .iter()
        .all(|x| !x.buffer.text().contains("gone")));
}

#[test]
fn ex_wq_on_unnamed_console_keeps_tab() {
    let mut t = TestApp::vim();
    t.keys("<C-t>iselect 2<Esc>");
    assert_eq!(t.app.tabs().len(), 2);
    t.keys(":wq<CR>");
    assert!(matches!(t.app.modal(), Some(Modal::Prompt { .. })));
    assert_eq!(t.app.tabs().len(), 2);
    t.plain(KeyCode::Esc);
    // `:x` too.
    t.keys(":x<CR>");
    assert!(matches!(t.app.modal(), Some(Modal::Prompt { .. })));
    t.plain(KeyCode::Esc);
    assert_eq!(t.app.tabs().len(), 2);
    assert!(t.app.tabs().active().buffer.is_dirty());
}

#[test]
fn ex_wq_saves_then_closes() {
    use databasetui::app::Control;
    let mut t = TestApp::vim();
    open_a(&mut t);
    assert_eq!(t.app.tabs().len(), 2);
    t.keys("A x<Esc>:wq<CR>");
    let saved = std::fs::read_to_string(t.workspace().join("a.sql")).unwrap();
    assert_eq!(saved, "select 1; x\n");
    assert_eq!(t.app.tabs().len(), 1);
    // A save that fails keeps the tab.
    open_a_again_and_break(&mut t);
    t.keys("A y<Esc>:wq<CR>");
    assert_eq!(t.app.tabs().len(), 2);
    assert!(t.app.tabs().active().buffer.is_dirty());
    // On the last, clean tab `:wq` quits.
    let mut t = TestApp::vim();
    assert_eq!(t.keys(":x<CR>"), Control::Quit);
}

/// Opens `a.sql` again and breaks its next save: a folder takes the
/// file's place on disk.
fn open_a_again_and_break(t: &mut TestApp) {
    t.keys(":e a.sql<CR>");
    assert_eq!(t.app.tabs().active().title, "a.sql");
    let a = t.workspace().join("a.sql");
    std::fs::remove_file(&a).unwrap();
    std::fs::create_dir(&a).unwrap();
}

#[test]
fn ex_edit_opens_existing_only() {
    let mut t = TestApp::vim();
    // The current tab dirty: `:e` opens a tab of its own, nothing lost.
    t.keys("ikeep<Esc>");
    t.keys(":e a.sql<CR>");
    assert_eq!(t.app.tabs().active().title, "a.sql");
    assert_eq!(t.app.tabs().len(), 2);
    assert_eq!(t.app.tabs().iter().next().unwrap().buffer.text(), "keep");
    // Again: the same tab is activated.
    t.keys("<C-PageUp>:e a.sql<CR>");
    assert_eq!(t.app.tabs().len(), 2);
    assert_eq!(t.app.tabs().active().title, "a.sql");
    t.keys(":e nada.sql<CR>");
    assert_eq!(
        status(&t),
        Some(trf(Msg::VimNoSuchFile, &[("path", &"nada.sql")]))
    );
    assert_eq!(t.app.tabs().len(), 2);
    assert!(!t.workspace().join("nada.sql").exists());
    t.keys(":e<CR>");
    assert_eq!(status(&t).as_deref(), Some(tr(Msg::VimArgumentRequired)));
    // A file outside the workspace is refused.
    let out = t.workspace().join("../out.sql");
    std::fs::write(&out, "x").unwrap();
    t.keys(":e ../out.sql<CR>");
    assert_eq!(status(&t).as_deref(), Some(tr(Msg::WsOutside)));
    assert_eq!(t.app.tabs().len(), 2);
}

#[test]
fn ex_visual_range_and_status() {
    let mut t = TestApp::vim();
    t.keys("ia<CR>a<CR>a<Esc>ggVj:");
    assert_eq!(t.app.tabs().active().vim.cmdline(), Some((':', "'<,'>")));
    t.keys("s/a/b/<CR>");
    assert_eq!(text(&t), "b\nb\na");
    assert_eq!(
        status(&t),
        Some(trf(Msg::VimSubstituted, &[("n", &2), ("lines", &2)]))
    );
    t.keys(":zz<CR>");
    assert_eq!(
        status(&t),
        Some(trf(Msg::VimUnknownCommand, &[("cmd", &"zz")]))
    );
}

/// The cursor `(row, col)` of the active result tab's grid.
fn grid_cursor(t: &TestApp) -> (usize, usize) {
    let g = &t.app.tabs().active().results.active().unwrap().grid;
    (g.row, g.col)
}

/// Runs `sql` (typed in insert mode) and focuses the grid with `F3`.
fn run_and_focus_result(t: &mut TestApp, sql: &str) {
    t.pick_connection();
    t.keys("i");
    t.type_str(sql);
    t.keys("<Esc>");
    t.plain(KeyCode::F(5));
    t.pump_until("result loaded", TIMEOUT, |a| TestApp::result_rows(a) > 0);
    t.plain(KeyCode::F(3));
    assert_eq!(t.app.focus(), Focus::Bottom);
}

#[test]
fn panels_navigate_with_hjkl() {
    let mut t = TestApp::vim();
    // A second file, created from the panel.
    t.plain(KeyCode::F(1));
    t.plain(KeyCode::Char('a'));
    t.type_str("z.sql");
    t.plain(KeyCode::Enter);
    t.plain(KeyCode::F(1));
    assert_eq!(t.app.focus(), Focus::Files);
    let name = |t: &TestApp| {
        let f = t.app.files();
        f.entries[f.selected].path.file_name().unwrap().to_owned()
    };
    t.keys("G");
    assert_eq!(name(&t), "z.sql");
    t.keys("gg");
    assert_eq!(name(&t), "a.sql");
    t.keys("2G");
    assert_eq!(name(&t), "z.sql");
    t.keys("l");
    assert_eq!(t.app.focus(), Focus::Editor);
    assert_eq!(text(&t), "");
    t.plain(KeyCode::F(1));
    t.keys("gg");
    t.keys("l");
    assert_eq!(t.app.focus(), Focus::Editor);
    assert_eq!(text(&t), "select 1;\n");

    t.plain(KeyCode::F(2));
    assert_eq!(t.app.focus(), Focus::Databases);
    assert_eq!(t.app.tree_selected_index(), 0);
    t.keys("l");
    // The children arrive after the connection is made.
    let deadline = std::time::Instant::now() + TIMEOUT;
    while t.app.tree_selected_index() == 0 {
        assert!(std::time::Instant::now() < deadline, "tree never expanded");
        t.pump_for(std::time::Duration::from_millis(20));
        t.keys("j");
    }
    t.keys("h");
    assert_eq!(t.app.tree_selected_index(), 0);
}

#[test]
fn esc_keeps_panel_focus_in_vim() {
    let mut t = TestApp::vim();
    t.plain(KeyCode::F(1));
    t.plain(KeyCode::Esc);
    assert_eq!(t.app.focus(), Focus::Files);
    let mut t = TestApp::new();
    t.plain(KeyCode::F(1));
    t.plain(KeyCode::Esc);
    assert_eq!(t.app.focus(), Focus::Editor);
}

#[test]
fn grid_hjkl_and_counts() {
    let mut t = TestApp::vim();
    run_and_focus_result(&mut t, "select x, x * 2 from n;");
    t.keys("l");
    assert_eq!(grid_cursor(&t), (0, 1));
    t.keys("3j");
    assert_eq!(grid_cursor(&t), (3, 1));
    // `gg` and `G` keep the column; `G` loads the rest of the page.
    t.keys("G");
    assert_eq!(grid_cursor(&t).1, 1);
    let loaded = TestApp::result_rows(&t.app);
    assert_eq!(grid_cursor(&t).0, loaded - 1);
    t.keys("gg");
    assert_eq!(grid_cursor(&t), (0, 1));
    t.plain(KeyCode::Down);
    assert_eq!(grid_cursor(&t), (1, 1));
    t.keys("5G");
    assert_eq!(grid_cursor(&t), (4, 1));
    t.keys("0");
    assert_eq!(grid_cursor(&t), (4, 0));
    t.keys("$");
    assert_eq!(grid_cursor(&t), (4, 1));
    t.keys("<C-d>");
    assert!(grid_cursor(&t).0 > 4);
    t.keys("<C-u>");
    assert_eq!(grid_cursor(&t).0, 4);
}

/// The active result tab's grid.
fn grid(t: &TestApp) -> databasetui::result::GridState {
    t.app.tabs().active().results.active().unwrap().grid
}

/// The mode label at the start of the status bar.
fn status_mode(t: &mut TestApp) -> String {
    let screen = t.screen();
    let last = screen.lines().last().unwrap();
    last.trim_start()
        .split("  ")
        .next()
        .unwrap()
        .trim()
        .to_string()
}

#[test]
fn grid_visual_modes() {
    use databasetui::result::GridVisual;
    let mut t = TestApp::vim();
    run_and_focus_result(&mut t, "select x, x * 2 from n;");
    assert_eq!(status_mode(&mut t), tr(Msg::VimNormal));
    // `v`: plain moves extend from where it started.
    t.keys("vjl");
    assert_eq!(grid(&t).visual, Some(GridVisual::Cells));
    assert_eq!(grid(&t).anchor, Some((0, 0)));
    assert_eq!(grid_cursor(&t), (1, 1));
    assert_eq!(status_mode(&mut t), tr(Msg::VimVisual));
    // `o` swaps the corners; a count still works.
    t.keys("o");
    assert_eq!(grid_cursor(&t), (0, 0));
    t.keys("2j");
    assert_eq!(grid_cursor(&t), (2, 0));
    assert_eq!(grid(&t).anchor, Some((1, 1)));
    // `V` and `Ctrl+v` switch, keeping the anchor.
    t.keys("V");
    assert_eq!(grid(&t).visual, Some(GridVisual::Rows));
    assert_eq!(status_mode(&mut t), tr(Msg::VimVisualLine));
    t.keys("<C-v>");
    assert_eq!(grid(&t).visual, Some(GridVisual::Columns));
    assert_eq!(status_mode(&mut t), tr(Msg::VimVisualBlock));
    // `Esc` leaves it; the focus stays.
    t.keys("<Esc>");
    assert_eq!(grid(&t).visual, None);
    assert_eq!(grid(&t).anchor, None);
    assert_eq!(t.app.focus(), Focus::Bottom);
    assert_eq!(status_mode(&mut t), tr(Msg::VimNormal));
    // `y` copies the selection and leaves visual mode.
    t.keys("ggVjy");
    assert_eq!(
        t.app.status_message().map(|(m, _)| m.to_string()),
        Some(trf(Msg::CopiedRows, &[("n", &2), ("format", &"TSV")]))
    );
    assert_eq!(grid(&t).visual, None);
    assert_eq!(grid(&t).anchor, None);
    // A search jump extends the selection, as in vim.
    t.keys("gg0v/77<CR>");
    assert_eq!(grid_cursor(&t), (76, 0));
    assert_eq!(grid(&t).anchor, Some((0, 0)));
    assert_eq!(grid(&t).visual, Some(GridVisual::Cells));
    // The first `Esc` drops the search, the second the visual mode.
    t.keys("<Esc><Esc>");
    assert_eq!(grid(&t).visual, None);
    // Leaving the panel keeps the visual mode and its selection for when
    // the grid is back; meanwhile the status bar shows the editor's mode.
    t.keys("ggvj");
    t.key(KeyCode::Up, KeyModifiers::ALT);
    assert_eq!(t.app.focus(), Focus::Editor);
    assert_eq!(status_mode(&mut t), tr(Msg::VimNormal));
    assert_eq!(grid(&t).visual, Some(GridVisual::Cells));
    t.key(KeyCode::Down, KeyModifiers::ALT);
    assert_eq!(t.app.focus(), Focus::Bottom);
    assert_eq!(status_mode(&mut t), tr(Msg::VimVisual));
    assert_eq!(grid(&t).anchor, Some((0, 0)));
    assert_eq!(grid_cursor(&t), (1, 0));
    // Switching to the standard keymap leaves it.
    t.app.set_keymap(Keymap::Standard);
    assert_eq!(grid(&t).visual, None);
}

#[test]
fn text_view_ends_visual_mode_and_refuses_its_keys() {
    let mut t = TestApp::vim();
    run_and_focus_result(&mut t, "select x, x * 2 from n;");
    t.keys("vj");
    assert!(grid(&t).visual.is_some());
    // `t` shows the text: the grid's visual selection ends with it.
    t.keys("t");
    let text = |t: &TestApp| {
        t.app
            .tabs()
            .active()
            .results
            .active()
            .unwrap()
            .text
            .is_some()
    };
    assert!(text(&t));
    assert_eq!(grid(&t).visual, None);
    assert_eq!(grid(&t).anchor, None);
    assert_eq!(status_mode(&mut t), tr(Msg::VimNormal));
    // In the text `y` copies the text, not a selection, and the visual
    // keys are the grid's, like its other actions.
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
    let copied = Some(trf(Msg::CopiedText, &[("n", &lines)]));
    let grid_only = Some(trf(Msg::ResultTextGridOnly, &[("key", &"t")]));
    for keys in ["v", "V", "<C-v>", "o"] {
        t.keys("y");
        assert_eq!(status(&t), copied, "{keys}");
        t.keys(keys);
        assert_eq!(status(&t), grid_only, "{keys}");
        assert_eq!(grid(&t).visual, None, "{keys}");
    }
    // Back in the grid the visual keys work again.
    t.keys("tv");
    assert!(!text(&t));
    assert!(grid(&t).visual.is_some());
}

#[test]
fn grid_without_vim_has_no_visual_mode() {
    let mut t = TestApp::new();
    t.pick_connection();
    t.type_str("select x from n;");
    t.plain(KeyCode::F(5));
    t.pump_until("result loaded", TIMEOUT, |a| TestApp::result_rows(a) > 0);
    t.plain(KeyCode::F(3));
    assert_eq!(t.app.focus(), Focus::Bottom);
    t.plain(KeyCode::Char('v'));
    t.key(KeyCode::Char('v'), KeyModifiers::CONTROL);
    assert_eq!(grid(&t).visual, None);
}

/// The text right after the mode label on the status bar.
fn pending_shown(t: &mut TestApp) -> String {
    let screen = t.screen();
    let last = screen.lines().last().unwrap();
    let after = last.split(tr(Msg::VimNormal)).nth(1).unwrap();
    after.trim_start().split("  ").next().unwrap().to_string()
}

#[test]
fn panel_pending_keys_show_in_the_status_bar_and_clear() {
    let mut t = TestApp::vim();
    t.plain(KeyCode::F(1));
    t.keys("12");
    assert!(pending_shown(&mut t).starts_with("12"));
    // Esc cancels the count (and keeps the focus).
    t.keys("<Esc>");
    assert_eq!(t.app.focus(), Focus::Files);
    assert!(!pending_shown(&mut t).starts_with("12"));
    t.keys("g");
    assert!(pending_shown(&mut t).starts_with('g'));
    // Changing the focus drops what was pending.
    t.plain(KeyCode::F(2));
    t.plain(KeyCode::F(1));
    assert!(!pending_shown(&mut t).starts_with('g'));
}

#[test]
fn a_count_before_a_table_action_is_discarded() {
    let mut t = TestApp::vim();
    t.plain(KeyCode::F(1));
    t.keys("3");
    // `a` (new file) is a Files action: it runs once and eats the count.
    t.plain(KeyCode::Char('a'));
    assert!(t.app.modal().is_some(), "the action ran");
    t.keys("<Esc>");
    assert!(t.app.modal().is_none());
    assert!(!pending_shown(&mut t).starts_with('3'));
}

#[test]
fn force_quit_rolls_back() {
    let mut t = TestApp::vim();
    // The transaction lives in a second tab, so `:q!` closes only it.
    t.keys("<C-t>");
    t.pick_connection();
    t.keys("ibegin;<Esc>");
    t.plain(KeyCode::F(5));
    t.pump_until("the transaction", TIMEOUT, |a| {
        a.tabs().active().tx == TxState::Open && a.tabs().active().running.is_none()
    });
    t.keys("oinsert into customers values (3, 'Cid');<Esc>");
    t.plain(KeyCode::F(5));
    t.pump_until("the insert", TIMEOUT, |a| {
        a.tabs().active().running.is_none()
    });
    assert_eq!(t.app.tabs().active().tx, TxState::Open);
    assert_eq!(t.app.tabs().len(), 2);
    // `:q` asks about the transaction.
    t.keys(":q<CR>");
    assert!(
        matches!(t.app.modal(), Some(Modal::TxClose { .. })),
        "{:?}",
        t.app.modal()
    );
    t.plain(KeyCode::Esc);
    assert_eq!(t.app.tabs().len(), 2);
    // `:q!` rolls back and closes without asking.
    t.keys(":q!<CR>");
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    assert_eq!(t.app.tabs().len(), 1);
    t.wait_write_lock_free();
    assert_eq!(t.customers_named("Cid"), 0);
}

#[test]
fn leader_r_asks_in_production() {
    let mut t = TestApp::vim_with("production = true\n");
    t.pick_connection();
    t.keys("itruncate x<Esc>");
    let confirmation = |t: &TestApp| match t.app.modal() {
        Some(Modal::ConfirmDestructive { items, .. }) => Some(items.clone()),
        _ => None,
    };
    // Visual mode asks too; Esc runs nothing.
    t.keys("V<Space>r");
    assert_eq!(
        confirmation(&t),
        Some(vec![(
            "truncate x".to_string(),
            DestructiveReason::Truncate
        )])
    );
    t.plain(KeyCode::Esc);
    assert!(t.app.modal().is_none());
    assert_eq!(
        t.app.status_message().map(|(m, _)| m),
        Some(tr(Msg::RunCancelledByUser))
    );
    assert!(t.app.tabs().active().session.is_none());
    // The leader in normal mode; Enter runs it (SQLite has no TRUNCATE:
    // the database's error goes to Output).
    t.keys("<Esc><Space>r");
    assert_eq!(mode(&t), Mode::Normal);
    assert_eq!(
        confirmation(&t),
        Some(vec![(
            "truncate x".to_string(),
            DestructiveReason::Truncate
        )])
    );
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none());
    t.pump_until("the error", TIMEOUT, |a| {
        a.output()
            .entries
            .iter()
            .any(|e| e.sql == "truncate x" && e.status == RunStatus::Error)
    });
}

#[test]
fn go_to_error_from_a_visual_run() {
    let mut t = TestApp::vim();
    t.pick_connection();
    t.keys("iselect 1;<CR>select nope from customers;<Esc>");
    assert_eq!(text(&t), "select 1;\nselect nope from customers;");
    // Line-wise visual selection of both lines: offsets from its start.
    t.keys("ggVj");
    t.plain(KeyCode::F(5));
    t.pump_until("the failure in the Output", TIMEOUT, |a| {
        a.output()
            .entries
            .iter()
            .any(|e| e.status == RunStatus::Error)
    });
    let e = &t.app.output().entries[0];
    assert_eq!(e.stmt_offset, Some(10));
    // In visual mode again when going to the error: back to normal.
    t.keys("<Esc>ggv");
    assert_eq!(mode(&t), Mode::Visual);
    t.plain(KeyCode::F(4));
    t.plain(KeyCode::Enter);
    assert_eq!(t.app.focus(), Focus::Editor);
    assert_eq!(mode(&t), Mode::Normal);
    let at = t.app.tabs().active().buffer.cursor();
    assert_eq!(at.line, 1);
    assert!(at.col == 7 || at.col == 0, "{at:?}");
}

#[test]
fn esc_then_ctrl_p_from_insert_opens_the_palette() {
    let mut t = TestApp::vim();
    t.keys("iselect 1");
    assert_eq!(mode(&t), Mode::Insert);
    t.keys("<Esc><C-p>");
    assert_eq!(mode(&t), Mode::Normal);
    assert!(matches!(t.app.modal(), Some(Modal::Palette(_))));
    assert!(t.app.tabs().active().completion.is_none());
}

// ---- Formatting and EXPLAIN from vim (M7 Task 14, design §6.6.5, §6.9) ----

/// `src` formatted as the app does by default (4 spaces, 120 columns,
/// upper case, the generic dialect of a tab without a connection).
fn default_format(src: &str) -> String {
    use databasetui::format::{format, FormatOptions};
    format(
        src,
        databasetui::sql::Dialect::Generic,
        &FormatOptions::default(),
    )
    .text
}

/// A vim app holding `src`, in normal mode, the cursor on the first line.
fn vim_with_text(src: &str) -> TestApp {
    let mut t = TestApp::vim();
    t.keys("i");
    t.type_str(src);
    t.keys("<Esc>gg0");
    assert_eq!(text(&t), src);
    t
}

#[test]
fn format_operator_variants() {
    // `=ip` formats the statement; `.` repeats it on another paragraph;
    // `u` undoes each in one step (Review Focus 5).
    let p1 = "select a,b from t where x=1;";
    let p2 = "select c,d from u where y=2;";
    let src = format!("{p1}\n\n{p2}");
    let (f1, f2) = (default_format(p1), default_format(p2));
    assert_ne!(f1, p1);
    let mut t = vim_with_text(&src);
    t.keys("=ip");
    assert_eq!(text(&t), format!("{f1}\n\n{p2}"));
    assert_eq!(mode(&t), Mode::Normal);
    assert_eq!(
        t.app.status_message().map(|(m, _)| m),
        Some(tr(Msg::Formatted))
    );
    assert!(!t.app.tabs().active().buffer.in_group());
    t.keys("G.");
    assert_eq!(text(&t), format!("{f1}\n\n{f2}"));
    t.keys("u");
    assert_eq!(text(&t), format!("{f1}\n\n{p2}"));
    t.keys("u");
    assert_eq!(text(&t), src);
    // Redo brings the first one back, in one step too.
    t.keys("<C-r>");
    assert_eq!(text(&t), format!("{f1}\n\n{p2}"));

    // `=` in visual block formats the block's lines; `u` undoes it all.
    let src = "select a from t;\nselect b from u;\nselect c from v;";
    let two = default_format("select a from t;\nselect b from u;");
    let mut t = vim_with_text(src);
    t.keys("l<C-v>jl");
    assert_eq!(mode(&t), Mode::VisualBlock);
    t.keys("=");
    assert_eq!(mode(&t), Mode::Normal);
    assert_eq!(text(&t), format!("{two}\nselect c from v;"));
    assert!(t.app.tabs().active().selected_lines().is_none());
    t.keys("u");
    assert_eq!(text(&t), src);

    // `==` formats the cursor's line only; `=G` from the top, everything.
    t.keys("j==");
    assert_eq!(
        text(&t),
        format!(
            "select a from t;\n{}\nselect c from v;",
            default_format("select b from u;")
        )
    );
    t.keys("u");
    assert_eq!(text(&t), src);
    t.keys("gg=G");
    assert_eq!(text(&t), default_format(src));
    t.keys("u");
    assert_eq!(text(&t), src);

    // `<Space>f`: the whole file, or the visual selection's lines.
    t.keys("<Space>f");
    assert_eq!(text(&t), default_format(src));
    t.keys("u");
    t.keys("ggjVj<Space>f");
    assert_eq!(mode(&t), Mode::Normal);
    assert_eq!(
        text(&t),
        format!(
            "select a from t;\n{}",
            default_format("select b from u;\nselect c from v;")
        )
    );
}

#[test]
fn leader_explain() {
    use databasetui::db::testing::{register_fake, FakeBehaviour};
    use databasetui::db::types::DriverKind;
    let host = "fake://vim_leader_explain";
    let server = register_fake(DriverKind::Postgres, FakeBehaviour::new(host));
    let toml = format!(
        "[[connection]]\nid = \"f1\"\nname = \"fake\"\nkind = \"postgres\"\nhost = \"{host}\"\n\
         port = 5432\nuser = \"u\"\ndatabase = \"app\"\npassword = \"none\"\n"
    );
    let mut t = TestApp::with_connections_toml(&toml);
    t.app.set_keymap(Keymap::Vim);
    t.plain(KeyCode::F(6));
    t.plain(KeyCode::Enter);
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    t.keys("iselect 1;\nselect 2;<Esc>gg");
    let wait = |t: &mut TestApp, n: usize| {
        t.pump_until("the explain", TIMEOUT, |a| {
            server.explained().len() >= n && a.tabs().active().running.is_none()
        });
    };
    t.keys("<Space>e");
    wait(&mut t, 1);
    assert_eq!(server.explained(), [("select 1".to_string(), false)]);
    assert!(server.executed().is_empty(), "{:?}", server.executed());
    // `<Space>E`: ANALYZE (a SELECT does not ask first).
    t.keys("j<Space>E");
    wait(&mut t, 2);
    assert_eq!(server.explained()[1], ("select 2".to_string(), true));
    assert_eq!(mode(&t), Mode::Normal);
}

#[test]
fn leader_explain_analyze_write_confirms() {
    use databasetui::db::testing::{register_fake, FakeBehaviour};
    use databasetui::db::types::DriverKind;
    use databasetui::ui::modal::Modal;
    let host = "fake://vim_leader_explain_analyze_write_confirms";
    let server = register_fake(DriverKind::Postgres, FakeBehaviour::new(host));
    let toml = format!(
        "[[connection]]\nid = \"f1\"\nname = \"fake\"\nkind = \"postgres\"\nhost = \"{host}\"\n\
         port = 5432\nuser = \"u\"\ndatabase = \"app\"\npassword = \"none\"\n"
    );
    let mut t = TestApp::with_connections_toml(&toml);
    t.app.set_keymap(Keymap::Vim);
    t.plain(KeyCode::F(6));
    t.plain(KeyCode::Enter);
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    t.keys("iupdate t set x = 1<Esc>");
    // `<Space>E` on a write asks first, as `Alt+E` does.
    t.keys("<Space>E");
    match t.app.modal() {
        Some(Modal::ConfirmAnalyze { items, .. }) => assert_eq!(items, &["update t set x = 1"]),
        other => panic!("expected the ANALYZE confirmation, got {other:?}"),
    }
    t.pump_for(std::time::Duration::from_millis(50));
    assert!(server.explained().is_empty());
    // `y` does not answer it (only `Enter` does, as in every confirmation).
    t.keys("y");
    assert!(t.app.modal().is_some());
    t.keys("<CR>");
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    t.pump_until("the explain", TIMEOUT, |a| {
        !server.explained().is_empty() && a.tabs().active().running.is_none()
    });
    assert_eq!(
        server.explained(),
        [("update t set x = 1".to_string(), true)]
    );
    assert!(server.executed().is_empty(), "{:?}", server.executed());
    assert_eq!(mode(&t), Mode::Normal);
}

#[test]
fn custom_leader() {
    let mut t = TestApp::with_settings(|s| {
        s.keymap = Keymap::Vim;
        let table: toml::Table = "[keys.vim]\nleader = \",\"".parse().unwrap();
        s.keys = databasetui::config::keys::KeySettings::from_value(&table["keys"]);
    });
    assert_eq!(t.app.status_message(), None);
    t.pick_connection();
    t.keys("iselect name from customers;<Esc>0");
    // The space is a motion now: one character right, as `l`.
    t.keys("<Space>");
    assert_eq!(t.app.tabs().active().buffer.cursor().col, 1);
    assert!(t.app.tabs().active().running.is_none());
    // `,r` runs.
    t.keys(",r");
    t.pump_until("the statement ran", TIMEOUT, |a| {
        let tab = a.tabs().active();
        tab.running.is_none() && tab.results.len() == 1
    });
    // The vim help shows the new leader.
    t.plain(KeyCode::F(12));
    let s = t.screen_sized(120, 200);
    let row = s
        .lines()
        .find(|l| l.contains(tr(Msg::VimHelpRun)))
        .unwrap_or_else(|| panic!("{s}"));
    assert!(row.contains(",r") && !row.contains("<Space>"), "{row}");
}
