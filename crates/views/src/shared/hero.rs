use std::rc::Rc;
use ui::Theme;

use gpui::accesskit::Role;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, Context, Div, ElementId, Entity, FontWeight, MouseButton,
    MouseDownEvent, Pixels, Rems, SharedString, Stateful, Window, div, px, relative, rems,
};
use i18n::t;
use music::{Album, Track};
use state::{Origin, Playback};
use ui::{
    ActiveTheme as _, Artwork, Button, ExplicitBadge, Flight, LEADING, MenuItem, Perch, Pin,
    Pinnable as _, Skeleton, TableState, Tails as _, Text, Tipped as _, runtime, spoken,
};

use crate::shared::tracks::{self, TrackSource};

/// How wide the skeleton bars of a pending hero reach, for the title, the meta line and the
/// row of actions.
const TITLE_SKELETON: Pixels = px(240.);
const META_SKELETON: Pixels = px(180.);
const ACTION_SKELETON: Pixels = px(96.);
/// The space between the cover and the text beside it.
const COVER_GAP: Rems = rems(1.25);
/// The space between the buttons in a row of hero actions.
pub(crate) const ACTION_GAP: Rems = rems(0.5);
/// The name a clickable hero cover is seen under, for the cover viewer to fly from and back to.
pub(crate) const COVER_FLIGHT: &str = "hero-cover";

/// One copyright line, with a © in front unless the provider already led it with © or ℗.
pub(crate) fn copyright_notice(text: &str) -> SharedString {
    match text.starts_with(['©', '℗']) {
        true => SharedString::from(text.to_owned()),
        false => t!("song-copyright", notice = text),
    }
}

/// The notices an album page prints under its tracks: the provider's copyright lines, or the
/// label behind ℗ when the provider names only that. Matching © and ℗ bodies share a line.
pub(crate) fn copyright_notices(album: &Album) -> Vec<SharedString> {
    if !album.copyrights.is_empty() {
        let mut notices: Vec<(String, bool, bool)> = Vec::new();
        for line in &album.copyrights {
            let text = line.trim();
            let recording = text.starts_with('℗');
            let body = text.trim_start_matches(['©', '℗']).trim();
            if body.is_empty() {
                continue;
            }
            if let Some((_, copyright, phonogram)) =
                notices.iter_mut().find(|(known, _, _)| known == body)
            {
                *copyright |= !recording;
                *phonogram |= recording;
            } else {
                notices.push((body.to_owned(), !recording, recording));
            }
        }
        return notices
            .into_iter()
            .map(
                |(body, copyright, recording)| match (copyright, recording) {
                    (true, true) => t!("album-copyright-combined", notice = &body),
                    (false, true) => t!("album-label", label = &body),
                    _ => copyright_notice(&body),
                },
            )
            .collect();
    }
    match album.label_name() {
        None => Vec::new(),
        Some(label) => vec![t!("album-label", label = label)],
    }
}

pub(crate) fn release_date_label(value: music::ReleaseDate) -> SharedString {
    let (year, month, day) = value.parts();
    let year = format!("{year:04}");
    let month = match month {
        Some(1) => t!("month-1"),
        Some(2) => t!("month-2"),
        Some(3) => t!("month-3"),
        Some(4) => t!("month-4"),
        Some(5) => t!("month-5"),
        Some(6) => t!("month-6"),
        Some(7) => t!("month-7"),
        Some(8) => t!("month-8"),
        Some(9) => t!("month-9"),
        Some(10) => t!("month-10"),
        Some(11) => t!("month-11"),
        Some(12) => t!("month-12"),
        _ => return SharedString::from(year),
    };
    match day {
        Some(day) => t!(
            "date-full",
            month = &month,
            day = day.to_string(),
            year = year
        ),
        None => t!("date-month-year", month = &month, year = year),
    }
}

/// The line of facts under a hero title, joined by bullets. Its text items reach screen readers
/// as labels, while an element item has to name itself.
#[derive(IntoElement, Default)]
pub(crate) struct HeroMetaStrip {
    items: Vec<MetaItem>,
}

