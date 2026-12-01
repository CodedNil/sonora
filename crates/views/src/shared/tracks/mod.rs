mod columns;
mod sieve;
mod sort;

use crate::shared::blend::{Joined, Reach};
use i18n::t;
use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::collections::HashMap;
use std::rc::Rc;
use ui::{ActiveTheme as _, Choice, Filter, FilterChange, FilterKind};

use crate::shared::menus::{Item, ItemMenu};
use gpui::accesskit::Role;
use gpui::prelude::FluentBuilder as _;
use gpui::prelude::StatefulInteractiveElement as _;
use gpui::{
    AnyElement, App, Context, ElementId, Entity, Hsla, InteractiveElement as _, IntoElement as _,
    ParentElement as _, SharedString, Styled as _, WeakEntity, div,
};
use music::{Album, Arrival, ArtistRef, Track};
use router::Destination;
use state::{
    ArtistDetail, Detail, History, Library, LibraryPart, Network, Origin, Playback, Progress,
    Reorder, Shelf, Sonora, TrackCounts,
};
use ui::{
    ArrowRing, Button, Cell, ColumnSpec, Menu, Pending, Pin, ROW_GROUP, RowMoves, Scrollbar,
    TableSource, TableState, Text,
};

use crate::chrome::tools;
use crate::shared::cells;
use crate::shared::pins::{Pinned as _, origin_tag};

pub(crate) use columns::{
    HISTORY_COLUMNS, LIBRARY_COLUMNS, SONGS_COLUMNS, TrackField, album_columns, artist_columns,
    playlist_columns,
};
pub(crate) use sieve::TrackSieve;
pub(crate) use sort::initial;

use sieve::{FACETS, RANGES};
use sort::hits;

/// The keys of the filters that offer a list of options to pick from, each needing a submenu of
/// its own.
pub(crate) fn choice_filters() -> impl Iterator<Item = &'static str> {
    FACETS.iter().map(|(key, _)| *key)
}

/// How strongly an unsaved track's heart shows on its row.
const SETTLED: f32 = 0.5;

/// The current track, its `Playback::control` and its queue origin. A screen keeps the last
/// status and redraws only when it changes, including a move between collections of the same song.
pub(crate) type PlaybackStatus = (Option<String>, Option<bool>, Option<Origin>);

pub(crate) fn playback_status(playback: &Entity<Playback>, cx: &App) -> PlaybackStatus {
    let playback = playback.read(cx);
    let (track, playing) = track_playback(playback, cx);
    (track, playing, playback.shown_origin(cx))
}

fn track_playback(playback: &Playback, cx: &App) -> (Option<String>, Option<bool>) {
    if let Some(remote) = playback.steered(cx) {
        return (
            remote.state.track.as_ref().map(|track| track.id.clone()),
            remote.state.track.as_ref().map(|_| remote.state.playing),
        );
    }
    let track = playback.track().and_then(|track| track.id.clone());
    (track, playback.control())
}
pub(crate) trait Tracks: 'static {
    fn tracks<'a>(&self, cx: &'a App) -> Joined<'a, Track>;
    fn is_loading(&self, cx: &App) -> bool;

    /// The skeleton rows the table draws before the first tracks arrive. A list that leaves
    /// the default fills the viewport with them while it loads.
    fn pending(&self, cx: &App) -> Option<Pending> {
        self.is_loading(cx).then_some(Pending::Screen)
    }

    /// The order the rows were added in, for a list with no date on each row. None for a list
    /// that has dates or comes in some other order.
    fn arrival(&self, _cx: &App) -> Option<Arrival> {
        None
    }

    /// When a row was added, as the Date added column shows and sorts it. A list may leave out
    /// a date the track carries when its neighbours from the same provider have none.
    fn added_at(&self, track: &Track, _cx: &App) -> Option<i64> {
        track.added_at.map(music::Timestamp::as_second)
    }
}

pub(crate) fn first_playable(table: &Entity<TableState<TrackSource>>, cx: &App) -> Option<usize> {
    let state = table.read(cx);
    let delegate = state.delegate();

    (0..delegate.row_count()).find(|display| {
        delegate
            .source()
            .peek(delegate.row(*display), cx)
            .is_some_and(|track| track.playable)
    })
}

pub(crate) fn holds(table: &Entity<TableState<TrackSource>>, id: &str, cx: &App) -> bool {
    let state = table.read(cx);
    let delegate = state.delegate();

    (0..delegate.row_count()).any(|display| {
        delegate
            .source()
            .peek(delegate.row(display), cx)
            .is_some_and(|track| track.id.as_deref() == Some(id))
    })
}

pub(crate) fn whence(table: &Entity<TableState<TrackSource>>, cx: &App) -> Option<Origin> {
    table.read(cx).delegate().source().whence(cx)
}

pub(crate) fn ordered(table: &Entity<TableState<TrackSource>>, cx: &App) -> Vec<Track> {
    let state = table.read(cx);
    let delegate = state.delegate();

    (0..delegate.row_count())
        .filter_map(|display| delegate.source().at(delegate.row(display), cx))
        .collect()
}

pub(crate) fn drop_picked(table: &Entity<TableState<TrackSource>>, cx: &mut App) {
    drop_picked_if(table, |_| true, cx);
}

