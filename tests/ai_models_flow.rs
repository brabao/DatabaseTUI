//! Flows of the AI tab's model list: choosing among the services with a key
//! of their own, OpenRouter's models and the local ones of Ollama, each
//! with its own notice. The providers and the lists are scripted; no test
//! talks to a real API.

mod common;

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use crossterm::event::{KeyCode, KeyModifiers};
use databasetui::ai::conversation::Status;
use databasetui::ai::ollama::LocalModel;
use databasetui::ai::openrouter::{self, ModelInfo};
use databasetui::ai::provider::{ChatRequest, Provider, ProviderFactory};
use databasetui::ai::testing::text;
use databasetui::ai::types::{Delta, ProviderError, Reply};
use databasetui::app::layout::{BottomTab, Focus};
use databasetui::app::App;
use databasetui::config::settings::{ProviderKind, ProviderSettings};
use databasetui::i18n::{tr, trf, Msg};
use databasetui::secrets::{Secret, SecretStore};
use databasetui::ui::modal::Modal;
use serde_json::json;
use tokio::sync::mpsc::UnboundedSender;

use common::app::{keyring_password, TestApp, TIMEOUT};

const GROK: &str = "x-ai/grok-4.7";

/// A provider that answers with its own label.
struct Echo(String);

#[async_trait]
impl Provider for Echo {
    fn label(&self) -> String {
        self.0.clone()
    }

    async fn send(
        &self,
        _req: &ChatRequest,
        _deltas: &UnboundedSender<Delta>,
    ) -> Result<Reply, ProviderError> {
        Ok(text(&format!("answer of {}", self.0)))
    }
}

/// Builds [`Echo`]s, recording the entry, model and key of each, and hands
/// out the scripted catalogs (then empty ones).
#[derive(Default)]
struct Factory {
    made: Mutex<Vec<(String, String, String)>>,
    catalogs: Mutex<VecDeque<Result<Vec<ModelInfo>, ProviderError>>>,
    /// What an Ollama server answers (absent: nobody does).
    installed: Mutex<Option<Vec<LocalModel>>>,
}

#[async_trait]
impl ProviderFactory for Factory {
    fn make(&self, name: &str, cfg: &ProviderSettings, key: Secret) -> Arc<dyn Provider> {
        self.made.lock().unwrap().push((
            name.to_string(),
            cfg.model.clone(),
            key.expose().to_owned(),
        ));
        Arc::new(Echo(format!("{} · {}", cfg.kind.name(), cfg.model)))
    }

    async fn openrouter_models(&self) -> Result<Vec<ModelInfo>, ProviderError> {
        let next = self.catalogs.lock().unwrap().pop_front();
        next.unwrap_or_else(|| Ok(Vec::new()))
    }

    async fn ollama_models(&self, base_url: &str) -> Result<Vec<LocalModel>, ProviderError> {
        let installed = self.installed.lock().unwrap().clone();
        installed.ok_or_else(|| ProviderError::NotRunning(base_url.to_string()))
    }
}

impl Factory {
    fn last(&self) -> (String, String, String) {
        self.made.lock().unwrap().last().unwrap().clone()
    }
}

/// Models that can call tools; the names in `cloud` run elsewhere.
fn installed(names: &[&str], cloud: &[&str]) -> Option<Vec<LocalModel>> {
    let model = |name: &&str| LocalModel {
        name: name.to_string(),
        tools: true,
        cloud: cloud.contains(name),
    };
    Some(names.iter().map(model).collect())
}

/// A small catalog, read as the real one is.
fn catalog() -> Vec<ModelInfo> {
    let entry = |id: &str, context: u64, input: &str, output: &str| {
        json!({
            "id": id,
            "context_length": context,
            "pricing": {"prompt": input, "completion": output},
            "endpoints": ["/api/v1/messages"],
        })
    };
    let body = json!({"data": [
        entry("acme/free", 32_000, "0", "0"),
        entry("acme/small", 262_144, "0.000000075", "0.0000003"),
        entry(GROK, 1_000_000, "0.000002", "0.00001"),
        entry("openai/gpt-6.2-sol", 1_050_000, "0.000005", "0.00003"),
    ]});
    openrouter::parse(&body.to_string()).unwrap()
}

