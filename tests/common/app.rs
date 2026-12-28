//! The headless [`TestApp`] shared by the app flow tests: an `App` over a
//! temporary home with one saved SQLite connection, plus helpers to drive
//! it with keys, wait for its workers and render it on a `TestBackend`.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use databasetui::app::event::AppEvent;
use databasetui::app::ssh::UiPrompter;
use databasetui::app::{App, Control};
use databasetui::clipboard::ClipboardMode;
use databasetui::config::settings::{Keymap, Settings};
use databasetui::docker::{Runner, Unavailable};
use databasetui::editor::vim::notation::keys;
use databasetui::i18n::{self, Locale};
use databasetui::paths::AppPaths;
use databasetui::result::ResultSet;
use databasetui::secrets::{MemorySecretStore, SecretStore, Secrets};
use databasetui::ssh::{SshEnv, Tunnels};
use databasetui::ui::modal::Modal;
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{ConnectOptions, Connection};
use tempfile::TempDir;
use tokio::runtime::Runtime;

/// How long the flows wait for a worker or a background task.
pub const TIMEOUT: Duration = Duration::from_secs(10);
/// Name of the saved fixture connection.
pub const CONN_NAME: &str = "fixture";

/// A headless app over a temporary home with one saved SQLite connection.
pub struct TestApp {
    // Dropped first: the app must go before the runtime it spawned on.
    /// The app under test.
    pub app: App,
    /// Events the app's workers and tasks send back.
    pub rx: Receiver<AppEvent>,
    /// The runtime the app spawns on.
    pub _rt: Runtime,
    /// The temporary home (config, data and workspace).
    pub tmp: TempDir,
    /// The keyring stand-in behind the app's `Secrets` (unless the app was
    /// built with [`TestApp::with_keyring`]).
    pub keyring: Arc<MemorySecretStore>,
    /// A handle on the app's passwords (shares its memory layer).
    pub secrets: Secrets,
}

/// The app's tunnels, in an SSH environment of their own under `home`
/// (never the real `~/.ssh` or agent).
pub fn tunnels(home: &std::path::Path) -> Tunnels {
    let dir = home.join("ssh-home");
    std::fs::create_dir_all(&dir).unwrap();
    Tunnels::new(SshEnv::isolated(&dir))
}

/// Creates the fixture database: `customers` (Ana, Bia), `n(x)` = 1..=1200
/// and `five(x)` = 1..=500 (exactly one page).
pub fn make_db(rt: &Runtime, path: &std::path::Path) {
    rt.block_on(async {
        let mut c = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .connect()
            .await
            .unwrap();
        for sql in [
            "CREATE TABLE customers(id INTEGER PRIMARY KEY, name TEXT NOT NULL)",
            "INSERT INTO customers VALUES (1,'Ana'),(2,'Bia')",
            "CREATE TABLE n(x INTEGER)",
            "INSERT INTO n WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM c WHERE x<1200) SELECT x FROM c",
            "CREATE TABLE five(x INTEGER)",
            "INSERT INTO five SELECT x FROM n WHERE x <= 500",
        ] {
            sqlx::query(sql).execute(&mut c).await.unwrap();
        }
        c.close().await.unwrap();
    });
}

/// Passwords in memory only: tests never touch the real keyring.
pub fn test_secrets() -> Secrets {
    Secrets::new(Arc::new(MemorySecretStore::new()))
}

/// The password `keyring` holds for `id`.
pub fn keyring_password(keyring: &MemorySecretStore, id: &str) -> Option<String> {
    keyring.get(id).unwrap().map(|s| s.expose().to_owned())
}

impl TestApp {
    /// An app with the standard keymap.
    pub fn new() -> TestApp {
        Self::build(None, Keymap::Standard)
    }

    /// Like [`TestApp::new`], with `keymap = "vim"`.
    pub fn vim() -> TestApp {
        Self::build(None, Keymap::Vim)
    }

    /// Like [`TestApp::new`], but `connections.toml` holds `toml` verbatim.
    pub fn with_connections_toml(toml: &str) -> TestApp {
        Self::build(Some(toml), Keymap::Standard)
    }

