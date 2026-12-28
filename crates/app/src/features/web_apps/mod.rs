//! Web apps: local programs named in `settings.json`'s `webApps` that each
//! get a right-rail icon opening a tab of their own, as Gentle Tower does
//! (`gentle_core::web_app`, `docs/integrations.md#web-apps`). The tab runs
//! the program while it exists and shows the page it announces with one
//! `gentle-shell.web-app/v1` line on its stdout, only when that page is on
//! this machine.

use std::collections::VecDeque;
use std::io::{BufRead as _, BufReader};
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gentle_core::web_app::{self as core, ReadyLine, WebAppConfig};
use gpui_kit::component::v_flex;
use gpui_kit::*;

use crate::features::browser::WebSurface;
use crate::features::tower::{Server, drain, tied_to_stdin};
use crate::shared::button::ActionButton;
use crate::shared::language;
use crate::shared::pane::PaneKind;
use crate::shared::ui;

/// How many of its last stderr lines a failed start shows.
const STDERR_LINES: usize = 12;
/// How long a program that ended waits for its error output to close.
const STDERR_WAIT: Duration = Duration::from_secs(2);

/// One configured web app.
pub struct WebApp {
    config: WebAppConfig,
    /// The configured rail icon, when it is a valid SVG.
    icon: Option<Arc<[u8]>>,
}

impl WebApp {
    pub fn id(&self) -> &str {
        &self.config.id
    }

    pub fn title(&self) -> SharedString {
        self.config.title.clone().into()
    }

    pub fn icon(&self) -> Option<Arc<[u8]>> {
        self.icon.clone()
    }
}

/// The app's web apps, in `webApps` order; the same for every window.
pub struct WebApps {
    list: Vec<WebApp>,
}

impl WebApps {
    pub fn list(&self) -> &[WebApp] {
        &self.list
    }

    pub fn get(&self, id: &str) -> Option<&WebApp> {
        self.list.iter().find(|app| app.config.id == id)
    }
}

struct WebAppsGlobal(Entity<WebApps>);

impl Global for WebAppsGlobal {}

/// The app's web apps, when `settings.json` names any.
pub fn web_apps(cx: &App) -> Option<Entity<WebApps>> {
    cx.try_global::<WebAppsGlobal>()
        .map(|global| global.0.clone())
}

/// Web app `id`'s configuration, while `webApps` names it.
pub fn config(id: &str, cx: &App) -> Option<WebAppConfig> {
    Some(web_apps(cx)?.read(cx).get(id)?.config.clone())
}

/// The configured icon a pane of `kind` showing `path` draws instead of its
/// kind's: a web app's, once loaded and valid.
pub fn tab_icon(kind: PaneKind, path: Option<&Path>, cx: &App) -> Option<Arc<[u8]>> {
    if kind != PaneKind::WebApp {
        return None;
    }
    web_apps(cx)?.read(cx).get(&path?.to_string_lossy())?.icon()
}

/// Read the web apps `settings.json` names (once: no hot reload).
pub fn init(cx: &mut App) {
    let Some(path) = crate::shared::themes::store_path() else {
        return;
    };
    let Some(value) = crate::shared::themes::read_key(&path, core::SETTINGS_KEY) else {
        return;
    };
    let configs = core::configs(&value);
    if let Some(entries) = value.as_array()
        && entries.len() != configs.len()
    {
        eprintln!(
            "gentle-shell-gpui: {} of {} webApps entries were skipped (invalid or repeated)",
            entries.len() - configs.len(),
            entries.len()
        );
    }
    start(configs, cx);
}

/// Make `configs` the app's web apps; their icons load off the main thread.
pub fn start(configs: Vec<WebAppConfig>, cx: &mut App) -> Entity<WebApps> {
    let entity = cx.new(|cx| {
        for (index, config) in configs.iter().enumerate() {
            let Some(path) = config.icon.clone() else {
                continue;
            };
            cx.spawn(async move |this, cx| {
                let icon = cx
                    .background_executor()
                    .spawn(async move { crate::features::panel_providers::load_icon(&path) })
                    .await;
                let _ = this.update(cx, |this: &mut WebApps, cx| {
                    this.list[index].icon = icon;
                    cx.notify();
                    cx.refresh_windows();
                });
            })
            .detach();
        }
        WebApps {
            list: configs
                .into_iter()
                .map(|config| WebApp { config, icon: None })
                .collect(),
        }
    });
    cx.set_global(WebAppsGlobal(entity.clone()));
    entity
}

