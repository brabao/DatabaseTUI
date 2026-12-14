//! Helpers for the screen tests: the run time normaliser and the English
//! child run that the snapshot tests share.

use databasetui::i18n::{self, Locale};

/// Blanks the run time in the status bar's summary (` · 3 ms `), which
/// varies per run: blanks take the time's place, so the row is the same
/// whatever the time (always in ms, any number of digits).
pub fn without_timing(screen: &str) -> String {
    screen
        .lines()
        .map(|line| match line.find(" · ").zip(line.find(" ms ")) {
            Some((a, b))
                if a < b && line[a + " · ".len()..b].chars().all(|c| c.is_ascii_digit()) =>
            {
                let pad = line[a..b + " ms".len()].chars().count();
                let rest = &line[b + " ms ".len()..];
                format!("{} {}{}", &line[..a], " ".repeat(pad), rest)
            }
            _ => line.to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Fixes the process-wide locale (call it before the first app): English
/// when the environment variable `var` is set (the child run that takes a
/// test's English snapshot), pt-BR otherwise. Returns whether it is English.
pub fn english_run(var: &str) -> bool {
    let english = std::env::var_os(var).is_some();
    i18n::init(if english { Locale::En } else { Locale::PtBr });
    english
}

/// Runs test `test` again in a child process with `var=1`, in English (spec
/// §10 asks for both languages), and fails showing the child's output.
pub fn rerun_in_english(var: &str, test: &str) {
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env(var, "1")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "the English run failed:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
