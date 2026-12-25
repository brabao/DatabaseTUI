//! The list of AI models to choose from: a search line, one row per model
//! with its context and price, and a last line that explains the marks (or
//! says that the OpenRouter models are loading or did not come).

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use super::{cut, edit_text, ModalOutcome};
use crate::i18n::{tr, Msg};
use crate::ui::theme::Theme;

/// Width of the dialog.
pub(super) const AI_MODELS_WIDTH: u16 = 76;
/// Most models shown at once.
const ITEMS: usize = 12;
/// The lines above the models: the search and the column titles.
const HEAD: usize = 2;
/// Height of the dialog: the head, the models, the last line, the borders.
pub(super) const AI_MODELS_HEIGHT: u16 = (HEAD + ITEMS + 1 + 2) as u16;
/// Columns of the marks before a name.
const MARKS: usize = 3;
/// Columns of the context and the price.
const CONTEXT: usize = 9;
const PRICE: usize = 16;

/// One model of the list, its numbers ready to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelRow {
    /// The `[ai.providers]` entry it is asked through.
    pub provider: String,
    /// The model id, as the provider takes it.
    pub model: String,
    /// The name shown (and searched).
    pub label: String,
    /// The tokens it can read, as shown.
    pub context: String,
    /// Its price, as shown.
    pub price: String,
    /// The active tab's conversation uses it.
    pub current: bool,
    /// It is one of the models known to work well.
    pub recommended: bool,
    /// Its provider has no key yet, as far as the app knows: a search
    /// lists it after those that can answer now.
    pub no_key: bool,
}

/// Where the models asked for stand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CatalogState {
    /// On its way.
    Loading,
    /// All there is is listed.
    Ready,
    /// Something did not come (what and why).
    Failed(String),
}

/// State of [`Modal::AiModels`](super::Modal::AiModels).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiModelsState {
    /// Text typed so far.
    pub query: String,
    /// The models, in display order.
    rows: Vec<ModelRow>,
    /// Indices of the `rows` that match `query`, best first.
    matches: Vec<usize>,
    /// Highlighted index within `matches`.
    pub(super) selected: usize,
    /// Where the catalog stands.
    catalog: CatalogState,
    /// The provider entry in use, highlighted when the list opens if it
    /// has no model yet.
    provider: String,
    /// The user moved or typed: the highlight is theirs.
    touched: bool,
}

impl AiModelsState {
    /// The list of `rows`, the one in use (else the first of `provider`)
    /// highlighted.
    pub fn new(rows: Vec<ModelRow>, catalog: CatalogState, provider: String) -> AiModelsState {
        let mut st = AiModelsState {
            query: String::new(),
            matches: (0..rows.len()).collect(),
            rows,
            selected: 0,
            catalog,
            provider,
            touched: false,
        };
        st.highlight();
        st
    }

    /// Highlights the model in use, else the first of the provider in use.
    fn highlight(&mut self) {
        let first = |test: &dyn Fn(&ModelRow) -> bool| {
            self.matches.iter().position(|&i| test(&self.rows[i]))
        };
        self.selected = first(&|r| r.current)
            .or_else(|| first(&|r| r.provider == self.provider))
            .unwrap_or(0);
    }

    /// The catalog came (or failed): shows `rows`, keeping the search and
    /// the highlighted model.
    pub fn update(&mut self, rows: Vec<ModelRow>, catalog: CatalogState) {
        let kept = self.chosen().map(|r| (r.provider.clone(), r.model.clone()));
        self.rows = rows;
        self.catalog = catalog;
        self.search();
        if !self.touched {
            self.highlight();
        } else if let Some((provider, model)) = kept {
            self.selected = self
                .matches
                .iter()
                .position(|&i| self.rows[i].provider == provider && self.rows[i].model == model)
                .unwrap_or(0);
        }
    }

    /// The highlighted model.
    pub fn chosen(&self) -> Option<&ModelRow> {
        self.matches.get(self.selected).map(|&i| &self.rows[i])
    }

    /// How many models the list shows.
    pub(super) fn len(&self) -> usize {
        self.matches.len()
    }

    /// The user clicked or scrolled to match number `at`.
    pub(super) fn select(&mut self, at: usize) {
        self.selected = at;
        self.touched = true;
    }

    /// Recomputes the matches of the search; the best is highlighted.
    fn search(&mut self) {
        let labels = self.rows.iter().map(|r| r.label.as_str());
        self.matches = crate::fuzzy::rank(self.query.trim(), labels);
        if !self.query.trim().is_empty() {
            // Stable: the best matches stay first among their own.
            self.matches.sort_by_key(|&i| self.rows[i].no_key);
        }
        self.selected = 0;
    }