fn use_factory(
    t: &mut TestApp,
    catalogs: Vec<Result<Vec<ModelInfo>, ProviderError>>,
) -> Arc<Factory> {
    let f = Arc::new(Factory {
        catalogs: Mutex::new(catalogs.into()),
        ..Factory::default()
    });
    t.app.set_provider_factory(f.clone());
    t.app.set_ai_env_key(Some("anthropic-key".into()));
    for kind in [
        ProviderKind::OpenAi,
        ProviderKind::XAi,
        ProviderKind::OpenRouter,
    ] {
        t.app.set_ai_env_key_for(kind, None);
    }
    f
}

/// An app with the fixture connection (its notice accepted for Anthropic),
/// an Anthropic key and the AI tab focused.
fn models_app(catalogs: Vec<Result<Vec<ModelInfo>, ProviderError>>) -> (TestApp, Arc<Factory>) {
    let mut t = TestApp::new();
    let f = use_factory(&mut t, catalogs);
    t.pick_connection();
    t.key(KeyCode::Char('5'), KeyModifiers::ALT);
    (t, f)
}

fn open_list(t: &mut TestApp) {
    t.key(KeyCode::Char('p'), KeyModifiers::CONTROL);
    t.type_str(tr(Msg::KeyAiChooseModel));
    t.plain(KeyCode::Enter);
    assert!(is_list(&t.app), "{}", t.screen());
}

fn is_list(a: &App) -> bool {
    matches!(a.modal(), Some(Modal::AiModels(_)))
}

fn is_key(a: &App, kind: ProviderKind) -> bool {
    matches!(a.modal(), Some(Modal::AiKey { provider, .. }) if *provider == kind)
}

/// Opens the list and waits for `needle` in it.
fn open_list_with(t: &mut TestApp, needle: &str) {
    open_list(t);
    t.pump_for(std::time::Duration::from_millis(100));
    let screen = t.screen();
    assert!(screen.contains(needle), "{screen}");
}

/// Opens the list and chooses the best match of `query`.
fn choose(t: &mut TestApp, query: &str) {
    open_list(t);
    t.pump_for(std::time::Duration::from_millis(100));
    t.type_str(query);
    t.plain(KeyCode::Enter);
}

/// Focuses the AI tab, unless it is (the key would hide it).
fn focus_ai(t: &mut TestApp) {
    if t.app.visibility().bottom != Some(BottomTab::Ai) || t.app.focus() != Focus::Bottom {
        t.key(KeyCode::Char('5'), KeyModifiers::ALT);
    }
}

fn ask(t: &mut TestApp, question: &str) {
    t.type_str(question);
    t.plain(KeyCode::Enter);
}

fn answered(a: &App) -> bool {
    a.ai_conversation()
        .is_some_and(|c| matches!(c.status, Status::Idle | Status::Failed(_)))
}

/// Whether the AI tab's conversation shows the answer of `label`.
fn shows_answer_of(t: &mut TestApp, label: &str) -> bool {
    t.screen().contains(&format!("answer of {label}"))
}

#[test]
fn the_list_shows_context_price_and_the_recommended_first() {
    let (mut t, _f) = models_app(vec![Ok(catalog())]);
    open_list_with(&mut t, GROK);
    let screen = t.screen();
    let row = |id: &str| {
        screen
            .lines()
            .position(|l| l.contains(id))
            .unwrap_or_else(|| panic!("no {id} in {screen}"))
    };
    let line = |id: &str| screen.lines().nth(row(id)).unwrap().to_string();
    assert!(row("Anthropic · claude-opus-5-5") < row("openai/gpt-6.2-sol"));
    assert!(row("openai/gpt-6.2-sol") < row(GROK));
    assert!(row(GROK) < row("acme/free"));
    assert!(line("claude-opus-5-5").contains('●'));
    assert!(line(GROK).contains('★') && !line("acme/small").contains('★'));
    assert!(line(GROK).contains("1M") && line(GROK).contains("2 / 10"));
    assert!(line("acme/small").contains("262k"));
    assert!(line("acme/small").contains("0.075 / 0.3"));
    assert!(line("acme/free").contains(tr(Msg::AiModelsFree)));
    // Esc changes nothing.
    t.plain(KeyCode::Esc);
    assert!(t.app.modal().is_none());
    ask(&mut t, "hi");
    t.pump_until("the answer", TIMEOUT, answered);
    assert!(shows_answer_of(&mut t, "Anthropic · claude-opus-5-5"));
}

