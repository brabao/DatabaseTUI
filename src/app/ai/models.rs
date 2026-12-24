//! Which provider and model the AI tab uses: the `[ai]` one of
//! `config.toml` until the user picks another in the model list
//! ([`Modal::AiModels`]), which is kept in `session.toml`.
//!
//! A conversation belongs to the model its first question went to (what
//! the model returns, its reasoning included, only makes sense to itself):
//! picking another starts the active tab's conversation over, and the
//! other tabs go on with theirs until they start a new one.

use super::App;
use crate::ai::openrouter::ModelInfo;
use crate::ai::types::ProviderError;
use crate::app::event::AppEvent;
use crate::app::layout::BottomTab;
use crate::config::settings::{ProviderKind, ProviderSettings};
use crate::i18n::{tr, trf, Msg};
use crate::session::AiChoice;
use crate::ui::modal::{AiModelsState, CatalogState, Modal, ModelRow};
use crate::ui::statusbar::MessageLevel;

use super::key::KeyLookup;

/// A provider entry with the model to use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AiEntry {
    /// Its name in `[ai.providers]`.
    pub(super) name: String,
    /// Its settings; `model` is the one picked in the list, if any.
    pub(super) cfg: ProviderSettings,
}

impl AiEntry {
    /// `provider · model`, as the AI tab's header shows it.
    fn label(&self) -> String {
        format!("{} · {}", self.cfg.kind.name(), self.cfg.model)
    }
}

/// OpenRouter's catalog, asked when the list opens and kept until the app
/// closes.
#[derive(Debug, Default)]
pub(super) enum ModelCatalog {
    /// Not there: never asked, or the last try failed.
    #[default]
    Missing,
    /// On its way.
    Loading,
    /// Here.
    Ready(Vec<ModelInfo>),
}

/// `n` with at most `decimals` decimal places.
fn short(n: f64, decimals: usize) -> String {
    let s = format!("{n:.decimals$}");
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        s
    }
}

/// A count of tokens: `1M`, `262k`.
fn tokens(n: u64) -> String {
    if n >= 1_000_000 {
        // Rounded down: never more than the model takes.
        format!("{}M", short((n / 100_000) as f64 / 10.0, 1))
    } else if n >= 1000 {
        format!("{}k", n / 1000)
    } else {
        n.to_string()
    }
}

/// Prices per million input and output tokens: `2 / 10`.
fn price(p: Option<(f64, f64)>) -> String {
    match p {
        None => "—".to_string(),
        Some((0.0, 0.0)) => tr(Msg::AiModelsFree).to_string(),
        Some((input, output)) => format!("{} / {}", short(input, 3), short(output, 3)),
    }
}

impl App {
    /// What a new conversation uses: the model picked in the list, else
    /// the `[ai]` provider (`None` when that entry does not exist).
    pub(super) fn ai_next_entry(&self) -> Option<AiEntry> {
        let settings = &self.ai.settings;
        let picked = self.ai.choice.as_ref().and_then(|c| {
            let cfg = settings.providers.get(&c.provider)?;
            Some(AiEntry {
                name: c.provider.clone(),
                cfg: ProviderSettings {
                    model: c.model.clone(),
                    ..cfg.clone()
                },
            })
        });
        picked.or_else(|| {
            settings.active().map(|(name, cfg)| AiEntry {
                name: name.to_string(),
                cfg: cfg.clone(),
            })
        })
    }

    /// What the active tab's next question uses: its conversation's model,
    /// else [`App::ai_next_entry`].
    pub(super) fn ai_active_entry(&self) -> Option<AiEntry> {
        self.ai
            .convs
            .get(&self.tabs.active().id)
            .and_then(|c| c.entry.clone())
            .or_else(|| self.ai_next_entry())
    }

    /// The service the active tab's next question goes to.
    pub(super) fn ai_kind(&self) -> ProviderKind {
        self.ai_active_entry()
            .map_or(ProviderKind::Anthropic, |e| e.cfg.kind)
    }

