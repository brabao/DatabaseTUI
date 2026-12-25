//! The heavy profile of the startup benchmark (design §6.7): a
//! `DATABASETUI_HOME` with 20 restored tabs (5 files of 10 000 lines and 15
//! small consoles, the active one a large file), 5 000 history entries, 200
//! connections, 2 000 workspace files in 100 folders, 300 snippets and a
//! `config.toml` with 50 key bindings and a theme with its own colors.
//!
//! Every file is written through the crate's own types where it has them
//! (session, connections, file connections, history) and read back through
//! the crate's loaders (settings, key bindings, theme, snippets, history), so
//! a format change breaks the generator instead of silently benchmarking a
//! profile the app ignores.

use std::collections::BTreeMap;
use std::path::Path;

use databasetui::app::keys::{Bindings, KeyTable, DEFAULT_BINDINGS};
use databasetui::config::connections::{
    ConnectionConfig, ConnectionParams, ConnectionStore, TxDefault,
};
use databasetui::config::file_connections::{FileBinding, FileConnections};
use databasetui::config::settings::Settings;
use databasetui::db::types::{DriverKind, StatementKind};
use databasetui::output::{HistoryStore, RunStatus, HISTORY_CAP};
use databasetui::paths::AppPaths;
use databasetui::session::{self, PanelState, SessionState, TabState, SESSION_VERSION};
use databasetui::snippets::SnippetStore;
use databasetui::sql::Dialect;
use databasetui::ui::theme::{ColorMode, Theme};
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{ConnectOptions, Connection};

/// Restored tabs.
pub const TABS: usize = 20;
/// Of them, workspace files of [`BIG_LINES`] lines.
pub const BIG_FILES: usize = 5;
/// Lines of each large file.
pub const BIG_LINES: usize = 10_000;
/// History entries.
pub const HISTORY: usize = 5_000;
/// Saved connections.
pub const CONNECTIONS: usize = 200;
/// Workspace folders and files per folder (2 000 files).
pub const FOLDERS: usize = 100;
/// Files in each workspace folder.
pub const FILES_PER_FOLDER: usize = 20;
/// User snippets.
pub const SNIPPETS: usize = 300;
/// Key bindings in `config.toml`.
pub const KEY_BINDINGS: usize = 50;

/// Title of the active tab (a large file), shown in the tab bar once the
/// first frame is drawn.
pub const ACTIVE_TITLE: &str = "big-2.sql";

/// The colors the `[theme]` section overrides.
const THEME_COLORS: &[(&str, &str)] = &[
    ("accent", "#7aa2f7"),
    ("keyword", "#bb9af7"),
    ("string", "#9ece6a"),
    ("number", "#ff9e64"),
    ("comment", "#565f89"),
    ("identifier", "#c0caf5"),
    ("selection_bg", "#283457"),
    ("cursor_line_bg", "#1f2335"),
    ("error", "196"),
    ("warning", "214"),
];

/// Writes the heavy profile under `dir` (the `DATABASETUI_HOME`).
pub fn build(dir: &Path) {
    let paths = AppPaths::under(dir).unwrap();
    let big = write_workspace(&paths.workspace_dir);
    write_connections(dir, &paths);
    write_file_connections(&paths, &big);
    write_session(&paths, &big);
    write_history(&paths);
    write_snippets(&paths);
    write_config(&paths);
}

/// The id of saved connection `i`.
fn conn_id(i: usize) -> String {
    format!("conn-{i:03}")
}

