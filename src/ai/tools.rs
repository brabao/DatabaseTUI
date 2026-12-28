//! The agent's tools: their specs for the model, the parsing of the model's
//! calls and the text formats of their results.

use std::fmt::Write as _;

use serde_json::{json, Value as Json};

use crate::ai::types::{ToolCall, ToolSpec};
use crate::config::settings::AgentSettings;
use crate::db::types::{
    Column, ExecSummary, ForeignKey, SchemaInfo, TableDetail, TableInfo, TableType, Value,
};
use crate::lang::Language;

/// Name of the tool that lists schemas.
pub const LIST_SCHEMAS: &str = "list_schemas";
/// Name of the tool that lists the tables of a schema.
pub const LIST_TABLES: &str = "list_tables";
/// Name of the tool that describes one table.
pub const DESCRIBE_TABLE: &str = "describe_table";
/// Name of the tool that reads the editor tab's state.
pub const GET_EDITOR_CONTEXT: &str = "get_editor_context";
/// Name of the tool that runs one SQL statement.
pub const RUN_SQL: &str = "run_sql";
/// Name of the tool that runs one statement on a MongoDB connection.
pub const RUN_QUERY: &str = "run_query";

/// Fixed cap on the size of one tool result, in bytes.
const MAX_BYTES: usize = 32 * 1024;
/// Fixed cap on the size of one cell, in characters.
const MAX_CELL: usize = 500;
/// Room kept for the footer line when filling a result.
const FOOTER_RESERVE: usize = 128;

/// The tools offered to the model on a connection that speaks `lang`. Every
/// input schema is a closed object that requires all its fields.
pub fn specs(lang: Language) -> Vec<ToolSpec> {
    match lang {
        Language::Sql(_) => sql_specs(),
        Language::MongoShell => mongo_specs(),
    }
}

fn sql_specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: LIST_SCHEMAS,
            description: "List the schemas (and databases, where the engine has them) of the \
                          connected server.",
            schema: object_schema(&[]),
        },
        ToolSpec {
            name: LIST_TABLES,
            description: "List the tables and views of one schema, with their type.",
            schema: object_schema(&[("schema", "Schema name, as returned by list_schemas.")]),
        },
        ToolSpec {
            name: DESCRIBE_TABLE,
            description: "Describe one table or view: columns (type, nullability), primary key, \
                          indexes and foreign keys from and to the table. Use it instead of \
                          guessing column names.",
            schema: object_schema(&[("schema", "Schema name."), ("table", "Table or view name.")]),
        },
        ToolSpec {
            name: GET_EDITOR_CONTEXT,
            description: "Read the SQL editor tab the user is working in: the statement under \
                          the cursor (or the selection) and the last statement run there, with \
                          a summary of its result.",
            schema: object_schema(&[]),
        },
        ToolSpec {
            name: RUN_SQL,
            description: "Run exactly one SQL statement in the agent's own database session \
                          and return the columns and rows as tab-separated text (limited \
                          rows and size). Database errors come back as errors so the statement \
                          can be fixed. In read-only mode only queries are accepted.",
            schema: object_schema(&[("sql", "The single SQL statement to run.")]),
        },
    ]
}

fn mongo_specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: LIST_SCHEMAS,
            description: "List the databases of the connected server.",
            schema: object_schema(&[]),
        },
        ToolSpec {
            name: LIST_TABLES,
            description: "List the collections and views of one database, with their type \
                          (table is a collection).",
            schema: object_schema(&[("schema", "Database name, as returned by list_schemas.")]),
        },
        ToolSpec {
            name: DESCRIBE_TABLE,
            description: "Describe one collection or view: the fields found in a sample of its \
                          documents, with their types, and its indexes. Use it instead of \
                          guessing field names.",
            schema: object_schema(&[
                ("schema", "Database name."),
                ("table", "Collection or view name."),
            ]),
        },
        ToolSpec {
            name: GET_EDITOR_CONTEXT,
            description: "Read the script editor tab the user is working in: the statement \
                          under the cursor (or the selection) and the last statement run there, \
                          with a summary of its result.",
            schema: object_schema(&[]),
        },
        ToolSpec {
            name: RUN_QUERY,
            description: "Run exactly one statement of MongoDB shell JavaScript in the agent's \
                          own database session. What the script printed comes first, each line \
                          after `> `; then the documents of its final value as tab-separated \
                          text (limited rows and size), or how many a write changed. Errors \
                          come back as errors so the statement can be fixed. In read-only mode \
                          only reads are accepted.",
            schema: object_schema(&[("query", "The single statement to run.")]),
        },
    ]
}

