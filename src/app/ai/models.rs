//! Which provider and model the AI tab uses: the `[ai]` one of
//! `config.toml` until the user picks another in the model list
//! ([`Modal::AiModels`]), which is kept in `session.toml`.
//!
//! A conversation belongs to the model its first question went to (what
//! the model returns, its reasoning included, only makes sense to itself):
//! picking another starts the active tab's conversation over, and the
//! other tabs go on with theirs until they start a new one.

use super::App;
use crate::ai::ollama::LocalModel;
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
        if self.cfg.model.is_empty() {
            return self.cfg.kind.name().to_string();
        }
        format!("{} · {}", self.cfg.kind.name(), self.cfg.model)
    }
}

/// OpenRouter's catalog, asked when the list opens and kept until the app
/// closes.
#[derive(Debug, Default)]
pub(super) enum ModelCatalog {
    /// Never asked.
    #[default]
    Missing,
    /// The last try failed (why); the next time the list opens tries again.
    Failed(String),
    /// On its way.
    Loading,
    /// Here.
    Ready(Vec<ModelInfo>),
}

/// The models of an Ollama server, asked the first time the AI tab uses it
/// and every time the list opens: they are installed and removed outside
/// the app.
#[derive(Debug, Default)]
pub(super) struct LocalModels {
    /// An answer is on its way.
    loading: bool,
    /// The editor tab whose question waits for it.
    waiting: Option<u64>,
    /// The models as last told (`None`: never).
    models: Option<Vec<LocalModel>>,
    /// Why the last answer did not come.
    error: Option<ProviderError>,
}

impl LocalModels {
    /// Those that can run the agent.
    fn usable(&self) -> impl Iterator<Item = &LocalModel> {
        self.models.iter().flatten().filter(|m| m.tools)
    }
}