/// Drops the picked rows that `keep` holds to, and leaves the rest of the pick alone. It runs
/// without asking, since every removal it makes is reported in a toast with an Undo.
pub(crate) fn drop_picked_if(
    table: &Entity<TableState<TrackSource>>,
    keep: impl Fn(&Track) -> bool,
    cx: &mut App,
) {
    let rows = table.read(cx).delegate().picked();
    if rows.is_empty() {
        return;
    }
    let (tracks, playlist, history) = {
        let state = table.read(cx);
        let source = state.delegate().source();
        let tracks: Vec<Track> = rows
            .iter()
            .filter_map(|&row| source.at(row, cx))
            .filter(|track| keep(track))
            .collect();
        (tracks, source.playlist.clone(), source.history.clone())
    };
    if tracks.is_empty() {
        return;
    }
    forget(&tracks, playlist.as_ref(), history.as_ref(), cx);
    table.update(cx, |table, cx| {
        table.delegate_mut().clear_selection();
        cx.notify();
    });
}

fn forget(
    tracks: &[Track],
    playlist: Option<&Entity<Detail>>,
    history: Option<&Entity<History>>,
    cx: &mut App,
) {
    if let Some(detail) = playlist {
        let ids: Vec<String> = tracks.iter().filter_map(|track| track.id.clone()).collect();
        if !ids.is_empty() {
            detail.update(cx, |detail, cx| detail.remove_tracks_from_playlist(ids, cx));
        }
        return;
    }
    if let Some(history) = history {
        history.update(cx, |history, cx| {
            for track in tracks {
                history.remove(track, cx);
            }
        });
        return;
    }
    let library = Sonora::global(cx).library.clone();
    library.update(cx, |library, cx| {
        library.save_tracks(tracks.to_vec(), false, cx)
    });
}

type Whence = Rc<dyn Fn(&App) -> Option<Origin>>;

pub(crate) struct TrackSource {
    columns: &'static [ColumnSpec<TrackField>],
    whence: Option<Whence>,
    provider: Rc<dyn Tracks>,
    playback: Entity<Playback>,
    is_liked: Option<Entity<Library>>,
    /// Whether the rows are the library's own, both shelves of it. Offline mode keeps the
    /// streaming ones to their downloads, and only a catalog shelf's rows carry hearts.
    shelved: bool,
    /// The shelf the Local only or Streaming only filter keeps the library rows to.
    reach: Reach,
    album: Option<Entity<Detail>>,
    playlist: Option<Entity<Detail>>,
    /// The artist whose page lists the tracks, whose name the rows leave out.
    artist: Option<Entity<ArtistDetail>>,
    history: Option<Entity<History>>,
    menu: ItemMenu,
    table: Option<WeakEntity<TableState<TrackSource>>>,
    sieve: TrackSieve,
    counts: Entity<TrackCounts>,
    spread: RefCell<Option<[Vec<f32>; RANGES.len()]>>,
}

/// Returns the sorted, unique values a track field can meaningfully filter.
fn distinct_values(tracks: Joined<'_, Track>, value: impl Fn(&Track) -> Option<f32>) -> Vec<f32> {
    let mut values: Vec<_> = tracks.iter().filter_map(value).collect();
    values.sort_by(f32::total_cmp);
    values.dedup();
    values
}

/// The distinct words `words` picks from the facts, as options with the commonest first, `picked`
/// ones on. A picked word no track carries is still offered, last, so it can be cleared.
fn choices(
    tracks: Joined<'_, Track>,
    words: sieve::Words,
    picked: Option<&[String]>,
    key: &str,
) -> Vec<Choice> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for word in tracks.iter().flat_map(|track| words.read(track)) {
        *counts.entry(word).or_default() += 1;
    }
    for id in picked.into_iter().flatten() {
        counts.entry(id).or_default();
    }
    let mut ranked: Vec<_> = counts.into_iter().collect();
    ranked.sort_by(|(a, x), (b, y)| y.cmp(x).then(a.cmp(b)));
    ranked
        .into_iter()
        .map(|(id, _)| Choice {
            id: id.to_owned().into(),
            // Known mood names are localized; provider-specific words retain their own labels.
            label: match key {
                "filter-genre" => title_case(id).into(),
                "filter-mood" => t!(
                    "mood-name",
                    mood = id,
                    fallback = capitalised(id).to_string()
                ),
                _ => capitalised(id),
            },
            on: picked.is_some_and(|picked| picked.iter().any(|word| word == id)),
        })
        .collect()
}

/// Capitalizes each word in a provider genre while keeping punctuation and spacing.
fn title_case(text: &str) -> String {
    let mut start = true;
    let mut result = String::new();
    for ch in text.chars() {
        if start && ch.is_alphabetic() {
            result.extend(ch.to_uppercase());
        } else {
            result.push(ch);
        }
        start = !ch.is_alphanumeric();
    }
    result
}

/// A descriptive word with its first letter in capitals, as a provider words it in lowercase.
fn capitalised(word: &str) -> SharedString {
    let mut letters = word.chars();
    match letters.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), letters.as_str()).into(),
        None => SharedString::default(),
    }
}

