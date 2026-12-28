//! How the CLI prints results, structure, connections and errors in each
//! `--format` (design §10).

use std::io::{self, Write};

use serde_json::{json, Value as Json};

use super::OutFormat;
use crate::config::connections::{display_order, ConnectionConfig, ConnectionParams, PasswordMode};
use crate::db::types::{Column, DriverKind, ForeignKey, SchemaInfo, TableInfo, TableType, Value};
use crate::export::{ExportOptions, Exporter, Format};
use crate::headless::run::{Describe, QueryOutcome};
use crate::headless::CliError;
use crate::lang::Language;
use crate::sql::Dialect;

/// Widest a cell of the `table` format gets, in characters.
pub const TABLE_CELL_MAX: usize = 60;

/// The format to print in: the one asked for, else `table` on a terminal
/// and `json` otherwise.
pub fn effective_format(requested: Option<OutFormat>, stdout_is_tty: bool) -> OutFormat {
    requested.unwrap_or(if stdout_is_tty {
        OutFormat::Table
    } else {
        OutFormat::Json
    })
}

/// The export format behind a tabular `--format` (`None` for `json`,
/// which the CLI writes itself).
fn export_format(f: OutFormat) -> Option<Format> {
    Some(match f {
        OutFormat::Json => return None,
        OutFormat::Table => Format::Text,
        OutFormat::Jsonl => Format::JsonLines,
        OutFormat::Csv => Format::Csv,
        OutFormat::Tsv => Format::Tsv,
        OutFormat::Markdown => Format::Markdown,
        OutFormat::Sql => Format::SqlInsert,
        OutFormat::Html => Format::Html,
    })
}

/// The language of the CLI's own lists, which are no query results.
const LISTS: Language = Language::Sql(Dialect::Postgres);

/// Writes `rows` under `columns` in an export format. The results of a
/// MongoDB script are documents: the JSON formats write them as Extended
/// JSON, and `sql` uses the generic dialect.
fn export(
    out: &mut dyn Write,
    format: Format,
    columns: &[Column],
    rows: &[Vec<Value>],
    lang: Language,
) -> io::Result<()> {
    let opts = ExportOptions {
        headers: true,
        table: "result".into(),
        dialect: lang.sql_dialect().unwrap_or(Dialect::Generic),
        documents: lang == Language::MongoShell,
    };
    let mut e = Exporter::new(&mut *out, format, opts, columns)?;
    e.write_rows(rows)?;
    e.finish()?;
    Ok(())
}

/// The rows as JSON objects, converted exactly as the JSON export does.
fn json_rows(columns: &[Column], rows: &[Vec<Value>], lang: Language) -> io::Result<Json> {
    if columns.is_empty() {
        return Ok(json!([]));
    }
    let mut buf = Vec::new();
    export(&mut buf, Format::Json, columns, rows, lang)?;
    serde_json::from_slice(&buf).map_err(io::Error::other)
}

/// Writes one JSON document and a newline.
fn write_json(out: &mut dyn Write, v: &Json) -> io::Result<()> {
    serde_json::to_writer_pretty(&mut *out, v).map_err(io::Error::other)?;
    writeln!(out)
}

/// "1 row" / "N rows".
fn count(n: usize, what: &str) -> String {
    if n == 1 {
        format!("1 {what}")
    } else {
        format!("{n} {what}s")
    }
}

/// The row-count line: "N rows", plus the truncation note.
fn rows_line(o: &QueryOutcome, limit: Option<usize>) -> String {
    let base = count(o.rows.len(), "row");
    match (o.truncated, limit) {
        (true, Some(l)) => format!("{base} (truncated at {l}; use --limit)"),
        (true, None) => format!("{base} (truncated; use --limit)"),
        _ => base,
    }
}

/// Said of a MongoDB script that wrote outside a transaction (`atomic: false`).
const NOT_ATOMIC: &str = "Note: not atomic: this server has no transactions, or an operation \
                          cannot run in one. If a script fails, some of what it wrote may stay.";

/// Said of one that also failed, after its error, when something stayed or may have.
const NOT_ATOMIC_ERROR: &str = "Some of what the script wrote before the error may have stayed.";

/// Said, after its error, of one that its transaction undid (`atomic: true`): the replies of
/// what it wrote were printed before.
const UNDONE: &str = "Nothing the script wrote was kept.";

/// The lines that describe a statement without a result set.
fn write_lines(o: &QueryOutcome) -> Vec<String> {
    let mut lines = vec![match o.summary.rows_affected {
        Some(n) => format!("{} affected", count(n as usize, "row")),
        None => "Done.".to_owned(),
    }];
    if o.implicit_commit {
        lines.push(
            "Note: the statement made an implicit commit (DDL), so it could not be rolled back."
                .to_owned(),
        );
    }
    if o.atomic == Some(false) {
        lines.push(NOT_ATOMIC.to_owned());
    }
    lines
}

/// A cell cut to [`TABLE_CELL_MAX`] characters, with `…`.
fn cut(v: &Value) -> Value {
    let text = v.full_text();
    if text.chars().count() <= TABLE_CELL_MAX {
        return v.clone();
    }
    let mut s: String = text.chars().take(TABLE_CELL_MAX - 1).collect();
    s.push('…');
    Value::Text(s)
}

