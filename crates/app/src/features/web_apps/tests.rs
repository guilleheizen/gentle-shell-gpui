//! Web apps run as real tiny `sh` programs.

#[cfg(unix)]
pub(crate) use running::*;

#[cfg(unix)]
mod running {
    use std::path::Path;
    use std::time::Duration;

    use gentle_core::web_app::WebAppConfig;
    use gpui_kit::{AppContext as _, Entity, TestAppContext};

    use super::super::{Failure, WebAppView, WebApps};

    /// A ready line announcing `url`.
    pub(crate) fn ready(url: &str) -> String {
        format!(r#"{{"schema":"gentle-shell.web-app/v1","url":"{url}","extra":1}}"#)
    }

    /// Web app `id` running `script` in `sh`, with `arg` as its `$0`.
    pub(crate) fn sh(id: &str, script: &str, arg: &Path) -> WebAppConfig {
        WebAppConfig {
            id: id.into(),
            title: format!("{id} title"),
            command: vec![
                "/bin/sh".into(),
                "-c".into(),
                script.into(),
                arg.display().to_string(),
            ],
            cwd: None,
            icon: None,
        }
    }

    /// Make `configs` the app's web apps. The programs' threads are real,
    /// so the test scheduler must accept activity from them.
    pub(crate) fn start(cx: &mut TestAppContext, configs: Vec<WebAppConfig>) -> Entity<WebApps> {
        cx.executor().allow_parking();
        cx.update(|cx| super::super::start(configs, cx))
    }

    /// Run until `done` holds for `view` (its program's threads are real).
    pub(crate) fn settle(
        view: &Entity<WebAppView>,
        cx: &mut TestAppContext,
        what: &str,
        done: impl Fn(&WebAppView) -> bool,
    ) {
        for _ in 0..1000 {
            cx.run_until_parked();
            if view.read_with(cx, |view, _| done(view)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("timed out waiting for {what}");
    }

    pub(crate) fn alive(pid: &str) -> bool {
        std::process::Command::new("kill")
            .args(["-0", pid])
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success()
    }

    pub(crate) fn wait_dead(pid: &str) -> bool {
        for _ in 0..300 {
            if !alive(pid) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }

    /// The pid `path` holds once the program wrote it.
    pub(crate) fn pid_in(path: &Path) -> String {
        for _ in 0..500 {
            if let Ok(text) = std::fs::read_to_string(path)
                && text.ends_with('\n')
            {
                return text.trim().to_string();
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("no pid in {}", path.display());
    }

    /// Kills `pids` with SIGKILL after `after`, unless the returned flag
    /// is set first: a hung stop then ends, so the test fails instead of
    /// hanging (and pids that may have been reused are never touched).
    pub(crate) fn watchdog(
        pids: Vec<String>,
        after: Duration,
    ) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
        use std::sync::atomic::{AtomicBool, Ordering};
        let done = std::sync::Arc::new(AtomicBool::new(false));
        let cancelled = done.clone();
        std::thread::spawn(move || {
            std::thread::sleep(after);
            if !cancelled.load(Ordering::SeqCst) {
                for pid in pids {
                    let _ = std::process::Command::new("kill")
                        .args(["-KILL", &pid])
                        .status();
                }
            }
        });
        done
    }

    /// A web app that ignores SIGTERM, as does the child it starts; it
    /// writes both pids to `$0` and announces a local page.
    pub(crate) fn deaf(id: &str, pids: &Path) -> WebAppConfig {
        let script = format!(
            "trap '' TERM; sleep 600 & echo $$ $! > \"$0\"; printf '%s\\n' '{}'; wait",
            ready("http://127.0.0.1:4321/")
        );
        sh(id, &script, pids)
    }

    /// The pids `path` lists once the program wrote them.
    pub(crate) fn pids_in(path: &Path) -> Vec<String> {
        pid_in(path)
            .split_whitespace()
            .map(str::to_string)
            .collect()
    }

    fn open(cx: &mut TestAppContext, config: WebAppConfig) -> Entity<WebAppView> {
        let id = config.id.clone();
        start(cx, vec![config]);
        cx.new(|cx| WebAppView::new(id, cx))
    }

    /// S3: lines before the ready line are skipped; its url is the page,
    /// with extra keys ignored; the tab is called by its title.
    #[gpui_kit::test]
    fn the_ready_line_gives_the_page(cx: &mut TestAppContext) {
        let dir = crate::TestDir::new();
        let script = format!(
            "echo starting; echo '{{\"schema\":\"other\",\"url\":\"http://127.0.0.1:1/\"}}'; \
             printf '%s\\n' '{}'; exec sleep 600",
            ready("http://127.0.0.1:4321/t0k3n/")
        );
        let view = open(cx, sh("wiki", &script, &dir.0));
        assert_eq!(view.read_with(cx, |v, _| v.title()), "wiki title");
        settle(&view, cx, "the page", |v| v.url().is_some());
        assert_eq!(
            view.read_with(cx, |v, _| v.url().map(str::to_string)),
            Some("http://127.0.0.1:4321/t0k3n/".into())
        );
    }

    /// S3: a page not on this machine is never shown; the failure names it.
    #[gpui_kit::test]
    fn a_remote_url_is_refused(cx: &mut TestAppContext) {
        let dir = crate::TestDir::new();
        let script = format!(
            "printf '%s\\n' '{}'; exec sleep 600",
            ready("http://example.com:80/")
        );
        let view = open(cx, sh("wiki", &script, &dir.0));
        settle(&view, cx, "the refusal", |v| v.failure().is_some());
        view.read_with(cx, |v, cx| {
            assert_eq!(
                v.failure(),
                Some(&Failure::Refused("http://example.com:80/".into()))
            );
            assert!(v.url().is_none());
            let text = WebAppView::failure_text(v.failure().unwrap(), cx);
            assert!(text.ends_with("http://example.com:80/"), "{text}");
        });
    }

    /// S3: an exit without a url fails with its last stderr lines, or says
    /// it exited without a URL; Retry starts it again.
    #[gpui_kit::test]
    fn an_exit_without_a_url_fails_with_why(cx: &mut TestAppContext) {
        let dir = crate::TestDir::new();
        let runs = dir.0.join("runs");
        let script = "echo x >> \"$0\"; echo 'port taken' >&2; exit 3";
        let view = open(cx, sh("wiki", script, &runs));
        settle(&view, cx, "the failure", |v| v.failure().is_some());
        assert_eq!(
            view.read_with(cx, |v, _| v.failure().cloned()),
            Some(Failure::Exited(Some("port taken".into())))
        );
        view.update(cx, |v, cx| v.start(cx));
        settle(&view, cx, "the second failure", |v| v.failure().is_some());
        assert_eq!(std::fs::read_to_string(&runs).unwrap(), "x\nx\n", "retried");

        let quiet = open(cx, sh("quiet", "exit 0", &dir.0));
        settle(&quiet, cx, "the failure", |v| v.failure().is_some());
        quiet.read_with(cx, |v, cx| {
            assert_eq!(v.failure(), Some(&Failure::Exited(None)));
            let text = WebAppView::failure_text(v.failure().unwrap(), cx);
            assert_eq!(text, "It exited without a URL.");
        });
    }

    /// S3: the program runs while its view exists and is stopped with it.
    #[gpui_kit::test]
    fn dropping_the_view_stops_the_program(cx: &mut TestAppContext) {
        let dir = crate::TestDir::new();
        let pid = dir.0.join("pid");
        let script = format!(
            "echo $$ > \"$0\"; printf '%s\\n' '{}'; exec sleep 600",
            ready("http://localhost:4321/")
        );
        let view = open(cx, sh("wiki", &script, &pid));
        settle(&view, cx, "the page", |v| v.url().is_some());
        let pid = pid_in(&pid);
        assert!(alive(&pid));
        let weak = view.downgrade();
        drop(view);
        cx.update(|_| {});
        cx.run_until_parked();
        assert!(weak.upgrade().is_none(), "the view is still held");
        assert!(wait_dead(&pid), "{pid} outlived its tab");
    }

    /// S3: a program that ignores SIGTERM (and leaves it ignored for its
    /// children) never hangs the app: dropping its view returns at once,
    /// and the program and what it started are killed shortly after.
    #[gpui_kit::test]
    fn a_program_ignoring_sigterm_is_killed_without_blocking(cx: &mut TestAppContext) {
        use std::sync::atomic::Ordering;
        let dir = crate::TestDir::new();
        let file = dir.0.join("pids");
        let view = open(cx, deaf("deaf", &file));
        settle(&view, cx, "the page", |v| v.url().is_some());
        let pids = pids_in(&file);
        assert!(pids.iter().all(|pid| alive(pid)));
        let done = watchdog(pids.clone(), Duration::from_secs(10));
        let started = std::time::Instant::now();
        drop(view);
        cx.update(|_| {});
        let elapsed = started.elapsed();
        done.store(true, Ordering::SeqCst);
        assert!(
            elapsed < Duration::from_secs(1),
            "the drop blocked {elapsed:?}"
        );
        for pid in &pids {
            assert!(wait_dead(pid), "{pid} survived its view");
        }
    }

    /// The spawn path leaves SIGTERM at its default: a plain program stops
    /// on it (what `TIED`'s watcher sends when the tab closes).
    #[gpui_kit::test]
    fn the_program_starts_with_sigterm_at_its_default(cx: &mut TestAppContext) {
        let dir = crate::TestDir::new();
        let pid = dir.0.join("pid");
        let script = format!(
            "echo $$ > \"$0\"; printf '%s\\n' '{}'; exec sleep 600",
            ready("http://127.0.0.1:4321/")
        );
        let view = open(cx, sh("plain", &script, &pid));
        settle(&view, cx, "the page", |v| v.url().is_some());
        let pid = pid_in(&pid);
        std::process::Command::new("kill")
            .args(["-TERM", &pid])
            .status()
            .unwrap();
        assert!(wait_dead(&pid), "{pid} ignored SIGTERM");
        drop(view);
    }

    /// S9: a web app's tab is drawn with its configured icon (the one its
    /// rail icon paints); with none, an invalid one, an unknown id or
    /// another pane kind, nothing replaces the kind's icon.
    #[gpui_kit::test]
    fn a_web_app_tab_shows_its_configured_icon(cx: &mut TestAppContext) {
        use crate::shared::pane::PaneKind;
        let dir = crate::TestDir::new();
        let tower = dir.0.join("tower.svg");
        std::fs::write(
            &tower,
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M4 4h16v16H4z"/></svg>"#,
        )
        .unwrap();
        let bad = dir.0.join("bad.svg");
        std::fs::write(&bad, "not an svg").unwrap();
        let mut with = sh("tower", "exit 0", &dir.0);
        with.icon = Some(tower);
        let mut invalid = sh("bad", "exit 0", &dir.0);
        invalid.icon = Some(bad);
        let apps = start(cx, vec![with, invalid, sh("plain", "exit 0", &dir.0)]);
        let loaded = |cx: &mut TestAppContext| {
            apps.read_with(cx, |apps, _| apps.get("tower").and_then(|app| app.icon()))
        };
        for _ in 0..500 {
            cx.run_until_parked();
            if loaded(cx).is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let rail = loaded(cx).expect("the rail icon loads");
        let tab = |kind, id: &str, cx: &mut TestAppContext| {
            cx.update(|cx| super::super::tab_icon(kind, Some(Path::new(id)), cx))
        };
        assert_eq!(tab(PaneKind::WebApp, "tower", cx), Some(rail));
        assert_eq!(tab(PaneKind::WebApp, "bad", cx), None, "invalid");
        assert_eq!(tab(PaneKind::WebApp, "plain", cx), None, "no icon");
        assert_eq!(tab(PaneKind::WebApp, "gone", cx), None, "unknown id");
        assert_eq!(tab(PaneKind::Terminal, "tower", cx), None, "other kind");
        assert_eq!(
            cx.update(|cx| super::super::tab_icon(PaneKind::WebApp, None, cx)),
            None,
            "no id"
        );
    }

    /// S3: a web app `webApps` no longer names fails instead of running.
    #[gpui_kit::test]
    fn an_unknown_id_fails(cx: &mut TestAppContext) {
        start(cx, Vec::new());
        let view = cx.new(|cx| WebAppView::new("gone".into(), cx));
        assert_eq!(
            view.read_with(cx, |v, _| v.failure().cloned()),
            Some(Failure::Unknown("gone".into()))
        );
    }
}
