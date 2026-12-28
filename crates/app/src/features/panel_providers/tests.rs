//! Providers run as real tiny `sh` programs; icons and logos are files in
//! a temporary folder.

use std::io::Cursor;
use std::path::{Path, PathBuf};

use gentle_core::panel_provider::{ICON_MAX_BYTES, LINE_MAX, LOGO_MAX_BYTES};

use super::process::next_line;
use super::{load_icon, load_logo};
#[cfg(unix)]
pub(crate) use running::*;

const SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M12 2v20" stroke="black"/></svg>"#;

fn read(cursor: &mut Cursor<Vec<u8>>, max: usize) -> Option<Option<Vec<u8>>> {
    next_line(cursor, max).unwrap()
}

/// S9: lines split on LF; a line over the bound is skipped whole and the
/// next one is read.
#[test]
fn stdout_lines_are_bounded() {
    let mut input = b"one\r\n".to_vec();
    input.extend(vec![b'x'; 40]);
    input.extend(b"\ntwo\nexact\nlast");
    let mut cursor = Cursor::new(input);
    assert_eq!(read(&mut cursor, 5), Some(Some(b"one\r".to_vec())));
    assert_eq!(read(&mut cursor, 5), Some(None), "too long");
    assert_eq!(read(&mut cursor, 5), Some(Some(b"two".to_vec())));
    assert_eq!(read(&mut cursor, 5), Some(Some(b"exact".to_vec())));
    assert_eq!(read(&mut cursor, 5), Some(Some(b"last".to_vec())));
    assert_eq!(read(&mut cursor, 5), None);
    // The real bound: 1 MiB.
    let mut big = vec![b'y'; LINE_MAX + 1];
    big.push(b'\n');
    let mut cursor = Cursor::new(big);
    assert_eq!(read(&mut cursor, LINE_MAX), Some(None));
}

fn write(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, bytes).unwrap();
    path
}

fn png(width: u32, height: u32) -> Vec<u8> {
    let mut data = Cursor::new(Vec::new());
    image::DynamicImage::new_rgba8(width, height)
        .write_to(&mut data, image::ImageFormat::Png)
        .unwrap();
    data.into_inner()
}

/// S11: the rail icon is a valid SVG of at most 64 KiB; anything else is
/// none (the puzzle piece).
#[test]
fn rail_icons_are_capped_and_checked() {
    let dir = crate::TestDir::new();
    assert!(load_icon(&write(&dir.0, "ok.svg", SVG.as_bytes())).is_some());
    let mut padded = SVG.replace("</svg>", "").into_bytes();
    padded.resize(ICON_MAX_BYTES - "</svg>".len(), b' ');
    padded.extend(b"</svg>");
    assert!(
        load_icon(&write(&dir.0, "max.svg", &padded)).is_some(),
        "at 64 KiB"
    );
    padded.insert(SVG.len() - "</svg>".len(), b' ');
    assert!(
        load_icon(&write(&dir.0, "big.svg", &padded)).is_none(),
        "past it"
    );
    for (name, bytes) in [
        ("png.svg", png(4, 4)),
        ("broken.svg", b"<svg><path".to_vec()),
        ("html.svg", b"<html><svg/></html>".to_vec()),
    ] {
        assert!(load_icon(&write(&dir.0, name, &bytes)).is_none(), "{name}");
    }
    assert!(load_icon(&dir.0.join("missing.svg")).is_none());
    assert!(load_icon(&dir.0).is_none(), "a folder");
}

/// S11: a rail icon never makes the app read another file: an `<image>`
/// naming a path is dropped, and the icon kept is the cleaned SVG.
#[test]
fn rail_icons_lose_external_references() {
    let dir = crate::TestDir::new();
    let picture = write(&dir.0, "picture.png", &png(4, 4));
    let svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" viewBox="0 0 24 24"><path d="M12 2v20" stroke="black"/><image href="{0}" width="24" height="24"/><image xlink:href="{0}" width="24" height="24"/></svg>"#,
        picture.display()
    );
    let icon = load_icon(&write(&dir.0, "linked.svg", svg.as_bytes())).expect("still an icon");
    let text = String::from_utf8_lossy(&icon);
    assert!(!text.contains("picture.png"), "{text}");
    assert!(!text.contains("<image"), "{text}");
    assert!(text.contains("<path"), "{text}");
    assert!(gentle_core::panel_provider::icon_svg(&icon));
}

