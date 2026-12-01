//! Lexing and value parsing for `ssh_config`, as OpenSSH does it.

use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use super::{ConfigFiles, JumpSpec};

/// Splits a line into its keyword and the raw rest. Trailing white space
/// (including the `\r` of CRLF files) is dropped; the keyword ends at white
/// space or `=`, and one `=` with white space around it separates it from
/// the value. `None` for blank lines and comments.
pub(super) fn split_line(line: &str) -> Option<(&str, &str)> {
    let line = line.trim_matches(|c: char| c.is_ascii_whitespace());
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let end = line
        .find(|c: char| c.is_ascii_whitespace() || c == '=')
        .unwrap_or(line.len());
    let (keyword, rest) = line.split_at(end);
    let rest = rest.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let rest = rest.strip_prefix('=').unwrap_or(rest);
    let rest = rest.trim_start_matches(|c: char| c.is_ascii_whitespace());
    Some((keyword, rest))
}

/// Splits a value into arguments like OpenSSH's `argv_split`: white space
/// separates them, `"` and `'` quote (also in the middle of one), `\`
/// escapes a quote, a backslash or (outside quotes) a space, and a `#` at
/// the start of an argument starts a comment. `None` for an unterminated
/// quote.
pub(super) fn split_args(s: &str) -> Option<Vec<String>> {
    let is_space = |c: char| c == ' ' || c == '\t' || c == '\r';
    let mut args = Vec::new();
    let mut chars = s.chars().peekable();
    loop {
        while chars.next_if(|c| is_space(*c)).is_some() {}
        match chars.peek() {
            None | Some('#') => return Some(args),
            Some(_) => {}
        }
        let mut arg = String::new();
        let mut quote: Option<char> = None;
        while let Some(c) = chars.next() {
            match c {
                '\\' => match chars.peek() {
                    Some(&n)
                        if n == '\'' || n == '"' || n == '\\' || (quote.is_none() && n == ' ') =>
                    {
                        arg.push(n);
                        chars.next();
                    }
                    _ => arg.push(c),
                },
                c if quote.is_none() && is_space(c) => break,
                '"' | '\'' if quote.is_none() => quote = Some(c),
                c if quote == Some(c) => quote = None,
                c => arg.push(c),
            }
        }
        if quote.is_some() {
            return None;
        }
        args.push(arg);
    }
}

/// OpenSSH's `match_pattern`: `*` is any run of characters, `?` one.
pub(super) fn wildmatch(s: &str, pattern: &str) -> bool {
    let s: Vec<char> = s.chars().collect();
    let p: Vec<char> = pattern.chars().collect();
    let (mut si, mut pi) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while si < s.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == s[si]) {
            si += 1;
            pi += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some((pi, si));
            pi += 1;
        } else if let Some((sp, ss)) = star {
            pi = sp + 1;
            si = ss + 1;
            star = Some((sp, ss + 1));
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|c| *c == '*')
}

/// A `Host` line: some pattern matches and no `!pattern` does (case
/// ignored).
pub(super) fn host_matches(host: &str, patterns: &[String]) -> bool {
    let host = host.to_lowercase();
    let mut matched = false;
    for pattern in patterns {
        let (negated, pattern) = match pattern.strip_prefix('!') {
            Some(p) => (true, p),
            None => (false, pattern.as_str()),
        };
        if wildmatch(&host, &pattern.to_lowercase()) {
            if negated {
                return false;
            }
            matched = true;
        }
    }
    matched
}

/// OpenSSH's `match_pattern_list`: a comma-separated list where some
/// pattern matches and no `!pattern` does.
pub(super) fn pattern_list_matches(s: &str, list: &str, ignore_case: bool) -> bool {
    let patterns: Vec<String> = list.split(',').map(str::to_string).collect();
    if ignore_case {
        host_matches(s, &patterns)
    } else {
        let mut matched = false;
        for pattern in &patterns {
            let (negated, pattern) = match pattern.strip_prefix('!') {
                Some(p) => (true, p),
                None => (false, pattern.as_str()),
            };
            if wildmatch(s, pattern) {
                if negated {
                    return false;
                }
                matched = true;
            }
        }
        matched
    }
}

/// A yes/no flag (`yes`, `true`, `no`, `false`).
pub(super) fn flag(s: &str) -> Option<bool> {
    match s.to_ascii_lowercase().as_str() {
        "yes" | "true" => Some(true),
        "no" | "false" => Some(false),
        _ => None,
    }
}

/// A TCP port, 1-65535.
pub(super) fn port(s: &str) -> Option<u16> {
    s.parse::<u16>().ok().filter(|p| *p != 0)
}

/// OpenSSH's `convtime`: `90`, `1m30s`, `2h`; units `s`, `m`, `h`, `d`,
/// `w`, seconds without one.
pub(super) fn duration(s: &str) -> Option<Duration> {
    if s.is_empty() {
        return None;
    }
    let mut total: u64 = 0;
    let mut rest = s;
    while !rest.is_empty() {
        let digits = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        if digits == 0 {
            return None;
        }
        let n: u64 = rest[..digits].parse().ok()?;
        rest = &rest[digits..];
        let unit = match rest.chars().next() {
            None => 1,
            Some(c) => {
                rest = &rest[c.len_utf8()..];
                match c.to_ascii_lowercase() {
                    's' => 1,
                    'm' => 60,
                    'h' => 3600,
                    'd' => 86_400,
                    'w' => 604_800,
                    _ => return None,
                }
            }
        };
        total = total.checked_add(n.checked_mul(unit)?)?;
    }
    Some(Duration::from_secs(total))
}