/// One line of a large file: statements, comments and strings, so the
/// lexer sees every kind of token and multi-line state.
fn big_line(i: usize) -> String {
    match i % 10 {
        0 => format!("-- section {i}: monthly report"),
        1 => format!("SELECT o.id, o.total, c.name, 'order #' || o.id AS label FROM orders_{i} o"),
        2 => format!("  JOIN customers c ON c.id = o.customer_id AND c.region <> 'north {i}'"),
        3 => format!("WHERE o.created_at >= '2026-01-01' AND o.total > {i}.50"),
        4 => "ORDER BY o.total DESC, c.name LIMIT 100;".to_string(),
        5 => "/* keep the old rows".to_string(),
        6 => format!("   until the audit of batch {i} ends */"),
        7 => format!("UPDATE stock SET qty = qty - 1, note = \"batch\" WHERE sku = 'S-{i}';"),
        8 => format!("INSERT INTO log(at, msg) VALUES (CURRENT_TIMESTAMP, 'line {i}');"),
        _ => String::new(),
    }
}

/// Writes 2 000 small files in 100 folders and the [`BIG_FILES`] large
/// ones (in folders of their own); returns the large files'
/// workspace-relative paths.
fn write_workspace(ws: &Path) -> Vec<String> {
    for d in 0..FOLDERS {
        let dir = ws.join(format!("folder-{d:03}"));
        std::fs::create_dir_all(&dir).unwrap();
        for f in 0..FILES_PER_FOLDER {
            let text = format!("-- query {d}/{f}\nSELECT * FROM t_{d}_{f} WHERE id = {f};\n");
            std::fs::write(dir.join(format!("query-{f:02}.sql")), text).unwrap();
        }
    }
    std::fs::write(
        ws.join(".editorconfig"),
        "root = true\n\n[*.sql]\nindent_style = space\nindent_size = 2\nmax_line_length = 100\n",
    )
    .unwrap();
    let big_dir = ws.join("reports");
    std::fs::create_dir_all(&big_dir).unwrap();
    let mut text = String::new();
    for i in 0..BIG_LINES {
        text.push_str(&big_line(i));
        text.push('\n');
    }
    (0..BIG_FILES)
        .map(|i| {
            std::fs::write(big_dir.join(format!("big-{i}.sql")), &text).unwrap();
            format!("reports/big-{i}.sql")
        })
        .collect()
}

/// 200 SQLite connections to files that do not exist (nothing connects at
/// startup), written by [`ConnectionStore::save`].
fn write_connections(dir: &Path, paths: &AppPaths) {
    let mut store = ConnectionStore::empty(paths.config_dir.join("connections.toml"));
    for i in 0..CONNECTIONS {
        store.upsert(ConnectionConfig {
            id: conn_id(i),
            name: format!("database {i:03}"),
            group: None,
            kind: DriverKind::Sqlite,
            production: i % 17 == 0,
            transactions: TxDefault::Default,
            ai_notice_accepted: false,
            ai_notice_accepted_for: Vec::new(),
            params: ConnectionParams::Sqlite {
                path: dir.join("missing").join(format!("db-{i}.sqlite")),
            },
        });
    }
    store.save().unwrap();
    let back = ConnectionStore::load(store.path()).unwrap();
    assert_eq!(back.connections.len(), CONNECTIONS);
}

/// Each large file remembers a connection.
fn write_file_connections(paths: &AppPaths, big: &[String]) {
    let mut fc = FileConnections::empty(paths.data_dir.join("file-connections.toml"));
    for (i, rel) in big.iter().enumerate() {
        fc.set(
            rel.clone(),
            FileBinding {
                connection: conn_id(i),
                database: None,
            },
        );
    }
    fc.save().unwrap();
}

