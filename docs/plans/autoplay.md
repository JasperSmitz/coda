# Autoplay: brief

- **Status:** approved by the owner 2026-12-13 ("same artist, all genres balanced, skip playlists, and go ahead!"). Branch `autoplay`. Milestone M13. Implemented 2026-12-14 (core 3001139, GUI b77e1c2, TUI and docs in the slice 3 commit); owner smoke checks pending.
- **Owner's words:**
  > Build a "Autoplay" function. This should be a toggle and have two main options: Autoplay (artist) and Autoplay (Genre). The purpose is for giving the option of continuous playback even after the current context finished. I'm not sure how this would work in a playlist, so maybe it should just be left for album/artist play.
- **Why now:** "Endless play and autoplay" has been listed after 1.0 since M7. Mixes (M12) left it out on purpose and built everything it needs.

## Idea
Autoplay is an **automatic quick mix built from what just played**. When an album or artist the user played is about to run out, Coda appends songs from an unsaved mix seeded by it, and from then on that mix is an ordinary active mix (ADR 0008) that keeps topping up. It uses the existing picker, top-up, queue context, session save and Navidrome fetches. There is no new playback logic.

## Decisions (approved)
1. **One setting: `Off` / `Artist` / `Genre`.** It is saved with the session like Repeat (each app keeps its own, in its own session file). The default is `Off`, and with `Off` Coda behaves exactly as it does today.
2. **What arms it:** playing an **album** or an **artist** (all of it, shuffled, or starting at a track in it). Nothing else arms it: playlists, folders, Shuffle all, genre play and shuffle, mixes, the queue's own edits, search results. Adding to the queue (`a`/`A`, "Play next") does not arm it either.
3. **The seed** is recorded at play time *whatever the mode*, so switching Autoplay on in the middle of an album still works. It holds: the source (Local, or the Navidrome server's `server_id`), the artist (an album's album artist, otherwise its track artist; for an artist play, that artist; with the Navidrome artist id when known), every distinct genre of the played tracks (grouped ignoring case, in order of first appearance, at most `MAX_INGREDIENTS`), the played tracks themselves (to avoid repeating them), and the queue context the play made. Once the queue context changes (anything that replaces or clears the queue), the seed is dropped.
4. **When it starts:** the seed still owns the queue, the mode is not `Off`, **Repeat is Off** (Repeat All and Repeat One win; architect's decision after the slice 1 report), no other mix is playing or still loading, the local library is not scanning, and **no entry follows the current one** (the last entry of the queue is current, or playback stopped at the end of the queue). Songs the user queued after the album therefore play first. Local songs are appended at once, so the next track is announced in time for gapless playback. A late Navidrome fetch resumes playback through the existing `stopped_at_end` path. The mode is read at that moment.
5. **The recipe:**
   - *Artist:* one `Ingredient::Artist { name, id }` (**the same artist**, not similar artists).
   - *Genre:* one `Ingredient::Genre` per seed genre, **all of them, balanced** by the picker's turns. Coda knows no genre hierarchy (VISION principle 3).
   - Same source as the seed: a local seed makes a local mix, a Navidrome seed a Navidrome mix on the same server. If a Navidrome seed's server is no longer the current account, autoplay does not start.
   - Named `Autoplay: <artist>` or `Autoplay: <genres>` (the `default_name` style of joining).
6. **No instant repeat:** the seed's played tracks are marked as recent picks in the new picker, so the album or artist that just played does not start over while other songs are available.
7. **Fallback:** if Artist mode finds no song outside the seed's played tracks (a one-album artist, or the whole artist was just played), it uses the seed's genres instead (as Genre mode). If those find nothing either, autoplay does not start and the frontend shows a short message ("Autoplay found no other songs"). Playback stops at the end, as it does today. A Navidrome decision waits until every fetch has used its retries; if some pool never arrived, the message is "Autoplay couldn't reach the server" instead. Either way the seed is then **spent**: autoplay does not try again until a new album or artist play (architect's decisions after the slice 1 review). Genre ingredients whose songs are all among the played tracks are left out (so a genre that exists only on that album does not bring it back).
8. **Once started,** it is an active mix that **continues** the queue instead of replacing it: it adopts the current queue context, and the existing top-up (5 or fewer remaining → 20 more) carries on endlessly. Replacing or clearing the queue ends it, as with any mix. The status bar, Now Playing and the queue show its name the way they show a mix's. It is kept apart from a user's quick mix (session and display know it is autoplay).
9. **Changing the setting:** switching to `Off` ends a running autoplay mix (songs already queued stay; no further top-ups) and does not drop the seed. Switching between `Artist` and `Genre` while an autoplay mix runs leaves it running; the new mode applies to the next seed.
10. **Session:** the mode, the pending seed (so a restart mid-album still autoplays at its end) with its spent state (spent by "no other songs" survives a restart; spent by an unreachable server does not, so a short outage does not end autoplay for that album) and a running autoplay mix (restored and adopting the queue like a quick mix) are saved. Old session files still load. An unusable saved seed or autoplay mix is dropped with a warning, like the mix field.
11. **Order:** core, then the GUI, then the TUI, one slice each, with both frontends building after every slice.

## What exists (verified 2026-12-13)
- `mix::ActiveMix` (`mix/active.rs`): `new`, `start` (replaces the queue), `adopt` (takes the current queue context), `owns_queue`, `has_ended`, `wants_top_up`, `top_up`, `append` (resumes after `Player::stopped_at_end`), `session` → `SessionMix::{Saved, Quick}`.
- `mix::Picker` (`mix/picker.rs`): `from_pools`, `new` + `set_pool` (Navidrome pools as they arrive), `next`, a recent-picks window. **There is no way to pre-mark songs as recent yet.**
- `mix::local::{pool, picker}`: an ingredient resolved by name from the `Library`. `mix::navidrome::{MixFetches, Fetch}`: fetches a Navidrome mix's pools (artist: `artist(id)` then each album, with name fallback; genre: `random_songs_in_genre`).
- `Queue::context()` is bumped only by `clear` (also used by `play_context`). `Queue::remaining_after_current()`. `Player::{queue_context, stopped_at_end}`.
- `Track` has `genres`, `album_artist`, and for Navidrome `artist_id`/`album_id`.
- Session (`session.rs`): `Session.mix: Option<SessionMix>`, read leniently. Repeat is saved as `RepeatFile`.
- GUI: the engine knows the context of every play (`engine/history.rs`, `PlayedFrom`/`ContextKind::{Album, Artist, …}`), owns the active mix and its Navidrome fetch arm. TUI: `app/mix.rs` owns the active mix. `LocalBrowser::play_context` returns a `PlayContext { label, tracks, start }` without its kind. The Navidrome browser has its own play paths.

## Slice 1: core (`coda-core`)
- **`mix::autoplay`** (or `autoplay.rs` under `mix`):
  - `AutoplayMode { Off, Artist, Genre }` (serde, a session field defaulting to `Off`).
  - `AutoplaySeed`: built from the played tracks plus the source and the artist (constructors for an album play and an artist play), recording `player.queue_context()`. `owns_queue(&Player)`.
  - The decision function(s) that frontends call after every batch, next to the mix top-up check: given the mode, the seed and the player, says whether to start now and returns the recipe (`Mix` with `MixSource`, name) and what the picker needs (the recent tracks). Local: a helper that also resolves the pools from the `Library`, applies the fallback (decision 7) and returns a ready `ActiveMix`. Navidrome: the frontend resolves with the existing `MixFetches`; core provides the fallback decision once the artist pool has arrived (so frontends stay thin; no frontend reimplements decision 7).
  - `ActiveMix`: a way to make a **continuing** mix (adopts the queue at once, never calls `start`; `start` on it is refused or unnecessary) and to tell an autoplay mix apart (`is_autoplay`). `session()` returns a new `SessionMix::Autoplay(Mix)` for it.
  - `Picker`: mark tracks as recently picked (decision 6), matching how the picker already identifies a song.
- **Session:** `autoplay` (the mode) and `autoplay_seed` fields, optional and backward compatible like `mix`; `SessionMix::Autoplay` read and written leniently.
- **Tests:** arming (album, artist) and the context check (a replace drops the seed); the trigger condition (queued songs after the album delay it; `stopped_at_end`); the mode read at trigger time; Artist recipe; Genre recipe with all genres balanced; no repeat of the played tracks while others exist; the fallback chain and the "nothing found" result; Navidrome seed recipe and the fallback after the artist pool arrives (wiremock or pools set by hand); continuing mix adopts and tops up, and `append` resumes after `stopped_at_end`; Off ends a running autoplay mix; session round trip of mode, seed and autoplay mix; old files without them.
- **Acceptance:** all AGENTS.md checks; both frontends build and behave as before (the mode is `Off` until a frontend sets it).

## Slice 2: GUI
- Engine: build the seed in the album and artist play intents (local and Navidrome), run the autoplay check where the mix top-up runs, resolve Navidrome autoplay through the existing fetch arm, an intent and command to set the mode, the mode in the player state DTO.
- Frontend: an Autoplay button next to Repeat that cycles Off → Artist → Genre (with a tooltip and a visible state per mode), a Settings entry, `Autoplay: …` where the mix name shows (Now Playing, queue).
- Session: the GUI's own session saves mode, seed and autoplay mix.
- Tests: engine tests for arming, start, fallback, Off, restore; `pnpm build`, `pnpm check:colors`; owner checks added to `scripts/smoke.md`.

## Slice 3: TUI
- The local and Navidrome browsers report whether a play is an album or artist play (so the app can build the seed); `app/mix.rs` runs the autoplay check after every action, playback event, fetch result and scan batch.
- One key cycles the mode (chosen from free keys), shown in the status bar (`Autoplay: Artist`) and the help overlay; a running autoplay mix shows as `Autoplay: <name>`.
- Tests: browser and app tests; a pty smoke run with a temporary local library (an album whose end triggers artist autoplay).

## Docs
- ADR 0008 amended: a continuing mix adopts the queue instead of replacing it (autoplay).
- `docs/ARCHITECTURE.md`, `apps/coda-gui/docs/ARCHITECTURE.md`; `docs/USAGE.md`, README, `apps/coda-gui/README.md`; `docs/ROADMAP.md` "M13 — Autoplay"; `apps/coda-gui/docs/PLAN.md`.

## Not in this milestone
- Similar artists (Navidrome `getSimilarSongs2`, which needs Last.fm on the server).
- Autoplay after playlists, folders, Shuffle all or genre plays.
- Picking which of an album's genres to use.
- Combining sources.
