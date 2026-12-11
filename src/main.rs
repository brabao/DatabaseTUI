//! `databasetui` binary entry point: terminal setup, the main loop and teardown.

use std::io::{self, Stdout, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context;
use crossterm::event::{
    DisableBracketedPaste, EnableBracketedPaste, KeyboardEnhancementFlags,
    PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, supports_keyboard_enhancement, Clear, ClearType,
    EnterAlternateScreen, LeaveAlternateScreen,
};
use crossterm::{cursor, execute, queue};
use databasetui::app::event::{spawn_input_thread, AppEvent};
use databasetui::app::ssh::UiPrompter;
use databasetui::app::{App, Control};
use databasetui::cli::Cli;
use databasetui::config::first_run::{self, Choices};
use databasetui::config::settings::Settings;
use databasetui::editor::vim::CursorShape;
use databasetui::i18n;
use databasetui::paths::AppPaths;
use databasetui::secrets::{KeyringStore, Secrets};
use databasetui::ssh::{SshEnv, Tunnels};
use databasetui::ui::theme::ColorMode;
use databasetui::ui::welcome::{self, Welcome};
use databasetui::ui::wide_backend::WideSafe;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::Rect;
use ratatui::Terminal;

/// The terminal backend: crossterm on stdout, with wide glyphs drawn so that
/// no terminal leaves stale text beside them (see [`WideSafe`]).
type Backend = WideSafe<CrosstermBackend<Stdout>>;

/// The static Linux release builds use mimalloc: with musl's own allocator,
/// formatting a large file takes about twice as long (numbers in
/// `docs/RELEASING.md`).
#[cfg(target_env = "musl")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// How long the loop waits for an event before redrawing anyway.
const POLL: Duration = Duration::from_millis(250);
/// How long to wait for pending history and session writes on exit.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(1);

/// Whether keyboard enhancement flags were pushed (and must be popped).
static KEYBOARD_PUSHED: AtomicBool = AtomicBool::new(false);
/// Whether the terminal is in raw mode / the alternate screen.
static TERMINAL_ACTIVE: AtomicBool = AtomicBool::new(false);
/// Whether mouse capture was turned on (and must be turned off).
static MOUSE_ON: AtomicBool = AtomicBool::new(false);

/// Turns mouse reporting on: clicks (1000), drags with a button held
/// (1002) and SGR coordinates (1006). Every movement (1003), which only the
/// buttons' hover needs, is [`PointerMotion`]'s.
struct EnableMouse;

/// Turns the modes [`EnableMouse`] set off again, 1003 included.
struct DisableMouse;

/// Turns the report of every pointer movement (1003) on or off while the
/// mouse is on: the app asks for it while the buttons are on
/// ([`App::wants_pointer_motion`]).
struct PointerMotion(bool);

impl crossterm::Command for PointerMotion {
    fn write_ansi(&self, f: &mut impl std::fmt::Write) -> std::fmt::Result {
        f.write_str(if self.0 { "\x1b[?1003h" } else { "\x1b[?1003l" })
    }

    #[cfg(windows)]
    fn execute_winapi(&self) -> io::Result<()> {
        // The console reports movements with the rest of the mouse input.
        Ok(())
    }

    #[cfg(windows)]
    fn is_ansi_code_supported(&self) -> bool {
        false
    }
}

impl crossterm::Command for EnableMouse {
    fn write_ansi(&self, f: &mut impl std::fmt::Write) -> std::fmt::Result {
        f.write_str("\x1b[?1000h\x1b[?1002h\x1b[?1006h")
    }

    #[cfg(windows)]
    fn execute_winapi(&self) -> io::Result<()> {
        // The console reports mouse events only after its input mode asks.
        crossterm::Command::execute_winapi(&crossterm::event::EnableMouseCapture)
    }

    #[cfg(windows)]
    fn is_ansi_code_supported(&self) -> bool {
        // Input events come from console records, not from escape codes.
        false
    }
}

impl crossterm::Command for DisableMouse {
    fn write_ansi(&self, f: &mut impl std::fmt::Write) -> std::fmt::Result {
        f.write_str("\x1b[?1003l\x1b[?1006l\x1b[?1002l\x1b[?1000l")
    }

    #[cfg(windows)]
    fn execute_winapi(&self) -> io::Result<()> {
        crossterm::Command::execute_winapi(&crossterm::event::DisableMouseCapture)
    }

    #[cfg(windows)]
    fn is_ansi_code_supported(&self) -> bool {
        // Input events come from console records, not from escape codes.
        false
    }
}

/// libpq environment variables that sqlx-postgres 0.9.1 reads, each in
/// `src/options/mod.rs` (`PgConnectOptions::new_without_pgpass`) except
/// `PGPASSFILE`, which `src/options/pgpass.rs` reads. A variable sqlx does
/// not read does not belong here.
const LIBPQ_ENV: [&str; 13] = [
    "PGHOST",        // host
    "PGHOSTADDR",    // hostaddr
    "PGPORT",        // port
    "PGUSER",        // username
    "PGPASSWORD",    // password
    "PGDATABASE",    // database
    "PGSSLMODE",     // ssl_mode
    "PGSSLROOTCERT", // ssl_root_cert
    "PGSSLCERT",     // ssl_client_cert
    "PGSSLKEY",      // ssl_client_key
    "PGOPTIONS",     // options
    "PGAPPNAME",     // application_name
    "PGPASSFILE",    // pgpass.rs: custom password file
];

fn main() -> anyhow::Result<()> {
    // Before anything touches the disk or the environment.
    let command = match databasetui::cli::parse(std::env::args().skip(1)) {
        Ok(Cli::Run) => None,
        Ok(Cli::Version) => {
            println!("{}", databasetui::cli::version_text());
            return Ok(());
        }
        Ok(Cli::Help) => {
            // `--help` only reads the paths; it creates no folder.
            let paths = AppPaths::locate().ok();
            println!("{}", databasetui::cli::help_text(paths.as_ref()));
            return Ok(());
        }
        Ok(Cli::CommandHelp(name)) => {
            print!("{}", databasetui::cli::command_help(name));
            return Ok(());
        }
        Ok(Cli::Command(cmd)) => Some(cmd),
        Ok(Cli::Update { check_only }) => {
            std::process::exit(databasetui::update::command::run(check_only));
        }
        Ok(Cli::UpdateHelp) => {
            print!("{}", databasetui::update::command::HELP);
            return Ok(());
        }
        Err(msg) => {
            eprintln!("{msg}");
            std::process::exit(2);
        }
    };
    // A connection depends only on the saved connection (design §6.3), but
    // sqlx's PostgreSQL options start from these variables and offer no way
    // to clear some of them (PGHOSTADDR, PGSSLCERT, ...). Remove them while
    // the process is still single-threaded: no runtime or thread exists yet.
    for var in LIBPQ_ENV {
        std::env::remove_var(var);
    }
    // The CLI mode: no terminal setup, no TUI.
    if let Some(cmd) = command {
        std::process::exit(databasetui::cli::exec::run(cmd));
    }
    let paths = AppPaths::resolve()?;
    let config_path = paths.config_dir.join("config.toml");
    // The environment is read once, here (design 6.3); no terminal query.
    let color_mode = databasetui::ui::theme::detect_modes(
        std::env::var("COLORTERM").ok().as_deref(),
        std::env::var("TERM").ok().as_deref(),
    );
    let (tx, rx) = mpsc::channel();
    install_panic_hook();
    // Whatever error ends `main` from here on leaves a usable terminal
    // (the welcome screen sets it up before the app exists).
    let _restore = RestoreOnDrop;
    // The first start: the welcome screen asks for the basics and creates
    // `config.toml` before the app reads it. Its terminal stays for the app.
    let mut welcomed = None;
    let mut unsaved = None;
    if first_run::needed(&config_path) {
        let outcome = setup_terminal(true).and_then(|mut terminal| {
            run_welcome(&mut terminal, color_mode, &tx, &rx).map(|c| (terminal, c))
        });
        let (terminal, choices) = match outcome {
            Ok((terminal, Some(choices))) => (terminal, choices),
            Ok((_, None)) => {
                // Left without confirming: nothing written, the screen
                // comes back next time.
                restore_terminal();
                return Ok(());
            }
            Err(e) => {
                restore_terminal();
                return Err(e);
            }
        };
        if let Err(e) = first_run::write(&config_path, &choices) {
            unsaved = Some((choices, e.to_string()));
        }
        welcomed = Some(terminal);
    }
    // The warning text needs the locale, so it is built after `i18n::init`.
    let (mut settings, settings_error, settings_warnings) =
        match Settings::read_with_warnings(&config_path) {
            Ok((s, warnings)) => (s, None, warnings),
            Err(msg) => (Settings::default(), Some(msg), Vec::new()),
        };
    if let Some((choices, _)) = &unsaved {
        // The file could not be created: this session still gets the choices.
        apply_choices(&mut settings, choices);
    }
    settings.color_mode = color_mode;
    i18n::init(i18n::detect(
        settings.language.as_deref(),
        env_language().as_deref(),
    ));
    let mouse = settings.mouse;
    let updates = settings.updates;
    let data_dir = paths.data_dir.clone();
    let rt = tokio::runtime::Runtime::new().context("starting the async runtime")?;
    let secrets = Secrets::new(Arc::new(KeyringStore::new()));
    // Read once, here: the rest of the code never looks at `HOME`,
    // `SSH_AUTH_SOCK` and the like. Touches no disk: the socket directories
    // of dead processes are removed by the first tunnel.
    let tunnels = Tunnels::new(SshEnv::from_process());
    let mut app = App::new(
        paths,
        settings,
        secrets,
        tunnels,
        Arc::new(UiPrompter::new(tx.clone())),
        rt.handle().clone(),
        tx.clone(),
    )?;
    if let Some(msg) = settings_error {
        app.warn(Settings::warning(&msg));
    }
    if let Some((_, msg)) = &unsaved {
        app.warn(i18n::trf(
            i18n::Msg::WelcomeSaveFailed,
            &[("path", &config_path.display()), ("msg", msg)],
        ));
    }
    // New releases: checked in the background, told through the event loop.
    let update_tx = tx.clone();
    let _update_task =
        databasetui::update::spawn_background(rt.handle(), updates, data_dir, move |outcome| {
            let _ = update_tx.send(AppEvent::Update(outcome));
        });
    for warning in settings_warnings {
        app.warn(warning);
    }

    let result = match welcomed {
        // The welcome screen set the terminal up and started the input.
        Some(mut terminal) => {
            if !mouse && MOUSE_ON.swap(false, Ordering::SeqCst) {
                // Another instance created a file that turns the mouse off.
                let _ = execute!(io::stdout(), DisableMouse);
            }
            match terminal.draw(|f| app.draw(f)) {
                Ok(_) => {
                    app.finish_startup();
                    run(&mut terminal, &mut app, &rx)
                }
                Err(e) => Err(e.into()),
            }
        }
        None => setup_terminal(mouse).and_then(|mut terminal| {
            // The first frame goes out before anything else: the rest of the
            // startup work and the one question to the terminal come after it.
            terminal.draw(|f| app.draw(f))?;
            app.finish_startup();
            enable_keyboard_enhancement()?;
            spawn_input_thread(tx);
            run(&mut terminal, &mut app, &rx)
        }),
    };
    restore_terminal();
    // Stop the workers and give pending history and session writes a
    // moment to land.
    let tasks = app.shutdown();
    let unfinished = rt.block_on(async {
        let deadline = tokio::time::Instant::now() + SHUTDOWN_GRACE;
        let mut unfinished = 0usize;
        for task in tasks {
            if !matches!(tokio::time::timeout_at(deadline, task).await, Ok(Ok(()))) {
                unfinished += 1;
            }
        }
        unfinished
    });
    report_lost_writes(unfinished, &rx);
    rt.shutdown_timeout(Duration::from_millis(500));
    result
}

/// Prints to stderr (the terminal is restored by now) what the UI can no
/// longer show: background writes that did not finish in time and write
/// errors reported after the loop stopped.
fn report_lost_writes(unfinished: usize, rx: &Receiver<AppEvent>) {
    if unfinished > 0 {
        eprintln!("{}", i18n::tr(i18n::Msg::ShutdownWritesUnfinished));
    }
    for ev in rx.try_iter() {
        match ev {
            AppEvent::PersistError(msg) => {
                eprintln!(
                    "{}",
                    i18n::trf(i18n::Msg::SessionSaveFailed, &[("msg", &msg)])
                );
            }
            AppEvent::HistoryError(msg) => {
                eprintln!(
                    "{}",
                    i18n::trf(i18n::Msg::HistoryUnavailable, &[("msg", &msg)])
                );
            }
            _ => {}
        }
    }
}

/// The UI loop: draw, wait for an event (or the poll timeout), then drain
/// everything pending before drawing again.
fn run(
    terminal: &mut Terminal<Backend>,
    app: &mut App,
    rx: &Receiver<AppEvent>,
) -> anyhow::Result<()> {
    // The terminal starts with its own cursor shape.
    let mut shape = CursorShape::Default;
    // A pointer movement redraws only when the button under it changes.
    let mut redraw = true;
    // Whether mode 1003 (every movement) is on.
    let mut motion = false;
    loop {
        let want = MOUSE_ON.load(Ordering::SeqCst) && app.wants_pointer_motion();
        if want != motion {
            // A failed write only leaves the hover as it was.
            let _ = execute!(io::stdout(), PointerMotion(want));
            motion = want;
        }
        if redraw {
            terminal.draw(|f| app.draw(f))?;
        }
        let want = app.cursor_shape();
        if want != shape {
            // A failed write only leaves the previous shape on screen.
            let _ = execute!(io::stdout(), cursor_style(want));
            shape = want;
        }
        // OSC 52 copies queued by the app. A failed write only loses the
        // terminal-side copy (the internal clipboard still has the text), so
        // it is ignored rather than interrupting the session.
        let osc = app.take_terminal_output();
        if !osc.is_empty() {
            let mut out = io::stdout();
            for seq in osc {
                let _ = out.write_all(seq.as_bytes());
            }
            let _ = out.flush();
        }
        // No longer than the app's next timer (the completion list's
        // auto-open) needs.
        let wait = app.next_wakeup().map_or(POLL, |at| {
            at.saturating_duration_since(Instant::now()).min(POLL)
        });
        let first = match rx.recv_timeout(wait) {
            Ok(ev) => ev,
            Err(RecvTimeoutError::Timeout) => AppEvent::Tick,
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        };
        redraw = false;
        for ev in std::iter::once(first).chain(rx.try_iter()) {
            if let AppEvent::InputClosed(Some(e)) = &ev {
                anyhow::bail!("reading terminal input failed: {e}");
            }
            if is_pointer_move(&ev) {
                if let AppEvent::Input(crossterm::event::Event::Mouse(m)) = &ev {
                    redraw |= app.pointer_moved(m.column, m.row);
                }
                continue;
            }
            redraw = true;
            if app.handle(ev) == Control::Quit {
                return Ok(());
            }
        }
        // A steady flow of events must not hold a timer back.
        if app.next_wakeup().is_some_and(|at| at <= Instant::now()) {
            redraw = true;
            if app.handle(AppEvent::Tick) == Control::Quit {
                return Ok(());
            }
        }
    }
}

/// The welcome screen's loop: draws it, then handles keys, clicks and
/// resizes until the user confirms (`Some`) or leaves the program (`None`).
/// Like the app's first frame, the screen is drawn before the one question
/// to the terminal; the input thread it starts is the app's too.
fn run_welcome(
    terminal: &mut Terminal<Backend>,
    mode: ColorMode,
    tx: &mpsc::Sender<AppEvent>,
    rx: &Receiver<AppEvent>,
) -> anyhow::Result<Option<Choices>> {
    let mut welcome = Welcome::new(Choices::initial(&first_run::Env::from_process()));
    let draw = |terminal: &mut Terminal<Backend>, w: &Welcome| -> io::Result<()> {
        terminal.draw(|f| {
            let area = f.area();
            w.render(area, f.buffer_mut(), mode);
        })?;
        Ok(())
    };
    draw(terminal, &welcome)?;
    enable_keyboard_enhancement()?;
    spawn_input_thread(tx.clone());
    loop {
        let Ok(ev) = rx.recv() else {
            return Ok(None);
        };
        let outcome = match ev {
            AppEvent::Input(crossterm::event::Event::Key(k)) => welcome.handle_key(k),
            AppEvent::Input(crossterm::event::Event::Mouse(m)) => {
                let size = terminal.size()?;
                welcome.handle_mouse(m, Rect::new(0, 0, size.width, size.height))
            }
            AppEvent::InputClosed(Some(e)) => anyhow::bail!("reading terminal input failed: {e}"),
            AppEvent::InputClosed(None) => return Ok(None),
            _ => welcome::Outcome::Stay,
        };
        match outcome {
            welcome::Outcome::Confirm(c) => return Ok(Some(c)),
            welcome::Outcome::Abort => return Ok(None),
            welcome::Outcome::Stay => draw(terminal, &welcome)?,
        };
    }
}

/// Puts the welcome screen's `choices` into `settings` (when the file that
/// holds them could not be created).
fn apply_choices(settings: &mut Settings, choices: &Choices) {
    settings.language = Some(
        match choices.locale {
            i18n::Locale::En => "en",
            i18n::Locale::PtBr => "pt-BR",
        }
        .to_string(),
    );
    settings.keymap = choices.keymap;
    settings.icons = choices.icons;
    let mut theme = toml::Table::new();
    theme.insert("name".into(), choices.theme.key().into());
    settings.theme = Some(toml::Value::Table(theme));
}

/// Whether `ev` is a mouse movement without a button (nothing to do).
fn is_pointer_move(ev: &AppEvent) -> bool {
    matches!(
        ev,
        AppEvent::Input(crossterm::event::Event::Mouse(m))
            if m.kind == crossterm::event::MouseEventKind::Moved
    )
}

/// The terminal command that sets `shape`.
fn cursor_style(shape: CursorShape) -> cursor::SetCursorStyle {
    match shape {
        CursorShape::Default => cursor::SetCursorStyle::DefaultUserShape,
        CursorShape::Block => cursor::SetCursorStyle::SteadyBlock,
        CursorShape::Bar => cursor::SetCursorStyle::SteadyBar,
        CursorShape::Underline => cursor::SetCursorStyle::SteadyUnderScore,
    }
}

/// Enters raw mode and the alternate screen, enables bracketed paste and the
/// mouse, and clears the screen. Asks the terminal nothing, so it never
/// waits for an answer (see [`write_setup`]).
fn setup_terminal(mouse: bool) -> anyhow::Result<Terminal<Backend>> {
    enable_raw_mode().context("enabling raw mode")?;
    TERMINAL_ACTIVE.store(true, Ordering::SeqCst);
    // Before the write: a write that fails halfway still gets undone.
    MOUSE_ON.store(mouse, Ordering::SeqCst);
    let mut out = io::stdout();
    write_setup(&mut out, mouse).context("entering the alternate screen")?;
    Terminal::new(WideSafe(CrosstermBackend::new(out))).context("creating terminal")
}

/// Writes the commands that prepare the screen: the alternate screen,
/// bracketed paste, the mouse when `mouse` (after the alternate screen, so
/// the terminal's own selection comes back with the normal one) and a clear.
///
/// None of them is a query. ratatui's `Terminal::clear` is not used: it
/// asks for the cursor position first (`CSI 6n`), a round trip to the
/// terminal (over SSH, a network one) before the first frame, and an error
/// after crossterm's 2 s wait on a terminal that never answers. The clear
/// is still needed: the alternate screen may hold another program's
/// output, and the first draw writes only the cells that are not blank.
fn write_setup(out: &mut impl Write, mouse: bool) -> io::Result<()> {
    queue!(out, EnterAlternateScreen, EnableBracketedPaste)?;
    if mouse {
        // Movements are turned on by the loop once the app asks for them.
        queue!(out, EnableMouse)?;
    }
    queue!(out, Clear(ClearType::All))?;
    out.flush()
}

/// Turns on the kitty keyboard protocol's escape disambiguation when the
/// terminal supports it. Asking is the only question the app puts to the
/// terminal (one round trip; up to crossterm's 2 s on a terminal that never
/// answers, after which the protocol counts as unsupported), so it runs
/// after the first frame. The answer arrives on the input: this must run
/// before the input thread starts reading.
fn enable_keyboard_enhancement() -> anyhow::Result<()> {
    if supports_keyboard_enhancement().unwrap_or(false) {
        execute!(
            io::stdout(),
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        )
        .context("enabling keyboard enhancement")?;
        KEYBOARD_PUSHED.store(true, Ordering::SeqCst);
    }
    Ok(())
}

/// Undoes [`setup_terminal`]; safe to call more than once and from the panic hook.
fn restore_terminal() {
    if !TERMINAL_ACTIVE.swap(false, Ordering::SeqCst) {
        return;
    }
    let mut out = io::stdout();
    if MOUSE_ON.swap(false, Ordering::SeqCst) {
        let _ = execute!(out, DisableMouse);
    }
    if KEYBOARD_PUSHED.swap(false, Ordering::SeqCst) {
        let _ = execute!(out, PopKeyboardEnhancementFlags);
    }
    let _ = execute!(
        out,
        DisableBracketedPaste,
        LeaveAlternateScreen,
        cursor::SetCursorStyle::DefaultUserShape,
        cursor::Show
    );
    let _ = disable_raw_mode();
}

/// Calls [`restore_terminal`] when dropped.
struct RestoreOnDrop;

impl Drop for RestoreOnDrop {
    fn drop(&mut self) {
        restore_terminal();
    }
}

/// Restores the terminal before the default hook prints a panic of the UI
/// thread. Panics in background threads (tokio tasks, which tokio catches)
/// leave the terminal alone so the app keeps working.
fn install_panic_hook() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if std::thread::current().name() == Some("main") {
            restore_terminal();
        }
        default(info);
    }));
}

