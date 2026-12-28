//! Panel providers: long-running programs the app starts from
//! `settings.json`'s `panelProviders` and whose stdout lines are
//! `gentle-shell.panel/v1` panels (`extension_panel::parse_provider_line`).
//! A click on an action goes back on the provider's stdin. Protocol and
//! example: `docs/integrations.md#panel-providers`.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::Value;

/// The settings key whose presence turns providers on.
pub const SETTINGS_KEY: &str = "panelProviders";
/// A longer stdout line is skipped, not read.
pub const LINE_MAX: usize = crate::extension_panel::RECORD_MAX;
/// The longest stderr line kept to show (chars).
pub const STDERR_MAX: usize = 200;

/// The first restart's wait; each next one doubles it, up to
/// [`RESTART_MAX`].
pub const RESTART_FIRST: Duration = Duration::from_secs(1);
pub const RESTART_MAX: Duration = Duration::from_secs(60);
/// This many exits within [`FAIL_WINDOW`] leave a provider failed.
pub const FAIL_EXITS: usize = 5;
pub const FAIL_WINDOW: Duration = Duration::from_secs(60);

/// One `panelProviders` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderConfig {
    pub id: String,
    /// The program and its arguments.
    pub command: Vec<String>,
    pub cwd: Option<PathBuf>,
}

/// The providers `panelProviders` names, in its order. Entries without a
/// valid id or a command, or with a `cwd` that is not an absolute path, and
/// later entries repeating an id, are skipped.
pub fn configs(value: &Value) -> Vec<ProviderConfig> {
    let Some(entries) = value.as_array() else {
        return Vec::new();
    };
    let mut read: Vec<ProviderConfig> = Vec::new();
    for entry in entries {
        let Some(config) = config(entry) else {
            continue;
        };
        if !read.iter().any(|known| known.id == config.id) {
            read.push(config);
        }
    }
    read
}

fn config(entry: &Value) -> Option<ProviderConfig> {
    let id = entry.get("id")?.as_str()?;
    if !crate::extension_panel::valid_id(id) {
        return None;
    }
    let command = entry
        .get("command")?
        .as_array()?
        .iter()
        .map(|arg| arg.as_str().map(str::to_string))
        .collect::<Option<Vec<_>>>()?;
    if command.first().is_none_or(String::is_empty) {
        return None;
    }
    let text = |key: &str| {
        entry
            .get(key)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(PathBuf::from)
    };
    // A relative folder would depend on where the app was started.
    let cwd = text("cwd");
    if cwd.as_ref().is_some_and(|cwd| !cwd.is_absolute()) {
        return None;
    }
    Some(ProviderConfig {
        id: id.to_string(),
        command,
        cwd,
    })
}

/// The line written to a provider's stdin when action `id` is clicked.
pub fn action_message(id: &str) -> String {
    #[derive(Serialize)]
    struct Message<'a> {
        #[serde(rename = "type")]
        kind: &'a str,
        id: &'a str,
    }
    let message = Message { kind: "action", id };
    let mut line = serde_json::to_string(&message).unwrap_or_default();
    line.push('\n');
    line
}

/// A stderr line as a provider's state shows it: without terminal styling,
/// trimmed, at most [`STDERR_MAX`] chars; none when nothing is left.
pub fn stderr_line(raw: &[u8]) -> Option<String> {
    let text = crate::text::plain(&String::from_utf8_lossy(raw));
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    Some(text.chars().take(STDERR_MAX).collect())
}

/// When to start a provider again after it exits: capped exponential
/// backoff, and failed after [`FAIL_EXITS`] exits within [`FAIL_WINDOW`].
#[derive(Debug, Default)]
pub struct Backoff {
    exits: VecDeque<Instant>,
    /// Exits in a row of runs shorter than [`RESTART_MAX`].
    streak: u32,
}

impl Backoff {
    /// The provider exited at `now` after running for `ran`: how long to
    /// wait before starting it again, or none when it stays failed.
    pub fn exited(&mut self, now: Instant, ran: Duration) -> Option<Duration> {
        self.exits
            .retain(|exit| now.saturating_duration_since(*exit) < FAIL_WINDOW);
        self.exits.push_back(now);
        if self.exits.len() >= FAIL_EXITS {
            return None;
        }
        if ran >= RESTART_MAX {
            self.streak = 0;
        }
        let wait = RESTART_FIRST
            .saturating_mul(1 << self.streak.min(16))
            .min(RESTART_MAX);
        self.streak = self.streak.saturating_add(1);
        Some(wait)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn path(p: &str) -> Option<PathBuf> {
        Some(PathBuf::from(p))
    }

    #[cfg(unix)]
    const DIR: &str = "/tmp";
    #[cfg(windows)]
    const DIR: &str = r"C:\runeguard";

    /// S8: the documented entry, with every field.
    #[test]
    fn a_full_entry_is_read() {
        let read = configs(&json!([{
            "id": "runeguard",
            "command": ["runeguard", "panel"],
            "cwd": DIR,
        }]));
        assert_eq!(
            read,
            [ProviderConfig {
                id: "runeguard".into(),
                command: vec!["runeguard".into(), "panel".into()],
                cwd: path(DIR),
            }]
        );
    }

    /// S8: entries keep the config's order; bad ones are skipped, a repeated
    /// id keeps the first.
    #[test]
    fn bad_entries_are_skipped_and_order_is_kept() {
        let read = configs(&json!([
            {"id": "zeta", "command": ["z"]},
            {"id": "Bad", "command": ["x"]},
            {"id": "", "command": ["x"]},
            {"command": ["x"]},
            {"id": "nocmd"},
            {"id": "empty", "command": []},
            {"id": "blank", "command": ["", "x"]},
            {"id": "typed", "command": "runeguard panel"},
            {"id": "mixed", "command": ["x", 3]},
            "alpha",
            {"id": "alpha", "command": ["a"], "cwd": ""},
            {"id": "zeta", "command": ["again"]},
        ]));
        let ids: Vec<_> = read.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["zeta", "alpha"]);
        assert_eq!(read[0].command, ["z"]);
        assert_eq!(read[1].cwd, None);
        for not_a_list in [json!(null), json!({}), json!("x"), json!([])] {
            assert!(configs(&not_a_list).is_empty(), "{not_a_list}");
        }
    }

