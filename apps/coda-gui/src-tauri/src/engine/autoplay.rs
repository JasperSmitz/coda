//! Autoplay (M13, `docs/plans/autoplay.md`): when an album or artist the
//! user played runs out, the queue goes on with an unsaved mix seeded by
//! it. The rules are `coda_core::mix::autoplay`'s; this module drives them
//! as its "How a frontend drives it" says.
//!
//! - **Seed:** the album and artist plays (`playTracks` with an album or
//!   artist context, `playLocal` of an artist; all of it, shuffled or from
//!   a track) leave an [`AutoplaySeed`] once they replaced the queue,
//!   whatever the mode ([`Engine::arm_autoplay`]). Every other play
//!   (playlists, folders, Shuffle all, genres, mixes) leaves none, and a
//!   seed that no longer owns the queue is dropped.
//! - **Start:** [`Engine::check_autoplay`] runs inside `check_mix`, after
//!   every batch and before the top-up. When the seed is due (the active
//!   *and* the pending mix count), a local seed starts with the library
//!   and the real scan state (it waits while scanning, or after a failed scan), and the top-up
//!   that follows adds its songs at once; a Navidrome seed starts only
//!   with a client (else it waits) and becomes the playing mix with its
//!   own `MixFetches`, so its songs come through the mix fetch arm.
//! - **Decide:** while an autoplay mix exists, `AutoplaySeed::check`
//!   (before the top-up): a fallback replaces the mix and is checked at
//!   once; "no songs" or "unreachable" ends it with core's message.
//! - **Mode:** `setAutoplay`; Off ends a running autoplay mix (the seed
//!   stays). The mode is in the snapshot and the session.
//! - **Session:** the mode, the seed while it owns the queue and the
//!   autoplay mix are saved; on restore the seed adopts the queue and the
//!   mix continues it ([`Engine::restore_autoplay_mix`]).

use coda_core::mix::autoplay::{NO_SONGS_MESSAGE, UNREACHABLE_MESSAGE};
use coda_core::mix::navidrome::MixFetches;
use coda_core::mix::{
    ActiveMix, AutoplayCheck, AutoplayError, AutoplayMode, AutoplayPools, AutoplaySeed, Mix,
    MixSource, Picker,
};

use super::mix::MixState;
use super::*;
use crate::browse::dto::LocalContextDto;
use crate::history::SourceKind;

/// What a play that replaced the queue was, for its seed.
pub(super) enum SeedPlay<'a> {
    Album(SourceKind),
    /// An artist, by the UI's id (local: of the library; Navidrome: the
    /// server's) and, for Navidrome, the name it showed.
    Artist {
        source: SourceKind,
        id: &'a str,
        name: Option<&'a str>,
    },
}

impl<'a> SeedPlay<'a> {
    /// The seed kind of a `playTracks` context: albums and artists only.
    pub(super) fn of_context(context: &'a PlayContextDto) -> Option<Self> {
        match context {
            PlayContextDto::Album(named) => Some(Self::Album(named.source)),
            PlayContextDto::Artist(named) => Some(Self::Artist {
                source: named.source,
                id: &named.id,
                name: named.name.as_deref(),
            }),
            PlayContextDto::Playlist(_) | PlayContextDto::Folder { .. } => None,
        }
    }

    /// The seed kind of a `playLocal` context: artists only.
    pub(super) fn of_local(context: &'a LocalContextDto) -> Option<Self> {
        match context {
            LocalContextDto::Artist { id } => Some(Self::Artist {
                source: SourceKind::Local,
                id,
                name: None,
            }),
            LocalContextDto::Folder { .. } | LocalContextDto::Genre { .. } => None,
        }
    }
}

impl From<AutoplayMode> for AutoplayDto {
    fn from(mode: AutoplayMode) -> Self {
        match mode {
            AutoplayMode::Off => Self::Off,
            AutoplayMode::Artist => Self::Artist,
            AutoplayMode::Genre => Self::Genre,
        }
    }
}

