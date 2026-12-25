//! User settings from `<config_dir>/config.toml`: language, clipboard mode,
//! keymap, connect timeout, editor defaults and autocompletion. This module
//! only reads it; the welcome screen of the first start creates it
//! ([`crate::config::first_run`]).

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Deserializer};

use super::keys::KeySettings;
use crate::clipboard::ClipboardMode;
use crate::db::types::DriverKind;
use crate::i18n::{trf, Msg};
use crate::sql::complete::KeywordCase;
use crate::sql::params::ParamFormat;
use crate::ui::theme::ColorMode;

/// How the editor indents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IndentStyle {
    /// Indent with spaces.
    #[default]
    Space,
    /// Indent with tab characters.
    Tab,
}

/// The editor's key scheme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Keymap {
    /// Conventional editing keys (the default).
    #[default]
    Standard,
    /// Modal editing in the style of vim.
    Vim,
}

/// The `[editor]` table: defaults for files without `.editorconfig` rules
/// and for consoles.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct EditorDefaults {
    /// Spaces or tabs.
    pub indent_style: IndentStyle,
    /// Width of one indent level when indenting with spaces.
    pub indent_size: usize,
    /// Display width of a tab; the indent size when absent.
    pub tab_width: Option<usize>,
    /// Ensure a final newline when saving.
    pub insert_final_newline: bool,
    /// Strip trailing spaces and tabs when saving.
    pub trim_trailing_whitespace: bool,
}

impl Default for EditorDefaults {
    fn default() -> Self {
        EditorDefaults {
            indent_style: IndentStyle::Space,
            indent_size: 4,
            tab_width: None,
            insert_final_newline: false,
            trim_trailing_whitespace: false,
        }
    }
}

/// Default of [`FormatSettings::max_line_length`].
pub const DEFAULT_FORMAT_MAX_LINE_LENGTH: usize = 120;

/// Accepted range of [`FormatSettings::max_line_length`].
const FORMAT_MAX_LINE_LENGTH: std::ops::RangeInclusive<usize> = 40..=1000;

/// Accepted range of [`FormatSettings::lines_between_statements`].
const FORMAT_LINES_BETWEEN: std::ops::RangeInclusive<usize> = 0..=2;

/// The `[format]` table: how the SQL formatter lays text out. The indent
/// comes from `[editor]` / `.editorconfig`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct FormatSettings {
    /// The case of keywords (`preserve` leaves them as written).
    pub keyword_case: KeywordCase,
    /// Blank lines between statements (0 to 2).
    #[serde(deserialize_with = "lines_between_statements")]
    pub lines_between_statements: usize,
    /// The width lines wrap at (40 to 1000) when `.editorconfig` has no
    /// `max_line_length`.
    #[serde(deserialize_with = "format_max_line_length")]
    pub max_line_length: usize,
}

impl Default for FormatSettings {
    fn default() -> Self {
        FormatSettings {
            keyword_case: KeywordCase::Upper,
            lines_between_statements: 1,
            max_line_length: DEFAULT_FORMAT_MAX_LINE_LENGTH,
        }
    }
}

/// Reads a `usize` that must lie in `range`; out of range is an error, so
/// the file falls back to the defaults with a warning.
fn ranged<'de, D: Deserializer<'de>>(
    d: D,
    name: &str,
    range: std::ops::RangeInclusive<usize>,
) -> Result<usize, D::Error> {
    let v = usize::deserialize(d)?;
    if range.contains(&v) {
        Ok(v)
    } else {
        Err(serde::de::Error::custom(format!(
            "{name} must be between {} and {}, got {v}",
            range.start(),
            range.end()
        )))
    }
}

fn lines_between_statements<'de, D: Deserializer<'de>>(d: D) -> Result<usize, D::Error> {
    ranged(d, "lines_between_statements", FORMAT_LINES_BETWEEN)
}

fn format_max_line_length<'de, D: Deserializer<'de>>(d: D) -> Result<usize, D::Error> {
    ranged(d, "max_line_length", FORMAT_MAX_LINE_LENGTH)
}

/// Default of [`CompletionSettings::auto_open_delay`].
pub const DEFAULT_AUTO_OPEN_DELAY: Duration = Duration::from_millis(60);

/// Accepted range of `auto_open_delay_ms`, in milliseconds.
const AUTO_OPEN_DELAY_MS: std::ops::RangeInclusive<u64> = 0..=1000;

/// The `[completion]` table: how the autocompletion list behaves.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct CompletionSettings {
    /// Whether the list opens by itself while typing.
    pub auto_open: bool,
    /// How long after the last key the list opens by itself
    /// (`auto_open_delay_ms`, 0 to 1000 milliseconds).
    #[serde(rename = "auto_open_delay_ms", deserialize_with = "auto_open_delay")]
    pub auto_open_delay: Duration,
    /// The case keywords are inserted in.
    pub keyword_case: KeywordCase,
}

impl Default for CompletionSettings {
    fn default() -> Self {
        CompletionSettings {
            auto_open: true,
            auto_open_delay: DEFAULT_AUTO_OPEN_DELAY,
            keyword_case: KeywordCase::Preserve,
        }
    }
}

/// Reads `auto_open_delay_ms`; a value out of range is an error, so the
/// file falls back to the defaults with a warning like any other bad value.
fn auto_open_delay<'de, D: Deserializer<'de>>(d: D) -> Result<Duration, D::Error> {
    let ms = u64::deserialize(d)?;
    if AUTO_OPEN_DELAY_MS.contains(&ms) {
        Ok(Duration::from_millis(ms))
    } else {
        Err(serde::de::Error::custom(format!(
            "auto_open_delay_ms must be between {} and {}, got {ms}",
            AUTO_OPEN_DELAY_MS.start(),
            AUTO_OPEN_DELAY_MS.end()
        )))
    }
}

/// The `[parameters]` table: which placeholder formats ask for a value when
/// a statement runs ([`crate::sql::params`]). `formats` holds for every
/// engine; a list named after an engine replaces it there. An empty list
/// turns parameters off.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ParameterSettings {
    /// The formats of every engine without its own list.
    pub formats: Vec<ParamFormat>,
    /// PostgreSQL's formats, when set.
    pub postgres: Option<Vec<ParamFormat>>,
    /// MySQL's formats, when set.
    pub mysql: Option<Vec<ParamFormat>>,
    /// MariaDB's formats, when set.
    pub mariadb: Option<Vec<ParamFormat>>,
    /// SQLite's formats, when set.
    pub sqlite: Option<Vec<ParamFormat>>,
}

impl Default for ParameterSettings {
    fn default() -> Self {
        ParameterSettings {
            formats: ParamFormat::ALL.to_vec(),
            postgres: None,
            mysql: None,
            mariadb: None,
            sqlite: None,
        }
    }
}

impl ParameterSettings {
    /// The formats that ask for a value on a connection of kind `kind`;
    /// none on MongoDB, whose shell has no SQL parameters.
    pub fn formats_for(&self, kind: DriverKind) -> &[ParamFormat] {
        match kind {
            DriverKind::Postgres => self.postgres.as_ref(),
            DriverKind::Mysql => self.mysql.as_ref(),
            DriverKind::Mariadb => self.mariadb.as_ref(),
            DriverKind::Sqlite => self.sqlite.as_ref(),
            DriverKind::Mongodb => return &[],
        }
        .unwrap_or(&self.formats)
    }
}

