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
