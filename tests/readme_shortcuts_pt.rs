//! Keeps the pt-BR README shortcut tables in sync with the binding table.

mod common;

use databasetui::i18n::{init, Locale};

#[test]
fn portuguese_readme_tables_match_the_bindings() {
    init(Locale::PtBr);
    common::check(include_str!("../docs/README.pt-BR.md"));
}

#[test]
fn readme_action_names() {
    init(Locale::PtBr);
    common::check_action_names(
        include_str!("../docs/README.pt-BR.md"),
        "### Remapear teclas",
    );
}