/// What the number at the head of a row counts.
#[derive(Clone, Copy, PartialEq)]
enum Numbering {
    /// The row's place in the list, for anything that is not an album in order.
    Listing,
    /// The track's own number on the album.
    Track,
    /// The track's number behind its disc, for an album that spans more than one.
    Disc,
}

/// The disc a track sits on. Providers disagree on what an absent disc tag means, so a
/// single-disc album reads as disc one either way.
fn disc(track: &Track) -> u32 {
    track.disc_number.max(1)
}

impl TrackSource {
    /// Uses the row's own count first, then the shared lazily loaded provider count.
    fn playcount(&self, track: &Track, cx: &App) -> Option<u64> {
        track
            .playcount
            .or_else(|| self.counts.read(cx).get(track.id.as_deref()?))
    }

    pub(crate) fn new(
        columns: &'static [ColumnSpec<TrackField>],
        provider: impl Tracks,
        playback: Entity<Playback>,
        playlist_scrollbar: Entity<Scrollbar>,
        cx: &mut App,
    ) -> Self {
        Self {
            columns,
            whence: None,
            provider: Rc::new(provider),
            playback,
            is_liked: None,
            shelved: false,
            reach: Reach::default(),
            album: None,
            playlist: None,
            artist: None,
            history: None,
            menu: ItemMenu::new(playlist_scrollbar, cx),
            table: None,
            sieve: TrackSieve::default(),
            counts: Sonora::global(cx).track_counts.clone(),
            spread: RefCell::new(None),
        }
    }

    pub(crate) fn set_columns(&mut self, columns: &'static [ColumnSpec<TrackField>]) -> bool {
        let changed = !std::ptr::eq(self.columns.as_ptr(), columns.as_ptr());
        self.columns = columns;
        changed
    }

    /// Builds numeric axes from the whole list, so narrowing never shrinks its own slider.
    fn numeric_axes(&self, cx: &App) -> Vec<Filter> {
        let mut spread = self.spread.borrow_mut();
        let values = spread.get_or_insert_with(|| {
            RANGES.map(|(_, number, _)| distinct_values(self.provider.tracks(cx), number))
        });
        RANGES
            .iter()
            .zip(values)
            .filter_map(|((key, _, unit), values)| {
                tools::range(key, values, self.sieve.filters.range(key), *unit)
            })
            .collect()
    }

    // resolved when play starts
    pub(crate) fn from(mut self, whence: impl Fn(&App) -> Option<Origin> + 'static) -> Self {
        self.whence = Some(Rc::new(whence));
        self
    }

    pub(crate) fn whence(&self, cx: &App) -> Option<Origin> {
        self.whence.as_ref().and_then(|whence| whence(cx))
    }

    /// The origin tag a song dragged from this table carries, for a move. A song its playlist
    /// holds more than once stays a copy, since the provider would take out every copy and the
    /// Undo would bring back one.
    fn origin_tag(&self, track: &Track, tracks: Joined<'_, Track>, cx: &App) -> Option<String> {
        let origin = self.whence(cx)?;
        let once = origin.whence != state::Whence::Playlist
            || tracks.iter().filter(|other| other.id == track.id).count() == 1;
        once.then(|| origin_tag(&origin)).flatten()
    }

    pub(crate) fn table(mut self, table: WeakEntity<TableState<TrackSource>>) -> Self {
        self.table = Some(table);
        self
    }

    pub(crate) fn with_liked(mut self, library: Entity<Library>) -> Self {
        self.is_liked = Some(library);
        self
    }

    /// Marks the rows as the library's own. Offline mode keeps the streaming ones to what was
    /// downloaded, a shelf listing more than its favorites gets hearts and a favorites filter,
    /// and the Local only and Streaming only filters are offered. Needs `with_liked`, which
    /// supplies the library these ask.
    pub(crate) fn shelved(mut self) -> Self {
        self.shelved = true;
        self
    }

    /// Whether the table badges its local tracks, which only a library page that mixes both
    /// shelves does, see `Reach::marks_local`.
    pub(crate) fn marks_local(&self, cx: &App) -> bool {
        self.shelved && self.reach.marks_local(self.provider.tracks(cx).mixed())
    }

    /// Whether offline mode keeps a library row of `shelf` to its downloads.
    fn downloads_only(&self, shelf: Shelf, cx: &App) -> bool {
        self.shelved && Network::downloads_only(shelf, cx)
    }

    /// Whether offline mode keeps every library row to its downloads. The local files are never
    /// kept that way, so this holds only while there are none.
    fn all_downloads_only(&self, cx: &App) -> bool {
        self.downloads_only(Shelf::Streaming, cx)
            && self
                .is_liked
                .as_ref()
                .is_some_and(|library| library.read(cx).state(Shelf::Local).tracks().is_empty())
    }

    /// Whether a library row of `shelf` sits among more than the favorites, so its heart says
    /// something.
    fn catalog(&self, shelf: Shelf, cx: &App) -> bool {
        match (self.shelved, &self.is_liked) {
            (true, Some(library)) => library.read(cx).shape(shelf).is_catalog(),
            _ => false,
        }
    }

