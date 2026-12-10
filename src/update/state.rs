//! `update.json` in the data folder: when the last check (of any instance)
//! happened, so opening the TUI often does not ask GitHub every time.

use std::path::Path;
use std::time::Duration;

/// The file's name in the data folder.
pub const FILE: &str = "update.json";

/// When the last check happened, if the file says.
fn last_check(path: &Path) -> Option<jiff::Timestamp> {
    let text = std::fs::read_to_string(path).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    value.get("last_check")?.as_str()?.parse().ok()
}

/// Records now as the time of the last check. A failed write only means
/// the next start checks sooner.
pub fn record_check(path: &Path) {
    let body = serde_json::json!({ "last_check": jiff::Timestamp::now().to_string() });
    let _ = std::fs::write(path, format!("{body}\n"));
}

/// How long the first check of this run waits: at least `first`, and until
/// `gap` has passed since the last check recorded in `path`.
pub fn first_delay(path: &Path, first: Duration, gap: Duration) -> Duration {
    first_delay_at(last_check(path), jiff::Timestamp::now(), first, gap)
}

fn first_delay_at(
    last: Option<jiff::Timestamp>,
    now: jiff::Timestamp,
    first: Duration,
    gap: Duration,
) -> Duration {
    let Some(last) = last else {
        return first;
    };
    let since = now.duration_since(last);
    // A last check in the future (a clock that moved back) counts as old.
    if since.is_negative() {
        return first;
    }
    let since = Duration::try_from(since).unwrap_or(Duration::ZERO);
    gap.saturating_sub(since).max(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST: Duration = Duration::from_secs(5);
    const GAP: Duration = Duration::from_secs(3600);

    #[test]
    fn waits_for_the_gap_since_the_last_check() {
        let now: jiff::Timestamp = "2026-12-10T12:00:00Z".parse().unwrap();
        let at = |s: &str| Some(s.parse().unwrap());
        assert_eq!(first_delay_at(None, now, FIRST, GAP), FIRST);
        // Ten minutes ago: fifty more minutes.
        assert_eq!(
            first_delay_at(at("2026-12-10T11:50:00Z"), now, FIRST, GAP),
            Duration::from_secs(50 * 60)
        );
        // Long ago, or in the future: soon.
        assert_eq!(
            first_delay_at(at("2026-12-09T12:00:00Z"), now, FIRST, GAP),
            FIRST
        );
        assert_eq!(
            first_delay_at(at("2026-12-11T12:00:00Z"), now, FIRST, GAP),
            FIRST
        );
    }

    #[test]
    fn record_then_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        assert_eq!(last_check(&path), None);
        record_check(&path);
        let last = last_check(&path).unwrap();
        assert!(jiff::Timestamp::now().duration_since(last).as_secs() < 60);
        // Just recorded: the next start waits about the whole gap.
        assert!(first_delay(&path, FIRST, GAP) > GAP - Duration::from_secs(60));
        std::fs::write(&path, "garbage").unwrap();
        assert_eq!(first_delay(&path, FIRST, GAP), FIRST);
    }
}
