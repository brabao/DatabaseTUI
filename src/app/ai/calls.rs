//! The model's tool calls: answering them, from the editor tab and the
//! metadata cache, or once the agent's session answered.

use std::time::Instant;

use super::{database_is, Answer, Called, Got, MetaLoad, PendingCall, PendingKind};
use crate::ai::agent::ToolReply;
use crate::ai::conversation::CallNote;
use crate::ai::tools::{self, EditorContext, ToolInput};
use crate::ai::types::{ToolCall, ToolOutput};
use crate::app::App;
use crate::config::connections::ConnectionConfig;
use crate::db::types::ForeignKey;
use crate::db::worker::{MetadataRequest, MetadataResponse, SessionCommand};
use crate::db::{tx, DbError};
use crate::lang::Language;
use crate::metadata::{MetaKey, MetadataCache};

/// What a structure tool can answer from what is loaded.
enum Lookup {
    /// The answer (or the error for the model).
    Done(Result<String, CallNote>),
    /// This must be loaded first.
    Need(MetadataRequest),
}

/// `wanted` among `names`: the same name, else the only one that differs
/// in case.
fn find_name<'a>(
    mut names: impl Iterator<Item = &'a str> + Clone,
    wanted: &str,
) -> Option<&'a str> {
    if let Some(n) = names.clone().find(|n| *n == wanted) {
        return Some(n);
    }
    let first = names.find(|n| n.eq_ignore_ascii_case(wanted))?;
    match names.find(|n| n.eq_ignore_ascii_case(wanted)) {
        Some(_) => None,
        None => Some(first),
    }
}

/// Answers a structure tool from `got` (loaded by the call itself), then
/// from `cache`. A schema or table missing from a list that came from the
/// cache is looked up again (the list may be old); missing from a list
/// the call loaded, it is an error for the model.
fn lookup(cache: &MetadataCache, key: &MetaKey, input: &ToolInput, got: &Got) -> Lookup {
    let (schemas, fresh) = match (&got.schemas, cache.schemas(key)) {
        (Some(s), _) => (s.as_slice(), true),
        (None, Some(s)) => (s, false),
        (None, None) => return Lookup::Need(MetadataRequest::Schemas),
    };
    let (schema, table) = match input {
        ToolInput::ListSchemas => return Lookup::Done(Ok(tools::format_schemas(schemas))),
        ToolInput::ListTables { schema } => (schema, None),
        ToolInput::DescribeTable { schema, table } => (schema, Some(table)),
        ToolInput::EditorContext | ToolInput::RunSql { .. } => {
            return Lookup::Done(Err(CallNote::BadCall("not a structure tool".to_string())))
        }
    };
    let missing = || match table {
        Some(t) => CallNote::NoTable {
            schema: schema.clone(),
            table: t.clone(),
        },
        None => CallNote::NoSchema(schema.clone()),
    };
    let Some(s) = find_name(schemas.iter().map(|s| s.name.as_str()), schema) else {
        return if fresh {
            Lookup::Done(Err(missing()))
        } else {
            Lookup::Need(MetadataRequest::Schemas)
        };
    };
    let list_tables = || MetadataRequest::Tables {
        schema: s.to_string(),
    };
    let (tables, fresh) = match (&got.tables, cache.tables(key, s)) {
        (Some(t), _) => (t.as_slice(), true),
        (None, Some(t)) => (t, false),
        (None, None) => return Lookup::Need(list_tables()),
    };
    let Some(table) = table else {
        return Lookup::Done(Ok(tools::format_tables(tables)));
    };
    let Some(t) = find_name(tables.iter().map(|t| t.name.as_str()), table) else {
        return if fresh {
            Lookup::Done(Err(missing()))
        } else {
            Lookup::Need(list_tables())
        };
    };
    let Some(detail) = got.detail.as_ref().or_else(|| cache.table(key, s, t)) else {
        return Lookup::Need(MetadataRequest::Table {
            schema: s.to_string(),
            table: t.to_string(),
        });
    };
    let Some(fks) = got.fks.as_deref().or_else(|| cache.foreign_keys(key, s)) else {
        return Lookup::Need(MetadataRequest::ForeignKeys {
            schema: s.to_string(),
        });
    };
    let to: Vec<ForeignKey> = fks
        .iter()
        .filter(|fk| fk.to_schema == s && fk.to_table == t)
        .cloned()
        .collect();
    Lookup::Done(Ok(tools::format_table(detail, &to)))
}