    /// Whether any shelf with songs listed here is a catalog, so a favorites filter has
    /// something to drop.
    pub(crate) fn starrable(&self, cx: &App) -> bool {
        let Some(library) = self.is_liked.as_ref().filter(|_| self.shelved) else {
            return false;
        };
        let library = library.read(cx);
        [Shelf::Streaming, Shelf::Local].into_iter().any(|shelf| {
            library.shape(shelf).is_catalog() && !library.state(shelf).tracks().is_empty()
        })
    }

    /// How the rows of this table are numbered. An album that spans more than one disc counts
    /// each track behind its disc on every shelf. A single-disc album on a catalog shelf is
    /// numbered by each track's own place, since the shelf holds only the files it was given and a
    /// missing one leaves a gap.
    fn numbering(&self, cx: &App) -> Numbering {
        let Some(id) = self.album.as_ref().and_then(|album| album.read(cx).id()) else {
            return Numbering::Listing;
        };
        let tracks = self.provider.tracks(cx);
        let first = tracks.first().map(disc);
        if tracks.iter().any(|track| Some(disc(track)) != first) {
            return Numbering::Disc;
        }

        let catalog = Sonora::global(cx)
            .library
            .read(cx)
            .shape(Shelf::of(id))
            .is_catalog();
        match catalog {
            true => Numbering::Track,
            false => Numbering::Listing,
        }
    }

    /// The label a row rests at, or `None` to let the cell count the rows.
    fn number(&self, track: &Track, sectioned: bool, cx: &App) -> Option<SharedString> {
        if track.track_number == 0 {
            return None;
        }

        match self.numbering(cx) {
            Numbering::Listing => None,
            Numbering::Track => Some(track.track_number.to_string().into()),
            Numbering::Disc if sectioned => Some(track.track_number.to_string().into()),
            Numbering::Disc => Some(format!("{}.{}", disc(track), track.track_number).into()),
        }
    }

    fn starred(&self, track: &Track, cx: &App) -> bool {
        match (&self.is_liked, track.id.as_deref()) {
            (Some(library), Some(id)) => library.read(cx).saved(id),
            _ => false,
        }
    }

    /// The day the listener favorited a track, when a catalog shelf knows it.
    fn liked_at(&self, track: &Track, cx: &App) -> Option<i64> {
        let (Some(library), Some(id)) = (&self.is_liked, track.id.as_deref()) else {
            return None;
        };
        library.read(cx).liked_at(LibraryPart::Tracks, id)
    }

    pub(crate) fn with_playlist(mut self, detail: Entity<Detail>) -> Self {
        self.playlist = Some(detail);
        self
    }

    pub(crate) fn with_album(mut self, detail: Entity<Detail>) -> Self {
        self.album = Some(detail);
        self
    }

    pub(crate) fn with_artist(mut self, detail: Entity<ArtistDetail>) -> Self {
        self.artist = Some(detail);
        self
    }

    pub(crate) fn with_history(mut self, history: Entity<History>) -> Self {
        self.history = Some(history);
        self
    }

    fn artist_cell(&self, cell: &Cell<TrackField>, track: &Track, color: Hsla) -> AnyElement {
        cells::artists(
            cell,
            track.artist_refs.clone(),
            track.artists.clone(),
            color,
        )
    }

    /// The album's name, which opens the album and, right-clicked, the album's own menu. In a row
    /// with artists under the title it steps down a size, so the title leads the row.
    fn album_cell(
        &self,
        cell: &Cell<TrackField>,
        track: &Track,
        color: Hsla,
        cx: &App,
    ) -> AnyElement {
        let name = self.album_name(cell, track, color, cx);
        match cell.stacked {
            true => div()
                .flex_none()
                .h_full()
                .text_size(cx.theme().text(Text::Label))
                .child(name)
                .into_any_element(),
            false => name,
        }
    }

    fn album_name(
        &self,
        cell: &Cell<TrackField>,
        track: &Track,
        color: Hsla,
        cx: &App,
    ) -> AnyElement {
        let Some(id) = track.album_id.clone() else {
            return cells::dim(cell, track.album.clone(), color);
        };
        let album = Sonora::global(cx)
            .library
            .read(cx)
            .album(&id)
            .cloned()
            .unwrap_or_else(|| Album {
                id: id.clone(),
                name: track.album.clone(),
                artists: track.album_artist.clone(),
                cover: track.cover.clone(),
                ..Album::default()
            });

        cells::link(
            cell,
            "album",
            track.album.clone(),
            color,
            Destination::Album(id.into()),
            Some(Item::Album(album)),
        )
    }

    /// Whether a row can start playback now, which a track that has to be streamed cannot while
    /// the network is gone.
    fn plays_now(&self, track: &Track, cx: &App) -> bool {
        track.playable
            && self
                .playback
                .read(cx)
                .unreachable_reason(track, cx)
                .is_none()
    }