/// 20 tabs: the large files at positions 0, 4, 8, 12 and 16, consoles
/// elsewhere; the active one is the third large file, its cursor in the
/// middle of the file.
fn write_session(paths: &AppPaths, big: &[String]) {
    let mut tabs = Vec::new();
    let mut active = 0;
    let mut console = 0;
    for i in 0..TABS {
        if i % 4 == 0 && i / 4 < big.len() {
            let n = i / 4;
            if format!("big-{n}.sql") == ACTIVE_TITLE {
                active = i;
            }
            tabs.push(TabState {
                key: format!("tab-{i:02}"),
                file: Some(big[n].clone()),
                title: format!("big-{n}.sql"),
                connection: Some(conn_id(n)),
                database: None,
                cursor: (BIG_LINES / 2 + n, 4),
                text: None,
            });
        } else {
            console += 1;
            tabs.push(TabState {
                key: format!("tab-{i:02}"),
                file: None,
                title: format!("console-{console}"),
                connection: Some(conn_id(100 + i)),
                database: None,
                cursor: (1, 0),
                text: Some(format!(
                    "-- scratch {console}\nSELECT count(*)\n  FROM events_{console}\n WHERE kind = 'click';\n"
                )),
            });
        }
    }
    let s = SessionState {
        version: SESSION_VERSION,
        active,
        panels: PanelState::default(),
        ai: None,
        tabs,
    };
    let path = paths.data_dir.join("session.toml");
    std::fs::write(&path, session::to_toml(&s)).unwrap();
    assert_eq!(session::load(&path).unwrap(), Some(s));
}