/// Keeps a metadata answer in what the call loaded.
fn keep(got: &mut Got, resp: MetadataResponse) {
    match resp {
        MetadataResponse::Schemas(s) => got.schemas = Some(s),
        MetadataResponse::Tables { tables, .. } => got.tables = Some(tables),
        MetadataResponse::Table(d) => got.detail = Some(d),
        MetadataResponse::ForeignKeys { fks, .. } => got.fks = Some(fks),
        MetadataResponse::Databases(_)
        | MetadataResponse::SearchPath(_)
        | MetadataResponse::Columns { .. } => {}
    }
}

impl App {
    /// The connection of tab `tab_id`, if it has a known one.
    pub(super) fn ai_connection(&self, tab_id: u64) -> Option<ConnectionConfig> {
        let id = self.tabs.get(tab_id)?.connection_id.as_deref()?;
        self.store.get(id).cloned()
    }

    /// Runs the model's tool call for the conversation of tab `tab_id`
    /// (`item` is its transcript entry): answered now, or once the agent's
    /// session answers.
    pub(super) fn ai_tool_call(
        &mut self,
        tab_id: u64,
        item: usize,
        call: ToolCall,
        reply: ToolReply,
    ) {
        let since = Instant::now();
        let input = match tools::parse(&call, self.language_of(tab_id)) {
            Ok(input) => input,
            Err(e) => {
                let a = Answer::failed(CallNote::BadCall(e));
                return self.ai_reply(tab_id, item, call.id, &reply, a);
            }
        };
        match input {
            ToolInput::EditorContext => {
                let text = self.ai_editor_context(tab_id);
                let a = Answer::ok(text, None, since.elapsed());
                self.ai_reply(tab_id, item, call.id, &reply, a);
            }
            ToolInput::RunSql { sql } => self.ai_run_sql(tab_id, item, call.id, reply, sql),
            input => {
                let call = Called {
                    item,
                    call_id: call.id,
                    reply,
                    since,
                };
                self.ai_structure(tab_id, call, input, Got::default());
            }
        }
    }

    /// Sets the transcript entry `item` of tab `tab_id`'s conversation and
    /// sends the answer to the agent.
    pub(super) fn ai_reply(
        &mut self,
        tab_id: u64,
        item: usize,
        call_id: String,
        reply: &ToolReply,
        a: Answer,
    ) {
        self.ai_reply_of(tab_id, None, false, (item, call_id, reply), a);
    }

    /// [`App::ai_reply`] with the result of statement `run`, if it is one.
    /// `moves`: it may have moved the session, and where to is not known yet.
    fn ai_reply_of(
        &mut self,
        tab_id: u64,
        run: Option<u64>,
        moves: bool,
        (item, call_id, reply): (usize, String, &ToolReply),
        a: Answer,
    ) {
        let mut content = a.content;
        let database = self.ai_database(tab_id).filter(|_| !moves);
        let unknown = self.ai_database_unknown(tab_id);
        if let Some(c) = self.ai.convs.get_mut(&tab_id) {
            // Where the next statement runs: this one may have moved the
            // session, or the user, meanwhile.
            if unknown {
                if let Some(said) = c.tell_unknown() {
                    content = format!("{said}\n{content}");
                }
            } else if database.is_some() && database != c.prompt_db {
                if let Some(db) = &database {
                    content = format!("{}\n{content}", database_is(db));
                }
                c.prompt_db = database;
                c.told_unknown = false;
            }
            // A transaction lost since the last answer comes first.
            if let Some(said) = c.take_tx_note(run) {
                content = format!("{said}\n{content}");
            }
        }
        let output = ToolOutput {
            call_id,
            content,
            is_error: a.is_error,
        };
        if let Some(c) = self.ai.convs.get_mut(&tab_id) {
            c.conv.finish_call(item, a.status, &output);
        }
        reply.send(output);
    }