/// Why a start showed no page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Failure {
    /// It didn't start; the system's reason.
    Spawn(String),
    /// It announced a page that is not on this machine.
    Refused(String),
    /// It ended without a page; its last stderr lines, if any.
    Exited(Option<String>),
    /// `webApps` no longer names it.
    Unknown(String),
}

enum State {
    Starting,
    Ready {
        /// What it shows (read by the tests).
        #[cfg_attr(not(test), allow(dead_code))]
        url: String,
        surface: Entity<WebSurface>,
    },
    Failed(Failure),
}

/// The last [`STDERR_LINES`] lines `pipe` printed, read to its end on a
/// thread of its own (so the program never blocks writing to it); the
/// receiver hears when it ended.
fn follow_stderr(
    pipe: impl std::io::Read + Send + 'static,
) -> (Arc<Mutex<VecDeque<String>>>, std::sync::mpsc::Receiver<()>) {
    let tail = Arc::new(Mutex::new(VecDeque::new()));
    let (ended, done) = std::sync::mpsc::channel();
    let kept = tail.clone();
    std::thread::spawn(move || {
        let mut reader = BufReader::new(pipe);
        let mut line = Vec::new();
        while matches!(reader.read_until(b'\n', &mut line), Ok(n) if n > 0) {
            let text = String::from_utf8_lossy(&line).trim_end().to_string();
            let mut tail = kept.lock().unwrap_or_else(|e| e.into_inner());
            if tail.len() == STDERR_LINES {
                tail.pop_front();
            }
            tail.push_back(text);
            line.clear();
        }
        let _ = ended.send(());
    });
    (tail, done)
}

/// Starts `config`'s program and waits for its page (blocking: run off the
/// main thread). It runs tied to its input, so it ends with its tab.
fn serve(config: &WebAppConfig) -> Result<(Server, String), Failure> {
    let mut command = pi_rpc::command(&config.command[0]);
    command
        .args(&config.command[1..])
        .env("PATH", pi_rpc::child_path());
    if let Some(dir) = config.cwd.clone().or_else(dirs::home_dir) {
        command.current_dir(dir);
    }
    let mut child = tied_to_stdin(command)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| Failure::Spawn(format!("{}: {e}", config.command[0])))?;
    let stdin = child.stdin.take();
    let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        return Err(Failure::Spawn("no output".into()));
    };
    let (tail, ended) = follow_stderr(stderr);
    let mut stdout = BufReader::new(stdout);
    let mut line = Vec::new();
    let server = Server::new(child, stdin);
    while matches!(stdout.read_until(b'\n', &mut line), Ok(n) if n > 0) {
        match core::ready_line(&String::from_utf8_lossy(&line)) {
            Some(ReadyLine::Url(url)) => {
                drain(stdout);
                return Ok((server, url));
            }
            // Never shown.
            Some(ReadyLine::Refused(url)) => {
                server.stop();
                return Err(Failure::Refused(url));
            }
            None => line.clear(),
        }
    }
    // It ended without a page: say why, from its error output.
    server.stop();
    let _ = ended.recv_timeout(STDERR_WAIT);
    let why = tail
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .cloned()
        .collect::<Vec<_>>()
        .join("\n");
    let why = why.trim();
    Err(Failure::Exited((!why.is_empty()).then(|| why.to_string())))
}

/// A web app's tab: its program runs while the tab exists.
pub struct WebAppView {
    id: String,
    title: SharedString,
    state: State,
    server: Option<Server>,
    /// Its tab is the one on screen.
    shown: bool,
    /// A screen, dialog or popover of the window is over it.
    covered: bool,
    focus: FocusHandle,
    _start: Task<()>,
    _quit: Subscription,
}