impl From<AutoplayDto> for AutoplayMode {
    fn from(mode: AutoplayDto) -> Self {
        match mode {
            AutoplayDto::Off => Self::Off,
            AutoplayDto::Artist => Self::Artist,
            AutoplayDto::Genre => Self::Genre,
        }
    }
}

impl Engine {
    /// `setAutoplay`: Off ends a running autoplay mix (its songs stay;
    /// the seed too, so switching it on again autoplays again). Saved
    /// with the session.
    pub(super) fn set_autoplay(&mut self, mode: AutoplayMode, now: Instant) {
        if mode == self.autoplay {
            return;
        }
        self.autoplay = mode;
        if self.mix.as_ref().is_some_and(|s| s.active.ended_by(mode)) {
            tracing::debug!("autoplay switched off; its mix ended");
            self.end_mix(now);
        }
        self.mix_changed(now);
    }

    /// A play just replaced the queue: an album or artist play (`play`)
    /// leaves a seed for autoplay, whatever the mode; anything else
    /// leaves none.
    pub(super) fn arm_autoplay(&mut self, play: Option<SeedPlay<'_>>) {
        self.autoplay_seed = play.and_then(|play| self.seed_for(play));
    }

    fn seed_for(&self, play: SeedPlay<'_>) -> Option<AutoplaySeed> {
        let source_kind = match play {
            SeedPlay::Album(source) | SeedPlay::Artist { source, .. } => source,
        };
        let source = match source_kind {
            SourceKind::Local => MixSource::Local,
            SourceKind::Navidrome => MixSource::Navidrome {
                server: navidrome::server_id(self.client.as_ref()?),
            },
        };
        let tracks: Vec<Track> = self
            .player
            .queue()
            .entries()
            .iter()
            .map(|e| e.track.clone())
            .collect();
        let artist = match play {
            SeedPlay::Album(_) => None,
            SeedPlay::Artist {
                source: SourceKind::Local,
                id,
                ..
            } => self.browse.read_library(|view| {
                let view = view?;
                let artist = browse::local::artist_id(&view, id).ok()?;
                Some((view.library.tags().artist(artist).name().to_owned(), None))
            }),
            SeedPlay::Artist {
                source: SourceKind::Navidrome,
                id,
                name,
            } => name
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .map(|n| (n.to_owned(), valid_ref_id(id).then(|| id.to_owned()))),
        };
        let seed = match artist {
            Some((name, id)) => {
                AutoplaySeed::artist(source, &name, id.as_deref(), &tracks, &self.player)
            }
            // An album, or an artist whose name is not known: the tracks'.
            None => AutoplaySeed::album(source, &tracks, &self.player),
        };
        tracing::debug!(seed = seed.is_some(), "autoplay armed");
        seed
    }

    /// The seed the session saves: only while it owns the queue.
    pub(super) fn session_seed(&self) -> Option<AutoplaySeed> {
        self.autoplay_seed
            .as_ref()
            .filter(|seed| seed.owns_queue(&self.player))
            .cloned()
    }

    /// The seed saved with the session, adopting the restored queue
    /// (nothing without one).
    pub(super) fn restore_autoplay(&mut self, mode: AutoplayMode, seed: Option<AutoplaySeed>) {
        self.autoplay = mode;
        self.autoplay_seed = seed
            .filter(|_| !self.player.queue().is_empty())
            .map(|mut seed| {
                seed.adopt(&self.player);
                seed
            });
    }

    /// The autoplay mix saved with the session: it continues the restored
    /// queue, its pools still to come (a local mix's from the library at
    /// the next check, a Navidrome mix's fetched now). With the restored
    /// seed it holds back the seed's tracks and decides again. Nothing
    /// without a queue, or for a Navidrome mix without this server.
    pub fn restore_autoplay_mix(&mut self, mix: Mix, now: Instant) {
        if self.player.queue().is_empty() {
            return;
        }
        let Some(fetches) = self.restored_fetches(&mix) else {
            return;
        };
        let picker = Picker::new(mix.ingredients.len());
        let active = ActiveMix::continuing(mix, picker, self.autoplay_seed.as_ref(), &self.player);
        self.mix = Some(MixState {
            tag: self.next_mix_tag(),
            active,
            fetches,
            resolved: None,
        });
        self.queue_due_fetches(now);
        self.dirty = true;
    }