#[test]
fn typing_searches_and_a_late_catalog_keeps_the_search() {
    let (mut t, _f) = models_app(vec![Ok(catalog())]);
    open_list(&mut t);
    // Before the catalog comes: the Anthropic model and a note.
    assert!(t.screen().contains(tr(Msg::AiModelsLoading)));
    t.type_str("grok");
    t.pump_for(std::time::Duration::from_millis(100));
    let screen = t.screen();
    assert!(!screen.contains(tr(Msg::AiModelsLoading)), "{screen}");
    assert!(screen.contains(GROK) && !screen.contains("acme/small"));
    t.type_str("zzz");
    assert!(t.screen().contains(tr(Msg::PaletteNoMatch)));
    // Nothing to choose: Enter stays.
    t.plain(KeyCode::Enter);
    assert!(is_list(&t.app));
}

#[test]
fn openrouter_asks_for_its_own_key_and_notice() {
    let (mut t, f) = models_app(vec![Ok(catalog())]);
    choose(&mut t, "x-ai/grok");
    // No OpenRouter key anywhere: its dialog opens.
    t.pump_until("the key dialog", TIMEOUT, |a| {
        is_key(a, ProviderKind::OpenRouter)
    });
    let screen = t.screen();
    assert!(screen.contains("OpenRouter"), "{screen}");
    t.type_str("or-key");
    t.plain(KeyCode::Enter);
    t.pump_until("the key in the keyring", TIMEOUT, {
        let keyring = t.keyring.clone();
        move |_| keyring_password(&keyring, &ProviderKind::OpenRouter.key_id()).is_some()
    });
    assert_eq!(
        keyring_password(&t.keyring, &ProviderKind::Anthropic.key_id()),
        None
    );
    // The connection accepted Anthropic only: OpenRouter asks too.
    ask(&mut t, "hi");
    assert!(matches!(
        t.app.modal(),
        Some(Modal::AiNotice { cfg, .. }) if cfg.kind == ProviderKind::OpenRouter
    ));
    t.plain(KeyCode::Enter);
    t.pump_until("the answer", TIMEOUT, answered);
    assert!(shows_answer_of(&mut t, "OpenRouter · x-ai/grok-4.7"));
    assert_eq!(
        f.last(),
        ("openrouter".into(), GROK.into(), "or-key".into())
    );
    t.pump_for(std::time::Duration::from_millis(200));
    let saved = std::fs::read_to_string(t.tmp.path().join("config/connections.toml")).unwrap();
    assert!(
        saved.contains("ai_notice_accepted_for = [\"openrouter\"]"),
        "{saved}"
    );
    // Once per connection and provider.
    ask(&mut t, "again");
    assert!(t.app.modal().is_none());
}

#[test]
fn a_typed_question_is_not_sent_by_choosing_a_model() {
    let (mut t, f) = models_app(vec![Ok(catalog())]);
    t.keyring
        .set(
            &ProviderKind::OpenRouter.key_id(),
            &Secret::new("stored".into()),
        )
        .unwrap();
    t.type_str("half a quest");
    choose(&mut t, "x-ai/grok");
    t.pump_for(std::time::Duration::from_millis(200));
    // The keyring had the key: nothing is asked and nothing is sent.
    assert!(t.app.modal().is_none(), "{}", t.screen());
    assert!(f.made.lock().unwrap().is_empty());
    assert!(t.screen().contains("half a quest"));
    assert!(t.screen().contains("OpenRouter · x-ai/grok-4.7"));
}

#[test]
fn the_environment_key_of_openrouter_is_used() {
    let (mut t, f) = models_app(vec![Ok(catalog())]);
    t.app
        .set_ai_env_key_for(ProviderKind::OpenRouter, Some(" from-env ".into()));
    choose(&mut t, "x-ai/grok");
    assert!(t.app.modal().is_none(), "{}", t.screen());
    ask(&mut t, "hi");
    t.plain(KeyCode::Enter); // the notice
    t.pump_until("the answer", TIMEOUT, answered);
    assert_eq!(f.last().2, "from-env");
    // The key dialog names the variable that rules.
    t.key(KeyCode::Char('p'), KeyModifiers::CONTROL);
    t.type_str(tr(Msg::KeyAiSetKey));
    t.plain(KeyCode::Enter);
    let screen = t.screen();
    assert!(screen.contains("OPENROUTER_API_KEY"), "{screen}");
}

