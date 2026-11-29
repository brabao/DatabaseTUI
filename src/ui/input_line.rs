//! The one-line text input of a panel (the Output search; the tree filters
//! and the grid search use it too): typed while being edited, kept as the
//! panel's filter afterwards.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// What a key did to a [`LineInput`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputOutcome {
    /// The text changed (or a key the input owns did nothing).
    Edited,
    /// `Enter`: editing ended, the text is kept.
    Submitted,
    /// `Esc`: editing ended and the text was cleared.
    Cancelled,
    /// Not an input key (or the input is not being edited).
    NotHandled,
}

/// A panel's one-line input.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LineInput {
    /// Text typed so far.
    pub text: String,
    /// Whether the input is being edited (keys go to it first).
    pub editing: bool,
}

impl LineInput {
    /// Feeds `k` to the input while it is being edited: characters typed
    /// without `Ctrl`/`Alt`, or with both (AltGr arrives as `Ctrl+Alt`),
    /// `Backspace`, `Enter` (stop editing, keep the text) and `Esc` (stop
    /// editing, clear the text). Anything else is left to the caller.
    pub fn key(&mut self, k: &KeyEvent) -> InputOutcome {
        if !self.editing {
            return InputOutcome::NotHandled;
        }
        let both = KeyModifiers::CONTROL | KeyModifiers::ALT;
        let chord = k.modifiers & both;
        match k.code {
            KeyCode::Char(c) if chord.is_empty() || chord == both => {
                self.text.push(c);
                InputOutcome::Edited
            }
            KeyCode::Backspace => {
                self.text.pop();
                InputOutcome::Edited
            }
            KeyCode::Enter => {
                self.editing = false;
                InputOutcome::Submitted
            }
            KeyCode::Esc => {
                self.editing = false;
                self.text.clear();
                InputOutcome::Cancelled
            }
            _ => InputOutcome::NotHandled,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(code: KeyCode, mods: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, mods)
    }

    #[test]
    fn altgr_and_editing_keys() {
        let n = KeyModifiers::NONE;
        let mut l = LineInput {
            text: String::new(),
            editing: true,
        };
        let altgr = KeyModifiers::CONTROL | KeyModifiers::ALT;
        assert_eq!(l.key(&ev(KeyCode::Char('@'), altgr)), InputOutcome::Edited);
        assert_eq!(l.text, "@");
        assert_eq!(
            l.key(&ev(KeyCode::Char('a'), KeyModifiers::CONTROL)),
            InputOutcome::NotHandled
        );
        assert_eq!(
            l.key(&ev(KeyCode::Char('a'), KeyModifiers::ALT)),
            InputOutcome::NotHandled
        );
        assert_eq!(
            l.key(&ev(KeyCode::Char('B'), KeyModifiers::SHIFT)),
            InputOutcome::Edited
        );
        assert_eq!(l.text, "@B");
        assert_eq!(l.key(&ev(KeyCode::Backspace, n)), InputOutcome::Edited);
        assert_eq!(l.text, "@");
        assert_eq!(l.key(&ev(KeyCode::F(5), n)), InputOutcome::NotHandled);
        assert_eq!(l.key(&ev(KeyCode::Enter, n)), InputOutcome::Submitted);
        assert!(!l.editing);
        assert_eq!(l.text, "@");
        // Not editing: nothing is taken.
        assert_eq!(l.key(&ev(KeyCode::Char('x'), n)), InputOutcome::NotHandled);
        l.editing = true;
        assert_eq!(l.key(&ev(KeyCode::Esc, n)), InputOutcome::Cancelled);
        assert!(!l.editing && l.text.is_empty());
    }
}
