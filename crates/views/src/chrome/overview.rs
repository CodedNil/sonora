use std::sync::Arc;

use gpui::accesskit::Role;
use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Entity, EventEmitter, Render, ScrollHandle, SharedString, Window, div,
};
use i18n::t;
use state::{Playback, Queue, QueuePosition, SideTab, Sonora};
use ui::{Button, ClipPlayer, Label, Scrollbar, Scroller};

use super::stage::{self, Section};
use super::{Aside, Chrome};
use crate::shared::cards;

/// The portion of the sidebar that leaves the artwork clear before the song title.
const ARTWORK_SPACE: f32 = 0.25;
/// The portion of the sidebar used by the lyrics preview.
const LYRICS_SPACE: f32 = 0.29;
const UPCOMING_ROWS: usize = 3;

/// Opens the full tab for one of the overview's previews.
pub(super) struct OpenTab(pub(super) SideTab);

/// The default sidebar, with a visual backdrop, previews and metadata of the playing song.
pub(super) struct Overview {
    playback: Entity<Playback>,
    bar: Entity<Scrollbar>,
    lyrics: Entity<Aside>,
    clip: Option<(Arc<[u8]>, Entity<ClipPlayer>)>,
    visible: bool,
    all_credits: bool,
}

/// The section being moved, drawn as its heading while it is held.
#[derive(Clone, Copy)]
struct MovingSection(Section);

impl Render for MovingSection {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        stage::heading(i18n::lookup(self.0.key(), None), cx)
    }
}

impl EventEmitter<OpenTab> for Overview {}

impl Overview {
    pub(super) fn new(
        queue: Entity<Queue>,
        playback: Entity<Playback>,
        cx: &mut Context<Self>,
    ) -> Self {
        let sonora = Sonora::global(cx);
        let stage = sonora.stage.clone();
        let settings = sonora.settings.clone();
        let lyrics_state = sonora.lyrics.clone();
        let devices = sonora.devices.clone();
        cx.observe(&playback, |_, _, cx| cx.notify()).detach();
        cx.observe(&queue, |_, _, cx| cx.notify()).detach();
        cx.observe(&devices, |_, _, cx| cx.notify()).detach();
        cx.observe(&stage, |_, _, cx| cx.notify()).detach();
        cx.observe(&settings, |_, _, cx| cx.notify()).detach();
        cx.observe(&lyrics_state, |_, _, cx| cx.notify()).detach();
        let id = cx.entity_id();
        let lyrics = cx.new(|cx| Aside::new(queue, playback.clone(), SideTab::Lyrics, true, cx));
        lyrics.update(cx, |lyrics, cx| {
            lyrics.embed_lyrics(cx);
            lyrics.set_shown(false, cx);
        });
        Self {
            playback,
            bar: cx.new(|_| Scrollbar::new(ScrollHandle::new()).watching(id)),
            lyrics,
            clip: None,
            visible: false,
            all_credits: false,
        }
    }

    pub(super) fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        Sonora::global(cx)
            .stage
            .clone()
            .update(cx, |stage, cx| stage.set_visible(visible, cx));
        if !visible {
            self.lyrics
                .update(cx, |lyrics, cx| lyrics.set_shown(false, cx));
            self.clip = None;
        }
        cx.notify();
    }

    fn sync_clip(&mut self, cx: &mut Context<Self>) -> Option<Entity<ClipPlayer>> {
        let bytes = self
            .visible
            .then(|| Sonora::global(cx).stage.read(cx).clip())
            .flatten();
        if !matches!((&self.clip, &bytes), (Some((current, _)), Some(next)) if Arc::ptr_eq(current, next))
        {
            self.clip = bytes.map(|bytes| {
                let clip = cx.new(|cx| ClipPlayer::new(bytes.clone(), t!("queue-now-playing"), cx));
                (bytes, clip)
            });
        }
        self.clip.as_ref().map(|(_, clip)| clip.clone())
    }

    fn heading(&self, section: Section, cx: &Context<Self>) -> AnyElement {
        let label = i18n::lookup(section.key(), None);
        div()
            .id(SharedString::from(format!(
                "overview-heading-{}",
                section.id()
            )))
            .role(Role::Heading)
            .aria_level(2)
            .aria_label(label.clone())
            .cursor_grab()
            .on_drag(MovingSection(section), |drag, _, _, cx| cx.new(|_| *drag))
            .on_drop(move |drag: &MovingSection, _, cx| {
                let arranged = Section::arranged(cx);
                if let Some(index) = arranged.iter().position(|(target, _)| *target == section) {
                    drag.0.move_to(index, cx);
                }
            })
            .child(stage::heading(label, cx))
            .into_any_element()
    }

    fn preview_button(&self, tab: SideTab, tip: &'static str, cx: &Context<Self>) -> Button {
        Button::new(SharedString::from(format!("overview-preview-{tip}")))
            .icon("icons/maximize.svg")
            .tooltip(tip)
            .small()
            .ghost()
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(OpenTab(tab))))
    }

    fn queue_preview(&self, header: AnyElement, cx: &Context<Self>) -> AnyElement {
        let listing = self.playback.read(cx).shown_queue(cx);
        let rows = (0..listing.sections.upcoming.min(UPCOMING_ROWS)).filter_map(|at| {
            let position = QueuePosition::Upcoming(at);
            let track = listing.track(position, cx)?;
            let id = listing.uid(position, cx)?;
            let pick = listing.remote_pick(position, cx);
            let playback = self.playback.clone();
            let row_id = SharedString::from(format!("overview-upcoming-{id}"));
            Some(
                cards::track_card(row_id, &track, &playback, cx)
                    .meta(SharedString::from(track.artists.clone()))
                    .aria_position_in_set(at + 1)
                    .aria_size_of_set(listing.sections.upcoming.min(UPCOMING_ROWS))
                    .press(move |_, _, cx| {
                        playback.update(cx, |playback, cx| match &pick {
                            Some(pick) => playback.jump_remote_queue(pick, cx),
                            None => playback.play_queue(&id, cx),
                        })
                    }),
            )
        });
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(header)
                    .child(self.preview_button(SideTab::Queue, "queue-title", cx)),
            )
            .children(rows)
            .into_any_element()
    }
}