/// One fact on a `HeroMetaStrip`.
enum MetaItem {
    Text(SharedString),
    Element(AnyElement),
}

impl HeroMetaStrip {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn text(mut self, text: impl Into<SharedString>) -> Self {
        self.items.push(MetaItem::Text(text.into()));
        self
    }

    pub(crate) fn item(mut self, item: impl IntoElement) -> Self {
        self.items.push(MetaItem::Element(item.into_any_element()));
        self
    }

    /// Adds a runtime when the tracks have a known duration.
    pub(crate) fn duration(self, duration: Option<std::time::Duration>) -> Self {
        match duration.filter(|duration| !duration.is_zero()) {
            Some(duration) => self.text(runtime(duration)),
            None => self,
        }
    }
}

impl RenderOnce for HeroMetaStrip {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = *cx.theme();
        let mut strip = div()
            .flex()
            .flex_wrap()
            .items_center()
            .min_w_0()
            .gap_1()
            .text_size(theme.text(Text::Small))
            .text_color(theme.muted_foreground);

        for (index, item) in self.items.into_iter().enumerate() {
            let item = match item {
                MetaItem::Text(text) => spoken(("hero-meta", index), text)
                    .flex_none()
                    .into_any_element(),
                MetaItem::Element(item) => item,
            };
            strip = strip.child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_1()
                    .when(index > 0, |this| this.child("•"))
                    .child(item),
            );
        }

        strip
    }
}

/// The tracks ready to play, or a collection to load when its button is pressed.
enum Listing {
    Owned(Vec<Track>),
    Listed(Entity<TableState<TrackSource>>),
    Origin(Option<Origin>),
}

impl Listing {
    fn can_start(&self, cx: &App) -> bool {
        match self {
            Self::Owned(tracks) => tracks.iter().any(|track| track.playable),
            Self::Listed(table) => tracks::first_playable(table, cx).is_some(),
            Self::Origin(origin) => origin.is_some(),
        }
    }

    fn holds(&self, id: &str, cx: &App) -> bool {
        match self {
            Self::Owned(tracks) => tracks.iter().any(|track| track.id.as_deref() == Some(id)),
            Self::Listed(table) => tracks::holds(table, id, cx),
            Self::Origin(_) => false,
        }
    }

    fn whence(&self, cx: &App) -> Option<Origin> {
        match self {
            Self::Owned(_) => None,
            Self::Listed(table) => tracks::whence(table, cx),
            Self::Origin(origin) => origin.clone(),
        }
    }

    /// Loads a collection on demand or starts the tracks already held by the page.
    fn start(
        &self,
        playback: &mut Playback,
        shuffle: bool,
        from: Option<Origin>,
        cx: &mut Context<Playback>,
    ) {
        let tracks = match self {
            Self::Origin(origin) => {
                if let Some(origin) = origin.clone() {
                    match shuffle {
                        true => playback.shuffle_origin(origin, cx),
                        false => playback.play_origin(origin, cx),
                    }
                }
                return;
            }
            Self::Owned(tracks) => tracks.clone(),
            Self::Listed(table) => tracks::ordered(table, cx),
        };
        let from = from.or_else(|| self.whence(cx));
        match shuffle {
            true => playback.shuffle_any(tracks, from, cx),
            false => playback.start_any(tracks, from, cx),
        }
    }
}

/// A page's Play or Shuffle button, using loaded tracks or an origin fetched on demand.
#[derive(IntoElement)]
pub(crate) struct HeroPlayButton {
    id: ElementId,
    label: Option<SharedString>,
    listing: Listing,
    from: Option<Origin>,
    shuffled: bool,
    compact: bool,
    playback: Entity<Playback>,
}

impl HeroPlayButton {
    pub(crate) fn new(
        id: impl Into<ElementId>,
        tracks: Vec<Track>,
        playback: Entity<Playback>,
    ) -> Self {
        Self {
            id: id.into(),
            label: None,
            listing: Listing::Owned(tracks),
            from: None,
            shuffled: false,
            compact: false,
            playback,
        }
    }

