//! Keeps the English README shortcut tables in sync with the binding table.

mod common;

#[test]
fn english_readme_tables_match_the_bindings() {
    // The locale is process-wide and defaults to English.
    common::check(include_str!("../README.md"));
}

#[test]
fn readme_action_names() {
    common::check_action_names(include_str!("../README.md"), "### Remapping keys");
}