    fn index_cell(&self, cell: &Cell<TrackField>, track: &Track, cx: &App) -> AnyElement {
        let playing = self.now_playing(cell.row, cx);
        let playable = self.plays_now(track, cx)
            && !self
                .playlist
                .as_ref()
                .is_some_and(|detail| detail.read(cx).previewing_playlist());
        let (preload, press) = match playable {
            false => (None, None),
            true => {
                let playback = self.playback.clone();
                let source = self.provider.clone();
                let at = cell.row;
                let preload: Option<cells::Tap> = Some(Box::new(move |cx| {
                    let Some(track) = source.tracks(cx).get(at).cloned() else {
                        return;
                    };
                    playback.update(cx, |playback, _| playback.preload(&track));
                }));
                let provider = self.provider.clone();
                let table = self.table.clone();
                let whence = self.whence.clone();
                let row = cell.row;
                let display = cell.display;
                let press = cells::toggle(&self.playback, playing, move |playback, cx| {
                    let from = whence.as_ref().and_then(|whence| whence(cx));
                    match table.as_ref().and_then(|table| table.upgrade()) {
                        Some(table) => playback.start(ordered(&table, cx), display, from, cx),
                        None => playback.start(provider.tracks(cx).to_vec(), row, from, cx),
                    }
                });
                (preload, press)
            }
        };

        let number = self.number(track, cell.sectioned, cx);

        cells::index(cell, playing, playable, number, preload, press, cx)
    }

    fn title_cell(
        &self,
        cell: &Cell<TrackField>,
        track: &Track,
        color: Option<Hsla>,
        detail: Hsla,
        cx: &App,
    ) -> AnyElement {
        cells::title(
            cell,
            track.name.clone(),
            color,
            track.explicit.then(|| t!("song-explicit")),
            self.names_artists(cell, track, cx).then(|| {
                cells::artists_under(
                    track.artist_refs.clone(),
                    track.artists.clone(),
                    detail,
                    cx.theme(),
                )
            }),
            match self.marks_local(cx)
                && track.id.as_deref().is_some_and(|id| Shelf::of(id).local())
            {
                true => Some(cells::local_badge(cell.row)),
                false => download_mark(cell, track, cx),
            },
            self.liked_button(cell, track, cx),
        )
    }

    /// Whether the title names the track's artists under it. An album page has no artist column
    /// and names them only on a track whose artists differ from the album's. Any other table names
    /// them once it folded its artist column, unless they are the artist whose page it is.
    fn names_artists(&self, cell: &Cell<TrackField>, track: &Track, cx: &App) -> bool {
        let shown = match self.album.is_some() {
            true => true,
            false => cell.carries == Some(TrackField::Artists),
        };
        shown && !track.artists.is_empty() && !self.credits_page_artists(track, cx)
    }

    /// Whether a track credits exactly the artists its page is about, an album's own artists or the
    /// artist whose page lists it, so naming them on its row would only repeat the page.
    fn credits_page_artists(&self, track: &Track, cx: &App) -> bool {
        let page = match (&self.album, &self.artist) {
            (Some(album), _) => album
                .read(cx)
                .header()
                .map(|header| (lowered(&header.artist_refs), header.artist.clone())),
            (None, Some(artist)) => artist.read(cx).artist().map(|artist| {
                (
                    BTreeSet::from([artist.name.to_lowercase()]),
                    Some(artist.name.clone()),
                )
            }),
            (None, None) => None,
        };
        let Some((names, joined)) = page else {
            return false;
        };
        match names.is_empty() || track.artist_refs.is_empty() {
            true => {
                joined.is_some_and(|joined| joined.to_lowercase() == track.artists.to_lowercase())
            }
            false => names == lowered(&track.artist_refs),
        }
    }

    fn liked_button(&self, cell: &Cell<TrackField>, track: &Track, cx: &App) -> Option<AnyElement> {
        let library = self.is_liked.as_ref()?;
        let id = track.id.clone()?;
        // on a saved shelf every listed track is a favorite, so the heart would say nothing
        if self.shelved && !self.catalog(Shelf::of(&id), cx) {
            return None;
        }
        let theme = *cx.theme();
        let state = library.read(cx);
        let saved = state.saved(&id);
        let pending = state.pending(&id);
        let library = library.clone();
        let source = self.provider.clone();
        let at = cell.row;
        // Every album opens in the same screen, so a button keyed by its row would carry the
        // last album's heart over and play a swap from it.
        let key = (ElementId::from("toggle-liked-track"), id);

        Some(
            Button::new(key)
                .ghost()
                .backgroundless()
                .small()
                .icon(match saved {
                    true => "icons/heart-filled.svg",
                    false => "icons/heart.svg",
                })
                .tooltip(match saved {
                    true => "menu-remove-from-library",
                    false => "menu-add-to-library",
                })
                .tint(match saved {
                    true => theme.primary,
                    false => theme.muted_foreground.opacity(SETTLED),
                })
                .when(!saved, |this| {
                    this.invisible()
                        .group_hover(ROW_GROUP, |style| style.visible())
                })
                .disabled(pending)
                .on_click(move |_, _, cx| {
                    let Some(track) = source.tracks(cx).get(at).cloned() else {
                        return;
                    };
                    library.update(cx, |library, cx| library.toggle(track, cx));
                })
                .into_any_element(),
        )
    }

    /// Whether the current track is playing locally or remotely, for its first row only.
    pub(crate) fn now_playing(&self, row: usize, cx: &App) -> Option<bool> {
        let (current, playing) = track_playback(self.playback.read(cx), cx);
        let current = current.as_deref()?;
        let tracks = self.provider.tracks(cx);
        if tracks.get(row)?.id.as_deref() != Some(current) {
            return None;
        }
        let sole = tracks
            .iter()
            .position(|track| track.id.as_deref() == Some(current))?;

        playing.filter(|_| sole == row)
    }

