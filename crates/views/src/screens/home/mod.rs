use crate::chrome::Chrome;
use gpui::accesskit::Role;
use gpui::prelude::*;
use gpui::{AnyElement, App, Context, Entity, Pixels, Render, ScrollHandle, Window, div, px};
use i18n::t;
use state::{Home, Network, Playback, Sonora};
use ui::{ActiveTheme as _, Lazy, Mode, ScrollAnchors, Scrollbar, Scroller};

use crate::shared::picks::{Picks, PicksMotion, Shape};
use crate::shared::shelves::Shelves;
use crate::shared::tracks::{PlaybackStatus, playback_status};
use crate::shared::trouble;

const STEADY: Pixels = px(0.5);

pub(crate) struct HomeView {
    picks_motion: std::rc::Rc<PicksMotion>,
    home: Entity<Home>,
    playback: Entity<Playback>,
    playback_status: PlaybackStatus,
    shelves: Entity<Shelves>,
    width: Pixels,
    quick_picks: Pager,
    scrollbar: Entity<Scrollbar>,
    anchors: ScrollAnchors,
}

#[derive(Default)]
struct Pager {
    columns: usize,
    page: usize,
}

impl Pager {
    fn fit(&mut self, columns: usize, pages: usize) -> usize {
        if self.columns != columns {
            self.columns = columns;
            self.page = 0;
        }
        self.page = self.page.min(pages.saturating_sub(1));
        self.page
    }
}

impl HomeView {
    pub(crate) fn new(
        home: Entity<Home>,
        playback: Entity<Playback>,
        cx: &mut Context<Self>,
    ) -> Self {
        let me = cx.entity_id();
        let scrollbar = cx.new(|_| Scrollbar::new(ScrollHandle::new()).watching(me));
        let anchors = scrollbar.read(cx).anchors();

        cx.observe(&home, |_, _, cx| {
            cx.notify();
        })
        .detach();
        let chrome = Chrome::entity(cx);
        cx.observe(&chrome, |_, _, cx| cx.notify()).detach();

        let library = Sonora::global(cx).library.clone();
        cx.observe(&library, |_, _, cx| cx.notify()).detach();

        let shelves =
            cx.new(|_| Shelves::new("home-shelf", me, playback.clone()).magnetic(anchors.clone()));
        cx.observe(&shelves, |_, _, cx| cx.notify()).detach();

        let current_playback = playback_status(&playback, cx);
        cx.observe(&playback, |this, playback, cx| {
            let current = playback_status(&playback, cx);
            if this.playback_status != current {
                this.playback_status = current;
                cx.notify();
            }
        })
        .detach();

        Self {
            home,
            playback,
            playback_status: current_playback,
            shelves,
            width: Pixels::ZERO,
            quick_picks: Pager::default(),
            picks_motion: PicksMotion::new(me),
            scrollbar,
            anchors,
        }
    }

    /// Tells the feed whether this page is the one on screen, so it lands changes to what is
    /// drawn only while nobody is looking.
    pub(crate) fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        self.home
            .update(cx, |home, cx| home.set_visible(visible, cx));
    }

    /// Fetches the feed and the library it mixes from again.
    pub(crate) fn refresh(&mut self, cx: &mut Context<Self>) {
        self.home.update(cx, |home, cx| home.refresh(cx));
    }

    /// Whether Quick picks or the shelves are still on their way.
    pub(crate) fn is_loading(&self, cx: &App) -> bool {
        let home = self.home.read(cx);
        home.is_loading(cx) || home.is_feeding()
    }

    /// Recent plays and recommendations, with a skeleton while the provider loads them.
    fn quick_picks(&mut self, width: Pixels, cx: &mut Context<Self>) -> AnyElement {
        let items = self.home.read(cx).quick_picks();
        let shape = Shape::new(width, items.len());
        let pages = shape.pages;
        let page = self.quick_picks.fit(shape.columns, shape.pages);

        Picks::new(
            "quick-picks",
            items,
            self.playback.clone(),
            width,
            page,
            &self.picks_motion,
        )
        .title("home-quick-picks")
        .vacancy("home-quick-picks-empty")
        .loading(self.home.read(cx).is_loading(cx))
        .on_previous(cx.listener(|this, _, _, cx| {
            this.quick_picks.page = this.quick_picks.page.saturating_sub(1);
            cx.notify();
        }))
        .on_next(cx.listener(move |this, _, _, cx| {
            this.quick_picks.page = (this.quick_picks.page + 1).min(pages.saturating_sub(1));
            cx.notify();
        }))
        .into_any_element()
    }

    /// The page home shows in place of its shelves: the No connection state the moment the
    /// network is gone, since every row here comes from the provider, and the reason its feed
    /// failed otherwise. Asking for the feed again is the retry, and it starts the pauses
    /// between tries over.
    fn failure(&self, cx: &Context<Self>) -> Option<AnyElement> {
        if self.home.read(cx).is_local(cx) {
            return None;
        }
        let reason = match Network::lost(cx) {
            true => None,
            false => Some(self.home.read(cx).error()?.to_owned()),
        };
        let home = self.home.clone();

        Some(
            trouble::lost(
                "home-lost",
                t!("trouble-not-loaded"),
                reason.as_deref(),
                move |_, _, cx| {
                    home.update(cx, |home, cx| home.retry(cx));
                },
                cx,
            )
            .size_full()
            .into_any_element(),
        )
    }
}

impl Render for HomeView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let session = Sonora::global(cx).session.read(cx);
        if session.local_only() && session.local_paths().is_empty() && !session.scanning() {
            return div()
                .size_full()
                .child(crate::shared::local::unconfigured("home-local-folder"))
                .into_any_element();
        }
        if let Some(failure) = self.failure(cx) {
            return div()
                .id("home-failure")
                .role(Role::Alert)
                .size_full()
                .child(failure)
                .into_any_element();
        }

        let theme = *cx.theme();
        // The side padding sits on whole pixels, so Quick picks and the shelves under it are
        // laid out from one width and end on the same pixel at either side.
        let (inset, _) = Chrome::page_insets(cx);
        let pad = window.pixel_snap(inset + Chrome::margin(window, cx));
        let available = (Chrome::content(window, cx) - pad * 2.).max(ui::MIN_CONTENT);
        if (available - self.width).abs() >= STEADY {
            self.width = available;
        }

        let view = cx.entity();
        let picks = Lazy::new("home-quick-picks", move |_, cx| {
            view.update(cx, |this, cx| this.quick_picks(available, cx))
        });
        let sections = self.home.read(cx).sections();
        let feeding = self.home.read(cx).is_feeding();
        let width = self.width;
        let shelves = self
            .shelves
            .update(cx, |shelves, cx| match sections.is_empty() && feeding {
                true => shelves.pending(width, window, cx),
                false => vec![shelves.render(sections, Mode::Grid, width, window, cx)],
            });

        Scroller::new("home-page", &self.scrollbar)
            .hold()
            .bottom_inset(crate::chrome::Chrome::track_bottom(cx))
            .top_inset(crate::chrome::Chrome::sheet_corners(cx).top_right)
            .py(theme.metrics.inset)
            .px(pad)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_8()
                    .child(self.anchors.mark("quick-picks", picks))
                    .children(shelves),
            )
            .into_any_element()
    }
}
