use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, Div, Entity, EntityId, MouseDownEvent, Pixels, ScrollHandle,
    SharedString, Window, div, point,
};
use music::{GenreItem, Track};
use state::Playback;
use ui::{ActiveTheme as _, Card, Glide, Label, snapped};

use crate::shared::cards;
use crate::shared::shelves::{PagedHead, PagingClick};
use crate::shared::track_card::{ContextHandler, StartHandler, TrackCard};

/// How many rows a column of the deck holds unless the screen asks for another depth.
const ROWS: usize = 5;
const MAX_COLUMNS: usize = 3;
const MIN_COLUMN_WIDTH: Pixels = gpui::px(280.);
const PAGE_ALIGNMENT_TOLERANCE: Pixels = gpui::px(0.5);

pub(crate) fn column_count(width: Pixels) -> usize {
    ((width / MIN_COLUMN_WIDTH).floor().max(1.) as usize).min(MAX_COLUMNS)
}

#[derive(Clone, Copy)]
pub(crate) struct Shape {
    pub(crate) columns: usize,
    pub(crate) pages: usize,
    /// How many rows each column holds.
    rows: usize,
}

impl Shape {
    pub(crate) fn new(width: Pixels, count: usize) -> Self {
        Self::deep(width, count, ROWS)
    }

    /// The shape of a deck whose columns hold `rows` rows each, as [`Picks::rows`] sets it.
    pub(crate) fn deep(width: Pixels, count: usize, rows: usize) -> Self {
        let columns = column_count(width);
        let rows = rows.max(1);

        Self {
            columns,
            pages: count.div_ceil(columns * rows).max(1),
            rows,
        }
    }

    fn slots(self) -> usize {
        self.columns * self.rows
    }
}

/// What the deck lists: a run of tracks that queue together, or shelf items of any kind that
/// each stand alone.
enum Rows {
    Tracks(Rc<Vec<Track>>),
    Mixed(Rc<Vec<GenreItem>>),
}

impl Rows {
    fn len(&self) -> usize {
        match self {
            Self::Tracks(tracks) => tracks.len(),
            Self::Mixed(items) => items.len(),
        }
    }
}

/// Keeps a deck's animated paging position between renders.
pub(crate) struct PicksMotion {
    scroll: ScrollHandle,
    glide: Glide,
}

impl PicksMotion {
    pub(crate) fn new(host: EntityId) -> Self {
        let mut glide = Glide::default();
        glide.watch(host);
        Self {
            scroll: ScrollHandle::new(),
            glide,
        }
    }
}

/// A deck of list rows in up to three columns, with paging controls beside the heading.
#[derive(IntoElement)]
pub(crate) struct Picks {
    id: &'static str,
    title: &'static str,
    vacancy: &'static str,
    rows: Rows,
    playback: Entity<Playback>,
    width: Pixels,
    page: usize,
    depth: usize,
    detailed: bool,
    credited: bool,
    loading: bool,
    on_previous: Option<PagingClick>,
    on_next: Option<PagingClick>,
    on_context_menu: Option<ContextHandler>,
    on_start: Option<StartHandler>,
    motion: Option<ScrollHandle>,
}

impl Picks {
    pub(crate) fn new(
        id: &'static str,
        tracks: Rc<Vec<Track>>,
        playback: Entity<Playback>,
        width: Pixels,
        page: usize,
    ) -> Self {
        Self {
            id,
            title: "",
            vacancy: "",
            rows: Rows::Tracks(tracks),
            playback,
            width,
            page,
            depth: ROWS,
            detailed: false,
            credited: false,
            loading: false,
            on_previous: None,
            on_next: None,
            on_context_menu: None,
            on_start: None,
            motion: None,
        }
    }

    /// A deck of shelf items rather than tracks: each row plays or opens on its own, so
    /// `on_start` goes unused, and `on_context_menu` still names the row by its place.
    pub(crate) fn mixed(
        id: &'static str,
        items: Rc<Vec<GenreItem>>,
        playback: Entity<Playback>,
        width: Pixels,
        page: usize,
    ) -> Self {
        Self {
            id,
            title: "",
            vacancy: "",
            rows: Rows::Mixed(items),
            playback,
            width,
            page,
            depth: ROWS,
            detailed: false,
            credited: false,
            loading: false,
            on_previous: None,
            on_next: None,
            on_context_menu: None,
            on_start: None,
            motion: None,
        }
    }

    pub(crate) fn title(mut self, key: &'static str) -> Self {
        self.title = key;
        self
    }

    pub(crate) fn vacancy(mut self, key: &'static str) -> Self {
        self.vacancy = key;
        self
    }

    /// Holds `rows` rows in each column rather than five, for a deck that should stand lower.
    /// Whoever pages it counts the pages with [`Shape::deep`].
    pub(crate) fn rows(mut self, rows: usize) -> Self {
        self.depth = rows.max(1);
        self
    }

    pub(crate) fn detailed(mut self) -> Self {
        self.detailed = true;
        self
    }

    /// Names the artists on every detailed row, for a deck of songs by different artists.
    pub(crate) fn credited(mut self) -> Self {
        self.credited = true;
        self
    }

    pub(crate) fn loading(mut self, loading: bool) -> Self {
        self.loading = loading;
        self
    }

    pub(crate) fn on_previous(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_previous = Some(Box::new(handler));
        self
    }

    pub(crate) fn on_next(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_next = Some(Box::new(handler));
        self
    }