    /// Like [`TestApp::with_connections_toml`], with passwords going to
    /// `keyring` (a test double) instead of [`TestApp::keyring`].
    pub fn with_keyring(toml: &str, keyring: Arc<dyn SecretStore>) -> TestApp {
        Self::build_with(Some(toml), Keymap::Standard, "", Some(keyring))
    }

    /// Like [`TestApp::vim`], with the `extra` TOML lines added to the
    /// fixture connection `c1` (`production = true`, ...).
    pub fn vim_with(extra: &str) -> TestApp {
        Self::build_with(None, Keymap::Vim, extra, None)
    }

    /// Like [`TestApp::new`], with the `extra` TOML lines added to the
    /// fixture connection `c1` (`ai_notice_accepted = false`, ...).
    pub fn with_extra(extra: &str) -> TestApp {
        Self::build_with(None, Keymap::Standard, extra, None)
    }

    /// Like [`TestApp::new`], with `tweak` applied to the settings first.
    pub fn with_settings(tweak: impl FnOnce(&mut Settings)) -> TestApp {
        Self::build_full(None, Keymap::Standard, "", None, tweak)
    }

    /// Like [`TestApp::new`], with the clickable buttons on.
    pub fn with_buttons() -> TestApp {
        Self::with_settings(|s| s.buttons = true)
    }

    /// Like [`TestApp::vim`], with the clickable buttons on.
    pub fn vim_with_buttons() -> TestApp {
        Self::build_full(None, Keymap::Vim, "", None, |s| s.buttons = true)
    }

    /// Like [`TestApp::with_connections_toml`], with `tweak` applied to the
    /// settings first.
    pub fn with_toml_and_settings(toml: &str, tweak: impl FnOnce(&mut Settings)) -> TestApp {
        Self::build_full(Some(toml), Keymap::Standard, "", None, tweak)
    }

    fn build(custom_toml: Option<&str>, keymap: Keymap) -> TestApp {
        Self::build_with(custom_toml, keymap, "", None)
    }

    fn build_with(
        custom_toml: Option<&str>,
        keymap: Keymap,
        extra: &str,
        other_keyring: Option<Arc<dyn SecretStore>>,
    ) -> TestApp {
        Self::build_full(custom_toml, keymap, extra, other_keyring, |_| {})
    }

    fn build_full(
        custom_toml: Option<&str>,
        keymap: Keymap,
        extra: &str,
        other_keyring: Option<Arc<dyn SecretStore>>,
        tweak: impl FnOnce(&mut Settings),
    ) -> TestApp {
        i18n::init(Locale::PtBr);
        let tmp = tempfile::tempdir().unwrap();
        let paths = AppPaths::under(tmp.path()).unwrap();
        let rt = Runtime::new().unwrap();
        let db = tmp.path().join("fixture.db");
        make_db(&rt, &db);
        // The AI notice is accepted unless the test sets the flag itself.
        let accepted = if extra.contains("ai_notice_accepted") {
            ""
        } else {
            "ai_notice_accepted = true\n"
        };
        let toml = custom_toml.map(str::to_string).unwrap_or_else(|| {
            format!(
                "[[connection]]\nid = \"c1\"\nname = \"{CONN_NAME}\"\nkind = \"sqlite\"\npath = {:?}\n{accepted}{extra}",
                db.to_str().unwrap()
            )
        });
        std::fs::write(paths.config_dir.join("connections.toml"), toml).unwrap();
        std::fs::write(paths.workspace_dir.join("a.sql"), "select 1;\n").unwrap();
        let (tx, rx) = mpsc::channel();
        // Hermetic: never touch the real system clipboard; paste is synchronous.
        let mut settings = Settings {
            clipboard: ClipboardMode::Osc52,
            keymap,
            ..Settings::default()
        };
        // Buttons change the layout; only tests that ask for them see them.
        settings.buttons = false;
        tweak(&mut settings);
        let keyring = Arc::new(MemorySecretStore::new());
        let secrets = Secrets::new(other_keyring.unwrap_or_else(|| keyring.clone()));
        let app = App::new(
            paths,
            settings,
            secrets.clone(),
            tunnels(tmp.path()),
            Arc::new(UiPrompter::new(tx.clone())),
            rt.handle().clone(),
            tx,
        )
        .unwrap();
        let mut app = app;
        app.finish_startup();
        // Tests answer a dialog the moment it shows.
        app.set_ssh_input_guard(Duration::ZERO);
        // Tests never see the machine's own Docker.
        app.set_docker(Arc::new(FakeDocker::absent()));
        TestApp {
            app,
            rx,
            _rt: rt,
            tmp,
            keyring,
            secrets,
        }
    }

