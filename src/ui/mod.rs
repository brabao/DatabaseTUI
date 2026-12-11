//! Terminal UI building blocks shared by the screens.

pub mod ai_panel;
pub mod button_bar;
pub mod cmdline;
pub mod completion_popup;
pub mod db_tree;
pub mod files_panel;
pub mod find_bar;
pub mod hit;
pub mod icon_bar;
pub mod icons;
pub mod input_line;
pub mod modal;
pub mod output_panel;
pub mod plan_view;
pub mod result_panel;
pub mod statusbar;
pub mod tabs_bar;
pub mod theme;
pub mod tooltip;
pub mod welcome;
pub mod wide_backend;

pub use theme::Theme;