/// Prints a `query` result. A MongoDB script's log (what `print` wrote)
/// is a `log` array in `json`, a first `{"log": [...]}` line in `jsonl`
/// when not empty, the lines above the grid in `table`, and lines on
/// stderr in the other formats; SQL has no log. Its `atomic`, when known, is a key
/// after `rows_affected` in `json`; a `false` one is a note below the result in
/// `table` and on stderr in the other formats.
pub fn query(
    out: &mut dyn Write,
    err: &mut dyn Write,
    f: OutFormat,
    o: &QueryOutcome,
    limit: Option<usize>,
    lang: Language,
) -> io::Result<()> {
    let mongo = lang == Language::MongoShell;
    let Some(format) = export_format(f) else {
        let columns: Vec<Json> = o
            .columns
            .iter()
            .map(|c| json!({"name": c.name, "type": c.type_name}))
            .collect();
        let mut v = json!({
            "columns": columns,
            "rows": json_rows(&o.columns, &o.rows, lang)?,
            "row_count": o.rows.len(),
            "truncated": o.truncated,
            "rows_affected": o.summary.rows_affected,
        });
        if let Some(atomic) = o.atomic {
            v["atomic"] = json!(atomic);
        }
        v["elapsed_ms"] = json!(o.elapsed.as_millis() as u64);
        if mongo {
            v["log"] = json!(o.log);
        }
        return write_json(out, &v);
    };
    match f {
        OutFormat::Jsonl if !o.log.is_empty() => writeln!(out, "{}", json!({"log": o.log}))?,
        OutFormat::Jsonl => {}
        OutFormat::Table => write_log(out, &o.log)?,
        _ => write_log(err, &o.log)?,
    }
    if o.columns.is_empty() {
        let target: &mut dyn Write = if f == OutFormat::Table { out } else { err };
        for line in write_lines(o) {
            let prefix = if f == OutFormat::Table {
                ""
            } else {
                "databasetui: "
            };
            writeln!(target, "{prefix}{line}")?;
        }
        return Ok(());
    }
    if f == OutFormat::Table {
        let rows: Vec<Vec<Value>> = o.rows.iter().map(|r| r.iter().map(cut).collect()).collect();
        export(out, format, &o.columns, &rows, lang)?;
        writeln!(out, "{}", rows_line(o, limit))?;
        if o.atomic == Some(false) {
            writeln!(out, "{NOT_ATOMIC}")?;
        }
        return Ok(());
    }
    export(out, format, &o.columns, &o.rows, lang)?;
    if o.truncated {
        writeln!(err, "databasetui: {}", rows_line(o, limit))?;
    }
    if o.atomic == Some(false) {
        writeln!(err, "databasetui: {NOT_ATOMIC}")?;
    }
    Ok(())
}

/// Writes a script's log, one line each, without a prefix.
fn write_log(w: &mut dyn Write, log: &[String]) -> io::Result<()> {
    for line in log {
        writeln!(w, "{line}")?;
    }
    Ok(())
}

/// A text column.
fn col(name: &str) -> Column {
    Column {
        name: name.to_owned(),
        type_name: "text".to_owned(),
    }
}

/// Prints a list of items: JSON objects for `json`, rows of text for the
/// tabular formats.
fn list(
    out: &mut dyn Write,
    f: OutFormat,
    names: &[&str],
    items: Vec<Vec<Json>>,
) -> io::Result<()> {
    let Some(format) = export_format(f) else {
        let objects: Vec<Json> = items
            .into_iter()
            .map(|item| Json::Object(names.iter().map(|n| (*n).to_owned()).zip(item).collect()))
            .collect();
        return write_json(out, &Json::Array(objects));
    };
    let columns: Vec<Column> = names.iter().map(|n| col(n)).collect();
    let rows: Vec<Vec<Value>> = items
        .into_iter()
        .map(|item| item.into_iter().map(cell).collect())
        .collect();
    export(out, format, &columns, &rows, LISTS)
}

/// A JSON value as a grid cell.
fn cell(v: Json) -> Value {
    match v {
        Json::Null => Value::Text(String::new()),
        Json::String(s) => Value::Text(s),
        Json::Bool(b) => Value::Text(if b { "yes" } else { "no" }.to_owned()),
        other => Value::Text(other.to_string()),
    }
}

fn kind_name(k: DriverKind) -> &'static str {
    match k {
        DriverKind::Sqlite => "sqlite",
        DriverKind::Postgres => "postgres",
        DriverKind::Mysql => "mysql",
        DriverKind::Mariadb => "mariadb",
        DriverKind::Mongodb => "mongodb",
    }
}

fn table_type(t: TableType) -> &'static str {
    match t {
        TableType::Table => "table",
        TableType::View => "view",
    }
}