    /// Shuts the app down and starts a new one over the same directories;
    /// `before` runs between the two (to prepare files). Like `main` after
    /// the first frame, the new app then finishes its startup
    /// ([`App::finish_startup`]).
    pub fn restart(self, before: impl FnOnce(&AppPaths)) -> TestApp {
        let mut t = self.restart_unfinished(before);
        t.app.finish_startup();
        t
    }

    /// Like [`TestApp::restart`], but the app is left as `App::new` made
    /// it: the state the first frame is drawn from.
    pub fn restart_unfinished(self, before: impl FnOnce(&AppPaths)) -> TestApp {
        let TestApp {
            app,
            rx,
            _rt,
            tmp,
            keyring,
            ..
        } = self;
        wait_all(&_rt, app.shutdown());
        let paths = AppPaths::under(tmp.path()).unwrap();
        before(&paths);
        let settings = Settings {
            clipboard: ClipboardMode::Osc52,
            buttons: false,
            ..Settings::default()
        };
        let (tx, new_rx) = mpsc::channel();
        drop(rx);
        let secrets = Secrets::new(keyring.clone());
        let app = App::new(
            paths,
            settings,
            secrets.clone(),
            tunnels(tmp.path()),
            Arc::new(UiPrompter::new(tx.clone())),
            _rt.handle().clone(),
            tx,
        )
        .unwrap();
        let mut app = app;
        // Tests answer a dialog the moment it shows.
        app.set_ssh_input_guard(Duration::ZERO);
        // Tests never see the machine's own Docker.
        app.set_docker(Arc::new(FakeDocker::absent()));
        TestApp {
            app,
            rx: new_rx,
            _rt,
            tmp,
            keyring,
            secrets,
        }
    }

    pub fn send(&mut self, ev: AppEvent) -> Control {
        self.app.handle(ev)
    }

    /// Sends a mouse event as it is. The first helper that waits starts
    /// the mouse clock, so double clicks never depend on real time.
    pub fn mouse(&mut self, ev: MouseEvent) -> Control {
        self.send(AppEvent::Input(Event::Mouse(ev)))
    }

    fn mouse_kind(&mut self, kind: MouseEventKind, x: u16, y: u16, modifiers: KeyModifiers) {
        self.mouse(MouseEvent {
            kind,
            column: x,
            row: y,
            modifiers,
        });
    }

    /// Lets `ms` milliseconds pass for the mouse clock.
    pub fn mouse_wait(&mut self, ms: u64) {
        let now = self.app.mouse_clock().unwrap_or_else(Instant::now);
        self.app
            .set_mouse_clock(Some(now + Duration::from_millis(ms)));
    }

    /// A click (press and release) of `button`, a second after the last
    /// mouse event, so it is never part of a double click.
    pub fn click_button(&mut self, button: MouseButton, x: u16, y: u16, mods: KeyModifiers) {
        self.mouse_wait(1000);
        self.mouse_kind(MouseEventKind::Down(button), x, y, mods);
        self.mouse_wait(20);
        self.mouse_kind(MouseEventKind::Up(button), x, y, mods);
    }

    /// A left click at `(x, y)`.
    pub fn click(&mut self, x: u16, y: u16) {
        self.click_button(MouseButton::Left, x, y, KeyModifiers::NONE);
    }

    /// A left click with `mods` held.
    pub fn click_with(&mut self, x: u16, y: u16, mods: KeyModifiers) {
        self.click_button(MouseButton::Left, x, y, mods);
    }

    /// A middle click at `(x, y)`.
    pub fn middle_click(&mut self, x: u16, y: u16) {
        self.click_button(MouseButton::Middle, x, y, KeyModifiers::NONE);
    }