    pub(crate) fn at(&self, row: usize, cx: &App) -> Option<Track> {
        self.provider.tracks(cx).get(row).cloned()
    }

    pub(crate) fn peek<'a>(&self, row: usize, cx: &'a App) -> Option<&'a Track> {
        self.provider.tracks(cx).get(row)
    }

    pub(crate) fn menu(&self) -> &ItemMenu {
        &self.menu
    }
}

impl TableSource for TrackSource {
    type Field = TrackField;

    fn invalidate(&mut self) {
        *self.spread.get_mut() = None;
    }

    fn columns(&self) -> &'static [ColumnSpec<TrackField>] {
        self.columns
    }

    fn observe(&self, cx: &mut Context<TableState<Self>>) {
        cx.observe(&self.counts, |this, _, cx| this.rebuild(cx))
            .detach();
    }

    fn prepare(&self, sorted: Option<TrackField>, cx: &mut App) {
        if sorted == Some(TrackField::Plays) {
            let tracks = self.provider.tracks(cx).to_vec();
            self.counts
                .update(cx, |counts, cx| counts.request(&tracks, cx));
        }
    }

    fn rows(&self, cx: &App) -> usize {
        self.provider.tracks(cx).len()
    }

    /// A list that comes in the order it was added shows no Date added column, even once a
    /// song added here has been stamped with today's date.
    fn populated(&self, field: TrackField, cx: &App) -> bool {
        if field == TrackField::AddedAt && self.provider.arrival(cx).is_some() {
            return false;
        }
        if field == TrackField::LikedAt {
            return self
                .is_liked
                .as_ref()
                .is_some_and(|library| library.read(cx).dates_likes(LibraryPart::Tracks));
        }
        let tracks = self.provider.tracks(cx);
        if tracks.is_empty() {
            return true;
        }

        match field {
            TrackField::Popularity => tracks.iter().any(|track| track.popularity.is_some()),
            TrackField::Year => tracks.iter().any(|track| track.year().is_some()),
            TrackField::Tags => tracks.iter().any(|track| !track.tags.is_empty()),
            TrackField::Artists => tracks.iter().any(|track| !track.artists.is_empty()),
            TrackField::Album => tracks.iter().any(|track| !track.album.is_empty()),
            TrackField::Genre => tracks.iter().any(|track| !track.genres.is_empty()),
            TrackField::AddedAt => tracks
                .iter()
                .any(|track| self.provider.added_at(track, cx).is_some()),
            TrackField::PlayedAt => tracks.iter().any(|track| track.added_at.is_some()),
            TrackField::AddedBy => tracks.iter().any(|track| track.added_by.is_some()),
            TrackField::Plays => tracks.iter().any(|track| track.playcount.is_some()),
            _ => true,
        }
    }

    /// A list that comes in the order it was added sorts by Date added through that order.
    fn sorts_by(&self, field: TrackField, cx: &App) -> bool {
        match field {
            TrackField::AddedAt if self.provider.arrival(cx).is_some() => true,
            _ => self.populated(field, cx),
        }
    }

    fn matches(&self, row: usize, query: &str, cx: &App) -> bool {
        self.peek(row, cx).is_some_and(|track| {
            if !self.sieve.keeps(track) {
                return false;
            }
            if self.sieve.filters.on("filter-favorites") && !self.starred(track, cx) {
                return false;
            }
            if (self.sieve.filters.on("filter-downloaded")
                || track
                    .id
                    .as_deref()
                    .is_some_and(|id| self.downloads_only(Shelf::of(id), cx)))
                && !track
                    .id
                    .as_deref()
                    .is_some_and(|id| state::downloaded(id, cx))
            {
                return false;
            }
            if self.reach.active() && !track.id.as_deref().is_some_and(|id| self.reach.keeps(id)) {
                return false;
            }
            hits(track, query)
        })
    }

    fn filter_axes(&self, cx: &App) -> Vec<Filter> {
        if self.provider.tracks(cx).len() <= 1 {
            return Vec::new();
        }
        let mut axes = self.numeric_axes(cx);
        axes.extend(FACETS.iter().filter_map(|(key, words)| {
            let options = choices(
                self.provider.tracks(cx),
                *words,
                self.sieve.filters.picks(key),
                key,
            );
            (!options.is_empty()).then_some(Filter {
                key,
                kind: FilterKind::Choice(options),
            })
        }));
        // Offline mode already keeps a shelf to its downloads, so that filter would do nothing.
        let offered = self.sieve.filters.on("filter-downloaded")
            || !Sonora::global(cx).downloads.read(cx).is_empty();
        axes.extend(
            self.sieve
                .flags(self.starrable(cx), offered && !self.all_downloads_only(cx)),
        );
        axes.extend(self.reach.axes(self.provider.tracks(cx).mixed()));
        axes
    }

    fn filter(&mut self, change: FilterChange, _cx: &App) -> bool {
        if self.reach.filter(&change) {
            return true;
        }
        if matches!(change, FilterChange::Reset) {
            let changed = self.reach.active();
            self.reach = Reach::default();
            return self.sieve.filters.apply(change) || changed;
        }
        self.sieve.filters.apply(change)
    }

    fn filtered(&self, _cx: &App) -> bool {
        self.sieve.active() || self.reach.active()
    }

    fn playing(&self, row: usize, cx: &App) -> bool {
        self.now_playing(row, cx).is_some()
    }

    fn is_loading(&self, cx: &App) -> bool {
        self.provider.is_loading(cx)
    }

    /// Why a track that has to be streamed cannot play while the network is gone, in the words
    /// of the toast picking it would raise.
    fn tip(&self, row: usize, cx: &App) -> Option<SharedString> {
        let track = self.provider.tracks(cx).get(row)?;
        let reason = self.playback.read(cx).unreachable_reason(track, cx)?;
        let mut args = i18n::FluentArgs::new();
        if let Some(provider) = reason.provider() {
            args.set("name", i18n::Value::value(provider.as_ref()));
        }
        Some(i18n::lookup(reason.key(), Some(&args)))
    }

    fn pending(&self, cx: &App) -> Option<Pending> {
        self.provider.pending(cx)
    }

    /// The track's title and artists, which is what a screen reader announces for its row.
    fn name(&self, row: usize, cx: &App) -> Option<SharedString> {
        let track = self.provider.tracks(cx).get(row)?;
        Some(match track.artists.is_empty() {
            true => SharedString::from(track.name.clone()),
            false => t!(
                "track-row-name",
                title = track.name.as_str(),
                artists = track.artists.as_str()
            ),
        })
    }

    fn row_key(&self, row: usize, cx: &App) -> Option<SharedString> {
        let id = self.provider.tracks(cx).get(row)?.id.clone()?;
        Some(id.into())
    }

    fn pin(&self, row: usize, cx: &App) -> Option<Pin> {
        let tracks = self.provider.tracks(cx);
        let track = tracks.get(row)?;
        Some(track.pin()?.origin(self.origin_tag(track, tracks, cx)))
    }

    fn cell(&self, cell: Cell<TrackField>, cx: &mut App) -> AnyElement {
        let muted = cx.theme().muted_foreground;

        let Some(track) = self.provider.tracks(cx).get(cell.row) else {
            return cells::blank(&cell);
        };

        if cell.field == TrackField::Index {
            return self.index_cell(&cell, track, cx);
        }
        let faded = muted.opacity(0.5);
        let (title, detail) = match self.plays_now(track, cx) {
            true => (None, muted),
            false => (Some(faded), faded),
        };

        match cell.field {
            TrackField::Year => cells::dim(
                &cell,
                track
                    .year()
                    .map(|year| SharedString::from(year.to_string()))
                    .unwrap_or_default(),
                detail,
            ),
            TrackField::Popularity => cells::dim(
                &cell,
                track
                    .popularity
                    .map(|value| SharedString::from(value.to_string()))
                    .unwrap_or_default(),
                detail,
            ),
            TrackField::Tags => cells::dim(&cell, track.tags.join(", "), detail),
            TrackField::Cover => cells::artwork(&cell, track.cover.clone()),
            TrackField::Title => self.title_cell(&cell, track, title, detail, cx),
            TrackField::Artists => self.artist_cell(&cell, track, detail),
            TrackField::Album => self.album_cell(&cell, track, detail, cx),
            TrackField::Genre => cells::dim(&cell, track.genres.join(", "), detail),
            TrackField::AddedAt => cells::credited(
                &cell,
                track.added_by.as_deref(),
                cells::stamp(
                    self.provider
                        .added_at(track, cx)
                        .and_then(|seconds| music::Timestamp::from_second(seconds).ok()),
                ),
                detail,
            ),
            TrackField::AddedBy => match track.added_by.as_deref() {
                Some(added) => cells::added_by(&cell, added, detail),
                None => cells::blank(&cell),
            },
            TrackField::LikedAt => cells::dim(
                &cell,
                cells::stamp(
                    self.liked_at(track, cx)
                        .and_then(|seconds| music::Timestamp::from_second(seconds).ok()),
                ),
                detail,
            ),
            TrackField::PlayedAt => {
                cells::dim(&cell, cells::relative_stamp(track.added_at), detail)
            }
            TrackField::Plays => {
                let count = self.playcount(track, cx);
                if count.is_none() {
                    let track = track.clone();
                    self.counts.update(cx, |counts, cx| {
                        counts.request(std::slice::from_ref(&track), cx)
                    });
                }
                cells::dim(&cell, count.map(cells::count).unwrap_or_default(), detail)
            }
            TrackField::Duration => track
                .duration
                .map(|duration| cells::length(&cell, duration, detail))
                .unwrap_or_else(|| cells::blank(&cell)),
            TrackField::Index => cells::blank(&cell),
        }
    }

    fn picking(&self) -> bool {
        true
    }

    /// A track list keeps one row height whether or not its artists sit under the titles, so
    /// turning the artist column on or narrowing the window never resizes the rows.
    fn tall(&self) -> bool {
        true
    }

    fn context_menu(&self, rows: &[usize], _visible: &[TrackField], cx: &App) -> Option<Menu> {
        let tracks: Vec<Track> = rows.iter().filter_map(|&row| self.at(row, cx)).collect();
        if tracks.is_empty() {
            return None;
        }
        if let Some(history) = &self.history {
            return Some(self.menu.for_history_tracks(&tracks, history.clone(), cx));
        }
        Some(match &self.playlist {
            Some(detail) => self.menu.for_playlist_tracks(&tracks, detail.clone(), cx),
            None => self.menu.for_table_tracks(&tracks, cx),
        })
    }

    /// A playlist's rows move when its provider keeps the order, and are refused with a
    /// message when the playlist is the listener's but the provider keeps none.
    fn row_moves(&self, cx: &App) -> RowMoves {
        let Some(detail) = &self.playlist else {
            return RowMoves::Off;
        };
        match detail.read(cx).reorder(cx) {
            Reorder::On => RowMoves::On,
            Reorder::Unsupported | Reorder::Ruled => RowMoves::Refused,
            Reorder::Off => RowMoves::Off,
        }
    }

    fn context_menu_will_open(&self, _rows: &[usize], cx: &App) {
        self.menu.reset(cx);
    }

    fn compare(&self, field: TrackField, a: usize, b: usize, cx: &App) -> Ordering {
        let tracks = self.provider.tracks(cx);
        if field == TrackField::Plays {
            return tracks
                .get(a)
                .and_then(|track| self.playcount(track, cx))
                .cmp(&tracks.get(b).and_then(|track| self.playcount(track, cx)));
        }
        match (field, self.provider.arrival(cx)) {
            (TrackField::AddedAt, Some(arrival)) => sort::by_arrival(arrival, a, b),
            (TrackField::AddedAt, None) => {
                let at = |row| {
                    tracks
                        .get(row)
                        .and_then(|track| self.provider.added_at(track, cx))
                };
                at(a).cmp(&at(b))
            }
            (TrackField::LikedAt, _) => {
                let at = |row| tracks.get(row).and_then(|track| self.liked_at(track, cx));
                at(a).cmp(&at(b))
            }
            _ => sort::compare(tracks, field, a, b),
        }
    }

    fn group(&self, field: TrackField, row: usize, cx: &App) -> Option<SharedString> {
        sort::group(self.provider.tracks(cx), field, row)
    }

    /// An album that spans more than one disc sections its tracks by disc.
    fn section(&self, row: usize, cx: &App) -> Option<u32> {
        match self.numbering(cx) {
            Numbering::Disc => self.provider.tracks(cx).get(row).map(disc),
            _ => None,
        }
    }

    fn heading(&self, section: u32, _cx: &App) -> SharedString {
        t!("album-disc", number = section)
    }

    fn heading_icon(&self) -> Option<&'static str> {
        Some("icons/disc-3.svg")
    }
}

