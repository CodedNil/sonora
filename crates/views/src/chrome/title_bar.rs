use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
use gpui::Decorations;
use gpui::accesskit::Role;
use gpui::prelude::*;
use gpui::{AnyElement, AnyView, App, SharedString, Window, div};
use gpui::{
    Bounds, Context, Entity, EventEmitter, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, Render,
};
use i18n::t;
use input::SEARCH_CONTEXT;
use ui::TrafficLightControls;
use ui::WindowControls;
use ui::{
    ActiveTheme as _, Badge, Button, Input, Menu, MenuItem, Picker, Popover, Popovers, SelectNext,
    Spin, SubmenuState, Text,
};

use crate::chrome::SidebarRight;
use crate::chrome::downloads::DownloadsButton;
use input::Refresh;
use router::{
    Destination, NavEntry, Navigation, Place, Screen, SettingsPage, navigate, open_settings,
};
use state::{AppSettings, ProviderInfo, Session, Shelf, Sonora, Source};

const SYSTEM_ZOOMS: bool = cfg!(target_os = "windows");
const SEARCH_SPAN: f32 = 12.;
/// The branch a debug build was compiled from, as `build.rs` found it, or `None` when it found none.
/// An empty `SONORA_BRANCH` set for the build reaches rustc as it is, so it counts as none.
const BRANCH: Option<&str> = match option_env!("SONORA_BRANCH") {
    Some(branch) if !branch.is_empty() => Some(branch),
    _ => None,
};

/// Tells whether the page a refresh reloaded is still waiting for its data.
pub(crate) type Busy = Box<dyn Fn(&App) -> bool>;

/// The height of AppKit's traffic-light buttons, which the bar centres them by.
#[cfg(target_os = "macos")]
const TRAFFIC_LIGHTS_SIZE: f32 = 14.;
/// The extra room round corners leave before the traffic lights, since their wider curve
/// otherwise crowds the close button.
#[cfg(target_os = "macos")]
const TRAFFIC_LIGHTS_ROUND_PAD: f32 = 4.;
/// The bar's bottom border, which sits inside its height and so out of the centring.
#[cfg(target_os = "macos")]
const TITLE_BAR_BORDER: f32 = 1.;
/// Where hidden traffic lights go: past the window's left edge, where nothing draws or hits them.
#[cfg(target_os = "macos")]
const TRAFFIC_LIGHTS_HIDDEN: f32 = -200.;
/// The width of the three traffic lights and the gap the title bar leaves after them.
#[cfg(target_os = "macos")]
const TRAFFIC_LIGHTS_SPAN: f32 = 65.;

#[derive(Clone, PartialEq)]
pub(crate) struct TitleBarOptions {
    pub navigation: bool,
    pub sidebar_open: bool,
    pub sidebar_right: Option<bool>,
    /// Whether the bar holds anything in its middle, which makes it taller.
    pub tall: bool,
    pub border: bool,
    /// Gives the bar the chrome's colour, for a shell whose page lies on it as a sheet.
    pub sheet: bool,
    pub content: Option<AnyView>,
    /// Lets the fullscreen ambient background show through behind the controls.
    pub transparent: bool,
}

impl Default for TitleBarOptions {
    fn default() -> Self {
        Self {
            navigation: false,
            sidebar_open: false,
            sidebar_right: None,
            tall: false,
            border: true,
            sheet: false,
            content: None,
            transparent: false,
        }
    }
}

impl TitleBarOptions {
    /// How tall the bar is drawn: taller once its middle holds something.
    pub fn height(&self, window: &Window, cx: &App) -> Pixels {
        let metrics = cx.theme().metrics;
        ui::snapped(
            match self.tall {
                true => metrics.title_bar_tall,
                false => metrics.title_bar,
            },
            window,
        )
    }
}

/// Whether the user placed any navigation or control group in the centered toolbar region.
pub(crate) fn crowded(cx: &App) -> bool {
    NavEntry::ALL
        .into_iter()
        .any(|entry| super::place(entry, cx) == Place::Top)
}

pub(crate) enum TitleBarEvent {
    ToggleSidebar,
    ToggleSidebarRight,
    /// The search field was pressed, so the search screen should open.
    Search,
    /// Down was pressed in the search field, so the cursor should move into the results.
    EnterResults,
}

