//! Shared check of a README shortcut table against the binding table.

use databasetui::app::keys::{keys_label, Chord, BINDINGS, PANEL_KEYS};
use databasetui::i18n::tr;

/// Every binding must appear on a README row that shows its title and each of
/// its chord labels; the same holds for the Files and Databases panel keys.
pub fn check(readme: &str) {
    let rows: Vec<&str> = readme.lines().filter(|l| l.starts_with('|')).collect();
    let find = |title: &str, labels: &[String]| {
        assert!(
            rows.iter().any(|r| r.contains(title)
                && labels
                    .iter()
                    .all(|l| r.contains(&format!("`{l}")) || r.contains(l.as_str()))),
            "no README row for {title:?} with {labels:?}"
        );
    };
    for b in BINDINGS {
        let labels: Vec<String> = b.chords.iter().map(Chord::label).collect();
        find(tr(b.action.title()), &labels);
        assert!(keys_label(b.action).is_some());
    }
    for (_, keys) in PANEL_KEYS {
        for (label, title) in *keys {
            let labels: Vec<String> = label.split(" / ").map(str::to_string).collect();
            find(tr(*title), &labels);
        }
    }
}
