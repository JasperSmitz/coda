//! Autoplay in the TUI (M13, `docs/plans/autoplay.md`): when an album or
//! artist the user played runs out, the queue goes on with an unsaved mix
//! seeded by it. The rules are `coda_core::mix::autoplay`'s; this module
//! drives them as its "How a frontend drives it" says, like the GUI's
//! engine does.
//!
//! - **Seed:** an album or artist play in either browser (the browsers say
//!   which with a [`PlayKind`]: an album, a track in its album's view,
//!   `s` on an artist) leaves an [`AutoplaySeed`] once it replaced the
//!   queue, whatever the mode ([`App::arm_autoplay`]). Every other play
//!   (playlists, folders, genres, Shuffle all, mixes, search results'
//!   songs) leaves none, adding (`a`/`A`) never does, and a seed that no
//!   longer owns the queue is dropped.
//! - **Start:** [`App::check_autoplay`] runs inside `check_mix`, after
//!   every action, playback event, fetch result, retry and scan batch,
//!   before the top-up. When the seed is due (the playing *and* the
//!   pending mix count), a local seed starts with the library and the scan
//!   state (it waits while scanning, or after a failed scan), and the
//!   top-up that follows adds its songs at once; a Navidrome seed starts
//!   only with a client (else it waits) and becomes the playing mix with
//!   its own `MixFetches`, so its songs come through the mix fetches.
//! - **Decide:** while an autoplay mix exists, `AutoplaySeed::check`
//!   (before the top-up): a fallback replaces the mix and is checked at
//!   once; "no songs" or "unreachable" ends it with core's message.
//! - **Mode:** `u` cycles Off → Artist → Genre; Off ends a running
//!   autoplay mix (the seed stays). The player bar shows the mode beside
//!   the repeat mode (`Autoplay artist`); the status bar shows a running
//!   autoplay mix's name as it is (`Autoplay: <artist>`).
//! - **Session:** the mode, the seed while it owns the queue and the
//!   autoplay mix are saved; on restore the seed adopts the queue
//!   ([`App::restore_session`]) and the mix continues it
//!   ([`App::restore_autoplay_mix`]).

use coda_core::mix::autoplay::{NO_SONGS_MESSAGE, UNREACHABLE_MESSAGE};
use coda_core::mix::navidrome::MixFetches;
use coda_core::mix::{
    ActiveMix, AutoplayCheck, AutoplayError, AutoplayMode, AutoplayPools, AutoplaySeed, MixSource,
};
use coda_core::model::PlayKind;

use super::mix::MixState;
use super::*;

/// The status after `u`.
pub fn autoplay_message(mode: AutoplayMode) -> &'static str {
    match mode {
        AutoplayMode::Off => "Autoplay off",
        AutoplayMode::Artist => "Autoplay: the same artist after an album or artist",
        AutoplayMode::Genre => "Autoplay: the same genres after an album or artist",
    }
}

/// The mode as the player bar shows it beside the repeat mode; `None`
/// when off (not shown, like Repeat off).
pub fn autoplay_label(mode: AutoplayMode) -> Option<&'static str> {
    match mode {
        AutoplayMode::Off => None,
        AutoplayMode::Artist => Some("artist"),
        AutoplayMode::Genre => Some("genre"),
    }
}

impl App {
    /// The autoplay setting.
    pub fn autoplay(&self) -> AutoplayMode {
        self.autoplay
    }

    /// `u`: the next mode. Off ends a running autoplay mix (its songs stay;
    /// the seed too, so switching it on again autoplays again). Saved with
    /// the session.
    pub(super) fn cycle_autoplay(&mut self, now: Instant) {
        let mode = self.autoplay.next();
        self.autoplay = mode;
        if self.mix.as_ref().is_some_and(|s| s.active.ended_by(mode)) {
            tracing::debug!("autoplay switched off; its mix ended");
            self.end_mix(now);
        }
        tracing::info!(?mode, "autoplay mode changed");
        self.mix_changed(now);
        self.set_status(autoplay_message(mode), now);
    }