/// A FIFO (or any other file that isn't a regular one) is never opened, so
/// reading an icon or logo can't block its thread.
#[cfg(unix)]
#[test]
fn special_files_are_not_opened() {
    let dir = crate::TestDir::new();
    let fifo = dir.0.join("icon.svg");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    let (done, read) = std::sync::mpsc::channel();
    let path = fifo.clone();
    std::thread::spawn(move || {
        let _ = done.send((load_icon(&path).is_none(), load_logo(&path).is_none()));
    });
    let answer = read.recv_timeout(std::time::Duration::from_secs(2));
    if answer.is_err() {
        // Let the blocked open go on: a writer arrives and leaves.
        let _ = std::fs::OpenOptions::new().write(true).open(&fifo);
    }
    assert_eq!(answer, Ok((true, true)), "a FIFO blocked the read");
}

/// S11: the logo is a PNG, JPEG or SVG of at most 1 MiB and 4096 px per
/// side; anything else is none.
#[test]
fn header_logos_are_capped_and_checked() {
    let dir = crate::TestDir::new();
    assert!(load_logo(&write(&dir.0, "logo.png", &png(132, 132))).is_some());
    assert!(load_logo(&write(&dir.0, "logo.svg", SVG.as_bytes())).is_some());
    let mut jpeg = Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(8, 8)
        .write_to(&mut jpeg, image::ImageFormat::Jpeg)
        .unwrap();
    assert!(load_logo(&write(&dir.0, "logo.jpg", jpeg.get_ref())).is_some());
    let tall = png(1, gentle_core::workspaces::LOGO_MAX_SIDE + 1);
    assert!(load_logo(&write(&dir.0, "tall.png", &tall)).is_none());
    let mut big = png(4, 4);
    big.resize(LOGO_MAX_BYTES + 1, 0);
    assert!(load_logo(&write(&dir.0, "big.png", &big)).is_none());
    let mut gif = Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(2, 2)
        .write_to(&mut gif, image::ImageFormat::Bmp)
        .unwrap();
    assert!(load_logo(&write(&dir.0, "logo.bmp", gif.get_ref())).is_none());
    assert!(load_logo(&write(&dir.0, "logo.gif", b"GIF89a....")).is_none());
    assert!(load_logo(&dir.0.join("missing.png")).is_none());
}

/// Providers run as real `sh` programs: Unix only.
#[cfg(unix)]
mod running {
    use std::path::Path;
    use std::time::Duration;

    use gentle_core::extension_panel::{Body, ID_MAX};
    use gentle_core::panel_provider::{LINE_MAX, ProviderConfig};
    use gpui_kit::{Entity, TestAppContext};

    use super::super::{Attention, Providers, State};

    pub(crate) fn page_line(url: &str, attention: bool) -> String {
        serde_json::json!({
            "type": "panel", "schema": "gentle-shell.panel/v1", "kind": "page",
            "title": "runeguard", "url": url, "attention": attention,
        })
        .to_string()
    }

    pub(crate) fn panel_line(title: &str, action_id: &str) -> String {
        serde_json::json!({
            "type": "panel", "schema": "gentle-shell.panel/v1", "kind": "items",
            "title": title, "description": "Credenciales fuera del alcance",
            "sections": [{"title": "Candados", "items": [{"label": "hml",
                "actions": [{"label": "Cerrar", "id": action_id}]}]}],
        })
        .to_string()
    }

    /// A provider running `script` with `sh -c`; `$0` is `arg`.
    pub(crate) fn sh(id: &str, script: &str, arg: &Path) -> ProviderConfig {
        ProviderConfig {
            id: id.into(),
            command: vec![
                "/bin/sh".into(),
                "-c".into(),
                script.into(),
                arg.display().to_string(),
            ],
            cwd: None,
            icon: None,
            logo: None,
        }
    }