pub(crate) struct TitleBar {
    navigation: Entity<Navigation>,
    search: Entity<Input>,
    settings: Entity<AppSettings>,
    options: TitleBarOptions,
    grabbed: bool,
    /// Set by a refresh and dropped once the page has its data or the user moves on, so the
    /// refresh button turns for exactly that long.
    busy: Option<Busy>,
    /// The refresh icon's turn, which springs back to rest once `busy` is gone.
    spin: Spin,
    downloads: Entity<DownloadsButton>,
    /// The account menu's group, so it closes when another of the bar's menus opens.
    popovers: Popovers,
    /// The account menu's submenu for each provider with several accounts, by the provider's
    /// slug, kept between frames so an open one stays open.
    providers: HashMap<&'static str, SubmenuState>,
    /// Search’s horizontal position, measured before the containing group is balanced.
    search_center: Rc<Cell<Pixels>>,
    center_bias: Pixels,
    left_width: Pixels,
    right_width: Pixels,
    short_search: bool,
}

impl EventEmitter<TitleBarEvent> for TitleBar {}

impl TitleBar {
    /// Builds the bar around `search`, the field the search screen reads its query from.
    pub fn new(search: Entity<Input>, cx: &mut Context<Self>) -> Self {
        let navigation = router::trail(cx);
        let settings = Sonora::global(cx).settings.clone();

        cx.observe(&navigation, |this, _, cx| {
            this.busy = None;
            this.popovers.close();
            cx.notify();
        })
        .detach();
        cx.observe(&settings, |_, _, cx| cx.notify()).detach();
        let chrome = super::Chrome::entity(cx);
        cx.observe(&chrome, |_, _, cx| cx.notify()).detach();
        // Your Library only joins the bar once there is a library to show.
        cx.observe(&Sonora::global(cx).session.clone(), |_, _, cx| cx.notify())
            .detach();
        cx.observe(&Sonora::global(cx).library.clone(), |_, _, cx| cx.notify())
            .detach();
        // The bar is a cached view, and the field's own notify does not reach it there, so the
        // bar redraws itself whenever the field changes or the typing would show only later.
        cx.observe(&search, |_, _, cx| cx.notify()).detach();
        Self {
            navigation,
            search,
            settings,
            options: TitleBarOptions::default(),
            grabbed: false,
            busy: None,
            spin: Spin::default(),
            downloads: cx.new(DownloadsButton::new),
            popovers: Popovers::default(),
            providers: HashMap::new(),
            search_center: Rc::new(Cell::new(Pixels::ZERO)),
            center_bias: Pixels::ZERO,
            left_width: Pixels::ZERO,
            right_width: Pixels::ZERO,
            short_search: false,
        }
    }

    /// Turns the refresh button until `busy` says the reloaded page has its data.
    pub fn refreshing(&mut self, busy: Busy, cx: &mut Context<Self>) {
        self.busy = Some(busy);
        cx.notify();
    }

    pub fn set_options(&mut self, options: TitleBarOptions, cx: &mut Context<Self>) {
        if self.options == options {
            return;
        }
        self.options = options;
        cx.notify();
    }