    /// What the header says before the conversation's first question.
    pub(super) fn ai_next_label(&self) -> String {
        match self.ai_active_entry() {
            // The configured model alone, as always.
            Some(e) if e.cfg.kind == ProviderKind::Anthropic => e.cfg.model,
            Some(e) => e.label(),
            None => self.ai.settings.provider.clone(),
        }
    }

    /// The choice as `session.toml` keeps it.
    pub(in crate::app) fn ai_choice(&self) -> Option<AiChoice> {
        self.ai.choice.clone()
    }

    /// Brings back the choice of the last session, unless its provider is
    /// no longer in `config.toml`.
    pub(in crate::app) fn ai_restore_choice(&mut self, choice: Option<AiChoice>) {
        self.ai.choice = choice.filter(|c| self.ai.settings.providers.contains_key(&c.provider));
    }

    /// The `[ai.providers]` entry the catalog's models are asked through:
    /// `openrouter`, else the first of that kind.
    fn ai_router_entry(&self) -> Option<String> {
        let of_kind = |cfg: &ProviderSettings| cfg.kind == ProviderKind::OpenRouter;
        let all = &self.ai.settings.providers;
        let id = ProviderKind::OpenRouter.id();
        if all.get(id).is_some_and(of_kind) {
            return Some(id.to_string());
        }
        all.iter()
            .find(|(_, cfg)| of_kind(cfg))
            .map(|(name, _)| name.clone())
    }

    /// The list: the configured entries (Anthropic's first), then the
    /// catalog. The model in use is there even if neither has it.
    fn ai_model_rows(&self) -> Vec<ModelRow> {
        let current = self.ai_active_entry();
        let router = self.ai_router_entry();
        let catalog: &[ModelInfo] = match &self.ai.catalog {
            ModelCatalog::Ready(models) if router.is_some() => models,
            _ => &[],
        };
        let is_current = |name: &str, model: &str| {
            current
                .as_ref()
                .is_some_and(|e| e.name == name && e.cfg.model == model)
        };
        let mut entries: Vec<AiEntry> = self
            .ai
            .settings
            .providers
            .iter()
            .map(|(name, cfg)| AiEntry {
                name: name.clone(),
                cfg: cfg.clone(),
            })
            .collect();
        if let Some(e) = &current {
            if !entries.contains(e) {
                entries.push(e.clone());
            }
        }
        entries.sort_by_key(|e| e.cfg.kind != ProviderKind::Anthropic);
        let configured = entries.into_iter().filter_map(|e| {
            let in_router = router.as_deref() == Some(e.name.as_str());
            let known = catalog.iter().find(|m| m.id == e.cfg.model);
            if in_router && known.is_some() {
                return None;
            }
            let anthropic = e.cfg.kind == ProviderKind::Anthropic;
            Some(ModelRow {
                current: is_current(&e.name, &e.cfg.model),
                recommended: false,
                label: if in_router {
                    e.cfg.model.clone()
                } else if e.name == e.cfg.kind.id() {
                    e.label()
                } else {
                    format!("{} · {}", e.name, e.cfg.model)
                },
                context: known
                    .and_then(|m| m.context)
                    .map_or_else(String::new, tokens),
                price: if anthropic {
                    tr(Msg::AiModelsDirect).to_string()
                } else {
                    price(known.and_then(|m| m.price))
                },
                provider: e.name,
                model: e.cfg.model,
            })
        });
        let listed = catalog.iter().map(|m| {
            let provider = router.clone().unwrap_or_default();
            ModelRow {
                current: is_current(&provider, &m.id),
                recommended: m.recommended(),
                label: m.id.clone(),
                context: m.context.map_or_else(String::new, tokens),
                price: price(m.price),
                provider,
                model: m.id.clone(),
            }
        });
        configured.chain(listed).collect()
    }

