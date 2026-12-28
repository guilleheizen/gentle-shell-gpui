//! A docked extension panel: a `gentle-shell.panel:<id>` widget of the
//! shown tab's agent (`gentle_core::extension_panel`), or a panel
//! provider's (`features/panel_providers`), drawn in the right sidebar like
//! the Agents panel. The session or the providers own the data; this view
//! follows the one the workspace hands it and draws the frame and body.
//!
//! A `kind: "page"` panel is a local page in a web view filling the body
//! (`browser::WebSurface`). It is the dock's own: no browser card, so the
//! `browser` tool and `gentle-browser` never list or reach it; its data
//! lives in a private store no other page shares; it keeps to its own
//! origin, and links elsewhere go to the app's browser ([`OpenWeb`]).

use std::rc::Rc;
use std::sync::Arc;

use gentle_core::browser::Profile;
use gentle_core::extension_panel::{Action, Body, Item, Navigation, Panel, Tone, navigation};
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::features::browser::WebSurface;
use crate::features::panel_providers::{Providers, State};
use crate::features::session::SessionView;
use crate::shared::button::ActionButton;
use crate::shared::{language, ui};

/// The panel's close button was pressed.
pub struct Close;

/// The panel's page went for another site (a link, a redirect, a new
/// window): it opens in the app's browser, never in the panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenWeb(pub String);

/// A docked panel: a provider's or the shown tab's agent's, by id. The two
/// are separate namespaces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PanelRef {
    Provider(String),
    Session(String),
}

impl PanelRef {
    pub fn id(&self) -> &str {
        match self {
            Self::Provider(id) | Self::Session(id) => id,
        }
    }

    /// The stable key its rail icon's place is saved by in a layout:
    /// `provider:<id>` or `panel:<id>`.
    pub fn key(&self) -> String {
        match self {
            Self::Provider(id) => format!("provider:{id}"),
            Self::Session(id) => format!("panel:{id}"),
        }
    }
}

/// The bundled icon a panel names, else the extensions' puzzle piece.
pub fn icon(name: Option<&str>) -> IconName {
    name.and_then(crate::features::genui::bundled_icon)
        .unwrap_or(IconName::Puzzle)
}

/// A provider's rail icon: its configured SVG, painted as a mask like the
/// bundled icons, else the puzzle piece.
pub fn provider_icon(svg: Option<&Arc<[u8]>>) -> Icon {
    match svg {
        Some(svg) => Icon::default().data(svg),
        None => Icon::new(IconName::Puzzle),
    }
}

/// Where the shown panel comes from.
enum Source {
    Session(WeakEntity<SessionView>),
    Provider(Entity<Providers>),
}

/// What a render draws: the panel, and what its actions do.
struct Shown {
    panel: Option<std::rc::Rc<Panel>>,
    origin: Origin,
}

enum Origin {
    Session(Entity<SessionView>),
    Provider {
        providers: Entity<Providers>,
        state: State,
        ready: bool,
        icon: Option<Arc<[u8]>>,
        logo: Option<Arc<Image>>,
    },
}

/// A page panel's web view, for the URL its panel names.
struct PageView {
    /// The URL as the panel names it: a new one starts a new page.
    url: String,
    surface: Entity<WebSurface>,
    /// Hands what the page leaves for to [`OpenWeb`].
    _leaving: Task<()>,
}

pub struct ExtensionPanelDock {
    id: String,
    source: Option<Source>,
    _observe: Option<Subscription>,
    page: Option<PageView>,
    /// The dock is on screen (see [`Self::set_shown`]).
    shown: bool,
    /// Something is drawn over it.
    covered: bool,
}

impl Default for ExtensionPanelDock {
    fn default() -> Self {
        Self {
            id: String::new(),
            source: None,
            _observe: None,
            page: None,
            shown: true,
            covered: false,
        }
    }
}

impl EventEmitter<Close> for ExtensionPanelDock {}
impl EventEmitter<OpenWeb> for ExtensionPanelDock {}

impl ExtensionPanelDock {
    pub fn new(id: String) -> Self {
        Self {
            id,
            ..Default::default()
        }
    }

