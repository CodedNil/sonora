use std::time::Duration;

use gpui::accesskit::Role;
use gpui::prelude::*;
use gpui::{
    AnyView, App, Context, Corners, Div, Entity, FocusHandle, Pixels, Render, SpringConfig,
    StyleRefinement, px,
};
use gpui::{Window, deferred, div, linear_color_stop, linear_gradient};
use input::WORKSPACE_CONTEXT;
use state::{AppSettings, Playback, Queue, SideTab, Sonora};
use ui::{
    Activate, ActiveTheme as _, Deselect, Entrance, PageDown, PageUp, Remove, SelectAllRows,
    SelectFirst, SelectLast, SelectNext, SelectPrevious, Sprung, VeilEdge, VeilRamp, entering,
    shown_listing, veil, veiled,
};

use crate::chrome::{
    AppNotice, Chrome, Held, LayoutEditor, PlayerBar, SidebarLeft, SidebarRight, SwipeCue,
    TitleBar, TitleBarOptions, UpNext, sheet_frame,
};
use crate::shells::Shell;

/// The spring a sidebar slides out and back on: quick and without overshoot.
const SLIDE: SpringConfig = ui::spring(0.2, 0.);
/// How close the island's shift between the sheet's centre and the window's, or its glide on
/// from where the pointer held it, has to come to its end to count as landed.
const SHIFT_REST: f32 = 0.002;
/// How tall the band the page fades out through under the island stands, as a multiple of the
/// island's bar, and how far the page blurs at its foot.
const ISLAND_FADE: f32 = 2.;
const ISLAND_BLUR: Pixels = px(6.);
/// How far towards the sheet's colour the page fades at the window's foot.
const ISLAND_HAZE: f32 = 0.5;
/// How many straight pieces the eased fade under the island is drawn in, since a gradient only
/// runs straight between two stops.
const HAZE_PIECES: usize = 8;

pub(crate) struct Workspace {
    sidebar: Entity<SidebarLeft>,
    titlebar: Entity<TitleBar>,
    player_bar: Entity<PlayerBar>,
    settings: Entity<AppSettings>,
    sidebar_right: Entity<SidebarRight>,
    up_next: Entity<UpNext>,
    layout_editor: Entity<LayoutEditor>,
    notice: Entity<AppNotice>,
    swipe_cue: Entity<SwipeCue>,
    content: AnyView,
    /// A screen's own header, floated over the top of the page and outside its transition.
    /// The page pads itself to start beneath it.
    header: Option<AnyView>,
    /// Whether the page is laid out cached. A page that redraws part of itself every frame is
    /// not, since a cached view that redraws builds every view in it again, and it caches its
    /// own parts instead.
    cached: bool,
    transition: Option<Entrance>,
    focus: FocusHandle,
    /// Where the island stands between the sheet's centre, at 0, and the window's, at 1. It
    /// springs there when the island stops or starts fitting on the sheet.
    island_shift: Option<Sprung>,
    /// Where the island stood last frame, as its left edge and its width with clear space.
    island_at: Option<(Pixels, Pixels)>,
    /// Where the island stood when the pointer left it, and how far it has glided on from there
    /// to where it belongs, 0 to 1.
    island_glide: Option<((Pixels, Pixels), Sprung)>,
}