/// Prints the saved connections (never a password).
pub fn connections(
    out: &mut dyn Write,
    f: OutFormat,
    conns: &[ConnectionConfig],
) -> io::Result<()> {
    let items = display_order(conns)
        .into_iter()
        .map(|i| &conns[i])
        .map(|c| {
            let (target, database, ssh, password) = match &c.params {
                ConnectionParams::Sqlite { path } => {
                    (path.display().to_string(), None, None, PasswordMode::None)
                }
                ConnectionParams::Network {
                    host,
                    port,
                    database,
                    password,
                    ssh,
                    ..
                } => (
                    format!("{host}:{port}"),
                    database.clone(),
                    ssh.as_ref().map(|s| s.host.clone()),
                    *password,
                ),
            };
            let password = match password {
                PasswordMode::Keyring => "keyring",
                PasswordMode::Ask => "ask",
                PasswordMode::None => "none",
            };
            vec![
                json!(c.name),
                json!(c.group),
                json!(c.id),
                json!(kind_name(c.kind)),
                json!(target),
                json!(database),
                json!(c.production),
                json!(ssh),
                json!(c.docker().map(|l| l.cli_text())),
                json!(password),
            ]
        })
        .collect();
    list(
        out,
        f,
        &[
            "name",
            "group",
            "id",
            "kind",
            "target",
            "database",
            "production",
            "ssh",
            "docker",
            "password",
        ],
        items,
    )
}

/// Prints schemas.
pub fn schemas(out: &mut dyn Write, f: OutFormat, s: &[SchemaInfo]) -> io::Result<()> {
    list(
        out,
        f,
        &["name"],
        s.iter().map(|x| vec![json!(x.name)]).collect(),
    )
}

/// Prints tables.
pub fn tables(out: &mut dyn Write, f: OutFormat, t: &[TableInfo]) -> io::Result<()> {
    let items = t
        .iter()
        .map(|x| vec![json!(x.schema), json!(x.name), json!(table_type(x.kind))])
        .collect();
    list(out, f, &["schema", "name", "type"], items)
}

fn fk_json(fk: &ForeignKey) -> Json {
    json!({
        "name": fk.name,
        "columns": fk.from_columns,
        "references_schema": fk.to_schema,
        "references_table": fk.to_table,
        "references_columns": fk.to_columns,
    })
}

fn fk_to_json(fk: &ForeignKey) -> Json {
    json!({
        "name": fk.name,
        "from_schema": fk.from_schema,
        "from_table": fk.from_table,
        "from_columns": fk.from_columns,
        "columns": fk.to_columns,
    })
}

/// Prints a table's description. `table` and `markdown` add the keys and
/// indexes after the column grid; the other tabular formats print the
/// columns only.
pub fn describe(out: &mut dyn Write, f: OutFormat, d: &Describe) -> io::Result<()> {
    let t = &d.detail;
    let columns: Vec<Vec<Json>> = t
        .columns
        .iter()
        .map(|c| {
            vec![
                json!(c.name),
                json!(c.type_name),
                json!(c.nullable),
                json!(c.primary_key),
                json!(c.generated),
            ]
        })
        .collect();
    if f == OutFormat::Json {
        let cols: Vec<Json> = t
            .columns
            .iter()
            .map(|c| {
                json!({
                    "name": c.name, "type": c.type_name, "nullable": c.nullable,
                    "primary_key": c.primary_key, "generated": c.generated,
                })
            })
            .collect();
        return write_json(
            out,
            &json!({
                "table": {"schema": t.table.schema, "name": t.table.name, "type": table_type(t.table.kind)},
                "columns": cols,
                "foreign_keys": t.foreign_keys.iter().map(fk_json).collect::<Vec<_>>(),
                "referenced_by": d.fks_to.iter().map(fk_to_json).collect::<Vec<_>>(),
                "indexes": t.indexes.iter().map(|i| json!({"name": i.name, "columns": i.columns, "unique": i.unique, "ttl_seconds": i.ttl_seconds, "partial": i.partial})).collect::<Vec<_>>(),
            }),
        );
    }
    let names = ["name", "type", "nullable", "primary_key", "generated"];
    if !matches!(f, OutFormat::Table | OutFormat::Markdown) {
        return list(out, f, &names, columns);
    }
    let md = f == OutFormat::Markdown;
    let heading = |out: &mut dyn Write, title: &str| -> io::Result<()> {
        if md {
            writeln!(out, "\n## {title}\n")
        } else {
            writeln!(out, "\n{title}:")
        }
    };
    let item = |out: &mut dyn Write, line: String| -> io::Result<()> {
        if md {
            writeln!(out, "- {line}")
        } else {
            writeln!(out, "  {line}")
        }
    };
    let title = format!(
        "{} {}.{}",
        table_type(t.table.kind),
        t.table.schema,
        t.table.name
    );
    if md {
        writeln!(out, "# {title}\n")?;
    } else {
        writeln!(out, "{title}\n")?;
    }
    list(out, f, &names, columns)?;
    if !t.foreign_keys.is_empty() {
        heading(out, "Foreign keys")?;
        for fk in &t.foreign_keys {
            item(
                out,
                format!(
                    "({}) -> {}.{} ({})",
                    fk.from_columns.join(", "),
                    fk.to_schema,
                    fk.to_table,
                    fk.to_columns.join(", ")
                ),
            )?;
        }
    }
    if !d.fks_to.is_empty() {
        heading(out, "Referenced by")?;
        for fk in &d.fks_to {
            item(
                out,
                format!(
                    "{}.{} ({}) -> ({})",
                    fk.from_schema,
                    fk.from_table,
                    fk.from_columns.join(", "),
                    fk.to_columns.join(", ")
                ),
            )?;
        }
    }
    if !t.indexes.is_empty() {
        heading(out, "Indexes")?;
        for i in &t.indexes {
            let unique = if i.unique { " unique" } else { "" };
            let ttl = i
                .ttl_seconds
                .map_or(String::new(), |s| format!(" TTL {s}s"));
            let partial = if i.partial { " partial" } else { "" };
            item(
                out,
                format!(
                    "{} ({}){unique}{ttl}{partial}",
                    i.name,
                    i.columns.join(", ")
                ),
            )?;
        }
    }
    Ok(())
}