/// Splits `host[:port]` or `[host][:port]` (IPv6 in brackets).
fn host_port(s: &str) -> Option<(&str, Option<&str>)> {
    if let Some(rest) = s.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        match after {
            "" => Some((host, None)),
            _ => Some((host, Some(after.strip_prefix(':')?))),
        }
    } else {
        match s.split_once(':') {
            Some((host, port)) => Some((host, Some(port))),
            None => Some((s, None)),
        }
    }
}

/// A `ProxyJump` list: `[user@]host[:port]` or
/// `ssh://[user@]host[:port]`, separated by commas.
pub(super) fn jump_list(s: &str) -> Option<Vec<JumpSpec>> {
    s.split(',')
        .map(|item| {
            let item = item.strip_prefix("ssh://").unwrap_or(item);
            let (user, rest) = match item.rsplit_once('@') {
                Some((user, rest)) if !user.is_empty() => (Some(user.to_string()), rest),
                Some(_) => return None,
                None => (None, item),
            };
            let (host, port_text) = host_port(rest)?;
            if host.is_empty() || host.contains(['/', ' ']) {
                return None;
            }
            let port = match port_text {
                Some(p) => Some(port(p)?),
                None => None,
            };
            Some(JumpSpec {
                user,
                host: host.to_string(),
                port,
            })
        })
        .collect()
}

/// The destination of `LocalForward listen target`; `Ok(None)` for Unix
/// socket forms, `Err(())` when malformed.
pub(super) fn local_forward(args: &[String]) -> Result<Option<(String, u16)>, ()> {
    let [listen, target] = args else {
        return Err(());
    };
    if listen.contains('/') || target.contains('/') {
        return Ok(None);
    }
    let (host, Some(p)) = host_port(target).ok_or(())? else {
        return Err(());
    };
    let p = port(p).ok_or(())?;
    if host.is_empty() {
        return Err(());
    }
    Ok(Some((host.to_string(), p)))
}

/// Expands an `Include` glob (`*`, `?` in any component) in lexical order.
/// A name starting with `.` only matches a pattern starting with `.`. A
/// path without wildcards is returned as is (a missing file reads as
/// empty).
pub(super) fn glob(files: &dyn ConfigFiles, pattern: &Path) -> Vec<PathBuf> {
    let has_wild = |s: &str| s.contains(['*', '?']);
    if !pattern.to_str().is_some_and(has_wild) {
        return vec![pattern.to_path_buf()];
    }
    let mut found = vec![PathBuf::new()];
    for component in pattern.components() {
        let part = component.as_os_str().to_str().unwrap_or_default();
        let wild = matches!(component, Component::Normal(_)) && has_wild(part);
        if !wild {
            for p in &mut found {
                p.push(component);
            }
            continue;
        }
        let mut next = Vec::new();
        for dir in &found {
            let mut names = files.list_dir(dir);
            names.sort();
            for name in names {
                if name.starts_with('.') && !part.starts_with('.') {
                    continue;
                }
                if wildmatch(&name, part) {
                    next.push(dir.join(name));
                }
            }
        }
        found = next;
    }
    found.sort();
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(s: &str) -> Vec<String> {
        split_args(s).unwrap()
    }

    #[test]
    fn lines_and_args() {
        assert_eq!(split_line("  Port 22\r"), Some(("Port", "22")));
        assert_eq!(split_line("Port=22"), Some(("Port", "22")));
        assert_eq!(split_line("Port = 22"), Some(("Port", "22")));
        assert_eq!(split_line("Port\t22"), Some(("Port", "22")));
        assert_eq!(split_line("  # x"), None);
        assert_eq!(split_line(" \t\r"), None);
        assert_eq!(args(r#"a "b c" d"#), ["a", "b c", "d"]);
        assert_eq!(args(r#"a"b c"d 'e'"#), ["ab cd", "e"]);
        assert_eq!(args(r#"a\ b \"c"#), ["a b", "\"c"]);
        assert_eq!(args("a #comment"), ["a"]);
        assert_eq!(args("a#b"), ["a#b"]);
        assert_eq!(args(r#""""#), [""]);
        assert_eq!(split_args("\"open"), None);
    }

    #[test]
    fn patterns() {
        assert!(wildmatch("db.prod", "*.prod"));
        assert!(wildmatch("db1", "db?"));
        assert!(!wildmatch("db12", "db?"));
        assert!(wildmatch("", "*"));
        assert!(wildmatch("abcabd", "*ab?"));
        assert!(!wildmatch("x", ""));
        assert!(pattern_list_matches("u", "a,u", false));
        assert!(!pattern_list_matches("U", "u", false));
        assert!(!pattern_list_matches("u", "*,!u", false));
    }

    #[test]
    fn values() {
        assert_eq!(duration("90"), Some(Duration::from_secs(90)));
        assert_eq!(duration("1h1M1s"), Some(Duration::from_secs(3661)));
        assert_eq!(duration("1q"), None);
        assert_eq!(duration("m"), None);
        assert_eq!(duration(""), None);
        assert_eq!(port("0"), None);
        assert_eq!(port("65535"), Some(65535));
        assert_eq!(jump_list("a,"), None);
        assert_eq!(jump_list("@a"), None);
        assert_eq!(jump_list("a:"), None);
    }
}
