//! Formatting the active tab's SQL (design §6.6.5): which lines, how the
//! text is swapped in (one undo step, only where it changed), where the
//! cursor goes and what the status bar says.

use std::ops::Range;

use super::{App, Focus};
use crate::config::settings::Keymap;
use crate::editor::buffer::Pos;
use crate::format::{format, FormatOptions, Indent};
use crate::i18n::{tr, trf, Msg};
use crate::lang::Language;
use crate::ui::statusbar::MessageLevel;

impl App {
    /// Formats the active tab.
    ///
    /// `None` formats the selection (vim's visual one included), extended to
    /// whole lines, or the whole file when nothing is selected. `Some(lines)`
    /// formats exactly those lines (a range of line indexes, end exclusive),
    /// as the vim `=` operator asks. The first formatted line's indentation
    /// is the base of all of them, except when the whole file is formatted.
    ///
    /// The text is replaced only between the first and the last character
    /// that differ, as one undo step; the cursor stays on the same token
    /// (see [`crate::format::map_offset`]). A tab without a connection
    /// formats with the generic dialect. Lines whose first one starts inside
    /// a string, quoted identifier, comment or dollar body are refused:
    /// nothing changes (no undo step) and the status bar says why; the
    /// whole file is never refused. A tab in a language other than SQL (the
    /// MongoDB shell) is left as it is. In the vim keymap the tab first
    /// goes back to normal mode (ending an insert, a visual selection and any
    /// snippet session). Sets the status message.
    pub fn format_active(&mut self, lines: Option<Range<usize>>) {
        let id = self.tabs.active().id;
        let name = self.tabs.active().title.clone();
        let lang = self.language_of(id);
        let dialect = match lang {
            Language::Sql(d) => d,
            // The formatter reads SQL only.
            Language::MongoShell => {
                self.set_status(tr(Msg::MongoFormatSqlOnly), MessageLevel::Info);
                return;
            }
        };
        let fs = self.format_settings.clone();
        let selected = if lines.is_none() {
            self.tabs.active().selected_lines()
        } else {
            None
        };
        if self.keymap == Keymap::Vim {
            // Out of a visual selection or an insert, and out of a snippet
            // session, before the text moves under them (the selection was
            // read above: leaving visual drops it).
            self.end_snippet(id);
            let tab = self.tabs.active_mut();
            tab.vim.reset(&mut self.vim, &mut tab.buffer);
        }
        let tab = self.tabs.active_mut();
        let count = tab.buffer.line_count();
        let whole = lines.is_none() && selected.is_none();
        let range = lines.or(selected).unwrap_or(0..count);
        if range.start >= count || range.end <= range.start {
            return;
        }
        let (first, last) = (range.start, range.end.min(count) - 1);
        if !whole {
            // Lexed from its first line, a range that starts inside a
            // string, quoted identifier, comment or dollar body would read
            // that token's text as SQL and rewrite it: refused. A range
            // that ends inside one keeps it whole (one verbatim token).
            tab.sync_tokens(lang);
            if tab
                .tokens
                .line_start_state(first)
                .is_some_and(|s| !s.is_normal())
            {
                self.set_status(tr(Msg::FormatStartsInsideToken), MessageLevel::Warning);
                return;
            }
        }
        let s = &tab.settings;
        let mut opts = FormatOptions {
            indent: Indent {
                tabs: s.indent_tabs,
                size: s.indent_size,
                tab_width: s.tab_width,
            },
            max_line_length: s.line_limit(fs.max_line_length),
            keyword_case: fs.keyword_case,
            lines_between_statements: fs.lines_between_statements,
            base_indent: String::new(),
        };
        let buf = &mut tab.buffer;
        let a = buf.char_index(Pos {
            line: first,
            col: 0,
        });
        let b = buf.char_index(Pos {
            line: last,
            col: buf.line_len(last),
        });
        let src = buf.slice_chars(a, b);
        if !whole {
            opts.base_indent = buf
                .line(first)
                .chars()
                .take_while(|c| matches!(c, ' ' | '\t'))
                .collect();
        }
        let outcome = format(&src, dialect, &opts);
        let (msg, level) = if outcome.formatted == 0 {
            // Nothing supported (or no statement at all): leave the text.
            let msg = if outcome.skipped > 0 {
                tr(Msg::NothingToFormat).to_string()
            } else {
                tr(Msg::AlreadyFormatted).to_string()
            };
            (msg, MessageLevel::Info)
        } else if outcome.text == src {
            (tr(Msg::AlreadyFormatted).to_string(), MessageLevel::Info)
        } else {
            // The cursor: on the same token inside the formatted lines,
            // shifted with the text after them, untouched before them.
            let cursor = buf.char_index(buf.cursor());
            let old: Vec<char> = src.chars().collect();
            let new: Vec<char> = outcome.text.chars().collect();
            let new_cursor = if cursor < a {
                cursor
            } else if cursor > b {
                cursor - old.len() + new.len()
            } else {
                let at = src
                    .char_indices()
                    .nth(cursor - a)
                    .map_or(src.len(), |(i, _)| i);
                let mapped = crate::format::map_offset(&src, &outcome.text, dialect, at);
                a + outcome.text[..mapped].chars().count()
            };
            // Only between the first and the last differing char.
            let prefix = old.iter().zip(&new).take_while(|(x, y)| x == y).count();
            let max_suffix = old.len().min(new.len()) - prefix;
            let suffix = old
                .iter()
                .rev()
                .zip(new.iter().rev())
                .take(max_suffix)
                .take_while(|(x, y)| x == y)
                .count();
            let replacement: String = new[prefix..new.len() - suffix].iter().collect();
            buf.begin_group();
            buf.replace_chars(a + prefix, a + old.len() - suffix, &replacement, new_cursor);
            buf.end_group();
            buf.clear_selection();
            tab.completion = None;
            let msg = if outcome.skipped > 0 {
                trf(Msg::FormattedSkipped, &[("n", &outcome.skipped)])
            } else if self.focus == Focus::Editor {
                tr(Msg::Formatted).to_string()
            } else {
                // Asked from a panel: say which tab it was.
                trf(Msg::FormattedTab, &[("name", &name)])
            };
            (msg, MessageLevel::Info)
        };
        self.set_status(msg, level);
    }
}