    /// Pasted text goes to the search.
    pub(super) fn paste(&mut self, text: &str) {
        self.touched = true;
        self.query.extend(text.chars().filter(|c| !c.is_control()));
        self.search();
    }

    /// The dialog's keys (`Esc` is handled by every dialog).
    pub(super) fn handle_key(&mut self, key: &KeyEvent) -> ModalOutcome {
        self.touched = true;
        let last = self.matches.len().saturating_sub(1);
        match key.code {
            KeyCode::Up => self.selected = self.selected.saturating_sub(1),
            KeyCode::Down => self.selected = (self.selected + 1).min(last),
            KeyCode::PageUp => self.selected = self.selected.saturating_sub(ITEMS),
            KeyCode::PageDown => self.selected = (self.selected + ITEMS).min(last),
            KeyCode::Enter if self.chosen().is_some() => return ModalOutcome::AiModelPicked,
            _ => {
                if edit_text(&mut self.query, key) {
                    self.search();
                }
            }
        }
        ModalOutcome::Stay
    }

    /// The models on screen in a dialog of `height` inner lines: the first
    /// one's index and how many, below [`HEAD`] lines.
    pub(super) fn window(&self, height: usize) -> (usize, usize, usize) {
        let room = height.saturating_sub(HEAD + 1).clamp(1, ITEMS);
        let first = (self.selected + 1).saturating_sub(room);
        (first, room.min(self.matches.len() - first), HEAD)
    }

    /// The dialog's text, for `width` columns and `height` lines.
    pub(super) fn lines(&self, t: &Theme, width: usize, height: usize) -> Vec<Line<'static>> {
        let dim = Style::default().fg(t.dim);
        let text = Style::default().fg(t.text);
        let name_room = width.saturating_sub(MARKS + CONTEXT + PRICE).max(1);
        let columns = |context: &str, price: &str| {
            format!("{}{}", right(context, CONTEXT), right(price, PRICE))
        };
        let mut out = vec![
            Line::styled(format!("> {}", self.query), text),
            Line::styled(
                format!(
                    "{}{}",
                    " ".repeat(MARKS + name_room),
                    columns(tr(Msg::AiModelsContext), tr(Msg::AiModelsPrice))
                ),
                dim,
            ),
        ];
        let (first, shown, _) = self.window(height);
        for (at, &i) in self.matches.iter().enumerate().skip(first).take(shown) {
            let row = &self.rows[i];
            let selected = at == self.selected;
            let style = |st: Style| {
                if selected {
                    st.bg(t.selection_bg).add_modifier(Modifier::BOLD)
                } else {
                    st
                }
            };
            let name = cut(&row.label, name_room);
            let pad = " ".repeat(name_room.saturating_sub(name.width()));
            out.push(Line::from(vec![
                Span::styled(
                    if row.current { "●" } else { " " },
                    style(Style::default().fg(t.ok)),
                ),
                Span::styled(
                    if row.recommended { "★ " } else { "  " },
                    style(Style::default().fg(t.accent)),
                ),
                Span::styled(format!("{name}{pad}"), style(text)),
                Span::styled(
                    columns(&row.context, &row.price),
                    style(if selected { text } else { dim }),
                ),
            ]));
        }
        if self.matches.is_empty() {
            out.push(Line::styled(tr(Msg::PaletteNoMatch), dim));
        }
        // The last line stays at the bottom.
        out.resize(height.saturating_sub(1).max(out.len()), Line::default());
        out.push(match &self.catalog {
            CatalogState::Loading => Line::styled(tr(Msg::AiModelsLoading), dim),
            CatalogState::Ready => Line::styled(cut(tr(Msg::AiModelsLegend), width), dim),
            CatalogState::Failed(why) => {
                let why = why.split_whitespace().collect::<Vec<_>>().join(" ");
                Line::styled(cut(&why, width), Style::default().fg(t.warning))
            }
        });
        out
    }
}