/// The locale from the environment: `LC_ALL` wins over `LANG`.
fn env_language() -> Option<String> {
    ["LC_ALL", "LANG"]
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .find(|v| !v.is_empty())
}

#[cfg(test)]
mod tests {
    use super::{
        is_pointer_move, write_setup, DisableMouse, EnableMouse, PointerMotion, LIBPQ_ENV,
    };
    use crossterm::event::{Event, KeyModifiers, MouseEvent, MouseEventKind};
    use databasetui::app::event::AppEvent;

    fn ansi(cmd: impl crossterm::Command) -> String {
        let mut out = String::new();
        cmd.write_ansi(&mut out).unwrap();
        out
    }

    #[test]
    fn mouse_commands_leave_1003_to_pointer_motion() {
        let on = ansi(EnableMouse);
        assert_eq!(on, "\x1b[?1000h\x1b[?1002h\x1b[?1006h");
        // Off turns every mode off, 1003 too (it may have been turned on
        // while running).
        let off = ansi(DisableMouse);
        assert_eq!(off, "\x1b[?1003l\x1b[?1006l\x1b[?1002l\x1b[?1000l");
        assert_eq!(ansi(PointerMotion(true)), "\x1b[?1003h");
        assert_eq!(ansi(PointerMotion(false)), "\x1b[?1003l");
    }

