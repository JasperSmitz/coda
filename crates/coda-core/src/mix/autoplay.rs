//! Autoplay (M13, `docs/plans/autoplay.md`): when an album or artist the
//! user played is about to run out, Coda continues the queue with an
//! unsaved mix seeded by it, which from then on tops up like any active
//! mix (ADR 0008).
//!
//! - [`AutoplayMode`]: the setting (`Off`, `Artist`, `Genre`), saved with
//!   each frontend's session.
//! - [`AutoplaySeed`]: what an album or artist play leaves behind
//!   (decision 3): its source, artist, genres, the tracks it played (at
//!   most [`MAX_SEED_TRACKS`]: an artist play larger than that may repeat
//!   its later songs early) and the queue context it made. Only those two
//!   plays make one; once the queue is replaced or cleared, the seed no
//!   longer [owns the queue](AutoplaySeed::owns_queue) and is dropped. A
//!   seed whose autoplay found nothing (or failed) is
//!   [spent](AutoplaySeed::is_spent) and never due again, so nothing
//!   retries in a loop; a new play makes a new seed.
//! - [`AutoplaySeed::is_due`]: the trigger (decision 4), checked by a
//!   frontend after every batch, beside the mix top-up.
//! - [`AutoplaySeed::start_local`] and [`AutoplaySeed::start_navidrome`]:
//!   the recipe (decision 5) as a *continuing* [`ActiveMix`], the seed's
//!   played tracks marked as recent picks (decision 6). A local start
//!   resolves its pools at once and applies the fallback (decision 7)
//!   itself; a Navidrome start waits for its fetches, and
//!   [`AutoplaySeed::check`] applies the fallback once nothing more will
//!   arrive.
//! - Pools that hold only the played tracks (a genre found only on the
//!   album that played) are left out once the mix has other songs, so
//!   they never bring the album back.
//! - The mix is named `Autoplay: <artist>` or `Autoplay: <genres>`:
//!   frontends show its name as it is, without a prefix of their own.
//!
//! # How a frontend drives it
//!
//! 1. After an album or artist play replaced the queue, keep
//!    [`AutoplaySeed::album`] or [`AutoplaySeed::artist`] (whatever the
//!    mode; `None` drops the old seed). Drop it when it no longer
//!    [owns the queue](AutoplaySeed::owns_queue).
//! 2. After every batch, where the mix top-up runs: if
//!    [`AutoplaySeed::is_due`] (given the active *and* the pending mix),
//!    start it with the seed's [source](AutoplaySeed::source):
//!    - `start_local`, then top it up at once. [`AutoplayError::Scanning`]
//!      is no failure: it is tried again after a later batch.
//!    - `start_navidrome`, then make its [`MixFetches`] as for any mix and
//!      keep both as the *playing* mix (it already owns the queue).
//!      Without a client, do not call it: wait (the seed stays due, and
//!      starts once a client is back; a client for another account spends
//!      it). The same holds when the frontend ends a Navidrome autoplay
//!      mix because its client went away.
//!
//!    On [`AutoplayError::NoSongs`] show its message; the seed is spent.
//! 3. After every batch while an autoplay mix exists (a fetch answered,
//!    the scan went on or ended, a restore, a fallback just made), call
//!    [`AutoplaySeed::check`] before the top-up. It is cheap: it returns
//!    at once once the mix is decided, and a local mix's pools are set
//!    from the library inside it (again only when the library changed
//!    size), so the frontend never resolves an undecided mix's pools.
//!    - [`AutoplayCheck::Fallback`]: replace the mix (and its fetches) with
//!      the new one, whose pools are all still to come (Navidrome: fetch
//!      them; local: the next `check` sets them), and check it at once.
//!    - [`AutoplayCheck::NoSongs`] or [`AutoplayCheck::Unreachable`]: drop
//!      the mix and show [`NO_SONGS_MESSAGE`] or [`UNREACHABLE_MESSAGE`];
//!      the seed is spent (after an outage, only until a restart).
//! 4. When the mode changes, drop an active mix that
//!    [`ActiveMix::ended_by`] the new mode (the seed stays: switched on
//!    again, it is due again).
//! 5. The session saves the mode, the seed while it owns the queue (also
//!    while its autoplay mix runs) and the autoplay mix
//!    ([`SessionMix::Autoplay`](super::SessionMix)). On restore,
//!    [`AutoplaySeed::adopt`] the restored queue, restore the mix with
//!    [`ActiveMix::continuing`] given the seed (its pools still to come),
//!    and go on as in step 3.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use super::navidrome::MixFetches;
use super::{ActiveMix, Ingredient, MAX_INGREDIENTS, Mix, MixSource, Picker, default_name, local};
use crate::library::Library;
use crate::model::{Track, TrackSource};
use crate::navidrome::{Client, is_server_id, server_id};
use crate::player::{Player, RepeatMode};

