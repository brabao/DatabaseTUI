//! The `[keys]` section of `config.toml`, read as written: table names,
//! action names and key strings are not checked here. The app's binding
//! table (`app::keys::Bindings::build`) validates them, so a mistake in one
//! entry warns and keeps that action's default instead of discarding the
//! rest of the file.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer};

/// The keys of one `[keys]` entry, as written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeySpec {
    /// `run = "F5"`.
    One(String),
    /// `run = ["F5", "Ctrl+Enter"]` (`[]` leaves the action without a key).
    Many(Vec<String>),
    /// Anything else (`run = 5`, a list with a number), shown as written
    /// in the warning.
    Invalid(String),
}

impl KeySpec {
    fn from_value(v: &toml::Value) -> KeySpec {
        match v {
            toml::Value::String(s) => KeySpec::One(s.clone()),
            toml::Value::Array(items) => {
                let strings: Option<Vec<String>> = items
                    .iter()
                    .map(|i| i.as_str().map(str::to_string))
                    .collect();
                strings.map_or_else(|| KeySpec::Invalid(v.to_string()), KeySpec::Many)
            }
            other => KeySpec::Invalid(other.to_string()),
        }
    }
}

/// The name of the top table, `[keys]`; the others are `keys.<panel>`.
pub const ROOT: &str = "keys";

/// Everything under `[keys]`: entries by table (`"keys"`, `"keys.files"`,
/// ...) and by name, unvalidated.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeySettings {
    /// `table -> name -> keys`. `[keys]` itself is [`ROOT`]; a table inside
    /// it is `keys.<name>`. A value that is neither a table nor a key spec
    /// stays an entry ([`KeySpec::Invalid`]).
    pub tables: BTreeMap<String, BTreeMap<String, KeySpec>>,
    /// Tables written as something else (`keys = 3`): their full names.
    pub not_tables: Vec<String>,
}

impl KeySettings {
    /// Reads a `[keys]` value. Never fails: whatever cannot be a table or
    /// a key spec is kept for the warning.
    pub fn from_value(v: &toml::Value) -> KeySettings {
        let mut out = KeySettings::default();
        let toml::Value::Table(root) = v else {
            out.not_tables.push(ROOT.to_string());
            return out;
        };
        let mut top = BTreeMap::new();
        for (name, value) in root {
            match value {
                toml::Value::Table(sub) => {
                    let entries = sub
                        .iter()
                        .map(|(k, v)| (k.clone(), KeySpec::from_value(v)))
                        .collect();
                    out.tables.insert(format!("{ROOT}.{name}"), entries);
                }
                other => {
                    top.insert(name.clone(), KeySpec::from_value(other));
                }
            }
        }
        if !top.is_empty() {
            out.tables.insert(ROOT.to_string(), top);
        }
        out
    }
}

impl<'de> Deserialize<'de> for KeySettings {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = toml::Value::deserialize(d)?;
        Ok(KeySettings::from_value(&v))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(s: &str) -> KeySettings {
        #[derive(Deserialize)]
        struct File {
            keys: KeySettings,
        }
        toml::from_str::<File>(s).unwrap().keys
    }

    #[test]
    fn reads_tables_and_specs_as_written() {
        let k = read(
            "[keys]\nrun = [\"F5\", \"Ctrl+R\"]\nformat = \"Alt+Shift+F\"\nfoo = 5\n\
             explain_analyze = []\nbad = [1, \"a\"]\n\
             [keys.files]\nnew_file = \"n\"\n[keys.nope]\nx = \"a\"\n",
        );
        let top = &k.tables[ROOT];
        assert_eq!(
            top["run"],
            KeySpec::Many(vec!["F5".into(), "Ctrl+R".into()])
        );
        assert_eq!(top["format"], KeySpec::One("Alt+Shift+F".into()));
        assert_eq!(top["foo"], KeySpec::Invalid("5".into()));
        assert_eq!(top["explain_analyze"], KeySpec::Many(Vec::new()));
        assert!(matches!(top["bad"], KeySpec::Invalid(_)));
        assert_eq!(k.tables["keys.files"]["new_file"], KeySpec::One("n".into()));
        assert_eq!(k.tables["keys.nope"]["x"], KeySpec::One("a".into()));
        assert!(k.not_tables.is_empty());
    }

    #[test]
    fn not_a_table_is_kept_for_the_warning() {
        let k = read("keys = 3\n");
        assert!(k.tables.is_empty());
        assert_eq!(k.not_tables, vec![ROOT.to_string()]);
        // A sub-table written as a value is an entry of `[keys]`.
        let k = read("[keys]\nfiles = \"x\"\n");
        assert_eq!(k.tables[ROOT]["files"], KeySpec::One("x".into()));
    }
}