impl Workspace {
    pub fn new(
        playback: Entity<Playback>,
        queue: Entity<Queue>,
        content: AnyView,
        titlebar: Entity<TitleBar>,
        cx: &mut Context<Self>,
    ) -> Self {
        let up_next = cx.new(|cx| UpNext::new(playback.clone(), queue.clone(), cx));
        let sidebar = cx.new(|cx| SidebarLeft::new(up_next.clone(), cx));
        let sidebar_right = cx.new(|cx| SidebarRight::new(queue.clone(), playback.clone(), cx));
        cx.observe(&sidebar, |_, _, cx| cx.notify()).detach();
        cx.observe(&sidebar_right, |_, _, cx| cx.notify()).detach();
        // A child view's own notify does not reach a cached parent, so the shell redraws itself
        // as the card comes and goes.
        cx.observe(&up_next, |_, _, cx| cx.notify()).detach();
        let player_bar = cx.new(|cx| PlayerBar::new(playback.clone(), queue, cx));
        // The island holds still under the pointer and moves on once it leaves.
        cx.subscribe(&player_bar, |_, _, _: &Held, cx| cx.notify())
            .detach();
        let settings = Sonora::global(cx).settings.clone();
        cx.observe(&settings, |_, _, cx| cx.notify()).detach();

        Self {
            sidebar,
            titlebar,
            player_bar,
            settings,
            sidebar_right,
            up_next,
            layout_editor: LayoutEditor::entity(cx),
            notice: cx.new(AppNotice::new),
            swipe_cue: cx.new(SwipeCue::new),
            content,

            header: None,
            cached: true,
            transition: None,
            focus: cx.focus_handle(),
            island_shift: None,
            island_at: None,
            island_glide: None,
        }
    }

    /// Where the island stands this frame, given the `span` it belongs at. While the pointer rests
    /// on it the island holds where it stood, so its buttons stay under the pointer as a sidebar
    /// comes or goes, and once the pointer leaves it glides on to where it belongs. A window
    /// narrowed under a held island still keeps it inside.
    fn hold_island(
        &mut self,
        span: (Pixels, Pixels),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Pixels, Pixels) {
        let viewport = window.viewport_size().width;
        let held = self.player_bar.read(cx).held();
        let shown = match (held, self.island_at) {
            (true, Some((left, width))) => {
                let width = width.min(viewport);
                let at = (left.clamp(Pixels::ZERO, viewport - width), width);
                self.island_glide = Some((at, Sprung::at(0.)));
                at
            }
            _ => match self.island_glide.as_mut() {
                Some((from, glide)) if *from != span => {
                    let progress = glide.follow(1., SLIDE, SHIFT_REST, window, cx);
                    let between = |from: Pixels, to: Pixels| from + (to - from) * progress;
                    let shown = (between(from.0, span.0), between(from.1, span.1));
                    if glide.resting() {
                        self.island_glide = None;
                    }
                    shown
                }
                _ => {
                    self.island_glide = None;
                    span
                }
            },
        };
        self.island_at = Some(shown);
        shown
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.focus, cx);
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    pub fn toggle_sidebar(&self, cx: &mut Context<Self>) {
        self.sidebar.update(cx, |sidebar, cx| sidebar.toggle(cx));
    }

    /// The space before the title bar, used to place AppKit’s native window controls.
    #[cfg(target_os = "macos")]
    pub(crate) fn title_bar_offset(&self, cx: &App) -> Pixels {
        self.sidebar.read(cx).occupied_width()
    }

    pub fn toggle_sidebar_right(&self, cx: &mut Context<Self>) {
        self.sidebar_right.update(cx, |panel, cx| panel.toggle(cx));
    }

    pub fn show_side(&self, tab: SideTab, cx: &mut Context<Self>) {
        self.sidebar_right
            .update(cx, |panel, cx| panel.show(tab, cx));
    }

    /// Opens the right sidebar on `tab` without closing it when it already shows there.
    pub fn reveal_side(&self, tab: SideTab, cx: &mut Context<Self>) {
        self.sidebar_right
            .update(cx, |panel, cx| panel.reveal(tab, cx));
    }

    /// Shows a page, with the header it wants above it or none, and laid out `cached` or not.
    /// The three arrive together so a header can never outlive its screen.
    pub fn set_content(
        &mut self,
        content: AnyView,
        header: Option<AnyView>,
        cached: bool,
        cx: &mut Context<Self>,
    ) {
        self.content = content;
        self.header = header;
        self.cached = cached;
        cx.notify();
    }