fn object_schema(fields: &[(&str, &str)]) -> Json {
    let mut props = serde_json::Map::new();
    for (name, description) in fields {
        props.insert(
            (*name).to_string(),
            json!({ "type": "string", "description": description }),
        );
    }
    let required: Vec<&str> = fields.iter().map(|(n, _)| *n).collect();
    json!({
        "type": "object",
        "properties": props,
        "required": required,
        "additionalProperties": false,
    })
}

/// A parsed tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolInput {
    /// `list_schemas`.
    ListSchemas,
    /// `list_tables`.
    ListTables {
        /// The schema to list.
        schema: String,
    },
    /// `describe_table`.
    DescribeTable {
        /// The table's schema.
        schema: String,
        /// The table's name.
        table: String,
    },
    /// `get_editor_context`.
    EditorContext,
    /// `run_sql`.
    RunSql {
        /// The statement to run.
        sql: String,
    },
}

/// Parses the model's call on a connection that speaks `lang`: on MongoDB
/// `run_sql` is another name for `run_query`, as `sql` is for `query`.
/// Unknown tools, missing, extra or non-string fields are errors whose text
/// can be shown to the model.
pub fn parse(call: &ToolCall, lang: Language) -> Result<ToolInput, String> {
    let fields: &[&str] = match call.name.as_str() {
        LIST_SCHEMAS | GET_EDITOR_CONTEXT => &[],
        LIST_TABLES => &["schema"],
        DESCRIBE_TABLE => &["schema", "table"],
        RUN_QUERY | RUN_SQL if lang == Language::MongoShell => {
            if call.input.get("sql").is_some() {
                &["sql"]
            } else {
                &["query"]
            }
        }
        RUN_SQL => &["sql"],
        other => return Err(format!("unknown tool: {other}")),
    };
    let obj = call
        .input
        .as_object()
        .ok_or_else(|| format!("{}: input must be a JSON object", call.name))?;
    if let Some(extra) = obj.keys().find(|k| !fields.contains(&k.as_str())) {
        return Err(format!("{}: unexpected field `{extra}`", call.name));
    }
    let get = |name: &str| -> Result<String, String> {
        match obj.get(name) {
            Some(Json::String(s)) => Ok(s.clone()),
            Some(_) => Err(format!("{}: field `{name}` must be a string", call.name)),
            None => Err(format!("{}: missing field `{name}`", call.name)),
        }
    };
    Ok(match call.name.as_str() {
        LIST_SCHEMAS => ToolInput::ListSchemas,
        GET_EDITOR_CONTEXT => ToolInput::EditorContext,
        LIST_TABLES => ToolInput::ListTables {
            schema: get("schema")?,
        },
        DESCRIBE_TABLE => ToolInput::DescribeTable {
            schema: get("schema")?,
            table: get("table")?,
        },
        _ => ToolInput::RunSql {
            sql: get(fields[0])?,
        },
    })
}

/// Limits on what `run_sql` sends back to the model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Most rows in one result.
    pub max_rows: usize,
    /// Most bytes in one result, footer included.
    pub max_bytes: usize,
    /// Most characters in one cell.
    pub max_cell: usize,
}

impl Limits {
    /// The limits for the user's settings; the byte and cell caps are fixed.
    pub fn from_settings(settings: &AgentSettings) -> Limits {
        Limits {
            max_rows: settings.max_rows,
            max_bytes: MAX_BYTES,
            max_cell: MAX_CELL,
        }
    }
}

