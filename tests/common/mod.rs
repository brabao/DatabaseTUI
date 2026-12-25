//! Helpers shared by the integration tests: the docs shortcut check, the
//! headless [`app::TestApp`], the
//! bastion home for tunnel tests ([`bastion`]), the screen helpers ([`screen`]), the scripted [`fake_session::FakeSession`], the
//! helpers of the completion tests ([`completion`]), the
//! integration servers ([`net`]), the MongoDB helpers on them ([`mongo`], and
//! [`mongo_session`] for the app's sessions, and [`mongo_sql`] to compare a `SELECT` with
//! SQLite) and the in-process SSH server
//! ([`ssh_server`]). Each test crate uses only part of them.
#![allow(dead_code)]

pub mod app;
pub mod bastion;
pub mod completion;
pub mod docs;
pub mod fake_session;
pub mod heavy_home;
pub mod mongo;
pub mod mongo_session;
pub mod mongo_sql;
pub mod net;
pub mod screen;
pub mod ssh_server;

use databasetui::app::keys::{Chord, COMPLETION_HELP, DEFAULT_BINDINGS, GRID_VIM_HELP, VIM_HELP};
use databasetui::app::nav::NAV_HELP;
use databasetui::i18n::tr;

/// `(key tokens, action cell)` of every two-column table row. The key cell is
/// stripped of backticks and split on `" / "`.
fn rows(page: &str) -> Vec<(Vec<String>, String)> {
    page.lines()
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
/// have a docs row whose action cell is its title (optionally followed by
/// a parenthetical note) and whose key cell lists each of its chord labels
/// as a whole token. Navigation rows list the standard and the vim keys;
/// the vim section rows list the vim keys.
pub fn check(page: &str) {
    let rows = rows(page);
    let find = |title: &str, labels: &[String]| {
        let note = format!("{title} (");
        assert!(
            rows.iter().any(|(tokens, action)| {
                (action == title || action.starts_with(&note))
                    && labels.iter().all(|l| tokens.contains(l))
            }),
            "no docs row for {title:?} with keys {labels:?}"
        );
    };
    for b in DEFAULT_BINDINGS {
        let labels: Vec<String> = b.chords.iter().map(Chord::label).collect();
        // The docs mirror the help, where related actions share a row.
        find(tr(b.action.help_title()), &labels);
    }
    for (nav, standard, vim) in NAV_HELP {
        find(tr(nav.title()), &[standard.to_string(), vim.to_string()]);
    }
    for (keys, msg) in COMPLETION_HELP.iter().chain(VIM_HELP).chain(GRID_VIM_HELP) {
        let labels: Vec<String> = keys.split(" / ").map(str::to_string).collect();
        find(tr(*msg), &labels);
    }
}

/// The `(table, name, action)` rows of the three-column tables in the
/// docs section headed `heading`, backticks stripped.
fn name_rows(page: &str, heading: &str) -> Vec<(String, String, String)> {
    let start = page
        .lines()
        .position(|l| l == heading)
        .unwrap_or_else(|| panic!("no {heading:?} section"));
    page.lines()
        .skip(start + 1)
        .take_while(|l| !l.starts_with("## "))
        .filter(|l| l.starts_with('|') && !l.starts_with("|---"))
        .filter_map(|l| {
            let cells: Vec<String> = l
                .trim()
                .trim_matches('|')
                .split('|')
                .map(|c| c.trim().replace('`', ""))
                .collect();
            let [table, name, action] = &cells[..] else {
                return None;
            };
            Some((table.clone(), name.clone(), action.clone()))
        })
        .skip(1) // the header row
        .collect()
}

/// The remapping page's names section lists every configurable name
/// with its table (and, for an action, its title), and nothing else.
pub fn check_action_names(page: &str, heading: &str) {
    use databasetui::app::keys::{Action, KeyTable, VIM_KEY_NAMES};
    let rows = name_rows(page, heading);
    // Table-major, as the docs list them: the order decides between two
    // user entries (`Bindings::build`).
    let mut want: Vec<(String, String)> = Vec::new();
    for t in KeyTable::ALL
        .iter()
        .copied()
        .filter(|t| *t != KeyTable::Vim)
    {
        for a in Action::ALL
            .iter()
            .filter(|a| a.config_tables().contains(&t))
        {
            let table = format!("[{}]", t.name());
            let row = rows
                .iter()
                .find(|(rt, rn, _)| *rt == table && rn == a.config_name())
                .unwrap_or_else(|| panic!("no row for {table} {}", a.config_name()));
            assert_eq!(row.2, tr(a.title()), "{table} {}", a.config_name());
            want.push((table, a.config_name().to_string()));
        }
    }
    for n in VIM_KEY_NAMES {
        want.push((format!("[{}]", KeyTable::Vim.name()), n.to_string()));
    }
    let got: Vec<(String, String)> = rows
        .iter()
        .map(|(t, n, _)| (t.clone(), n.clone()))
        .collect();
    for w in &want {
        assert!(got.contains(w), "{w:?} missing from the docs");
    }
    for g in &got {
        assert!(
            want.contains(g),
            "{g:?} in the docs is not a configurable name"
        );
    }
    assert_eq!(got.len(), want.len(), "a name is listed twice");
    assert_eq!(got, want, "the docs list the names out of order");
}