/// What a frontend shows when autoplay finds nothing to play.
pub const NO_SONGS_MESSAGE: &str = "Autoplay found no other songs";
/// What a frontend shows when autoplay's songs could not be fetched.
pub const UNREACHABLE_MESSAGE: &str = "Autoplay couldn't reach the server";
/// Most played tracks a seed keeps (the first of the play). An artist
/// play larger than that may repeat its later songs early.
pub const MAX_SEED_TRACKS: usize = 2_000;

/// The autoplay setting (decision 1). `Off` by default: Coda then plays as
/// it always has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AutoplayMode {
    #[default]
    Off,
    /// The same artist's other songs.
    Artist,
    /// Songs of the seed's genres, all of them, balanced.
    Genre,
}

impl AutoplayMode {
    /// The next mode in the cycle Off → Artist → Genre → Off.
    pub fn next(self) -> Self {
        match self {
            Self::Off => Self::Artist,
            Self::Artist => Self::Genre,
            Self::Genre => Self::Off,
        }
    }
}

/// Why autoplay did not start.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AutoplayError {
    /// The mode is `Off`. The seed is kept.
    #[error("Autoplay is off")]
    Off,
    /// The library is still being scanned: the songs it would find may
    /// not be there yet. The seed is kept; try again after a later batch.
    #[error("The library is still being scanned")]
    Scanning,
    /// The seed is [spent](AutoplaySeed::is_spent).
    #[error("Autoplay already ended for this play")]
    Spent,
    /// A Navidrome seed and another current account, or a seed given to
    /// the other source's start. The seed is spent.
    #[error("Autoplay is for another source")]
    OtherSource,
    /// Neither the recipe nor its fallback has a song outside the seed's
    /// played tracks (decision 7). The seed is spent.
    #[error("{NO_SONGS_MESSAGE}")]
    NoSongs,
}

/// What [`AutoplaySeed::check`] says.
#[derive(Debug)]
#[must_use = "replace or drop the mix as it says"]
pub enum AutoplayCheck {
    /// Nothing to do: playing, still waiting for songs, or not an autoplay
    /// mix.
    Continue,
    /// The artist has no other songs: play this mix instead (the seed's
    /// genres, its pools all still to come). The frontend replaces its mix
    /// and fetches (or resolves) the new one's pools.
    Fallback(Box<ActiveMix>),
    /// Nothing found: the frontend drops the mix and shows
    /// [`NO_SONGS_MESSAGE`]. The seed is spent.
    NoSongs,
    /// Nothing found because some pool never arrived (its fetches failed):
    /// the frontend drops the mix and shows [`UNREACHABLE_MESSAGE`]. The
    /// seed is spent.
    Unreachable,
}

/// Where an autoplay mix's pools come from, for [`AutoplaySeed::check`].
#[derive(Debug, Clone, Copy)]
pub enum AutoplayPools<'a> {
    /// A local mix: `check` sets its pools from `library` itself while it
    /// is undecided (again whenever the library grew); they are final
    /// once the library is no longer `scanning`.
    Local {
        library: &'a Library,
        scanning: bool,
    },
    /// A Navidrome mix and its fetches: final once nothing more will come
    /// ([`MixFetches::exhausted`]).
    Navidrome(&'a MixFetches),
}

/// The seed's played tracks, in play order and as a set.
#[derive(Debug, Clone, Default)]
pub(super) struct Played {
    pub(super) order: Vec<TrackSource>,
    pub(super) set: HashSet<TrackSource>,
}

impl Played {
    fn new(order: &[TrackSource]) -> Self {
        Self {
            order: order.to_vec(),
            set: order.iter().cloned().collect(),
        }
    }
}

/// How an autoplay mix ended without finding songs.
#[derive(Debug, Clone)]
pub(super) enum Ended {
    /// Gave way to this mix (the seed's genres).
    Fallback(Mix),
    NoSongs,
    Unreachable,
}

