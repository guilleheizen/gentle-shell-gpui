//! `gentle-shell.panel/v1`: a panel a Pi extension docks in the right
//! sidebar, declared through the widget channel as
//! `setWidget("gentle-shell.panel:<id>", [json])`. Schema and example:
//! `docs/integrations.md#extension-panels`.

use serde::Deserialize;

pub const SCHEMA: &str = "gentle-shell.panel/v1";
/// Every widget key with this prefix is a panel, never a composer chip.
pub const KEY_PREFIX: &str = "gentle-shell.panel:";

/// The longest panel title, section title, label or action label (chars).
pub const LABEL_MAX: usize = 80;
/// The longest item detail (chars).
pub const DETAIL_MAX: usize = 200;
pub const SECTIONS_MAX: usize = 20;
pub const ITEMS_MAX: usize = 100;
pub const ACTIONS_MAX: usize = 4;
/// The longest action id a panel provider may name (chars).
pub const ID_MAX: usize = 200;
/// A larger record is not read at all.
pub const RECORD_MAX: usize = 1 << 20;
/// The longest page URL (chars); a longer one is refused.
pub const URL_MAX: usize = 2048;
/// The variable the app sets for every panel provider it starts, saying it
/// shows `kind: "page"` panels in a web view no agent and no other page can
/// reach ([`PAGE_ENV_VALUE`]).
pub const PAGE_ENV: &str = "GENTLE_SHELL_PANEL_PAGE";
pub const PAGE_ENV_VALUE: &str = "isolated";