    /// Answers a pending call.
    pub(super) fn ai_reply_pending(&mut self, tab_id: u64, p: PendingCall, a: Answer) {
        let run = match &p.kind {
            PendingKind::Sql(run) => Some(run.run_id),
            PendingKind::Metadata(_) | PendingKind::Locate(_) => None,
        };
        // On MongoDB the session says it before the end.
        let on_mongo = self.language_of(tab_id) == Language::MongoShell;
        let moves = matches!(&p.kind, PendingKind::Sql(run) if !on_mongo && tx::is_use(&run.sql));
        self.ai_reply_of(tab_id, run, moves, (p.item, p.call_id, &p.reply), a);
    }

    /// `get_editor_context`: the statement under the cursor (or the
    /// selection) of tab `tab_id` and its last result.
    fn ai_editor_context(&mut self, tab_id: u64) -> String {
        let lang = self.language_of(tab_id);
        let Some(tab) = self.tabs.get_mut(tab_id) else {
            return tools::format_editor_context(&EditorContext::default());
        };
        let (statement, selection) = match tab.run_selection() {
            Some((sel, _)) => (Some(sel), true),
            None => {
                tab.sync_tokens(lang);
                let buf = &tab.buffer;
                let at = tab.tokens.statement_at(buf, buf.byte_offset(buf.cursor()));
                (at.map(|r| buf.slice_bytes(r)), false)
            }
        };
        let statement = statement
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let last = tab.results.current();
        let ctx = EditorContext {
            statement,
            selection,
            last_sql: last.map(|r| r.sql.clone()),
            last_columns: last.map_or_else(Vec::new, |r| {
                r.rs.columns().iter().map(|c| c.name.clone()).collect()
            }),
            last_rows: last.and_then(|r| {
                if r.rs.columns().is_empty() {
                    r.rs.summary.as_ref().and_then(|s| s.rows_affected)
                } else {
                    u64::try_from(r.rs.row_count()).ok()
                }
            }),
            last_error: last.and_then(|r| r.rs.error.clone()),
        };
        tools::format_editor_context(&ctx)
    }

    /// `list_schemas`, `list_tables`, `describe_table`: answered from what
    /// is loaded, or after asking the agent's session for what is missing.
    fn ai_structure(&mut self, tab_id: u64, call: Called, input: ToolInput, got: Got) {
        let key = self.completion_catalog(tab_id).map(|(k, _)| k);
        let (Some(key), Some(cfg)) = (key, self.ai_connection(tab_id)) else {
            return call.answer(self, tab_id, Answer::failed(CallNote::NoConnection));
        };
        let request = match lookup(&self.cache, &key, &input, &got) {
            Lookup::Done(Ok(text)) => {
                let a = Answer::ok(text, None, call.since.elapsed());
                return call.answer(self, tab_id, a);
            }
            Lookup::Done(Err(e)) => return call.answer(self, tab_id, Answer::failed(e)),
            Lookup::Need(request) => request,
        };
        let Some(handle) = self.ai_session(tab_id, &cfg) else {
            return call.answer(self, tab_id, Answer::failed(CallNote::NoSession));
        };
        let generation = self.cache.generation(&key);
        handle.send(SessionCommand::LoadMetadata {
            generation,
            request: request.clone(),
        });
        let load = MetaLoad {
            key,
            generation,
            request,
            input,
            got,
        };
        self.ai_set_pending(tab_id, call.pending(PendingKind::Metadata(Box::new(load))));
    }