/// What the Run does with the cursor inside a subquery or a CTE body
/// (`[execution] inside_statement`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InsideStatement {
    /// Ask which part to run, when there is more than one.
    #[default]
    Ask,
    /// Run the innermost part.
    Smallest,
    /// Run the whole statement (the Run as it was before parts).
    Largest,
}

/// The `[execution]` table, read leniently by [`ExecutionSettings::from_toml`]
/// (a bad value warns and keeps its default instead of discarding the file).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ExecutionSettings {
    /// What the Run does with the cursor inside a subquery or a CTE body.
    pub inside_statement: InsideStatement,
}

impl ExecutionSettings {
    /// Reads the `[execution]` table (`None` when absent), with a warning
    /// for each value it ignores.
    pub fn from_toml(value: Option<&toml::Value>) -> (ExecutionSettings, Vec<String>) {
        let mut execution = ExecutionSettings::default();
        let mut warnings = Vec::new();
        let Some(value) = value else {
            return (execution, warnings);
        };
        let Some(table) = value.as_table() else {
            warnings.push(ai_invalid("execution", value));
            return (execution, warnings);
        };
        match table.get("inside_statement") {
            None => {}
            Some(toml::Value::String(s)) if s == "ask" => {}
            Some(toml::Value::String(s)) if s == "smallest" => {
                execution.inside_statement = InsideStatement::Smallest;
            }
            Some(toml::Value::String(s)) if s == "largest" => {
                execution.inside_statement = InsideStatement::Largest;
            }
            Some(other) => warnings.push(ai_invalid("execution.inside_statement", other)),
        }
        (execution, warnings)
    }
}

/// The `[mongodb]` table, read leniently by [`MongoSettings::from_toml`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MongoSettings {
    /// Documents sampled per collection to infer its fields (1 to 10 000).
    pub sample_size: u32,
    /// The JavaScript engine's heap limit per tab, in MiB (16 to 4096).
    pub memory_limit_mb: u32,
    /// The JavaScript engine's stack limit, in KiB (512 to 4096).
    pub stack_limit_kb: u32,
}

/// `[mongodb] sample_size`.
const MONGO_SAMPLE_SIZE: std::ops::RangeInclusive<u64> = 1..=10_000;
/// `[mongodb] memory_limit_mb`.
const MONGO_MEMORY_LIMIT_MB: std::ops::RangeInclusive<u64> = 16..=4096;
/// `[mongodb] stack_limit_kb`.
const MONGO_STACK_LIMIT_KB: std::ops::RangeInclusive<u64> = 512..=4096;

impl Default for MongoSettings {
    fn default() -> Self {
        MongoSettings {
            sample_size: 100,
            memory_limit_mb: 256,
            stack_limit_kb: 1024,
        }
    }
}

impl MongoSettings {
    /// Reads the `[mongodb]` table (`None` when absent), with a warning for each value it
    /// ignores; unknown keys are ignored, as in `[execution]`.
    pub fn from_toml(value: Option<&toml::Value>) -> (MongoSettings, Vec<String>) {
        let mut mongo = MongoSettings::default();
        let mut warnings = Vec::new();
        let Some(value) = value else {
            return (mongo, warnings);
        };
        let Some(table) = value.as_table() else {
            warnings.push(ai_invalid("mongodb", value));
            return (mongo, warnings);
        };
        let mut read = |key: &str, range: &std::ops::RangeInclusive<u64>, slot: &mut u32| {
            if let Some(n) = ranged_int(table, "mongodb", key, range, &mut warnings) {
                *slot = n as u32;
            }
        };
        read("sample_size", &MONGO_SAMPLE_SIZE, &mut mongo.sample_size);
        read(
            "memory_limit_mb",
            &MONGO_MEMORY_LIMIT_MB,
            &mut mongo.memory_limit_mb,
        );
        read(
            "stack_limit_kb",
            &MONGO_STACK_LIMIT_KB,
            &mut mongo.stack_limit_kb,
        );
        (mongo, warnings)
    }

    /// Reads only `[mongodb]` from the file at `path`, for the front ends that have no
    /// settings UI (CLI, MCP). The rest of the file is not validated. A missing file gives
    /// the defaults silently; an unreadable or invalid one gives the defaults and a warning.
    pub fn load(path: &Path) -> (MongoSettings, Vec<String>) {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return (MongoSettings::default(), Vec::new())
            }
            Err(e) => {
                return (
                    MongoSettings::default(),
                    vec![Settings::warning(&e.to_string())],
                )
            }
        };
        match toml::from_str::<toml::Table>(&text) {
            Ok(raw) => MongoSettings::from_toml(raw.get("mongodb")),
            Err(e) => (
                MongoSettings::default(),
                vec![Settings::warning(e.message())],
            ),
        }
    }
}

/// How much reasoning effort the model spends (`effort` of a provider).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Effort {
    /// Least effort.
    Low,
    /// The model's own default.
    Medium,
    /// Default of this app.
    High,
    /// Extra high.
    Xhigh,
    /// Most effort.
    Max,
}

impl Effort {
    /// The value sent to the API and written in `config.toml`.
    pub fn as_str(self) -> &'static str {
        match self {
            Effort::Low => "low",
            Effort::Medium => "medium",
            Effort::High => "high",
            Effort::Xhigh => "xhigh",
            Effort::Max => "max",
        }
    }
}

/// The service a provider entry talks to (`kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderKind {
    /// The Anthropic Messages API.
    Anthropic,
    /// The OpenAI Responses API.
    OpenAi,
    /// The xAI API (Grok), in the Responses format too.
    XAi,
    /// OpenRouter: the models of many companies behind one key.
    OpenRouter,
    /// An Ollama server: models that run on the user's own machine.
    Ollama,
}

impl ProviderKind {
    /// Every service, in the order the model list shows them.
    pub const ALL: [ProviderKind; 5] = [
        ProviderKind::Anthropic,
        ProviderKind::OpenAi,
        ProviderKind::XAi,
        ProviderKind::Ollama,
        ProviderKind::OpenRouter,
    ];

