//! Keeps `reference/config.md` (both languages) in step with the settings the
//! code reads: every key is documented, nothing unknown is, and the complete
//! example is a valid file.

mod common;

use common::docs::{headings, read, repo};
use databasetui::config::settings::{AiSettings, Settings};
use databasetui::ui::theme::{ColorMode, Theme};

/// `(section, key)` pairs; the section is `""` for the top level.
type Keys = Vec<(String, String)>;

/// Keys derived from the code: the field names of `Settings::default()`'s
/// `Debug` output (sections found by indentation) and of the default theme.
fn expected_keys() -> Keys {
    let dump = format!("{:#?}", Settings::default());
    let mut keys: Keys = Vec::new();
    let mut section = String::new();
    for line in dump.lines() {
        let indent = line.len() - line.trim_start().len();
        let Some((name, rest)) = line.trim_start().split_once(": ") else {
            continue;
        };
        match indent {
            4 => {
                section.clear();
                if rest.ends_with('{') {
                    section = name.to_string();
                } else if !["color_mode", "theme", "keys", "ai"].contains(&name) {
                    keys.push((String::new(), rename(name)));
                }
            }
            8 if !section.is_empty() && !["keys", "ai"].contains(&section.as_str()) => {
                keys.push((section.clone(), rename(name)));
            }
            _ => {}
        }
    }
    // `[ai]` is read leniently (not through serde), so its keys are listed
    // here; `ai.providers.<name>` stands for any provider entry.
    for (section, names) in [
        ("ai", &["provider"][..]),
        (
            "ai.providers.<name>",
            &[
                "kind", "model", "effort", "command", "args", "mode", "ladder",
            ],
        ),
        ("ai.providers.<name>.ladder.<step>", &["model", "effort"]),
        ("ai.agent", &["max_rows", "max_steps", "query_timeout"]),
    ] {
        for k in names {
            keys.push((section.into(), (*k).into()));
        }
    }
    for k in ["name", "colors"] {
        keys.push(("theme".into(), k.into()));
    }
    let theme = format!("{:#?}", Theme::resolve(None, ColorMode::TrueColor).0);
    for line in theme.lines().skip(1) {
        if let Some((name, _)) = line.trim().split_once(": ") {
            keys.push(("theme".into(), name.to_string()));
        }
    }
    keys
}

/// Field names that differ from the `config.toml` key.
fn rename(field: &str) -> String {
    match field {
        "connect_timeout" => "connect_timeout_secs",
        "auto_open_delay" => "auto_open_delay_ms",
        other => other,
    }
    .to_string()
}

/// The section a `##` heading of the page stands for (`""` = top level).
fn section_of(heading: &str) -> Option<String> {
    if heading == "Top level" || heading == "Nível superior" {
        return Some(String::new());
    }
    let inner = heading.strip_prefix("`[")?.strip_suffix("]`")?;
    Some(
        inner
            .replace("<nome>", "<name>")
            .replace("<degrau>", "<step>"),
    )
}

/// The keys documented in the page: first cell of each table row under a
/// section heading.
fn documented_keys(md: &str) -> Keys {
    let mut keys = Keys::new();
    let mut section: Option<String> = None;
    let mut fenced = false;
    for line in md.lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
        }
        if fenced {
            continue;
        }
        if let Some(h) = line.strip_prefix("## ") {
            section = section_of(h.trim());
        } else if let (Some(sec), Some(row)) = (&section, line.strip_prefix("| `")) {
            if let Some((key, _)) = row.split_once('`') {
                keys.push((sec.clone(), key.to_string()));
            }
        }
    }
    keys
}

fn config_page(lang: &str) -> String {
    read(&repo().join("docs").join(lang).join("reference/config.md"))
}

#[test]
fn every_setting_is_documented() {
    for lang in ["en", "pt-BR"] {
        let documented = documented_keys(&config_page(lang));
        for (section, key) in expected_keys() {
            assert!(
                documented.contains(&(section.clone(), key.clone())),
                "{lang}: `{key}` of [{section}] is not in a table of reference/config.md"
            );
        }
    }
}

#[test]
fn no_unknown_setting_is_documented() {
    let expected = expected_keys();
    for lang in ["en", "pt-BR"] {
        for (section, key) in documented_keys(&config_page(lang)) {
            if section == "keys" {
                continue;
            }
            assert!(
                expected.contains(&(section.clone(), key.clone())),
                "{lang}: `{key}` of [{section}] is documented but the code has no such setting"
            );
        }
    }
}

/// The only `toml` block under the "Complete example" heading.
fn complete_example(md: &str, heading: &str) -> String {
    let mut in_section = false;
    let mut blocks = Vec::new();
    let mut current: Option<String> = None;
    for line in md.lines() {
        if let Some(block) = current.as_mut() {
            if line.trim_start().starts_with("```") {
                blocks.push(current.take().unwrap());
            } else {
                block.push_str(line);
                block.push('\n');
            }
        } else if let Some(h) = line.strip_prefix("## ") {
            in_section = h.trim() == heading;
        } else if in_section && line.trim() == "```toml" {
            current = Some(String::new());
        }
    }
    assert_eq!(blocks.len(), 1, "expected one toml block under {heading}");
    blocks.remove(0)
}

#[test]
fn complete_example_is_valid() {
    for (lang, heading) in [("en", "Complete example"), ("pt-BR", "Exemplo completo")] {
        let md = config_page(lang);
        assert!(
            headings(&md).iter().any(|h| h.0 == 2 && h.1 == heading),
            "{lang}: no `## {heading}` section"
        );
        let text = complete_example(&md, heading);
        let settings: Settings = toml::from_str(&text)
            .unwrap_or_else(|e| panic!("{lang}: the complete example does not parse: {e}"));
        assert_ne!(
            settings,
            Settings::default(),
            "{lang}: the example is the defaults"
        );
        let (ai, ai_warnings) = AiSettings::from_toml(value_of(&text).get("ai"));
        assert_eq!(ai_warnings, Vec::<String>::new(), "{lang}: [ai] warnings");
        assert_ne!(ai, AiSettings::default(), "{lang}: [ai] is the defaults");
        let warnings = Theme::resolve(settings.theme.as_ref(), ColorMode::TrueColor).1;
        assert!(warnings.is_empty(), "{lang}: theme warnings: {warnings:?}");

        // It sets every key except the theme colors and the `[keys]` entries.
        let value: toml::Value = toml::from_str(&text).unwrap();
        for (section, key) in expected_keys() {
            if section == "theme" && key != "name" && key != "colors" {
                continue;
            }
            let table = if section.is_empty() {
                Some(&value)
            } else if section == "ai.providers.<name>" {
                value["ai"]["providers"]
                    .as_table()
                    .and_then(|t| t.values().next())
            } else if section == "ai.providers.<name>.ladder.<step>" {
                // The first step of the first provider's ladder.
                value["ai"]["providers"]
                    .as_table()
                    .and_then(|t| t.values().next())
                    .and_then(|p| p.get("ladder"))
                    .and_then(|l| l.as_table())
                    .and_then(|t| t.values().next())
            } else {
                section.split('.').try_fold(&value, |v, part| v.get(part))
            };
            assert!(
                table.and_then(|t| t.get(&key)).is_some(),
                "{lang}: the complete example does not set `{key}` of [{section}]"
            );
        }
    }
}

fn value_of(text: &str) -> toml::Table {
    toml::from_str(text).unwrap()
}