    /// Two left clicks 100 ms apart (the second press is the double click).
    pub fn double_click(&mut self, x: u16, y: u16) {
        self.click(x, y);
        self.mouse_wait(100);
        let n = KeyModifiers::NONE;
        self.mouse_kind(MouseEventKind::Down(MouseButton::Left), x, y, n);
        self.mouse_wait(20);
        self.mouse_kind(MouseEventKind::Up(MouseButton::Left), x, y, n);
    }

    /// Three left clicks 100 ms apart (the third press is the triple click).
    pub fn triple_click(&mut self, x: u16, y: u16) {
        self.double_click(x, y);
        self.mouse_wait(100);
        let n = KeyModifiers::NONE;
        self.mouse_kind(MouseEventKind::Down(MouseButton::Left), x, y, n);
        self.mouse_wait(20);
        self.mouse_kind(MouseEventKind::Up(MouseButton::Left), x, y, n);
    }

    /// Presses at the first point, drags through the others in turn and
    /// lets go at the last one.
    pub fn drag_through(&mut self, points: &[(u16, u16)]) {
        let n = KeyModifiers::NONE;
        let Some((&first, rest)) = points.split_first() else {
            return;
        };
        self.mouse_wait(1000);
        self.mouse_kind(MouseEventKind::Down(MouseButton::Left), first.0, first.1, n);
        let mut last = first;
        for &p in rest {
            self.mouse_wait(20);
            self.mouse_kind(MouseEventKind::Drag(MouseButton::Left), p.0, p.1, n);
            last = p;
        }
        self.mouse_wait(20);
        self.mouse_kind(MouseEventKind::Up(MouseButton::Left), last.0, last.1, n);
    }

    /// Presses at `from`, drags to `to` and lets go there.
    pub fn drag(&mut self, from: (u16, u16), to: (u16, u16)) {
        let n = KeyModifiers::NONE;
        self.mouse_wait(1000);
        self.mouse_kind(MouseEventKind::Down(MouseButton::Left), from.0, from.1, n);
        self.mouse_wait(20);
        self.mouse_kind(MouseEventKind::Drag(MouseButton::Left), to.0, to.1, n);
        self.mouse_wait(20);
        self.mouse_kind(MouseEventKind::Up(MouseButton::Left), to.0, to.1, n);
    }

    /// One wheel notch at `(x, y)`: up or down.
    pub fn wheel(&mut self, x: u16, y: u16, up: bool) {
        self.wheel_with(x, y, up, KeyModifiers::NONE);
    }

    /// A wheel notch with `mods` held.
    pub fn wheel_with(&mut self, x: u16, y: u16, up: bool, mods: KeyModifiers) {
        let kind = if up {
            MouseEventKind::ScrollUp
        } else {
            MouseEventKind::ScrollDown
        };
        self.mouse_kind(kind, x, y, mods);
    }

    /// Where `needle` is on the 120x40 screen after drawing it: the cell of
    /// its first character on the first line that holds it (columns count
    /// characters, as the screen's cells do).
    pub fn find_on_screen(&mut self, needle: &str) -> (u16, u16) {
        let screen = self.screen();
        for (y, line) in screen.lines().enumerate() {
            if let Some(byte) = line.find(needle) {
                let x = line[..byte].chars().count();
                return (u16::try_from(x).unwrap(), u16::try_from(y).unwrap());
            }
        }
        panic!("{needle:?} is not on the screen:\n{screen}");
    }

    /// The terminal output (OSC 52 copies) queued so far, joined.
    pub fn take_osc(&mut self) -> String {
        self.app.take_terminal_output().concat()
    }

    pub fn key(&mut self, code: KeyCode, mods: KeyModifiers) -> Control {
        self.send(AppEvent::Input(Event::Key(KeyEvent::new(code, mods))))
    }

    pub fn plain(&mut self, code: KeyCode) -> Control {
        self.key(code, KeyModifiers::NONE)
    }

    pub fn type_str(&mut self, s: &str) {
        for c in s.chars() {
            self.plain(KeyCode::Char(c));
        }
    }