    /// Where the dock is: `shown` while the right sidebar draws it,
    /// `covered` while a screen, dialog, popover or toast is over it. A
    /// page's web view is native and draws above everything, so it hides
    /// while covered and ends (its web process too) while not shown; shown
    /// again, it loads its panel's URL afresh.
    pub fn set_shown(&mut self, shown: bool, covered: bool, cx: &mut Context<Self>) {
        if (self.shown, self.covered) == (shown, covered) {
            return;
        }
        (self.shown, self.covered) = (shown, covered);
        if let Some(page) = &self.page {
            Self::place_page(&page.surface, shown, covered, cx);
        }
    }

    fn place_page(surface: &Entity<WebSurface>, shown: bool, covered: bool, cx: &mut App) {
        surface.update(cx, |surface, cx| {
            if shown {
                surface.show(cx);
                surface.set_covered(covered, cx);
            } else {
                surface.hide(cx);
            }
        });
    }

    /// The web view for `url`, made when the panel names another URL (or
    /// none was). A page of another kind or none drops it.
    fn sync_page(
        &mut self,
        url: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Option<Entity<WebSurface>> {
        let Some(url) = url else {
            self.page = None;
            return None;
        };
        if let Some(page) = self.page.as_ref().filter(|page| page.url == url) {
            return Some(page.surface.clone());
        }
        let (leaving, left) = async_channel::unbounded::<String>();
        let origin = url.to_string();
        let guard: crate::features::browser::NavigationGuard = {
            let leaving = leaving.clone();
            Rc::new(move |target: &str| match navigation(&origin, target) {
                Navigation::Stay => true,
                Navigation::Leave(target) => {
                    let _ = leaving.try_send(target);
                    false
                }
                Navigation::Block => false,
            })
        };
        let surface = cx.new(|cx| {
            let mut surface = WebSurface::new(url.to_string(), None);
            surface.set_profile(Profile::Private, cx);
            surface.guard_navigation(guard);
            // New windows (`target="_blank"`, `window.open`) come here too.
            surface.follow_popups(leaving);
            surface
        });
        Self::place_page(&surface, self.shown, self.covered, cx);
        let origin = url.to_string();
        let weak_surface = surface.downgrade();
        let task = cx.spawn(async move |this, cx| {
            while let Ok(target) = left.recv().await {
                let gone = this.update(cx, |_, cx| match navigation(&origin, &target) {
                    // A new window on the page's own origin opens in place.
                    Navigation::Stay => {
                        let _ = weak_surface.update(cx, |surface, cx| surface.load(target, cx));
                    }
                    Navigation::Leave(target) => cx.emit(OpenWeb(target)),
                    Navigation::Block => {}
                });
                if gone.is_err() {
                    return;
                }
            }
        });
        self.page = Some(PageView {
            url: url.to_string(),
            surface: surface.clone(),
            _leaving: task,
        });
        Some(surface)
    }

    /// Show panel `id` of `session`, redrawn as the session changes.
    pub fn follow(&mut self, session: Entity<SessionView>, id: &str, cx: &mut Context<Self>) {
        let same = matches!(&self.source,
            Some(Source::Session(weak)) if weak.entity_id() == session.entity_id());
        if same && self.id == id {
            return;
        }
        if !same {
            self._observe = Some(cx.observe(&session, |_, _, cx| cx.notify()));
            self.source = Some(Source::Session(session.downgrade()));
        }
        self.id = id.to_string();
        cx.notify();
    }

    /// Show provider `id`'s panel, redrawn as the providers change.
    pub fn follow_provider(
        &mut self,
        providers: Entity<Providers>,
        id: &str,
        cx: &mut Context<Self>,
    ) {
        let same = matches!(&self.source,
            Some(Source::Provider(entity)) if entity.entity_id() == providers.entity_id());
        if same && self.id == id {
            return;
        }
        if !same {
            self._observe = Some(cx.observe(&providers, |_, _, cx| cx.notify()));
            self.source = Some(Source::Provider(providers));
        }
        self.id = id.to_string();
        cx.notify();
    }

    /// What the body shows as a page: `Some(Some(url))` a page,
    /// `Some(None)` a refused URL, `None` no page. A page shows while its
    /// provider runs: one that is starting again names a server that is
    /// gone, and its next line names the new one.
    fn page_of(panel: Option<&Panel>, running: bool) -> Option<Option<&str>> {
        match panel.map(|panel| &panel.body) {
            Some(Body::Page { url }) if running => Some(url.as_deref()),
            _ => None,
        }
    }

    /// The panel shows a page now (a refused URL's error is no page): the
    /// right sidebar is then at least as wide as the Devices dock (P9).
    pub fn shows_page(&self, cx: &App) -> bool {
        let Some(shown) = self.shown(cx) else {
            return false;
        };
        let running = match &shown.origin {
            Origin::Provider { state, .. } => *state == State::Running,
            Origin::Session(_) => true,
        };
        matches!(
            Self::page_of(shown.panel.as_deref(), running),
            Some(Some(_))
        )
    }

    fn shown(&self, cx: &App) -> Option<Shown> {
        match self.source.as_ref()? {
            Source::Session(weak) => {
                let session = weak.upgrade()?;
                let panel = session.read(cx).extension_panel(&self.id);
                Some(Shown {
                    panel,
                    origin: Origin::Session(session),
                })
            }
            Source::Provider(providers) => {
                let provider = providers.read(cx).get(&self.id)?;
                Some(Shown {
                    panel: provider.panel(),
                    origin: Origin::Provider {
                        providers: providers.clone(),
                        state: provider.state().clone(),
                        ready: provider.accepts_actions(),
                        icon: provider.icon(),
                        logo: provider.logo(),
                    },
                })
            }
        }
    }

    /// One action's button: an agent's runs its registered `/command`, a
    /// provider's sends its id back; one of the other form is disabled.
    fn render_action(
        &self,
        selector: String,
        action: &Action,
        origin: &Origin,
        cx: &App,
    ) -> ActionButton {
        let button = ActionButton::new(SharedString::from(selector.clone()))
            .debug_selector(move || selector)
            .xsmall()
            .label(action.label.clone());
        match origin {
            Origin::Session(session) => {
                let command = action.command.clone();
                let ready = command
                    .as_deref()
                    .is_some_and(|command| session.read(cx).panel_command_ready(command));
                let session = session.downgrade();
                button.disabled(!ready).on_click(move |_, _, cx| {
                    if let Some(command) = &command {
                        let _ = session
                            .update(cx, |session, cx| session.run_panel_command(command, cx));
                    }
                })
            }
            Origin::Provider {
                providers, ready, ..
            } => {
                let target = action.id.clone();
                let providers = providers.clone();
                let id = self.id.clone();
                button
                    .disabled(!ready || target.is_none())
                    .on_click(move |_, _, cx| {
                        if let Some(target) = &target {
                            providers.update(cx, |providers, _| {
                                providers.send_action(&id, target);
                            });
                        }
                    })
            }
        }
    }

    fn render_item(
        &self,
        key: (usize, usize),
        item: &Item,
        origin: &Origin,
        cx: &App,
    ) -> AnyElement {
        let tone = match item.tone {
            Tone::Normal | Tone::Muted => None,
            Tone::Success => Some(ui::success()),
            Tone::Warning => Some(ui::warning()),
            Tone::Danger => Some(ui::danger()),
        };
        let label = if item.tone == Tone::Muted {
            ui::muted()
        } else {
            ui::fg()
        };
        let actions = item.actions.iter().enumerate().map(|(n, action)| {
            let selector = format!("extension-panel-action-{}-{}-{n}", key.0, key.1);
            self.render_action(selector, action, origin, cx)
        });
        v_flex()
            .gap_1()
            .px_3()
            .py_2()
            .rounded_lg()
            .bg(ui::surface())
            .child(
                h_flex()
                    .gap_2()
                    .min_w_0()
                    .when_some(tone, |d, tone| {
                        d.child(
                            div()
                                .flex_none()
                                .size(rems(6. / 16.))
                                .rounded_full()
                                .bg(tone),
                        )
                    })
                    .child(
                        div()
                            .min_w_0()
                            .text_sm()
                            .text_color(label)
                            .child(item.label.clone()),
                    ),
            )
            .when_some(item.detail.clone(), |d, detail| {
                d.child(div().text_xs().text_color(ui::muted()).child(detail))
            })
            .when(!item.actions.is_empty(), |d| {
                d.child(h_flex().pt_1().gap_1().flex_wrap().children(actions))
            })
            .into_any_element()
    }

    fn render_sections(&self, panel: &Panel, origin: &Origin, cx: &App) -> Vec<AnyElement> {
        let Body::Items(sections) = &panel.body else {
            return Vec::new();
        };
        sections
            .iter()
            .enumerate()
            .map(|(s, section)| {
                v_flex()
                    .gap_1p5()
                    .when_some(section.title.clone(), |d, title| {
                        d.child(ui::section_label(title))
                    })
                    .children(
                        section
                            .items
                            .iter()
                            .enumerate()
                            .map(|(i, item)| self.render_item((s, i), item, origin, cx)),
                    )
                    .into_any_element()
            })
            .collect()
    }

    /// A page panel whose URL was refused: why nothing loads.
    fn render_refused(cx: &App) -> AnyElement {
        div()
            .debug_selector(|| "extension-panel-page-refused".into())
            .px_3()
            .py_2()
            .rounded_lg()
            .bg(ui::surface())
            .text_sm()
            .text_color(ui::danger())
            .child(language::text(cx, "extension_panel.page_refused"))
            .into_any_element()
    }

    /// A provider that isn't running: what it is doing, and for a failed
    /// one its last stderr line.
    fn render_state(state: &State, cx: &App) -> Option<AnyElement> {
        if *state == State::Running {
            return None;
        }
        let (color, reason) = match state {
            State::Failed(reason) => (ui::danger(), reason.clone()),
            _ => (ui::muted(), None),
        };
        Some(
            v_flex()
                .debug_selector(|| "panel-provider-state".into())
                .gap_1()
                .px_3()
                .py_2()
                .rounded_lg()
                .bg(ui::surface())
                .child(
                    div()
                        .text_sm()
                        .text_color(color)
                        .child(language::text(cx, state.label_key())),
                )
                .when_some(reason, |d, reason| {
                    d.child(
                        div()
                            .debug_selector(|| "panel-provider-stderr".into())
                            .text_xs()
                            .text_color(ui::muted())
                            .child(reason),
                    )
                })
                .into_any_element(),
        )
    }
}

impl Render for ExtensionPanelDock {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::shared::diagnostics::render("ExtensionPanelDock");
        let hide = language::text(cx, "extension_panel.hide");
        let shown = self.shown(cx);
        let panel = shown.as_ref().and_then(|shown| shown.panel.clone());
        let title = panel
            .as_ref()
            .map(|panel| panel.title.clone())
            .unwrap_or_else(|| self.id.clone());
        let description = panel.as_ref().and_then(|panel| panel.description.clone());
        let (header_icon, logo, state) = match shown.as_ref().map(|shown| &shown.origin) {
            Some(Origin::Provider {
                icon, logo, state, ..
            }) => (
                provider_icon(icon.as_ref()),
                logo.clone(),
                Some(state.clone()),
            ),
            _ => (
                Icon::new(icon(panel.as_ref().and_then(|panel| panel.icon.as_deref()))),
                None,
                None,
            ),
        };
        let running = state.as_ref().is_none_or(|state| *state == State::Running);
        let page = Self::page_of(panel.as_deref(), running);
        let surface = self.sync_page(page.flatten(), cx);
        let mut blocks = Vec::new();
        if let Some(state) = &state {
            blocks.extend(Self::render_state(state, cx));
        }
        if let (Some(shown), Some(panel)) = (&shown, &panel) {
            blocks.extend(self.render_sections(panel, &shown.origin, cx));
        }
        if page == Some(None) {
            blocks.push(Self::render_refused(cx));
        }
        let empty = page.is_none()
            && panel.as_ref().is_none_or(|panel| match &panel.body {
                Body::Items(sections) => sections.iter().all(|section| section.items.is_empty()),
                Body::Page { .. } => false,
            });
        let body = if let Some(surface) = surface {
            div()
                .debug_selector(|| "extension-panel-page".into())
                .flex_1()
                .min_h_0()
                .size_full()
                .child(surface)
                .into_any_element()
        } else if empty && running {
            v_flex()
                .pt_10()
                .px_4()
                .items_center()
                .gap_2()
                .child(header_icon.clone().text_color(ui::faint()))
                .child(
                    div()
                        .text_sm()
                        .text_center()
                        .text_color(ui::muted())
                        .child(language::text(cx, "extension_panel.empty")),
                )
                .into_any_element()
        } else {
            v_flex()
                .id("extension-panel-body")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px_4()
                .py_3()
                .gap_4()
                .children(blocks)
                .into_any_element()
        };
        let mark = match logo {
            Some(logo) => div()
                .debug_selector(|| "extension-panel-logo".into())
                .flex_none()
                .size(rems(28. / 16.))
                .child(img(logo).size_full().object_fit(ObjectFit::Contain))
                .into_any_element(),
            None => header_icon
                .small()
                .text_color(ui::muted())
                .into_any_element(),
        };
        v_flex()
            .debug_selector(|| "extension-panel-dock".into())
            .size_full()
            .min_h_0()
            .child(
                ui::screen_header()
                    .child(mark)
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .text_base()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(ui::fg())
                                    .child(title),
                            )
                            .when_some(description, |d, description| {
                                d.child(
                                    div()
                                        .debug_selector(|| "extension-panel-description".into())
                                        .text_xs()
                                        .text_color(ui::muted())
                                        .child(description),
                                )
                            }),
                    )
                    .child(
                        ActionButton::new("extension-panel-close")
                            .debug_selector(|| "extension-panel-close".into())
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::X))
                            .tooltip(hide)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(Close))),
                    ),
            )
            .child(div().flex_1().min_h_0().flex().flex_col().child(body))
    }
}

