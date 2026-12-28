//! Web apps: local programs named in `settings.json`'s `webApps` that each
//! get a right-rail icon opening a tab of their own, as Gentle Tower does.
//! The tab runs the program while it exists and shows the page it serves,
//! announced by one `gentle-shell.web-app/v1` line on its stdout. Protocol
//! and example: `docs/integrations.md#web-apps`.

use std::path::PathBuf;

use serde_json::Value;

/// The settings key whose presence turns web apps on.
pub const SETTINGS_KEY: &str = "webApps";
/// The schema of the line a web app prints once it serves.
pub const READY_SCHEMA: &str = "gentle-shell.web-app/v1";
/// The longest title shown (chars).
pub const TITLE_MAX: usize = 80;
/// The prefix of a web app's placement key among the rail tools.
pub const PLACEMENT_PREFIX: &str = "webapp:";

/// One `webApps` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebAppConfig {
    pub id: String,
    /// The tab's label and the rail icon's tooltip.
    pub title: String,
    /// The program and its arguments.
    pub command: Vec<String>,
    pub cwd: Option<PathBuf>,
    /// An absolute path to the rail icon's SVG.
    pub icon: Option<PathBuf>,
}

/// The web apps `webApps` names, in its order. Entries without a valid id,
/// a title or a command, or with a `cwd` that is not an absolute path, and
/// later entries repeating an id, are skipped; an `icon` that is not an
/// absolute path is none.
pub fn configs(value: &Value) -> Vec<WebAppConfig> {
    let Some(entries) = value.as_array() else {
        return Vec::new();
    };
    let mut read: Vec<WebAppConfig> = Vec::new();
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

fn config(entry: &Value) -> Option<WebAppConfig> {
    let id = entry.get("id")?.as_str()?;
    if !crate::extension_panel::valid_id(id) {
        return None;
    }
    let title = entry.get("title")?.as_str()?.trim();
    if title.is_empty() || title.chars().count() > TITLE_MAX {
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
    let path = |key: &str| {
        entry
            .get(key)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(PathBuf::from)
    };
    // A relative folder would depend on where the app was started.
    let cwd = path("cwd");
    if cwd.as_ref().is_some_and(|cwd| !cwd.is_absolute()) {
        return None;
    }
    Some(WebAppConfig {
        id: id.to_string(),
        title: title.to_string(),
        command,
        cwd,
        icon: path("icon").filter(|icon| icon.is_absolute()),
    })
}

/// What one stdout line of a web app says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadyLine {
    /// The page to show.
    Url(String),
    /// A ready line whose URL is not on this machine: never shown.
    Refused(String),
}

/// The ready signal in one stdout line: a `gentle-shell.web-app/v1` record
/// with a `url` (extra keys ignored). Only `http` on `127.0.0.1`,
/// `localhost` or `[::1]` with a port is shown; any other URL is refused.
/// Any other line is not the ready signal.
pub fn ready_line(line: &str) -> Option<ReadyLine> {
    let record: Value = serde_json::from_str(line.trim()).ok()?;
    if record.get("schema")?.as_str()? != READY_SCHEMA {
        return None;
    }
    let url = record.get("url")?.as_str()?.trim();
    if url.is_empty() {
        return None;
    }
    Some(if local_url(url) {
        ReadyLine::Url(url.to_string())
    } else {
        ReadyLine::Refused(url.to_string())
    })
}

/// Whether `url` is `http://<loopback host>:<port>` with an optional path.
fn local_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("http://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let port = ["127.0.0.1:", "localhost:", "[::1]:"]
        .iter()
        .find_map(|host| authority.strip_prefix(host));
    port.is_some_and(|port| {
        !port.is_empty()
            && port.bytes().all(|b| b.is_ascii_digit())
            && port.parse::<u16>().is_ok_and(|p| p > 0)
    })
}

/// The key a web app's rail icon is placed by.
pub fn placement_key(id: &str) -> String {
    format!("{PLACEMENT_PREFIX}{id}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn entry(id: &str) -> Value {
        json!({"id": id, "title": "Mapa de BrosCo", "command": ["brosco-wiki", "serve", "--json"]})
    }

    #[test]
    fn reads_entries_in_order_with_their_fields() {
        let value = json!([
            {"id": "brosco-wiki", "title": " Mapa de BrosCo ", "command": ["/bin/brosco-wiki", "serve"],
             "cwd": "/tmp", "icon": "/tmp/map.svg"},
            {"id": "other", "title": "Other", "command": ["other"]}
        ]);
        assert_eq!(
            configs(&value),
            vec![
                WebAppConfig {
                    id: "brosco-wiki".into(),
                    title: "Mapa de BrosCo".into(),
                    command: vec!["/bin/brosco-wiki".into(), "serve".into()],
                    cwd: Some("/tmp".into()),
                    icon: Some("/tmp/map.svg".into()),
                },
                WebAppConfig {
                    id: "other".into(),
                    title: "Other".into(),
                    command: vec!["other".into()],
                    cwd: None,
                    icon: None,
                },
            ]
        );
    }

    #[test]
    fn skips_invalid_entries_and_keeps_the_rest() {
        let long = "x".repeat(TITLE_MAX + 1);
        let value = json!([
            {"id": "Bad Id", "title": "t", "command": ["a"]},
            {"id": "no-title", "command": ["a"]},
            {"id": "empty-title", "title": "  ", "command": ["a"]},
            {"id": "long-title", "title": long, "command": ["a"]},
            {"id": "no-command", "title": "t"},
            {"id": "empty-command", "title": "t", "command": []},
            {"id": "blank-program", "title": "t", "command": [""]},
            {"id": "number-arg", "title": "t", "command": ["a", 1]},
            {"id": "relative-cwd", "title": "t", "command": ["a"], "cwd": "here"},
            "not an object",
            entry("good")
        ]);
        let ids: Vec<_> = configs(&value).into_iter().map(|c| c.id).collect();
        assert_eq!(ids, vec!["good"]);
    }

    #[test]
    fn a_repeated_id_keeps_the_first() {
        let mut second = entry("same");
        second["title"] = json!("Second");
        let read = configs(&json!([entry("same"), second]));
        assert_eq!(read.len(), 1);
        assert_eq!(read[0].title, "Mapa de BrosCo");
    }

    #[test]
    fn a_relative_icon_is_none_and_not_an_array_is_empty() {
        let mut with_icon = entry("a");
        with_icon["icon"] = json!("icons/map.svg");
        assert_eq!(configs(&json!([with_icon]))[0].icon, None);
        assert!(configs(&json!({"id": "a"})).is_empty());
    }

    #[test]
    fn reads_the_ready_line() {
        let line =
            r#"{"schema":"gentle-shell.web-app/v1","url":"http://127.0.0.1:8123/abc/","extra":1}"#;
        assert_eq!(
            ready_line(line),
            Some(ReadyLine::Url("http://127.0.0.1:8123/abc/".into()))
        );
        for url in [
            "http://localhost:9/",
            "http://[::1]:65535",
            "http://127.0.0.1:80?x=1",
        ] {
            let line = json!({"schema": READY_SCHEMA, "url": url}).to_string();
            assert_eq!(ready_line(&line), Some(ReadyLine::Url(url.into())), "{url}");
        }
    }

    #[test]
    fn refuses_urls_off_this_machine() {
        for url in [
            "https://127.0.0.1:8123/",
            "http://127.0.0.1/",
            "http://127.0.0.1:0/",
            "http://127.0.0.1:99999/",
            "http://127.0.0.1:12ab/",
            "http://127.0.0.1.evil.com:80/",
            "http://localhost.evil.com:80/",
            "http://user@127.0.0.1:80/",
            "http://example.com:80/",
            "file:///etc/passwd",
        ] {
            let line = json!({"schema": READY_SCHEMA, "url": url}).to_string();
            assert_eq!(
                ready_line(&line),
                Some(ReadyLine::Refused(url.into())),
                "{url}"
            );
        }
    }

    #[test]
    fn other_lines_are_not_the_ready_signal() {
        for line in [
            "",
            "starting…",
            "brosco-wiki: http://127.0.0.1:8123/",
            r#"{"schema":"gentle-shell.tower/v1","url":"http://127.0.0.1:1/"}"#,
            r#"{"schema":"gentle-shell.web-app/v1"}"#,
            r#"{"schema":"gentle-shell.web-app/v1","url":" "}"#,
            r#"{"schema":"gentle-shell.web-app/v1","url":1}"#,
        ] {
            assert_eq!(ready_line(line), None, "{line}");
        }
    }

    #[test]
    fn placement_keys_are_prefixed() {
        assert_eq!(placement_key("brosco-wiki"), "webapp:brosco-wiki");
    }
}