#[test]
fn the_choice_survives_a_restart_and_anthropic_can_come_back() {
    let (mut t, _f) = models_app(vec![Ok(catalog())]);
    t.app
        .set_ai_env_key_for(ProviderKind::OpenRouter, Some("k".into()));
    choose(&mut t, "x-ai/grok");
    t.app.autosave_now();
    let path = t.tmp.path().join("data/session.toml");
    t.pump_until("session written", TIMEOUT, |_| {
        std::fs::read_to_string(&path).is_ok_and(|s| s.contains(GROK))
    });
    let mut t = t.restart(|_| {});
    // The catalog is not even there: the model in use is listed anyway.
    let f = use_factory(&mut t, vec![Err(ProviderError::Network("offline".into()))]);
    t.app
        .set_ai_env_key_for(ProviderKind::OpenRouter, Some("k".into()));
    assert!(
        t.screen().contains("OpenRouter · x-ai/grok-4.7"),
        "{}",
        t.screen()
    );
    open_list_with(&mut t, "offline");
    let screen = t.screen();
    let line = screen.lines().find(|l| l.contains('●') && l.contains(GROK));
    assert!(line.is_some(), "{screen}");
    // Back to the model of config.toml: the choice is forgotten.
    t.type_str("claude-opus-5-5");
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none());
    ask(&mut t, "hi");
    t.pump_until("the answer", TIMEOUT, answered);
    assert_eq!(f.last().0, "anthropic");
    assert_eq!(t.app.session_state().ai, None);
}

#[test]
fn a_failed_catalog_says_why_and_is_asked_again() {
    let (mut t, _f) = models_app(vec![
        Err(ProviderError::Network("no route".into())),
        Ok(catalog()),
    ]);
    open_list_with(&mut t, "no route");
    assert!(t.screen().contains("claude-opus-5-5"));
    t.plain(KeyCode::Esc);
    open_list_with(&mut t, GROK);
}

/// A conversation belongs to the model it started with: choosing another
/// starts the active tab's over and leaves the other tabs' alone.
#[test]
fn another_model_starts_over_only_the_active_tab() {
    let (mut t, f) = models_app(vec![Ok(catalog())]);
    t.app
        .set_ai_env_key_for(ProviderKind::OpenRouter, Some("k".into()));
    ask(&mut t, "first");
    t.pump_until("the answer", TIMEOUT, answered);
    // The model in use, chosen again, keeps the conversation.
    choose(&mut t, "claude-opus-5-5");
    assert!(shows_answer_of(&mut t, "Anthropic · claude-opus-5-5"));

    let first = t.app.tabs().active().id;
    t.key(KeyCode::Char('t'), KeyModifiers::CONTROL);
    assert_ne!(t.app.tabs().active().id, first);
    if t.app.tabs().active().connection_id.is_none() {
        t.pick_connection();
    }
    focus_ai(&mut t);
    ask(&mut t, "second");
    t.pump_until("the answer", TIMEOUT, answered);
    choose(&mut t, "x-ai/grok");
    assert!(t.app.ai_conversation().is_none());
    assert_eq!(
        t.app.status_message().map(|(m, _)| m.to_string()),
        Some(trf(
            Msg::AiModelChosen,
            &[("model", &"OpenRouter · x-ai/grok-4.7")]
        ))
    );

    // The first tab goes on with Anthropic.
    t.key(KeyCode::PageUp, KeyModifiers::CONTROL);
    assert_eq!(t.app.tabs().active().id, first);
    assert!(shows_answer_of(&mut t, "Anthropic · claude-opus-5-5"));
    focus_ai(&mut t);
    let before = f.made.lock().unwrap().len();
    ask(&mut t, "third");
    t.pump_until("the answer", TIMEOUT, answered);
    assert!(f.made.lock().unwrap()[before..]
        .iter()
        .all(|m| m.0 == "anthropic"));
    assert_eq!(t.app.ai_conversation().unwrap().turns.len(), 4);
}

#[test]
fn the_mouse_scrolls_and_highlights() {
    let (mut t, _f) = models_app(vec![Ok(catalog())]);
    open_list_with(&mut t, GROK);
    let chosen = |t: &TestApp| match t.app.modal() {
        Some(Modal::AiModels(st)) => st.chosen().unwrap().model.clone(),
        _ => panic!("no list"),
    };
    let (x, y) = t.find_on_screen(GROK);
    t.click(x, y);
    assert_eq!(chosen(&t), GROK);
    t.wheel(x, y, false);
    assert_ne!(chosen(&t), GROK);
}

#[test]
fn model_list_80x24() {
    let (mut t, _f) = models_app(vec![Ok(catalog())]);
    open_list_with(&mut t, GROK);
    insta::assert_snapshot!(t.screen_sized(80, 24));
}