/// An error as JSON: `{"error": {"code", "message", "hint"?, "log"?, "atomic"?}}`,
/// with `hint` when there is one, `log` (what a MongoDB script printed
/// before it failed) when it is not empty and `atomic` when it is known what
/// became of what the script wrote. The CLI prints it with the JSON
/// formats, and the MCP server returns it.
pub fn error_json(e: &CliError) -> Json {
    let mut body = json!({"code": e.code.as_str(), "message": e.message});
    if let Some(h) = &e.hint {
        body["hint"] = json!(h);
    }
    if !e.log.is_empty() {
        body["log"] = json!(e.log);
    }
    if let Some(atomic) = e.atomic {
        body["atomic"] = json!(atomic);
    }
    json!({ "error": body })
}

/// Prints an error: JSON on standard output for the JSON formats (so an
/// agent always reads valid JSON), the log lines and the message, note and
/// hint on stderr otherwise.
pub fn error(
    out: &mut dyn Write,
    err: &mut dyn Write,
    f: OutFormat,
    e: &CliError,
) -> io::Result<()> {
    if matches!(f, OutFormat::Json | OutFormat::Jsonl) {
        let v = error_json(e);
        return if f == OutFormat::Jsonl {
            writeln!(out, "{v}")
        } else {
            write_json(out, &v)
        };
    }
    write_log(err, &e.log)?;
    writeln!(err, "databasetui: {}", e.message)?;
    match e.atomic {
        Some(true) => writeln!(err, "{UNDONE}")?,
        Some(false) if e.may_have_stayed() => writeln!(err, "{NOT_ATOMIC_ERROR}")?,
        // Nothing stayed, or the message says that nobody knows.
        Some(false) | None => {}
    }
    if let Some(h) = &e.hint {
        writeln!(err, "{h}")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::connections::{
        ConnectionParams, PasswordMode, SshParams, TlsMode, TxDefault,
    };
    use crate::db::types::{
        Column, ColumnInfo, DriverKind, ExecSummary, ForeignKey, IndexInfo, StatementKind,
        TableDetail, TableType, Value,
    };
    use crate::headless::ErrorCode;
    use std::time::Duration;

    fn outcome(rows: Vec<Vec<Value>>, truncated: bool) -> QueryOutcome {
        QueryOutcome {
            columns: vec![
                Column {
                    name: "id".into(),
                    type_name: "int4".into(),
                },
                Column {
                    name: "name".into(),
                    type_name: "text".into(),
                },
            ],
            rows,
            truncated,
            summary: ExecSummary {
                kind: StatementKind::Select,
                rows_affected: None,
                extra_results: 0,
            },
            elapsed: Duration::from_millis(12),
            implicit_commit: false,
            log: Vec::new(),
            atomic: None,
            cancel_pending: false,
        }
    }

    fn outcome_named(names: &[&str], rows: Vec<Vec<Value>>) -> QueryOutcome {
        let mut o = outcome(rows, false);
        o.columns = names
            .iter()
            .map(|n| Column {
                name: (*n).into(),
                type_name: "text".into(),
            })
            .collect();
        o
    }

    #[test]
    fn query_json_keeps_column_order() {
        let o = outcome_named(
            &["z", "a", "m"],
            vec![vec![Value::Int(1), Value::Int(2), Value::Int(3)]],
        );
        let mut out = Vec::new();
        query(
            &mut out,
            &mut io::sink(),
            OutFormat::Json,
            &o,
            None,
            Language::Sql(Dialect::Postgres),
        )
        .unwrap();
        let v: Json = serde_json::from_slice(&out).unwrap();
        let keys = |j: &Json| -> Vec<String> { j.as_object().unwrap().keys().cloned().collect() };
        assert_eq!(keys(&v["rows"][0]), ["z", "a", "m"]);
        assert_eq!(
            keys(&v),
            [
                "columns",
                "rows",
                "row_count",
                "truncated",
                "rows_affected",
                "elapsed_ms"
            ]
        );
    }

    #[test]
    fn query_json_of_documents_is_extended_json_in_document_order() {
        let o = QueryOutcome {
            log: vec!["hi".into()],
            atomic: None,
            ..outcome_named(
                &["_id", "z", "b", "a"],
                vec![vec![
                    Value::Other("ObjectId(\"65a1b2c3d4e5f60718293a4b\")".into()),
                    Value::Int(2),
                    Value::Missing,
                    Value::Int(1),
                ]],
            )
        };
        let mut out = Vec::new();
        query(
            &mut out,
            &mut io::sink(),
            OutFormat::Json,
            &o,
            None,
            Language::MongoShell,
        )
        .unwrap();
        let v: Json = serde_json::from_slice(&out).unwrap();
        assert_eq!(
            v["rows"][0],
            json!({"_id": {"$oid": "65a1b2c3d4e5f60718293a4b"}, "z": 2, "a": 1})
        );
        let keys: Vec<&str> = v["rows"][0]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(keys, ["_id", "z", "a"]);
        assert_eq!(v["log"], json!(["hi"]));
        // SQL has no `log`.
        let mut out = Vec::new();
        query(
            &mut out,
            &mut io::sink(),
            OutFormat::Json,
            &outcome_named(&["x"], vec![]),
            None,
            Language::Sql(Dialect::Postgres),
        )
        .unwrap();
        assert!(serde_json::from_slice::<Json>(&out)
            .unwrap()
            .get("log")
            .is_none());
    }

    #[test]
    fn mongo_log_goes_above_the_table_and_to_stderr_otherwise() {
        let o = QueryOutcome {
            log: vec!["hi".into()],
            atomic: None,
            ..outcome_named(&["n"], vec![vec![Value::Int(1)]])
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        query(
            &mut out,
            &mut err,
            OutFormat::Table,
            &o,
            None,
            Language::MongoShell,
        )
        .unwrap();
        assert!(String::from_utf8(out).unwrap().starts_with("hi\n"));
        let (mut out, mut err) = (Vec::new(), Vec::new());
        query(
            &mut out,
            &mut err,
            OutFormat::Csv,
            &o,
            None,
            Language::MongoShell,
        )
        .unwrap();
        assert_eq!(String::from_utf8(err).unwrap(), "hi\n");
        assert!(!String::from_utf8(out).unwrap().contains("hi"));
        let mut out = Vec::new();
        query(
            &mut out,
            &mut io::sink(),
            OutFormat::Jsonl,
            &o,
            None,
            Language::MongoShell,
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap().lines().next(),
            Some(r#"{"log":["hi"]}"#)
        );
    }

    #[test]
    fn an_empty_mongo_log_is_an_empty_array_in_json_and_no_line_in_jsonl() {
        let o = outcome_named(&["n"], vec![vec![Value::Int(1)]]);
        let mut out = Vec::new();
        query(
            &mut out,
            &mut io::sink(),
            OutFormat::Json,
            &o,
            None,
            Language::MongoShell,
        )
        .unwrap();
        let v: Json = serde_json::from_slice(&out).unwrap();
        assert_eq!(v.get("log"), Some(&json!([])), "{v}");
        let keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(keys.last(), Some(&"log"), "{keys:?}");
        assert_eq!(keys[keys.len() - 2], "elapsed_ms", "{keys:?}");
        let mut out = Vec::new();
        query(
            &mut out,
            &mut io::sink(),
            OutFormat::Jsonl,
            &o,
            None,
            Language::MongoShell,
        )
        .unwrap();
        let text = String::from_utf8(out).unwrap();
        assert_eq!(text.lines().count(), 1, "{text}");
        assert!(!text.contains(r#""log""#), "{text}");
    }

    #[test]
    fn errors_carry_the_log() {
        let e = CliError::new(ErrorCode::Database, "boom").with_log(vec!["a".into()]);
        let mut out = Vec::new();
        error(&mut out, &mut io::sink(), OutFormat::Json, &e).unwrap();
        assert_eq!(
            serde_json::from_slice::<Json>(&out).unwrap()["error"]["log"],
            json!(["a"])
        );
        let mut err = Vec::new();
        error(&mut io::sink(), &mut err, OutFormat::Table, &e).unwrap();
        assert_eq!(String::from_utf8(err).unwrap(), "a\ndatabasetui: boom\n");
    }

    #[test]
    fn atomic_is_in_json_only_when_known() {
        for atomic in [None, Some(true), Some(false)] {
            let o = QueryOutcome {
                atomic,
                ..write_outcome(1, false)
            };
            let mut out = Vec::new();
            query(
                &mut out,
                &mut io::sink(),
                OutFormat::Json,
                &o,
                None,
                Language::MongoShell,
            )
            .unwrap();
            let v: Json = serde_json::from_slice(&out).unwrap();
            assert_eq!(v.get("atomic"), atomic.map(Json::Bool).as_ref(), "{v}");
            if atomic.is_some() {
                let keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
                let at = keys.iter().position(|k| *k == "atomic").unwrap();
                assert_eq!(keys[at - 1], "rows_affected", "{keys:?}");
            }
            let e = CliError::new(ErrorCode::Database, "boom")
                .with_log(vec!["a".into()])
                .with_atomic(atomic);
            let body = error_json(&e);
            assert_eq!(
                body["error"].get("atomic"),
                atomic.map(Json::Bool).as_ref(),
                "{body}"
            );
            assert!(body.get("atomic").is_none(), "{body}");
        }
    }

    const NOTE: &str = "Note: not atomic: this server has no transactions, or an operation cannot \
                        run in one. If a script fails, some of what it wrote may stay.";
    const ERROR_NOTE: &str = "Some of what the script wrote before the error may have stayed.";
    const ALL_FORMATS: [OutFormat; 8] = [
        OutFormat::Table,
        OutFormat::Json,
        OutFormat::Jsonl,
        OutFormat::Csv,
        OutFormat::Tsv,
        OutFormat::Markdown,
        OutFormat::Sql,
        OutFormat::Html,
    ];

    #[test]
    fn not_atomic_is_said_in_text() {
        // A write without rows, and a script that ends in a find.
        let with_rows = outcome_named(&["n"], vec![vec![Value::Int(1)]]);
        for base in [write_outcome(1, false), with_rows] {
            for f in ALL_FORMATS {
                if f == OutFormat::Json {
                    continue;
                }
                let run = |atomic| {
                    let o = QueryOutcome {
                        atomic,
                        ..base.clone()
                    };
                    let (mut out, mut err) = (Vec::new(), Vec::new());
                    query(&mut out, &mut err, f, &o, None, Language::MongoShell).unwrap();
                    (
                        String::from_utf8(out).unwrap(),
                        String::from_utf8(err).unwrap(),
                    )
                };
                let (out, err) = run(Some(false));
                if f == OutFormat::Table {
                    assert_eq!(out.lines().last(), Some(NOTE), "{out}");
                    assert!(err.is_empty(), "{err}");
                } else {
                    let line = format!("databasetui: {NOTE}");
                    assert_eq!(err.lines().last(), Some(line.as_str()), "{f:?} {err}");
                    assert!(!out.contains("atomic"), "{f:?} {out}");
                }
                for atomic in [None, Some(true)] {
                    let (out, err) = run(atomic);
                    assert!(!out.contains("atomic"), "{f:?} {out}");
                    assert!(!err.contains("atomic"), "{f:?} {err}");
                }
            }
        }
        for f in ALL_FORMATS {
            for (atomic, stayed) in [
                (None, false),
                (Some(true), false),
                (Some(false), true),
                // It failed before it changed anything.
                (Some(false), false),
                // The message of a commit without an answer says it.
                (None, true),
            ] {
                let e = CliError::new(ErrorCode::Database, "boom")
                    .with_hint("Do it.")
                    .with_log(vec!["a".into()])
                    .with_atomic(atomic)
                    .with_stayed(stayed);
                let (mut out, mut err) = (Vec::new(), Vec::new());
                error(&mut out, &mut err, f, &e).unwrap();
                let err = String::from_utf8(err).unwrap();
                if matches!(f, OutFormat::Json | OutFormat::Jsonl) {
                    assert!(err.is_empty(), "{err}");
                    let v: Json = serde_json::from_slice(&out).unwrap();
                    assert_eq!(v["error"].get("atomic"), atomic.map(Json::Bool).as_ref());
                    continue;
                }
                assert!(out.is_empty(), "{out:?}");
                let note = match (atomic, stayed) {
                    (Some(false), true) => format!("{ERROR_NOTE}\n"),
                    // The replies of what was undone are in the log above.
                    (Some(true), _) => "Nothing the script wrote was kept.\n".to_owned(),
                    _ => String::new(),
                };
                assert_eq!(
                    err,
                    format!("a\ndatabasetui: boom\n{note}Do it.\n"),
                    "{f:?}"
                );
            }
        }
    }

    fn write_outcome(affected: u64, implicit_commit: bool) -> QueryOutcome {
        QueryOutcome {
            columns: vec![],
            rows: vec![],
            truncated: false,
            summary: ExecSummary {
                kind: StatementKind::Update,
                rows_affected: Some(affected),
                extra_results: 0,
            },
            elapsed: Duration::from_millis(3),
            implicit_commit,
            log: Vec::new(),
            atomic: None,
            cancel_pending: false,
        }
    }

    fn run_query(f: OutFormat, o: &QueryOutcome, limit: Option<usize>) -> (String, String) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        query(
            &mut out,
            &mut err,
            f,
            o,
            limit,
            Language::Sql(Dialect::Postgres),
        )
        .unwrap();
        (
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    }

    fn rows() -> Vec<Vec<Value>> {
        vec![
            vec![Value::Int(1), Value::Text("ana".into())],
            vec![Value::Int(2), Value::Null],
        ]
    }

    #[test]
    fn default_format() {
        assert_eq!(effective_format(None, true), OutFormat::Table);
        assert_eq!(effective_format(None, false), OutFormat::Json);
        assert_eq!(effective_format(Some(OutFormat::Csv), true), OutFormat::Csv);
        assert_eq!(
            effective_format(Some(OutFormat::Table), false),
            OutFormat::Table
        );
    }

    #[test]
    fn query_json_envelope() {
        let (out, err) = run_query(OutFormat::Json, &outcome(rows(), false), Some(200));
        assert!(err.is_empty(), "{err}");
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        let mut keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "columns",
                "elapsed_ms",
                "row_count",
                "rows",
                "rows_affected",
                "truncated"
            ]
        );
        assert_eq!(
            v["columns"][0],
            serde_json::json!({"name": "id", "type": "int4"})
        );
        assert_eq!(v["rows"][0], serde_json::json!({"id": 1, "name": "ana"}));
        assert_eq!(v["rows"][1]["name"], serde_json::Value::Null);
        assert_eq!(v["row_count"], 2);
        assert_eq!(v["truncated"], false);
        assert_eq!(v["rows_affected"], serde_json::Value::Null);
        assert_eq!(v["elapsed_ms"], 12);
    }

    #[test]
    fn query_json_write() {
        let (out, _) = run_query(OutFormat::Json, &write_outcome(1, false), Some(200));
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["rows"], serde_json::json!([]));
        assert_eq!(v["rows_affected"], 1);
    }

    #[test]
    fn query_table_truncates() {
        let long = "x".repeat(100);
        let o = outcome(
            vec![
                vec![Value::Int(1), Value::Text(long)],
                vec![Value::Int(2), Value::Text("b".into())],
                vec![Value::Int(3), Value::Text("c".into())],
            ],
            true,
        );
        let (out, err) = run_query(OutFormat::Table, &o, Some(3));
        assert!(err.is_empty(), "{err}");
        assert!(
            out.contains(&format!("{}…", "x".repeat(TABLE_CELL_MAX - 1))),
            "{out}"
        );
        assert!(!out.contains(&"x".repeat(TABLE_CELL_MAX)), "{out}");
        assert_eq!(
            out.lines().last(),
            Some("3 rows (truncated at 3; use --limit)")
        );
        let (out, _) = run_query(OutFormat::Table, &outcome(rows(), false), Some(200));
        insta::assert_snapshot!(out);
    }

    #[test]
    fn query_table_writes() {
        let (out, _) = run_query(OutFormat::Table, &write_outcome(1, false), None);
        assert_eq!(out.trim(), "1 row affected");
        let (out, _) = run_query(OutFormat::Table, &write_outcome(3, true), None);
        assert!(out.starts_with("3 rows affected\n"), "{out}");
        assert!(out.contains("implicit commit"), "{out}");
    }

    #[test]
    fn query_csv_notice_on_stderr() {
        let (out, err) = run_query(OutFormat::Csv, &outcome(rows(), true), Some(2));
        assert_eq!(out, "id,name\n1,ana\n2,\n");
        assert_eq!(
            err.trim(),
            "databasetui: 2 rows (truncated at 2; use --limit)"
        );
    }

    #[test]
    fn write_without_rows_non_table() {
        let (out, err) = run_query(OutFormat::Csv, &write_outcome(1, false), None);
        assert!(out.is_empty(), "{out}");
        assert_eq!(err.trim(), "databasetui: 1 row affected");
    }

    fn conns() -> Vec<ConnectionConfig> {
        vec![
            ConnectionConfig {
                id: "c1".into(),
                name: "sales".into(),
                group: None,
                kind: DriverKind::Postgres,
                production: true,
                transactions: TxDefault::Default,
                ai_notice_accepted: false,
                ai_notice_accepted_for: Vec::new(),
                params: ConnectionParams::Network {
                    host: "db.local".into(),
                    port: 5432,
                    user: "ana".into(),
                    database: Some("sales".into()),
                    password: PasswordMode::Keyring,
                    tls: TlsMode::Prefer,
                    tls_ca: None,
                    ssh: Some(SshParams {
                        host: "bastion".into(),
                        user: None,
                        port: None,
                        identity_file: None,
                        secrets: PasswordMode::None,
                    }),
                    docker: None,
                    mongo: None,
                },
            },
            ConnectionConfig {
                id: "c2".into(),
                name: "demo".into(),
                group: None,
                kind: DriverKind::Sqlite,
                production: false,
                transactions: TxDefault::Default,
                ai_notice_accepted: false,
                ai_notice_accepted_for: Vec::new(),
                params: ConnectionParams::Sqlite {
                    path: "/data/demo.db".into(),
                },
            },
        ]
    }

    #[test]
    fn connections_never_show_passwords() {
        let mut out = Vec::new();
        connections(&mut out, OutFormat::Json, &conns()).unwrap();
        let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(
            v[0],
            serde_json::json!({
                "name": "sales", "id": "c1", "kind": "postgres", "target": "db.local:5432",
                "database": "sales", "production": true, "ssh": "bastion", "docker": null,
                "password": "keyring",
                "group": null
            })
        );
        assert_eq!(v[1]["target"], "/data/demo.db");
        assert_eq!(v[1]["password"], "none");
        assert_eq!(v[1]["ssh"], serde_json::Value::Null);
        let mut out = Vec::new();
        connections(&mut out, OutFormat::Table, &conns()).unwrap();
        insta::assert_snapshot!(String::from_utf8(out).unwrap());
    }

    #[test]
    fn connections_show_the_group() {
        let mut cs = conns();
        cs[0].group = Some("Vebi".into());
        cs[1].group = Some("Gestcom".into());
        let mut out = Vec::new();
        connections(&mut out, OutFormat::Json, &cs).unwrap();
        let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(v[0]["name"], "demo");
        assert_eq!(v[0]["group"], "Gestcom");
        assert_eq!(v[1]["group"], "Vebi");
        let mut out = Vec::new();
        connections(&mut out, OutFormat::Table, &cs).unwrap();
        insta::assert_snapshot!(String::from_utf8(out).unwrap());
    }

    #[test]
    fn connections_show_docker() {
        let mut cs = conns();
        for c in &mut cs {
            if let ConnectionParams::Network { docker, ssh, .. } = &mut c.params {
                *ssh = None;
                *docker = Some(crate::config::connections::DockerLink {
                    target: crate::config::connections::DockerTarget::Compose {
                        project: "meuprojeto".into(),
                        service: "db".into(),
                    },
                    container_port: None,
                });
            }
        }
        let mut out = Vec::new();
        connections(&mut out, OutFormat::Json, &cs).unwrap();
        let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
        let docker: Vec<&serde_json::Value> =
            v.as_array().unwrap().iter().map(|c| &c["docker"]).collect();
        assert!(docker.contains(&&serde_json::json!("meuprojeto/db")), "{v}");
        assert!(docker.contains(&&serde_json::Value::Null), "{v}");
    }

    fn describe_fixture() -> Describe {
        let fk = |from: &str, to: &str| ForeignKey {
            name: Some(format!("{from}_fk")),
            from_schema: "public".into(),
            from_table: from.into(),
            from_columns: vec!["x".into()],
            to_schema: "public".into(),
            to_table: to.into(),
            to_columns: vec!["id".into()],
        };
        Describe {
            detail: TableDetail {
                table: TableInfo {
                    schema: "public".into(),
                    name: "orders".into(),
                    kind: TableType::Table,
                    partition_of: None,
                },
                columns: vec![ColumnInfo {
                    name: "id".into(),
                    type_name: "int4".into(),
                    nullable: false,
                    primary_key: true,
                    generated: false,
                }],
                indexes: vec![IndexInfo {
                    name: "orders_pkey".into(),
                    columns: vec!["id".into()],
                    unique: true,
                    ..Default::default()
                }],
                foreign_keys: vec![fk("orders", "customers")],
            },
            fks_to: vec![fk("items", "orders")],
        }
    }

    #[test]
    fn describe_json() {
        let mut out = Vec::new();
        describe(&mut out, OutFormat::Json, &describe_fixture()).unwrap();
        let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(
            v["table"],
            serde_json::json!({"schema": "public", "name": "orders", "type": "table"})
        );
        assert_eq!(v["columns"][0]["primary_key"], true);
        assert_eq!(v["foreign_keys"][0]["references_table"], "customers");
        assert_eq!(v["referenced_by"][0]["from_table"], "items");
        assert_eq!(v["indexes"][0]["unique"], true);
        // An index without those marks still has both keys.
        assert_eq!(v["indexes"][0].get("ttl_seconds"), Some(&Json::Null), "{v}");
        assert_eq!(v["indexes"][0].get("partial"), Some(&json!(false)), "{v}");
        let mut out = Vec::new();
        describe(&mut out, OutFormat::Table, &describe_fixture()).unwrap();
        insta::assert_snapshot!(String::from_utf8(out).unwrap());
    }

    #[test]
    fn describe_marks_ttl_and_partial_indexes() {
        let d = Describe {
            detail: TableDetail {
                indexes: vec![IndexInfo {
                    name: "at_1".into(),
                    columns: vec!["at".into()],
                    unique: true,
                    ttl_seconds: Some(3600),
                    partial: true,
                }],
                ..describe_fixture().detail
            },
            fks_to: vec![],
        };
        let mut out = Vec::new();
        describe(&mut out, OutFormat::Json, &d).unwrap();
        let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(v["indexes"][0]["ttl_seconds"], 3600);
        assert_eq!(v["indexes"][0]["partial"], true);
        let mut out = Vec::new();
        describe(&mut out, OutFormat::Table, &d).unwrap();
        assert!(String::from_utf8(out)
            .unwrap()
            .contains("at_1 (at) unique TTL 3600s partial"));
    }

    #[test]
    fn structure_lists() {
        let mut out = Vec::new();
        schemas(
            &mut out,
            OutFormat::Csv,
            &[SchemaInfo {
                name: "public".into(),
            }],
        )
        .unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), "name\npublic\n");
        let t = [TableInfo {
            schema: "public".into(),
            name: "v".into(),
            kind: TableType::View,
            partition_of: None,
        }];
        let mut out = Vec::new();
        tables(&mut out, OutFormat::Json, &t).unwrap();
        let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(
            v,
            serde_json::json!([{"schema": "public", "name": "v", "type": "view"}])
        );
    }

    #[test]
    fn error_json_on_stdout() {
        let e =
            CliError::new(ErrorCode::ReadOnly, "This statement writes.").with_hint("Use --write.");
        let (mut out, mut err) = (Vec::new(), Vec::new());
        error(&mut out, &mut err, OutFormat::Json, &e).unwrap();
        assert!(err.is_empty());
        let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"error": {"code": "read_only", "message": "This statement writes.", "hint": "Use --write."}})
        );
        let (mut out, mut err) = (Vec::new(), Vec::new());
        error(&mut out, &mut err, OutFormat::Table, &e).unwrap();
        assert!(out.is_empty());
        assert_eq!(
            String::from_utf8(err).unwrap(),
            "databasetui: This statement writes.\nUse --write.\n"
        );
    }
}