    #[test]
    fn terminal_setup_asks_nothing() {
        for mouse in [true, false] {
            let mut out = Vec::new();
            write_setup(&mut out, mouse).unwrap();
            let out = String::from_utf8(out).unwrap();
            // No cursor position query, nor any other question.
            for query in ["\x1b[6n", "\x1b[?6n", "\x1b[c", "\x1b[?u", "\x1b[>c"] {
                assert!(!out.contains(query), "{query:?} in {out:?}");
            }
            // The alternate screen, then the mouse, then a clear.
            let alt = out.find("\x1b[?1049h").unwrap();
            let clear = out.find("\x1b[2J").unwrap();
            assert!(alt < clear);
            match out.find("\x1b[?1000h") {
                Some(m) => assert!(mouse && alt < m && m < clear),
                None => assert!(!mouse),
            }
            assert!(out.contains("\x1b[?2004h"));
        }
    }

    #[test]
    fn only_a_move_without_button_is_a_pointer_move() {
        let at = |kind| {
            AppEvent::Input(Event::Mouse(MouseEvent {
                kind,
                column: 1,
                row: 1,
                modifiers: KeyModifiers::NONE,
            }))
        };
        assert!(is_pointer_move(&at(MouseEventKind::Moved)));
        assert!(!is_pointer_move(&at(MouseEventKind::ScrollUp)));
        assert!(!is_pointer_move(&AppEvent::Tick));
    }

    #[test]
    fn libpq_env_matches_sqlx() {
        // Every variable `PgConnectOptions::new_without_pgpass` and the
        // pgpass lookup read in sqlx-postgres 0.9.1 (checked with
        // `grep -rn 'var("PG' sqlx-postgres-0.9.1/src`).
        for var in [
            "PGHOST",
            "PGHOSTADDR",
            "PGPORT",
            "PGUSER",
            "PGPASSWORD",
            "PGDATABASE",
            "PGSSLMODE",
            "PGSSLROOTCERT",
            "PGSSLCERT",
            "PGSSLKEY",
            "PGOPTIONS",
            "PGAPPNAME",
            "PGPASSFILE",
        ] {
            assert!(LIBPQ_ENV.contains(&var), "{var} missing");
        }
        // Nothing sqlx does not read (`PGSSLCRL`, `PGCONNECT_TIMEOUT`, ...).
        assert_eq!(LIBPQ_ENV.len(), 13);
    }
}
