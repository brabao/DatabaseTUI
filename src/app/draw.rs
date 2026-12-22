//! Rendering of the whole screen.

use std::time::{Duration, Instant};

use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders};
use ratatui::Frame;
use unicode_width::UnicodeWidthStr;

use super::keys::Action;
use super::layout::{compute, render_too_small, BottomTab, Divider, Focus, Rects};
use super::App;
use crate::config::settings::Keymap;
use crate::editor::view::scrolled_top;
use crate::editor::vim::VisualSpan;
use crate::editor::{Buffer, EditorView};
use crate::i18n::{tr, trf, Msg};
use crate::ui::button_bar::ButtonId;
use crate::ui::cmdline::CmdLine;
use crate::ui::completion_popup::{popup_rect, CompletionPopup};
use crate::ui::db_tree::DbTreePanel;
use crate::ui::files_panel::FilesPanel;
use crate::ui::find_bar::FindBar;
use crate::ui::hit::{HitMap, Side, Target, Tip};
use crate::ui::icons::{glyph, Icon, IconSet};
use crate::ui::modal::{Modal, ModalView, RunPartItem};
use crate::ui::output_panel::OutputPanel;
use crate::ui::result_panel::ResultPanel;
use crate::ui::statusbar::StatusBar;
use crate::ui::tabs_bar::{
    conn_db_text, tx_indicator, tx_indicator_style, TabLabel, TabsBar, CLOSE_GLYPH, NEW_TAB_GLYPH,
    PRODUCTION, SPINNER,
};
use crate::ui::theme::{engine_color, Theme};
use crate::ui::tooltip::Tooltip;

/// The span of the buffer `item` covers, drawn as a selection while the
/// RunPart dialog highlights it; `None` when the buffer no longer holds it.
fn part_span(buf: &Buffer, item: &RunPartItem) -> Option<VisualSpan> {
    let last = item.sql.chars().next_back()?;
    let end = item.offset + item.sql.len();
    if buf.slice_bytes(item.offset..end) != item.sql {
        return None;
    }
    Some(VisualSpan::Chars {
        start: buf.pos_at_byte(item.offset),
        end: buf.pos_at_byte(end - last.len_utf8()),
    })
}