/// Where an autoplay mix stands.
#[derive(Debug, Clone)]
pub(super) enum Stage {
    /// No pool has a song outside the played tracks yet; `fallback` is
    /// played instead if none does (the Artist recipe's genre mix).
    Undecided { fallback: Option<Mix> },
    /// It has songs to play, or was restored without a seed: it plays on.
    Confirmed,
    /// It found nothing: it never tops up, and keeps giving that answer.
    Ended(Ended),
}

/// What an autoplay [`ActiveMix`] keeps.
#[derive(Debug, Clone)]
pub(super) struct State {
    pub(super) played: Played,
    pub(super) stage: Stage,
    /// A local mix: the library size its pools were last set from while
    /// undecided ([`ActiveMix::resolve_local_pools`]).
    pub(super) resolved: Option<usize>,
}

/// An undecided autoplay mix whose pools are all still to come, with
/// `played` marked recent.
pub(super) fn waiting(
    mix: Mix,
    played: Played,
    fallback: Option<Mix>,
    player: &Player,
) -> ActiveMix {
    let mut picker = Picker::new(mix.ingredients.len());
    picker.mark_recent(&played.order);
    let state = State {
        played,
        stage: Stage::Undecided { fallback },
        resolved: None,
    };
    ActiveMix::autoplay(mix, picker, state, player)
}

/// An autoplay mix of `ingredients` from `source`, named
/// `Autoplay: <names>`.
fn autoplay_mix(source: &MixSource, ingredients: Vec<Ingredient>) -> Option<Mix> {
    if ingredients.is_empty() {
        return None;
    }
    let name = format!("Autoplay: {}", default_name(&ingredients));
    Mix::new(name, source.clone(), ingredients).ok()
}

/// What an album or artist play leaves for autoplay (decision 3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutoplaySeed {
    source: MixSource,
    /// Always an [`Ingredient::Artist`].
    artist: Option<Ingredient>,
    /// [`Ingredient::Genre`]s, distinct ignoring case, at most
    /// [`MAX_INGREDIENTS`].
    genres: Vec<Ingredient>,
    /// The tracks the play queued (at most [`MAX_SEED_TRACKS`]).
    played: Vec<TrackSource>,
    /// The queue context the play made; `None` for a restored seed until
    /// it [adopts](AutoplaySeed::adopt) the restored queue.
    context: Option<u64>,
    /// Its autoplay found nothing or failed: never due again.
    spent: Spent,
}

/// Whether a seed's autoplay is over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Spent {
    No,
    /// It could not reach the server: over until a restart (not saved).
    ThisRun,
    /// It found nothing, or the seed is for another source: saved too.
    Saved,
}

impl AutoplaySeed {
    /// For an album play (all of it, shuffled, or from one of its
    /// tracks): `tracks` are what it queued, `source` where they come from
    /// (a Navidrome server as its [`server_id`]). The artist is the album
    /// artist, else the track artist (with the Navidrome artist id when
    /// the track's artist is that one). Call it right after the play
    /// replaced the queue: the seed owns `player`'s queue context. `None`
    /// when no track of `source` has an artist or a genre.
    pub fn album(source: MixSource, tracks: &[Track], player: &Player) -> Option<Self> {
        let tracks = of_source(&source, tracks);
        let blank = |s: &Option<String>| s.as_deref().is_none_or(|s| s.trim().is_empty());
        let artist = tracks
            .iter()
            .find(|t| !blank(&t.album_artist))
            .map(|t| {
                let name = t.album_artist.clone().unwrap_or_default();
                let same = t
                    .artist
                    .as_deref()
                    .is_some_and(|a| a.trim().to_lowercase() == name.trim().to_lowercase());
                (name, t.artist_id.clone().filter(|_| same))
            })
            .or_else(|| {
                tracks
                    .iter()
                    .find(|t| !blank(&t.artist))
                    .map(|t| (t.artist.clone().unwrap_or_default(), t.artist_id.clone()))
            })
            .map(|(name, id)| Ingredient::Artist { name, id });
        Self::from_tracks(source, artist, &tracks, player)
    }