    fn history(&mut self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.busy.as_ref().is_some_and(|busy| !busy(cx)) {
            self.busy = None;
        }
        match self.busy.is_some() {
            true => self.spin.start(),
            false => self.spin.stop(),
        }
        let turn = self.spin.turn(window, cx);
        let hover = cx.theme().sidebar_accent;
        let navigation = self.navigation.read(cx);
        let (can_back, can_forward) = (navigation.can_go_back(), navigation.can_go_forward());
        let refreshes = navigation.current().refreshes();

        div()
            .id("titlebar-history")
            .role(Role::Toolbar)
            .aria_label(i18n::lookup("nav-trail", None))
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .children([false, true].map(|forward| {
                let navigation = self.navigation.clone();
                let (id, icon, tooltip, enabled) = match forward {
                    true => (
                        "history-forward",
                        "icons/chevron-right.svg",
                        "nav-forward",
                        can_forward,
                    ),
                    false => (
                        "history-back",
                        "icons/chevron-left.svg",
                        "nav-back",
                        can_back,
                    ),
                };
                Button::new(id)
                    .ghost()
                    .icon(icon)
                    .tooltip(tooltip)
                    .disabled(!enabled)
                    .size_8()
                    .px_0()
                    .when(enabled, |button| {
                        button
                            .hover(move |style| style.bg(hover))
                            .active(move |style| style.bg(hover))
                    })
                    .on_click(move |_, _, cx| {
                        navigation.update(cx, |navigation, cx| match forward {
                            true => navigation.forward(cx),
                            false => navigation.back(cx),
                        })
                    })
            }))
            .when(refreshes, |history| {
                history.child(
                    Button::new("history-refresh")
                        .ghost()
                        .icon("icons/refresh-cw.svg")
                        .turned(turn)
                        .tooltip("app-refresh")
                        .size_8()
                        .px_0()
                        .hover(move |style| style.bg(hover))
                        .active(move |style| style.bg(hover))
                        .on_click(|_, window, cx| window.dispatch_action(Box::new(Refresh), cx)),
                )
            })
    }