/// The editor header's spans and its clickable parts: first column (from
/// the header's start), width, button and tooltip.
type HeaderParts = (Vec<Span<'static>>, Vec<(u16, u16, ButtonId, Tip)>);

/// How often the spinner of a running tab moves.
const SPIN_EVERY: Duration = Duration::from_millis(250);

/// The transaction indicator of the editor's header on a tab in autocommit
/// because its server has no manual mode; its tooltip says so.
const NO_MANUAL: &str = "AUTO";

impl App {
    /// The editor's header (design §7.1): the engine's icon, the active
    /// tab's `connection/database` in bold (after a red `●` on a
    /// production connection) and its transaction indicator ([`NO_MANUAL`]
    /// where the manual mode was asked for and there is none). Without a
    /// connection: nothing, or a dim "Choose connection" when the buttons
    /// are on.
    fn editor_header(&self) -> Option<Line<'static>> {
        self.editor_header_parts()
            .map(|(spans, _)| Line::from(spans))
    }

    /// The header's spans and, for each clickable one, its first column
    /// (counted from the start of the header), its width, its button and
    /// its tooltip.
    fn editor_header_parts(&self) -> Option<HeaderParts> {
        let theme = &self.theme;
        let tab = self.tabs.active();
        let width = |s: &str| u16::try_from(UnicodeWidthStr::width(s)).unwrap_or(u16::MAX);
        let conn = tab
            .connection_id
            .as_deref()
            .and_then(|id| self.store.get(id));
        let Some(conn) = conn else {
            if !self.buttons_on() {
                return None;
            }
            let text = tr(Msg::BtnChooseConnection).to_string();
            let tip = Tip {
                icon: glyph(self.icons, Icon::ChooseConnection)
                    .unwrap_or_default()
                    .to_string(),
                name: text.clone(),
                key: self.bindings.key_of(Action::ChooseConnection),
                description: tr(Msg::TipChooseConnection).to_string(),
                enabled: true,
            };
            let hit = (
                1,
                width(&text),
                ButtonId::Action(Action::ChooseConnection),
                tip,
            );
            let spans = vec![
                Span::raw(" "),
                Span::styled(text, Style::default().fg(theme.dim)),
                Span::raw(" "),
            ];
            return Some((spans, vec![hit]));
        };
        let style = if conn.production {
            Style::default()
                .fg(theme.production)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.text).add_modifier(Modifier::BOLD)
        };
        let mut spans = vec![Span::raw(" ")];
        let mut at = 1;
        let mut hits = Vec::new();
        if conn.production {
            let marker = format!("{PRODUCTION} ");
            at += width(&marker);
            spans.push(Span::styled(marker, style));
        }
        let engine = glyph(self.icons, Icon::Engine(conn.kind));
        if let Some(icon) = engine {
            let fg = match self.icons {
                IconSet::Nerd => engine_color(conn.kind),
                IconSet::Emoji | IconSet::None => None,
            };
            let icon_style = fg.map_or_else(Style::default, |c| Style::default().fg(c));
            let text = format!("{icon} ");
            at += width(&text);
            spans.push(Span::styled(text, icon_style));
        }
        let text = conn_db_text(&conn.name, tab.database.as_deref());
        let w = width(&text);
        let db = tab.database.as_deref().unwrap_or("—");
        let tip = Tip {
            icon: engine.unwrap_or_default().to_string(),
            name: text.clone(),
            key: self.bindings.key_of(Action::ChooseConnection),
            description: trf(
                Msg::TipConnection,
                &[
                    ("conn", &conn.label()),
                    ("db", &db),
                    ("engine", &conn.kind.product().name()),
                ],
            ),
            enabled: true,
        };
        hits.push((at, w, ButtonId::Action(Action::ChooseConnection), tip));
        at += w;
        spans.push(Span::styled(text, style));
        if let Some(g) = glyph(self.icons, Icon::Docker).filter(|_| conn.docker().is_some()) {
            let text = format!(" {g}");
            at += width(&text);
            spans.push(Span::styled(text, Style::default().fg(theme.dim)));
        }
        let shown = tab.shown_tx();
        let lacks_manual = self.lacks_manual_mode(tab);
        let (tx, tx_style, tx_tip) = if lacks_manual {
            let style = Style::default().fg(theme.warning);
            let style = style.add_modifier(Modifier::BOLD);
            (Some(NO_MANUAL), style, Msg::MongoStandaloneNoTx)
        } else {
            let tx = tx_indicator(shown, tab.tx_mode);
            (tx, tx_indicator_style(shown, theme), Msg::TipTxMode)
        };
        if let Some(tx) = tx {
            spans.push(Span::raw(" "));
            let tip = Tip {
                icon: String::new(),
                name: tx.to_string(),
                key: self.bindings.key_of(Action::ToggleTxMode),
                description: tr(tx_tip).to_string(),
                enabled: true,
            };
            hits.push((
                at + 1,
                width(tx),
                ButtonId::Action(Action::ToggleTxMode),
                tip,
            ));
            spans.push(Span::styled(tx, tx_style));
        }
        spans.push(Span::raw(" "));
        Some((spans, hits))
    }

    /// The spinner's frame for what runs now.
    pub fn spinner(&self) -> &'static str {
        SPINNER[self.spin.0 % SPINNER.len()]
    }

    /// Whether a statement runs on any tab.
    fn any_running(&self) -> bool {
        self.tabs.iter().any(|t| t.is_busy())
    }

    /// When the spinner moves next, while something runs.
    pub(super) fn spin_wakeup(&self) -> Option<Instant> {
        self.any_running()
            .then(|| self.spin.1.unwrap_or_else(Instant::now) + SPIN_EVERY)
    }

    /// Moves the spinner every [`SPIN_EVERY`] while something runs; back
    /// to its first frame when nothing does.
    pub(super) fn poll_spinner(&mut self, now: Instant) {
        if !self.any_running() {
            self.spin = (0, None);
            return;
        }
        match self.spin.1 {
            None => self.spin.1 = Some(now),
            Some(at) if at + SPIN_EVERY <= now => {
                self.spin = ((self.spin.0 + 1) % SPINNER.len(), Some(now));
            }
            Some(_) => {}
        }
    }

    /// The columns the editor's header takes on the top border (0 without
    /// one): where the editor's buttons start.
    pub(super) fn editor_header_width(&self) -> u16 {
        self.editor_header_parts().map_or(0, |(spans, _)| {
            let w: usize = spans.iter().map(|s| s.content.width()).sum();
            u16::try_from(w).unwrap_or(u16::MAX)
        })
    }

    /// The clickable parts of the editor's header, as rectangles on the
    /// editor's top border (cut where the border's corner begins).
    pub(super) fn editor_header_hits(&self, editor: Rect) -> Vec<(Rect, ButtonId, Tip)> {
        let Some((_, parts)) = self.editor_header_parts() else {
            return Vec::new();
        };
        let right = editor.right().saturating_sub(1);
        parts
            .into_iter()
            .filter_map(|(at, w, id, tip)| {
                let x = editor.x.saturating_add(1).saturating_add(at);
                let w = w.min(right.saturating_sub(x));
                (w > 0).then_some((Rect::new(x, editor.y, w, 1), id, tip))
            })
            .collect()
    }

    /// Draws the UI (or only the "terminal too small" warning).
    pub fn draw(&mut self, f: &mut Frame) {
        // A question whose asker gave up is never drawn.
        self.sync_ssh_prompts();
        let area = f.area();
        self.area = area;
        // Nor is one answered while there is no room to draw it.
        self.sync_op_question();
        let r = compute(area, &self.vis, &self.sizes);
        // The mouse targets of this frame, back to front.
        let mut hits = std::mem::take(&mut self.hits);
        hits.clear();
        if r.too_small {
            render_too_small(f);
            self.hits = hits;
            return;
        }
        if let (Some(a), Some(BottomTab::Ai)) = (r.bottom, self.vis.bottom) {
            self.clamp_ai_scroll(a);
        }
        let theme = &self.theme;
        let modal_open = self.modal.is_some();
        let focused = |p: Focus| self.focus == p && !modal_open;

        if let Some(a) = r.files {
            hits.push(a, Target::Panel(Focus::Files));
            f.render_widget(
                FilesPanel {
                    state: &self.files,
                    focused: focused(Focus::Files),
                    theme,
                    set: self.icons,
                    hits: Some(&mut hits),
                },
                a,
            );
        }
        if let Some(a) = r.databases {
            hits.push(a, Target::Panel(Focus::Databases));
            f.render_widget(
                DbTreePanel {
                    state: &self.tree,
                    cache: &self.cache,
                    focused: focused(Focus::Databases),
                    theme,
                    set: self.icons,
                    hits: Some(&mut hits),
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
                    icon: glyph(self.icons, Icon::File).filter(|_| self.icons != IconSet::None),
                    title: t.title.clone(),
                    dirty: t.buffer.is_dirty(),
                    production: conn.is_some_and(|c| c.production),
                    running: t.is_busy(),
                    tx: t.shown_tx(),
                    tx_mode: t.tx_mode,
                }
            })
            .collect();
        let bar = TabsBar {
            titles: &titles,
            active: self.tabs.active_index(),
            theme,
            buttons: self.buttons_on(),
            spinner: self.spinner(),
        };
        let tabs_layout = bar.layout(r.tabs_bar);
        for (i, rect) in &tabs_layout.tabs {
            hits.push(*rect, Target::EditorTab(*i));
        }
        if let Some(rect) = tabs_layout.prev {
            hits.push(rect, Target::TabsOverflow(Side::Prev));
        }
        if let Some(rect) = tabs_layout.next {
            hits.push(rect, Target::TabsOverflow(Side::Next));
        }
        let tip = |icon: &str, name: Msg, key: Option<String>, description: Msg| Tip {
            icon: icon.to_string(),
            name: tr(name).to_string(),
            key,
            description: tr(description).to_string(),
            enabled: true,
        };
        let close_icon = glyph(self.icons, Icon::Close).unwrap_or(CLOSE_GLYPH);
        for (i, rect) in &tabs_layout.close {
            let id = ButtonId::CloseTabAt(*i);
            hits.push(*rect, Target::Button { id, panel: None });
            // The key closes the active tab, not this one.
            let key = (*i == self.tabs.active_index())
                .then(|| self.bindings.key_of(Action::CloseTab))
                .flatten();
            hits.push_tip(
                *rect,
                tip(close_icon, Msg::KeyCloseTab, key, Msg::TipCloseTab),
            );
        }
        if let Some(rect) = tabs_layout.new_tab {
            let id = ButtonId::Action(Action::NewConsole);
            hits.push(rect, Target::Button { id, panel: None });
            let icon = glyph(self.icons, Icon::NewTab).unwrap_or(NEW_TAB_GLYPH);
            let key = self.bindings.key_of(Action::NewConsole);
            hits.push_tip(rect, tip(icon, Msg::KeyNewConsole, key, Msg::TipNewTab));
        }
        if let Some(rect) = tabs_layout.save {
            let id = ButtonId::Action(Action::Save);
            hits.push(
                rect,
                Target::Button {
                    id,
                    panel: Some(Focus::Editor),
                },
            );
            let key = self.bindings.key_of(Action::Save);
            hits.push_tip(rect, tip("●", Msg::BtnSave, key, Msg::TipSave));
        }
        self.tabs_shown = tabs_layout
            .tabs
            .first()
            .zip(tabs_layout.tabs.last())
            .map(|(lo, hi)| (lo.0, hi.0));
        f.render_widget(bar, r.tabs_bar);

        let editor_focused = focused(Focus::Editor);
        let vim = self.editor_vim_label();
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
        if let Some(label) = vim {
            block = block.title_top(
                Line::styled(format!(" {label} "), Style::default().fg(theme.accent))
                    .right_aligned(),
            );
        }
        let inner = block.inner(r.editor);
        hits.push(r.editor, Target::Panel(Focus::Editor));
        f.render_widget(block, r.editor);
        let lang = self.language_of(self.tabs.active().id);
        let vim_on = self.keymap == Keymap::Vim;
        let vim_shared = &self.vim;
        let buttons_on = self.buttons_on();
        let spinner = self.spinner();
        let tab = self.tabs.active_mut();
        tab.sync_tokens(lang);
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
        hits.push(text_area, Target::EditorText);
        // The part the open RunPart dialog highlights, else vim's visual
        // selection.
        let visual = match &self.modal {
            Some(Modal::RunPart(st)) if st.tab == tab.id => st
                .items
                .get(st.selected)
                .and_then(|item| part_span(&tab.buffer, item)),
            _ => tab.vim.visual_span(&tab.buffer),
        };
        let run_marks = tab.gutter_marks();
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
                run_marks: &run_marks,
                spinner,
            },
            text_area,
            &mut tab.view,
        );
        self.editor_area = Some((tab.id, text_area));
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
            let bar = FindBar {
                state: find,
                theme,
                buttons: buttons_on,
                set: self.icons,
            };
            let cursor = bar.cursor(bar_area);
            bar.push_hits(bar_area, Some(Focus::Editor), &mut hits);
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
                run_marks: &[],
                spinner: "",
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
                        hits.push(rect, Target::CompletionList);
                        for (row, idx) in popup.item_rows(rect) {
                            hits.push(row, Target::CompletionItem(idx));
                        }
                        f.render_widget(popup, rect);
                    }
                }
            }
        }

        if let (Some(a), Some(which)) = (r.bottom, self.vis.bottom) {
            let bottom_focused = self.focus == Focus::Bottom && !modal_open;
            hits.push(a, Target::Panel(Focus::Bottom));
            match which {
                BottomTab::Result => f.render_widget(
                    ResultPanel {
                        results: &mut tab.results,
                        theme,
                        focused: bottom_focused,
                        bindings: &self.bindings,
                        hits: Some(&mut hits),
                    },
                    a,
                ),
                BottomTab::Output => f.render_widget(
                    OutputPanel {
                        state: &self.output,
                        focused: bottom_focused,
                        theme,
                        hits: Some(&mut hits),
                        show_state: !self.buttons_on(),
                    },
                    a,
                ),
                BottomTab::Ai => f.render_widget(self.ai_panel(bottom_focused, theme), a),
            }
        }
        // The dividers lie over the borders, in front of the panels; the
        // dock's titles, on its top border, in front of the divider there.
        push_dividers(&mut hits, &r);
        if let (Some(a), Some(which)) = (r.bottom, self.vis.bottom) {
            draw_bottom_titles(f, a, which, theme, &mut hits);
        }

        self.draw_buttons(f, &r, &mut hits);
        let icons = self.status_icons();
        let buttons = self.buttons_on();
        f.render_widget(
            StatusBar {
                left: self.status_left(),
                tail: self.status_tail(),
                theme,
                buttons: buttons.then_some(icons.as_slice()),
                set: self.icons,
                hovered: self.hovered(None),
                hits: buttons.then_some(&mut hits),
            },
            r.status,
        );

        if let Some(m) = &self.modal {
            let view = ModalView {
                modal: m,
                connections: &self.store.connections,
                theme,
                bindings: &self.bindings,
                buttons: self.buttons_on(),
                icons: self.icons,
            };
            let cursor = view.cursor(area);
            hits.push(view.rect(area), Target::Modal);
            for (i, rect) in view.items(area) {
                hits.push(rect, Target::ModalItem(i));
            }
            if self.mouse_enabled {
                for (h, rect) in view.field_rects(area) {
                    hits.push(rect, Target::ModalField(h));
                }
            }
            for (i, rect) in view.button_rects(area) {
                hits.push(rect, Target::ModalButton(i));
            }
            if let Some(rect) = view.close_rect(area) {
                hits.push(rect, Target::ModalClose);
            }
            f.render_widget(view, area);
            if let Some(pos) = cursor {
                f.set_cursor_position(pos);
            }
        }
        // The hovered button drawn inverted, whichever widget drew it (the
        // bars already do; the tabs' ×/+/●, the header and the find bar
        // do not). Not under a dialog or an overlay (`tip_at`).
        if let Some(h) = self.hover.filter(|_| self.modal.is_none()) {
            let enabled = hits
                .tip_at(h.rect.x, h.rect.y)
                .is_some_and(|(r, t)| r == h.rect && t.enabled);
            if enabled {
                let style = Style::default()
                    .fg(self.theme.on_accent)
                    .bg(self.theme.accent);
                f.buffer_mut().set_style(h.rect.intersection(area), style);
            }
        }
        // The tooltip, over everything: below a button on a top border,
        // above one on the status bar. None while a dialog is open.
        if let Some(h) = self.shown_hover().filter(|_| self.modal.is_none()) {
            let tip = hits
                .tip_at(h.rect.x, h.rect.y)
                .filter(|(r, _)| *r == h.rect)
                .map(|(_, t)| t.clone());
            if let Some(tip) = tip {
                f.render_widget(
                    Tooltip {
                        tip: &tip,
                        anchor: h.rect,
                        below: h.rect.y < r.status.y,
                        theme: &self.theme,
                    },
                    area,
                );
            }
        }
        self.hits = hits;
    }
}