    /// The local library is still incomplete: being scanned, or its scan
    /// failed partway. Autoplay waits for it (a rescan or a restart lets
    /// it decide), so a partial library never spends a seed for good.
    fn scanning(&self) -> bool {
        matches!(self.scan, ScanState::Scanning | ScanState::Failed)
    }

    /// Inside `check_mix`, before the top-up: drops a seed that no longer
    /// owns the queue, starts autoplay when it is due, and decides an
    /// autoplay mix that is waiting for songs.
    pub(super) fn check_autoplay(&mut self, now: Instant) {
        if self
            .autoplay_seed
            .as_ref()
            .is_some_and(|seed| !seed.owns_queue(&self.player))
        {
            self.autoplay_seed = None;
        }
        let Some(seed) = &self.autoplay_seed else {
            return;
        };
        let active = self.mix.as_ref().map(|s| &s.active);
        let pending = self.pending_mix.as_ref().map(|s| &s.active);
        if seed.is_due(self.autoplay, active, pending, &self.player) {
            self.start_autoplay(now);
        }
        loop {
            match self.decide_autoplay() {
                AutoplayCheck::Continue => break,
                AutoplayCheck::Fallback(active) => {
                    if !self.replace_autoplay_mix(*active, now) {
                        break;
                    }
                }
                AutoplayCheck::NoSongs => {
                    self.end_autoplay(NO_SONGS_MESSAGE, now);
                    break;
                }
                AutoplayCheck::Unreachable => {
                    self.end_autoplay(UNREACHABLE_MESSAGE, now);
                    break;
                }
            }
        }
    }

    /// Starts autoplay from the due seed with the mode as it is now. A
    /// local seed waits while the library is scanned; a Navidrome seed
    /// waits without a client.
    fn start_autoplay(&mut self, now: Instant) {
        let mode = self.autoplay;
        let scanning = self.scanning();
        let Some(seed) = self.autoplay_seed.as_mut() else {
            return;
        };
        type Started = (ActiveMix, Option<MixFetches>, Option<(u64, usize)>);
        let started: Result<Started, AutoplayError> = match seed.source() {
            MixSource::Local => {
                let player = &self.player;
                let result = self.browse.read_library(|view| {
                    let view = view?;
                    let key = (view.generation, view.library.len());
                    Some(
                        seed.start_local(mode, view.library, scanning, player)
                            .map(|active| (active, None, Some(key))),
                    )
                });
                match result {
                    Some(result) => result,
                    // No library (yet): nothing to start from.
                    None => return,
                }
            }
            MixSource::Navidrome { .. } => {
                // Without a client, wait: the seed stays due.
                let Some(client) = &self.client else {
                    return;
                };
                match seed.start_navidrome(mode, client, &self.player) {
                    Ok(active) => match MixFetches::new(active.mix(), client) {
                        Ok(fetches) => Ok((active, Some(fetches), None)),
                        Err(error) => {
                            // Unreachable: `start_navidrome` checked the
                            // server. Should it happen, the seed goes, so
                            // this never repeats on every check.
                            debug_assert!(false, "autoplay's fetches refused: {error}");
                            tracing::warn!(%error, "autoplay could not fetch its songs; dropped");
                            self.autoplay_seed = None;
                            self.mix_changed(now);
                            return;
                        }
                    },
                    Err(error) => Err(error),
                }
            }
        };
        match started {
            Ok((active, fetches, resolved)) => {
                // Never the name: it holds an artist or genre from tags.
                tracing::info!(navidrome = fetches.is_some(), "autoplay started");
                let state = MixState {
                    tag: self.next_mix_tag(),
                    active,
                    fetches,
                    resolved,
                };
                // The mix that played (if any) had ended.
                if let Some(old) = self.mix.replace(state) {
                    self.forget_fetches(old.tag);
                }
                self.mix_changed(now);
            }
            Err(AutoplayError::NoSongs) => {
                // The seed is spent (and saved so).
                self.notify(NO_SONGS_MESSAGE, now);
                self.mix_changed(now);
            }
            Err(AutoplayError::OtherSource) => {
                tracing::info!("autoplay not started: the seed is for another server");
                self.mix_changed(now);
            }
            Err(AutoplayError::Off | AutoplayError::Scanning | AutoplayError::Spent) => {}
        }
    }