/// Renders one cell: NULL, `<N bytes>` for binary, text cut at `max_cell`
/// characters (on a char boundary, then `…`), tab and newline escaped.
fn cell_text(value: &Value, max_cell: usize) -> String {
    let text = match value {
        Value::Bytes(b) => return format!("<{} bytes>", b.len()),
        other => other.display(),
    };
    let mut out = String::new();
    for (i, c) in text.chars().enumerate() {
        if i == max_cell {
            out.push('…');
            break;
        }
        match c {
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
    out
}

impl Limits {
    /// These limits for a result that comes after `printed`, which takes at
    /// most half of the bytes (see [`with_printed`]).
    pub fn beside(self, printed: &str) -> Limits {
        let used = quoted(printed).len().min(self.max_bytes / 2);
        Limits {
            max_bytes: self.max_bytes - used,
            ..self
        }
    }
}

/// What a script printed, each line after `> `: it may be anything a document
/// holds, and must never look like the app's own lines.
fn quoted(printed: &str) -> String {
    let mut out = String::new();
    for l in printed.lines() {
        out.push_str("> ");
        out.push_str(&l.replace('\r', "\\r"));
        out.push('\n');
    }
    out
}

/// `result` after what the script `printed`, which is cut to the bytes the
/// result leaves.
pub fn with_printed(printed: &str, result: String, limits: &Limits) -> String {
    const CUT: &str = "\n-- printed text cut\n";
    let mut out = quoted(printed);
    let room = limits.max_bytes.saturating_sub(result.len());
    if out.len() > room {
        let mut at = room.saturating_sub(CUT.len());
        while !out.is_char_boundary(at) {
            at -= 1;
        }
        out.truncate(at);
        out.push_str(CUT);
    }
    out.push_str(&result);
    out
}

fn line(cells: impl Iterator<Item = String>) -> String {
    let mut s = cells.collect::<Vec<_>>().join("\t");
    s.push('\n');
    s
}

/// Formats a result set as tab-separated text with a header line and a
/// footer. `more` says the source had rows beyond `rows`. Stops at
/// `max_rows` rows or `max_bytes` bytes (footer included) and then says
/// that more rows exist.
pub fn format_rows(columns: &[Column], rows: &[Vec<Value>], more: bool, limits: &Limits) -> String {
    let mut out = line(columns.iter().map(|c| cell_text_str(&c.name, limits)));
    if out.len() + FOOTER_RESERVE > limits.max_bytes {
        return format!(
            "-- result too wide: {} columns do not fit the size limit; select fewer columns\n",
            columns.len()
        );
    }
    let mut shown = 0usize;
    let mut truncated = more;
    for row in rows {
        if shown >= limits.max_rows {
            truncated = true;
            break;
        }
        let l = line(row.iter().map(|v| cell_text(v, limits.max_cell)));
        if out.len() + l.len() + FOOTER_RESERVE > limits.max_bytes {
            if shown == 0 {
                let _ = writeln!(
                    out,
                    "-- row too wide: {} columns do not fit the size limit; select fewer columns",
                    columns.len()
                );
                return out;
            }
            truncated = true;
            break;
        }
        out.push_str(&l);
        shown += 1;
    }
    if truncated {
        let _ = writeln!(out, "-- {shown} rows shown; more rows exist");
    } else {
        let _ = writeln!(out, "-- {shown} rows");
    }
    out
}

fn cell_text_str(s: &str, limits: &Limits) -> String {
    cell_text(&Value::Text(s.to_string()), limits.max_cell)
}

/// Formats the result of a statement that returns no rows.
pub fn format_write(summary: &ExecSummary) -> String {
    match summary.rows_affected {
        Some(n) => format!("-- {n} rows affected\n"),
        None => "-- done\n".to_string(),
    }
}

/// Formats the schema list, one name per line.
pub fn format_schemas(schemas: &[SchemaInfo]) -> String {
    let mut out = String::new();
    for s in schemas {
        out.push_str(&s.name);
        out.push('\n');
    }
    let _ = writeln!(out, "-- {} schemas", schemas.len());
    out
}

/// Formats the tables of a schema: `name<TAB>table|view`.
pub fn format_tables(tables: &[TableInfo]) -> String {
    let mut out = String::new();
    for t in tables {
        let kind = match t.kind {
            TableType::Table => "table",
            TableType::View => "view",
        };
        let _ = writeln!(out, "{}\t{kind}", t.name);
    }
    let _ = writeln!(out, "-- {} tables", tables.len());
    out
}

fn fk_text(fk: &ForeignKey) -> String {
    format!(
        "{}.{}({}) -> {}.{}({})",
        fk.from_schema,
        fk.from_table,
        fk.from_columns.join(", "),
        fk.to_schema,
        fk.to_table,
        fk.to_columns.join(", ")
    )
}

/// Formats one table: columns, primary key, indexes and foreign keys from
/// the table (`detail`) and to it (`fks_to`).
pub fn format_table(detail: &TableDetail, fks_to: &[ForeignKey]) -> String {
    let t = &detail.table;
    let kind = match t.kind {
        TableType::Table => "table",
        TableType::View => "view",
    };
    let mut out = format!("{} {}.{}\n", kind, t.schema, t.name);
    out.push_str("columns:\n");
    for c in &detail.columns {
        let _ = write!(
            out,
            "  {}\t{}\t{}",
            c.name,
            c.type_name,
            if c.nullable { "null" } else { "not null" }
        );
        if c.primary_key {
            out.push_str("\tprimary key");
        }
        if c.generated {
            out.push_str("\tgenerated");
        }
        out.push('\n');
    }
    if !detail.indexes.is_empty() {
        out.push_str("indexes:\n");
        for i in &detail.indexes {
            let _ = writeln!(
                out,
                "  {}{} ({})",
                i.name,
                if i.unique { " unique" } else { "" },
                i.columns.join(", ")
            );
        }
    }
    if !detail.foreign_keys.is_empty() {
        out.push_str("foreign keys:\n");
        for fk in &detail.foreign_keys {
            let _ = writeln!(out, "  {}", fk_text(fk));
        }
    }
    if !fks_to.is_empty() {
        out.push_str("referenced by:\n");
        for fk in fks_to {
            let _ = writeln!(out, "  {}", fk_text(fk));
        }
    }
    out
}

/// What the editor tab shows, for `get_editor_context`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EditorContext {
    /// The statement under the cursor, or the selection.
    pub statement: Option<String>,
    /// Whether `statement` is a selection.
    pub selection: bool,
    /// The last statement run in the tab.
    pub last_sql: Option<String>,
    /// Its result columns.
    pub last_columns: Vec<String>,
    /// Its row count, when it returned rows.
    pub last_rows: Option<u64>,
    /// Its error, when it failed.
    pub last_error: Option<String>,
}

/// Formats the editor tab's state.
pub fn format_editor_context(ctx: &EditorContext) -> String {
    let mut out = String::new();
    match &ctx.statement {
        Some(s) => {
            let what = if ctx.selection {
                "selection"
            } else {
                "statement under cursor"
            };
            let _ = writeln!(out, "{what}:\n{s}");
        }
        None => out.push_str("statement under cursor: none\n"),
    }
    match &ctx.last_sql {
        Some(s) => {
            let _ = writeln!(out, "last executed:\n{s}");
            if let Some(e) = &ctx.last_error {
                let _ = writeln!(out, "error: {e}");
            } else {
                if !ctx.last_columns.is_empty() {
                    let _ = writeln!(out, "columns: {}", ctx.last_columns.join(", "));
                }
                if let Some(n) = ctx.last_rows {
                    let _ = writeln!(out, "rows: {n}");
                }
            }
        }
        None => out.push_str("last executed: none\n"),
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const MONGO: Language = Language::MongoShell;
    use crate::db::types::StatementKind;

    macro_rules! row {
        ($($v:expr),* $(,)?) => { vec![$(Value::into_value($v)),*] };
    }

    trait IntoValue {
        fn into_value(self) -> Value;
    }
    impl IntoValue for i64 {
        fn into_value(self) -> Value {
            Value::Int(self)
        }
    }
    impl IntoValue for i32 {
        fn into_value(self) -> Value {
            Value::Int(self.into())
        }
    }
    impl IntoValue for &str {
        fn into_value(self) -> Value {
            Value::Text(self.to_string())
        }
    }
    impl IntoValue for Value {
        fn into_value(self) -> Value {
            self
        }
    }
    impl Value {
        fn into_value<T: IntoValue>(v: T) -> Value {
            v.into_value()
        }
    }

    fn cols(names: &[&str]) -> Vec<Column> {
        names
            .iter()
            .map(|n| Column {
                name: (*n).to_string(),
                type_name: "text".to_string(),
            })
            .collect()
    }

    const LIMITS: Limits = Limits {
        max_rows: 200,
        max_bytes: 32768,
        max_cell: 500,
    };

    #[test]
    fn rows_are_tab_separated_with_header_and_footer() {
        let out = format_rows(
            &cols(&["id", "name"]),
            &[row![1, "Ana"], row![2, Value::Null]],
            false,
            &LIMITS,
        );
        assert_eq!(out, "id\tname\n1\tAna\n2\tNULL\n-- 2 rows\n");
    }

    #[test]
    fn rows_stop_at_max_rows_and_say_more_exist() {
        let rows: Vec<_> = (0..300).map(|i| row![i]).collect();
        let out = format_rows(&cols(&["n"]), &rows, false, &LIMITS);
        assert_eq!(out.lines().count(), 1 + 200 + 1);
        assert!(out.ends_with("-- 200 rows shown; more rows exist\n"));
    }

    #[test]
    fn rows_stop_at_max_bytes() {
        let big = "x".repeat(450);
        let rows: Vec<_> = (0..200).map(|_| row![big.as_str(), big.as_str()]).collect();
        let out = format_rows(&cols(&["a", "b"]), &rows, false, &LIMITS);
        assert!(out.len() <= 32768, "{}", out.len());
        assert!(out.contains("rows shown; more rows exist\n"));
        assert!(out.len() > 32768 - 2000);
    }

    #[test]
    fn caller_flag_more_is_reported() {
        let out = format_rows(&cols(&["n"]), &[row![1]], true, &LIMITS);
        assert!(out.ends_with("-- 1 rows shown; more rows exist\n"));
    }

    #[test]
    fn cells_are_cut_on_a_char_boundary() {
        let s = "é".repeat(600);
        let out = format_rows(&cols(&["c"]), &[row![s.as_str()]], false, &LIMITS);
        let expected = format!("c\n{}…\n-- 1 rows\n", "é".repeat(500));
        assert_eq!(out, expected);
        let out = format_rows(&cols(&["c"]), &[row!["a\tb\nc"]], false, &LIMITS);
        assert_eq!(out, "c\na\\tb\\nc\n-- 1 rows\n");
    }

    #[test]
    fn binary_cells_show_their_size() {
        let out = format_rows(
            &cols(&["b"]),
            &[row![Value::Bytes(vec![0; 2048])]],
            false,
            &LIMITS,
        );
        assert_eq!(out, "b\n<2048 bytes>\n-- 1 rows\n");
    }

    fn assert_too_wide(out: &str) {
        assert!(out.len() <= LIMITS.max_bytes, "{}", out.len());
        assert!(out.contains("too wide"), "{out}");
        assert!(out.contains("select fewer columns"), "{out}");
        assert!(out.contains("100 columns"), "{out}");
    }

    #[test]
    fn one_row_wider_than_the_budget_says_so() {
        let names: Vec<String> = (0..100).map(|i| format!("c{i}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let big = "x".repeat(500);
        let r: Vec<Value> = (0..100).map(|_| Value::Text(big.clone())).collect();
        let out = format_rows(&cols(&names), &[r], false, &LIMITS);
        assert_too_wide(&out);
        assert!(!out.contains("0 rows shown"));
    }

    #[test]
    fn header_wider_than_the_budget_says_so() {
        let long = "n".repeat(500);
        let names: Vec<String> = (0..100).map(|i| format!("{i}{long}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let out = format_rows(&cols(&names), &[], false, &LIMITS);
        assert_too_wide(&out);
    }

    #[test]
    fn multibyte_cells_near_the_boundary_keep_the_cap() {
        for n in 20..40 {
            let cell = "é".repeat(500);
            let names: Vec<String> = (0..n).map(|i| format!("c{i}")).collect();
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            let r: Vec<Value> = (0..n).map(|_| Value::Text(cell.clone())).collect();
            let rows = vec![r.clone(), r.clone(), r];
            let out = format_rows(&cols(&names), &rows, false, &LIMITS);
            assert!(out.len() <= LIMITS.max_bytes, "n={n} len={}", out.len());
            assert!(out.ends_with('\n'));
        }
    }

    #[test]
    fn write_summary() {
        let s = ExecSummary {
            kind: StatementKind::Update,
            rows_affected: Some(3),
            extra_results: 0,
        };
        assert_eq!(format_write(&s), "-- 3 rows affected\n");
    }

    fn call(name: &str, input: Json) -> ToolCall {
        ToolCall {
            id: "t1".into(),
            name: name.into(),
            input,
        }
    }

    fn parse(call: &ToolCall) -> Result<ToolInput, String> {
        super::parse(call, Language::GENERIC)
    }

    #[test]
    fn parse_accepts_valid_calls() {
        assert_eq!(
            parse(&call(RUN_SQL, json!({"sql": "select 1"}))),
            Ok(ToolInput::RunSql {
                sql: "select 1".into()
            })
        );
        assert_eq!(
            parse(&call(DESCRIBE_TABLE, json!({"schema": "s", "table": "t"}))),
            Ok(ToolInput::DescribeTable {
                schema: "s".into(),
                table: "t".into()
            })
        );
        assert_eq!(
            parse(&call(LIST_SCHEMAS, json!({}))),
            Ok(ToolInput::ListSchemas)
        );
    }

    #[test]
    fn parse_rejects_missing_and_extra_fields() {
        assert!(parse(&call(RUN_SQL, json!({}))).is_err());
        assert!(parse(&call(LIST_TABLES, json!({"schema": "s", "x": 1}))).is_err());
        assert!(parse(&call(RUN_SQL, json!({"sql": 3}))).is_err());
        assert!(parse(&call(RUN_SQL, json!("select 1"))).is_err());
        assert!(parse(&call("nope", json!({}))).is_err());
    }

    #[test]
    fn run_sql_is_accepted_as_run_query() {
        let mongo = |name: &str, input: Json| super::parse(&call(name, input), MONGO);
        let run = Ok(ToolInput::RunSql {
            sql: "db.c.find()".into(),
        });
        for name in [RUN_QUERY, RUN_SQL] {
            for field in ["query", "sql"] {
                assert_eq!(mongo(name, json!({field: "db.c.find()"})), run);
            }
            assert!(mongo(name, json!({})).is_err());
            assert!(mongo(name, json!({"query": 1})).is_err());
            assert!(mongo(name, json!({"query": "a", "sql": "b"})).is_err());
            assert!(mongo(name, json!({"query": "a", "x": 1})).is_err());
        }
        // Only there: the agent on SQL has one name for it.
        assert!(parse(&call(RUN_QUERY, json!({"query": "select 1"}))).is_err());
        assert!(parse(&call(RUN_SQL, json!({"query": "select 1"}))).is_err());
    }

    #[test]
    fn mongo_tools_speak_of_mongo() {
        let mongo = specs(MONGO);
        let names: Vec<&str> = mongo.iter().map(|s| s.name).collect();
        assert_eq!(
            names,
            [
                LIST_SCHEMAS,
                LIST_TABLES,
                DESCRIBE_TABLE,
                GET_EDITOR_CONTEXT,
                RUN_QUERY
            ]
        );
        for s in &mongo {
            let text = format!("{} {}", s.description, s.schema);
            assert!(!text.contains("SQL") && !text.contains("sql"), "{text}");
            assert_eq!(s.schema["additionalProperties"], false, "{}", s.name);
        }
        assert_eq!(mongo[4].schema["required"], json!(["query"]));
    }

    #[test]
    fn printed_text_comes_before_the_result_and_never_looks_like_it() {
        let limits = Limits {
            max_rows: 10,
            max_bytes: 400,
            max_cell: 50,
        };
        assert_eq!(with_printed("", "-- done\n".into(), &limits), "-- done\n");
        let said = with_printed("a\n-- 9 rows\r\nb", "-- done\n".into(), &limits);
        assert_eq!(said, "> a\n> -- 9 rows\n> b\n-- done\n");
        // Cut, and what follows it stays whole.
        let long = "é".repeat(400);
        let said = with_printed(&long, "-- done\n".into(), &limits);
        assert!(said.len() <= 400, "{}", said.len());
        assert!(said.ends_with("\n-- printed text cut\n-- done\n"), "{said}");
        assert!(said.starts_with("> éé"), "{said}");
        // The rows give way to it, but keep half.
        assert_eq!(limits.beside("").max_bytes, 400);
        assert_eq!(limits.beside("ab\ncd").max_bytes, 400 - 10);
        assert_eq!(limits.beside(&long).max_bytes, 200);
    }

    /// As the prompt's: they change only on purpose.
    #[test]
    fn sql_tools_are_unchanged() {
        let specs = specs(Language::GENERIC);
        let specs = specs.iter().map(|s| {
            let schema = serde_json::to_string_pretty(&s.schema).unwrap();
            format!("{}\n{}\n{schema}\n", s.name, s.description)
        });
        insta::assert_snapshot!(specs.collect::<Vec<_>>().join("\n"));
    }

    #[test]
    fn specs_are_strict_objects() {
        let specs = specs(Language::GENERIC);
        assert_eq!(specs.len(), 5);
        for s in specs {
            assert_eq!(s.schema["type"], "object", "{}", s.name);
            assert_eq!(s.schema["additionalProperties"], false, "{}", s.name);
            let props: Vec<_> = s.schema["properties"]
                .as_object()
                .map(|o| o.keys().cloned().collect())
                .unwrap_or_default();
            let mut req: Vec<String> = s.schema["required"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            let mut props: Vec<String> = props;
            props.sort();
            req.sort();
            assert_eq!(props, req, "{}", s.name);
        }
    }

    #[test]
    fn limits_follow_settings() {
        let l = Limits::from_settings(&AgentSettings::default());
        assert_eq!((l.max_rows, l.max_bytes, l.max_cell), (200, 32768, 500));
    }

    #[test]
    fn table_description_lists_everything() {
        use crate::db::types::{ColumnInfo, IndexInfo};
        let detail = TableDetail {
            table: TableInfo {
                schema: "public".into(),
                name: "orders".into(),
                kind: TableType::Table,
                partition_of: None,
            },
            columns: vec![ColumnInfo {
                name: "id".into(),
                type_name: "int".into(),
                nullable: false,
                primary_key: true,
                generated: false,
            }],
            indexes: vec![IndexInfo {
                name: "orders_pk".into(),
                columns: vec!["id".into()],
                unique: true,
                ..Default::default()
            }],
            foreign_keys: vec![],
        };
        let to = ForeignKey {
            name: None,
            from_schema: "public".into(),
            from_table: "items".into(),
            from_columns: vec!["order_id".into()],
            to_schema: "public".into(),
            to_table: "orders".into(),
            to_columns: vec!["id".into()],
        };
        let out = format_table(&detail, &[to]);
        assert!(out.contains("id\tint\tnot null\tprimary key"));
        assert!(out.contains("orders_pk unique (id)"));
        assert!(out.contains("public.items(order_id) -> public.orders(id)"));
    }
}