/// A page panel in the dock, from a real provider (a tiny `sh` program).
#[cfg(all(test, unix))]
mod tests {
    use std::cell::RefCell;
    use std::path::Path;

    use gentle_core::browser::Profile;
    use gentle_core::extension_panel::Body;
    use gentle_core::panel_provider::ProviderConfig;
    use gpui_kit::{Entity, TestAppContext, VisualTestContext};

    use super::{ExtensionPanelDock, OpenWeb, Rc, WebSurface};
    use crate::features::panel_providers::Providers;
    use crate::features::panel_providers::tests::{page_line, panel_line, settle, sh, start};

    const PAGE: &str = "http://127.0.0.1:8123/#t=abc";

    fn drawn(cx: &mut VisualTestContext, selector: &'static str) -> bool {
        cx.run_until_parked();
        cx.debug_bounds(selector).is_some()
    }

    /// A provider that prints `first`, then `then` once `$0` exists.
    fn switching(first: &str, then: &str, flag: &Path) -> ProviderConfig {
        let script = format!(
            "printf '%s\\n' '{first}'; while [ ! -e \"$0\" ]; do sleep 0.02; done; \
             printf '%s\\n' '{then}'; exec sleep 600"
        );
        sh("p", &script, flag)
    }

    /// The dock in a window of its own, following provider `p`'s first panel.
    fn docked(
        config: ProviderConfig,
        cx: &mut TestAppContext,
    ) -> (
        Entity<Providers>,
        Entity<ExtensionPanelDock>,
        &mut VisualTestContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
        });
        let providers = start(cx, vec![config]);
        settle(&providers, cx, "the panel", |p| {
            p.list()[0].panel().is_some()
        });
        let (dock, cx) = cx.add_window_view(|_, _| ExtensionPanelDock::new("p".into()));
        dock.update(cx, |dock, cx| {
            dock.follow_provider(providers.clone(), "p", cx)
        });
        (providers, dock, cx)
    }

    fn surface(
        dock: &Entity<ExtensionPanelDock>,
        cx: &mut VisualTestContext,
    ) -> Entity<WebSurface> {
        dock.read_with(cx, |dock, _| {
            dock.page.as_ref().map(|page| page.surface.clone())
        })
        .expect("a page")
    }

    /// P2: a page fills the body instead of item cards, in a private store;
    /// the provider's next items line replaces it (and drops the page).
    #[gpui_kit::test]
    fn a_page_panel_shows_its_page_until_items_replace_it(cx: &mut TestAppContext) {
        let dir = crate::TestDir::new();
        let flag = dir.0.join("next");
        let config = switching(
            &page_line(PAGE, false),
            &panel_line("items", "close:hml"),
            &flag,
        );
        let (providers, dock, cx) = docked(config, cx);
        assert!(drawn(cx, "extension-panel-page"));
        assert!(!drawn(cx, "extension-panel-action-0-0-0"));
        assert!(!drawn(cx, "extension-panel-page-refused"));
        let page = surface(&dock, cx);
        page.read_with(cx, |page, _| assert_eq!(page.profile(), &Profile::Private));
        std::fs::write(&flag, "").unwrap();
        settle(&providers, cx, "the items", |p| {
            matches!(p.list()[0].panel().unwrap().body, Body::Items(_))
        });
        assert!(drawn(cx, "extension-panel-action-0-0-0"));
        assert!(!drawn(cx, "extension-panel-page"));
        assert!(dock.read_with(cx, |dock, _| dock.page.is_none()));
        providers.update(cx, |p, _| p.quit());
    }

    /// P2: a refused URL shows a short error and no web view at all.
    #[gpui_kit::test]
    fn a_refused_page_says_so_and_loads_nothing(cx: &mut TestAppContext) {
        let dir = crate::TestDir::new();
        let config = switching(&page_line("http://127.0.0.1.evil.com/", false), "", &dir.0);
        let (providers, dock, cx) = docked(config, cx);
        assert!(drawn(cx, "extension-panel-page-refused"));
        assert!(!drawn(cx, "extension-panel-page"));
        assert!(dock.read_with(cx, |dock, _| dock.page.is_none()));
        providers.update(cx, |p, _| p.quit());
    }

    /// P2: the page keeps to its origin; another site's link or new window
    /// goes to the app's browser, anything else nowhere.
    #[gpui_kit::test]
    fn the_page_keeps_to_its_origin(cx: &mut TestAppContext) {
        let dir = crate::TestDir::new();
        let (providers, dock, cx) = docked(switching(&page_line(PAGE, false), "", &dir.0), cx);
        assert!(drawn(cx, "extension-panel-page"));
        let opened = Rc::new(RefCell::new(Vec::<String>::new()));
        let _listen = cx.update(|_, cx| {
            let opened = opened.clone();
            cx.subscribe(&dock, move |_, OpenWeb(url): &OpenWeb, _| {
                opened.borrow_mut().push(url.clone());
            })
        });
        let page = surface(&dock, cx);
        for (url, allowed) in [
            ("http://127.0.0.1:8123/api/estado", true),
            ("http://127.0.0.1:8123/#t=other", true),
            ("about:blank", true),
            ("https://example.com/docs", false),
            ("http://127.0.0.1:9999/", false),
            ("file:///etc/passwd", false),
            ("javascript:alert(1)", false),
        ] {
            let answer = page.read_with(cx, |page, _| page.request_navigation(url));
            assert_eq!(answer, Some(allowed), "{url}");
        }
        page.read_with(cx, |page, _| {
            page.request_popup("http://localhost:3000/");
            page.request_popup("http://127.0.0.1:8123/other");
        });
        cx.run_until_parked();
        assert_eq!(
            *opened.borrow(),
            [
                "https://example.com/docs",
                "http://127.0.0.1:9999/",
                "http://localhost:3000/"
            ]
        );
        providers.update(cx, |p, _| p.quit());
    }

    /// The web view ends while the dock is off screen and hides while
    /// something covers it.
    #[gpui_kit::test]
    fn the_page_follows_where_the_dock_is(cx: &mut TestAppContext) {
        let dir = crate::TestDir::new();
        let (providers, dock, cx) = docked(switching(&page_line(PAGE, false), "", &dir.0), cx);
        assert!(drawn(cx, "extension-panel-page"));
        let page = surface(&dock, cx);
        let state = |cx: &mut VisualTestContext| {
            page.read_with(cx, |page, _| (page.is_hidden(), page.is_covered()))
        };
        assert_eq!(state(cx), (false, false));
        dock.update(cx, |dock, cx| dock.set_shown(true, true, cx));
        assert_eq!(state(cx), (false, true));
        dock.update(cx, |dock, cx| dock.set_shown(false, false, cx));
        assert!(state(cx).0);
        dock.update(cx, |dock, cx| dock.set_shown(true, false, cx));
        assert_eq!(state(cx), (false, false));
        providers.update(cx, |p, _| p.quit());
    }
}
