# Coda — Lessons

Record only verified, recurring lessons that would change how future work is done.

Each entry should state:
- **Context / symptom**
- **Root cause** (grounded in code or test evidence)
- **General rule or safeguard**
- **Where verified** (commit, test, or review)

### mpv detects playlists by content, not extension
- **Context / symptom:** a file named `evil.mp3` containing `#EXTM3U` and two paths made mpv play both, while Coda showed Stopped.
- **Root cause:** mpv expanded the "track" into new playlist entries (`end-file` reason `redirect`) that Coda never mapped. An extension allowlist does not limit what mpv opens.
- **Rule:** launch mpv with `--access-references=no`, treat `redirect` as a playback error, pre-check that targets are regular files, and stop any entry Coda did not request.
- **Where verified:** M1 slice 1 review; `playlist_disguised_as_audio_is_rejected`, `redirect_of_a_mapped_entry_is_an_error`.

### Convert untrusted float seconds with `try_from_secs_f64`
- **Context / symptom:** a `duration` of `1e300` from mpv panicked the playback driver.
- **Root cause:** `Duration::from_secs_f64` panics on overflow, NaN and negative input.
- **Rule:** parse durations from untrusted sources (files, mpv, future server responses) with `Duration::try_from_secs_f64` and treat failure as unknown.
- **Where verified:** M1 slice 1 review; `untrusted_numbers_never_panic`.

### mpv accepts `seek` only after `file-loaded`
- **Context / symptom:** seeks sent just after `start-file` failed with "error running command".
- **Root cause:** the file is not yet open at `start-file`. `file-loaded` carries no entry id, so it must be attributed to the preceding `start-file`.
- **Rule:** treat `file-loaded` as "started" and gate seeks on it.
- **Where verified:** M1 slice 1 review IPC probes on mpv 0.41; `file_loaded_is_attributed_to_the_opening_entry`, `seeks_are_no_ops_until_started`.

### Never await socket writes in the loop that reads replies
- **Context / symptom:** flooding commands without draining events made shutdown time out.
- **Root cause:** mpv stops reading requests while its replies are unread, so a driver blocked in `write_all` never got back to reading.
- **Rule:** give IPC writes their own task (or otherwise never await a write on the read loop), and keep a priority path for shutdown.
- **Where verified:** M1 slice 1 fixes; `shutdown_is_graceful_even_when_nobody_drains_events`.

### Do not let Ratatui's `Terminal` drop on a hung-up tty
- **Context / symptom:** closing the terminal window (SIGHUP) made Coda exit with code 101 (a panic) instead of 0.
- **Root cause:** Ratatui's `Terminal::drop` shows the cursor and `eprintln!`s on failure; on a hung-up tty both writes fail with EIO and `eprintln!` panics.
- **Rule:** release the terminal explicitly with fallible calls (`try_restore`, explicit cursor show), log failures, and never write to stderr with panicking macros on exit paths.
- **Where verified:** M1 slice 2 pty smoke harness (SIGHUP by closing the pty master); `release_terminal` in `src/app.rs`.

### Truncate by the width of the string you actually emit
- **Context / symptom:** a track named with repeated `❤️` (VS16 emoji) crashed the TUI with an arithmetic underflow (debug) or `capacity overflow` (release) when its folder was opened.
- **Root cause:** truncation summed per-`char` display widths, which disagree with whole-string width for emoji sequences; the "fitted" text was wider than its column and the padding subtraction underflowed.
- **Rule:** measure the growing prefix (or grapheme clusters) with string width, use saturating arithmetic in layout code, and test truncation against emoji sequences, combining marks and bidi controls from untrusted metadata.
- **Follow-up rule:** never re-measure a whole growing string per character. That is quadratic, and zero-width characters let a crafted tag make it unbounded (3.9 s per frame from a 100 KB tag). Cap untrusted strings at ingestion, cap again at render time, and find the truncation point by binary search over measured prefixes (3.9 s → 60 µs per call).
- **Where verified:** M1 slice 2 review, pty reproduction; `fit` and `row_line` in `src/ui/render.rs`.

### HTTP redirects leak signed URLs through `Referer`
- **Context / symptom:** Subsonic auth puts a replayable token and salt in the query string of every request.
- **Root cause:** reqwest's default redirect policy copies the previous URL, query included, into the `Referer` header sent to the redirect target. `reqwest::Error`'s `Display` also embeds the full URL.
- **Rule:** for APIs that carry credentials in the query string, disable redirects (and test that a 3xx is not followed), call `.without_url()` on every `reqwest::Error`, and hold signed URLs in a type that redacts in `Debug`/`Display`.
- **Where verified:** M2 slice 1 review; reqwest 0.13.5 `src/redirect.rs` (`make_referer`); `redirects_are_not_followed`.

### Render config errors without the library's full `Display`
- **Context / symptom:** a malformed `password = …` line in `config.toml` would be echoed back in the error.
- **Root cause:** toml's `Display` for parse errors prints the offending source line.
- **Rule:** build user-facing parse errors from the error message plus line/column only, and test with a malformed secret line.
- **Where verified:** M2 slice 1; `unquoted_password_is_not_echoed`.