    /// Start `configs` as the app's providers. Their threads are real, so the
    /// test scheduler must accept activity from them.
    pub(crate) fn start(
        cx: &mut TestAppContext,
        configs: Vec<ProviderConfig>,
    ) -> Entity<Providers> {
        cx.executor().allow_parking();
        cx.update(|cx| super::super::start(configs, cx))
    }

    /// Run the app until `done` holds; the providers' threads are real, so
    /// this also waits for them.
    pub(crate) fn settle(
        providers: &Entity<Providers>,
        cx: &mut TestAppContext,
        what: &str,
        done: impl Fn(&Providers) -> bool,
    ) {
        for _ in 0..1000 {
            cx.run_until_parked();
            if providers.read_with(cx, |providers, _| done(providers)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let states: Vec<_> = providers.read_with(cx, |providers, _| {
            providers.list().iter().map(|p| p.state().clone()).collect()
        });
        panic!("timed out waiting for {what}: {states:?}");
    }

    /// S9: each valid line replaces the panel; invalid and oversized lines are
    /// ignored and keep the last good one.
    #[gpui_kit::test]
    fn bad_lines_keep_the_last_good_panel(cx: &mut TestAppContext) {
        let dir = crate::TestDir::new();
        let good = panel_line("first", "a");
        let second = panel_line("second", "b");
        let other_type = second.replace("\"type\":\"panel\"", "\"type\":\"note\"");
        let long_id = panel_line("long", &"i".repeat(ID_MAX + 1));
        let script = format!(
            "printf '%s\\n' '{good}' '{second}' '{{not json' '{other_type}' '{long_id}'; \
             head -c {} /dev/zero | tr '\\0' x; printf '\\n'; exit 0",
            LINE_MAX + 1
        );
        let providers = start(cx, vec![sh("p", &script, &dir.0)]);
        // It exits after its last line, so by then every line was read.
        settle(&providers, cx, "the exit", |p| {
            p.list()[0].state() != &State::Running && p.list()[0].panel().is_some()
        });
        providers.read_with(cx, |p, _| {
            let provider = &p.list()[0];
            assert_eq!(provider.panel().unwrap().title, "second");
            assert_eq!(provider.state(), &State::Restarting);
        });
        providers.update(cx, |p, _| p.quit());
    }

    /// S10: a provider that keeps exiting restarts after the backoff and,
    /// after 5 exits within 60 s, stays failed with its last stderr line.
    #[gpui_kit::test]
    fn a_provider_that_keeps_exiting_fails(cx: &mut TestAppContext) {
        let dir = crate::TestDir::new();
        let script = "echo \"run $(cat \"$0\" 2>/dev/null | wc -c)\" >&2; echo x >> \"$0\"; exit 3";
        let count = dir.0.join("runs");
        let providers = start(cx, vec![sh("p", script, &count)]);
        // The backoff's waits, on the test clock (one at a time: a later
        // wait's timer would fire within a longer advance).
        for (run, wait) in [1, 2, 4, 8].into_iter().enumerate() {
            settle(&providers, cx, "a restart", |p| {
                p.list()[0].state() == &State::Restarting
            });
            assert_eq!(
                std::fs::read_to_string(&count).unwrap().lines().count(),
                run + 1
            );
            cx.executor().advance_clock(Duration::from_secs(wait));
        }
        settle(&providers, cx, "failing", |p| {
            matches!(p.list()[0].state(), State::Failed(_))
        });
        providers.read_with(cx, |p, _| {
            let provider = &p.list()[0];
            assert!(!provider.accepts_actions());
            let State::Failed(reason) = provider.state() else {
                unreachable!()
            };
            assert!(
                reason.as_deref().is_some_and(|r| r.starts_with("run ")),
                "{reason:?}"
            );
        });
        // Failed stays failed: no more runs.
        cx.executor().advance_clock(Duration::from_secs(120));
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(std::fs::read_to_string(&count).unwrap().lines().count(), 5);
    }

    /// S8: a program that can't start counts as an exit, with the reason.
    #[gpui_kit::test]
    fn a_missing_program_restarts_then_fails(cx: &mut TestAppContext) {
        let config = ProviderConfig {
            id: "gone".into(),
            command: vec!["/nonexistent/gentle-panel-provider".into()],
            cwd: None,
            icon: None,
            logo: None,
        };
        let providers = start(cx, vec![config]);
        for wait in [1, 2, 4, 8] {
            settle(&providers, cx, "a restart", |p| {
                p.list()[0].state() == &State::Restarting
            });
            cx.executor().advance_clock(Duration::from_secs(wait));
        }
        settle(&providers, cx, "failing", |p| {
            matches!(p.list()[0].state(), State::Failed(Some(_)))
        });
    }

    /// S9: a click writes exactly one action line to the provider's stdin.
    #[gpui_kit::test]
    fn an_action_is_written_to_stdin(cx: &mut TestAppContext) {
        let dir = crate::TestDir::new();
        let out = dir.0.join("stdin");
        let script = format!(
            "printf '%s\\n' '{}'; exec cat > \"$0\"",
            panel_line("p", "open:hml")
        );
        let providers = start(cx, vec![sh("p", &script, &out)]);
        settle(&providers, cx, "the panel", |p| {
            p.list()[0].accepts_actions()
        });
        let panel = providers.read_with(cx, |p, _| p.list()[0].panel().unwrap());
        let Body::Items(sections) = &panel.body else {
            panic!("a page")
        };
        let id = sections[0].items[0].actions[0].id.clone().unwrap();
        assert!(providers.update(cx, |p, _| p.send_action("p", &id)));
        assert!(!providers.update(cx, |p, _| p.send_action("nobody", &id)));
        let expected = "{\"type\":\"action\",\"id\":\"open:hml\"}\n";
        wait_for_file(&out, expected);
        providers.update(cx, |p, _| p.quit());
    }

    /// P8: every provider is told the app shows pages isolated, so it may
    /// move its prompts into its page.
    #[gpui_kit::test]
    fn a_provider_is_told_pages_are_isolated(cx: &mut TestAppContext) {
        let dir = crate::TestDir::new();
        let out = dir.0.join("env");
        let script = "printf '%s' \"$GENTLE_SHELL_PANEL_PAGE\" > \"$0\"; exec sleep 600";
        let providers = start(cx, vec![sh("p", script, &out)]);
        // It prints no panel: run the app until it wrote the file.
        for _ in 0..500 {
            cx.run_until_parked();
            if std::fs::read_to_string(&out).is_ok_and(|text| !text.is_empty()) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "isolated");
        providers.update(cx, |p, _| p.quit());
    }

    /// P2: a provider switches between items and page lines; the latest
    /// line is the panel.
    #[gpui_kit::test]
    fn the_latest_line_wins_between_items_and_page(cx: &mut TestAppContext) {
        let dir = crate::TestDir::new();
        for (lines, page) in [
            (
                [
                    panel_line("a", "x"),
                    page_line("http://127.0.0.1:1/", false),
                ],
                true,
            ),
            (
                [
                    page_line("http://127.0.0.1:1/", false),
                    panel_line("a", "x"),
                ],
                false,
            ),
        ] {
            let script = format!("printf '%s\\n' '{}' '{}'; exit 0", lines[0], lines[1]);
            let providers = start(cx, vec![sh("p", &script, &dir.0)]);
            settle(&providers, cx, "the exit", |p| {
                p.list()[0].state() == &State::Restarting
            });
            let panel = providers.read_with(cx, |p, _| p.list()[0].panel().unwrap());
            assert_eq!(matches!(panel.body, Body::Page { .. }), page, "{lines:?}");
            providers.update(cx, |p, _| p.quit());
        }
    }

    /// P7: a page asking for attention is announced once each time it
    /// starts asking, and the provider says it asks while it does.
    #[gpui_kit::test]
    fn attention_is_announced_when_a_page_starts_asking(cx: &mut TestAppContext) {
        let dir = crate::TestDir::new();
        let url = "http://127.0.0.1:1/";
        let lines = [
            page_line(url, false),
            page_line(url, true),
            page_line(url, true),
            panel_line("items", "x"),
            page_line(url, true),
            page_line(url, false),
            page_line(url, true),
        ];
        let quoted: Vec<_> = lines.iter().map(|line| format!("'{line}'")).collect();
        let script = format!("printf '%s\\n' {}; exec sleep 600", quoted.join(" "));
        let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let providers = start(cx, vec![sh("p", &script, &dir.0)]);
        let _listen = cx.update(|cx| {
            let seen = seen.clone();
            cx.subscribe(&providers, move |_, event: &Attention, _| {
                seen.borrow_mut().push(event.0.clone());
            })
        });
        settle(&providers, cx, "three announcements", |_| {
            seen.borrow().len() >= 3
        });
        assert!(providers.read_with(cx, |p, _| p.list()[0].asks_attention()));
        // Nothing more comes.
        for _ in 0..20 {
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(*seen.borrow(), ["p", "p", "p"]);
        providers.update(cx, |p, _| p.quit());
    }

    pub(crate) fn wait_for_file(path: &Path, expected: &str) {
        for _ in 0..500 {
            if std::fs::read_to_string(path).is_ok_and(|text| text == expected) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(std::fs::read_to_string(path).unwrap_or_default(), expected);
    }

    fn alive(pid: &str) -> bool {
        std::process::Command::new("kill")
            .args(["-0", pid])
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success()
    }

    fn wait_dead(pid: &str) -> bool {
        for _ in 0..300 {
            if !alive(pid) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }

    /// S10: when a provider's program exits, what it left running in its
    /// group is stopped before it starts again (even when that holds its
    /// stdout open).
    #[gpui_kit::test]
    fn an_exit_stops_what_the_provider_left(cx: &mut TestAppContext) {
        let dir = crate::TestDir::new();
        let pid = dir.0.join("pid");
        let script = "sleep 600 & echo $! > \"$0\"; exit 0";
        let providers = start(cx, vec![sh("p", script, &pid)]);
        settle(&providers, cx, "the restart", |p| {
            p.list()[0].state() == &State::Restarting
        });
        let left = std::fs::read_to_string(&pid).unwrap();
        let left = left.trim();
        assert!(wait_dead(left), "{left} survived its provider");
        providers.update(cx, |p, _| p.quit());
    }

    /// S10: a provider whose start finishes after the app began quitting is
    /// stopped at once, never kept.
    #[gpui_kit::test]
    fn a_start_after_quit_is_stopped(cx: &mut TestAppContext) {
        let dir = crate::TestDir::new();
        let pid = dir.0.join("pid");
        let script = "echo $$ > \"$0\"; exec sleep 600";
        let providers = start(cx, vec![sh("p", script, &pid)]);
        // Quit before the spawn on the background executor has run.
        providers.update(cx, |p, _| p.quit());
        for _ in 0..50 {
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(10));
        }
        providers.read_with(cx, |p, _| {
            assert!(p.list[0].process.is_none(), "kept after quit");
            assert!(!p.list()[0].accepts_actions());
        });
        if let Ok(text) = std::fs::read_to_string(&pid) {
            assert!(wait_dead(text.trim()), "{text} still runs");
        }
    }

    /// S10: quitting stops the provider and what it started.
    #[gpui_kit::test]
    fn quitting_stops_the_process_tree(cx: &mut TestAppContext) {
        let dir = crate::TestDir::new();
        let pids = dir.0.join("pids");
        // A child of its own that ignores stdin closing.
        let script = "sleep 600 & echo $$ $! > \"$0\"; wait";
        let providers = start(cx, vec![sh("p", script, &pids)]);
        for _ in 0..500 {
            cx.run_until_parked();
            if std::fs::read_to_string(&pids).is_ok_and(|t| t.ends_with('\n')) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let text = std::fs::read_to_string(&pids).unwrap();
        let listed: Vec<_> = text.split_whitespace().map(str::to_string).collect();
        assert!(listed.iter().all(|pid| alive(pid)));
        providers.update(cx, |p, _| p.quit());
        for _ in 0..200 {
            if !listed.iter().any(|pid| alive(pid)) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!listed.iter().any(|pid| alive(pid)), "{listed:?} still run");
    }
}