    pub(crate) fn labeled(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        tracks: Vec<Track>,
        playback: Entity<Playback>,
    ) -> Self {
        Self {
            id: id.into(),
            label: Some(label.into()),
            listing: Listing::Owned(tracks),
            from: None,
            shuffled: false,
            compact: false,
            playback,
        }
    }

    /// Fetches the whole collection on press instead of playing only the page's loaded rows.
    pub(crate) fn load_origin(mut self, origin: Option<Origin>) -> Self {
        self.listing = Listing::Origin(origin);
        self
    }

    /// Uses an icon-only transport in a compact persistent header.
    pub(crate) fn compact(mut self, compact: bool) -> Self {
        self.compact = compact;
        self
    }

    /// The Shuffle button beside Play: an icon-only outline button that turns shuffle on and
    /// starts the tracks from a random one, never mirroring the transport state.
    pub(crate) fn shuffle(
        id: impl Into<ElementId>,
        tracks: Vec<Track>,
        playback: Entity<Playback>,
    ) -> Self {
        Self {
            shuffled: true,
            ..Self::new(id, tracks, playback)
        }
    }

    /// `shuffle` over a table's rows, in their displayed order.
    pub(crate) fn shuffle_listed(
        id: impl Into<ElementId>,
        table: &Entity<TableState<TrackSource>>,
        playback: Entity<Playback>,
    ) -> Self {
        Self {
            shuffled: true,
            ..Self::listed(id, table, playback)
        }
    }

    pub(crate) fn listed(
        id: impl Into<ElementId>,
        table: &Entity<TableState<TrackSource>>,
        playback: Entity<Playback>,
    ) -> Self {
        Self {
            id: id.into(),
            label: None,
            listing: Listing::Listed(table.clone()),
            from: None,
            shuffled: false,
            compact: false,
            playback,
        }
    }

    pub(crate) fn listed_labeled(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        table: &Entity<TableState<TrackSource>>,
        playback: Entity<Playback>,
    ) -> Self {
        Self {
            id: id.into(),
            label: Some(label.into()),
            listing: Listing::Listed(table.clone()),
            from: None,
            shuffled: false,
            compact: false,
            playback,
        }
    }

    /// The labels the Play button switches between. They are kept short and its width fits the
    /// wider of them, so the buttons beside it stay put as playback starts and stops.
    fn labels() -> [SharedString; 2] {
        [t!("common-play"), t!("play-pause")]
    }

    /// How wide the button draws, the same whatever its label says.
    pub(crate) fn width(&self, window: &Window) -> Pixels {
        match self.shuffled {
            true => Button::width(std::iter::empty::<SharedString>(), window),
            false => Button::width(Self::labels(), window),
        }
    }

    /// The shuffle as a menu item, for a hero whose Shuffle button folded into its overflow
    /// menu.
    pub(crate) fn shuffle_item(self, cx: &App) -> MenuItem {
        let disabled = !self.listing.can_start(cx);
        let listing = self.listing;
        let from = self.from;
        let playback = self.playback;

        MenuItem::new("hero-shuffle", t!("player-shuffle"))
            .icon("icons/shuffle.svg")
            .when(disabled, MenuItem::disabled)
            .on_click(move |_, _, cx| {
                playback.update(cx, |playback, cx| {
                    listing.start(playback, true, from.clone(), cx)
                });
            })
    }

    fn shuffle_button(self, cx: &App) -> Button {
        let disabled = !self.listing.can_start(cx);
        let listing = self.listing;
        let from = self.from;
        let playback = self.playback;

        Button::new(self.id)
            .icon("icons/shuffle.svg")
            .tooltip("player-shuffle")
            .outline()
            .disabled(disabled)
            .on_click(move |_, _, cx| {
                playback.update(cx, |playback, cx| {
                    listing.start(playback, true, from.clone(), cx)
                });
            })
    }
}