    /// Its value in `config.toml` and `connections.toml`, and the name of
    /// the entry that exists without any configuration.
    pub fn id(self) -> &'static str {
        match self {
            ProviderKind::Anthropic => "anthropic",
            ProviderKind::OpenAi => "openai",
            ProviderKind::XAi => "xai",
            ProviderKind::OpenRouter => "openrouter",
            ProviderKind::Ollama => "ollama",
        }
    }

    /// Its name on the screen.
    pub fn name(self) -> &'static str {
        match self {
            ProviderKind::Anthropic => "Anthropic",
            ProviderKind::OpenAi => "OpenAI",
            ProviderKind::XAi => "xAI",
            ProviderKind::OpenRouter => "OpenRouter",
            ProviderKind::Ollama => "Ollama",
        }
    }

    /// The environment variable its API key is read from; `None`: it takes
    /// no key.
    pub fn key_var(self) -> Option<&'static str> {
        match self {
            ProviderKind::Anthropic => Some("ANTHROPIC_API_KEY"),
            ProviderKind::OpenAi => Some("OPENAI_API_KEY"),
            ProviderKind::XAi => Some("XAI_API_KEY"),
            ProviderKind::OpenRouter => Some("OPENROUTER_API_KEY"),
            ProviderKind::Ollama => None,
        }
    }

    /// Whether it asks for an API key.
    pub fn needs_key(self) -> bool {
        self.key_var().is_some()
    }

    /// The keyring id of its API key.
    pub fn key_id(self) -> String {
        format!("ai-provider:{}", self.id())
    }

    /// The model of an entry that names none; empty for Ollama, where it
    /// depends on what is installed.
    pub fn default_model(self) -> &'static str {
        match self {
            ProviderKind::Anthropic => DEFAULT_AI_MODEL,
            ProviderKind::OpenAi => DEFAULT_OPENAI_MODEL,
            ProviderKind::XAi => DEFAULT_XAI_MODEL,
            ProviderKind::OpenRouter => DEFAULT_OPENROUTER_MODEL,
            ProviderKind::Ollama => "",
        }
    }

    /// The models listed for a direct key: those that did well as
    /// OpenRouter's (see [`crate::ai::openrouter::RECOMMENDED`]).
    pub fn suggested_models(self) -> &'static [&'static str] {
        match self {
            ProviderKind::OpenAi => &[DEFAULT_OPENAI_MODEL, "gpt-6-luna"],
            ProviderKind::XAi => &[DEFAULT_XAI_MODEL],
            ProviderKind::Anthropic | ProviderKind::OpenRouter | ProviderKind::Ollama => &[],
        }
    }

    /// Where its API is, without the `/v1/…` path.
    pub fn default_base_url(self) -> &'static str {
        match self {
            ProviderKind::Anthropic => "https://api.anthropic.com",
            ProviderKind::OpenAi => "https://api.openai.com",
            ProviderKind::XAi => "https://api.x.ai",
            ProviderKind::OpenRouter => "https://openrouter.ai/api",
            ProviderKind::Ollama => "http://localhost:11434",
        }
    }
}

/// One `[ai.providers.<name>]` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderSettings {
    /// Which API adapter to use.
    pub kind: ProviderKind,
    /// The model id; empty when an Ollama entry names none.
    pub model: String,
    /// The reasoning effort.
    pub effort: Effort,
    /// Where the API is (no `/` at the end); only Ollama's can be changed.
    pub base_url: String,
}

impl ProviderSettings {
    /// The defaults of an entry of `kind`.
    pub fn of(kind: ProviderKind) -> ProviderSettings {
        ProviderSettings {
            kind,
            model: kind.default_model().to_string(),
            effort: Effort::High,
            base_url: kind.default_base_url().to_string(),
        }
    }

    /// Whether the model's name is of one of Ollama's cloud models, which
    /// the local server passes on to Ollama's own (`gpt-oss:120b-cloud`,
    /// `x:cloud`). One may have any other name too: the server knows
    /// ([`crate::ai::ollama::LocalModel::cloud`]).
    pub fn ollama_cloud(&self) -> bool {
        self.kind == ProviderKind::Ollama
            && self
                .model
                .rsplit_once([':', '-'])
                .is_some_and(|(_, tag)| tag.eq_ignore_ascii_case("cloud"))
    }

    /// Whether the API is on this machine.
    pub fn on_this_machine(&self) -> bool {
        is_loopback(&self.base_url)
    }

    /// What the first-use notice is accepted for: whoever gets the data.
    /// Another Ollama server, or a model that runs in its cloud (`cloud`),
    /// is asked about on its own.
    pub fn notice_id(&self, cloud: bool) -> String {
        let mut id = self.kind.id().to_string();
        if cloud {
            id.push_str("-cloud");
        }
        if self.base_url != self.kind.default_base_url() {
            id.push(' ');
            id.push_str(&self.base_url);
        }
        id
    }
}

impl Default for ProviderSettings {
    fn default() -> Self {
        ProviderSettings::of(ProviderKind::Anthropic)
    }
}

/// Default model of the Anthropic API.
pub const DEFAULT_AI_MODEL: &str = "claude-opus-5-5";

/// Default model of the OpenAI API.
pub const DEFAULT_OPENAI_MODEL: &str = "gpt-6.2-sol";

/// Default model of the xAI API.
pub const DEFAULT_XAI_MODEL: &str = "grok-4.7";

/// Default model of OpenRouter: the same one, under its name there.
pub const DEFAULT_OPENROUTER_MODEL: &str = "anthropic/claude-opus-5.5";

/// Name of the provider entry that exists without any configuration.
pub const DEFAULT_AI_PROVIDER: &str = "anthropic";

/// Accepted range of `[ai.agent] max_rows`.
const AI_MAX_ROWS: std::ops::RangeInclusive<u64> = 1..=5000;

/// Accepted range of `[ai.agent] max_steps`.
const AI_MAX_STEPS: std::ops::RangeInclusive<u64> = 1..=200;

/// Accepted range of `[ai.agent] query_timeout`, in seconds.
const AI_QUERY_TIMEOUT_SECS: std::ops::RangeInclusive<u64> = 1..=3600;

/// The `[ai.agent]` table: limits of one agent run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSettings {
    /// Result rows sent to the model per query (1 to 5000).
    pub max_rows: usize,
    /// Tool calls per question (1 to 200).
    pub max_steps: usize,
    /// Time allowed for one agent command (`query_timeout`, 1 to 3600
    /// seconds in the file).
    pub query_timeout: Duration,
}

impl Default for AgentSettings {
    fn default() -> Self {
        AgentSettings {
            max_rows: 200,
            max_steps: 30,
            query_timeout: Duration::from_secs(60),
        }
    }
}

/// The `[ai]` section: which provider the AI tab uses and the agent limits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiSettings {
    /// Name of the entry of `providers` in use.
    pub provider: String,
    /// The configured providers; always holds one of each kind, named by
    /// its [`ProviderKind::id`], which the file may change.
    pub providers: BTreeMap<String, ProviderSettings>,
    /// Agent limits.
    pub agent: AgentSettings,
}

impl Default for AiSettings {
    fn default() -> Self {
        AiSettings {
            provider: DEFAULT_AI_PROVIDER.to_string(),
            providers: ProviderKind::ALL
                .into_iter()
                .map(|k| (k.id().to_string(), ProviderSettings::of(k)))
                .collect(),
            agent: AgentSettings::default(),
        }
    }
}

impl AiSettings {
    /// The provider in use, or `None` when `provider` names no entry.
    pub fn active(&self) -> Option<(&str, &ProviderSettings)> {
        self.providers
            .get_key_value(&self.provider)
            .map(|(name, p)| (name.as_str(), p))
    }

