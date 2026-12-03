//! Helpers shared by the integration tests: the README shortcut check, the
//! headless [`app::TestApp`], the scripted [`fake_session::FakeSession`], the
//! integration servers ([`net`]) and the in-process SSH server
//! ([`ssh_server`]). Each test crate uses only part of them.
#![allow(dead_code)]

pub mod app;
pub mod fake_session;
pub mod net;
pub mod ssh_server;

use databasetui::app::keys::{Chord, BINDINGS, COMPLETION_HELP, VIM_HELP};
use databasetui::app::nav::NAV_HELP;
use databasetui::i18n::tr;

/// `(key tokens, action cell)` of every two-column table row. The key cell is
/// stripped of backticks and split on `" / "`.
fn rows(readme: &str) -> Vec<(Vec<String>, String)> {
    readme
        .lines()
        .filter(|l| l.starts_with('|'))
        .filter_map(|l| {
            let cells: Vec<&str> = l.trim().trim_matches('|').split('|').collect();
            let [key, action] = cells[..] else {
                return None;
            };
            let tokens = key
                .trim()
                .replace('`', "")
                .split(" / ")
                .map(|t| t.trim().to_string())
                .collect();
            Some((tokens, action.trim().to_string()))
        })
        .collect()
}

/// Every binding (the panels' ones included) and every navigation key must
/// have a README row whose action cell is its title (optionally followed by
/// a parenthetical note) and whose key cell lists each of its chord labels
/// as a whole token. Navigation rows list the standard and the vim keys;
/// the vim section rows list the vim keys.
pub fn check(readme: &str) {
    let rows = rows(readme);
    let find = |title: &str, labels: &[String]| {
        let note = format!("{title} (");
        assert!(
            rows.iter().any(|(tokens, action)| {
                (action == title || action.starts_with(&note))
                    && labels.iter().all(|l| tokens.contains(l))
            }),
            "no README row for {title:?} with keys {labels:?}"
        );
    };
    for b in BINDINGS {
        let labels: Vec<String> = b.chords.iter().map(Chord::label).collect();
        // The README mirrors the help, where related actions share a row.
        find(tr(b.action.help_title()), &labels);
    }
    for (nav, standard, vim) in NAV_HELP {
        find(tr(nav.title()), &[standard.to_string(), vim.to_string()]);
    }
    for (keys, msg) in COMPLETION_HELP.iter().chain(VIM_HELP) {
        let labels: Vec<String> = keys.split(" / ").map(str::to_string).collect();
        find(tr(*msg), &labels);
    }
}