/// Registers the movable dividers: the borders they lie on and, for the
/// ones that are two borders side by side, the neighbour too.
fn push_dividers(hits: &mut HitMap, r: &Rects) {
    let d = r.dividers;
    if let Some(left) = d.left {
        hits.push(left, Target::Divider(Divider::Left));
        // The editor's and the dock's left borders, right next to it.
        let body_end = r.status.y;
        let y = r.tabs_bar.y.saturating_add(1);
        let rest = Rect::new(left.right(), y, 1, body_end.saturating_sub(y));
        hits.push(rest, Target::Divider(Divider::Left));
    }
    if let Some(files) = d.files {
        hits.push(files, Target::Divider(Divider::Files));
        hits.push(
            Rect::new(files.x, files.bottom(), files.width, 1),
            Target::Divider(Divider::Files),
        );
    }
    if let Some(bottom) = d.bottom {
        hits.push(bottom, Target::Divider(Divider::Bottom));
        if bottom.y > r.editor.y {
            hits.push(
                Rect::new(bottom.x, bottom.y - 1, bottom.width, 1),
                Target::Divider(Divider::Bottom),
            );
        }
    }
}

/// The tab after `tab` in the dock: Result → Output → AI → Result.
fn next_bottom_tab(tab: BottomTab) -> BottomTab {
    match tab {
        BottomTab::Result => BottomTab::Output,
        BottomTab::Output => BottomTab::Ai,
        BottomTab::Ai => BottomTab::Result,
    }
}