    /// `AutoplaySeed::check` for the playing mix, if it is an autoplay
    /// mix: a local one with the library and the scan state, a Navidrome
    /// one with its fetches.
    fn decide_autoplay(&mut self) -> AutoplayCheck {
        let scanning = self.scanning();
        let (Some(seed), Some(state)) = (self.autoplay_seed.as_mut(), self.mix.as_mut()) else {
            return AutoplayCheck::Continue;
        };
        if !state.active.is_autoplay() {
            return AutoplayCheck::Continue;
        }
        let player = &self.player;
        let MixState {
            active,
            fetches,
            resolved,
            ..
        } = state;
        match fetches {
            Some(fetches) => seed.check(active, AutoplayPools::Navidrome(fetches), player),
            None => self.browse.read_library(|view| match view {
                Some(view) => {
                    // An undecided mix's pools are set from the library by
                    // the check: recorded, so the top-up does not set them
                    // again.
                    let undecided = active.is_undecided();
                    let check = seed.check(
                        active,
                        AutoplayPools::Local {
                            library: view.library,
                            scanning,
                        },
                        player,
                    );
                    if undecided {
                        *resolved = Some((view.generation, view.library.len()));
                    }
                    check
                }
                None => AutoplayCheck::Continue,
            }),
        }
    }

    /// The fallback replaces the autoplay mix (its pools all still to
    /// come: a Navidrome mix's fetched, a local mix's set by the next
    /// check). `false` if it cannot run (no client for it): the mix ends.
    fn replace_autoplay_mix(&mut self, active: ActiveMix, now: Instant) -> bool {
        let fetches = match &active.mix().source {
            MixSource::Local => None,
            MixSource::Navidrome { .. } => {
                match self
                    .client
                    .as_ref()
                    .map(|client| MixFetches::new(active.mix(), client))
                {
                    Some(Ok(fetches)) => Some(fetches),
                    Some(Err(error)) => {
                        // Unreachable, as at the start; the seed goes too,
                        // so autoplay does not start over on every check.
                        debug_assert!(false, "autoplay's fallback fetches refused: {error}");
                        tracing::warn!(%error, "autoplay's fallback could not fetch its songs; dropped");
                        self.autoplay_seed = None;
                        self.end_mix(now);
                        return false;
                    }
                    None => {
                        self.end_mix(now);
                        return false;
                    }
                }
            }
        };
        tracing::info!(
            navidrome = fetches.is_some(),
            "autoplay falls back to the genres"
        );
        let state = MixState {
            tag: self.next_mix_tag(),
            active,
            fetches,
            resolved: None,
        };
        if let Some(old) = self.mix.replace(state) {
            self.forget_fetches(old.tag);
        }
        self.mix_changed(now);
        true
    }

    /// The autoplay mix found nothing: it ends with `text` (the seed is
    /// spent).
    fn end_autoplay(&mut self, text: &str, now: Instant) {
        self.end_mix(now);
        self.notify(text, now);
    }
}

#[cfg(test)]
impl Engine {
    /// The autoplay seed, if one is kept (tests).
    pub(crate) fn autoplay_seed(&self) -> Option<&AutoplaySeed> {
        self.autoplay_seed.as_ref()
    }
}