    /// The search field, centred in the bar. Pressing it opens the search screen, and Down
    /// moves from it into the results.
    fn search(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let width = cx.theme().metrics.field * SEARCH_SPAN;
        let center = self.search_center.clone();
        let measured = cx.weak_entity();
        let threshold = width - cx.theme().metrics.field * 2.;

        div()
            .flex()
            .min_w_0()
            .w(width)
            .items_center()
            .occlude()
            .key_context(SEARCH_CONTEXT)
            .on_action(cx.listener(|_, _: &SelectNext, _, cx| cx.emit(TitleBarEvent::EnterResults)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    if this.navigation.read(cx).current() != Destination::Search {
                        cx.emit(TitleBarEvent::Search);
                    }
                }),
            )
            .on_children_prepainted(move |bounds, _, cx| {
                if let Some(bounds) = bounds.first() {
                    center.set(bounds.center().x);
                    let short = bounds.size.width < threshold;
                    measured
                        .update(cx, |this, cx| {
                            if this.short_search != short {
                                this.short_search = short;
                                this.search.update(cx, |input, cx| {
                                    input.set_hint(
                                        match short {
                                            true => "common-search",
                                            false => "search-placeholder",
                                        },
                                        cx,
                                    )
                                });
                            }
                        })
                        .ok();
                }
            })
            .child(self.search.clone())
    }

    /// Keeps one submenu state for every provider that keeps an account per server and has one,
    /// and drops the states of providers that no longer do.
    fn keep_provider_menus(&mut self, cx: &App) {
        let kinds: Vec<&'static str> = Sonora::global(cx)
            .session
            .read(cx)
            .providers()
            .filter(|info| info.spare || info.several)
            .map(|info| info.kind)
            .collect();
        self.providers.retain(|kind, _| kinds.contains(kind));
        for kind in kinds {
            self.providers.entry(kind).or_default();
        }
    }

    /// The account button and the menu it opens: the connected services to switch between, a
    /// stored guest session, offline, a way to manage them, then Settings. Guest mode
    /// itself starts from its provider's sign-in. Holding the button opens only the accounts.
    fn account(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let session = Sonora::global(cx).session.clone();
        let mut infos: Vec<ProviderInfo> = Vec::new();
        let mut offline = None;
        for source in session.read(cx).sources() {
            match source {
                Source::Account(info) => infos.push(info),
                Source::Offline { active, .. } => offline = Some(active),
            }
        }
        let guest = || {
            infos.iter().find(|info| info.guest).map(|info| {
                switch_item(&session, info.slug, t!("login-guest-title"), info.active)
                    .icon("icons/hat-glasses.svg")
            })
        };
        let stored: Vec<&ProviderInfo> = infos
            .iter()
            .filter(|info| info.stored && !info.guest)
            .collect();
        // The hold menu lists every stored account flat, each named with its server, so one drag
        // reaches any of them. Offline joins it only when it can start without asking for a folder.
        let ready = offline.filter(|&active| active || !session.read(cx).local_paths().is_empty());
        let quick = stored
            .iter()
            .map(|info| {
                let label = match crate::shared::account_label(info) {
                    Some(server) => t!(
                        "account-service-server",
                        service = info.name,
                        server = &server
                    ),
                    None => info.name.into(),
                };
                switch_item(&session, info.slug, label, info.active)
                    .icon(crate::shared::provider_logo(info.slug))
            })
            .chain(guest())
            .chain(ready.map(|active| offline_item(&session, active)));
        let mut groups: Vec<Vec<&ProviderInfo>> = Vec::new();
        for &info in &stored {
            match groups.iter_mut().find(|group| group[0].kind == info.kind) {
                Some(group) => group.push(info),
                None => groups.push(vec![info]),
            }
        }
        let spares: Vec<(&'static str, &'static str)> = infos
            .iter()
            .filter(|info| info.spare)
            .map(|info| (info.kind, info.slug))
            .collect();
        // a provider that keeps an account per server opens a submenu of its accounts, each under
        // the name that tells it apart, and a way to add another. Any other switches at once.
        let mut services: Vec<MenuItem> = Vec::new();
        for group in groups {
            let (kind, name) = (group[0].kind, group[0].name);
            let spare = spares
                .iter()
                .find(|(spared, _)| *spared == kind)
                .map(|(_, slug)| *slug);
            let Some(state) = self.providers.get(kind).cloned() else {
                services.extend(group.into_iter().map(|info| {
                    switch_item(&session, info.slug, info.name.into(), info.active)
                        .icon(crate::shared::provider_logo(info.slug))
                }));
                continue;
            };
            let active = group.iter().any(|info| info.active);
            let accounts = group.iter().map(|info| {
                let label = crate::shared::account_label(info)
                    .unwrap_or_else(|| SharedString::from(info.name));
                switch_item(&session, info.slug, label, info.active)
            });
            let add = spare.map(|spare| {
                MenuItem::new(
                    SharedString::from(format!("account-{kind}-add")),
                    t!("settings-provider-add-server"),
                )
                .icon("icons/plus.svg")
                .on_click(move |_, _, cx| crate::screens::settings::add_server(spare, cx))
            });
            let rule = add
                .as_ref()
                .map(|_| MenuItem::separator(SharedString::from(format!("account-{kind}-rule"))));
            services.push(
                MenuItem::new(SharedString::from(format!("account-{kind}-group")), name)
                    .icon(crate::shared::provider_logo(kind))
                    .selected(active)
                    .submenu(
                        Menu::new(SharedString::from(format!("account-{kind}-menu")))
                            .w(Picker::REGULAR)
                            .name(name)
                            .items(accounts)
                            .items(rule)
                            .items(add),
                        state,
                    ),
            );
        }
        services.extend(guest());
        services.extend(offline.map(|active| offline_item(&session, active)));

        div()
            .flex()
            .flex_none()
            .items_center()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                Picker::icon("account", &self.popovers, "icons/circle-user-round.svg")
                    .tooltip("tool-account")
                    .name(t!("tool-account"))
                    .width(Picker::REGULAR)
                    .items(services)
                    .hold_items(quick)
                    .item(MenuItem::separator("account-services"))
                    .item(
                        MenuItem::new("account-manage", t!("account-manage"))
                            .icon("icons/user-round.svg")
                            .on_click(|_, _, cx| {
                                navigate(Destination::Settings(SettingsPage::Accounts), cx)
                            }),
                    )
                    .item(MenuItem::separator("account-pages"))
                    .item(
                        MenuItem::new("account-settings", t!("nav-settings"))
                            .icon("icons/settings.svg")
                            .on_click(|_, _, cx| open_settings(cx)),
                    ),
            )
    }

    /// A sidebar toggle that keeps its pointer events out of the window's drag area.
    /// Renders one saved toolbar region, keeping page-specific controls together as one item.
    fn group(
        &mut self,
        place: Place,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let sonora = Sonora::global(cx);
        let stocked = sonora.session.read(cx).authenticated()
            || sonora.library.read(cx).stocked(Shelf::Streaming);
        let current = self.navigation.read(cx).current();
        super::ordered_navigation(cx)
            .into_iter()
            .filter(|entry| super::place(*entry, cx) == place)
            .filter(|entry| *entry != NavEntry::Library || stocked)
            .collect::<Vec<_>>()
            .into_iter()
            .filter_map(|entry| match entry {
                NavEntry::Transport => Some(self.history(window, cx).into_any_element()),
                NavEntry::Search => Some(self.search(cx).into_any_element()),
                NavEntry::Library | NavEntry::Local => {
                    let key = match entry {
                        NavEntry::Library => "title-library",
                        _ => "title-local",
                    };
                    let destination = |tab| match entry {
                        NavEntry::Library => Destination::Library(tab),
                        _ => Destination::Local(tab),
                    };
                    let active = destination(router::LibraryTab::Songs).same_section(&current);
                    let items =
                        super::LIBRARY_TABS
                            .iter()
                            .enumerate()
                            .map(|(index, (label, tab))| {
                                let to = destination(*tab);
                                MenuItem::new((key, index), i18n::lookup(label, None))
                                    .selected(current == to)
                                    .on_click(move |_, _, cx| navigate(to.clone(), cx))
                            });
                    Some(
                        Popover::new(key, self.popovers.clone())
                            .button(section(entry, active, cx))
                            .selected(active)
                            .menu(
                                Menu::new(key)
                                    .w(Picker::REGULAR)
                                    .top(cx.theme().metrics.field + cx.theme().metrics.pad)
                                    .when_else(
                                        place == Place::TopLeft,
                                        |menu| menu.left_0(),
                                        |menu| menu.right_0(),
                                    )
                                    .items(items),
                            )
                            .commands()
                            .into_any_element(),
                    )
                }
                NavEntry::Settings => Some(
                    section(
                        entry,
                        current.same_section(&Destination::Settings(router::SettingsPage::General)),
                        cx,
                    )
                    .on_click(|_, _, cx| open_settings(cx))
                    .into_any_element(),
                ),
                _ => entry.destination().map(|destination| {
                    let active = destination.same_section(&current);
                    section(entry, active, cx)
                        .on_click(move |_, _, cx| navigate(destination.clone(), cx))
                        .into_any_element()
                }),
            })
            .collect()
    }

    /// Measures a side group's intrinsic width, clearing its reservation when the group empties.
    fn measure_side(
        &self,
        side: Place,
        cx: &Context<Self>,
    ) -> impl Fn(Vec<Bounds<Pixels>>, &mut Window, &mut App) + 'static {
        let measured = cx.weak_entity();
        let padding = cx.theme().metrics.pad * 2.;
        move |bounds, _, cx| {
            let width = bounds
                .first()
                .zip(bounds.last())
                .map_or(Pixels::ZERO, |(first, last)| {
                    last.right() - first.left() + padding
                });
            measured
                .update(cx, |this, cx| {
                    let held = match side {
                        Place::TopLeft => &mut this.left_width,
                        _ => &mut this.right_width,
                    };
                    if (*held - width).abs() >= gpui::px(0.5) {
                        *held = width;
                        cx.notify();
                    }
                })
                .ok();
        }
    }

    /// A sidebar toggle that keeps its pointer events out of the window's drag area.
    fn toggle(&self, right: bool, open: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let (id, opened, closed, tooltip) = match right {
            true => (
                "sidebar-right-toggle",
                "icons/panel-right-close.svg",
                "icons/panel-right-open.svg",
                "nav-sidebar-right",
            ),
            false => (
                "sidebar-toggle",
                "icons/panel-left-close.svg",
                "icons/panel-left-open.svg",
                "nav-sidebar",
            ),
        };
        let icon = match open {
            true => opened,
            false => closed,
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                Button::new(id)
                    .ghost()
                    .small()
                    .icon(icon)
                    .tooltip(tooltip)
                    .aria_expanded(open)
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(match right {
                            true => TitleBarEvent::ToggleSidebarRight,
                            false => TitleBarEvent::ToggleSidebar,
                        })
                    })),
            )
    }
}