/// The name of a dock too narrow for its three titles: only the active
/// tab's, right-aligned on the top border; a click shows the next tab.
fn draw_bottom_name(
    f: &mut Frame,
    dock: Rect,
    active: BottomTab,
    theme: &Theme,
    hits: &mut HitMap,
) {
    let name = tr(match active {
        BottomTab::Result => Msg::ResultTitleEmpty,
        BottomTab::Output => Msg::OutputTitle,
        BottomTab::Ai => Msg::AiTitle,
    });
    let Ok(w) = u16::try_from(name.width()) else {
        return;
    };
    // One border cell before the name, one (the corner) after it.
    if w + 4 > dock.width {
        return;
    }
    let x = dock.right() - 2 - w;
    let y = dock.y;
    let buf = f.buffer_mut();
    buf.set_string(x - 1, y, " ", Style::default());
    let style = Style::default()
        .fg(theme.accent)
        .add_modifier(Modifier::BOLD);
    buf.set_string(x, y, name, style);
    buf.set_string(x + w, y, " ", Style::default());
    hits.push(
        Rect::new(x, y, w, 1),
        Target::BottomTab(next_bottom_tab(active)),
    );
}

/// Narrowest dock that has room for its titles next to the panel's own.
const BOTTOM_TITLES_MIN: u16 = 70;