impl RenderOnce for HeroPlayButton {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        if self.shuffled {
            return div().flex().child(self.shuffle_button(cx));
        }
        let playing = {
            let playback = self.playback.read(cx);
            match self.from.clone().or_else(|| self.listing.whence(cx)) {
                Some(origin) => playback.playing_from(&origin, cx),
                None => playback
                    .track()
                    .and_then(|track| track.id.as_deref())
                    .filter(|current| self.listing.holds(current, cx))
                    .and_then(|_| playback.control()),
            }
        };
        let [play, pause] = Self::labels();
        let play = self.label.clone().unwrap_or(play);
        let reserve = [play.clone(), pause.clone()];
        let (label, icon) = match playing {
            Some(true) => (pause, "icons/pause-filled.svg"),
            Some(false) | None => (play, "icons/play-filled.svg"),
        };
        let disabled = !self.listing.can_start(cx);
        let listing = self.listing;
        let from = self.from;
        let playback = self.playback;

        div().flex().child(
            Button::new(self.id)
                .when(!self.compact, |button| button.label(label).reserve(reserve))
                .when(self.compact, |button| {
                    button.tooltip(match playing {
                        Some(true) => "play-pause",
                        _ => "play-resume",
                    })
                })
                .icon(icon)
                .primary()
                .disabled(disabled)
                .on_click(move |_, _, cx| {
                    playback.update(cx, |playback, cx| match playing {
                        Some(_) => playback.toggle_play(cx),
                        None => listing.start(playback, false, from.clone(), cx),
                    });
                }),
        )
    }
}

type DragStart = Box<dyn Fn(&MouseDownEvent, &mut Window, &mut App) + 'static>;
type CoverHandler = dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static;
type CoverClick = Box<CoverHandler>;

#[derive(IntoElement)]
pub(crate) struct PageHero {
    id: ElementId,
    title: SharedString,
    cover: Option<String>,
    cover_preview: Option<String>,
    fallback: Option<SharedString>,
    accent: bool,
    eyebrow: Option<SharedString>,
    top_bar: Option<AnyElement>,
    meta: Option<AnyElement>,
    actions: Option<AnyElement>,
    circle: bool,
    explicit: bool,
    drag_start: Option<DragStart>,
    cover_click: Option<CoverClick>,
    cover_away: bool,
    pin: Option<Pin>,
    pending: bool,
    compact: bool,
}

