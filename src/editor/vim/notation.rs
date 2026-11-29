//! Vim key notation: `keys("d2w<Esc>")` turns a string into key events (for
//! tests and scripted input) and [`label`] turns one event back into its
//! notation (shown as the pending keys in the status bar).
//!
//! Plain chars stand for themselves (an uppercase letter carries `SHIFT`);
//! `<...>` names a special key: `<Esc> <CR> <BS> <Del> <Tab> <Space> <lt>
//! <Up> <Down> <Left> <Right> <Home> <End> <PageUp> <PageDown> <F1>`…`<F12>`,
//! optionally with modifiers as in `<C-x>`, `<A-x>`, `<C-S-x>` or `<C-CR>`.
//! A `<` that does not start a known name is the `<` char itself.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// The key events written in `s` (see the module docs for the notation).
pub fn keys(s: &str) -> Vec<KeyEvent> {
    let mut out = Vec::new();
    let mut rest = s;
    while let Some(c) = rest.chars().next() {
        if c == '<' {
            if let Some(end) = rest.find('>') {
                if let Some(k) = parse_special(&rest[1..end]) {
                    out.push(k);
                    rest = &rest[end + 1..];
                    continue;
                }
            }
        }
        out.push(char_key(c, KeyModifiers::NONE));
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// A char key: uppercase letters carry `SHIFT`, as terminals report them.
fn char_key(c: char, mods: KeyModifiers) -> KeyEvent {
    let mods = if c.is_uppercase() {
        mods | KeyModifiers::SHIFT
    } else {
        mods
    };
    KeyEvent::new(KeyCode::Char(c), mods)
}

/// The key named inside `<...>`, with its modifier prefixes.
fn parse_special(name: &str) -> Option<KeyEvent> {
    let mut mods = KeyModifiers::NONE;
    let mut rest = name;
    loop {
        let mut chars = rest.chars();
        let (Some(m), Some('-'), Some(_)) = (chars.next(), chars.next(), chars.next()) else {
            break;
        };
        mods |= match m.to_ascii_uppercase() {
            'C' => KeyModifiers::CONTROL,
            'A' | 'M' => KeyModifiers::ALT,
            'S' => KeyModifiers::SHIFT,
            _ => return None,
        };
        rest = &rest[2..];
    }
    let mut chars = rest.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        // A single char after modifiers: `<C-v>`, `<C-S-x>` (shifted letter).
        if mods.is_empty() {
            return None;
        }
        let c = if mods.contains(KeyModifiers::SHIFT) {
            c.to_uppercase().next().unwrap_or(c)
        } else {
            c
        };
        return Some(char_key(c, mods));
    }
    let code = match rest.to_ascii_lowercase().as_str() {
        "esc" => KeyCode::Esc,
        "cr" | "enter" | "return" => KeyCode::Enter,
        "bs" => KeyCode::Backspace,
        "del" => KeyCode::Delete,
        "tab" if mods.contains(KeyModifiers::SHIFT) => KeyCode::BackTab,
        "tab" => KeyCode::Tab,
        "space" => KeyCode::Char(' '),
        "lt" => KeyCode::Char('<'),
        "up" => KeyCode::Up,
        "down" => KeyCode::Down,
        "left" => KeyCode::Left,
        "right" => KeyCode::Right,
        "home" => KeyCode::Home,
        "end" => KeyCode::End,
        "pageup" => KeyCode::PageUp,
        "pagedown" => KeyCode::PageDown,
        f if f.starts_with('f') => match f[1..].parse::<u8>() {
            Ok(n) if (1..=12).contains(&n) => KeyCode::F(n),
            _ => return None,
        },
        _ => return None,
    };
    Some(KeyEvent::new(code, mods))
}

/// The vim notation of `k`: the inverse of [`keys`] (`d`, `A`, `<Esc>`,
/// `<C-v>`, `<Space>`, `<lt>`).
pub fn label(k: &KeyEvent) -> String {
    let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
    let alt = k.modifiers.contains(KeyModifiers::ALT);
    let shift = k.modifiers.contains(KeyModifiers::SHIFT);
    let mut prefix = String::new();
    if ctrl {
        prefix.push_str("C-");
    }
    if alt {
        prefix.push_str("A-");
    }
    let name = match k.code {
        KeyCode::Char(c) if ctrl || alt => {
            // A shifted letter under a modifier reads `<C-S-x>`.
            if shift && c.is_alphabetic() {
                prefix.push_str("S-");
                return format!("<{prefix}{}>", c.to_lowercase());
            }
            return format!("<{prefix}{c}>");
        }
        KeyCode::Char(' ') => "Space".to_string(),
        KeyCode::Char('<') => "lt".to_string(),
        KeyCode::Char(c) => return c.to_string(),
        KeyCode::Esc => "Esc".into(),
        KeyCode::Enter => "CR".into(),
        KeyCode::Backspace => "BS".into(),
        KeyCode::Delete => "Del".into(),
        KeyCode::Tab => "Tab".into(),
        KeyCode::BackTab => {
            prefix.push_str("S-");
            "Tab".into()
        }
        KeyCode::Up => "Up".into(),
        KeyCode::Down => "Down".into(),
        KeyCode::Left => "Left".into(),
        KeyCode::Right => "Right".into(),
        KeyCode::Home => "Home".into(),
        KeyCode::End => "End".into(),
        KeyCode::PageUp => "PageUp".into(),
        KeyCode::PageDown => "PageDown".into(),
        KeyCode::F(n) => format!("F{n}"),
        other => format!("{other:?}"),
    };
    if shift && !matches!(k.code, KeyCode::BackTab | KeyCode::Char(_)) {
        prefix.push_str("S-");
    }
    format!("<{prefix}{name}>")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(code: KeyCode, mods: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, mods)
    }

    #[test]
    fn parses_and_labels() {
        let n = KeyModifiers::NONE;
        let ctrl = KeyModifiers::CONTROL;
        assert_eq!(
            keys("d2w<Esc>"),
            vec![
                ev(KeyCode::Char('d'), n),
                ev(KeyCode::Char('2'), n),
                ev(KeyCode::Char('w'), n),
                ev(KeyCode::Esc, n),
            ]
        );
        assert_eq!(keys("<C-v>"), vec![ev(KeyCode::Char('v'), ctrl)]);
        assert_eq!(keys("A"), vec![ev(KeyCode::Char('A'), KeyModifiers::SHIFT)]);
        assert_eq!(keys("<lt>"), vec![ev(KeyCode::Char('<'), n)]);

        let cases = [
            ("d", ev(KeyCode::Char('d'), n)),
            ("2", ev(KeyCode::Char('2'), n)),
            ("A", ev(KeyCode::Char('A'), KeyModifiers::SHIFT)),
            ("<Esc>", ev(KeyCode::Esc, n)),
            ("<CR>", ev(KeyCode::Enter, n)),
            ("<BS>", ev(KeyCode::Backspace, n)),
            ("<Del>", ev(KeyCode::Delete, n)),
            ("<Tab>", ev(KeyCode::Tab, n)),
            ("<Space>", ev(KeyCode::Char(' '), n)),
            ("<lt>", ev(KeyCode::Char('<'), n)),
            ("<Up>", ev(KeyCode::Up, n)),
            ("<Down>", ev(KeyCode::Down, n)),
            ("<Left>", ev(KeyCode::Left, n)),
            ("<Right>", ev(KeyCode::Right, n)),
            ("<Home>", ev(KeyCode::Home, n)),
            ("<End>", ev(KeyCode::End, n)),
            ("<PageUp>", ev(KeyCode::PageUp, n)),
            ("<PageDown>", ev(KeyCode::PageDown, n)),
            ("<F1>", ev(KeyCode::F(1), n)),
            ("<F12>", ev(KeyCode::F(12), n)),
            ("<C-v>", ev(KeyCode::Char('v'), ctrl)),
            ("<A-x>", ev(KeyCode::Char('x'), KeyModifiers::ALT)),
            (
                "<C-S-x>",
                ev(KeyCode::Char('X'), ctrl | KeyModifiers::SHIFT),
            ),
            ("<C-CR>", ev(KeyCode::Enter, ctrl)),
            ("<C-PageUp>", ev(KeyCode::PageUp, ctrl)),
            ("<S-Tab>", ev(KeyCode::BackTab, KeyModifiers::SHIFT)),
        ];
        for (text, k) in cases {
            assert_eq!(keys(text), vec![k], "{text}");
            assert_eq!(label(&k), text, "{k:?}");
        }
    }

    #[test]
    fn unknown_names_are_literal() {
        let n = KeyModifiers::NONE;
        let lit = |s: &str| -> Vec<KeyEvent> { s.chars().map(|c| char_key(c, n)).collect() };
        assert_eq!(keys("<"), lit("<"));
        assert_eq!(keys("<x"), lit("<x"));
        assert_eq!(keys("<foo>"), lit("<foo>"));
        assert_eq!(keys("<F13>"), lit("<F13>"));
        assert_eq!(keys("<>"), lit("<>"));
        assert_eq!(keys("a<b>c"), lit("a<b>c"));
        assert_eq!(keys("ação"), lit("ação"));
    }
}