/// An app whose `[ai]` provider is Ollama, with `cfg` as its entry and
/// `models` in its server (there before the app first asks).
fn ollama_app(cfg: ProviderSettings, models: Option<Vec<LocalModel>>) -> (TestApp, Arc<Factory>) {
    let mut t = TestApp::with_settings(|s| {
        s.ai.provider = "ollama".into();
        s.ai.providers.insert("ollama".into(), cfg);
    });
    let f = use_factory(&mut t, vec![Ok(catalog())]);
    *f.installed.lock().unwrap() = models;
    t.pick_connection();
    focus_ai(&mut t);
    (t, f)
}

#[test]
fn openai_and_xai_ask_for_their_own_key() {
    for (query, kind, label) in [
        ("OpenAI · luna", ProviderKind::OpenAi, "OpenAI · gpt-6-luna"),
        ("xAI · grok", ProviderKind::XAi, "xAI · grok-4.7"),
    ] {
        let (mut t, f) = models_app(vec![Ok(catalog())]);
        choose(&mut t, query);
        t.pump_until("the key dialog", TIMEOUT, |a| is_key(a, kind));
        t.type_str("direct-key");
        t.plain(KeyCode::Enter);
        ask(&mut t, "hi");
        assert!(
            matches!(t.app.modal(), Some(Modal::AiNotice { cfg, .. }) if cfg.kind == kind),
            "{}",
            t.screen()
        );
        t.plain(KeyCode::Enter);
        t.pump_until("the answer", TIMEOUT, answered);
        assert!(shows_answer_of(&mut t, label), "{}", t.screen());
        assert_eq!(
            (f.last().0.as_str(), f.last().2.as_str()),
            (kind.id(), "direct-key")
        );
    }
}

/// Who has only the OpenRouter key finds its models first.
#[test]
fn a_search_picks_the_provider_that_has_a_key() {
    let (mut t, f) = models_app(vec![Ok(catalog())]);
    t.app
        .set_ai_env_key_for(ProviderKind::OpenRouter, Some("k".into()));
    choose(&mut t, "grok");
    assert!(t.app.modal().is_none(), "{}", t.screen());
    ask(&mut t, "hi");
    t.plain(KeyCode::Enter);
    t.pump_until("the answer", TIMEOUT, answered);
    assert_eq!(f.last().0, "openrouter");
}

#[test]
fn a_local_model_needs_no_key_and_has_its_notice() {
    let (mut t, f) = models_app(vec![Ok(catalog())]);
    *f.installed.lock().unwrap() = installed(&["qwen3:4b", "gpt-oss:120b-cloud"], &[]);
    open_list_with(&mut t, "Ollama · qwen3:4b");
    let screen = t.screen();
    let line = |id: &str| screen.lines().find(|l| l.contains(id)).unwrap().to_string();
    assert!(line("qwen3:4b").contains(tr(Msg::AiModelsLocal)));
    assert!(line("120b-cloud").contains(tr(Msg::AiModelsCloud)));
    t.type_str("qwen3");
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none(), "{}", t.screen());
    ask(&mut t, "hi");
    let screen = t.screen();
    assert!(screen.contains("http://localhost:11434"), "{screen}");
    t.plain(KeyCode::Enter);
    t.pump_until("the answer", TIMEOUT, answered);
    assert!(shows_answer_of(&mut t, "Ollama · qwen3:4b"));
    assert_eq!(
        f.last(),
        ("ollama".into(), "qwen3:4b".into(), String::new())
    );
    // There is no key to set.
    t.key(KeyCode::Char('p'), KeyModifiers::CONTROL);
    t.type_str(tr(Msg::KeyAiSetKey));
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none(), "{}", t.screen());

    // A cloud model sends the data elsewhere: it is asked about again.
    choose(&mut t, "gpt-oss");
    ask(&mut t, "hi");
    assert!(
        matches!(t.app.modal(), Some(Modal::AiNotice { cloud: true, .. })),
        "{}",
        t.screen()
    );
}

#[test]
fn only_who_uses_ollama_is_told_that_it_is_not_running() {
    let (mut t, _f) = models_app(vec![Ok(catalog())]);
    open_list_with(&mut t, GROK);
    assert!(!t.screen().contains("11434"), "{}", t.screen());

    let (mut t, _f) = ollama_app(ProviderSettings::of(ProviderKind::Ollama), None);
    open_list_with(&mut t, "http://localhost:11434");
}