/// How far a download the listener asked for has got, shown before the heart. The arrow sits on
/// a filled disc like the explicit badge, the accent ring fades once the download lands, and a
/// track still waiting its turn or only cached because it played shows nothing.
fn download_mark(cell: &Cell<TrackField>, track: &Track, cx: &App) -> Option<AnyElement> {
    let id = track.id.as_deref()?;
    let downloads = Sonora::global(cx).downloads.read(cx);
    let theme = cx.theme();
    let mark = ("download-mark", cell.row);
    let ring = |done| {
        ArrowRing::new(mark, done)
            .color(theme.primary)
            .arrow(theme.muted_foreground)
            .backdrop(theme.muted)
    };
    let (ring, landed) = match downloads.track(id)? {
        Progress::Done => (ring(Some(1.)), true),
        Progress::Running => (ring(downloads.fraction(id)), false),
        Progress::Waiting => return None,
        Progress::Failed => (ring(Some(0.)).arrow(theme.danger), false),
    };
    // The id stays the same in every state, since the ring keeps its animation under it and a
    // new id on landing would skip the fade. Only a landed download keeps a name, since no
    // catalogued string says what a running or failed one is doing here.
    let ring = div()
        .id(("downloaded-mark", cell.row))
        .flex_none()
        .child(ring);
    Some(match landed {
        true => ring
            .role(Role::Image)
            .aria_label(t!("filter-downloaded"))
            .into_any_element(),
        false => ring.into_any_element(),
    })
}

/// Redraws a track table whenever downloads move, so the marks on its rows keep up.
pub(crate) fn follow_downloads<T: 'static>(cx: &mut Context<T>) {
    let downloads = Sonora::global(cx).downloads.clone();
    cx.observe(&downloads, |_, _, cx| cx.notify()).detach();
}

/// The lowercased names of a credit, to compare credits regardless of capitalisation and order.
fn lowered(artists: &[ArtistRef]) -> BTreeSet<String> {
    artists
        .iter()
        .map(|artist| artist.name.to_lowercase())
        .collect()
}

#[cfg(test)]
mod fixture {
    use std::time::Duration;

    use music::Track;

    pub(super) fn track(seconds: u64, explicit: bool, playable: bool) -> Track {
        Track {
            id: Some("id".to_owned()),
            playable,
            duration: Some(Duration::from_secs(seconds)),
            explicit,
            ..Default::default()
        }
    }
}
