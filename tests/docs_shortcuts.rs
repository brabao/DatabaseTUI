//! Keeps the English shortcut tables in sync with the binding table.

mod common;

#[test]
fn english_shortcut_tables_match_the_bindings() {
    // The locale is process-wide and defaults to English.
    common::check(include_str!("../docs/en/reference/shortcuts.md"));
}

#[test]
fn english_remapping_names() {
    common::check_action_names(
        include_str!("../docs/en/customization/remapping-keys.md"),
        "## Configurable names",
    );
}