/// Draws the titles of the bottom dock's tabs (`Result │ Output │ AI`) on its
/// top border, right-aligned, and registers them as mouse targets.
fn draw_bottom_titles(
    f: &mut Frame,
    dock: Rect,
    active: BottomTab,
    theme: &Theme,
    hits: &mut HitMap,
) {
    if dock.height == 0 || dock.width < 4 {
        return;
    }
    if dock.width < BOTTOM_TITLES_MIN {
        draw_bottom_name(f, dock, active, theme, hits);
        return;
    }
    let tabs = [
        (BottomTab::Result, tr(Msg::ResultTitleEmpty)),
        (BottomTab::Output, tr(Msg::OutputTitle)),
        (BottomTab::Ai, tr(Msg::AiTitle)),
    ];
    let sep = " │ ";
    let total: usize =
        tabs.iter().map(|(_, t)| t.width()).sum::<usize>() + sep.width() * (tabs.len() - 1) + 2;
    let Ok(total) = u16::try_from(total) else {
        return;
    };
    // One border cell is left after the titles (the corner).
    let mut x = dock.right().saturating_sub(total + 1);
    let y = dock.y;
    // The panel drew its own title on the left; the titles are drawn only
    // where they leave it whole (one border cell between them).
    let left_end = (dock.x + 1..dock.right().saturating_sub(1))
        .rev()
        .find(|&cx| f.buffer_mut()[(cx, y)].symbol() != "─")
        .map_or(dock.x + 1, |cx| cx + 1);
    if left_end + 1 > x {
        return;
    }
    f.buffer_mut().set_string(x, y, " ", Style::default());
    x += 1;
    for (i, (tab, text)) in tabs.iter().enumerate() {
        if i > 0 {
            f.buffer_mut()
                .set_string(x, y, sep, Style::default().fg(theme.dim));
            x += sep.width() as u16;
        }
        let style = if *tab == active {
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.dim)
        };
        let w = text.width() as u16;
        f.buffer_mut().set_string(x, y, text, style);
        hits.push(Rect::new(x, y, w, 1), Target::BottomTab(*tab));
        x += w;
    }
    f.buffer_mut().set_string(x, y, " ", Style::default());
}
