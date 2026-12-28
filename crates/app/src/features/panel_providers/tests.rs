//! Providers run as real tiny `sh` programs.

use std::io::Cursor;

use gentle_core::panel_provider::LINE_MAX;

use super::process::next_line;
#[cfg(unix)]
pub(crate) use running::*;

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

/// Providers run as real `sh` programs: Unix only.
#[cfg(unix)]
mod running {
    use std::path::Path;
    use std::time::Duration;

    use gentle_core::extension_panel::{Body, ID_MAX};
    use gentle_core::panel_provider::{LINE_MAX, ProviderConfig};
    use gpui_kit::{Entity, TestAppContext};

    use super::super::{Providers, State};

    pub(crate) fn panel_line(title: &str, action_id: &str) -> String {
        serde_json::json!({
            "type": "panel", "schema": "gentle-shell.panel/v1", "kind": "items",
            "title": title,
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
        let Body::Items(sections) = &panel.body;
        let id = sections[0].items[0].actions[0].id.clone().unwrap();
        assert!(providers.update(cx, |p, _| p.send_action("p", &id)));
        assert!(!providers.update(cx, |p, _| p.send_action("nobody", &id)));
        let expected = "{\"type\":\"action\",\"id\":\"open:hml\"}\n";
        wait_for_file(&out, expected);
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