/// `text` at the right of `width` columns (cut when longer).
fn right(text: &str, width: usize) -> String {
    let text = cut(text, width.saturating_sub(1));
    format!("{}{text}", " ".repeat(width.saturating_sub(text.width())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyModifiers;

    fn row(model: &str, current: bool) -> ModelRow {
        ModelRow {
            provider: "openrouter".into(),
            model: model.into(),
            label: model.into(),
            context: "1M".into(),
            price: "2 / 10".into(),
            current,
            recommended: false,
            no_key: false,
        }
    }

    fn rows(n: usize) -> Vec<ModelRow> {
        (0..n).map(|i| row(&format!("a/m{i:02}"), false)).collect()
    }

    fn press(st: &mut AiModelsState, code: KeyCode) -> ModalOutcome {
        st.handle_key(&KeyEvent::new(code, KeyModifiers::NONE))
    }

    fn chosen(st: &AiModelsState) -> &str {
        &st.chosen().unwrap().model
    }

    /// The same model with and without a key: the one that answers now.
    #[test]
    fn a_search_prefers_the_providers_with_a_key() {
        let direct = ModelRow {
            no_key: true,
            ..row("xAI · grok-4.7", false)
        };
        let mut st = AiModelsState::new(
            vec![direct, row("x-ai/grok-4.7", false)],
            CatalogState::Ready,
            String::new(),
        );
        assert_eq!(chosen(&st), "xAI · grok-4.7");
        st.paste("grok");
        assert_eq!(chosen(&st), "x-ai/grok-4.7");
        assert_eq!(st.len(), 2);
    }

    /// Ollama in use without a model yet: its first one, once it comes.
    #[test]
    fn the_first_model_of_the_provider_in_use_is_highlighted() {
        let local = ModelRow {
            provider: "ollama".into(),
            ..row("qwen3:4b", false)
        };
        let open = || AiModelsState::new(rows(3), CatalogState::Loading, "ollama".into());
        let all = || [rows(3), vec![local.clone()], rows(5)].concat();
        let mut st = open();
        assert_eq!(chosen(&st), "a/m00");
        st.update(all(), CatalogState::Ready);
        assert_eq!(chosen(&st), "qwen3:4b");
        // Not under a user who already moved.
        let mut st = open();
        press(&mut st, KeyCode::Down);
        st.update(all(), CatalogState::Ready);
        assert_eq!(chosen(&st), "a/m01");
    }

    #[test]
    fn the_model_in_use_is_highlighted_first() {
        let mut all = rows(30);
        all[20].current = true;
        let st = AiModelsState::new(all, CatalogState::Ready, String::new());
        assert_eq!(chosen(&st), "a/m20");
        // And it is on screen.
        let (first, shown, _) = st.window(15);
        assert!((first..first + shown).contains(&20), "{first} {shown}");
    }

    #[test]
    fn keys_move_within_the_matches() {
        let mut st = AiModelsState::new(rows(30), CatalogState::Ready, String::new());
        press(&mut st, KeyCode::Up);
        assert_eq!(chosen(&st), "a/m00");
        press(&mut st, KeyCode::PageDown);
        press(&mut st, KeyCode::Down);
        assert_eq!(chosen(&st), "a/m13");
        for _ in 0..5 {
            press(&mut st, KeyCode::PageDown);
        }
        assert_eq!(chosen(&st), "a/m29");
        assert_eq!(press(&mut st, KeyCode::Enter), ModalOutcome::AiModelPicked);
        press(&mut st, KeyCode::Char('7'));
        assert_eq!(chosen(&st), "a/m07");
        press(&mut st, KeyCode::Char('x'));
        assert_eq!(st.len(), 0);
        assert_eq!(press(&mut st, KeyCode::Enter), ModalOutcome::Stay);
    }

    #[test]
    fn new_rows_keep_the_search_and_the_highlight() {
        let mut st = AiModelsState::new(rows(3), CatalogState::Loading, String::new());
        st.paste("m0\n");
        press(&mut st, KeyCode::Down);
        assert_eq!(chosen(&st), "a/m01");
        let mut more = vec![row("b/other", false), row("c/m0", false)];
        more.extend(rows(3));
        st.update(more, CatalogState::Ready);
        assert_eq!(st.query, "m0");
        assert_eq!(st.len(), 4);
        assert_eq!(chosen(&st), "a/m01");
    }

    /// Every line fits, at any size, and the window follows the highlight.
    #[test]
    fn lines_fit_and_follow_the_highlight() {
        let t = Theme::default();
        let mut all = rows(30);
        all[29].label = "x".repeat(200);
        let why = CatalogState::Failed("a very long reason\nin two lines ".repeat(9));
        for (width, height) in [(72, 15), (30, 6), (20, 3)] {
            let mut st = AiModelsState::new(all.clone(), why.clone(), String::new());
            for _ in 0..30 {
                let lines = st.lines(&t, width, height);
                assert!(
                    lines
                        .iter()
                        .all(|l| l.width() <= width.max(MARKS + 1 + CONTEXT + PRICE)),
                    "{width}x{height}"
                );
                let (first, shown, _) = st.window(height);
                assert!((first..first + shown).contains(&st.selected));
                press(&mut st, KeyCode::Down);
            }
        }
    }
}