/// Whether `a` and `b` name the same Ollama model: `x` is `x:latest`.
fn same_local(a: &str, b: &str) -> bool {
    let bare = |m: &str| m.strip_suffix(":latest").unwrap_or(m).to_string();
    bare(a) == bare(b)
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

    /// The list: the configured entries by service, each with the other
    /// models it offers, then OpenRouter's catalog. The model in use is
    /// there even if none has it.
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
        let mut entries: Vec<AiEntry> = Vec::new();
        for (name, cfg) in &self.ai.settings.providers {
            let mut models: Vec<&str> = Vec::new();
            if !cfg.model.is_empty() {
                models.push(&cfg.model);
            }
            if let Some(e) = current.as_ref().filter(|e| e.name == *name) {
                if !e.cfg.model.is_empty() && e.cfg.model != cfg.model {
                    models.push(&e.cfg.model);
                }
            }
            if name == cfg.kind.id() {
                for m in cfg.kind.suggested_models() {
                    if !models.contains(m) {
                        models.push(m);
                    }
                }
            }
            for m in self.ai.local.get(name).iter().flat_map(|l| l.usable()) {
                if !models.iter().any(|have| same_local(have, &m.name)) {
                    models.push(&m.name);
                }
            }
            entries.extend(models.into_iter().map(|model| AiEntry {
                name: name.clone(),
                cfg: ProviderSettings {
                    model: model.to_string(),
                    ..cfg.clone()
                },
            }));
        }
        // Stable: the entries of a service keep their order.
        entries.sort_by_key(|e| ProviderKind::ALL.iter().position(|k| *k == e.cfg.kind));
        let configured = entries.into_iter().filter_map(|e| {
            let in_router = router.as_deref() == Some(e.name.as_str());
            let kind = e.cfg.kind;
            // OpenRouter lists the models of the direct keys too.
            let id = match kind {
                ProviderKind::OpenAi => format!("openai/{}", e.cfg.model),
                ProviderKind::XAi => format!("x-ai/{}", e.cfg.model),
                _ => e.cfg.model.clone(),
            };
            let known = catalog
                .iter()
                .find(|m| kind != ProviderKind::Ollama && m.id == id);
            if in_router && known.is_some() {
                return None;
            }
            Some(ModelRow {
                current: is_current(&e.name, &e.cfg.model),
                recommended: false,
                no_key: !self.ai_has_key(kind),
                label: if in_router {
                    e.cfg.model.clone()
                } else if e.name == kind.id() {
                    e.label()
                } else {
                    format!("{} · {}", e.name, e.cfg.model)
                },
                context: known
                    .and_then(|m| m.context)
                    .map_or_else(String::new, tokens),
                price: match kind {
                    ProviderKind::Anthropic | ProviderKind::OpenAi | ProviderKind::XAi => {
                        tr(Msg::AiModelsDirect).to_string()
                    }
                    ProviderKind::Ollama if self.ai_runs_in_cloud(&e) == Some(true) => {
                        tr(Msg::AiModelsCloud).to_string()
                    }
                    ProviderKind::Ollama => tr(Msg::AiModelsLocal).to_string(),
                    ProviderKind::OpenRouter => price(known.and_then(|m| m.price)),
                },
                provider: e.name,
                model: e.cfg.model,
            })
        });
        let router_no_key = !self.ai_has_key(ProviderKind::OpenRouter);
        let listed = catalog.iter().map(|m| {
            let provider = router.clone().unwrap_or_default();
            ModelRow {
                current: is_current(&provider, &m.id),
                recommended: m.recommended(),
                no_key: router_no_key,
                label: m.id.clone(),
                context: m.context.map_or_else(String::new, tokens),
                price: price(m.price),
                provider,
                model: m.id.clone(),
            }
        });
        configured.chain(listed).collect()
    }

    /// What the list's last line says of the models asked for.
    fn ai_catalog_state(&self) -> CatalogState {
        let failed = |provider: &str, msg: &str| {
            trf(
                Msg::AiModelsFailed,
                &[("provider", &provider), ("msg", &msg)],
            )
        };
        let mut said = Vec::new();
        match &self.ai.catalog {
            ModelCatalog::Loading => return CatalogState::Loading,
            ModelCatalog::Failed(why) => said.push(failed(ProviderKind::OpenRouter.name(), why)),
            ModelCatalog::Missing | ModelCatalog::Ready(_) => {}
        }
        let used = self.ai_active_entry();
        for (name, cfg) in &self.ai.settings.providers {
            let Some(local) = self.ai.local.get(name) else {
                continue;
            };
            // Most people have no Ollama: only who uses it is told that it
            // does not answer.
            let uses = used.as_ref().is_some_and(|e| e.name == *name)
                || local.models.is_some()
                || *cfg != ProviderSettings::of(ProviderKind::Ollama);
            match &local.error {
                Some(e @ ProviderError::NotRunning(_)) if uses => said.push(e.localized()),
                Some(ProviderError::NotRunning(_)) => {}
                Some(e) => said.push(failed(name, &e.localized())),
                None if !local.loading && local.usable().next().is_none() => {
                    said.push(failed(cfg.kind.name(), tr(Msg::AiModelsNoneLocal)));
                }
                None => {}
            }
        }
        if said.is_empty() {
            CatalogState::Ready
        } else {
            CatalogState::Failed(said.join(" · "))
        }
    }

    /// "AI: choose the model": opens the list, asking OpenRouter for its
    /// models when they are not here yet and the Ollama servers for theirs.
    pub(in crate::app) fn ai_choose_model(&mut self) {
        self.focus_ai();
        if self.modal.is_some() {
            return;
        }
        let ask = matches!(
            self.ai.catalog,
            ModelCatalog::Missing | ModelCatalog::Failed(_)
        );
        if ask && self.ai_router_entry().is_some() {
            self.ai.catalog = ModelCatalog::Loading;
            let factory = self.ai.factory.clone();
            let events = self.events.clone();
            self.rt.spawn(async move {
                let models = factory.openrouter_models().await;
                let _ = events.send(AppEvent::AiModelsLoaded(models));
            });
        }
        let servers: Vec<(String, String)> = (self.ai.settings.providers.iter())
            .filter(|(_, cfg)| cfg.kind == ProviderKind::Ollama)
            .map(|(name, cfg)| (name.clone(), cfg.base_url.clone()))
            .collect();
        for (name, url) in servers {
            self.ai_fetch_local(name, url);
        }
        let used = self.ai_active_entry().map(|e| e.name);
        self.modal = Some(Modal::AiModels(AiModelsState::new(
            self.ai_model_rows(),
            self.ai_catalog_state(),
            used.unwrap_or_default(),
        )));
    }

    /// OpenRouter's models came, or why they did not (the next time the
    /// list opens asks again).
    pub(in crate::app) fn on_ai_models_loaded(
        &mut self,
        models: Result<Vec<ModelInfo>, ProviderError>,
    ) {
        self.ai.catalog = match models {
            Ok(models) => ModelCatalog::Ready(models),
            Err(e) => ModelCatalog::Failed(e.localized()),
        };
        self.ai_refresh_list();
    }

    /// Asks the Ollama server of `entry` for its models, unless the answer
    /// is on its way.
    fn ai_fetch_local(&mut self, entry: String, url: String) {
        let local = self.ai.local.entry(entry.clone()).or_default();
        if std::mem::replace(&mut local.loading, true) {
            return;
        }
        local.error = None;
        let factory = self.ai.factory.clone();
        let events = self.events.clone();
        self.rt.spawn(async move {
            let models = factory.ollama_models(&url).await;
            let _ = events.send(AppEvent::AiLocalModelsLoaded(entry, models));
        });
    }

    /// With the AI tab shown and Ollama in use, asks its server (once) for
    /// its models, so that they are known before the first question.
    pub(super) fn ai_prefetch_local(&mut self) {
        let Some(e) = self.ai_active_entry() else {
            return;
        };
        if e.cfg.kind == ProviderKind::Ollama && !self.ai.local.contains_key(&e.name) {
            self.ai_fetch_local(e.name, e.cfg.base_url);
        }
    }

    /// Whether the model of `e` is one that an Ollama server passes on to a
    /// cloud; `None` when its server has not told yet.
    pub(super) fn ai_runs_in_cloud(&self, e: &AiEntry) -> Option<bool> {
        if e.cfg.kind != ProviderKind::Ollama {
            return Some(false);
        }
        if e.cfg.ollama_cloud() {
            return Some(true);
        }
        let models = self.ai.local.get(&e.name)?.models.as_ref()?;
        let told = models.iter().find(|m| same_local(&m.name, &e.cfg.model));
        Some(told.is_some_and(|m| m.cloud))
    }

    /// The active tab's question waits until the Ollama server of `e` tells
    /// about its model.
    pub(super) fn ai_wait_local(&mut self, e: &AiEntry) {
        self.ai_fetch_local(e.name.clone(), e.cfg.base_url.clone());
        let tab = self.tabs.active().id;
        if let Some(local) = self.ai.local.get_mut(&e.name) {
            local.waiting = Some(tab);
        }
        self.set_status(tr(Msg::AiModelsChecking), MessageLevel::Info);
    }

    /// The models of the Ollama server of `entry` came, or why they did not
    /// (those told before stay). The question that waited goes on, unless
    /// the user moved elsewhere or nothing is known of its model: then it
    /// stays in the input line.
    pub(in crate::app) fn on_ai_local_models_loaded(
        &mut self,
        entry: String,
        models: Result<Vec<LocalModel>, ProviderError>,
    ) {
        let local = self.ai.local.entry(entry.clone()).or_default();
        local.loading = false;
        let waited = local.waiting.take() == Some(self.tabs.active().id);
        match models {
            Ok(models) => local.models = Some(models),
            Err(e) => local.error = Some(e),
        }
        let known = local.models.is_some();
        let error = local.error.as_ref().map(ProviderError::localized);
        self.ai_refresh_list();
        let here = self.modal.is_none()
            && self.ai_focused()
            && self.ai_active_entry().is_some_and(|e| e.name == entry);
        if !waited || !here {
            return;
        }
        if known {
            self.ai_send();
        } else if let Some(error) = error {
            self.set_status(error, MessageLevel::Error);
        }
    }

    /// Shows what came in the list, if it is still open.
    fn ai_refresh_list(&mut self) {
        let (rows, state) = (self.ai_model_rows(), self.ai_catalog_state());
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
    fn latest_is_the_tag_of_a_bare_name() {
        assert!(same_local("qwen3", "qwen3:latest"));
        assert!(!same_local("qwen3", "qwen3:4b"));
    }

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
