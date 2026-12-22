//! The agent's system prompt and the mid-conversation mode messages.
//!
//! The prompt is deterministic for a given context (no time, no counts) so
//! the provider's prompt cache stays valid.

use crate::ai::guard::AgentMode;

/// What the system prompt says about the connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptContext {
    /// Engine name, e.g. `PostgreSQL`.
    pub engine: String,
    /// Server version as reported.
    pub version: String,
    /// The connection's name, as the user knows it.
    pub connection: String,
    /// Current database, when known.
    pub database: Option<String>,
    /// Schemas searched for unqualified names, in order.
    pub search_path: Vec<String>,
    /// Table names, when the list is small enough to embed; `None` makes
    /// the agent use `list_tables`.
    pub tables: Option<Vec<String>>,
}

/// Builds the system prompt. It always describes the initial Read-only
/// mode; later mode changes arrive as [`mode_message`]s.
pub fn system_prompt(cx: &PromptContext) -> String {
    let mut p = String::from(
        "You are a SQL assistant inside a database client. You help the user explore the \
         connected database and answer questions about their data, using the tools provided.\n\n",
    );
    p.push_str("## Connection\n");
    let engine = format!("{} {}", cx.engine, cx.version);
    p.push_str(&format!("Engine: {}\n", engine.trim()));
    match &cx.database {
        Some(db) => p.push_str(&format!("Current database: {db}\n")),
        None => p.push_str("Current database: unknown\n"),
    }
    if !cx.search_path.is_empty() {
        p.push_str(&format!(
            "Schema search path: {}\n",
            cx.search_path.join(", ")
        ));
    }
    match &cx.tables {
        Some(tables) => {
            p.push_str("Tables and views:\n");
            for t in tables {
                p.push_str("- ");
                p.push_str(t);
                p.push('\n');
            }
        }
        None => {
            p.push_str("The list of tables is not included here; call list_tables to see it.\n")
        }
    }
    p.push_str("\n## Mode\n");
    p.push_str(&mode_text(AgentMode::ReadOnly));
    p.push_str(
        "\n\n## Working rules\n\
         - Investigate with small, aggregated queries (COUNT, MIN/MAX, GROUP BY) before \
         pulling rows.\n\
         - Always use LIMIT when selecting rows; results are truncated to a few hundred rows \
         and a few KB anyway.\n\
         - Never invent table or column names: look at the structure with list_schemas, \
         list_tables and describe_table first.\n\
         - Use get_editor_context when the user refers to \"this\" query or result in their \
         editor.\n\
         - Run one statement per run_sql call. If the database returns an error, read it and \
         fix the statement.\n\
         - In your answer, show the final SQL you used.\n\
         - In Free mode, the user alone decides when to commit; never try to commit or roll \
         back.\n\
         - Answer in the language the user writes in.\n",
    );
    p
}

fn mode_text(mode: AgentMode) -> String {
    match mode {
        AgentMode::ReadOnly => "Read-only mode: you may only run queries (SELECT, SHOW, EXPLAIN \
            and similar). Statements that change data or structure are refused and the \
            session itself is read-only."
            .to_string(),
        AgentMode::Free => "Free mode: you may run any statement except transaction control, \
            including ones that change data or structure. Changes stay in the user's \
            transaction; only the user commits or rolls back. Be careful and state what a \
            change will do before running it."
            .to_string(),
    }
}

/// The note shown to the model when the user switches mode mid-conversation.
pub fn mode_message(mode: AgentMode) -> String {
    format!("The user changed the mode. {}", mode_text(mode))
}

/// The system prompt for an ACP agent ([`super::acp`]), which brings its
/// own tools: the same connection facts, its name included (the agent's
/// tools may serve it under that name), and none of the app's tools. Like
/// [`system_prompt`], deterministic for a given context.
pub fn acp_system_prompt(cx: &PromptContext) -> String {
    let mut p = String::from(
        "You are a SQL assistant inside a database client. You help the user explore the \
         connected database and answer questions about their data.\n\n",
    );
    p.push_str("## Connection\n");
    let engine = format!("{} {}", cx.engine, cx.version);
    p.push_str(&format!("Engine: {}\n", engine.trim()));
    p.push_str(&format!("Connection name: {}\n", cx.connection));
    match &cx.database {
        Some(db) => p.push_str(&format!("Current database: {db}\n")),
        None => p.push_str("Current database: unknown\n"),
    }
    if !cx.search_path.is_empty() {
        p.push_str(&format!(
            "Schema search path: {}\n",
            cx.search_path.join(", ")
        ));
    }
    match &cx.tables {
        Some(tables) => {
            p.push_str("Tables and views:\n");
            for t in tables {
                p.push_str("- ");
                p.push_str(t);
                p.push('\n');
            }
        }
        None => p.push_str(
            "The list of tables is not included here; look the structure up with your tools.\n",
        ),
    }
    p.push_str(
        "\n## Working rules\n\
         - You bring your own tools. Look at the structure with them before writing SQL; \
         never invent table or column names. A tool of yours may serve the connection named \
         above (an MCP server of the user's, for instance): address it by that name.\n\
         - Investigate with small, aggregated queries (COUNT, MIN/MAX, GROUP BY) before \
         pulling rows, and always use LIMIT.\n\
         - Run only read-only statements: never change data or structure.\n\
         - Finish every answer with the final SQL in one ```sql block, then a short note on \
         what to look at in the result.\n\
         - Keep answers short, and answer in the language the user writes in.\n",
    );
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cx() -> PromptContext {
        PromptContext {
            engine: "PostgreSQL".into(),
            version: "18.1".into(),
            connection: "shop-prod".into(),
            database: Some("shop".into()),
            search_path: vec!["public".into()],
            tables: None,
        }
    }

    #[test]
    fn prompt_has_connection_mode_and_language_rule() {
        let p = system_prompt(&cx());
        assert!(p.contains("PostgreSQL"));
        assert!(p.contains("18.1"));
        assert!(p.contains("shop"));
        assert!(p.contains("Read-only"));
        assert!(p.contains("language the user writes in"));
        assert!(p.contains("list_tables"));
    }

    #[test]
    fn prompt_lists_tables_when_given() {
        let mut c = cx();
        c.tables = Some(vec!["public.orders".into(), "public.items".into()]);
        let p = system_prompt(&c);
        assert!(p.contains("- public.orders"));
        assert!(p.contains("- public.items"));
    }

    #[test]
    fn prompt_is_deterministic() {
        assert_eq!(system_prompt(&cx()), system_prompt(&cx()));
    }

    #[test]
    fn mode_messages_differ() {
        let free = mode_message(AgentMode::Free);
        let ro = mode_message(AgentMode::ReadOnly);
        assert_ne!(free, ro);
        assert!(free.contains("Free"));
        assert!(ro.contains("Read-only"));
    }

    #[test]
    fn acp_prompt_names_the_connection_and_leaves_the_tools_to_the_agent() {
        let p = acp_system_prompt(&cx());
        assert!(p.contains("Connection name: shop-prod"));
        assert!(p.contains("PostgreSQL 18.1"));
        assert!(p.contains("shop"));
        assert!(p.contains("look the structure up with your tools"));
        assert!(p.contains("read-only"));
        assert!(p.contains("```sql"));
        for own in [
            "list_tables",
            "run_sql",
            "describe_table",
            "get_editor_context",
        ] {
            assert!(!p.contains(own), "{own} is the app's tool, not the agent's");
        }
        assert_eq!(acp_system_prompt(&cx()), acp_system_prompt(&cx()));
    }
}
