//! Panel providers: programs named in `settings.json`'s `panelProviders`
//! that the app runs for as long as it runs, one each for every window.
//! Each prints `gentle-shell.panel/v1` panels as JSON lines on stdout and
//! reads `{"type":"action","id":"…"}` lines on stdin when one of its
//! buttons is clicked (`gentle_core::panel_provider`,
//! `docs/integrations.md#panel-providers`). Their icons sit in the right
//! rail of every window, after the built-in tools; the panel itself is the
//! extension panel dock (`features/extension_panels`).

mod process;

use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gentle_core::extension_panel::Panel;
use gentle_core::panel_provider::{self as core, Backoff, ProviderConfig};
use gpui_kit::*;

use process::{Event, Process};

/// The longest quitting waits on providers: the app's quit handlers block.
const QUIT_WAIT: Duration = Duration::from_secs(2);
/// How long a provider may clean up after SIGTERM before it is killed.
const STOP_GRACE: Duration = Duration::from_millis(1500);

/// Where a provider is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    /// Started, with no panel since.
    Starting,
    Running,
    /// It exited; it starts again after the backoff.
    Restarting,
    /// It exited too often; it stays stopped until the app restarts. Its
    /// last stderr line, if any.
    Failed(Option<String>),
}

impl State {
    /// The catalog key that names it.
    pub fn label_key(&self) -> &'static str {
        match self {
            Self::Starting => "panel_providers.state.starting",
            Self::Running => "panel_providers.state.running",
            Self::Restarting => "panel_providers.state.restarting",
            Self::Failed(_) => "panel_providers.state.failed",
        }
    }
}

pub struct Provider {
    config: ProviderConfig,
    state: State,
    panel: Option<Rc<Panel>>,
    process: Option<Process>,
    started: Instant,
    backoff: Backoff,
    last_stderr: Option<String>,
    _events: Task<()>,
    _restart: Task<()>,
}

impl Provider {
    pub fn id(&self) -> &str {
        &self.config.id
    }

    pub fn state(&self) -> &State {
        &self.state
    }

    pub fn panel(&self) -> Option<Rc<Panel>> {
        self.panel.clone()
    }

    /// The name its rail icon and the Integrations list show: its panel's
    /// title, else its id.
    pub fn title(&self) -> SharedString {
        self.panel
            .as_ref()
            .map_or_else(|| self.config.id.clone(), |panel| panel.title.clone())
            .into()
    }

    /// The program it runs, as Integrations lists it.
    pub fn command_line(&self) -> String {
        self.config.command.join(" ")
    }

    /// Whether its actions can be sent now.
    pub fn accepts_actions(&self) -> bool {
        self.state == State::Running && self.process.is_some()
    }
}

pub struct Providers {
    list: Vec<Provider>,
    quitting: bool,
    /// [`Self::quitting`] for the threads that start programs: one that
    /// starts after quitting began is stopped there and then.
    quit_flag: Arc<AtomicBool>,
    _quit: Subscription,
}

struct ProvidersGlobal(Entity<Providers>);

impl Global for ProvidersGlobal {}

/// The app's providers, when `settings.json` names any.
pub fn providers(cx: &App) -> Option<Entity<Providers>> {
    cx.try_global::<ProvidersGlobal>()
        .map(|global| global.0.clone())
}

/// Start the providers `settings.json` names (read once: no hot reload).
pub fn init(cx: &mut App) {
    let Some(path) = crate::shared::themes::store_path() else {
        return;
    };
    let Some(value) = crate::shared::themes::read_key(&path, core::SETTINGS_KEY) else {
        return;
    };
    start(core::configs(&value), cx);
}

/// Start `configs` as the app's providers.
pub fn start(configs: Vec<ProviderConfig>, cx: &mut App) -> Entity<Providers> {
    let entity = cx.new(|cx| Providers::new(configs, cx));
    cx.set_global(ProvidersGlobal(entity.clone()));
    entity
}

impl Providers {
    fn new(configs: Vec<ProviderConfig>, cx: &mut Context<Self>) -> Self {
        let list = configs
            .into_iter()
            .map(|config| Provider {
                config,
                state: State::Starting,
                panel: None,
                process: None,
                started: Instant::now(),
                backoff: Backoff::default(),
                last_stderr: None,
                _events: Task::ready(()),
                _restart: Task::ready(()),
            })
            .collect::<Vec<_>>();
        let mut this = Self {
            list,
            quitting: false,
            quit_flag: Arc::default(),
            _quit: cx.on_app_quit(|this, _| {
                this.quit();
                async {}
            }),
        };
        for index in 0..this.list.len() {
            this.launch(index, cx);
        }
        this
    }

