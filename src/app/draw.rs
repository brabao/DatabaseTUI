//! Rendering of the whole screen.

use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders};
use ratatui::Frame;
use unicode_width::UnicodeWidthStr;

use super::layout::{compute, render_too_small, BottomTab, Focus};
use super::App;
use crate::config::settings::Keymap;
use crate::editor::view::scrolled_top;
use crate::editor::EditorView;
use crate::sql::Dialect;
use crate::ui::cmdline::CmdLine;
use crate::ui::completion_popup::{popup_rect, CompletionPopup};
use crate::ui::db_tree::DbTreePanel;
use crate::ui::files_panel::FilesPanel;
use crate::ui::find_bar::FindBar;
use crate::ui::modal::ModalView;
use crate::ui::output_panel::OutputPanel;
use crate::ui::result_panel::ResultPanel;
use crate::ui::statusbar::StatusBar;
use crate::ui::tabs_bar::{
    conn_db_text, tx_indicator, tx_indicator_style, TabLabel, TabsBar, PRODUCTION,
};

impl App {
    /// The editor's header (plan decisions 2 and 3): the active tab's
    /// `[connection/database]`, after a `●` on a production connection,
    /// and its transaction indicator. `None` without a connection.
    fn editor_header(&self) -> Option<Line<'static>> {
        let theme = &self.theme;
        let tab = self.tabs.active();
        let conn = tab
            .connection_id
            .as_deref()
            .and_then(|id| self.store.get(id))?;
        let style = if conn.production {
            Style::default()
                .fg(theme.production)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.dim)
        };
        let mut spans = vec![Span::raw(" ")];
        if conn.production {
            spans.push(Span::styled(PRODUCTION, style));
        }
        spans.push(Span::styled(
            format!("[{}]", conn_db_text(&conn.name, tab.database.as_deref())),
            style,
        ));
        let shown = tab.shown_tx();
        if let Some(tx) = tx_indicator(shown, tab.tx_mode) {
            spans.push(Span::raw(" "));
            spans.push(Span::styled(tx, tx_indicator_style(shown, theme)));
        }
        spans.push(Span::raw(" "));
        Some(Line::from(spans))
    }

    /// Draws the UI (or only the "terminal too small" warning).
    pub fn draw(&mut self, f: &mut Frame) {
        // A question whose asker gave up is never drawn.
        self.sync_ssh_prompts();
        let area = f.area();
        self.area = area;
        let r = compute(area, &self.vis);
        if r.too_small {
            render_too_small(f);
            return;
        }
        let theme = &self.theme;
        let modal_open = self.modal.is_some();
        let focused = |p: Focus| self.focus == p && !modal_open;

        if let Some(a) = r.files {
            f.render_widget(
                FilesPanel {
                    state: &self.files,
                    focused: focused(Focus::Files),
                    theme,
                },
                a,
            );
        }
        if let Some(a) = r.databases {
            f.render_widget(
                DbTreePanel {
                    state: &self.tree,
                    cache: &self.cache,
                    focused: focused(Focus::Databases),
                    theme,
                },
                a,
            );
        }

        let titles: Vec<TabLabel> = self
            .tabs
            .iter()
            .map(|t| {
                let conn = t.connection_id.as_deref().and_then(|id| self.store.get(id));
                TabLabel {
                    conn_label: conn.map(|c| c.name.clone()),
                    database: t.database.clone(),
                    title: t.title.clone(),
                    dirty: t.buffer.is_dirty(),
                    production: conn.is_some_and(|c| c.production),
                    running: t.is_busy(),
                    tx: t.shown_tx(),
                    tx_mode: t.tx_mode,
                }
            })
            .collect();
        f.render_widget(
            TabsBar {
                titles: &titles,
                active: self.tabs.active_index(),
                theme,
            },
            r.tabs_bar,
        );

        let editor_focused = focused(Focus::Editor);
        let vim = self.vim_status();
        let mut block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(if editor_focused {
                theme.border_focused
            } else {
                theme.border
            }));
        if let Some(header) = self.editor_header() {
            block = block.title_top(header);
        }
        if let Some((label, _)) = &vim {
            block = block.title_top(
                Line::styled(format!(" {label} "), Style::default().fg(theme.accent))
                    .right_aligned(),
            );
        }
        let inner = block.inner(r.editor);
        f.render_widget(block, r.editor);
        let dialect = self
            .tabs
            .active()
            .connection_id
            .as_deref()
            .and_then(|id| self.store.get(id))
            .map_or(Dialect::Generic, |c| Dialect::for_kind(c.kind));
        let vim_on = self.keymap == Keymap::Vim;
        let vim_shared = &self.vim;
        let tab = self.tabs.active_mut();
        tab.sync_tokens(dialect);
        // The vim command line takes the editor's last line while open,
        // the find bar the lines above it.
        let cmdline = tab
            .vim
            .cmdline()
            .filter(|_| vim_on && inner.height > 1)
            .map(|(prefix, text)| (prefix, text.to_string()));
        let (inner, cmd_area) = match cmdline {
            Some(_) => (
                Rect {
                    height: inner.height - 1,
                    ..inner
                },
                Some(Rect {
                    y: inner.y + inner.height - 1,
                    height: 1,
                    ..inner
                }),
            ),
            None => (inner, None),
        };
        let (text_area, bar_area) = match tab.find.as_mut() {
            Some(find) => {
                find.refresh(&tab.buffer);
                let h = FindBar::height(find).min(inner.height.saturating_sub(1));
                let text = Rect {
                    height: inner.height - h,
                    ..inner
                };
                let bar = Rect {
                    y: inner.y + text.height,
                    height: h,
                    ..inner
                };
                (text, Some(bar))
            }
            None => (inner, None),
        };
        let visual = tab.vim.visual_span(&tab.buffer);
        // The find bar's matches while it is open, else vim's (only those
        // on the lines the view is about to show).
        let search = match tab.find.as_ref() {
            Some(st) => Some((st.matches.as_slice(), st.current)),
            None if vim_on => {
                let rows = usize::from(text_area.height);
                let top = scrolled_top(&tab.buffer, tab.view.top_line, rows);
                tab.vim
                    .highlights(vim_shared, &tab.buffer, top..top + rows)
                    .map(|m| (m, None))
            }
            None => None,
        };
        let snippet_ranges = tab
            .snippet
            .as_ref()
            .map(|s| s.session.ranges(&tab.buffer))
            .unwrap_or_default();
        f.render_stateful_widget(
            EditorView {
                buf: &tab.buffer,
                tokens: &tab.tokens,
                theme,
                focused: editor_focused,
                search,
                visual,
                snippet_ranges: &snippet_ranges,
            },
            text_area,
            &mut tab.view,
        );
        let mut cmd_cursor = None;
        if let (Some((prefix, text)), Some(area)) = (&cmdline, cmd_area) {
            let line = CmdLine {
                prefix: *prefix,
                text,
                theme,
            };
            cmd_cursor = Some(line.cursor(area));
            f.render_widget(line, area);
        }
        if let (Some(find), Some(bar_area)) = (tab.find.as_ref(), bar_area) {
            let bar = FindBar { state: find, theme };
            let cursor = bar.cursor(bar_area);
            f.render_widget(bar, bar_area);
            if editor_focused {
                if let Some(pos) = cursor {
                    f.set_cursor_position(pos);
                }
            }
        } else if let (Some(pos), true) = (cmd_cursor, editor_focused) {
            f.set_cursor_position(pos);
        } else if editor_focused {
            let view = EditorView {
                buf: &tab.buffer,
                tokens: &tab.tokens,
                theme,
                focused: true,
                search: None,
                visual: None,
                snippet_ranges: &[],
            };
            if let Some(pos) = view.cursor_screen_pos(text_area, &tab.view) {
                f.set_cursor_position(pos);
                // The completion list, under the name being typed, within
                // the editor's text (its border stays whole).
                if let Some(state) = tab.completion.as_ref() {
                    let popup = CompletionPopup { state, theme };
                    let (width, rows) = popup.size();
                    if width > 0 {
                        let buf = &tab.buffer;
                        let cursor = buf.char_index(buf.cursor());
                        let typed = buf.slice_chars(state.replace_start.min(cursor), cursor);
                        let back = if typed.contains('\n') {
                            0
                        } else {
                            typed.width()
                        };
                        // Never over the line numbers when the text
                        // scrolled sideways.
                        let x = usize::from(pos.0)
                            .saturating_sub(back)
                            .max(usize::from(view.text_left(text_area)));
                        // `x` is at most `pos.0` (the cursor is in the
                        // text), a `u16`.
                        let x = u16::try_from(x).unwrap_or(pos.0);
                        let rect = popup_rect((x, pos.1), text_area, rows, width);
                        f.render_widget(popup, rect);
                    }
                }
            }
        }

        if let (Some(a), Some(which)) = (r.bottom, self.vis.bottom) {
            let bottom_focused = self.focus == Focus::Bottom && !modal_open;
            match which {
                BottomTab::Result => f.render_widget(
                    ResultPanel {
                        results: &mut tab.results,
                        theme,
                        focused: bottom_focused,
                    },
                    a,
                ),
                BottomTab::Output => f.render_widget(
                    OutputPanel {
                        state: &self.output,
                        focused: bottom_focused,
                        theme,
                    },
                    a,
                ),
            }
        }

        let connecting;
        let active = self.tabs.active();
        let hint = if active.connecting {
            let via = active.connecting_via.as_deref();
            connecting = format!("{}  {}", super::keys::connecting_hint(via), self.hint);
            connecting.as_str()
        } else {
            self.hint.as_str()
        };
        f.render_widget(
            StatusBar {
                hint,
                mode: vim.as_ref().map(|(l, k)| (*l, k.as_str())),
                message: self.status.as_ref().map(|(m, l)| (m.as_str(), *l)),
                theme,
            },
            r.status,
        );

        if let Some(m) = &self.modal {
            let view = ModalView {
                modal: m,
                connections: &self.store.connections,
                theme,
            };
            let cursor = view.cursor(area);
            f.render_widget(view, area);
            if let Some(pos) = cursor {
                f.set_cursor_position(pos);
            }
        }
    }
}