    /// Moves the Databases selection to the first row labelled `label`.
    pub fn select_tree_row(&mut self, label: &str) {
        let rows = self.app.db_tree_rows();
        let target = rows
            .iter()
            .position(|r| r.label == label)
            .unwrap_or_else(|| panic!("no row {label:?} in {rows:?}"));
        while self.app.tree_selected_index() > target {
            self.plain(KeyCode::Up);
        }
        while self.app.tree_selected_index() < target {
            self.plain(KeyCode::Down);
        }
    }

    /// Sends the keys written in vim notation (`"d2w<Esc>"`, `"<C-t>"`);
    /// returns what the last one did to the main loop.
    pub fn keys(&mut self, notation: &str) -> Control {
        let mut last = Control::Continue;
        for k in keys(notation) {
            last = self.send(AppEvent::Input(Event::Key(k)));
        }
        last
    }

    /// Feeds pending events to the app until `pred` holds; panics after `timeout`.
    pub fn pump_until(&mut self, what: &str, timeout: Duration, pred: impl Fn(&App) -> bool) {
        let deadline = Instant::now() + timeout;
        while !pred(&self.app) {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "timed out waiting for {what}");
            if let Ok(ev) = self.rx.recv_timeout(left.min(Duration::from_millis(20))) {
                self.app.handle(ev);
            }
        }
    }

    /// Feeds whatever arrives within `wait`.
    pub fn pump_for(&mut self, wait: Duration) {
        let deadline = Instant::now() + wait;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return;
            }
            if let Ok(ev) = self.rx.recv_timeout(left) {
                self.app.handle(ev);
            }
        }
    }

    pub fn screen_sized(&mut self, w: u16, h: u16) -> String {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| self.app.draw(f)).unwrap();
        let buf = term.backend().buffer();
        (0..h)
            .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn screen(&mut self) -> String {
        self.screen_sized(120, 40)
    }

    /// The status bar: the last line of a 120×40 screen.
    pub fn status_line(&mut self) -> String {
        self.screen().lines().last().unwrap_or_default().to_string()
    }

    /// Chooses the saved connection for the active tab (F6, Enter).
    pub fn pick_connection(&mut self) {
        self.plain(KeyCode::F(6));
        assert!(matches!(
            self.app.modal(),
            Some(Modal::ConnectionPicker { .. })
        ));
        self.plain(KeyCode::Enter);
        assert!(self.app.modal().is_none());
        assert_eq!(
            self.app.tabs().active().connection_id.as_deref(),
            Some("c1")
        );
    }

    /// `F6` on the tab's connection, then the database `name` of its list.
    pub fn choose_database(&mut self, name: &str) {
        self.plain(KeyCode::F(6));
        self.plain(KeyCode::Enter);
        let listed = |a: &App| match a.modal() {
            Some(Modal::DatabasePicker {
                items, selected, ..
            }) => Some((items.clone()?, *selected)),
            _ => None,
        };
        self.pump_until("the databases", TIMEOUT, |a| listed(a).is_some());
        let (items, selected) = listed(&self.app).unwrap();
        let want = items.iter().position(|db| db == name).unwrap();
        for _ in want..selected {
            self.plain(KeyCode::Up);
        }
        for _ in selected..want {
            self.plain(KeyCode::Down);
        }
        self.plain(KeyCode::Enter);
        assert!(self.app.modal().is_none(), "{:?}", self.app.modal());
    }

    /// Rows loaded in the active result tab.
    pub fn result_rows(app: &App) -> usize {
        app.tabs()
            .active()
            .results
            .active()
            .map_or(0, |r| r.rs.row_count())
    }

    /// The active result tab's result.
    pub fn result(app: &App) -> Option<&ResultSet> {
        app.tabs().active().results.active().map(|t| &t.rs)
    }

    pub fn index_path(&self) -> PathBuf {
        AppPaths::under(self.tmp.path())
            .unwrap()
            .data_dir
            .join("file-connections.toml")
    }

    pub fn index_text(&self) -> String {
        std::fs::read_to_string(self.index_path()).unwrap_or_default()
    }

    /// Opens the first Files entry and binds it to `c1`.
    pub fn open_first_and_pick(&mut self) {
        self.key(KeyCode::Left, KeyModifiers::ALT);
        self.plain(KeyCode::Enter);
        self.pick_connection();
        self.key(KeyCode::Left, KeyModifiers::ALT);
    }

    /// Runs `sql` on another connection to the fixture database and
    /// returns the first column of its first row.
    pub fn fixture_scalar(&self, sql: &str) -> i64 {
        use sqlx::Row;
        let path = self.tmp.path().join("fixture.db");
        self._rt.block_on(async {
            let mut c = SqliteConnectOptions::new()
                .filename(&path)
                .connect()
                .await
                .unwrap();
            let v: i64 = sqlx::query(sqlx::AssertSqlSafe(sql.to_owned()))
                .fetch_one(&mut c)
                .await
                .unwrap()
                .get(0);
            c.close().await.unwrap();
            v
        })
    }

    /// Runs `sql` (one or more statements) on another connection to the
    /// fixture database.
    pub fn fixture_exec(&self, sql: &str) {
        let path = self.tmp.path().join("fixture.db");
        self._rt.block_on(async {
            let mut c = SqliteConnectOptions::new()
                .filename(&path)
                .connect()
                .await
                .unwrap();
            sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned()))
                .execute(&mut c)
                .await
                .unwrap();
            c.close().await.unwrap();
        });
    }

    /// Customers named `name` in the fixture database, seen from another
    /// connection (committed rows only).
    pub fn customers_named(&self, name: &str) -> i64 {
        self.fixture_scalar(&format!(
            "select count(*) from customers where name = '{name}'"
        ))
    }

    /// Waits until another connection can take the fixture database's
    /// write lock: no transaction of the app holds it any more.
    pub fn wait_write_lock_free(&self) {
        let path = self.tmp.path().join("fixture.db");
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let free = self._rt.block_on(async {
                let mut c = SqliteConnectOptions::new()
                    .filename(&path)
                    .busy_timeout(Duration::ZERO)
                    .connect()
                    .await
                    .unwrap();
                let ok = sqlx::raw_sql("BEGIN IMMEDIATE; ROLLBACK")
                    .execute(&mut c)
                    .await
                    .is_ok();
                c.close().await.unwrap();
                ok
            });
            if free {
                return;
            }
            assert!(Instant::now() < deadline, "the write lock stayed taken");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    pub fn workspace(&self) -> PathBuf {
        self.tmp.path().join("data").join("workspace")
    }
}