    /// For an artist play (all of it, shuffled, or from one of its
    /// tracks): the artist `name` (and Navidrome `id`, when known) and
    /// the `tracks` it queued; otherwise as [`AutoplaySeed::album`].
    pub fn artist(
        source: MixSource,
        name: &str,
        id: Option<&str>,
        tracks: &[Track],
        player: &Player,
    ) -> Option<Self> {
        let tracks = of_source(&source, tracks);
        let artist = Ingredient::Artist {
            name: name.to_owned(),
            id: id.map(str::to_owned),
        };
        Self::from_tracks(source, Some(artist), &tracks, player)
    }

    fn from_tracks(
        source: MixSource,
        artist: Option<Ingredient>,
        tracks: &[&Track],
        player: &Player,
    ) -> Option<Self> {
        if tracks.is_empty() {
            return None;
        }
        let genres = tracks
            .iter()
            .flat_map(|t| t.genres.iter())
            .map(|name| Ingredient::Genre { name: name.clone() })
            .collect();
        let played = tracks.iter().map(|t| t.source.clone()).collect();
        let mut seed = Self::from_parts(source, artist, genres, played, false)?;
        seed.context = Some(player.queue_context());
        Some(seed)
    }

    /// The seed cleaned and checked (also for the session), owning no
    /// queue yet: the artist and genres cleaned like a mix's ingredients
    /// for `source` (unusable ones dropped), genres distinct ignoring case
    /// and capped, played tracks distinct and capped. `None` for a
    /// Navidrome source that is not a [`server_id`], or with neither an
    /// artist nor a genre.
    pub(crate) fn from_parts(
        source: MixSource,
        artist: Option<Ingredient>,
        genres: Vec<Ingredient>,
        played: Vec<TrackSource>,
        spent: bool,
    ) -> Option<Self> {
        if let MixSource::Navidrome { server } = &source
            && !is_server_id(server)
        {
            return None;
        }
        let artist = artist
            .filter(|a| matches!(a, Ingredient::Artist { .. }))
            .and_then(|a| a.cleaned(&source));
        let mut seen = HashSet::new();
        let genres: Vec<Ingredient> = genres
            .into_iter()
            .filter(|g| matches!(g, Ingredient::Genre { .. }))
            .filter_map(|g| g.cleaned(&source))
            .filter(|g| match g {
                Ingredient::Genre { name } => seen.insert(name.trim().to_lowercase()),
                _ => false,
            })
            .take(MAX_INGREDIENTS)
            .collect();
        if artist.is_none() && genres.is_empty() {
            return None;
        }
        let mut seen = HashSet::new();
        let played = played
            .into_iter()
            .filter(|s| seen.insert(s.clone()))
            .take(MAX_SEED_TRACKS)
            .collect();
        Some(Self {
            source,
            artist,
            genres,
            played,
            context: None,
            spent: if spent { Spent::Saved } else { Spent::No },
        })
    }

    /// Where the played tracks came from, and so the source of the mix
    /// it starts: which `start_*` to call.
    pub fn source(&self) -> &MixSource {
        &self.source
    }

    /// The artist's name, if the seed has one.
    pub fn artist_name(&self) -> Option<&str> {
        match &self.artist {
            Some(Ingredient::Artist { name, .. }) => Some(name),
            _ => None,
        }
    }

    /// Its autoplay found nothing or failed: it is never due again.
    pub fn is_spent(&self) -> bool {
        self.spent != Spent::No
    }

    /// Spent for good, so the session saves it so: not after an outage
    /// ([`AutoplayCheck::Unreachable`]), which a restart may have ended.
    pub(crate) fn spent_for_good(&self) -> bool {
        self.spent == Spent::Saved
    }

    pub(crate) fn artist_ingredient(&self) -> Option<&Ingredient> {
        self.artist.as_ref()
    }

    pub(crate) fn genres(&self) -> &[Ingredient] {
        &self.genres
    }

    pub(crate) fn played(&self) -> &[TrackSource] {
        &self.played
    }

    /// The queue is still the one the play made (anything that replaces
    /// or clears it ends that) and is not empty (its entries removed one
    /// by one end it too, so a later add never continues an old play).
    /// Once `false`, the frontend drops the seed.
    pub fn owns_queue(&self, player: &Player) -> bool {
        self.context == Some(player.queue_context()) && !player.queue().is_empty()
    }

    /// Takes the queue as it is as the play's own: for a seed restored
    /// with the session (saved only while it owned the queue).
    pub fn adopt(&mut self, player: &Player) {
        self.context = Some(player.queue_context());
    }