    /// A metadata answer of tab `tab_id`'s agent session: the cache keeps
    /// it, and the structure tool waiting for it goes on.
    pub(super) fn ai_metadata(
        &mut self,
        tab_id: u64,
        generation: u64,
        request: MetadataRequest,
        result: Result<MetadataResponse, DbError>,
    ) {
        let waits = self
            .ai_session_mut(tab_id)
            .and_then(|s| s.pending.as_ref())
            .is_some_and(|p| {
                matches!(&p.kind, PendingKind::Metadata(l)
                    if l.request == request && l.generation == generation)
            });
        if !waits {
            return;
        }
        let pending = self.ai_take_pending(tab_id).map(PendingCall::split);
        let Some((PendingKind::Metadata(mut load), call)) = pending else {
            return;
        };
        match result {
            Ok(resp) => {
                self.cache.apply(&load.key, generation, resp.clone());
                keep(&mut load.got, resp);
            }
            // Without the foreign keys the table is still described.
            Err(_) if matches!(request, MetadataRequest::ForeignKeys { .. }) => {
                load.got.fks = Some(Vec::new());
            }
            Err(e) => {
                let note = CallNote::Db(e.localized());
                if matches!(e, DbError::ConnectionLost(_)) {
                    // The worker stops: the next call opens another session.
                    self.ai_session_lost(tab_id, note.clone());
                }
                return call.answer(self, tab_id, Answer::failed(note));
            }
        }
        self.ai_structure(tab_id, call, load.input, load.got);
    }
}

impl Called {
    /// Answers it now.
    pub(super) fn answer(self, app: &mut App, tab_id: u64, a: Answer) {
        app.ai_reply(tab_id, self.item, self.call_id, &self.reply, a);
    }

    /// Makes it wait for `kind`; [`PendingCall::split`] undoes it.
    pub(super) fn pending(self, kind: PendingKind) -> PendingCall {
        PendingCall {
            reply: self.reply,
            call_id: self.call_id,
            kind,
            since: self.since,
            item: self.item,
            behind: false,
        }
    }
}

impl PendingCall {
    /// What it waits for, and the call.
    pub(super) fn split(self) -> (PendingKind, Called) {
        let call = Called {
            item: self.item,
            call_id: self.call_id,
            reply: self.reply,
            since: self.since,
        };
        (self.kind, call)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::types::SchemaInfo;

    #[test]
    fn names_are_found_exactly_then_ignoring_case() {
        let names = ["Pedidos", "pedidos", "Clientes"];
        let find = |w: &str| find_name(names.iter().copied(), w);
        assert_eq!(find("pedidos"), Some("pedidos"));
        assert_eq!(find("Pedidos"), Some("Pedidos"));
        // Two names differ only in case: ambiguous.
        assert_eq!(find("PEDIDOS"), None);
        assert_eq!(find("clientes"), Some("Clientes"));
        assert_eq!(find("nada"), None);
    }

    #[test]
    fn lookup_asks_again_for_a_list_from_the_cache() {
        let key = MetaKey::new("c", None);
        let mut cache = MetadataCache::default();
        let input = ToolInput::DescribeTable {
            schema: "main".into(),
            table: "nova".into(),
        };
        // Nothing cached: the schemas first.
        assert!(matches!(
            lookup(&cache, &key, &input, &Got::default()),
            Lookup::Need(MetadataRequest::Schemas)
        ));
        cache.apply(
            &key,
            0,
            MetadataResponse::Schemas(vec![SchemaInfo {
                name: "main".into(),
            }]),
        );
        cache.apply(
            &key,
            0,
            MetadataResponse::Tables {
                schema: "main".into(),
                tables: Vec::new(),
            },
        );
        // A table missing from a cached list: the list is loaded again.
        assert!(matches!(
            lookup(&cache, &key, &input, &Got::default()),
            Lookup::Need(MetadataRequest::Tables { .. })
        ));
        // Missing from the list the call loaded: an error.
        let got = Got {
            tables: Some(Vec::new()),
            ..Got::default()
        };
        assert!(matches!(
            lookup(&cache, &key, &input, &got),
            Lookup::Done(Err(e)) if e.for_model() == "no table main.nova"
        ));
    }
}