impl Render for TitleBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.keep_provider_menus(cx);
        let theme = *cx.theme();
        let height = self.options.height(window, cx);
        let navigation = self.options.navigation;
        let sidebar_right = self
            .options
            .sidebar_right
            .filter(|_| SidebarRight::available(window));
        let window_fullscreen = window.is_fullscreen();
        let settings = self.settings.read(cx);
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        let controls =
            matches!(window.window_decorations(), Decorations::Client { .. }) && !window_fullscreen;
        #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
        let controls = settings.window_controls() && !window_fullscreen;
        // Fullscreen hides the traffic lights, so the toggle sits as far from the left edge as
        // the right sidebar's toggle does from the right.
        let inset = traffic_lights_inset(settings, height).filter(|_| !window_fullscreen);
        let decorated = cfg!(not(target_os = "macos")) && controls;
        let leading = decorated && settings.controls_on_left();
        #[cfg(not(target_os = "macos"))]
        let traffic_light = settings
            .traffic_light_controls()
            .then(|| settings.traffic_light_reversed());
        #[cfg(target_os = "macos")]
        let traffic_light = None;
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        let radius = crate::chrome::window_radius(settings, cx, window);
        #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
        let radius: Option<Pixels> = None;

        let (left, center, right) = match navigation {
            true => (
                self.group(Place::TopLeft, window, cx),
                self.group(Place::Top, window, cx),
                self.group(Place::TopRight, window, cx),
            ),
            false => (Vec::new(), Vec::new(), Vec::new()),
        };

        let search_centered = navigation && super::place(NavEntry::Search, cx) == Place::Top;
        let sidebar = match navigation {
            true => super::Chrome::get(cx).sidebar_left,
            false => Pixels::ZERO,
        };
        let balance = sidebar + self.center_bias * 2.;
        let search_center = self.search_center.clone();
        let measured = cx.weak_entity();

        div()
            .id("title-bar")
            .role(Role::Banner)
            .flex()
            .items_center()
            .w_full()
            .h(height)
            .flex_none()
            .when_some(radius, |this, radius| this.rounded_t(radius))
            // A sheet's bar is chrome, which paints its own part of any window. The page colour
            // a see-through window gets from the root, under every shell without a sheet.
            .when(
                !self.options.transparent && (self.options.sheet || !theme.transparent),
                |this| {
                    this.bg(match self.options.sheet {
                        true => theme.sidebar,
                        false => theme.background,
                    })
                },
            )
            // The height is a border box, so a bar that drops its border centres its controls
            // one pixel lower than one that keeps it. The edge is always an edge; only its
            // colour goes, and fullscreen's controls land where the workspace's do.
            .border_b_1()
            .border_color(match self.options.border {
                true => theme.title_bar_border,
                false => gpui::transparent_black(),
            })
            .window_control_area(gpui::WindowControlArea::Drag)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(
                    |this, event: &MouseDownEvent, window, _| match event.click_count {
                        1 => this.grabbed = true,
                        2 if !SYSTEM_ZOOMS => titlebar_double_click(window),
                        _ => {}
                    },
                ),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, _| this.grabbed = false),
            )
            .on_mouse_down_out(cx.listener(|this, _: &MouseDownEvent, _, _| this.grabbed = false))
            .on_mouse_move(cx.listener(|this, _: &MouseMoveEvent, window, _| {
                if this.grabbed {
                    this.grabbed = false;
                    window.start_window_move();
                }
            }))
            .on_mouse_down(MouseButton::Right, move |event, window, cx| {
                if navigation {
                    window.prevent_default();
                    cx.stop_propagation();
                    super::LayoutEditor::open(event.position, cx);
                }
            })
            .child(
                div()
                    .flex()
                    .flex_1()
                    .flex_basis((-balance).max(Pixels::ZERO))
                    .min_w(self.left_width)
                    .on_children_prepainted(self.measure_side(Place::TopLeft, cx))
                    .h_full()
                    .items_center()
                    .gap_1()
                    .map(|this| match (leading, inset) {
                        (true, _) => this.pl_2(),
                        (false, Some(inset)) => this.pl(inset),
                        (false, None) => this.pl_3(),
                    })
                    // The sidebar toggle sits as close to the history buttons as they sit to
                    // each other.
                    .map(|this| match navigation {
                        true => this.pr_1(),
                        false => this.pr_3(),
                    })
                    .gap_1()
                    .when(leading, |this| {
                        this.child(window_controls(true, traffic_light))
                    })
                    .when(navigation && !self.options.sidebar_open, |this| {
                        this.child(self.toggle(false, false, cx))
                    })
                    .when(navigation && dev_badge_shown(), |this| {
                        this.child(dev_badge())
                    })
                    .children(left),
            )
            .child(
                div()
                    .flex()
                    .min_w_0()
                    .items_center()
                    .overflow_hidden()
                    .gap_2()
                    .on_children_prepainted(move |bounds, window, cx| {
                        if navigation
                            && let (Some(first), Some(last)) = (bounds.first(), bounds.last())
                        {
                            let anchor = match search_centered {
                                true => search_center.get(),
                                false => (first.left() + last.right()) / 2.,
                            };
                            let error = anchor - window.viewport_size().width / 2.;
                            let space = (window.viewport_size().width
                                - sidebar
                                - (last.right() - first.left()))
                            .max(Pixels::ZERO);
                            let next = ((balance + error * 2.).clamp(-space, space) - sidebar) / 2.;
                            measured
                                .update(cx, |this, cx| {
                                    if (this.center_bias - next).abs() >= gpui::px(0.5) {
                                        this.center_bias = next;
                                        cx.notify();
                                    }
                                })
                                .ok();
                        }
                    })
                    .children(center),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .flex_basis(balance.max(Pixels::ZERO))
                    .min_w(self.right_width)
                    .on_children_prepainted(self.measure_side(Place::TopRight, cx))
                    .h_full()
                    .items_center()
                    .justify_end()
                    .gap_1()
                    .map(|this| match sidebar_right.is_some() {
                        true => this.pl_3().pr_1(),
                        false => this.px_3(),
                    })
                    .when(navigation, |this| {
                        this.child(
                            div()
                                .flex_none()
                                .occlude()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .child(self.downloads.clone()),
                        )
                    })
                    .children(right)
                    .when(navigation, |this| {
                        this.children(self.options.content.clone())
                            .child(self.account(cx))
                    })
                    .when_some(sidebar_right, |this, open| {
                        this.child(self.toggle(true, open, cx))
                    })
                    .when(decorated && !leading, |this| {
                        this.child(
                            div()
                                .flex_none()
                                .when(
                                    cfg!(target_os = "windows") && traffic_light.is_none(),
                                    |this| this.h_full().self_stretch(),
                                )
                                .when(
                                    !cfg!(target_os = "windows") || traffic_light.is_some(),
                                    |this| this.pr_2(),
                                )
                                .child(window_controls(false, traffic_light)),
                        )
                    }),
            )
    }
}