### Clamp third-party HTTP crates in the log filter
- **Context / symptom:** with `CODA_LOG=debug` the log contained `connecting to <server ip:port>`, despite all of Coda's own messages being redacted.
- **Root cause:** hyper-util emits `tracing` events with peer addresses at debug and hosts at trace. A plain `crate=warn` directive is not enough: EnvFilter prefers more specific user directives (`hyper_util::client::legacy=trace`).
- **Rule:** enforce a separate per-target filter layer (ANDed with the user's filter) that drops sub-warn events from HTTP crates, and test it by driving the real layer with hostile `CODA_LOG` values.
- **Where verified:** M2 slice 2 review; `http_crates_are_clamped_to_warn_whatever_coda_log_says`, pty smoke log.

### Every spawned request must answer exactly once
- **Context / symptom:** a fetch task that panicked or was cancelled left its resource "in flight" forever: the view stayed on Loading and `r` could not recover.
- **Root cause:** the response was only sent on the happy path; a guard created inside the task does not exist if the task is aborted before its first poll.
- **Rule:** create a drop guard that sends an error response *before* spawning, consume it on the normal send, and test cancellation before first poll.
- **Where verified:** M2 slice 2 review; `a_cancelled_fetch_still_answers_with_an_error`.

### Cap untrusted JSON by what it parses into, not by file size
- **Context / symptom:** a 64 MiB state file of small objects took 5.3 GB RSS to load.
- **Root cause:** parsing into `serde_json::Value` first costs ~80× the input for small objects; entries past the item cap were fully built before being dropped.
- **Rule:** deserialize untrusted files/bodies into typed structs, probe the version with a minimal struct, enforce item caps inside a sequence visitor (skip the rest with `IgnoredAny`, never preallocate from `size_hint`), and keep byte caps near realistic sizes.
- **Also per item and per field:** parsing each list item, or each "lenient" field, through a `Value` reintroduces the problem one level down: a single item holding `[{"a":0},…]` (in a known field or under an unknown key) cost 1.57 GB for a 16 MiB `getPlaylist` body. Read items with `next_element_seed` into the typed struct, write lenient fields as visitors that accept only the expected scalar and drain arrays and objects with `IgnoredAny`, and copy strings only up to the length kept. After the fix the same body adds about 0.1 MB over reading it.
- **And per response:** capping each list is not enough when lists nest (`artists.index[].artist[].album[].song[]`): the caps multiply, and an empty `{}` still becomes a struct of about 150 B. 24 MiB of nested `{}` took 1.31 GB (8 MiB: 435 MB). Bound the whole response: parse a per-endpoint reply type that drains every other section, and draw every object built, at every level, from one shared item budget (reset by a guard around each parse). After that, the same bodies add about 19 MB.
- **Where verified:** M3 slice 1 review measurement; `queue_is_capped_and_current_beyond_the_cap_is_dropped` in `src/session.rs`. M5 slice 1 review probe; `hostile_nested_values_are_drained_not_built` in `src/navidrome/api.rs`, `a_single_hostile_entry_at_the_cap_is_drained` and `nested_empty_objects_at_each_cap_parse_in_bounded_time` in `tests/navidrome_client.rs`, `one_budget_bounds_every_nesting_level_and_resets_between_parses` in `src/navidrome/api.rs`.

### "Repeat" needs proof of progress, not just a clean end
- **Context / symptom:** under repeat, a track that ended immediately (8-sample WAV, a stream that closes at once) reloaded as fast as mpv could open it; for Navidrome that is a request storm.
- **Root cause:** EOF was trusted as "played"; and resetting the failure counter on `Started` let instant-EOF files reset it forever.
- **Rule:** count an end as successful only after observed progress (position ≥ 1 s after `Started`); otherwise treat it as a failure for termination and advance. Prove termination with tests for all-failing and all-instant queues under every repeat mode.
- **Where verified:** M3 slice 1 review; `files_that_end_at_once_never_loop_under_repeat`.

### Capture wall-clock timestamps when the event happens
- **Context / symptom:** scrobble submissions carried a play-start time that was too late by the length of any system sleep during the track.
- **Root cause:** the start was stored as an `Instant` and converted to wall-clock time at send time; `Instant` does not advance during system sleep on macOS or Linux.
- **Rule:** timestamps destined for external systems are captured as `SystemTime` at the event and carried as data; use `Instant` only for local durations and timeouts.
- **Where verified:** M3 slice 2 review; `Listen::new(load, song_id, SystemTime)`.

### mpv's `end-file eof` is not "the audio finished"
- **Context / symptom:** two real-mpv tests failed on one Mac only, with "unexpected advance" and missing positions; in M3 the watchdog's assumption that "mpv replies at once" turned out to be false right after EOF.
- **Root cause:** mpv reports `end-file eof` when decoding ends, which can be early by up to the audio output's buffer: about 0.3 s for CD-quality audio on CoreAudio, and about 4 s for 8 kHz mono WAVs that CoreAudio rejects and avfoundation plays instead. On the last playlist entry mpv then blocks its core while that buffer drains, so replies to the next commands are delayed by up to the same amount. The buffered audio still plays out, so tracks are not cut off.
- **Rule:** run timing-sensitive real-mpv tests with `--ao=null`; size reply timeouts to cover an audio-buffer drain; never treat EOF as a wall-clock signal.
- **Where verified:** M3 slice 3 root-cause probes (mpv 0.41, `--msg-level=all=v`); reviewer IPC probes; `pause_volume_and_seek_are_reflected_in_events`, `rapid_loads_end_on_the_last_requested_track`.
- **Note (M6):** the avfoundation case predates `--audio-channels=stereo`. Coda now always outputs stereo, so mono reaches CoreAudio rather than avfoundation (seen via `current-ao`; not checked on Bluetooth). The rule still holds: any output can buffer, and the visualizer measures a 2.5–3 s lead on avfoundation.

### A feature that swaps in a mock security backend is hidden by `--all-features`
- **Context / symptom:** the `mock-secret-store` feature, which exists for PTY smoke runs, replaces the OS keychain with an in-memory store. The standard `clippy --all-features` check then linted only the mock path, and a build with all features said "macOS Keychain" while saving nothing.
- **Rule:** also lint and build without features whenever a feature swaps out a shipping backend, and make a mock build announce itself (store name on screen, a warning in the log).
- **Where verified:** M4 slice 1 review; `src/secret_store.rs`, `docs/ARCHITECTURE.md` verification list.

### Setup and startup must derive a secret's key from the same inputs
- **Context / symptom:** with `CODA_NAVIDROME_USER` set, `coda --setup` pinged and stored the password under the typed account, while startup looked it up under the env-merged account. Startup then failed with "Run `coda --setup`", which repeated the failure.
- **Rule:** when overrides can change the identity a secret is stored under, either have setup use exactly the identity startup will compute, or refuse to save while the override is active. Never verify and store credentials that startup will not read.
- **Where verified:** M4 slice 2 Part A review; `Onboarding` blocked-server state, `keeping_navidrome_under_env_overrides_changes_only_the_folder`.

### Swapping the identity behind async work must also cover events that arrive later
- **Context / symptom:** in the in-app account swap, a track resolved with the old client but not yet started at the swap would have been scrobbled to the new server.
- **Root cause:** the swap cleared the listen that existed at swap time, but mpv's `Started` for that load arrived afterwards and created a new one.
- **Rule:** when swapping the identity behind async work, also invalidate events that arrive after the swap for work issued before it. Do this by recording the last pre-swap id, or by tagging work with a generation (as fetches and pings now are).
- **Where verified:** M4 slice 2 Part B review; `a_load_still_loading_at_the_swap_is_not_scrobbled_to_the_new_server`, `the_old_ping_racing_the_swap_is_ignored`.

### Resolve untrusted paths as lookup keys, not as files
- **Context / symptom:** `.m3u` entries are untrusted text naming files relative to the playlist. Lexical normalisation of `link/../x` disagrees with the file system when `link` is a symlinked folder, and resolving with the file system (`canonicalize`) would follow symlinks out of the music folder and break file symlinks the scanner accepts.
- **Root cause:** `..` is only exact lexically while every folder before it is a real folder; the entry's own names may be symlinks, the walked folder and the canonical root are not.
- **Rule:** resolve without touching the file system. Allow `..` only before the first name of a relative entry, relative to a folder known to contain no symlinks (one the scanner walked below a canonical root); refuse `..` after a name and in absolute entries; map foreign separators (`\`) before applying these rules. Use the result only as a key into the set of paths the scan actually found, never as something to open, so the worst an entry can do is select a scanned track.
- **Where verified:** M5 slice 2 review, including a randomised check of 400k entries; `entries_cannot_climb_out_of_the_root`, `windows_separators_and_drive_letters` in `src/library/m3u.rs`, `a_playlist_entry_through_a_symlinked_folder_is_missing` in `tests/library_scan.rs`.

### A local cancel must not race an in-flight commit of the same state
- **Context / symptom:** pressing Esc while a playlist's new order was being saved said "discarded", but the save still landed on the server; a later `J` started a new draft, which the first save's answer then cleared.
- **Root cause:** the draft (local state) and the save (an async commit of that state) were linked only by the playlist id. Discarding dropped the local copy without cancelling the request, and the answer could not tell its draft from a newer one.
- **Rule:** while a commit of some local state is in flight, refuse a local cancel of that state (say it is being saved), and tie the state to the commit's request id so that only that request's answer may end it.
- **Where verified:** M5 slice 3 review; `esc_during_a_save_is_refused_and_only_that_save_ends_the_draft`, `a_stale_answer_for_another_save_does_not_end_a_new_draft` in `src/app.rs`.

### Check what a list API hides before rewriting the list from it
- **Context / symptom:** removing a song from a Navidrome playlist (a replace of the whole list with the songs shown) would also delete entries the user never saw.
- **Root cause:** Navidrome's `getPlaylist` omits entries whose file is missing and songs in libraries the user cannot access, while the stored playlist keeps them; a replace writes only what was shown. Its `songCount` counts every stored entry.
- **Rule:** before rewriting a server-side list from what the API shows, check for entries the API hides (compare the stored count with the returned entries). If some are hidden, say so and require confirmation, and recheck at write time that no more are hidden than the user confirmed.
- **Where verified:** M5 slice 3 re-review, traced in Navidrome's source (`GetWithTracks`, `refreshCounters`); `removing_from_a_playlist_with_hidden_entries_warns_first`, `saving_an_order_over_hidden_entries_needs_a_second_w` in `src/app.rs`, `more_hidden_entries_than_confirmed_on_the_refetch_is_stale` in `tests/navidrome_edit.rs`.

### mpv's `--ao=pcm` renders as fast as it can
- **Context / symptom:** a bit-identity test meant to compare output with and without the visualizer could not exercise Coda's lazy `af add`: a 60 s file had already played to the end about 10 ms after `playback-restart`.
- **Root cause:** the `pcm` output is not timed by a clock; mpv decodes and writes the whole file as fast as it can, so anything Coda sends "while playing" lands after the end, or while idle.
- **Rule:** use `--ao=pcm` only to compare output bytes, with everything under test in place before the load (here, the graph passed at spawn in a test-only option). Test behaviour that depends on playback time with `--ao=null`, which follows mpv's clock.
- **Where verified:** M6 slice 2 IPC probe on mpv 0.41; `visualizer_graph_leaves_the_audio_bit_identical`, `visualizer_tones_peak_in_their_band_when_they_are_heard`.

### mpv answers `seek` with `success` even when it does not seek
- **Context / symptom:** review of M6 slice 2. The visualizer held its readings from the moment a seek was sent until `playback-restart`. A seek that mpv acknowledges but does not perform (a non-seekable stream, beyond what is cached) brings no `seek` event and no `playback-restart`, so the bars would have frozen for the rest of the track.
- **Root cause:** the reply to `seek` only says the command was accepted. Whether a seek happens is reported by mpv's `seek` event, and its end by `playback-restart`.
- **Rule:** never gate state on an expected `playback-restart` after sending a seek. Arm the gate on mpv's own `seek` event. On send, only invalidate what is already in flight. Give anything that waits for readings a timeout of its own: the bars fall after 300 ms without a reading.
- **Where verified:** M6 slice 2 review follow-up; `only_mpvs_seek_event_holds_readings_back`, `a_seek_mpv_does_not_perform_does_not_freeze_the_readings`, `bars_fall_when_readings_stop`.

### Order a replace against pending appends by key press, not by fetch arrival
- **Context / symptom:** review of M7 slice 1. `a` on album X then Enter on album Y (both uncached): if X's data arrived first, X was appended and then wiped by Y's replace; if Y's arrived first, X survived. `a` X then Enter X queued X twice.
- **Root cause:** the replace and the appends were each applied when their fetch completed, so network timing decided the result.
- **Rule:** when a replace and appends can each complete asynchronously, define their order explicitly. The result must equal the result with everything cached. Drop appends that were requested before the replace; hold appends requested after it until it lands, and release them if it fails or is cancelled.
- **Where verified:** M7 slice 1 review follow-up; `adds_pressed_before_a_play_are_dropped_by_it`, `adds_pressed_after_a_play_wait_for_it_even_when_their_data_comes_first`, `a_then_enter_on_the_same_album_queues_it_once`.

### A request superseded only in bookkeeping still costs a permit and a round trip
- **Context / symptom:** review of M7 slice 2. Each Shuffle all press sent a new `getRandomSongs` request. The browser ignored the older answers, but their tasks kept running and holding permits from the 4-request semaphore, so the press that mattered waited behind them. Holding Enter (key repeat) made it worse.
- **Root cause:** supersede was implemented by moving the `in_flight` id, without aborting or reusing the older request.
- **Rule:** a target that can be re-requested on every key press must either reuse the request already in flight or abort the superseded task. Pin it with a test that N presses leave at most one request outstanding.
- **Where verified:** M7 slice 2 review follow-up; `repeated_shuffle_all_presses_share_the_request_in_flight`.

### An mpv IPC reply does not order commands against events
- **Context / symptom:** the M8 spike read mpv's choice of the next entry from socket order: a `playlist-clear` reply before `end-file` was taken to mean the clear ran first. 50 randomised trials agreed, but the inference does not hold in general.
- **Root cause:** mpv's IPC client thread runs each command synchronously and drains the events queued meanwhile only afterwards (mpv 0.41 `input/ipc-unix.c`, `client_thread`). An event that happened before the command ran can therefore be written after its reply. Only "event, then reply" is conclusive: that command ran after the event.
- **Rule:** never infer the order of mpv's decisions from the order of replies and events. Read the decision from the event that reports it (here the successor's `start-file`), and settle "nothing happened" with a query that is answered after the decision (`idle-active`, atomic with mpv's choice of the next entry in `loadfile.c` when no hooks are registered). Model the reordering in interleaving tests.
- **Where verified:** M8 slice 2 implementation and review (mpv source); `mpv_answering_the_check_first_still_waits_for_the_start`, `the_entry_before_the_newest_append_stays_recognised` in `src/playback/mpv/state.rs`, `every_queue_edit_in_the_switch_window_is_corrected` in `tests/event_ordering.rs`.

### Never drive real terminal windows from an agent; probe terminals only through a pty you own
- **Context / symptom:** M9 cover-art spike. To test image-protocol detection, the spike launched real terminal apps on the owner's desktop: `open -na Ghostty --args -e <probe>` three times (16:36, 16:40, 16:45) and `open -a Terminal <probe>.command` twice. The owner's Claude Code sessions, which run in Ghostty, crashed or became unusable, and had to be restarted. One probe (`detect2.py`) put its window into raw mode and the alternate screen, then never exited. Its Ghostty instance (`-n` starts a second Ghostty application next to the owner's own) stayed alive, and the owner's restarted session ended up inside it. The architect's brief had suggested this method ("e.g. with `open -na Ghostty --args -e <cmd>`").
- **Root cause:**
  - A second app instance of the terminal the owner works in, launched behind their back, plus a probe that changes terminal modes and can hang. The tool shells themselves have no controlling terminal (`ps` shows `??`), so the agent's own commands could not write to the owner's terminals. The damage came from the windows the agent opened.
  - Crossterm opens `/dev/tty` directly: always in `terminal::window_size()`, and in `tty_fd()` whenever stdin is not a terminal (`crossterm-0.29.0/src/terminal/sys/{unix,file_descriptor}.rs`). Any TUI or ratatui-image code run where `/dev/tty` exists but stdin is not a pty would act on the real terminal.
- **Rule:**
  - Agents never launch terminal emulators or other GUI apps (`open -a/-na …`, `osascript`, `.command` files) and never write to `/dev/tty`.
  - Terminal behaviour is probed only under a pty the script owns (`pty.fork`/`openpty`), with stdin, stdout and stderr all on that pty and scripted terminal replies.
  - Every probe that sets raw mode or the alternate screen has a hard overall timeout, restores the mode in `finally`, and exits by itself.
  - Checks that need a real terminal (how an image looks in Ghostty or Alacritty) are handed to the owner as a script they run themselves.
  - If a stray process is left behind, report it; don't kill processes the owner may be working in.
- **Where verified:** M9 spike transcript (commands #35, #67, #69, #127 and the `.command` launches); `ps` after the crash showed the stray Ghostty instance (`ghostty -e … detect2.py`, started 16:40:26) hosting the restarted session on `ttys008`.

### A lone ESC at the end of a read is the Esc key
- **Context / symptom:** review of M9 slice 2. Coda's startup query for the Kitty graphics protocol waits 1 s; a reply after that reaches crossterm's key reader. A filter dropped `Alt-_` … `Alt-\`, but when the reply's `ESC` arrived alone in one read, the app got `Esc`, then `_`, `G`, `i`, `=`, `3`, `1`, `;`, `O`, `K` as keys. A deadline inside DA1 or `CSI 6;…t` leaked the tail (`2` selects Navidrome).
- **Root cause:** crossterm 0.29 (`event/sys/unix/parse.rs`, `parse_event`) reports an `ESC` with no more input available as `KeyCode::Esc`, and the next read's bytes as plain characters. Any key-level filter sees a different key sequence depending on how the terminal's reply was split into reads.
- **Rule:** finish reading a reply that has started rather than filter it afterwards: once any reply byte has arrived, extend the read to a hard cap. A filter for what still arrives late must accept `Esc` + `c` as well as `Alt-c`, match the reply's exact prefix before swallowing (and let other keys through), end on a short quiet period, and also cover a cut-off `CSI` tail. Test with a PTY that splits the reply at the `ESC`, inside DA1, and after detection gave up.
- **Where verified:** M9 slice 2 review probe (`split.py`); `a_late_reply_whose_escape_came_alone_never_reaches_the_keys`, `a_deadline_inside_da1_waits_for_the_rest`, `the_tail_of_da1_after_detection_gave_up_never_reaches_the_keys`, `a_users_alt_underscore_is_not_followed_by_lost_keys` in `tests/cover_terminal.rs`.

### A size helper that clamps to a hard limit misleads a search for the largest fit
- **Context / symptom:** review of M10. On a 300×1000 terminal with 16×34 px cells, the Now playing screen's Kitty cover came out as 297 columns by 279 rows, a squashed picture instead of a square.
- **Root cause:** `ArtPainter::columns` clamps its result to the 297 placeholder diacritics. `largest_fitting` searched for the most rows whose `columns()` fit the width, and the clamped value always fit, so every row count passed.
- **Rule:** when searching for the largest input whose size fits, compare against the unclamped size (`ArtPainter::square_columns`) and apply the hard limit to the bound instead. Test at the limit, not only below it.
- **Where verified:** M10 review probe; `a_cover_at_the_diacritics_limit_stays_square` in `src/ui/now_playing/tests.rs`.

### Compute the same room once, from the same inputs
- **Context / symptom:** review of the M10 layout revision. At 80×14 with a cover, the side-by-side layout left the visualizer out next to the small cover, but the frame still counted the visualizer as drawable, so `SetVisualizer(true)` kept mpv sending readings that nothing drew.
- **Root cause:** whether the visualizer was drawable came from a second, simpler copy of the layout (the stacked layout without a cover), written before the side-by-side layout existed. The copy and the layout that draws disagreed as soon as that layout was added.
- **Rule:** when the same room is computed in two places (here "visualizer drawable" and the layout that draws it), derive both from one function with the same inputs (the same painter and cover decision). A simpler second copy goes wrong as soon as a new layout is added.
- **Where verified:** M10 layout review; `visualizer_room` built on `cover_for` and `screen_layout` in `src/ui/now_playing.rs`, `the_visualizer_is_drawable_only_where_the_layout_draws_it` in `src/ui/now_playing/tests.rs`.

### `pub` everywhere switches off the dead-code lint
- **Context / symptom:** the pre-1.0 review found production-dead items (`Player::quit`, `Covers::enabled`, `LocalBrowser::album_order`, `MpvProcess::socket_dir`, `PlayerCommand::Shutdown`) that rustc had never flagged.
- **Root cause:** in a library crate where everything is `pub`, rustc's dead-code lint is effectively off: a `pub` item might be used by someone else. The items showed up only after making them `pub(crate)` in a scratch copy.
- **Rule:** prefer `pub(crate)` for items that are not API, or run that scratch-copy check periodically before a release.
- **Where verified:** pre-1.0 full-codebase review; the five items above were removed.

### A dev-dependency's features end up in the shipped binary that `cargo test` builds
- **Context / symptom:** after splitting the engine into `coda-core`, `coda-tui` declared `coda-core` as a dev-dependency with `mock-secret-store` so its tests got the in-memory keychain. After any `cargo test`, `target/debug/coda` was a mock-keychain build (`strings target/debug/coda | grep -c 'test store (in memory'` went from 0 to 4); setup "saved" passwords that were gone at the next launch, and a packager running `cargo test --release` before installing `target/release/coda` would ship it. `cargo clippy --workspace --all-targets` also stopped linting the real keychain code.
- **Root cause:** Cargo's resolver unifies a dev-dependency's features with the normal dependency for every target built in that invocation, including the binary built for integration tests, which overwrites the normal one in `target/`. Before the split, the mock was `cfg(test)` inside one crate and never reached the binary.
- **Rule:** never enable a feature that swaps a shipping backend through a dev-dependency. Give the library a separate test-support feature that only adds constructors (`coda-core`'s `test-util`: `SecretStore::mock()`), and after a feature change check the binary `cargo test` leaves behind (`strings`) and the resolved features (`cargo check --message-format=json`).
- **Where verified:** monorepo migration Phase 3 review (F1); `crates/coda-tui/Cargo.toml`, `crates/coda-core/Cargo.toml` (`test-util`), ADR 0006.

### A new Tauri command needs its permission, and only the runtime notices
- **Context / symptom:** twice a new GUI command (`now_playing_lyrics`, then `local_lyrics_search`) was registered in `generate_handler!` and called from the webview, but not declared in `build.rs`'s `AppManifest::commands` or granted (`allow-<command>`) in `capabilities/default.json`. Every invoke would have been rejected ("not allowed") and the feature silently absent; all Rust tests passed, because they call the command's function directly, never through the ACL.
- **Root cause:** the app manifest makes every command opt-in, and the three lists (handler, manifest, capability) are kept by hand in three files. Nothing at build or test time compared them.
- **Rule:** when adding a command, touch all three; `apps/coda-gui/src-tauri/tests/acl.rs` now fails when they disagree (in either direction). Hand runtime-only behaviour (permissions, CSP) to the owner's smoke checks too.
- **Where verified:** lyrics search slice 1 review (finding 1); `tests/acl.rs` fails with either entry removed.

### Tauri's `is_fullscreen` on Linux is the value the app last set
- **Context / symptom:** the GUI's Now Playing leaves full screen only if it entered it, and its toggle shows the window's state. With `getCurrentWindow().isFullscreen()`, a full screen entered with a window-manager key read as "not full screen" on Linux, so the toggle was stale and the "did we enter it" check was wrong.
- **Root cause:** tao's Linux `Window::fullscreen()` returns a `RefCell` that only `set_fullscreen` writes (`tao 0.35.3`, `platform_impl/linux/window.rs`), so a getter call answers with what the app last asked for. tao's GTK `configure-event` does emit `Resized` when the window manager resizes the window, but that resize can arrive before GTK's window state changes, so querying any state on it can still read the old one.
- **Rule:** for the real state read GDK's (`gtk_window().window().state()` contains `FULLSCREEN`, on the main thread) and push its changes from a `window-state-event` handler; do not trust Tauri getters for state the window manager can change, nor a resize as proof the state already changed. On macOS tao tracks it from AppKit's notifications.
- **Where verified:** GUI full-screen Now Playing review (M1); `apps/coda-gui/src-tauri/src/frame.rs`.

### Web Animations on one element and property replace each other
- **Context / symptom:** in the GUI's Now Playing, a track-change slide (`translateX`) and a FLIP glide (`translate` + `scale`) can run on the cover at the same time; the newer animation's transform wiped out the other's, so the cover jumped.
- **Root cause:** by default (`composite: "replace"`) the effect created last wins for a property on an element; transforms of overlapping animations do not combine. `composite: "add"` adds onto the result below, but for `opacity` it sums values, so it cannot fade from 0.
- **Rule:** when two animations can overlap on one element, give the later-starting transform `composite: "add"` (and run its opacity as a separate, replacing animation), or animate separate elements (a wrapper); otherwise cancel one deliberately.
- **Where verified:** GUI Now Playing motion slice review (L2), commit e426368. That code (`hooks/useFlip.ts` and the WAAPI slide) was later replaced by View Transitions; the rule still holds for Web Animations.

### A controlled input whose save round-trips writes the stale value back
- **Context / symptom:** in the GUI's Preferences (2.0 N2), dragging in the native colour picker opened from `<input type="color">` snapped back to the old accent mid-drag, and the page did not follow the drag.
- **Root cause:** the input was controlled with the saved value (`value={prefs.accentColor}`) while its `onChange` only started an async save. After each input event React re-rendered with the unchanged saved value and wrote it back to the element; WebKit pushes an `<input type=color>`'s value to the open native picker, so the picker jumped back. The store also dropped answers while a newer choice waited, so nothing applied until the drag ended.
- **Rule:** an input whose value is saved through a round trip (IPC, network) keeps local or optimistic state: show the latest choice at once, let the element keep its own value while in use, send saves one at a time with the newest waiting value next, and let only the answer to the last choice replace what is shown.
- **Where verified:** N2 review (2026-11-19); fix in `apps/coda-gui/src/state/accent.ts` and `views/PreferencesView.tsx` `AccentSection`; runtime check `apps/coda-gui/scripts/smoke.md` N2-10.

### Check contrast for every text level at the worst point of a layered background
- **Context / symptom:** the GUI's page glow (2.0 N3) was described as keeping body text at ≥4.5:1 over an all-white cover, and that was true. Review found that at the same point secondary text was 2.68:1, faint text 1.71:1 and the house accent 3.04:1 (the cover at 0.6 over the base, then 45% of the tint).
- **Root cause:** only the brightest text level was checked against the composited background. Translucent layers (a cover at some opacity, then a tint wash) make the background's worst point much lighter than any one layer suggests, and the quieter text levels fail first.
- **Rule:** before claiming contrast on a translucent layered background, composite the layers in sRGB as the webview does, at the worst point (an all-white cover, and a bright saturated one such as yellow). Then compute every level drawn there (text, text-2, text-3, the accents) against the result, and write the numbers next to the CSS. Body text alone hides the failures.
- **Where verified:** N3 review; `apps/coda-gui/src/styles/app.css` `.page-glow::after` (now the glow at 0.45 under ≥65% tint: text 10.5, text-2 5.0, text-3 3.2, house accent 5.7 over white).

### A parent's DOM ref is still null in a child's layout effect when both mount together
- **Context / symptom:** in the GUI (2.0 N5a) the page's scroll container (`<main>` in `App`) was handed to the views as a ref through context. After closing Now Playing (which remounts `<main>`), navigating from it, or finishing onboarding, the Artists list drew about four rows, Back lost the scroll position on every page, and the sticky tool row never turned to glass.
- **Root cause:** React attaches a host element's ref after its children's layout effects have run. When `<main>` and the view mount in the same commit, every child `useLayoutEffect` sees `ref.current === null`, bails out, and with unchanged deps (the same ref object) never runs again. The review reproduced it in headless Chromium.
- **Rule:** an element that children measure or subscribe to in effects is shared as state (a callback ref that sets it, and a context value that changes when it appears), or the host element stays mounted at the same place in the tree. An effect that bails out on a missing element must have the element itself in its deps.
- **Where verified:** N5a review (2026-11-19); fix in `apps/coda-gui/src/App.tsx` (`setMain`, `pageScroller`); runtime check `apps/coda-gui/scripts/smoke.md` N5a-5.

### `position: sticky` in a scroller counts from the scroller's padding edge
- **Context / symptom:** the GUI's sticky tool row (2.0 N5a), `top: calc(var(--topbar-h) + 8px)`, stuck about 52px lower than intended, leaving a gap under the top bar; the artists' letter index sat as low and ran under the player. The scroll-padding and the observer that detects "stuck" assumed the intended line.
- **Root cause:** the scroller (`.main.page`) kept the top bar's clearance as `padding-top`. Browsers measure a sticky element's `top` from the scrollport inset by the scroll container's padding (headless Chromium: it stuck at 112px instead of 60px), so the padding is added to every `top`. `scroll-padding` does not do that, so the two disagreed.
- **Rule:** keep a scroll container that has sticky children free of padding on the sticky side; put clearance for floating chrome on an unpositioned inner wrapper (so the scroller stays the offset parent), and keep sticky `top` values and `scroll-padding` in the same coordinates.
- **Where verified:** N5a review, headless Chromium reproduction; fix in `apps/coda-gui/src/styles/app.css` (`.main.page`, `.page-content`); runtime check `apps/coda-gui/scripts/smoke.md` N5a-2, N5a-3.

### Focus a virtualized item after a programmatic scroll only once it is rendered
- **Context / symptom:** in the GUI's Artists Covers grid (2.0 N5b), End, Home and the letter index scrolled the page to a far tile and then focused it, trying at once and again in one `requestAnimationFrame`. Review found the focus fell to `<body>` on long jumps; keyboard users lost their place.
- **Root cause:** the target tile is mounted only by the render that follows the scroll: the scroller's `scroll` event fires in the next frame's rendering steps, the list's listener sets state, and React renders that update in a later task. At the immediate try the tile does not exist, and one animation frame is not guaranteed to come after that render.
- **Rule:** in a virtualized list or grid, focus a target after a programmatic scroll through a pending-focus ref that an effect consumes after every render until the element exists (`apps/coda-gui/src/hooks/usePendingFocus.ts`), never with a fixed number of animation frames.
- **Where verified:** N5b review (finding M1, analysed from React's scheduling; not reproduced in a running window); fix in `ArtistsView.tsx` `ArtistGrid` and `AlbumGrid.tsx`; runtime check `apps/coda-gui/scripts/smoke.md` N5b-3.

### A "finished, so forget it" state is undone by any later hook that snapshots player state
- **Context / symptom:** review of the GUI's Home (2.0 N6). When an album played to the end of the queue, its "where it stopped" was cleared so that Resume would start it over. The next stop writer (just before Play or Clear queue, a mix start, or the exit write) recorded it again as "track N of N at 0:00", so Resume replayed the last track, and Home showed the album as playing.
- **Root cause:** the clear and the writers were separate hooks. At the end of the queue Coda's player keeps `queue.current` on the last entry with no load (`Player::advance` → `clear_load`, so Space replays it). Every writer that recorded "the current entry and position" from player state afterwards saw a valid-looking current entry of the context, and outlived playback.
- **Rule:** a writer that records "where we are" from player state must first check that something is loaded (`Player::current_load`), or check a completion flag set when the context finished. The same check applies to anything that reports the context as playing. Test the whole sequence after the end of the queue: every later hook (clear, play, quit) must leave the forgotten state forgotten.
- **Where verified:** N6 review (finding 1); `record_stop` and `playing_context` in `apps/coda-gui/src-tauri/src/engine/history.rs`; `a_context_played_to_its_end_keeps_no_stop` in `engine/tests.rs`.

### A View Transition's settle wait must end on "settled", and its waits share one deadline
- **Context / symptom:** the GUI's page transitions (2.0 N7) hold the old screen while the update waits for the new page to restore its scroll and for the morph's cover to decode. Review found every page change frozen for the full 250ms, and up to 400ms in all: the wait ended on "the page has content", which an empty or failed page never reaches, and it was followed by a separate decode wait with its own timeout.
- **Root cause:** the signal was tied to the scroll restore's `ready` ("tall enough to restore"), not to the load finishing. The waits ran one after another, each with its own cap, so their caps added up. A frozen screen during the update reads as lag, even when nothing is wrong.
- **Rule:** end a transition's settle wait on "settled" (loaded, empty or failed: a separate flag from "has content"). Wait only when there is something to wait for (a position to restore, a morph target not mounted yet), and race all the waits against one shared deadline.
- **Where verified:** N7 review (finding 1); `apps/coda-gui/src/lib/pageTransition.ts` (`SETTLE_MS`, `pageSettled`), `hooks/useLayout.ts` `useScroll(…, settled)`; runtime check `apps/coda-gui/scripts/smoke.md` N7-1.

### mpv's PipeWire output can hang where the library is installed but no server runs
- **Context / symptom:** the `#[ignore]`d mpv tests (`crates/coda-core/tests/mpv_backend.rs`) failed now and then on GitHub's Ubuntu runners: one random test per run, always "event within timeout: Elapsed" after 5 s, only in tests on mpv's default audio output (never `--ao=null`). It failed more often in the GUI workflow (5 of 6 pushes) than in the TUI one (3 of 24).
- **Root cause:** mpv tries the `pipewire` audio output before `pulse`. The runners have the PipeWire client library (an mpv dependency) but no PipeWire server; CI starts PulseAudio. The probe normally fails within milliseconds and mpv falls back to PulseAudio, but occasionally it hangs while opening (mpv's debug log stops after `ao/pipewire: Library version`), so the next event comes too late. Found with a throwaway probe workflow (mpv `--log-file` through a `PATH` wrapper, 20 rounds × 2 setups; 1 hang in 40).
- **Rule:** in CI, tell mpv which audio output to use instead of letting it probe: the tests' `backend()` honours `CODA_TEST_MPV_AO`, and both workflows set it to `pulse`. For a flaky test that waits on an external process, get that process's own log from a failing run before changing timeouts.
- **Where verified:** probe run 49162740183 (branch `ci/mpv-flake-probe`, deleted), 2026-12-13; `.github/workflows/ci.yml`, `.github/workflows/coda-gui-ci.yml`.