    pub fn list(&self) -> &[Provider] {
        &self.list
    }

    pub fn get(&self, id: &str) -> Option<&Provider> {
        self.list.iter().find(|provider| provider.config.id == id)
    }

    /// Start provider `index`'s program and follow what it prints.
    fn launch(&mut self, index: usize, cx: &mut Context<Self>) {
        let (events, received) = async_channel::unbounded();
        let provider = &mut self.list[index];
        provider.state = State::Starting;
        provider.started = Instant::now();
        let config = provider.config.clone();
        let quit_flag = self.quit_flag.clone();
        provider._events = cx.spawn(async move |this, cx| {
            let spawned = cx
                .background_executor()
                .spawn(async move {
                    let process = Process::spawn(&config, events)?;
                    if quit_flag.load(Ordering::SeqCst) {
                        // Dropping it kills it with its group.
                        drop(process);
                        return Err("the app is quitting".to_string());
                    }
                    Ok(process)
                })
                .await;
            let started = this.update(cx, |this, cx| match spawned {
                // Quitting began while it started: never keep it.
                Ok(process) if this.quitting => {
                    drop(process);
                    false
                }
                Ok(process) => {
                    this.list[index].process = Some(process);
                    true
                }
                Err(error) => {
                    this.list[index].last_stderr = core::stderr_line(error.as_bytes());
                    this.exited(index, cx);
                    false
                }
            });
            if !matches!(started, Ok(true)) {
                return;
            }
            while let Ok(event) = received.recv().await {
                let exited = matches!(event, Event::Exited);
                if this
                    .update(cx, |this, cx| this.apply(index, event, cx))
                    .is_err()
                    || exited
                {
                    return;
                }
            }
        });
        cx.notify();
        cx.refresh_windows();
    }

    fn apply(&mut self, index: usize, event: Event, cx: &mut Context<Self>) {
        let provider = &mut self.list[index];
        match event {
            Event::Panel(panel) => {
                let titled = provider.panel.as_ref().map(|old| &old.title) != Some(&panel.title);
                let changed = provider.panel.as_deref() != Some(&panel);
                let started = provider.state != State::Running;
                provider.state = State::Running;
                if changed {
                    provider.panel = Some(Rc::new(panel));
                }
                if changed || started {
                    cx.notify();
                }
                // The rail of every window names it by its title.
                if titled || started {
                    cx.refresh_windows();
                }
            }
            Event::Stderr(line) => {
                eprintln!("panel provider {}: {line}", provider.config.id);
                provider.last_stderr = Some(line);
            }
            Event::Exited => self.exited(index, cx),
        }
    }

    /// Provider `index` exited: start it again after the backoff, or leave
    /// it failed.
    fn exited(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.quitting {
            return;
        }
        let provider = &mut self.list[index];
        provider.process = None;
        let now = Instant::now();
        let ran = now.saturating_duration_since(provider.started);
        match provider.backoff.exited(now, ran) {
            Some(wait) => {
                provider.state = State::Restarting;
                provider._restart = cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(wait).await;
                    let _ = this.update(cx, |this, cx| {
                        if !this.quitting {
                            this.launch(index, cx);
                        }
                    });
                });
            }
            None => provider.state = State::Failed(provider.last_stderr.clone()),
        }
        cx.notify();
        cx.refresh_windows();
    }

    /// Action `action` of provider `id`'s panel was clicked: tell it.
    /// False when it isn't running (the button is disabled then).
    pub fn send_action(&mut self, id: &str, action: &str) -> bool {
        let Some(provider) = self.list.iter().find(|provider| provider.config.id == id) else {
            return false;
        };
        provider.accepts_actions()
            && provider
                .process
                .as_ref()
                .is_some_and(|process| process.send(core::action_message(action)))
    }

    /// The app is quitting: stop every provider and what it started, all
    /// at once and for at most [`QUIT_WAIT`].
    pub(crate) fn quit(&mut self) {
        self.quitting = true;
        self.quit_flag.store(true, Ordering::SeqCst);
        let (done, all_done) = std::sync::mpsc::channel::<()>();
        for provider in &mut self.list {
            provider._restart = Task::ready(());
            if let Some(process) = provider.process.take() {
                let done = done.clone();
                std::thread::spawn(move || {
                    process.stop(STOP_GRACE);
                    drop(done);
                });
            }
        }
        drop(done);
        let _ = all_done.recv_timeout(QUIT_WAIT);
    }
}

#[cfg(test)]
pub(crate) mod tests;
