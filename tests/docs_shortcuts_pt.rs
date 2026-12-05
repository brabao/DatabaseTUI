//! Keeps the pt-BR shortcut tables in sync with the binding table.

mod common;

use databasetui::i18n::{init, Locale};

#[test]
fn portuguese_shortcut_tables_match_the_bindings() {
    init(Locale::PtBr);
    common::check(include_str!("../docs/pt-BR/reference/shortcuts.md"));
}

#[test]
fn portuguese_remapping_names() {
    init(Locale::PtBr);
    common::check_action_names(
        include_str!("../docs/pt-BR/customization/remapping-keys.md"),
        "## Nomes configuráveis",
    );
}