/// Where AppKit's traffic lights sit for the current settings and a title bar of `height`,
/// measured from the window's top-left corner. They are centred in the bar and kept as far from
/// the left edge as from the top, which centres them in the corner, with a little more room for
/// round corners. Hidden controls are moved off the window, since AppKit rebuilds them.
#[cfg(target_os = "macos")]
pub fn traffic_lights(settings: &AppSettings, height: Pixels) -> gpui::Point<Pixels> {
    let left = match settings.window_controls() {
        true => traffic_lights_left(settings, height),
        false => gpui::px(TRAFFIC_LIGHTS_HIDDEN),
    };
    gpui::point(left, traffic_lights_offset(height))
}

#[cfg(target_os = "macos")]
fn traffic_lights_left(settings: &AppSettings, height: Pixels) -> Pixels {
    let pad = match settings.window_rounding() {
        ui::Rounding::Round => gpui::px(TRAFFIC_LIGHTS_ROUND_PAD),
        _ => Pixels::ZERO,
    };
    traffic_lights_offset(height) + pad
}

#[cfg(target_os = "macos")]
fn traffic_lights_offset(height: Pixels) -> Pixels {
    let room = height - gpui::px(TITLE_BAR_BORDER + TRAFFIC_LIGHTS_SIZE);
    room / 2.
}