    /// S9: a click writes exactly `{"type":"action","id":"…"}\n`.
    #[test]
    fn an_action_message_is_one_json_line() {
        assert_eq!(
            action_message("open:hml"),
            "{\"type\":\"action\",\"id\":\"open:hml\"}\n"
        );
        assert_eq!(
            action_message("say \"hi\"\n"),
            "{\"type\":\"action\",\"id\":\"say \\\"hi\\\"\\n\"}\n"
        );
    }

    /// S10: what a failed provider shows from stderr.
    #[test]
    fn stderr_lines_are_plain_and_bounded() {
        assert_eq!(
            stderr_line(b"\x1b[31merror: agent down\x1b[0m\r\n").as_deref(),
            Some("error: agent down")
        );
        assert_eq!(stderr_line(b"  \n"), None);
        let long = stderr_line(&[b'e'; 500]).unwrap();
        assert_eq!(long.chars().count(), STDERR_MAX);
        assert_eq!(stderr_line(b"caf\xe9").as_deref(), Some("caf\u{fffd}"));
    }

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    /// S10: quick exits wait 1, 2, 4, 8 s and the fifth within a minute
    /// leaves it failed.
    #[test]
    fn quick_exits_back_off_then_fail() {
        let start = Instant::now();
        let mut backoff = Backoff::default();
        let mut now = start;
        let mut waits = Vec::new();
        for _ in 0..4 {
            now += secs(1);
            let wait = backoff.exited(now, secs(1)).expect("restarts");
            waits.push(wait);
            now += wait;
        }
        assert_eq!(waits, [secs(1), secs(2), secs(4), secs(8)]);
        assert_eq!(backoff.exited(now + secs(1), secs(1)), None, "failed");
    }

    /// S10: spread-out exits keep restarting and the wait stops at 60 s; a
    /// run of a minute or more starts over at 1 s.
    #[test]
    fn waits_are_capped_and_a_long_run_resets_them() {
        let mut backoff = Backoff::default();
        let mut now = Instant::now();
        let mut waits = Vec::new();
        for _ in 0..9 {
            now += secs(20);
            waits.push(backoff.exited(now, secs(1)).expect("never 5 in 60 s"));
        }
        let expected: Vec<_> = [1, 2, 4, 8, 16, 32, 60, 60, 60].map(secs).into();
        assert_eq!(waits, expected);
        now += secs(120);
        assert_eq!(backoff.exited(now, secs(120)), Some(secs(1)));
        now += secs(20);
        assert_eq!(backoff.exited(now, secs(5)), Some(secs(2)));
    }

    /// S10: exits older than the window don't count toward failing.
    #[test]
    fn the_fail_window_slides() {
        let mut backoff = Backoff::default();
        let start = Instant::now();
        for n in 0..4 {
            assert!(backoff.exited(start + secs(n), secs(1)).is_some());
        }
        // The first exit is a minute old: still four in the window.
        assert!(backoff.exited(start + secs(60), secs(1)).is_some());
        let fifth = start + secs(60) + Duration::from_millis(500);
        assert_eq!(backoff.exited(fifth, secs(1)), None, "five within 60 s");
    }
}

/// Edge cases of the config and the backoff.
#[cfg(test)]
mod probes {
    use super::*;
    use serde_json::json;

    #[cfg(unix)]
    const ABS: &str = "/opt/runeguard";
    #[cfg(windows)]
    const ABS: &str = r"C:\runeguard";

    /// S10: 1, 2, 4, 8 s, then failed on the fifth exit within 60 s.
    #[test]
    fn backoff_then_fail_on_the_fifth_exit() {
        let mut backoff = Backoff::default();
        let start = Instant::now();
        let waits: Vec<_> = (0..4)
            .map(|n| backoff.exited(start + Duration::from_secs(n), Duration::ZERO))
            .collect();
        let expected: Vec<_> = [1, 2, 4, 8].map(|s| Some(Duration::from_secs(s))).into();
        assert_eq!(waits, expected);
        assert_eq!(
            backoff.exited(start + Duration::from_secs(59), Duration::ZERO),
            None
        );
    }

    /// S8: a command is an argv list; one string with spaces stays one
    /// argument, never split by a shell.
    #[test]
    fn a_command_string_stays_one_argument() {
        let read = configs(&json!([{"id": "a", "command": ["sh -c 'x'"]}]));
        assert_eq!(read[0].command, ["sh -c 'x'"]);
    }

    /// S8: a relative `cwd` skips the whole entry, since it would run
    /// somewhere unintended.
    #[test]
    fn relative_paths_are_rejected() {
        let read = configs(&json!([
            {"id": "cwd", "command": ["x"], "cwd": "projects/runeguard"},
            {"id": "dot", "command": ["x"], "cwd": "."},
            {"id": "abs", "command": ["x"], "cwd": ABS},
        ]));
        let ids: Vec<_> = read.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["abs"]);
        assert_eq!(read[0].cwd.as_deref(), Some(std::path::Path::new(ABS)));
    }
}