impl PageHero {
    pub(crate) fn new(id: impl Into<ElementId>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            cover: None,
            cover_preview: None,
            fallback: None,
            accent: false,
            eyebrow: None,
            top_bar: None,
            meta: None,
            actions: None,
            circle: false,
            explicit: false,
            drag_start: None,
            cover_click: None,
            cover_away: false,
            pin: None,
            pending: false,
            compact: false,
        }
    }

    /// The width a hero `width` wide leaves beside its cover for the title and the actions.
    pub(crate) fn room(width: Pixels, window: &Window, cx: &App) -> Pixels {
        width - cx.theme().metrics.cover - COVER_GAP.to_pixels(window.rem_size())
    }

    /// Renders the same title, artwork, metadata and actions as one persistent row.
    pub(crate) fn compact(mut self, compact: bool) -> Self {
        self.compact = compact;
        self
    }

    pub(crate) fn pin(mut self, pin: Option<Pin>) -> Self {
        self.pin = pin;
        self
    }

    pub(crate) fn drag_start(
        mut self,
        handler: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.drag_start = Some(Box::new(handler));
        self
    }

    pub(crate) fn cover(mut self, cover: Option<String>) -> Self {
        self.cover = cover;
        self
    }

    /// Makes the cover a button that opens it, named and announced as View cover.
    pub(crate) fn on_cover_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.cover_click = Some(Box::new(handler));
        self
    }

    /// Leaves the clickable cover undrawn while the cover viewer shows it, so the viewer's copy
    /// reads as this one lifted off the page and set back down.
    /// Keeps the available cover visible until the replacement has decoded.
    pub(crate) fn cover_preview(mut self, preview: Option<String>) -> Self {
        self.cover_preview = preview.filter(|url| Some(url) != self.cover.as_ref());
        self
    }

    pub(crate) fn cover_away(mut self, away: bool) -> Self {
        self.cover_away = away;
        self
    }

    /// The corner radius of the hero cover, which a cover flying to or from it eases towards.
    pub(crate) fn cover_radius(theme: &Theme) -> Pixels {
        theme.radius * 1.5
    }

    pub(crate) fn fallback(mut self, icon: impl Into<SharedString>) -> Self {
        self.fallback = Some(icon.into());
        self
    }

    pub(crate) fn accent(mut self) -> Self {
        self.accent = true;
        self
    }

    pub(crate) fn eyebrow(mut self, eyebrow: impl Into<SharedString>) -> Self {
        self.eyebrow = Some(eyebrow.into());
        self
    }

    /// Puts a category label and controls above the content, in place of the eyebrow.
    pub(crate) fn top_bar(
        mut self,
        category: impl Into<SharedString>,
        tools: impl IntoElement,
        cx: &App,
    ) -> Self {
        self.top_bar = Some(crate::shared::page::row(
            eyebrow_label(category.into(), cx),
            tools,
        ));
        self
    }

    pub(crate) fn meta(mut self, meta: impl IntoElement) -> Self {
        self.meta = Some(meta.into_any_element());
        self
    }

    pub(crate) fn actions(mut self, actions: impl IntoElement) -> Self {
        self.actions = Some(actions.into_any_element());
        self
    }

    pub(crate) fn circle(mut self) -> Self {
        self.circle = true;
        self
    }

    pub(crate) fn explicit(mut self, explicit: bool) -> Self {
        self.explicit = explicit;
        self
    }

    /// Draws the cover, title, meta line and actions as skeletons while the page has nothing
    /// to fill them with yet. The eyebrow stays, since it names the kind of page.
    pub(crate) fn pending(mut self, pending: bool) -> Self {
        self.pending = pending;
        self
    }
}

impl RenderOnce for PageHero {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = *cx.theme();

        if self.compact {
            return div()
                .id(self.id)
                .when_some(self.pin, |hero, pin| hero.pin(pin))
                .when_some(self.drag_start, |hero, handler| {
                    hero.on_mouse_down(MouseButton::Right, move |event, window, cx| {
                        handler(event, window, cx)
                    })
                })
                .flex()
                .items_center()
                .gap_3()
                .w_full()
                .min_w_0()
                .overflow_hidden()
                .h(theme.metrics.control + theme.metrics.pad * 2.)
                .child(
                    Artwork::new(self.cover)
                        .size(theme.metrics.control)
                        .when_some(self.fallback, Artwork::fallback)
                        .when(self.accent, Artwork::accent)
                        .when(self.circle, Artwork::circle),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(theme.text(Text::Large))
                        .font_weight(FontWeight::BOLD)
                        .child(self.title),
                )
                .children(
                    self.actions.map(|actions| {
                        div().flex().flex_1().min_w_0().justify_end().child(actions)
                    }),
                );
        }

        let art = theme.metrics.cover;
        let head = self.top_bar.or_else(|| {
            self.eyebrow
                .map(|eyebrow| eyebrow_label(eyebrow, cx).into_any_element())
        });
        let drag_start = self.drag_start.map(Rc::from);
        let starter = drag_start.clone();
        let cover_click: Option<Rc<CoverHandler>> = self.cover_click.map(Rc::from);

        let hero = div()
            .id(self.id.clone())
            .when_some(self.pin.filter(|_| !self.pending), |hero, pin| {
                hero.pin(pin)
            })
            .flex()
            .w_full()
            .min_w_0()
            .flex_none()
            .items_end()
            .gap(COVER_GAP)
            .pb_6();
        let content = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h(art)
            .justify_end()
            .gap_2()
            .line_height(relative(LEADING))
            .children(head);