/// How far past the traffic lights the title bar's content starts while macOS shows them, or
/// `None` when it takes the same padding as the right edge.
fn traffic_lights_inset(settings: &AppSettings, height: Pixels) -> Option<Pixels> {
    #[cfg(target_os = "macos")]
    if settings.window_controls() {
        return Some(traffic_lights_left(settings, height) + gpui::px(TRAFFIC_LIGHTS_SPAN));
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (settings, height);
    None
}

/// Whether the title bar shows the dev badge. A debug build shows it unless `SONORA_DEV_BADGE=0`
/// hides it, for screenshots that should look like a release.
fn dev_badge_shown() -> bool {
    static SHOWN: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    cfg!(debug_assertions)
        && *SHOWN.get_or_init(|| std::env::var("SONORA_DEV_BADGE").as_deref() != Ok("0"))
}

/// The tag a debug build carries in its title bar, so it is never mistaken for a release. It names
/// the branch the build came from, or says "dev" when the build saw no branch. A long branch is cut
/// off at the badge's edge, which gives way before the bar's other controls do.
fn dev_badge() -> impl IntoElement {
    let (label, text) = match BRANCH {
        Some(branch) => (
            t!("app-dev-build-branch", branch = branch),
            SharedString::new_static(branch),
        ),
        None => (t!("app-dev-build"), t!("app-dev-badge")),
    };
    div()
        .id("dev-badge")
        .role(Role::Label)
        .aria_value(label)
        .min_w_0()
        .ml_1()
        .child(Badge::text(text).justify_start().overflow_hidden())
}

fn section(entry: NavEntry, active: bool, cx: &App) -> Button {
    let theme = cx.theme();
    let size = theme.metrics.field;
    Button::new(("title-bar-section", entry as usize))
        .ghost()
        .icon(entry.icon())
        .icon_size(theme.text(Text::Large))
        .tooltip(entry.key())
        .tint(match active {
            true => theme.foreground,
            false => theme.muted_foreground,
        })
        .size(size)
        .px_0()
        .rounded_full()
        .occlude()
}

/// The window controls Sonora draws. `traffic_light` holds whether the dots are reversed when
/// they are drawn as traffic lights, and is `None` for the plain controls.
fn window_controls(leading: bool, traffic_light: Option<bool>) -> AnyElement {
    match traffic_light {
        Some(reversed) => TrafficLightControls::new(leading)
            .reversed(reversed)
            .into_any_element(),
        None => WindowControls::new(leading).into_any_element(),
    }
}

/// Runs the title bar's double-click action. macOS performs the action set in System Settings;
/// the window zooms everywhere else, since there is no such preference.
fn titlebar_double_click(window: &Window) {
    #[cfg(target_os = "macos")]
    window.titlebar_double_click();
    #[cfg(not(target_os = "macos"))]
    window.zoom_window();
}

/// The account menu row that switches to the account `slug`, and opens the start screen once the
/// switch takes.
fn switch_item(
    session: &Entity<Session>,
    slug: &'static str,
    label: SharedString,
    active: bool,
) -> MenuItem {
    let session = session.clone();
    MenuItem::new(SharedString::from(format!("account-{slug}")), label)
        .selected(active)
        .on_click(move |_, _, cx| {
            let before = session.read(cx).provider_slug();
            session.update(cx, |session, cx| session.switch(slug, cx));
            if session.read(cx).provider_slug() != before {
                open_startup(cx);
            }
        })
}

/// The account menu's offline entry. Picking it with no music folder chosen asks for one first.
fn offline_item(session: &Entity<Session>, active: bool) -> MenuItem {
    let session = session.clone();
    MenuItem::new("account-offline", t!("login-offline-title"))
        .icon(crate::shared::blend::LOCAL_MARK)
        .selected(active)
        .on_click(move |_, _, cx| {
            if session.read(cx).local_only() {
                return;
            }
            match session.read(cx).local_paths().is_empty() {
                true => crate::shared::local::choose_offline_folder(open_startup, cx),
                false => {
                    session.update(cx, |session, cx| session.use_local(cx));
                    open_startup(cx);
                }
            }
        })
}
/// Opens the screen chosen as the startup page in Settings, where a newly switched provider lands.
fn open_startup(cx: &mut App) {
    let startup = Sonora::global(cx).settings.read(cx).startup().to_owned();
    let screen = Screen::from_id(&startup).unwrap_or(Screen::Home);
    navigate(screen.destination(), cx);
}