    /// A play just replaced the queue with tracks of `source`: an album or
    /// artist play (`kind`) leaves a seed for autoplay, whatever the mode;
    /// anything else leaves none.
    pub(super) fn arm_autoplay(&mut self, source: Source, kind: Option<PlayKind>) {
        self.autoplay_seed = kind.and_then(|kind| self.seed_for(source, kind));
        tracing::debug!(seed = self.autoplay_seed.is_some(), "autoplay armed");
    }

    fn seed_for(&self, source: Source, kind: PlayKind) -> Option<AutoplaySeed> {
        let source = match source {
            Source::Local => MixSource::Local,
            Source::Navidrome => MixSource::Navidrome {
                server: navidrome::server_id(self.navidrome.as_ref()?),
            },
        };
        let tracks: Vec<Track> = self
            .player
            .queue()
            .entries()
            .iter()
            .map(|e| e.track.clone())
            .collect();
        match kind {
            PlayKind::Album => AutoplaySeed::album(source, &tracks, &self.player),
            PlayKind::Artist { name, id } => {
                AutoplaySeed::artist(source, &name, id.as_deref(), &tracks, &self.player)
            }
        }
    }

    /// The seed the session saves: only while it owns the queue.
    pub(super) fn session_seed(&self) -> Option<AutoplaySeed> {
        self.autoplay_seed
            .as_ref()
            .filter(|seed| seed.owns_queue(&self.player))
            .cloned()
    }

    /// The mode and seed saved with the session, the seed adopting the
    /// restored queue (nothing without one).
    pub(super) fn restore_autoplay(&mut self, mode: AutoplayMode, seed: Option<AutoplaySeed>) {
        self.autoplay = mode;
        self.autoplay_seed = seed
            .filter(|_| !self.player.queue().is_empty())
            .map(|mut seed| {
                seed.adopt(&self.player);
                seed
            });
    }

    /// The local library is still incomplete: being scanned, or its scan
    /// failed partway. Autoplay waits for it, so a partial library never
    /// spends a seed for good.
    fn scanning(&self) -> bool {
        matches!(
            self.scan,
            ScanState::Scanning { .. } | ScanState::Failed { .. }
        )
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
        type Started = (ActiveMix, Option<MixFetches>, Option<usize>);
        let started: Result<Started, AutoplayError> = match seed.source() {
            // No local library: nothing to start from (the seed is kept,
            // as in the GUI).
            MixSource::Local if self.scan == ScanState::NoLibrary => return,
            MixSource::Local => seed
                .start_local(mode, &self.library, scanning, &self.player)
                .map(|active| (active, None, Some(self.library.len()))),
            MixSource::Navidrome { .. } => {
                // Without a client, wait: the seed stays due.
                let Some(client) = &self.navidrome else {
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
                self.set_status(NO_SONGS_MESSAGE, now);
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
    /// mix: a local one with the library and the scan state (without a
    /// library it waits), a Navidrome one with its fetches.
    fn decide_autoplay(&mut self) -> AutoplayCheck {
        let scanning = self.scanning();
        let no_library = self.scan == ScanState::NoLibrary;
        let (Some(seed), Some(state)) = (self.autoplay_seed.as_mut(), self.mix.as_mut()) else {
            return AutoplayCheck::Continue;
        };
        if !state.active.is_autoplay() {
            return AutoplayCheck::Continue;
        }
        let MixState {
            active,
            fetches,
            resolved,
            ..
        } = state;
        match fetches {
            Some(fetches) => seed.check(active, AutoplayPools::Navidrome(fetches), &self.player),
            None if no_library => AutoplayCheck::Continue,
            None => {
                // An undecided mix's pools are set from the library by the
                // check: recorded, so the top-up does not set them again.
                let undecided = active.is_undecided();
                let pools = AutoplayPools::Local {
                    library: &self.library,
                    scanning,
                };
                let check = seed.check(active, pools, &self.player);
                if undecided {
                    *resolved = Some(self.library.len());
                }
                check
            }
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
                    .navidrome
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
        self.set_status(text, now);
    }
}

#[cfg(test)]
impl App {
    /// The autoplay seed, if one is kept (tests).
    pub(crate) fn autoplay_seed(&self) -> Option<&AutoplaySeed> {
        self.autoplay_seed.as_ref()
    }
}

#[cfg(test)]
#[path = "autoplay_tests.rs"]
mod tests;
