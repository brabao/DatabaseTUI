//! "Show generated JavaScript" on a MongoDB tab: the script that a `SELECT` becomes, in a new
//! console, or why there is none.

use super::exec::{error_cursor, statements_to_run, with_place, ToRun};
use super::{App, Focus};
use crate::config::settings::InsideStatement;
use crate::editor::Pos;
use crate::i18n::{tr, trf, Msg};
use crate::lang::Language;
use crate::mongo::sql::{self, Mistake};
use crate::ui::statusbar::MessageLevel;

/// What to say of `script`, a statement of a MongoDB tab that is not one of SQL: what to write
/// when it was meant as SQL, else that it is JavaScript already.
fn no_generated_javascript(script: &str) -> String {
    let code = &script[sql::start_of_code(script)..];
    if code.trim_end().eq_ignore_ascii_case("select") {
        return tr(Msg::SqlSelectAlone).to_owned();
    }
    match sql::mistake(script) {
        Some(Mistake::NoBlank) => tr(Msg::SqlSelectSpace).to_owned(),
        Some(Mistake::NotSelect(word)) => trf(Msg::SqlInsteadOfOther, &[("part", &word)]),
        None => trf(Msg::AlreadyJavaScript, &[("part", &sql::part(code))]),
    }
}

impl App {
    /// Opens a new console, on the connection and the database of the active tab, with the
    /// JavaScript that its `SELECT` becomes, below the SQL in comments: of the statement that
    /// [`App::execute`] would run, or of every one in the selection. It runs nothing. A
    /// statement that is not a `SELECT`, or cannot be translated, opens nothing: the status bar
    /// says why, as when it runs.
    pub(super) fn show_javascript(&mut self) {
        let lang = self.language_of(self.tabs.active().id);
        if lang != Language::MongoShell {
            self.set_status(tr(Msg::JavaScriptMongoOnly), MessageLevel::Info);
            return;
        }
        let tab = self.tabs.active_mut();
        let statements = match statements_to_run(tab, lang, InsideStatement::Largest, None) {
            ToRun::Run(statements) => statements,
            // The largest part is the statement: there is nothing to choose.
            ToRun::Ask(_) => return,
        };
        if statements.is_empty() {
            self.set_status(tr(Msg::NoStatement), MessageLevel::Warning);
            return;
        }
        let mut scripts = Vec::new();
        for (statement, offset) in &statements {
            match sql::read(statement) {
                Ok(Some(select)) => scripts.push(sql::commented_script(statement, &select.js)),
                Ok(None) => {
                    self.set_status(no_generated_javascript(statement), MessageLevel::Info);
                    return;
                }
                Err(e) => {
                    let buf = &self.tabs.active().buffer;
                    let at = error_cursor(buf, statement, Some(*offset), Some(e.at), false);
                    self.set_status(with_place(at, e.message()), MessageLevel::Error);
                    return;
                }
            }
        }
        let tab = self.tabs.active();
        let conn = tab.connection_id.clone();
        let database = tab.database.clone();
        self.tabs.open_console_with(&scripts.join("\n"));
        let new = self.tabs.active_mut();
        new.connection_id = conn;
        new.database = database;
        // It is there to be read, from its start.
        new.buffer.set_cursor(Pos::default());
        self.focus = Focus::Editor;
    }
}
