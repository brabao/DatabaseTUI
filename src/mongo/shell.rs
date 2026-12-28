//! The commands of the shell that are not JavaScript: `use`, `show dbs`,
//! `show collections` and `it`.

use crate::lang::token::TokenKind;

use super::tokenize;

/// A mongosh helper command, recognised from the text of a statement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellCommand {
    /// `use <name>`: switch the current database.
    Use(String),
    /// `show dbs` or `show databases`.
    ShowDatabases,
    /// `show collections` or `show tables`.
    ShowCollections,
    /// `it`: the next page of the last cursor.
    It,
}

/// Recognises `stmt` as a shell command.
///
/// Comments and trailing `;` are ignored. The name in `use` is the rest of
/// the statement, with one pair of single or double quotes removed; a name
/// with a space outside quotes is not a command (it is JavaScript, and a
/// syntax error).
pub fn parse(stmt: &str) -> Option<ShellCommand> {
    let mut toks: Vec<_> = tokenize(stmt)
        .into_iter()
        .filter(|t| !matches!(t.kind, TokenKind::Whitespace | TokenKind::Comment))
        .collect();
    while toks.last().is_some_and(|t| t.kind == TokenKind::Semicolon) {
        toks.pop();
    }
    let text = |i: usize| &stmt[toks[i].start..toks[i].end];
    let first = toks.first()?;
    if first.kind != TokenKind::Identifier {
        return None;
    }
    match (text(0), toks.len()) {
        ("it", 1) => Some(ShellCommand::It),
        ("show", 2) if toks[1].kind == TokenKind::Identifier => match text(1) {
            "dbs" | "databases" => Some(ShellCommand::ShowDatabases),
            "collections" | "tables" => Some(ShellCommand::ShowCollections),
            _ => None,
        },
        ("use", n) if n >= 2 => parse_use(stmt, &toks[1..]),
        _ => None,
    }
}

fn parse_use(stmt: &str, rest: &[crate::lang::token::Token]) -> Option<ShellCommand> {
    let (first, last) = (rest.first()?, rest.last()?);
    if rest.len() == 1 && first.kind == TokenKind::String {
        let q = &stmt[first.start..first.end];
        let inner = q
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .or_else(|| q.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))?;
        return Some(ShellCommand::Use(inner.to_string()));
    }
    let contiguous = rest.windows(2).all(|w| w[0].end == w[1].start);
    let plain = rest
        .iter()
        .all(|t| !matches!(t.kind, TokenKind::String | TokenKind::Comment));
    let starts_as_name = !matches!(first.kind, TokenKind::Punct | TokenKind::Operator);
    // `use(x)` and `use = 1` are JavaScript: a name follows a space.
    let spaced = stmt[..first.start].ends_with(char::is_whitespace);
    (contiguous && plain && starts_as_name && spaced)
        .then(|| ShellCommand::Use(stmt[first.start..last.end].to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_commands() {
        use ShellCommand::*;
        assert_eq!(parse("use loja"), Some(Use("loja".into())));
        assert_eq!(parse("  use my-db ; "), Some(Use("my-db".into())));
        assert_eq!(parse("use \"a b\""), Some(Use("a b".into())));
        assert_eq!(parse("show dbs"), Some(ShowDatabases));
        assert_eq!(parse("show databases // all"), Some(ShowDatabases));
        assert_eq!(parse("show collections"), Some(ShowCollections));
        assert_eq!(parse("show tables"), Some(ShowCollections));
        assert_eq!(parse("it"), Some(It));
        for js in [
            "use",
            "use(x)",
            "use = 1",
            "use a b",
            "show",
            "show users",
            "db.use",
            "it = 3",
            "// use x",
        ] {
            assert_eq!(parse(js), None, "{js}");
        }
    }
}