        if self.pending {
            return hero
                .child(
                    Skeleton::new()
                        .flex_none()
                        .size(art)
                        .rounded(theme.radius * 1.5)
                        .when(self.circle, |skeleton| skeleton.rounded_full()),
                )
                .child(
                    content
                        .child(
                            skeleton_line(theme.text(Text::Display)).child(
                                Skeleton::new()
                                    .w(TITLE_SKELETON)
                                    .h(theme.text(Text::Display)),
                            ),
                        )
                        .child(
                            skeleton_line(theme.text(Text::Small))
                                .child(Skeleton::new().w(META_SKELETON).h(theme.metrics.pad)),
                        )
                        .child(
                            div()
                                .pt_1()
                                .child(Skeleton::new().w(ACTION_SKELETON).h(theme.metrics.control)),
                        ),
                );
        }

        hero.child({
            let artwork = Artwork::new(self.cover)
                .size(art)
                .corner_radius(Self::cover_radius(&theme))
                .when(self.circle, Artwork::circle)
                .when_some(self.fallback, Artwork::fallback)
                .when(self.accent, Artwork::accent);
            let cover = div()
                .flex_none()
                .when_some(starter, |this, drag_start: Rc<DragStart>| {
                    this.on_mouse_down(MouseButton::Right, move |event, window, cx| {
                        drag_start(event, window, cx)
                    })
                });
            match cover_click {
                // The cover viewer flies its copy out of this one and back into it.
                Some(on_cover) => cover
                    .id((self.id.clone(), "cover"))
                    .role(Role::Button)
                    .aria_label(t!("cover-view"))
                    .tip_label(t!("cover-view"), Perch::Above)
                    .cursor_pointer()
                    .on_click(move |event, window, cx| on_cover(event, window, cx))
                    .child(
                        Flight::new(
                            (self.id.clone(), "cover-flight"),
                            div()
                                .when(self.cover_away, |this| this.invisible())
                                .child(artwork),
                        )
                        .follows(false)
                        .seen_as(COVER_FLIGHT),
                    )
                    .into_any_element(),
                None => cover.child(artwork).into_any_element(),
            }
        })
        .child(
            content
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .min_w_0()
                        .text_size(theme.text(Text::Display))
                        .font_weight(FontWeight::BOLD)
                        .child(
                            div()
                                .id((self.id.clone(), "title"))
                                .role(Role::Heading)
                                .aria_level(1)
                                .aria_label(self.title.clone())
                                .min_w_0()
                                .truncate()
                                .tails()
                                .when(!self.title.is_empty(), |this| {
                                    this.tip_label(self.title.clone(), Perch::Below)
                                })
                                .when_some(drag_start, |this, drag_start: Rc<DragStart>| {
                                    this.on_mouse_down(
                                        MouseButton::Right,
                                        move |event, window, cx| drag_start(event, window, cx),
                                    )
                                })
                                .child(self.title),
                        )
                        .when(self.explicit, |this| {
                            this.child(
                                div()
                                    .id((self.id.clone(), "explicit"))
                                    .role(Role::Image)
                                    .aria_label(t!("song-explicit"))
                                    .flex_none()
                                    .child(ExplicitBadge::new()),
                            )
                        }),
                )
                .children(self.meta)
                .children(self.actions.map(|actions| {
                    div()
                        .flex()
                        .items_center()
                        .w_full()
                        .min_w_0()
                        .pt_1()
                        .child(actions)
                })),
        )
    }
}

/// The kind of page above the hero title, which screen readers reach as a label.
fn eyebrow_label(label: SharedString, cx: &App) -> Stateful<Div> {
    let theme = cx.theme();

    div()
        .id("hero-eyebrow")
        .role(Role::Label)
        .aria_label(label.clone())
        .text_size(theme.text(Text::Small))
        .text_color(theme.muted_foreground)
        .font_weight(FontWeight::SEMIBOLD)
        .child(label)
}

/// A row as tall as one line of text at `size`, so the skeleton bar inside it takes the room of
/// the text it stands in for and the hero keeps its layout once the page loads.
fn skeleton_line(size: Pixels) -> Div {
    div().flex().items_center().h(size * LEADING)
}