/// A panel to dock: item cards (`kind: "items"`, the default) or a local
/// page (`kind: "page"`).
#[derive(Debug, Clone, PartialEq)]
pub struct Panel {
    pub title: String,
    /// A line under the title (at most [`DETAIL_MAX`] chars).
    pub description: Option<String>,
    /// A bundled icon's name (`lock`, `key-round`…), as the extension sent it.
    pub icon: Option<String>,
    /// A page asks to be seen (`"attention": true`): a prompt waits in it.
    /// Always false for items.
    pub attention: bool,
    pub body: Body,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Body {
    Items(Vec<Section>),
    /// A page the panel shows in a web view: `url` when it is an `http`
    /// page on this computer ([`page_url`]), none when it was refused (the
    /// panel says so instead of loading anything).
    Page {
        url: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Section {
    pub title: Option<String>,
    pub items: Vec<Item>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub label: String,
    pub detail: Option<String>,
    pub tone: Tone,
    pub actions: Vec<Action>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Tone {
    #[default]
    Normal,
    Muted,
    Success,
    Warning,
    Danger,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Action {
    pub label: String,
    /// What an agent-declared panel's button runs: a `/command` the
    /// session's backend registered.
    pub command: Option<String>,
    /// What a provider panel's button sends back to its provider. An action
    /// has one or both; the panel's origin decides which one it uses.
    pub id: Option<String>,
}

/// Whether `key` names a panel (valid or not): such a widget is never a chip.
pub fn is_panel_key(key: &str) -> bool {
    key.starts_with(KEY_PREFIX)
}

/// The panel id in `key`, when it is a valid one ([`valid_id`]).
pub fn panel_id(key: &str) -> Option<&str> {
    let id = key.strip_prefix(KEY_PREFIX)?;
    valid_id(id).then_some(id)
}

/// Whether `id` names a panel or a panel provider:
/// `[a-z0-9][a-z0-9._-]{0,63}`.
pub fn valid_id(id: &str) -> bool {
    let mut chars = id.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    id.len() <= 64
        && (first.is_ascii_lowercase() || first.is_ascii_digit())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "._-".contains(c))
}

/// The panel a widget's lines declare: one JSON record of this schema. An
/// unknown `kind`, bad JSON, a missing title, a page without a `url` string
/// or a wrong type is none. Text past its bound is cut, and sections, items
/// and actions past theirs are dropped. A page's URL that isn't a
/// [`page_url`] is still a panel, with no page to load.
pub fn parse(lines: &[String]) -> Option<Panel> {
    let [line] = lines else {
        return None;
    };
    record(line, false)
}

/// A provider's stdout line as a panel (`docs/integrations.md#panel-providers`):
/// a record of this schema with `"type": "panel"`. Anything else, or a line
/// over [`RECORD_MAX`], is none.
pub fn parse_provider_line(line: &str) -> Option<Panel> {
    record(line.strip_suffix('\r').unwrap_or(line), true)
}

/// One record as [`parse`] reads it; a provider's also says `type: panel`.
fn record(line: &str, provider: bool) -> Option<Panel> {
    if line.len() > RECORD_MAX {
        return None;
    }
    let raw: RawPanel = serde_json::from_str(line).ok()?;
    if provider && raw.record.as_deref() != Some("panel") {
        return None;
    }
    if raw.schema != SCHEMA {
        return None;
    }
    let title = clip(&raw.title, LABEL_MAX).filter(|title| !title.is_empty())?;
    let description = raw.description.and_then(|d| clip(&d, DETAIL_MAX));
    let icon = raw.icon.filter(|icon| !icon.is_empty());
    match raw.kind.as_deref() {
        None | Some("items") => {}
        Some("page") => {
            return Some(Panel {
                title,
                description,
                icon,
                attention: raw.attention.unwrap_or(false),
                body: Body::Page {
                    url: page_url(&raw.url?),
                },
            });
        }
        Some(_) => return None,
    }
    let mut sections = Vec::new();
    for section in raw.sections?.into_iter().take(SECTIONS_MAX) {
        let mut items = Vec::new();
        for item in section.items.into_iter().take(ITEMS_MAX) {
            let mut actions = Vec::new();
            for action in item.actions.into_iter().take(ACTIONS_MAX) {
                let id_ok = |id: &String| !id.is_empty() && id.chars().count() <= ID_MAX;
                if (action.command.is_none() && action.id.is_none())
                    || action.id.as_ref().is_some_and(|id| !id_ok(id))
                {
                    return None;
                }
                actions.push(Action {
                    label: clip(&action.label, LABEL_MAX).unwrap_or_default(),
                    command: action.command,
                    id: action.id,
                });
            }
            items.push(Item {
                label: clip(&item.label, LABEL_MAX).unwrap_or_default(),
                detail: item.detail.and_then(|d| clip(&d, DETAIL_MAX)),
                tone: match item.tone.as_deref() {
                    Some("muted") => Tone::Muted,
                    Some("success") => Tone::Success,
                    Some("warning") => Tone::Warning,
                    Some("danger") => Tone::Danger,
                    _ => Tone::Normal,
                },
                actions,
            });
        }
        sections.push(Section {
            title: section.title.and_then(|t| clip(&t, LABEL_MAX)),
            items,
        });
    }
    Some(Panel {
        title,
        description,
        icon,
        attention: false,
        body: Body::Items(sections),
    })
}

/// The page a `kind: "page"` panel may show: an `http` URL on this
/// computer (`127.0.0.1`, `localhost` or `[::1]`, any port, path, query and
/// fragment), at most [`URL_MAX`] chars, without a user name or password
/// and without control characters; written back as the URL standard
/// normalizes it. Anything else is none.
pub fn page_url(raw: &str) -> Option<String> {
    use url::Host;
    if raw.chars().count() > URL_MAX || raw.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    let url = url::Url::parse(raw).ok()?;
    let local = match url.host()? {
        Host::Domain(domain) => domain == "localhost",
        Host::Ipv4(ip) => ip == std::net::Ipv4Addr::LOCALHOST,
        Host::Ipv6(ip) => ip == std::net::Ipv6Addr::LOCALHOST,
    };
    (url.scheme() == "http" && local && url.username().is_empty() && url.password().is_none())
        .then(|| String::from(url))
}

/// What a panel page's web view does with a navigation (a link, a redirect,
/// a form, `window.open`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Navigation {
    /// It stays in the panel: the page's own origin, or an empty frame.
    Stay,
    /// Another web page: it opens in the app's browser, never in the panel.
    Leave(String),
    /// Anything else (`file:`, `data:`, `javascript:`…): nothing opens.
    Block,
}

/// Where `target` goes from the panel showing `page` (a [`page_url`]): the
/// same scheme, host and port stays, an `http(s)` page elsewhere leaves.
pub fn navigation(page: &str, target: &str) -> Navigation {
    if target == "about:blank" || target == "about:srcdoc" {
        return Navigation::Stay;
    }
    let Ok(url) = url::Url::parse(target) else {
        return Navigation::Block;
    };
    if !matches!(url.scheme(), "http" | "https") || url.host().is_none() {
        return Navigation::Block;
    }
    let own = url::Url::parse(page).is_ok_and(|page| page.origin() == url.origin());
    if own {
        Navigation::Stay
    } else {
        Navigation::Leave(target.to_string())
    }
}

/// The command an action names: `/name args` gives `name`; text that is not
/// a slash command gives none, so it is never sent as a prompt. A line
/// break or any other control character anywhere also gives none: the
/// whole text is what runs.
pub fn command_name(command: &str) -> Option<&str> {
    if command.chars().any(char::is_control) {
        return None;
    }
    let name = command.strip_prefix('/')?.split_whitespace().next()?;
    (!command[1..].starts_with(char::is_whitespace)).then_some(name)
}

/// `text` without terminal styling, at most `max` chars (an ellipsis ends a
/// cut one); none when nothing is left.
fn clip(text: &str, max: usize) -> Option<String> {
    let text = crate::text::plain(text);
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if text.chars().count() <= max {
        return Some(text.to_string());
    }
    let cut: String = text.chars().take(max - 1).collect();
    Some(format!("{}…", cut.trim_end()))
}

#[derive(Deserialize)]
struct RawPanel {
    #[serde(rename = "type")]
    record: Option<String>,
    schema: String,
    kind: Option<String>,
    title: String,
    description: Option<String>,
    icon: Option<String>,
    sections: Option<Vec<RawSection>>,
    url: Option<String>,
    attention: Option<bool>,
}

#[derive(Deserialize)]
struct RawSection {
    title: Option<String>,
    items: Vec<RawItem>,
}

#[derive(Deserialize)]
struct RawItem {
    label: String,
    detail: Option<String>,
    tone: Option<String>,
    #[serde(default)]
    actions: Vec<RawAction>,
}

#[derive(Deserialize)]
struct RawAction {
    label: String,
    command: Option<String>,
    id: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn record(value: Value) -> Vec<String> {
        vec![value.to_string()]
    }

    fn items(panel: &Panel) -> &[Section] {
        match &panel.body {
            Body::Items(sections) => sections,
            Body::Page { .. } => panic!("a page, not items"),
        }
    }

    const DOCUMENTED: &str = r#"{"schema":"gentle-shell.panel/v1","title":"runeguard","icon":"lock","sections":[{"title":"Candados","items":[{"label":"hml","detail":"abierto · 3 keys","tone":"success","actions":[{"label":"Cerrar","command":"/runeguard close hml"}]},{"label":"prod","detail":"cerrado"}]}]}"#;

    /// S1: the documented record parses, with `kind` defaulting to items.
    #[test]
    fn the_documented_panel_parses() {
        let panel = parse(&[DOCUMENTED.to_string()]).unwrap();
        assert_eq!(panel.title, "runeguard");
        assert_eq!(panel.icon.as_deref(), Some("lock"));
        let sections = items(&panel);
        assert_eq!(sections.len(), 1);
        assert_eq!(sections[0].title.as_deref(), Some("Candados"));
        let open = &sections[0].items[0];
        assert_eq!(open.label, "hml");
        assert_eq!(open.detail.as_deref(), Some("abierto · 3 keys"));
        assert_eq!(open.tone, Tone::Success);
        assert_eq!(
            open.actions,
            [Action {
                label: "Cerrar".into(),
                command: Some("/runeguard close hml".into()),
                id: None,
            }]
        );
        let closed = &sections[0].items[1];
        assert_eq!((closed.tone, closed.actions.len()), (Tone::Normal, 0));
        assert_eq!(closed.detail.as_deref(), Some("cerrado"));
    }

    #[test]
    fn every_tone_is_read_and_an_unknown_one_is_normal() {
        let tones = ["normal", "muted", "success", "warning", "danger", "neon"];
        let panel = parse(&record(json!({
            "schema": SCHEMA, "kind": "items", "title": "t",
            "sections": [{"items": tones.map(|tone| json!({"label": tone, "tone": tone}))}],
        })))
        .unwrap();
        let read: Vec<_> = items(&panel)[0].items.iter().map(|i| i.tone).collect();
        use Tone::*;
        assert_eq!(read, [Normal, Muted, Success, Warning, Danger, Normal]);
    }

    /// S1/S7/P2: a kind this build doesn't know is no panel, and no failure.
    #[test]
    fn an_unknown_kind_is_no_panel() {
        let chart = json!({"schema": SCHEMA, "kind": "chart", "title": "Atalaya",
            "url": "http://127.0.0.1:1/", "sections": []});
        assert_eq!(parse(&record(chart.clone())), None);
        let mut line = chart;
        line["type"] = json!("panel");
        assert_eq!(parse_provider_line(&line.to_string()), None);
    }

    fn page(url: Value) -> Value {
        json!({"type": "panel", "schema": SCHEMA, "kind": "page",
            "title": "runeguard", "description": "Credenciales", "url": url})
    }

    fn page_body(value: &Value) -> Option<Body> {
        parse_provider_line(&value.to_string()).map(|panel| panel.body)
    }

    /// P2: the documented page line parses, as a provider's line and as an
    /// agent's widget; it needs no sections.
    #[test]
    fn a_page_line_parses() {
        let line = r#"{"type":"panel","schema":"gentle-shell.panel/v1","kind":"page","title":"runeguard","description":"Credenciales","url":"http://127.0.0.1:8123/#t=abc"}"#;
        let panel = parse_provider_line(line).unwrap();
        assert_eq!(panel.title, "runeguard");
        assert_eq!(panel.description.as_deref(), Some("Credenciales"));
        assert!(!panel.attention);
        assert_eq!(
            panel.body,
            Body::Page {
                url: Some("http://127.0.0.1:8123/#t=abc".into())
            }
        );
        let widget = json!({"schema": SCHEMA, "kind": "page", "title": "t",
            "url": "http://localhost:3000/"});
        assert_eq!(
            parse(&record(widget)).unwrap().body,
            Body::Page {
                url: Some("http://localhost:3000/".into())
            }
        );
    }

    /// P2: an `http` URL on 127.0.0.1, localhost or [::1] is shown, with
    /// any port, path, query and fragment, as the URL standard writes it.
    #[test]
    fn a_loopback_http_page_is_accepted() {
        for (url, shown) in [
            (
                "http://127.0.0.1:8123/#t=abc",
                "http://127.0.0.1:8123/#t=abc",
            ),
            ("http://127.0.0.1/", "http://127.0.0.1/"),
            ("http://127.0.0.1:80/", "http://127.0.0.1/"),
            (
                "http://localhost:3000/panel/x?a=1&b=2#t=zz",
                "http://localhost:3000/panel/x?a=1&b=2#t=zz",
            ),
            ("http://LOCALHOST:3000", "http://localhost:3000/"),
            ("HTTP://127.0.0.1:9/a", "http://127.0.0.1:9/a"),
            ("http://[::1]:9000/#t=1", "http://[::1]:9000/#t=1"),
            ("http://[0:0:0:0:0:0:0:1]:9/", "http://[::1]:9/"),
        ] {
            assert_eq!(page_url(url).as_deref(), Some(shown), "{url}");
            assert_eq!(
                page_body(&page(json!(url))),
                Some(Body::Page {
                    url: Some(shown.into())
                }),
                "{url}"
            );
        }
        let path = format!("http://127.0.0.1:1/{}", "p".repeat(URL_MAX));
        let at = &path[..URL_MAX];
        assert_eq!(page_url(at).as_deref(), Some(at), "at the bound");
    }

    /// P2: any other URL shows no page: the panel is still there, with no
    /// URL to load (it says why).
    #[test]
    fn any_other_page_url_is_refused() {
        let long = format!("http://127.0.0.1:1/{}", "p".repeat(URL_MAX));
        for url in [
            "https://127.0.0.1:8123/",
            "https://example.com/",
            "http://example.com/",
            "http://127.0.0.2/",
            "http://0.0.0.0:80/",
            "http://192.168.1.10:8123/",
            "http://127.0.0.1@evil.com/",
            "http://127.0.0.1:8123@evil.com/",
            "http://user:pw@127.0.0.1:8123/",
            "http://user@localhost/",
            "http://127.0.0.1.evil.com/",
            "http://localhost.evil.com/",
            "http://localhost./",
            "http://evil.com#@127.0.0.1/",
            "http://evil.com\\@127.0.0.1/",
            "file:///etc/passwd",
            "file://localhost/etc/passwd",
            "javascript:alert(1)",
            "data:text/html,<b>x</b>",
            "ws://127.0.0.1:1/",
            "about:blank",
            "127.0.0.1:8123",
            "//127.0.0.1:8123/",
            "",
            " ",
            "http://127.0.0.1:8123/\nx",
            "http://127.0.0.1:8123/\tx",
            " http://127.0.0.1:8123/",
            "http://127.0.0.1:99999/",
            &long[..URL_MAX + 1],
        ] {
            assert_eq!(page_url(url), None, "{url:?}");
            assert_eq!(
                page_body(&page(json!(url))),
                Some(Body::Page { url: None }),
                "{url:?}"
            );
        }
    }

    /// P2: a page line without a `url` string, or with a non-boolean
    /// `attention`, is not a panel (a provider keeps its last good one).
    #[test]
    fn a_page_without_a_url_is_no_panel() {
        let mut missing = page(json!(null));
        missing.as_object_mut().unwrap().remove("url");
        for broken in [
            missing,
            page(json!(null)),
            page(json!(3)),
            page(json!(["http://127.0.0.1/"])),
            {
                let mut line = page(json!("http://127.0.0.1/"));
                line["attention"] = json!("yes");
                line
            },
            {
                let mut line = page(json!("http://127.0.0.1/"));
                line["title"] = json!("");
                line
            },
        ] {
            assert_eq!(parse_provider_line(&broken.to_string()), None, "{broken}");
        }
    }

    /// P2: a provider switches between items and page lines; each line is
    /// read on its own, so the latest one is what shows.
    #[test]
    fn items_and_page_lines_alternate() {
        let as_page = parse_provider_line(&page(json!("http://127.0.0.1:1/")).to_string());
        let as_items = parse_provider_line(PROVIDER_LINE);
        assert!(matches!(as_page.unwrap().body, Body::Page { url: Some(_) }));
        assert!(matches!(as_items.unwrap().body, Body::Items(_)));
        // A page line's sections are not read; an items line's url isn't.
        let mut both = page(json!("http://127.0.0.1:1/"));
        both["sections"] = json!([{"items": [{"label": "x"}]}]);
        assert!(matches!(
            page_body(&both),
            Some(Body::Page { url: Some(_) })
        ));
        both["kind"] = json!("items");
        assert!(matches!(page_body(&both), Some(Body::Items(s)) if s.len() == 1));
    }

    /// P7: a page asks for attention with `"attention": true`; it is false
    /// when missing, and items never ask.
    #[test]
    fn a_page_may_ask_for_attention() {
        let mut line = page(json!("http://127.0.0.1:1/"));
        let read = |line: &Value| parse_provider_line(&line.to_string()).unwrap().attention;
        assert!(!read(&line));
        line["attention"] = json!(true);
        assert!(read(&line));
        line["attention"] = json!(false);
        assert!(!read(&line));
        // A refused page still asks: its panel says why it shows nothing.
        line["attention"] = json!(true);
        line["url"] = json!("http://evil.com/");
        assert!(read(&line));
        let mut items: Value = serde_json::from_str(PROVIDER_LINE).unwrap();
        items["attention"] = json!(true);
        assert!(!read(&items));
    }

    /// P2: from the panel's page, its own origin stays; any other http(s)
    /// page leaves for the app's browser; anything else goes nowhere.
    #[test]
    fn obfuscated_loopback_forms_normalize_to_loopback() {
        for (raw, shown) in [
            ("http://2130706433/", "http://127.0.0.1/"),
            ("http://0x7f.0.0.1/", "http://127.0.0.1/"),
            ("http://0177.0.0.1/", "http://127.0.0.1/"),
            ("http://127.1/", "http://127.0.0.1/"),
            ("http://127.0.0.1./", "http://127.0.0.1/"),
            ("http://%6c%6fcalhost/", "http://localhost/"),
            ("http://ｌｏｃａｌｈｏｓｔ/", "http://localhost/"),
            ("http://:@127.0.0.1/", "http://127.0.0.1/"),
            (
                "http://127.0.0.1\\@evil.com/",
                "http://127.0.0.1/@evil.com/",
            ),
        ] {
            assert_eq!(page_url(raw).as_deref(), Some(shown), "{raw}");
        }
        for raw in [
            "http://[::ffff:127.0.0.1]/",
            "http://[::]/",
            "http://0/",
            "http://localhost%00.evil.com/",
            "http://[::1%251]/",
        ] {
            assert_eq!(page_url(raw), None, "{raw}");
        }
    }

    #[test]
    fn navigation_blocks_odd_schemes_and_keeps_the_same_ip() {
        let page = "http://127.0.0.1:8123/#t=a";
        for to in [
            "JAVASCRIPT:alert(1)",
            "view-source:http://127.0.0.1:8123/",
            "ws://127.0.0.1:8123/",
            "about:blank#x",
        ] {
            assert_eq!(navigation(page, to), Navigation::Block, "{to}");
        }
        assert_eq!(
            navigation(page, "http://2130706433:8123/x"),
            Navigation::Stay
        );
    }

    #[test]
    fn navigation_stays_on_the_pages_origin() {
        let page = "http://127.0.0.1:8123/#t=abc";
        for target in [
            "http://127.0.0.1:8123/",
            "http://127.0.0.1:8123/api/estado?x=1",
            "http://127.0.0.1:8123/#t=other",
            "HTTP://127.0.0.1:8123/x",
            "about:blank",
            "about:srcdoc",
        ] {
            assert_eq!(navigation(page, target), Navigation::Stay, "{target}");
        }
        for target in [
            "http://127.0.0.1:8124/",
            "http://localhost:8123/",
            "http://[::1]:8123/",
            "https://127.0.0.1:8123/",
            "https://example.com/docs?q=1",
            "http://127.0.0.1.evil.com:8123/",
            "http://127.0.0.1:8123@evil.com/",
        ] {
            assert!(
                matches!(navigation(page, target), Navigation::Leave(_)),
                "{target}"
            );
        }
        assert_eq!(
            navigation(page, "https://example.com/docs"),
            Navigation::Leave("https://example.com/docs".into())
        );
        for target in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,x",
            "blob:http://127.0.0.1:8123/1",
            "ftp://127.0.0.1:8123/",
            "gentleui://localhost/x",
            "about:config",
            "",
            "not a url",
        ] {
            assert_eq!(navigation(page, target), Navigation::Block, "{target}");
        }
        // A page that isn't a valid one keeps nothing in the panel.
        assert_eq!(
            navigation("not a url", "http://127.0.0.1:8123/"),
            Navigation::Leave("http://127.0.0.1:8123/".into())
        );
    }

    /// S1: bad JSON, another schema, wrong types, no title or more than one
    /// line declare no panel.
    #[test]
    fn an_invalid_record_is_no_panel() {
        let valid = json!({"schema": SCHEMA, "title": "t", "sections": []});
        assert!(parse(&record(valid.clone())).is_some());
        let mut cases = vec![
            vec!["{not json".to_string()],
            vec![],
            vec![valid.to_string(), valid.to_string()],
        ];
        for broken in [
            json!({"schema": "gentle-shell.panel/v2", "title": "t", "sections": []}),
            json!({"title": "t", "sections": []}),
            json!({"schema": SCHEMA, "sections": []}),
            json!({"schema": SCHEMA, "title": "  ", "sections": []}),
            json!({"schema": SCHEMA, "title": "t"}),
            json!({"schema": SCHEMA, "title": 3, "sections": []}),
            json!({"schema": SCHEMA, "title": "t", "sections": [{"items": [{"detail": "x"}]}]}),
            json!({"schema": SCHEMA, "title": "t", "sections": [{"items": [
                {"label": "x", "actions": [{"label": "Go"}]}]}]}),
            json!({"schema": SCHEMA, "kind": 1, "title": "t", "sections": []}),
        ] {
            cases.push(record(broken));
        }
        for case in cases {
            assert_eq!(parse(&case), None, "{case:?}");
        }
        let huge = format!(
            r#"{{"schema":"{SCHEMA}","title":"t","sections":[],"pad":"{}"}}"#,
            "x".repeat(RECORD_MAX)
        );
        assert_eq!(parse(&[huge]), None);
    }

    /// S1: text is cut at its bound and counts past theirs are dropped.
    #[test]
    fn sizes_are_bounded() {
        let long = "a".repeat(300);
        let action = json!({"label": long, "command": "/x"});
        let item = json!({"label": long, "detail": long, "actions": vec![action; 6]});
        let mut list = vec![item];
        list.extend(vec![json!({"label": "x"}); 120]);
        let section = json!({"title": long, "items": list});
        let panel = parse(&record(json!({
            "schema": SCHEMA, "title": long, "sections": vec![section; 25],
        })))
        .unwrap();
        let chars = |text: &str| text.chars().count();
        assert_eq!(chars(&panel.title), LABEL_MAX);
        assert!(panel.title.ends_with('…'));
        let sections = items(&panel);
        assert_eq!(sections.len(), SECTIONS_MAX);
        assert_eq!(chars(sections[0].title.as_deref().unwrap()), LABEL_MAX);
        assert_eq!(sections[0].items.len(), ITEMS_MAX);
        let item = &sections[0].items[0];
        assert_eq!(chars(&item.label), LABEL_MAX);
        assert_eq!(chars(item.detail.as_deref().unwrap()), DETAIL_MAX);
        assert_eq!(item.actions.len(), ACTIONS_MAX);
        assert_eq!(chars(&item.actions[0].label), LABEL_MAX);
        // At the bound, nothing is cut.
        let exact = "b".repeat(LABEL_MAX);
        let panel = parse(&record(
            json!({"schema": SCHEMA, "title": exact, "sections": []}),
        ));
        assert_eq!(panel.unwrap().title, exact);
    }

    #[test]
    fn terminal_styling_never_reaches_a_label() {
        let panel = parse(&record(
            json!({"schema": SCHEMA, "title": "\u{1b}[32mok\u{1b}[0m",
            "icon": "", "sections": []}),
        ))
        .unwrap();
        assert_eq!((panel.title.as_str(), panel.icon), ("ok", None));
    }

    /// S1: ids match `[a-z0-9][a-z0-9._-]{0,63}`; any key with the prefix is
    /// a panel's, valid or not.
    #[test]
    fn panel_ids_are_validated() {
        let key = |id: &str| format!("{KEY_PREFIX}{id}");
        for valid in ["runeguard", "0", "a.b_c-d", &"a".repeat(64)] {
            assert_eq!(panel_id(&key(valid)), Some(valid), "{valid}");
            assert!(is_panel_key(&key(valid)));
        }
        for invalid in ["", "Rune", "-a", ".a", "a b", "a/b", "ñ", &"a".repeat(65)] {
            assert_eq!(panel_id(&key(invalid)), None, "{invalid:?}");
            assert!(is_panel_key(&key(invalid)));
        }
        for other in [
            "runeguard",
            "gentle-agents",
            "gentle-shell.panel",
            "gentle:yolo",
        ] {
            assert_eq!(panel_id(other), None);
            assert!(!is_panel_key(other));
        }
    }

    /// S3: only a slash command names one; its name ends at a space.
    #[test]
    fn an_action_names_a_slash_command() {
        assert_eq!(command_name("/runeguard open hml"), Some("runeguard"));
        assert_eq!(command_name("/gentle:panel"), Some("gentle:panel"));
        for not in ["runeguard open", "", "/", "/ runeguard", " /runeguard"] {
            assert_eq!(command_name(not), None, "{not:?}");
        }
    }

    /// S9: `description` is read for agent-declared panels too, cut at 200.
    #[test]
    fn a_description_is_read_and_bounded() {
        let panel = parse(&record(json!({"schema": SCHEMA, "title": "t",
            "description": "Credenciales fuera del alcance", "sections": []})))
        .unwrap();
        assert_eq!(
            panel.description.as_deref(),
            Some("Credenciales fuera del alcance")
        );
        let long = "d".repeat(300);
        let panel = parse(&record(
            json!({"schema": SCHEMA, "title": "t", "description": long, "sections": []}),
        ))
        .unwrap();
        assert_eq!(panel.description.unwrap().chars().count(), DETAIL_MAX);
        let none = parse(&record(
            json!({"schema": SCHEMA, "title": "t", "sections": []}),
        ));
        assert_eq!(none.unwrap().description, None);
    }

    /// S9: an action names a `command`, an `id` (≤ 200 chars) or both; one
    /// with neither, or a longer id, is no panel.
    #[test]
    fn an_action_names_a_command_or_an_id() {
        let with = |action: Value| {
            parse(&record(json!({"schema": SCHEMA, "title": "t",
                "sections": [{"items": [{"label": "x", "actions": [action]}]}]})))
            .map(|panel| items(&panel)[0].items[0].actions[0].clone())
        };
        let id = with(json!({"label": "Abrir", "id": "open:hml"})).unwrap();
        assert_eq!((id.command, id.id.as_deref()), (None, Some("open:hml")));
        let both = with(json!({"label": "A", "id": "a", "command": "/a"})).unwrap();
        assert_eq!(
            (both.command.as_deref(), both.id.as_deref()),
            (Some("/a"), Some("a"))
        );
        let longest = "i".repeat(ID_MAX);
        assert_eq!(
            with(json!({"label": "A", "id": longest})).unwrap().id,
            Some(longest)
        );
        for broken in [
            json!({"label": "A"}),
            json!({"label": "A", "id": "i".repeat(ID_MAX + 1)}),
            json!({"label": "A", "id": ""}),
            json!({"label": "A", "id": 3}),
        ] {
            assert_eq!(with(broken.clone()), None, "{broken}");
        }
    }

    const PROVIDER_LINE: &str = r#"{"type":"panel","schema":"gentle-shell.panel/v1","kind":"items","title":"runeguard","description":"Credenciales","sections":[{"title":"Candados","items":[{"label":"hml","actions":[{"label":"Cerrar","id":"close:hml"}]}]}]}"#;

    /// S9: a provider line is a panel record with `type: panel`.
    #[test]
    fn a_provider_line_is_a_panel_record() {
        let panel = parse_provider_line(PROVIDER_LINE).unwrap();
        assert_eq!(panel.title, "runeguard");
        assert_eq!(panel.description.as_deref(), Some("Credenciales"));
        let action = &items(&panel)[0].items[0].actions[0];
        assert_eq!(action.id.as_deref(), Some("close:hml"));
        // A trailing CR (a Windows provider) is fine.
        assert!(parse_provider_line(&format!("{PROVIDER_LINE}\r")).is_some());
        let mut value: Value = serde_json::from_str(PROVIDER_LINE).unwrap();
        for broken in [json!(null), json!("action"), json!("Panel")] {
            if broken.is_null() {
                value.as_object_mut().unwrap().remove("type");
            } else {
                value["type"] = broken;
            }
            assert_eq!(parse_provider_line(&value.to_string()), None, "{value}");
        }
        for broken in ["", "{", "[]", "null", "{\"type\":\"panel\"}"] {
            assert_eq!(parse_provider_line(broken), None, "{broken:?}");
        }
        let huge = PROVIDER_LINE.replace(
            "\"title\":\"runeguard\"",
            &format!(
                "\"pad\":\"{}\",\"title\":\"runeguard\"",
                "x".repeat(RECORD_MAX)
            ),
        );
        assert_eq!(parse_provider_line(&huge), None, "over 1 MiB");
    }
}

/// Edge cases at the bounds and the command guard.
#[cfg(test)]
mod probes {
    use super::*;
    use serde_json::json;

    fn one_item(actions: serde_json::Value) -> Option<Panel> {
        parse(&[json!({"schema": SCHEMA, "title": "t",
            "sections": [{"items": [{"label": "x", "actions": actions}]}]})
        .to_string()])
    }

    fn actions(panel: &Panel) -> &[Action] {
        let Body::Items(sections) = &panel.body else {
            panic!("a page")
        };
        &sections[0].items[0].actions
    }

    /// S3: whitespace after the slash, text before it, and line breaks or
    /// other control characters anywhere name no command.
    #[test]
    fn command_name_edges() {
        for not in [
            "/\trun",
            "hello /runeguard",
            "/runeguard\nopen hml",
            "/runeguard open\n",
            "/runeguard open\rhml",
            "/runeguard\u{0}",
            "/runeguard \u{1b}[31mopen",
            "/runeguard\u{7f}",
            "/runeguard\u{85}",
        ] {
            assert_eq!(command_name(not), None, "{not:?}");
        }
        assert_eq!(command_name("/runeguard  open"), Some("runeguard"));
    }

    #[test]
    fn ansi_styling_is_stripped_from_every_text() {
        let styled = "\u{1b}[1;31mhml\u{1b}[0m";
        let panel = parse(&[json!({"schema": SCHEMA, "title": styled,
            "description": styled, "sections": [{"title": styled, "items": [
                {"label": styled, "detail": styled,
                 "actions": [{"label": styled, "command": "/x"}]}]}]})
        .to_string()])
        .unwrap();
        let Body::Items(sections) = &panel.body else {
            panic!("a page")
        };
        let item = &sections[0].items[0];
        for text in [
            panel.title.as_str(),
            panel.description.as_deref().unwrap(),
            sections[0].title.as_deref().unwrap(),
            item.label.as_str(),
            item.detail.as_deref().unwrap(),
            item.actions[0].label.as_str(),
        ] {
            assert_eq!(text, "hml");
        }
    }

    #[test]
    fn at_most_four_actions_are_kept() {
        let five: Vec<_> = (0..5)
            .map(|n| json!({"label": format!("a{n}"), "command": format!("/a{n}")}))
            .collect();
        let panel = one_item(json!(five)).unwrap();
        let labels: Vec<_> = actions(&panel).iter().map(|a| a.label.as_str()).collect();
        assert_eq!(labels, ["a0", "a1", "a2", "a3"]);
    }

    /// S9: the id bound counts characters, not bytes.
    #[test]
    fn an_action_id_is_bounded_in_chars() {
        let at = "é".repeat(ID_MAX);
        assert!(at.len() > ID_MAX);
        let panel = one_item(json!([{"label": "A", "id": at}])).unwrap();
        assert_eq!(actions(&panel)[0].id.as_deref(), Some(at.as_str()));
        let over = "é".repeat(ID_MAX + 1);
        assert_eq!(one_item(json!([{"label": "A", "id": over}])), None);
    }

    /// S9: a record of exactly [`RECORD_MAX`] bytes is read; one byte more
    /// is not.
    #[test]
    fn the_record_bound_is_exact() {
        let base = json!({"type": "panel", "schema": SCHEMA, "title": "t",
            "sections": [], "pad": ""})
        .to_string();
        let pad = RECORD_MAX - base.len();
        let at = base.replace("\"pad\":\"\"", &format!("\"pad\":\"{}\"", "x".repeat(pad)));
        assert_eq!(at.len(), RECORD_MAX);
        assert!(parse(std::slice::from_ref(&at)).is_some());
        assert!(parse_provider_line(&at).is_some());
        let over = at.replace("\"pad\":\"", "\"pad\":\"x");
        assert_eq!(over.len(), RECORD_MAX + 1);
        assert_eq!(parse(std::slice::from_ref(&over)), None);
        assert_eq!(parse_provider_line(&over), None);
    }
}