impl Focusable for WebAppView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl WebAppView {
    /// The tab of web app `id`, started at once.
    pub fn new(id: String, cx: &mut Context<Self>) -> Self {
        // Quitting waits for the program (at most its grace), as the thread
        // a drop starts would die with the app.
        let quit = cx.on_app_quit(|this, _| {
            if let Some(server) = this.server.take() {
                server.stop();
            }
            async {}
        });
        let title = config(&id, cx).map_or_else(|| id.clone(), |config| config.title);
        let mut this = Self {
            id,
            title: title.into(),
            state: State::Starting,
            server: None,
            // The workspace shows it once its tab is on screen.
            shown: false,
            covered: false,
            focus: cx.focus_handle(),
            _start: Task::ready(()),
            _quit: quit,
        };
        this.start(cx);
        this
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        self.state = State::Starting;
        self.server = None;
        let Some(config) = config(&self.id, cx) else {
            self.state = State::Failed(Failure::Unknown(self.id.clone()));
            cx.notify();
            return;
        };
        self._start = cx.spawn(async move |this, cx| {
            let started = cx
                .background_executor()
                .spawn(async move { serve(&config) })
                .await;
            let _ = this.update(cx, |this, cx| {
                match started {
                    Ok((server, url)) => {
                        this.server = Some(server);
                        let (shown, covered) = (this.shown, this.covered);
                        let page = url.clone();
                        let surface = cx.new(|cx| {
                            let mut surface = WebSurface::new(page, None);
                            // A headless test window can't host a web view.
                            #[cfg(test)]
                            {
                                surface.placements = Some(Default::default());
                            }
                            surface.set_covered(covered, cx);
                            if !shown {
                                surface.hide(cx);
                            }
                            surface
                        });
                        this.state = State::Ready { url, surface };
                    }
                    Err(why) => this.state = State::Failed(why),
                }
                cx.notify();
            });
        });
        cx.notify();
    }

    pub fn title(&self) -> SharedString {
        self.title.clone()
    }

    /// The page it shows, once ready.
    #[cfg(test)]
    pub(crate) fn url(&self) -> Option<&str> {
        match &self.state {
            State::Ready { url, .. } => Some(url),
            _ => None,
        }
    }

    /// Why it shows no page, once failed.
    #[cfg(test)]
    pub(crate) fn failure(&self) -> Option<&Failure> {
        match &self.state {
            State::Failed(why) => Some(why),
            _ => None,
        }
    }

    /// As [`crate::features::tower::TowerView::set_shown`]: a hidden tab
    /// drops the page, anything over it only conceals it.
    pub fn set_shown(&mut self, shown: bool, covered: bool, cx: &mut Context<Self>) {
        if (shown, covered) == (self.shown, self.covered) {
            return;
        }
        let was_shown = self.shown;
        self.shown = shown;
        self.covered = covered;
        if let State::Ready { surface, .. } = &self.state {
            surface.update(cx, |surface, cx| {
                surface.set_covered(covered, cx);
                match (was_shown, shown) {
                    (false, true) => surface.show(cx),
                    (true, false) => surface.hide(cx),
                    _ => {}
                }
            });
        }
    }

    fn failure_text(why: &Failure, cx: &App) -> String {
        match why {
            Failure::Spawn(why) => why.clone(),
            Failure::Refused(url) => {
                format!("{} {url}", language::text(cx, "web_app.failed.refused"))
            }
            Failure::Exited(Some(stderr)) => stderr.clone(),
            Failure::Exited(None) => language::text(cx, "web_app.failed.no_url"),
            Failure::Unknown(id) => {
                format!("{} {id}", language::text(cx, "web_app.failed.unknown"))
            }
        }
    }
}

impl Render for WebAppView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::shared::diagnostics::render("WebAppView");
        let body = match &self.state {
            State::Ready { surface, .. } => {
                return div()
                    .track_focus(&self.focus)
                    .size_full()
                    .child(surface.clone())
                    .into_any_element();
            }
            State::Starting => v_flex()
                .id("web-app-starting")
                .debug_selector(|| "web-app-starting".into())
                .gap_3()
                .items_center()
                .child(ui::spinner(gpui_kit::component::Size::Medium, ui::muted()))
                .child(div().text_sm().text_color(ui::muted()).child(format!(
                    "{} {}…",
                    language::text(cx, "web_app.starting"),
                    self.title
                ))),
            State::Failed(why) => v_flex()
                .id("web-app-failed")
                .debug_selector(|| "web-app-failed".into())
                .gap_3()
                .items_center()
                .w_full()
                .max_w(rems(36.))
                .child(div().text_sm().text_color(ui::fg()).child(format!(
                    "{} {}",
                    self.title,
                    language::text(cx, "web_app.failed.title")
                )))
                .child(
                    div()
                        .text_size(ui::code_rems(12.))
                        .font_family(ui::mono())
                        .text_color(ui::muted())
                        .child(Self::failure_text(why, cx)),
                )
                .child(
                    ActionButton::new("web-app-retry")
                        .small()
                        .outline()
                        .label(language::text(cx, "web_app.retry"))
                        .on_click(cx.listener(|this, _, _, cx| this.start(cx))),
                ),
        };
        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .p_6()
            .child(body)
            .into_any_element()
    }
}

#[cfg(test)]
pub(crate) mod tests;