/// Waits (bounded) for the tasks returned by `App::shutdown`, panicking if
/// one does not finish in time.
pub fn wait_all(rt: &Runtime, tasks: Vec<tokio::task::JoinHandle<()>>) {
    rt.block_on(async {
        for h in tasks {
            tokio::time::timeout(TIMEOUT, h)
                .await
                .expect("shutdown task finished in time")
                .unwrap();
        }
    });
}

/// A `docker` command for tests: absent (every call fails, as without
/// Docker), or answering `ps` with `ps` and `inspect` with `inspect`.
pub struct FakeDocker {
    answers: Option<(String, String)>,
    calls: std::sync::Mutex<usize>,
}

impl FakeDocker {
    /// No Docker on the machine.
    pub fn absent() -> FakeDocker {
        FakeDocker {
            answers: None,
            calls: std::sync::Mutex::new(0),
        }
    }

    /// A Docker whose `ps` prints `ps` and `inspect` prints `inspect`.
    pub fn with(ps: &str, inspect: &str) -> FakeDocker {
        FakeDocker {
            answers: Some((ps.to_string(), inspect.to_string())),
            calls: std::sync::Mutex::new(0),
        }
    }

    /// How many times it ran.
    pub fn calls(&self) -> usize {
        *self.calls.lock().unwrap()
    }
}

#[async_trait::async_trait]
impl Runner for FakeDocker {
    async fn run(&self, args: &[String]) -> Result<Vec<u8>, Unavailable> {
        *self.calls.lock().unwrap() += 1;
        match (&self.answers, args.first().map(String::as_str)) {
            (Some((ps, _)), Some("ps")) => Ok(ps.clone().into_bytes()),
            (Some((_, inspect)), Some("inspect")) => Ok(inspect.clone().into_bytes()),
            _ => Err(Unavailable("docker: not found".into())),
        }
    }
}