    /// "AI: choose the model": opens the list, asking OpenRouter for its
    /// models when they are not here yet.
    pub(in crate::app) fn ai_choose_model(&mut self) {
        self.focus_ai();
        if self.modal.is_some() {
            return;
        }
        if matches!(self.ai.catalog, ModelCatalog::Missing) && self.ai_router_entry().is_some() {
            self.ai.catalog = ModelCatalog::Loading;
            let factory = self.ai.factory.clone();
            let events = self.events.clone();
            self.rt.spawn(async move {
                let models = factory.openrouter_models().await;
                let _ = events.send(AppEvent::AiModelsLoaded(models));
            });
        }
        let state = if matches!(self.ai.catalog, ModelCatalog::Loading) {
            CatalogState::Loading
        } else {
            CatalogState::Ready
        };
        self.modal = Some(Modal::AiModels(AiModelsState::new(
            self.ai_model_rows(),
            state,
        )));
    }

    /// OpenRouter's models came, or why they did not (the next time the
    /// list opens asks again).
    pub(in crate::app) fn on_ai_models_loaded(
        &mut self,
        models: Result<Vec<ModelInfo>, ProviderError>,
    ) {
        let state = match models {
            Ok(models) => {
                self.ai.catalog = ModelCatalog::Ready(models);
                CatalogState::Ready
            }
            Err(e) => {
                self.ai.catalog = ModelCatalog::Missing;
                CatalogState::Failed(e.localized())
            }
        };
        let rows = self.ai_model_rows();
        if let Some(Modal::AiModels(st)) = &mut self.modal {
            st.update(rows, state);
        }
    }

    /// The list's `Enter`: uses the highlighted model from now on. The
    /// active tab's conversation starts over when it is another's (an open
    /// transaction of its agent is asked about first), and a provider
    /// without a key asks for it.
    pub(in crate::app) fn ai_model_picked(&mut self) {
        let Some(Modal::AiModels(st)) = &self.modal else {
            return;
        };
        let Some(row) = st.chosen() else {
            return;
        };
        let choice = AiChoice {
            provider: row.provider.clone(),
            model: row.model.clone(),
        };
        self.modal = None;
        // The model of `config.toml` is no choice: a later change there
        // counts.
        let configured = self
            .ai
            .settings
            .active()
            .is_some_and(|(name, cfg)| name == choice.provider && cfg.model == choice.model);
        self.ai.choice = (!configured).then_some(choice);
        let Some(entry) = self.ai_next_entry() else {
            return;
        };
        self.set_status(
            trf(Msg::AiModelChosen, &[("model", &entry.label())]),
            MessageLevel::Info,
        );
        let kind = entry.cfg.kind;
        let other = self
            .ai
            .convs
            .get(&self.tabs.active().id)
            .and_then(|c| c.entry.as_ref())
            .is_some_and(|e| *e != entry);
        if other {
            self.ai_new_conversation();
        }
        self.ai.ask_key = None;
        if self.ai_has_key(kind) {
            return;
        }
        if self.ai_lookup(kind) == KeyLookup::Done {
            self.ai_open_key_dialog(false);
        } else {
            // Once the keyring says that it has none.
            self.ai.ask_key = Some(kind);
        }
    }

    /// Whether the AI tab is on screen.
    pub(super) fn ai_shown(&self) -> bool {
        self.vis.bottom == Some(BottomTab::Ai)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_short() {
        for (n, s) in [
            (1_000_000, "1M"),
            (1_048_576, "1M"),
            (1_050_000, "1M"),
            (1_290_000, "1.2M"),
            (10_000_000, "10M"),
            (262_144, "262k"),
            (999, "999"),
        ] {
            assert_eq!(tokens(n), s);
        }
        assert_eq!(price(Some((0.075, 0.3))), "0.075 / 0.3");
        assert_eq!(price(Some((10.0, 100.0))), "10 / 100");
        assert_eq!(price(Some((1.25, 0.0))), "1.25 / 0");
        assert_eq!(price(None), "—");
    }
}