    /// Builds the settings from the raw `ai` value of the file. A bad entry
    /// gives a translated warning and keeps its default; the rest applies.
    pub fn from_toml(value: Option<&toml::Value>) -> (AiSettings, Vec<String>) {
        let mut ai = AiSettings::default();
        let mut warnings = Vec::new();
        let Some(value) = value else {
            return (ai, warnings);
        };
        let Some(table) = value.as_table() else {
            warnings.push(ai_invalid("ai", value));
            return (ai, warnings);
        };
        match table.get("provider") {
            None => {}
            Some(toml::Value::String(name)) => {
                ai.provider = name.clone();
            }
            Some(other) => warnings.push(ai_invalid("ai.provider", other)),
        }
        match table.get("providers") {
            None => {}
            Some(toml::Value::Table(entries)) => {
                for (name, entry) in entries {
                    let base = ai.providers.get(name).cloned().unwrap_or_default();
                    let parsed = parse_provider(name, entry, base, &mut warnings);
                    ai.providers.insert(name.clone(), parsed);
                }
            }
            Some(other) => warnings.push(ai_invalid("ai.providers", other)),
        }
        match table.get("agent") {
            None => {}
            Some(toml::Value::Table(agent)) => {
                let d = AgentSettings::default();
                ai.agent = AgentSettings {
                    max_rows: ranged_int(
                        agent,
                        "ai.agent",
                        "max_rows",
                        &AI_MAX_ROWS,
                        &mut warnings,
                    )
                    .map_or(d.max_rows, |v| v as usize),
                    max_steps: ranged_int(
                        agent,
                        "ai.agent",
                        "max_steps",
                        &AI_MAX_STEPS,
                        &mut warnings,
                    )
                    .map_or(d.max_steps, |v| v as usize),
                    query_timeout: ranged_int(
                        agent,
                        "ai.agent",
                        "query_timeout",
                        &AI_QUERY_TIMEOUT_SECS,
                        &mut warnings,
                    )
                    .map_or(d.query_timeout, Duration::from_secs),
                };
            }
            Some(other) => warnings.push(ai_invalid("ai.agent", other)),
        }
        if ai.active().is_none() {
            warnings.push(ai_invalid(
                "ai.provider",
                &toml::Value::String(ai.provider.clone()),
            ));
        }
        (ai, warnings)
    }
}

/// The warning for an invalid `[ai]` value.
fn ai_invalid(key: &str, value: &toml::Value) -> String {
    trf(Msg::AiSettingInvalid, &[("key", &key), ("value", &value)])
}

/// Reads `[<section>] <key>` as an integer within `range`; a bad value adds a
/// warning and gives `None` (the default).
fn ranged_int(
    table: &toml::Table,
    section: &str,
    key: &str,
    range: &std::ops::RangeInclusive<u64>,
    warnings: &mut Vec<String>,
) -> Option<u64> {
    let value = table.get(key)?;
    match value.as_integer().and_then(|n| u64::try_from(n).ok()) {
        Some(n) if range.contains(&n) => Some(n),
        _ => {
            warnings.push(ai_invalid(&format!("{section}.{key}"), value));
            None
        }
    }
}

/// Reads one `[ai.providers.<name>]` entry over `base`.
fn parse_provider(
    name: &str,
    entry: &toml::Value,
    base: ProviderSettings,
    warnings: &mut Vec<String>,
) -> ProviderSettings {
    let mut out = base;
    let Some(table) = entry.as_table() else {
        warnings.push(ai_invalid(&format!("ai.providers.{name}"), entry));
        return out;
    };
    if let Some(v) = table.get("kind") {
        let key = format!("ai.providers.{name}.kind");
        match v.as_str() {
            Some("openai-compatible") => {
                warnings.push(trf(
                    Msg::AiProviderUnsupported,
                    &[("key", &key), ("kind", &v)],
                ));
            }
            k => match ProviderKind::ALL.into_iter().find(|p| k == Some(p.id())) {
                // Another service has other models.
                Some(kind) if kind != out.kind => out = ProviderSettings::of(kind),
                Some(_) => {}
                None => warnings.push(ai_invalid(&key, v)),
            },
        }
    }
    if let Some(v) = table.get("base_url") {
        // Only a server of the user's own has an address to tell: a key is
        // never sent anywhere but to its service.
        match v.as_str().and_then(server_url) {
            Some(url) if out.kind == ProviderKind::Ollama => out.base_url = url,
            _ => warnings.push(ai_invalid(&format!("ai.providers.{name}.base_url"), v)),
        }
    }
    if let Some(v) = table.get("model") {
        match v.as_str() {
            Some(m) if !m.trim().is_empty() => out.model = m.to_string(),
            _ => warnings.push(ai_invalid(&format!("ai.providers.{name}.model"), v)),
        }
    }
    if let Some(v) = table.get("effort") {
        match v.clone().try_into::<Effort>() {
            Ok(e) => out.effort = e,
            Err(_) => warnings.push(ai_invalid(&format!("ai.providers.{name}.effort"), v)),
        }
    }
    out
}

/// Whether `url` is of this machine.
pub fn is_loopback(url: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(url) else {
        return false;
    };
    let host = url.host_str().unwrap_or_default();
    host == "localhost"
        || host
            .trim_matches(['[', ']'])
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// The address of an `http://` or `https://` server, without the `/` at its
/// end; `None` when `text` is not one.
fn server_url(text: &str) -> Option<String> {
    let url = reqwest::Url::parse(text.trim()).ok()?;
    let plain = matches!(url.scheme(), "http" | "https")
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none();
    plain.then(|| url.as_str().trim_end_matches('/').to_string())
}

/// Default of [`Settings::connect_timeout`].
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Accepted range of `connect_timeout_secs`, in seconds.
const CONNECT_TIMEOUT_SECS: std::ops::RangeInclusive<u64> = 1..=120;

/// Everything read from `config.toml`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// UI language (`pt-BR` or `en`); the environment decides when absent.
    pub language: Option<String>,
    /// How copies reach the system clipboard.
    pub clipboard: ClipboardMode,
    /// Editor key scheme (`standard` or `vim`).
    pub keymap: Keymap,
    /// Whether the mouse is captured (clicks, wheel and drag act in the
    /// app); `false` leaves it to the terminal (text selection).
    pub mouse: bool,
    /// Whether clickable buttons are drawn (they also need `mouse`).
    pub buttons: bool,
    /// Which glyphs the trees, tabs and buttons use.
    pub icons: crate::ui::icons::IconSet,
    /// Editor defaults.
    pub editor: EditorDefaults,
    /// How long opening a network connection may take
    /// (`connect_timeout_secs`, 1 to 120 seconds).
    #[serde(rename = "connect_timeout_secs", deserialize_with = "connect_timeout")]
    pub connect_timeout: Duration,
    /// Autocompletion (`[completion]`).
    pub completion: CompletionSettings,
    /// The SQL formatter (`[format]`).
    pub format: FormatSettings,
    /// Query parameters (`[parameters]`).
    pub parameters: ParameterSettings,
    /// The Run (`[execution]`), read leniently by
    /// [`ExecutionSettings::from_toml`].
    #[serde(skip)]
    pub execution: ExecutionSettings,
    /// `[mongodb]`, read leniently by [`MongoSettings::from_toml`].
    #[serde(skip)]
    pub mongodb: MongoSettings,
    /// The raw `[theme]` value, validated field by field by
    /// [`crate::ui::theme::Theme::resolve`] so a bad color never discards
    /// the rest of the file. `None` when the section is absent.
    pub theme: Option<toml::Value>,
    /// The color mode detected from the environment by `main`; never read
    /// from the file (`[theme] colors` overrides it).
    #[serde(skip)]
    pub color_mode: ColorMode,
    /// The `[keys]` section as written, validated by
    /// [`crate::app::keys::Bindings::build`] so a bad entry never discards
    /// the rest of the file.
    pub keys: KeySettings,
    /// The `[ai]` section, read leniently by [`AiSettings::from_toml`] (a
    /// bad value warns and keeps its default instead of discarding the file).
    #[serde(skip)]
    pub ai: AiSettings,
    /// What the TUI does about new releases (`updates`: `auto`, `notify`
    /// or `off`).
    pub updates: crate::update::Mode,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            language: None,
            clipboard: ClipboardMode::default(),
            keymap: Keymap::default(),
            mouse: true,
            buttons: true,
            icons: crate::ui::icons::IconSet::default(),
            editor: EditorDefaults::default(),
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            completion: CompletionSettings::default(),
            format: FormatSettings::default(),
            parameters: ParameterSettings::default(),
            execution: ExecutionSettings::default(),
            mongodb: MongoSettings::default(),
            theme: None,
            color_mode: ColorMode::default(),
            keys: KeySettings::default(),
            ai: AiSettings::default(),
            updates: crate::update::Mode::default(),
        }
    }
}