    pub(crate) fn on_context_menu(
        mut self,
        handler: impl Fn(usize, &MouseDownEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_context_menu = Some(Rc::new(handler));
        self
    }

    pub(crate) fn on_start(mut self, handler: impl Fn(usize, &mut App) + 'static) -> Self {
        self.on_start = Some(Rc::new(handler));
        self
    }

    /// Displays unframed columns and slides between pages with the supplied persistent motion.
    pub(crate) fn sliding(mut self, motion: &PicksMotion, window: &mut Window) -> Self {
        let shape = Shape::deep(self.width, self.rows.len(), self.depth);
        let page = self.page.min(shape.pages - 1);
        let goal = point(-self.width * page as f32, Pixels::ZERO);
        motion.glide.sync(&motion.scroll);
        if (motion.glide.goal(&motion.scroll).x - goal.x).abs() > PAGE_ALIGNMENT_TOLERANCE {
            motion.glide.aim(&motion.scroll, goal, window);
        }
        self.motion = Some(motion.scroll.clone());
        self
    }

    /// Builds a page's columns, preserving row actions and placeholders in either layout.
    fn deck_page(&self, shape: Shape, page: usize, row: Pixels, cx: &App) -> Div {
        let id = self.id;
        let first = page * shape.slots();
        let theme = cx.theme();
        let framed = self.motion.is_none();

        div()
            .flex()
            .when_else(
                framed,
                |deck| {
                    deck.gap_2()
                        .p_2()
                        .rounded(theme.radius)
                        .border_1()
                        .border_color(theme.border)
                },
                |deck| deck.flex_none().w(self.width).gap_4(),
            )
            .children((0..shape.columns).map(|column| {
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .flex_col()
                    .gap_1()
                    .when(framed && column > 0, |col| {
                        col.border_l_1().border_color(theme.border).pl_2()
                    })
                    .children((0..shape.rows).map(|slot| {
                        let place = first + column * shape.rows + slot;
                        self.deck_row(place, row, id, cx)
                    }))
            }))
    }

    fn deck_row(&self, place: usize, row: Pixels, id: &'static str, cx: &App) -> AnyElement {
        match &self.rows {
            rows if rows.len() == 0 => Card::skeleton((id, place)).into_any_element(),
            Rows::Tracks(tracks) if place < tracks.len() => {
                TrackCard::new(id, place, tracks.clone(), self.playback.clone())
                    .detailed(self.detailed)
                    .credited(self.credited)
                    .context(self.on_context_menu.clone())
                    .start(self.on_start.clone())
                    .render(cx)
                    .into_any_element()
            }
            Rows::Mixed(items) if place < items.len() => {
                cards::listed((id, place), &items[place], &self.playback, cx)
                    .aria_position_in_set(place + 1)
                    .aria_size_of_set(items.len())
                    .when_some(self.on_context_menu.clone(), |card, handler| {
                        card.menu(move |event, window, cx| handler(place, event, window, cx))
                    })
                    .into_any_element()
            }
            _ => div().flex_none().h(row).into_any_element(),
        }
    }
}

impl RenderOnce for Picks {
    fn render(mut self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let shape = Shape::deep(self.width, self.rows.len(), self.depth);
        let page = self.page.min(shape.pages - 1);
        let row = snapped(cx.theme().metrics.list_row, window);
        let empty = self.rows.len() == 0;
        let barren = empty && !self.loading;
        let id = self.id;

        div()
            .w_full()
            .flex()
            .flex_col()
            .child(
                PagedHead::new(id, i18n::lookup(self.title, None))
                    .pb_3()
                    .arrows(
                        (empty || page == 0, self.on_previous.take()),
                        (empty || page + 1 >= shape.pages, self.on_next.take()),
                    ),
            )
            .when(barren, |this| {
                let vacancy = i18n::lookup(self.vacancy, None);
                this.child(
                    Label::new(vacancy)
                        .vacant()
                        .spoken(SharedString::from(format!("{id}-vacancy"))),
                )
            })
            .when(!barren, |this| {
                let Some(scroll) = &self.motion else {
                    return this.child(self.deck_page(shape, page, row, cx));
                };
                this.child(
                    div()
                        .id(SharedString::from(format!("{id}-pages")))
                        .w_full()
                        .overflow_x_hidden()
                        .track_scroll(scroll)
                        .child(div().flex().children(
                            (0..shape.pages).map(|page| self.deck_page(shape, page, row, cx)),
                        )),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use gpui::px;

    use super::{ROWS, Shape, column_count};

    #[test]
    fn columns_follow_width_and_stop_at_three() {
        assert_eq!(column_count(px(279.)), 1);
        assert_eq!(column_count(px(560.)), 2);
        assert_eq!(column_count(px(840.)), 3);
        assert_eq!(column_count(px(2_000.)), 3);
    }

    #[test]
    fn pages_include_every_track() {
        assert_eq!(Shape::new(px(279.), 30).pages, 6);
        assert_eq!(Shape::new(px(560.), 30).pages, 3);
        assert_eq!(Shape::new(px(840.), 30).pages, 2);
        assert_eq!(Shape::new(px(840.), 0).pages, 1);
    }

    #[test]
    fn the_deck_keeps_its_shape_whatever_it_holds() {
        for count in 0..80 {
            for width in [px(279.), px(560.), px(840.)] {
                let shape = Shape::new(width, count);

                assert_eq!(shape.slots(), shape.columns * ROWS);
                assert!(shape.pages * shape.slots() >= count);
                assert!((shape.pages - 1) * shape.slots() < count.max(1));
            }
        }
    }

    #[test]
    fn a_lower_deck_pages_more_often() {
        assert_eq!(Shape::deep(px(560.), 30, 3).pages, 5);
        assert_eq!(Shape::deep(px(840.), 30, 3).slots(), 9);
        assert_eq!(Shape::deep(px(840.), 0, 3).pages, 1);
    }
}