    /// Time to start autoplay (decision 4): `mode` is not `Off`, the
    /// seed is not spent and owns the queue, the repeat mode is Off
    /// (Repeat All and Repeat One win), no mix is under way (`active`, the
    /// frontend's playing mix, and `pending`, a mix still fetching before
    /// it replaces the queue: either one that has not
    /// [ended](ActiveMix::has_ended) blocks it), and no entry follows the
    /// current one (the last entry is current, or playback stopped at the
    /// end of the queue). Songs queued after the album therefore play
    /// first.
    pub fn is_due(
        &self,
        mode: AutoplayMode,
        active: Option<&ActiveMix>,
        pending: Option<&ActiveMix>,
        player: &Player,
    ) -> bool {
        let queue = player.queue();
        let under_way = [active, pending]
            .into_iter()
            .flatten()
            .any(|mix| !mix.has_ended(player));
        mode != AutoplayMode::Off
            && !self.is_spent()
            && self.owns_queue(player)
            && player.repeat() == RepeatMode::Off
            && !under_way
            && queue.current().is_some()
            && queue.remaining_after_current() == 0
    }

    /// The artist's mix (one ingredient), if the seed has an artist.
    fn artist_mix(&self) -> Option<Mix> {
        autoplay_mix(&self.source, vec![self.artist.clone()?])
    }

    /// The genres' mix, if the seed has genres.
    fn genre_mix(&self) -> Option<Mix> {
        autoplay_mix(&self.source, self.genres.clone())
    }

    /// The recipe for `mode` (decision 5) and, for `Artist`, its fallback
    /// (decision 7): the artist's mix and the genres' mix. Without an
    /// artist, `Artist` is the genres' mix at once.
    fn recipe(&self, mode: AutoplayMode) -> Result<(Mix, Option<Mix>), AutoplayError> {
        let (first, fallback) = match mode {
            AutoplayMode::Off => return Err(AutoplayError::Off),
            AutoplayMode::Artist => match self.artist_mix() {
                Some(mix) => (Some(mix), self.genre_mix()),
                None => (self.genre_mix(), None),
            },
            AutoplayMode::Genre => (self.genre_mix(), None),
        };
        first
            .map(|mix| (mix, fallback))
            .ok_or(AutoplayError::NoSongs)
    }

    /// For [`ActiveMix::continuing`]: `mix` restored with this seed holds
    /// back its played tracks and decides again; the artist's mix keeps
    /// the genres' mix as its fallback.
    pub(super) fn restored_state(&self, mix: &Mix) -> State {
        let artist = self.artist.as_ref().is_some_and(|a| {
            mix.ingredients.len() == 1 && mix.ingredients[0].same_as(a, &mix.source)
        });
        State {
            played: Played::new(&self.played),
            stage: Stage::Undecided {
                fallback: if artist { self.genre_mix() } else { None },
            },
            resolved: None,
        }
    }

    /// Marks the seed spent on the errors that end it.
    fn spend_on<T>(&mut self, result: Result<T, AutoplayError>) -> Result<T, AutoplayError> {
        if matches!(
            result,
            Err(AutoplayError::NoSongs | AutoplayError::OtherSource)
        ) {
            self.spent = Spent::Saved;
        }
        result
    }

    /// Starts autoplay for a local seed with `mode` (read now, decision
    /// 4): the recipe resolved from `library`, or its fallback when the
    /// recipe has no song outside the played tracks; ingredients that hold
    /// only played tracks are left out. While the library is `scanning`,
    /// nothing starts ([`AutoplayError::Scanning`]; the seed is kept). The
    /// mix continues `player`'s queue; the frontend tops it up at once
    /// ([`ActiveMix::top_up`]) so the next track is announced in time.
    /// Call it when [`AutoplaySeed::is_due`].
    pub fn start_local(
        &mut self,
        mode: AutoplayMode,
        library: &Library,
        scanning: bool,
        player: &Player,
    ) -> Result<ActiveMix, AutoplayError> {
        if self.is_spent() {
            return Err(AutoplayError::Spent);
        }
        if self.source != MixSource::Local {
            return self.spend_on(Err(AutoplayError::OtherSource));
        }
        if mode == AutoplayMode::Off {
            return Err(AutoplayError::Off);
        }
        if scanning {
            return Err(AutoplayError::Scanning);
        }
        let result = self.resolve_local(mode, library, player);
        self.spend_on(result)
    }

