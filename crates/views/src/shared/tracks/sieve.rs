use std::collections::{BTreeSet, HashMap};

use music::{AudioFeatures, Track};
use ui::{Choice, ChoiceAxis, Filter, FilterChange, FlagAxis, RangeAxis, Unit};

type Number = fn(&Track) -> Option<f32>;
type Words = for<'a> fn(&'a Track) -> &'a [String];

const RANGES: [(&str, Number); 4] = [
    ("filter-year", |track| track.year().map(|year| year as f32)),
    ("filter-bpm", |track| {
        track.meta.bpm.filter(|bpm| bpm.is_finite() && *bpm > 0.)
    }),
    ("filter-play-count", |track| {
        track.meta.playcount.map(|count| count as f32)
    }),
    ("filter-popularity", |track| {
        (track.popularity > 0).then_some(track.popularity as f32)
    }),
];

const CHOICES: [(&str, Words); 3] = [
    ("filter-genre", |track| &track.genres),
    ("filter-mood", |track| &track.meta.moods),
    ("filter-tag", |track| &track.meta.tags),
];

/// Track filters. Library membership is available separately through the track source.
#[derive(Clone, Default, PartialEq)]
pub(crate) struct TrackSieve {
    pub duration: Option<(f32, f32)>,
    /// Drop tracks marked explicit.
    pub hide_explicit: bool,
    /// Keep only starred tracks. `keeps` cannot see the library, so the source applies it.
    pub favorites: bool,
    /// Keep only downloaded tracks, which the source applies for the same reason.
    pub downloaded: bool,
    playable: bool,
    collaborations: bool,
    ranges: HashMap<&'static str, (f32, f32)>,
    choices: HashMap<&'static str, BTreeSet<String>>,
}

impl TrackSieve {
    pub(crate) fn active(&self) -> bool {
        self.duration.is_some()
            || self.hide_explicit
            || self.favorites
            || self.downloaded
            || self.playable
            || self.collaborations
            || !self.ranges.is_empty()
            || !self.choices.is_empty()
    }

    pub(super) fn keeps(&self, track: &Track) -> bool {
        if self.hide_explicit && track.explicit
            || self.playable && !track.playable
            || self.collaborations && track.artist_refs.len() < 2
        {
            return false;
        }
        self.duration
            .is_none_or(|range| within(track.duration.as_secs_f32(), range))
            && RANGES.iter().all(|(key, number)| {
                self.ranges
                    .get(key)
                    .is_none_or(|range| number(track).is_some_and(|value| within(value, *range)))
            })
            && CHOICES.iter().all(|(key, words)| {
                self.choices.get(key).is_none_or(|choices| {
                    values(key, *words, track).any(|word| choices.contains(word))
                })
            })
    }

    /// Builds the additional axes from the complete track list, including filtered-out rows.
    pub(super) fn axes<'a>(&self, tracks: impl IntoIterator<Item = &'a Track>) -> Vec<Filter> {
        let mut bounds = [None::<(f32, f32)>; RANGES.len()];
        let mut options: [_; CHOICES.len()] = std::array::from_fn(|_| BTreeSet::new());
        for track in tracks {
            for ((_, number), extent) in RANGES.iter().zip(&mut bounds) {
                if let Some(value) = number(track) {
                    *extent = Some(extent.map_or((value, value), |(low, high)| {
                        (low.min(value), high.max(value))
                    }));
                }
            }
            for ((key, words), options) in CHOICES.iter().zip(&mut options) {
                options.extend(values(key, *words, track).filter(|value| !value.is_empty()));
            }
        }

        let ranges = RANGES
            .into_iter()
            .zip(bounds)
            .filter_map(|((key, _), bounds)| {
                let bounds = bounds?;
                (bounds.0 < bounds.1).then(|| {
                    Filter::Range(
                        RangeAxis {
                            key,
                            label: i18n::lookup(key, None),
                            bounds,
                            value: self.ranges.get(key).copied().unwrap_or(bounds),
                            unit: Unit::Plain,
                            values: None,
                        }
                        .clamped(),
                    )
                })
            });
        let choices = CHOICES
            .into_iter()
            .zip(options)
            .filter_map(|((key, _), options)| {
                let selected = self.choices.get(key);
                let options: BTreeSet<_> = options
                    .into_iter()
                    .chain(selected.into_iter().flatten().map(String::as_str))
                    .collect();
                (!options.is_empty()).then(|| {
                    Filter::Choice(ChoiceAxis {
                        key,
                        options: options
                            .into_iter()
                            .map(|value| Choice {
                                id: value.to_owned(),
                                label: match key {
                                    "filter-mood" => {
                                        i18n::t!("mood-name", mood = value, fallback = value)
                                    }
                                    _ => value.to_owned().into(),
                                },
                                on: selected.is_some_and(|selected| selected.contains(value)),
                            })
                            .collect(),
                    })
                })
            });
        ranges
            .chain(choices)
            .chain([
                Filter::Flag(FlagAxis {
                    key: "filter-playable",
                    label: i18n::t!("filter-playable"),
                    on: self.playable,
                }),
                Filter::Flag(FlagAxis {
                    key: "filter-collaborations",
                    label: i18n::t!("filter-collaborations"),
                    on: self.collaborations,
                }),
            ])
            .collect()
    }

    /// Applies a metadata filter when the axis belongs to this sieve.
    pub(super) fn filter(&mut self, change: FilterChange) -> bool {
        match change {
            FilterChange::Flag("filter-playable", on) => self.playable = on,
            FilterChange::Flag("filter-collaborations", on) => self.collaborations = on,
            FilterChange::Range(key, value) if RANGES.iter().any(|(known, _)| *known == key) => {
                self.ranges.insert(key, value);
            }
            FilterChange::Choice(key, value, on)
                if CHOICES.iter().any(|(known, _)| *known == key) =>
            {
                let selected = self.choices.entry(key).or_default();
                if on {
                    selected.insert(value);
                } else {
                    selected.remove(&value);
                    if selected.is_empty() {
                        self.choices.remove(key);
                    }
                }
            }
            _ => return false,
        }
        true
    }
}

fn within(value: f32, (low, high): (f32, f32)) -> bool {
    value >= low - 0.5 && value <= high + 0.5
}

fn values<'a>(key: &'static str, words: Words, track: &'a Track) -> impl Iterator<Item = &'a str> {
    words(track).iter().map(String::as_str).chain(
        track
            .meta
            .audio_features
            .as_ref()
            .filter(|_| key == "filter-mood")
            .into_iter()
            .flat_map(AudioFeatures::moods)
            .map(|mood| -> &'a str { mood }),
    )
}

#[cfg(test)]
mod tests {
    use super::TrackSieve;
    use crate::shared::tracks::fixture::track;

    #[test]
    fn duration_bounds_are_inclusive() {
        let sieve = TrackSieve {
            duration: Some((60., 180.)),
            ..TrackSieve::default()
        };

        assert!(sieve.active());
        assert!(sieve.keeps(&track(60, false, true)));
        assert!(sieve.keeps(&track(180, false, true)));
        assert!(sieve.keeps(&track(120, false, true)));
        assert!(!sieve.keeps(&track(59, false, true)));
        assert!(!sieve.keeps(&track(181, false, true)));
    }

    #[test]
    fn every_axis_must_pass() {
        let sieve = TrackSieve {
            duration: Some((60., 180.)),
            hide_explicit: true,
            ..TrackSieve::default()
        };

        assert!(sieve.keeps(&track(120, false, true)));
        assert!(!sieve.keeps(&track(120, true, true)));
        assert!(!sieve.keeps(&track(400, false, true)));
    }
}