    pub fn reveal_content(&mut self, cx: &mut Context<Self>) -> Duration {
        if cx.reduce_motion() {
            self.transition = None;
            return Duration::ZERO;
        }

        let entrance = Entrance::start();
        self.transition = Some(entrance);
        cx.notify();
        entrance.span()
    }

    pub fn finish_transition(&mut self, cx: &mut Context<Self>) {
        if self.transition.take().is_some() {
            cx.notify();
        }
    }

    fn hidden(&mut self, window: &mut Window, cx: &Context<Self>) -> f32 {
        if cx.reduce_motion() {
            self.transition = None;
            return 0.;
        }
        let Some(transition) = self.transition else {
            return 0.;
        };
        if transition.running() {
            window.request_animation_frame();
        }
        transition.hidden()
    }
}

impl Shell for Workspace {
    fn title_bar(&self, cx: &App) -> TitleBarOptions {
        TitleBarOptions {
            tall: crate::chrome::crowded(cx),
            navigation: true,
            sidebar_open: self.sidebar.read(cx).is_open(),
            sidebar_right: Some(self.sidebar_right.read(cx).is_open()),
            // The page lies on the chrome as a sheet with its own edge.
            border: false,
            sheet: true,
            content: None,

            transparent: false,
        }
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let reserved = self.sidebar_right.read(cx).reserved_width();
        self.sidebar
            .update(cx, |sidebar, cx| sidebar.adapt(reserved, window, cx));
        self.sidebar_right
            .update(cx, |sidebar, cx| sidebar.adapt(window, cx));
        let overlay_width = self.sidebar.read(cx).overlay_width();
        let left = self.sidebar.read(cx).occupied_width();
        let right = self.sidebar_right.read(cx).occupied_width(window);
        Chrome::publish(left, right, reserved, cx);
        let covered = self.sidebar_right.read(cx).covers_content(window);
        let title_height = self.title_bar(cx).height(window, cx);
        let bar_height = PlayerBar::height(window, cx);
        let floating = PlayerBar::floating(window, cx);
        // A floating island has no bar to stop the page at, so it runs under it too.
        let underlap = self.settings.read(cx).player_bar_translucent() || floating;
        let bottom = match underlap {
            true => bar_height,
            false => Pixels::ZERO,
        };
        Chrome::set_bottom(bottom, cx);
        let fraction = |shown: Pixels, width: Pixels| {
            if width > Pixels::ZERO {
                shown / width
            } else {
                0.
            }
        };
        let left_fraction = fraction(left, self.sidebar.read(cx).breadth());
        let right_fraction = fraction(right, self.sidebar_right.read(cx).breadth());
        Chrome::set_sheet(left_fraction, right_fraction, underlap, cx);
        let (corners, edges) = Chrome::sheet_shape(left_fraction, right_fraction, underlap, cx);
        let sidebar_embeds_up_next = self.sidebar.read(cx).embeds_up_next();
        let sidebar_bottom = bottom
            + match sidebar_embeds_up_next {
                true => Pixels::ZERO,
                false => self.up_next.read(cx).clearance(cx),
            };
        // A cached view is laid out from the style given here and its own root
        // style is never consulted, so it can only be cached while it is in the
        // flow at a width this knows: a closed one hides itself and takes no space
        // at all.
        let overlay = self.sidebar.read(cx).overlays();
        let sidebar_width = self.sidebar.read(cx).occupied_width();
        let sidebar = match overlay || sidebar_width == gpui::Pixels::ZERO {
            true => self.sidebar.clone().into_any_element(),
            false => self
                .sidebar
                .clone()
                .cached(
                    StyleRefinement::default()
                        .flex()
                        .flex_col()
                        .w(sidebar_width)
                        .h_full()
                        .min_h_0(),
                )
                .into_any_element(),
        };
        // The header is cached at the height it last measured, so a page that redraws every
        // frame leaves it be. Until it has measured itself it is laid out as it is.
        let top = crate::screens::settings::Layout::of(window, cx);
        let header = self.header.clone().map(|header| match top.measured {
            true => header
                .cached(StyleRefinement::default().w_full().h(top.top))
                .into_any_element(),
            false => header.into_any_element(),
        });
        // An island centred on the page stands over the sheet as it is this frame, sliding with
        // it as a sidebar comes and goes, and reaches over a sidebar only when the sheet is too
        // narrow for it. One centred on the window takes the whole window for its sheet. A bar
        // runs along the window's whole foot.
        let viewport = window.viewport_size().width;
        let island = floating.then(|| {
            let page = self.settings.read(cx).player_bar_island_page();
            let (sheet, width) = match page {
                true => (
                    overlay_width + left,
                    viewport - overlay_width - left - right,
                ),
                false => (Pixels::ZERO, viewport),
            };
            // Off the page the island stands at the window's centre, so turning the page on
            // glides it over from there.
            let target = match page && PlayerBar::island_fits(width, window, cx) {
                true => 0.,
                false => 1.,
            };
            let shift = self
                .island_shift
                .get_or_insert_with(|| Sprung::at(target))
                .follow(target, SLIDE, SHIFT_REST, window, cx);
            let span = PlayerBar::island_span(sheet, width, shift, window, cx);
            self.hold_island(span, window, cx)
        });
        if island.is_none() {
            self.island_shift = None;
            self.island_at = None;
            self.island_glide = None;
        }
        self.player_bar
            .update(cx, |bar, cx| bar.stand(island.map(|(_, width)| width), cx));
        // While the island stands on the sheet clear of the sidebars, their floating buttons
        // stand at their foot rather than above a bar that is not there.
        let (start, end) = (overlay_width + left, viewport - right);
        let over = island.is_some_and(|(at, width)| at < start || at + width > end);
        Chrome::set_island_clear(island.is_some() && !over, cx);
        let hidden = self.hidden(window, cx);
        // The scrim is what fades the outgoing page: it is the page's own colour at
        // full strength, so covering the content with it costs no layout and the
        // content view keeps its cache. A see-through window has no such colour. The
        // scrim would be one more translucent layer over the one the root already
        // paints, and the content area would sit visibly darker than the chrome
        // around it for the length of the transition — a quad can only add coverage,
        // never replace it. There the content carries the fade itself, which is the
        // same curve at the price of leaving the cached layout path while it runs.
        let dissolving = cx.theme().transparent;
        let scrim = match dissolving {
            true => 0.,
            false => hidden,
        };
        let theme = *cx.theme();
        let backdrop = theme.background;
        // That price has to be paid for real, not merely accepted: opacity is baked
        // into a primitive as it is painted, and a cached view replays its primitives
        // until something notifies it, so a fading page that stayed cached would be
        // recorded on the first frame, nearly clear, and replayed that way long after
        // the transition had ended. While it carries its own fade the content is
        // rendered uncached. Every screen sizes its root `size_full`, so the layout
        // is the one the cache would have used, and only the frames of the
        // transition pay for the render.
        // A sliding sidebar renders the page uncached too. A cached page would only learn of
        // the width published above after this frame, and would be laid out again at the new
        // size with the widths it worked out for an earlier one.
        let sliding = self.sidebar.read(cx).animating() || self.sidebar_right.read(cx).animating();
        let content = match (dissolving && hidden > 0.) || !self.cached || sliding {
            true => self.content.clone().into_any_element(),
            false => self
                .content
                .clone()
                .cached(StyleRefinement::default().size_full())
                .into_any_element(),
        };

        div()
            .id("workspace")
            .role(Role::Main)
            .relative()
            .flex()
            .flex_col()
            .w_full()
            .flex_1()
            .min_h_0()
            .key_context(super::shell_context(WORKSPACE_CONTEXT))
            .track_focus(&self.focus)
            .on_action(|_: &SelectNext, window, cx| {
                if let Some(table) = shown_listing(cx) {
                    table.focus(window, cx);
                    table.select_next(window, cx);
                    cx.stop_propagation();
                }
            })
            .on_action(|_: &SelectPrevious, window, cx| {
                if let Some(table) = shown_listing(cx) {
                    table.focus(window, cx);
                    table.select_previous(window, cx);
                    cx.stop_propagation();
                }
            })
            .on_action(|_: &PageDown, window, cx| {
                if let Some(table) = shown_listing(cx) {
                    table.focus(window, cx);
                    table.page_down(window, cx);
                    cx.stop_propagation();
                }
            })
            .on_action(|_: &PageUp, window, cx| {
                if let Some(table) = shown_listing(cx) {
                    table.focus(window, cx);
                    table.page_up(window, cx);
                    cx.stop_propagation();
                }
            })
            .on_action(|_: &SelectFirst, window, cx| {
                if let Some(table) = shown_listing(cx) {
                    table.focus(window, cx);
                    table.select_first(window, cx);
                    cx.stop_propagation();
                }
            })
            .on_action(|_: &SelectLast, window, cx| {
                if let Some(table) = shown_listing(cx) {
                    table.focus(window, cx);
                    table.select_last(window, cx);
                    cx.stop_propagation();
                }
            })
            .on_action(|_: &SelectAllRows, window, cx| {
                if let Some(table) = shown_listing(cx) {
                    table.focus(window, cx);
                    table.select_all(window, cx);
                    cx.stop_propagation();
                }
            })
            .on_action(|_: &Deselect, _, cx| {
                if let Some(table) = shown_listing(cx) {
                    table.deselect(cx);
                    cx.stop_propagation();
                }
            })
            .on_action(|_: &Activate, _, cx| {
                if let Some(table) = shown_listing(cx) {
                    table.activate(cx);
                    cx.stop_propagation();
                }
            })
            .on_action(|_: &Remove, _, cx| {
                if let Some(table) = shown_listing(cx) {
                    table.remove(cx);
                    cx.stop_propagation();
                }
            })
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .when(!overlay, |this| {
                        this.child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_none()
                                .min_h_0()
                                .w(sidebar_width)
                                .h_full()
                                .pb(sidebar_bottom)
                                .child(sidebar),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .child(
                                self.titlebar.clone().cached(
                                    StyleRefinement::default()
                                        .w_full()
                                        .h(title_height)
                                        .flex_none(),
                                ),
                            )
                            .child(
                                div()
                                    .relative()
                                    .flex()
                                    .flex_1()
                                    .min_h_0()
                                    .pt(cx.theme().metrics.island_gap())
                                    .child(
                                        div()
                                            .relative()
                                            .flex()
                                            .flex_col()
                                            .flex_1()
                                            .min_w_0()
                                            .min_h_0()
                                            .ml(overlay_width)
                                            .bg(theme.background)
                                            .rounded_tl(corners.top_left)
                                            .rounded_tr(corners.top_right)
                                            .rounded_bl(corners.bottom_left)
                                            .rounded_br(corners.bottom_right)
                                            .when(overlay, |this| this.overflow_hidden())
                                            .when(covered, |this| this.hidden())
                                            .on_scroll({
                                                let cue = self.swipe_cue.clone();
                                                move |event, window, cx| {
                                                    cue.update(cx, |cue, cx| {
                                                        cue.follow(event, window, cx)
                                                    });
                                                }
                                            })
                                            .child(
                                                div()
                                                    .relative()
                                                    .flex()
                                                    .flex_col()
                                                    .flex_1()
                                                    .min_h_0()
                                                    .when(hidden > 0., |this| {
                                                        this.overflow_hidden()
                                                    })
                                                    .child(
                                                        div()
                                                            .absolute()
                                                            .left(-overlay_width)
                                                            .right_0()
                                                            .top_0()
                                                            .bottom_0()
                                                            .flex()
                                                            .flex_col()
                                                            .map(|this| match dissolving {
                                                                true => entering(this, hidden),
                                                                false => veiled(this, hidden),
                                                            })
                                                            .child(content),
                                                    )
                                                    .when(scrim > 0., |this| {
                                                        this.child(
                                                            div()
                                                                .absolute()
                                                                .left(-overlay_width)
                                                                .right_0()
                                                                .top_0()
                                                                .bottom_0()
                                                                .bg(backdrop)
                                                                .opacity(scrim),
                                                        )
                                                    })
                                                    .when_some(header, |this, header| {
                                                        this.child(
                                                            div()
                                                                .absolute()
                                                                .left(-overlay_width)
                                                                .right_0()
                                                                .top_0()
                                                                .child(header),
                                                        )
                                                    })
                                                    .when(floating, |this| {
                                                        this.child(island_fade(
                                                            bar_height, window, cx,
                                                        ))
                                                    }),
                                            )
                                            .child(self.swipe_cue.clone())
                                            .child(sheet_frame(corners, edges, cx)),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .w(right)
                            .h_full()
                            .pb(bottom)
                            .child(self.sidebar_right.clone()),
                    )
                    .when(overlay, |this| this.child(self.sidebar.clone())),
            )
            .child(
                div()
                    .relative()
                    .map(|bar| match (island, underlap) {
                        (Some((left, width)), _) => bar.absolute().bottom_0().left(left).w(width),
                        (None, true) => bar.absolute().left_0().right_0().bottom_0(),
                        (None, false) => bar,
                    })
                    .child(
                        self.player_bar
                            .clone()
                            .cached(StyleRefinement::default().w_full().h(bar_height)),
                    )
                    .when(!sidebar_embeds_up_next, |this| {
                        this.child(self.up_next.clone())
                    }),
            )
            // Deferred so the cards sit above the sidebars' resize grips. The root draws the
            // dialogs after the shell, so those still cover them.
            .child(deferred(self.notice.clone()))
            .child(self.layout_editor.clone())
    }
}

/// The band at the foot of the sheet that the island floats over. The page blurs and fades part
/// of the way into the sheet's colour towards the window's edge, both easing in and out, so what
/// scrolls under the island passes behind it rather than through it. A see-through window only
/// blurs, since its colour laid over the sheet's own fill would darken the foot into a shadow.
/// The part as tall as the island's bar takes no hover or click, so nothing lights up around the
/// pill, though the page still scrolls there.
fn island_fade(bar: Pixels, window: &Window, cx: &App) -> Div {
    let theme = cx.theme();
    let background = theme.background;
    let band = bar * ISLAND_FADE;
    let edges: Vec<Pixels> = (0..=HAZE_PIECES)
        .map(|piece| ui::snapped(band * (piece as f32 / HAZE_PIECES as f32), window))
        .collect();
    let haze = |at: usize| {
        background.opacity(ISLAND_HAZE * VeilRamp::Gentle.at(at as f32 / HAZE_PIECES as f32))
    };
    div()
        .absolute()
        .left_0()
        .right_0()
        .bottom_0()
        .h(band)
        .child(veil(
            VeilEdge::Bottom,
            VeilRamp::Gentle,
            band,
            ISLAND_BLUR,
            background,
            Corners::default(),
            window,
        ))
        .when(!theme.transparent, |this| {
            this.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .flex_col()
                    .children((0..HAZE_PIECES).map(|piece| {
                        div()
                            .flex_none()
                            .w_full()
                            .h(edges[piece + 1] - edges[piece])
                            .bg(linear_gradient(
                                180.,
                                linear_color_stop(haze(piece), 0.),
                                linear_color_stop(haze(piece + 1), 1.),
                            ))
                    })),
            )
        })
        .child(
            div()
                .id("island-guard")
                .absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .h(bar)
                .block_mouse_except_scroll(),
        )
}