    fn resolve_local(
        &self,
        mode: AutoplayMode,
        library: &Library,
        player: &Player,
    ) -> Result<ActiveMix, AutoplayError> {
        let (first, fallback) = self.recipe(mode)?;
        let played = Played::new(&self.played);
        for mix in std::iter::once(first).chain(fallback) {
            let pools: Vec<Vec<Track>> = mix
                .ingredients
                .iter()
                .map(|i| local::pool(library, i))
                .collect();
            let mut picker = Picker::from_pools(pools.clone());
            if !picker.has_song_outside(&played.set) {
                continue;
            }
            // Only the ingredients the picker would draw a song outside the
            // played tracks from (judged by the songs each owns).
            picker.drop_played_only(&played.set);
            let empty = picker.empty();
            let (ingredients, pools): (Vec<Ingredient>, Vec<Vec<Track>>) = mix
                .ingredients
                .into_iter()
                .zip(pools)
                .enumerate()
                .filter(|(i, _)| !empty.contains(i))
                .map(|(_, kept)| kept)
                .unzip();
            let Some(mix) = autoplay_mix(&self.source, ingredients) else {
                continue;
            };
            let mut picker = Picker::from_pools(pools);
            picker.mark_recent(&played.order);
            let state = State {
                played,
                stage: Stage::Confirmed,
                resolved: None,
            };
            return Ok(ActiveMix::autoplay(mix, picker, state, player));
        }
        Err(AutoplayError::NoSongs)
    }

    /// Starts autoplay for a Navidrome seed with `mode` (read now) on
    /// `client`, which must be the seed's server (else
    /// [`AutoplayError::OtherSource`]; also for a local seed). The mix
    /// continues `player`'s queue with all its pools still to come: the
    /// frontend fetches them with [`MixFetches`] and calls
    /// [`AutoplaySeed::check`] after each result. Call it when
    /// [`AutoplaySeed::is_due`].
    pub fn start_navidrome(
        &mut self,
        mode: AutoplayMode,
        client: &Client,
        player: &Player,
    ) -> Result<ActiveMix, AutoplayError> {
        if self.is_spent() {
            return Err(AutoplayError::Spent);
        }
        let result = match &self.source {
            MixSource::Navidrome { server } if *server == server_id(client) => {
                self.recipe(mode).map(|(first, fallback)| {
                    waiting(first, Played::new(&self.played), fallback, player)
                })
            }
            _ => Err(AutoplayError::OtherSource),
        };
        self.spend_on(result)
    }

    /// Decides an autoplay mix, given where its pools come from: a local
    /// mix's pools are set from the library here while it is undecided
    /// (so a restored mix or a fallback needs nothing but this call). Once
    /// some pool has a song outside the played tracks it plays on (pools
    /// whose songs to pick are all played are left out); once nothing
    /// more will arrive without one, it falls back to the seed's genres or
    /// ends, and the seed is then spent ([`AutoplayCheck`]). Call it after
    /// every batch while an autoplay mix exists (also when a scan ends or
    /// a fetch answers), before the top-up: it returns at once for a
    /// decided mix, and resolves local pools again only when the library
    /// changed size. `Continue` for any other mix.
    pub fn check(
        &mut self,
        active: &mut ActiveMix,
        pools: AutoplayPools<'_>,
        player: &Player,
    ) -> AutoplayCheck {
        let exhausted = match pools {
            AutoplayPools::Local { library, scanning } => {
                if active.owns_queue(player) {
                    active.resolve_local_pools(library);
                }
                !scanning && active.picker().is_ready()
            }
            AutoplayPools::Navidrome(fetches) => fetches.exhausted(active),
        };
        let check = active.autoplay_check(exhausted, player);
        match check {
            AutoplayCheck::NoSongs => self.spent = Spent::Saved,
            // An outage may be over after a restart: spent until then.
            AutoplayCheck::Unreachable if self.spent == Spent::No => self.spent = Spent::ThisRun,
            _ => {}
        }
        check
    }
}

/// The tracks of `tracks` from `source`'s kind.
fn of_source<'a>(source: &MixSource, tracks: &'a [Track]) -> Vec<&'a Track> {
    tracks
        .iter()
        .filter(|t| {
            matches!(
                (source, &t.source),
                (MixSource::Local, TrackSource::Local { .. })
                    | (MixSource::Navidrome { .. }, TrackSource::Navidrome { .. })
            )
        })
        .collect()
}

#[cfg(test)]
mod tests;