/// Reads `connect_timeout_secs`; a value out of range is an error, so the
/// file falls back to the defaults with a warning like any other bad value.
fn connect_timeout<'de, D: Deserializer<'de>>(d: D) -> Result<Duration, D::Error> {
    let secs = u64::deserialize(d)?;
    if CONNECT_TIMEOUT_SECS.contains(&secs) {
        Ok(Duration::from_secs(secs))
    } else {
        Err(serde::de::Error::custom(format!(
            "connect_timeout_secs must be between {} and {}, got {secs}",
            CONNECT_TIMEOUT_SECS.start(),
            CONNECT_TIMEOUT_SECS.end()
        )))
    }
}

impl Settings {
    /// Reads `path`; a missing file gives the defaults. Errors carry the
    /// bare reason (see [`Settings::warning`] for the status-bar text).
    pub fn read(path: &Path) -> Result<Settings, String> {
        Settings::read_with_warnings(path).map(|(s, _)| s)
    }

    /// Like [`Settings::read`], also returning the translated warnings of
    /// entries that were ignored without discarding the file (`[ai]`).
    pub fn read_with_warnings(path: &Path) -> Result<(Settings, Vec<String>), String> {
        match std::fs::read_to_string(path) {
            Ok(text) => {
                let mut settings: Settings =
                    toml::from_str(&text).map_err(|e| e.message().to_string())?;
                let raw: toml::Table =
                    toml::from_str(&text).map_err(|e| e.message().to_string())?;
                let (ai, mut warnings) = AiSettings::from_toml(raw.get("ai"));
                settings.ai = ai;
                let (execution, more) = ExecutionSettings::from_toml(raw.get("execution"));
                settings.execution = execution;
                warnings.extend(more);
                let (mongodb, more) = MongoSettings::from_toml(raw.get("mongodb"));
                settings.mongodb = mongodb;
                warnings.extend(more);
                Ok((settings, warnings))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                Ok((Settings::default(), Vec::new()))
            }
            Err(e) => Err(e.to_string()),
        }
    }

    /// Reads `path`. A missing file gives the defaults silently; an unreadable
    /// or invalid one gives the defaults and a warning for the status bar.
    /// Warnings about single ignored entries are joined with `"; "`.
    /// The file is never modified here.
    pub fn load(path: &Path) -> (Settings, Option<String>) {
        match Settings::read_with_warnings(path) {
            Ok((s, warnings)) => (s, (!warnings.is_empty()).then(|| warnings.join("; "))),
            Err(msg) => (Settings::default(), Some(Settings::warning(&msg))),
        }
    }