/// 5 000 entries. The store's own `open` creates the file and its schema;
/// the rows go in through one transaction (5 000 `HistoryStore::append`s
/// would sync the disk 10 000 times), with the columns `HistoryStore`
/// writes; `HistoryStore::recent` then reads them back.
fn write_history(paths: &AppPaths) {
    assert_eq!(HISTORY, HISTORY_CAP, "a full history");
    let path = paths.data_dir.join("history.sqlite");
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    rt.block_on(async {
        HistoryStore::open(&path, HISTORY_CAP)
            .await
            .unwrap()
            .close()
            .await
            .unwrap();
        let mut c = SqliteConnectOptions::new()
            .filename(&path)
            .connect()
            .await
            .unwrap();
        let mut tx = c.begin().await.unwrap();
        for i in 0..HISTORY {
            let failed = i % 9 == 0;
            sqlx::query(
                "INSERT INTO history \
                 (at_ms, connection_id, connection_name, sql, kind, status, rows, duration_ms, \
                 error, partial, tab_key, stmt_offset, error_pos, database) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(1_780_000_000_000_i64 + i64::try_from(i).unwrap() * 1_000)
            .bind(conn_id(i % CONNECTIONS))
            .bind(format!("database {:03}", i % CONNECTIONS))
            .bind(format!(
                "SELECT * FROM orders_{i} WHERE total > {i} ORDER BY id"
            ))
            .bind("select")
            .bind(if failed { "error" } else { "ok" })
            .bind((!failed).then_some(i64::try_from(i % 500).unwrap()))
            .bind(i64::try_from(i % 300).unwrap())
            .bind(failed.then(|| format!("no such table: orders_{i}")))
            .bind(false)
            .bind(format!("tab-{:02}", i % TABS))
            .bind(Some(0_i64))
            .bind(failed.then_some(14_i64))
            .bind(None::<String>)
            .execute(&mut *tx)
            .await
            .unwrap();
        }
        tx.commit().await.unwrap();
        c.close().await.unwrap();
        let mut store = HistoryStore::open(&path, HISTORY_CAP).await.unwrap();
        let back = store.recent(HISTORY_CAP).await.unwrap();
        assert_eq!(back.len(), HISTORY);
        let newest = &back[0];
        assert_eq!(newest.kind, StatementKind::Select);
        assert_eq!(newest.status, RunStatus::Ok);
        assert_eq!(newest.tab_key.as_deref(), Some("tab-19"));
        assert!(back.iter().any(|e| e.status == RunStatus::Error));
        store.close().await.unwrap();
    });
}

/// 300 snippets, every one valid (read back by [`SnippetStore::load`]).
fn write_snippets(paths: &AppPaths) {
    let mut list = Vec::new();
    for i in 0..SNIPPETS {
        let mut t = toml::Table::new();
        t.insert("prefix".into(), format!("snip{i:03}").into());
        t.insert(
            "body".into(),
            format!("SELECT ${{2:*}}\nFROM ${{1:table_{i}}}\nWHERE id = ${{3:{i}}}$0;").into(),
        );
        t.insert("description".into(), format!("snippet number {i}").into());
        if i % 3 == 0 {
            let d = ["postgres", "mysql", "sqlite"][i / 3 % 3];
            t.insert("dialects".into(), toml::Value::Array(vec![d.into()]));
        }
        list.push(toml::Value::Table(t));
    }
    let mut file = toml::Table::new();
    file.insert("snippet".into(), toml::Value::Array(list));
    let path = paths.config_dir.join("snippets.toml");
    std::fs::write(&path, toml::to_string(&file).unwrap()).unwrap();
    let (store, warning) = SnippetStore::load(&path);
    assert_eq!(warning, None);
    let user = |d| store.for_dialect(d).filter(|s| !s.builtin).count();
    assert_eq!(
        user(Dialect::Postgres) + user(Dialect::Mysql) + user(Dialect::Sqlite),
        // Each of the 200 without dialects applies to all three.
        200 * 3 + 100
    );
}

/// The first [`KEY_BINDINGS`] `(table, action)` pairs of the default
/// bindings, each set to its own default keys: valid by construction, and
/// they go through the whole `[keys]` reading and validation.
fn key_tables() -> BTreeMap<&'static str, toml::Table> {
    let mut groups: Vec<(KeyTable, &'static str, Vec<String>)> = Vec::new();
    for b in DEFAULT_BINDINGS {
        let table = KeyTable::of_scope(b.scope);
        let name = b.action.config_name();
        let labels = b.chords.iter().map(|c| c.label());
        match groups
            .iter_mut()
            .find(|(t, n, _)| *t == table && *n == name)
        {
            Some((_, _, keys)) => keys.extend(labels),
            None => groups.push((table, name, labels.collect())),
        }
    }
    assert!(
        groups.len() >= KEY_BINDINGS,
        "{} default actions",
        groups.len()
    );
    let mut tables: BTreeMap<&'static str, toml::Table> = BTreeMap::new();
    for (table, name, keys) in groups.into_iter().take(KEY_BINDINGS) {
        let keys = keys.into_iter().map(toml::Value::from).collect();
        tables
            .entry(table.name())
            .or_default()
            .insert(name.into(), toml::Value::Array(keys));
    }
    tables
}

/// `config.toml`: 50 key bindings and a `[theme]` with its own colors,
/// read back with no warning.
fn write_config(paths: &AppPaths) {
    let mut keys = toml::Table::new();
    for (name, table) in key_tables() {
        match name.strip_prefix("keys.") {
            Some(sub) => {
                keys.insert(sub.into(), toml::Value::Table(table));
            }
            None => keys.extend(table),
        }
    }
    let mut theme = toml::Table::new();
    theme.insert("name".into(), "dark".into());
    theme.insert("colors".into(), "auto".into());
    for (name, color) in THEME_COLORS {
        let v = match color.parse::<i64>() {
            Ok(n) => toml::Value::Integer(n),
            Err(_) => toml::Value::from(*color),
        };
        theme.insert((*name).into(), v);
    }
    let mut file = toml::Table::new();
    file.insert("mouse".into(), true.into());
    file.insert("theme".into(), toml::Value::Table(theme));
    file.insert("keys".into(), toml::Value::Table(keys));
    let path = paths.config_dir.join("config.toml");
    std::fs::write(&path, toml::to_string(&file).unwrap()).unwrap();

    let settings = Settings::read(&path).unwrap();
    let (_, key_warnings) = Bindings::build(&settings.keys, settings.keymap);
    assert_eq!(key_warnings, Vec::<String>::new());
    let set: usize = settings.keys.tables.values().map(BTreeMap::len).sum();
    assert_eq!(set, KEY_BINDINGS);
    let (_, theme_warnings) = Theme::resolve(settings.theme.as_ref(), ColorMode::TrueColor);
    assert_eq!(theme_warnings, Vec::<String>::new());
}