/// `provider = "ollama"` without a model: the tab says so, and `Enter`
/// opens the list with those installed.
#[test]
fn ollama_without_a_model_offers_the_installed_ones() {
    let (mut t, f) = ollama_app(
        ProviderSettings::of(ProviderKind::Ollama),
        installed(&["qwen3:4b"], &[]),
    );
    let first_words = &tr(Msg::AiNoModel)[..20];
    assert!(t.screen().contains(first_words), "{}", t.screen());
    ask(&mut t, "my question");
    assert!(is_list(&t.app));
    t.pump_for(std::time::Duration::from_millis(100));
    t.type_str("qwen");
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none());
    assert!(t.screen().contains("my question"), "{}", t.screen());
    t.plain(KeyCode::Enter);
    t.plain(KeyCode::Enter); // the notice
    t.pump_until("the answer", TIMEOUT, answered);
    assert_eq!(f.last().1, "qwen3:4b");
}

/// Asks and waits for the notice: the server tells about its model first.
fn ask_ollama(t: &mut TestApp) {
    ask(t, "hi");
    t.pump_until("the notice", TIMEOUT, |a| {
        matches!(a.modal(), Some(Modal::AiNotice { .. }))
    });
}

/// A cloud model may have any name: the server tells, and the notice of the
/// local ones does not count for it, nor one server's for another.
#[test]
fn a_disguised_cloud_model_is_told_in_the_notice() {
    let local = |url: &str| ProviderSettings {
        model: "mybot".into(),
        base_url: url.into(),
        ..ProviderSettings::of(ProviderKind::Ollama)
    };
    let bot = || installed(&["mybot:latest"], &["mybot:latest"]);
    let (mut t, _f) = ollama_app(local("http://localhost:11434"), bot());
    ask_ollama(&mut t);
    assert!(
        matches!(t.app.modal(), Some(Modal::AiNotice { cloud: true, .. })),
        "{}",
        t.screen()
    );
    let (mut t, _f) = ollama_app(local("http://box.lan:11434"), bot());
    ask_ollama(&mut t);
    let screen = t.screen();
    let cloud_words = &tr(Msg::AiNoticeCloud)[..20];
    assert!(screen.contains("http://box.lan:11434"), "{screen}");
    assert!(screen.contains(cloud_words), "{screen}");
}

/// Nothing is promised, nor sent, about a model that nobody can tell of.
#[test]
fn a_question_stays_when_ollama_does_not_answer() {
    let (mut t, _f) = ollama_app(
        ProviderSettings {
            model: "qwen3".into(),
            ..ProviderSettings::of(ProviderKind::Ollama)
        },
        None,
    );
    ask(&mut t, "my question");
    t.pump_for(std::time::Duration::from_millis(100));
    assert!(t.app.modal().is_none(), "{}", t.screen());
    assert!(t.app.ai_conversation().is_none());
    let screen = t.screen();
    assert!(screen.contains("my question"), "{screen}");
    let said = t.app.status_message().unwrap().0.to_string();
    assert!(said.contains("http://localhost:11434"), "{said}");
}

/// The models known stay when the server goes away while the list is open.
#[test]
fn a_server_that_went_away_does_not_move_the_highlight() {
    let (mut t, f) = models_app(vec![Ok(catalog())]);
    *f.installed.lock().unwrap() = installed(&["qwen3:4b"], &[]);
    open_list_with(&mut t, "Ollama · qwen3:4b");
    t.plain(KeyCode::Esc);
    *f.installed.lock().unwrap() = None;
    open_list(&mut t);
    t.type_str("qwen3");
    t.pump_for(std::time::Duration::from_millis(100));
    let Some(Modal::AiModels(st)) = t.app.modal() else {
        panic!("no list");
    };
    assert_eq!(st.chosen().unwrap().model, "qwen3:4b");
    assert!(t.screen().contains("http://localhost:11434"));
}

#[test]
fn another_ollama_server_is_named_in_the_notice() {
    let (mut t, _f) = ollama_app(
        ProviderSettings {
            model: "qwen3".into(),
            base_url: "http://box.lan:11434".into(),
            ..ProviderSettings::of(ProviderKind::Ollama)
        },
        installed(&["qwen3:latest"], &[]),
    );
    ask_ollama(&mut t);
    assert!(
        t.screen().contains("http://box.lan:11434"),
        "{}",
        t.screen()
    );
    t.plain(KeyCode::Enter);
    t.pump_until("the answer", TIMEOUT, answered);
    t.pump_for(std::time::Duration::from_millis(200));
    let saved = std::fs::read_to_string(t.tmp.path().join("config/connections.toml")).unwrap();
    assert!(saved.contains("\"ollama http://box.lan:11434\""), "{saved}");
}