    /// The status-bar warning for a [`Settings::read`] error, in the current
    /// locale.
    pub fn warning(msg: &str) -> String {
        trf(Msg::ConfigInvalid, &[("msg", &msg)])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mongo_settings_load_reads_only_the_mongodb_table() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "[editor]\ntab_width = \"x\"\n[mongodb]\nsample_size = 5\nstack_limit_kb = 1\n",
        )
        .unwrap();
        let (m, warnings) = MongoSettings::load(&path);
        assert_eq!(m.sample_size, 5);
        assert_eq!(m.stack_limit_kb, MongoSettings::default().stack_limit_kb);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("stack_limit_kb"), "{warnings:?}");
    }

    #[test]
    fn mongo_settings_load_missing_is_silent_and_bad_toml_warns() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            MongoSettings::load(&dir.path().join("none.toml")),
            (MongoSettings::default(), vec![])
        );
        let bad = dir.path().join("config.toml");
        std::fs::write(&bad, "[mongodb\n").unwrap();
        let (m, warnings) = MongoSettings::load(&bad);
        assert_eq!(m, MongoSettings::default());
        assert_eq!(warnings.len(), 1);
    }

    #[test]
    fn mongodb_is_lenient() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let load = |text: &str| {
            std::fs::write(&path, text).unwrap();
            Settings::load(&path)
        };
        let (s, warn) = load("language = \"en\"\n");
        assert_eq!((s.mongodb, warn), (MongoSettings::default(), None));
        assert_eq!(
            MongoSettings::default(),
            MongoSettings {
                sample_size: 100,
                memory_limit_mb: 256,
                stack_limit_kb: 1024
            }
        );
        let (s, warn) =
            load("[mongodb]\nsample_size = 500\nmemory_limit_mb = 64\nstack_limit_kb = 512\n");
        assert_eq!(
            s.mongodb,
            MongoSettings {
                sample_size: 500,
                memory_limit_mb: 64,
                stack_limit_kb: 512
            }
        );
        assert_eq!(warn, None);
        for bad in [
            "sample_size = 0",
            "sample_size = 10001",
            "memory_limit_mb = 8",
            "stack_limit_kb = 256",
            "stack_limit_kb = \"big\"",
        ] {
            let (s, warn) = load(&format!("language = \"en\"\n[mongodb]\n{bad}\n"));
            assert_eq!(s.mongodb, MongoSettings::default(), "{bad}");
            assert_eq!(
                s.language.as_deref(),
                Some("en"),
                "the rest of the file stays"
            );
            let key = format!("mongodb.{}", bad.split(' ').next().unwrap());
            assert!(warn.unwrap().contains(&key), "{bad}");
        }
        let (_, warn) = load("mongodb = 1\n");
        assert!(warn.unwrap().contains("mongodb"));
    }

    #[test]
    fn execution_is_lenient() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let load = |text: &str| {
            std::fs::write(&path, text).unwrap();
            Settings::load(&path)
        };
        let (s, warn) = load("language = \"en\"\n");
        assert_eq!(s.execution.inside_statement, InsideStatement::Ask);
        assert_eq!(warn, None);
        let (s, warn) = load("[execution]\ninside_statement = \"smallest\"\n");
        assert_eq!(s.execution.inside_statement, InsideStatement::Smallest);
        assert_eq!(warn, None);
        let (s, _) = load("[execution]\ninside_statement = \"largest\"\n");
        assert_eq!(s.execution.inside_statement, InsideStatement::Largest);
        // A bad value warns and keeps the default and the rest of the file.
        let (s, warn) = load("language = \"en\"\n[execution]\ninside_statement = \"none\"\n");
        assert_eq!(s.execution.inside_statement, InsideStatement::Ask);
        assert_eq!(s.language.as_deref(), Some("en"));
        assert!(warn.unwrap().contains("execution.inside_statement"));
        let (s, warn) = load("[execution]\ninside_statement = 3\n");
        assert_eq!(s.execution.inside_statement, InsideStatement::Ask);
        assert!(warn.is_some());
        let (_, warn) = load("execution = 1\n");
        assert!(warn.unwrap().contains("execution"));
    }

    #[test]
    fn load_missing_invalid_and_full() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        assert_eq!(Settings::load(&path), (Settings::default(), None));

        std::fs::write(&path, "language = 3").unwrap();
        let (s, warn) = Settings::load(&path);
        assert_eq!(s, Settings::default());
        assert!(warn.is_some());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "language = 3");

        std::fs::write(
            &path,
            "language = \"pt-BR\"\nclipboard = \"osc52\"\n[editor]\nindent_style = \"tab\"\n\
             indent_size = 2\ntab_width = 8\ninsert_final_newline = true\n\
             trim_trailing_whitespace = true\n",
        )
        .unwrap();
        let (s, warn) = Settings::load(&path);
        assert_eq!(warn, None);
        assert_eq!(s.language.as_deref(), Some("pt-BR"));
        assert_eq!(s.clipboard, ClipboardMode::Osc52);
        assert_eq!(
            s.editor,
            EditorDefaults {
                indent_style: IndentStyle::Tab,
                indent_size: 2,
                tab_width: Some(8),
                insert_final_newline: true,
                trim_trailing_whitespace: true,
            }
        );
    }

    #[test]
    fn parameters_table() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let s = Settings::default();
        assert_eq!(
            s.parameters.formats_for(DriverKind::Mysql),
            ParamFormat::ALL
        );

        std::fs::write(
            &path,
            "[parameters]\nformats = [\"${}\", \":name\"]\npostgres = []\nsqlite = [\"?\", \"$1\", \"#{}\"]\n",
        )
        .unwrap();
        let (s, warn) = Settings::load(&path);
        assert_eq!(warn, None);
        let p = &s.parameters;
        assert_eq!(
            p.formats_for(DriverKind::Mysql),
            [ParamFormat::Template, ParamFormat::Named]
        );
        assert_eq!(
            p.formats_for(DriverKind::Mariadb),
            [ParamFormat::Template, ParamFormat::Named]
        );
        assert!(p.formats_for(DriverKind::Postgres).is_empty());
        assert_eq!(
            p.formats_for(DriverKind::Sqlite),
            [
                ParamFormat::Question,
                ParamFormat::Numbered,
                ParamFormat::Mybatis
            ]
        );

        // An unknown format or key is an error: the defaults and a warning.
        for bad in ["formats = [\"@name\"]", "postgress = []"] {
            std::fs::write(&path, format!("[parameters]\n{bad}\n")).unwrap();
            let (s, warn) = Settings::load(&path);
            assert_eq!(s, Settings::default(), "{bad}");
            assert!(warn.is_some(), "{bad}");
        }
    }

    #[test]
    fn theme_table() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "language = \"en\"\n").unwrap();
        let (s, warn) = Settings::load(&path);
        assert_eq!((s.theme, warn), (None, None));

        std::fs::write(
            &path,
            "keymap = \"vim\"\n[theme]\nname = \"light\"\nkeyword = \"#7aa2f7\"\nbad = [1]\n\
             [editor]\nindent_size = 2\n",
        )
        .unwrap();
        let (s, warn) = Settings::load(&path);
        assert_eq!(warn, None);
        let theme = s.theme.as_ref().unwrap();
        assert_eq!(theme["name"].as_str(), Some("light"));
        assert_eq!(s.keymap, Keymap::Vim);
        assert_eq!(s.editor.indent_size, 2);

        // A `[theme]` that is not even a table keeps the rest of the file.
        std::fs::write(&path, "keymap = \"vim\"\ntheme = 3\n").unwrap();
        let (s, warn) = Settings::load(&path);
        assert_eq!(warn, None);
        assert_eq!(s.keymap, Keymap::Vim);
        assert_eq!(s.theme, Some(toml::Value::Integer(3)));
    }

    #[test]
    fn keys_section_never_resets_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "keymap = \"vim\"\n[keys]\nrun = 5\nfind = \"Ctrl+G\"\n[keys.files]\nnew_file = [\"n\"]\n",
        )
        .unwrap();
        let (s, warn) = Settings::load(&path);
        assert_eq!(warn, None);
        assert_eq!(s.keymap, Keymap::Vim);
        assert_eq!(
            s.keys.tables["keys"]["find"],
            super::super::keys::KeySpec::One("Ctrl+G".into())
        );
        std::fs::write(&path, "keymap = \"vim\"\nkeys = 3\n").unwrap();
        let (s, warn) = Settings::load(&path);
        assert_eq!(warn, None);
        assert_eq!(s.keymap, Keymap::Vim);
        assert_eq!(s.keys.not_tables, vec!["keys".to_string()]);
    }

    #[test]
    fn updates_are_automatic_unless_the_file_says_otherwise() {
        use crate::update::Mode;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        assert_eq!(Settings::load(&path).0.updates, Mode::Auto);
        for (text, mode) in [
            ("notify", Mode::Notify),
            ("off", Mode::Off),
            ("auto", Mode::Auto),
        ] {
            std::fs::write(&path, format!("updates = \"{text}\"\n")).unwrap();
            assert_eq!(
                Settings::load(&path),
                (
                    Settings {
                        updates: mode,
                        ..Settings::default()
                    },
                    None
                )
            );
        }
        std::fs::write(&path, "updates = \"never\"\n").unwrap();
        let (s, warn) = Settings::load(&path);
        assert_eq!(s.updates, Mode::Auto);
        assert!(warn.is_some());
    }

    #[test]
    fn mouse_is_on_unless_the_file_says_otherwise() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        assert!(Settings::default().mouse);
        std::fs::write(&path, "language = \"en\"\n").unwrap();
        assert!(Settings::load(&path).0.mouse);
        std::fs::write(&path, "mouse = false\n").unwrap();
        let (s, warn) = Settings::load(&path);
        assert_eq!((s.mouse, warn), (false, None));
    }

    #[test]
    fn buttons_are_on_unless_the_file_says_otherwise() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        assert!(Settings::default().buttons);
        std::fs::write(&path, "buttons = false\n").unwrap();
        let (s, warn) = Settings::load(&path);
        assert_eq!((s.buttons, warn), (false, None));
        std::fs::write(&path, "buttons = \"x\"\n").unwrap();
        let (s, warn) = Settings::load(&path);
        std::fs::write(&path, "mouse = \"x\"\n").unwrap();
        let (_, mouse_warn) = Settings::load(&path);
        assert_eq!(s, Settings::default());
        assert!(warn.is_some() && mouse_warn.is_some());
    }

    #[test]
    fn icons_reads_three_values_and_warns_on_unknown() {
        use crate::ui::icons::IconSet;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        assert_eq!(Settings::default().icons, IconSet::Emoji);
        for (text, want) in [
            ("emoji", IconSet::Emoji),
            ("nerd", IconSet::Nerd),
            ("none", IconSet::None),
        ] {
            std::fs::write(&path, format!("icons = \"{text}\"\n")).unwrap();
            let (s, warn) = Settings::load(&path);
            assert_eq!((s.icons, warn), (want, None), "{text}");
        }
        // Like `keymap`: an unknown value falls back to the defaults with a
        // warning.
        std::fs::write(&path, "icons = \"fancy\"\n").unwrap();
        let (s, warn) = Settings::load(&path);
        assert_eq!(s, Settings::default());
        assert!(warn.is_some());
    }

    #[test]
    fn keymap_parses() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "language = \"en\"\n").unwrap();
        let (s, warn) = Settings::load(&path);
        assert_eq!((s.keymap, warn), (Keymap::Standard, None));

        std::fs::write(&path, "keymap = \"vim\"\n").unwrap();
        let (s, warn) = Settings::load(&path);
        assert_eq!((s.keymap, warn), (Keymap::Vim, None));

        std::fs::write(&path, "keymap = \"emacs\"\n").unwrap();
        let (s, warn) = Settings::load(&path);
        assert_eq!(s, Settings::default());
        assert!(warn.is_some());
    }

    #[test]
    fn connect_timeout_bounds() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        assert_eq!(Settings::default().connect_timeout, Duration::from_secs(10));
        for bad in ["0", "999", "-1", "\"10\""] {
            std::fs::write(&path, format!("connect_timeout_secs = {bad}\n")).unwrap();
            let (s, warn) = Settings::load(&path);
            assert_eq!(s, Settings::default(), "{bad}");
            assert!(warn.is_some(), "{bad}");
        }
        for (secs, want) in [(30, 30), (1, 1), (120, 120)] {
            std::fs::write(&path, format!("connect_timeout_secs = {secs}\n")).unwrap();
            let (s, warn) = Settings::load(&path);
            assert_eq!(warn, None);
            assert_eq!(s.connect_timeout, Duration::from_secs(want));
        }
    }

    #[test]
    fn completion_section() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let defaults = CompletionSettings {
            auto_open: true,
            auto_open_delay: Duration::from_millis(60),
            keyword_case: KeywordCase::Preserve,
        };
        assert_eq!(Settings::default().completion, defaults);
        std::fs::write(&path, "language = \"en\"\n").unwrap();
        let (s, warn) = Settings::load(&path);
        assert_eq!((s.completion, warn), (defaults.clone(), None));

        std::fs::write(
            &path,
            "[completion]\nauto_open = false\nauto_open_delay_ms = 250\n\
             keyword_case = \"upper\"\n",
        )
        .unwrap();
        let (s, warn) = Settings::load(&path);
        assert_eq!(warn, None);
        assert_eq!(
            s.completion,
            CompletionSettings {
                auto_open: false,
                auto_open_delay: Duration::from_millis(250),
                keyword_case: KeywordCase::Upper,
            }
        );
        for (ms, want) in [(0, 0), (1000, 1000)] {
            std::fs::write(&path, format!("[completion]\nauto_open_delay_ms = {ms}\n")).unwrap();
            let (s, warn) = Settings::load(&path);
            assert_eq!(warn, None);
            assert_eq!(s.completion.auto_open_delay, Duration::from_millis(want));
            assert!(s.completion.auto_open);
        }
        // Out of range or of the wrong kind: everything back to the
        // defaults, with a warning (the `config.toml` rule).
        for bad in [
            "auto_open_delay_ms = 5000",
            "auto_open_delay_ms = -1",
            "keyword_case = \"title\"",
            "auto_open = \"yes\"",
        ] {
            std::fs::write(&path, format!("keymap = \"vim\"\n[completion]\n{bad}\n")).unwrap();
            let (s, warn) = Settings::load(&path);
            assert_eq!(s, Settings::default(), "{bad}");
            assert!(warn.is_some(), "{bad}");
        }
    }

    #[test]
    fn format_table() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let defaults = FormatSettings {
            keyword_case: KeywordCase::Upper,
            lines_between_statements: 1,
            max_line_length: 120,
        };
        assert_eq!(Settings::default().format, defaults);
        std::fs::write(&path, "language = \"en\"\n").unwrap();
        let (s, warn) = Settings::load(&path);
        assert_eq!((s.format, warn), (defaults, None));

        std::fs::write(
            &path,
            "[format]\nkeyword_case = \"lower\"\nlines_between_statements = 2\n\
             max_line_length = 80\n",
        )
        .unwrap();
        let (s, warn) = Settings::load(&path);
        assert_eq!(warn, None);
        assert_eq!(
            s.format,
            FormatSettings {
                keyword_case: KeywordCase::Lower,
                lines_between_statements: 2,
                max_line_length: 80,
            }
        );
        for (k, v) in [("lines_between_statements", 0), ("max_line_length", 1000)] {
            std::fs::write(&path, format!("[format]\n{k} = {v}\n")).unwrap();
            assert_eq!(Settings::load(&path).1, None, "{k}={v}");
        }
        for bad in [
            "max_line_length = 39",
            "max_line_length = 1001",
            "lines_between_statements = 3",
            "lines_between_statements = -1",
            "keyword_case = \"title\"",
        ] {
            std::fs::write(&path, format!("keymap = \"vim\"\n[format]\n{bad}\n")).unwrap();
            let (s, warn) = Settings::load(&path);
            assert_eq!(s, Settings::default(), "{bad}");
            assert!(warn.is_some(), "{bad}");
        }
    }

    fn ai_load(toml_text: &str) -> (Settings, Option<String>) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, toml_text).unwrap();
        Settings::load(&path)
    }

    #[test]
    fn ai_defaults() {
        let s = Settings::default();
        assert_eq!(s.ai.provider, "anthropic");
        let (name, p) = s.ai.active().unwrap();
        assert_eq!(
            (name, p.kind, p.model.as_str(), p.effort),
            (
                "anthropic",
                ProviderKind::Anthropic,
                "claude-opus-5-5",
                Effort::High
            )
        );
        assert_eq!(s.ai.agent.max_rows, 200);
        assert_eq!(s.ai.agent.max_steps, 30);
        assert_eq!(s.ai.agent.query_timeout, Duration::from_secs(60));
        assert_eq!(Effort::Xhigh.as_str(), "xhigh");
    }

    #[test]
    fn ai_section_overrides_and_keeps_defaults() {
        let (s, warn) = ai_load(
            "keymap = \"vim\"\n[ai.providers.anthropic]\nmodel = \"claude-sonnet-5-5\"\n\
             effort = \"medium\"\n[ai.agent]\nmax_rows = 50\n",
        );
        assert_eq!(warn, None);
        assert_eq!(s.keymap, Keymap::Vim);
        let (_, p) = s.ai.active().unwrap();
        assert_eq!(p.model, "claude-sonnet-5-5");
        assert_eq!(p.effort, Effort::Medium);
        assert_eq!(p.kind, ProviderKind::Anthropic);
        assert_eq!(s.ai.agent.max_rows, 50);
        assert_eq!(s.ai.agent.max_steps, 30);
        assert_eq!(s.ai.agent.query_timeout, Duration::from_secs(60));

        // Extra providers coexist with the default one.
        let (s, warn) = ai_load(
            "[ai]\nprovider = \"work\"\n[ai.providers.work]\nkind = \"anthropic\"\n\
             model = \"m\"\neffort = \"max\"\n[ai.agent]\nmax_rows = 5000\nmax_steps = 200\n\
             query_timeout = 3600\n",
        );
        assert_eq!(warn, None);
        assert_eq!(s.ai.providers.len(), ProviderKind::ALL.len() + 1);
        let (name, p) = s.ai.active().unwrap();
        assert_eq!(
            (name, p.model.as_str(), p.effort),
            ("work", "m", Effort::Max)
        );
        assert_eq!(s.ai.agent.query_timeout, Duration::from_secs(3600));
    }

    #[test]
    fn openrouter_exists_without_configuration() {
        let (s, warn) = ai_load("[ai]\nprovider = \"openrouter\"\n");
        assert_eq!(warn, None);
        let (name, p) = s.ai.active().unwrap();
        assert_eq!(name, "openrouter");
        assert_eq!(*p, ProviderSettings::of(ProviderKind::OpenRouter));
        assert_eq!(p.model, "anthropic/claude-opus-5.5");

        // Its own table keeps the kind; another entry names it.
        let (s, warn) = ai_load(
            "[ai]\nprovider = \"cheap\"\n[ai.providers.openrouter]\nmodel = \"x-ai/grok-4.7\"\n\
             [ai.providers.cheap]\nkind = \"openrouter\"\neffort = \"low\"\n",
        );
        assert_eq!(warn, None);
        let p = &s.ai.providers["openrouter"];
        assert_eq!(
            (p.kind, p.model.as_str()),
            (ProviderKind::OpenRouter, "x-ai/grok-4.7")
        );
        let (_, p) = s.ai.active().unwrap();
        assert_eq!(
            (p.kind, p.model.as_str(), p.effort),
            (
                ProviderKind::OpenRouter,
                "anthropic/claude-opus-5.5",
                Effort::Low
            )
        );
    }

    #[test]
    fn every_provider_exists_without_configuration() {
        for (id, model) in [
            ("anthropic", "claude-opus-5-5"),
            ("openai", "gpt-6.2-sol"),
            ("xai", "grok-4.7"),
            ("ollama", ""),
            ("openrouter", "anthropic/claude-opus-5.5"),
        ] {
            let (s, warn) = ai_load(&format!("[ai]\nprovider = \"{id}\"\n"));
            assert_eq!(warn, None);
            let (name, p) = s.ai.active().unwrap();
            assert_eq!((name, p.kind.id(), p.model.as_str()), (id, id, model));
        }
    }

    #[test]
    fn only_ollama_takes_an_address() {
        let (s, warn) = ai_load(
            "[ai.providers.ollama]\nmodel = \"qwen3\"\nbase_url = \"http://192.168.0.9:11434/\"\n",
        );
        assert_eq!(warn, None);
        let p = &s.ai.providers["ollama"];
        assert_eq!(p.base_url, "http://192.168.0.9:11434");
        assert_eq!(p.model, "qwen3");
        for bad in [
            "[ai.providers.ollama]\nbase_url = \"localhost:11434\"\n",
            "[ai.providers.ollama]\nbase_url = \"file:///etc\"\n",
            "[ai.providers.ollama]\nbase_url = \"http://me:pw@host\"\n",
            "[ai.providers.ollama]\nbase_url = 3\n",
            // A key goes to its own service only.
            "[ai.providers.openai]\nbase_url = \"https://example.com\"\n",
        ] {
            let (s, warn) = ai_load(bad);
            assert!(warn.unwrap().contains("base_url"), "{bad}");
            assert_eq!(s.ai, AiSettings::default(), "{bad}");
        }
    }

    #[test]
    fn loopback_addresses() {
        for (url, is) in [
            ("http://localhost:11434", true),
            ("http://127.0.0.2:1", true),
            ("http://[::1]:11434", true),
            ("http://192.168.0.9:11434", false),
            ("http://localhost.example.com", false),
        ] {
            assert_eq!(is_loopback(url), is, "{url}");
        }
    }

    #[test]
    fn the_notice_is_for_whoever_gets_the_data() {
        let mut p = ProviderSettings::of(ProviderKind::Ollama);
        p.model = "qwen3:4b".into();
        assert!(!p.ollama_cloud());
        for cloud in ["gpt-oss:120b-cloud", "kimi:cloud", "x:120b-CLOUD"] {
            p.model = cloud.into();
            assert!(p.ollama_cloud(), "{cloud}");
        }
        p.model = "cloud-tuned".into();
        assert!(!p.ollama_cloud());
        assert_eq!(p.notice_id(false), "ollama");
        assert_eq!(p.notice_id(true), "ollama-cloud");
        p.base_url = "http://box:11434".into();
        assert_eq!(p.notice_id(false), "ollama http://box:11434");
        assert_eq!(p.notice_id(true), "ollama-cloud http://box:11434");
        let xai = ProviderSettings::of(ProviderKind::XAi);
        assert_eq!(xai.notice_id(false), "xai");
    }

    #[test]
    fn ai_bad_values_warn_and_fall_back() {
        let (s, warn) = ai_load(
            "keymap = \"vim\"\n[ai.providers.anthropic]\neffort = \"turbo\"\n\
             [ai.agent]\nmax_rows = 0\nquery_timeout = 0\nmax_steps = 201\n",
        );
        let warn = warn.unwrap();
        for needle in ["effort", "turbo", "max_rows", "query_timeout", "max_steps"] {
            assert!(warn.contains(needle), "{needle} in {warn}");
        }
        assert_eq!(s.keymap, Keymap::Vim);
        assert_eq!(s.ai, AiSettings::default());

        let (s, warn) = ai_load("[ai]\nprovider = \"nope\"\n");
        assert!(warn.unwrap().contains("nope"));
        assert_eq!(s.ai.active(), None);

        let (s, warn) =
            ai_load("[ai.providers.anthropic]\nkind = \"openai-compatible\"\nmodel = \"x\"\n");
        assert!(warn.unwrap().contains("openai-compatible"));
        let (_, p) = s.ai.active().unwrap();
        assert_eq!((p.kind, p.model.as_str()), (ProviderKind::Anthropic, "x"));

        let (s, warn) = ai_load("[ai.providers.anthropic]\nkind = \"zzz\"\n");
        assert!(warn.unwrap().contains("zzz"));
        assert_eq!(s.ai, AiSettings::default());

        let (s, warn) = ai_load("ai = 3\nkeymap = \"vim\"\n");
        assert!(warn.is_some());
        assert_eq!((s.ai, s.keymap), (AiSettings::default(), Keymap::Vim));
    }

    #[test]
    fn ai_warnings_come_separately_from_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[ai.agent]\nmax_rows = 0\nmax_steps = 0\n").unwrap();
        let (_, warnings) = Settings::read_with_warnings(&path).unwrap();
        assert_eq!(warnings.len(), 2);
    }

    #[test]
    fn partial_file_keeps_other_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[editor]\nindent_size = 2\n").unwrap();
        let (s, warn) = Settings::load(&path);
        assert_eq!(warn, None);
        assert_eq!(s.editor.indent_size, 2);
        assert_eq!(s.editor.indent_style, IndentStyle::Space);
        assert_eq!(s.clipboard, ClipboardMode::Auto);
    }
}