impl Render for Overview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let playback = self.playback.read(cx);
        let Some(track) = playback.shown_track(cx) else {
            return Label::new(t!("queue-now-playing"))
                .vacant()
                .spoken("overview-empty")
                .into_any_element();
        };
        let sonora = Sonora::global(cx);
        let stage = sonora.stage.read(cx);
        let still = stage
            .canvas()
            .filter(|canvas| !canvas.video)
            .map(|canvas| canvas.url.clone())
            .or_else(|| track.cover.as_deref().map(str::to_owned));
        let show_lyrics = self.visible
            && sonora.settings.read(cx).lyrics_enabled()
            && sonora.settings.read(cx).stage_shown(Section::Lyrics.id())
            && sonora
                .lyrics
                .read(cx)
                .current()
                .is_some_and(|hit| !hit.lyrics.is_empty());
        self.lyrics
            .update(cx, |lyrics, cx| lyrics.set_shown(show_lyrics, cx));
        let clip = self.sync_clip(cx);
        let height = window.viewport_size().height;
        let clear = height * ARTWORK_SPACE;
        let scroll = self.bar.read(cx).offset();
        let width = Chrome::entity(cx).read(cx).sidebar_right;
        let view = cx.weak_entity();
        let backdrop = || stage::backdrop(clip.clone(), still.clone(), window, cx);
        let sections = Section::arranged(cx)
            .into_iter()
            .filter(|(_, shown)| *shown)
            .filter_map(|(section, _)| {
                let header = self.heading(section, cx);
                match section {
                    Section::Lyrics => show_lyrics.then(|| {
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(header)
                                    .child(self.preview_button(
                                        SideTab::Lyrics,
                                        "lyrics-title",
                                        cx,
                                    )),
                            )
                            .child(div().h(height * LYRICS_SPACE).child(self.lyrics.clone()))
                            .into_any_element()
                    }),
                    Section::Queue => Some(self.queue_preview(header, cx)),
                    Section::About => stage::about(header, window, cx),
                    Section::Popular => stage::popular(header, width, window, cx),
                    Section::Album => stage::album(header, cx),
                    Section::Related => stage::related(header, width, window, cx),
                    Section::Credits => {
                        let view = view.clone();
                        stage::credits(
                            header,
                            self.all_credits,
                            move |_, cx| {
                                view.update(cx, |this, cx| {
                                    this.all_credits = !this.all_credits;
                                    cx.notify();
                                })
                                .ok();
                            },
                            cx,
                        )
                    }
                }
            });
        div()
            .id("right-sidebar-overview")
            .role(Role::Complementary)
            .aria_label(t!("queue-now-playing"))
            .relative()
            .size_full()
            .child(backdrop())
            .child(stage::frost(
                clear - scroll,
                scroll / clear,
                height,
                backdrop(),
            ))
            .child(
                Scroller::new("overview-scroll", &self.bar)
                    .size_full()
                    .bottom_inset(Chrome::bottom(cx))
                    .pt(clear)
                    .child(stage::title(&track, cx))
                    .child(stage::sheet(sections, cx)),
            )
            .into_any_element()
    }
}
