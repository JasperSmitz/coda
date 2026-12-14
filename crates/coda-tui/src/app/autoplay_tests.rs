//! The TUI's autoplay: arming on album and artist plays (and not on other
//! plays or adds), the start at the last entry, what it waits for, the
//! fallback and "no songs", Off, the session, and a Navidrome autoplay
//! fetched like the loop does against a local `wiremock` server. No
//! terminal, no mpv.

use std::time::Duration;

use super::*;
use coda_core::mix::{Ingredient, Mix, SessionMix, TOP_UP_TRACKS};
use coda_core::model::TrackMetadata;
use coda_core::navidrome::browse::{Content, FetchResponse, Resource};
use coda_core::navidrome::client::parse_base_url;
use coda_core::navidrome::{Album, Artist, Password};
use coda_core::player::RepeatMode;
use serde_json::{Value, json};
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const ROOT: &str = "/music";

fn song(artist: &str, album: &str, n: u32, genre: &str) -> Track {
    Track::local(
        PathBuf::from(format!("{ROOT}/{artist}/{album}/{n}.flac")),
        TrackMetadata {
            title: Some(format!("{album} {n}")),
            artist: Some(artist.into()),
            album: Some(album.into()),
            track_no: Some(n),
            genres: vec![genre.into()],
            ..Default::default()
        },
    )
}

fn album(artist: &str, name: &str, songs: u32, genre: &str) -> Vec<Track> {
    (1..=songs).map(|n| song(artist, name, n, genre)).collect()
}

/// Yes: Fragile (4) and Close to the Edge (3); Genesis: Foxtrot (3); all
/// Prog. Miles: Kind of Blue (2) and Lonely: Alone (2), Jazz. Solo: Only
/// (2), the only Polka.
fn library() -> Vec<Track> {
    [
        album("Yes", "Fragile", 4, "Prog"),
        album("Yes", "Close to the Edge", 3, "Prog"),
        album("Genesis", "Foxtrot", 3, "Prog"),
        album("Miles", "Kind of Blue", 2, "Jazz"),
        album("Lonely", "Alone", 2, "Jazz"),
        album("Solo", "Only", 2, "Polka"),
    ]
    .concat()
}

fn finished(app: &mut App, now: Instant) -> Vec<PlaybackCommand> {
    let tracks = app.library().len();
    app.handle_scan_event(
        ScanEvent::Finished {
            tracks,
            skipped: 0,
            errors: 0,
        },
        now,
    )
}

/// The library scanned and finished.
fn local_app() -> (App, Instant) {
    let now = Instant::now();
    let mut app = App::with_sources(Some(ROOT.into()), None);
    app.handle_scan_event(ScanEvent::Batch(library()), now);
    finished(&mut app, now);
    (app, now)
}

fn press(app: &mut App, actions: &[Action], now: Instant) -> Vec<PlaybackCommand> {
    actions
        .iter()
        .flat_map(|a| app.handle_action(*a, now))
        .collect()
}

fn queue_titles(app: &App) -> Vec<String> {
    app.player()
        .queue()
        .entries()
        .iter()
        .map(|e| e.track.title.clone())
        .collect()
}

fn queue_len(app: &App) -> usize {
    app.player().queue().len()
}

fn status(app: &App, now: Instant) -> String {
    app.status(now).unwrap_or_default().to_owned()
}

/// Opens the local Home's `entry` (from anywhere in the local browser).
fn open_local(app: &mut App, entry: LocalHomeEntry, now: Instant) {
    press(app, &[Action::SelectLocal], now);
    if app.focus() != Focus::Library {
        press(app, &[Action::SwitchFocus], now);
    }
    while app.local_browser().views().count() > 1 {
        press(app, &[Action::Parent], now);
    }
    let at = coda_core::library::browse::HOME_ENTRIES
        .iter()
        .position(|e| *e == entry)
        .unwrap();
    while app.library_selected() > at {
        press(app, &[Action::Up], now);
    }
    while app.library_selected() < at {
        press(app, &[Action::Down], now);
    }
    press(app, &[Action::Open], now);
}

/// Selects the row labelled `label` in the shown local view.
fn select(app: &mut App, label: &str, now: Instant) {
    for _ in 0..100 {
        if app.local_browser().selected_label(app.library()).as_deref() == Some(label) {
            return;
        }
        press(app, &[Action::Down], now);
    }
    panic!("no row {label}");
}

/// Home → Artists → `artist`, its albums shown.
fn open_artist(app: &mut App, artist: &str, now: Instant) {
    open_local(app, LocalHomeEntry::Artists, now);
    select(app, artist, now);
    press(app, &[Action::Open], now);
}

/// Enter on `album` in its artist's view: an album play.
fn play_album(app: &mut App, artist: &str, album: &str, now: Instant) -> Vec<PlaybackCommand> {
    open_artist(app, artist, now);
    select(app, album, now);
    press(app, &[Action::Activate], now)
}

/// Plays the entry `n` in the queue, as Enter in the Queue panel does.
fn play_queue_entry(app: &mut App, n: usize, now: Instant) -> Vec<PlaybackCommand> {
    if app.focus() != Focus::Queue {
        press(app, &[Action::SwitchFocus], now);
    }
    while app.queue_selected() < n {
        press(app, &[Action::Down], now);
    }
    while app.queue_selected() > n {
        press(app, &[Action::Up], now);
    }
    let commands = press(app, &[Action::Activate], now);
    press(app, &[Action::SwitchFocus], now);
    commands
}

fn play_last(app: &mut App, now: Instant) -> Vec<PlaybackCommand> {
    let last = queue_len(app) - 1;
    play_queue_entry(app, last, now)
}

fn set_mode(app: &mut App, mode: AutoplayMode, now: Instant) {
    while app.autoplay() != mode {
        press(app, &[Action::CycleAutoplay], now);
    }
}

#[test]
fn u_cycles_the_mode_and_says_so() {
    let (mut app, now) = local_app();
    assert_eq!(app.autoplay(), AutoplayMode::Off);
    press(&mut app, &[Action::CycleAutoplay], now);
    assert_eq!(app.autoplay(), AutoplayMode::Artist);
    assert_eq!(
        status(&app, now),
        "Autoplay: the same artist after an album or artist"
    );
    press(&mut app, &[Action::CycleAutoplay], now);
    assert_eq!(app.autoplay(), AutoplayMode::Genre);
    assert_eq!(
        status(&app, now),
        "Autoplay: the same genres after an album or artist"
    );
    press(&mut app, &[Action::CycleAutoplay], now);
    assert_eq!(app.autoplay(), AutoplayMode::Off);
    assert_eq!(status(&app, now), "Autoplay off");
    // Saved with the session.
    press(&mut app, &[Action::CycleAutoplay], now);
    assert_eq!(
        app.take_final_save().unwrap().autoplay,
        AutoplayMode::Artist
    );
    // It works on the Now playing screen too, but not in the help.
    press(
        &mut app,
        &[Action::ToggleNowPlaying, Action::CycleAutoplay],
        now,
    );
    assert_eq!(app.autoplay(), AutoplayMode::Genre);
    press(
        &mut app,
        &[Action::ToggleNowPlaying, Action::ToggleHelp],
        now,
    );
    press(&mut app, &[Action::CycleAutoplay], now);
    assert_eq!(app.autoplay(), AutoplayMode::Genre);
}

#[test]
fn the_end_of_an_album_continues_with_the_same_artist() {
    let (mut app, now) = local_app();
    // Armed whatever the mode; switched on mid-album.
    play_album(&mut app, "Yes", "Fragile", now);
    assert!(app.autoplay_seed().is_some());
    set_mode(&mut app, AutoplayMode::Artist, now);
    let album = queue_titles(&app);
    assert_eq!(album.len(), 4);
    // Not before the last track.
    play_queue_entry(&mut app, 2, now);
    assert_eq!(queue_len(&app), 4);
    assert_eq!(app.mix_label(), None);
    // At the last one, the artist's other songs are appended, the queue
    // going on (not replaced), and the next track is announced.
    let commands = play_last(&mut app, now);
    assert_eq!(queue_len(&app), 4 + TOP_UP_TRACKS);
    assert_eq!(queue_titles(&app)[..4], album[..]);
    assert!(
        commands
            .iter()
            .any(|c| matches!(c, PlaybackCommand::SetNext { next: Some(_), .. })),
        "{commands:?}"
    );
    let added = &queue_titles(&app)[4..];
    // The album that just played waits behind the other album's songs.
    let mut first: Vec<&str> = added[..3].iter().map(String::as_str).collect();
    first.sort();
    assert_eq!(
        first,
        [
            "Close to the Edge 1",
            "Close to the Edge 2",
            "Close to the Edge 3"
        ]
    );
    assert!(
        app.player()
            .queue()
            .entries()
            .iter()
            .all(|e| e.track.artist.as_deref() == Some("Yes")),
        "{:?}",
        queue_titles(&app)
    );
    // Its name shows as it is.
    assert_eq!(app.mix_label().as_deref(), Some("Autoplay: Yes"));
    // It tops up like any mix.
    let before = queue_len(&app);
    play_queue_entry(&mut app, before - 3, now);
    assert_eq!(queue_len(&app), before + TOP_UP_TRACKS);
}

#[test]
fn shuffling_an_artist_continues_with_its_genres() {
    let (mut app, now) = local_app();
    set_mode(&mut app, AutoplayMode::Genre, now);
    open_local(&mut app, LocalHomeEntry::Artists, now);
    select(&mut app, "Genesis", now);
    press(&mut app, &[Action::PlayShuffled], now);
    assert!(app.autoplay_seed().is_some());
    assert_eq!(queue_len(&app), 3);
    play_last(&mut app, now);
    assert_eq!(queue_len(&app), 3 + TOP_UP_TRACKS);
    assert_eq!(app.mix_label().as_deref(), Some("Autoplay: Prog"));
    assert!(
        app.player()
            .queue()
            .entries()
            .iter()
            .all(|e| e.track.genres == ["Prog"]),
        "{:?}",
        queue_titles(&app)
    );
}

#[test]
fn a_track_in_an_album_arms_and_other_plays_and_adds_do_not() {
    let (mut app, now) = local_app();
    // Enter on a track of an album's view.
    open_artist(&mut app, "Yes", now);
    select(&mut app, "Fragile", now);
    press(&mut app, &[Action::Open], now);
    press(&mut app, &[Action::Down, Action::Activate], now);
    assert_eq!(queue_len(&app), 4);
    assert!(app.autoplay_seed().is_some());

    // Shuffle all.
    open_local(&mut app, LocalHomeEntry::ShuffleAll, now);
    press(&mut app, &[Action::Activate], now);
    assert_eq!(queue_len(&app), library().len());
    assert!(app.autoplay_seed().is_none());

    // A genre (`s`) and an album opened from it.
    play_album(&mut app, "Yes", "Fragile", now);
    open_local(&mut app, LocalHomeEntry::Genres, now);
    select(&mut app, "Jazz", now);
    press(&mut app, &[Action::PlayShuffled], now);
    assert_eq!(queue_len(&app), 4);
    assert!(app.autoplay_seed().is_none());
    press(&mut app, &[Action::Open], now);
    press(&mut app, &[Action::Activate], now);
    assert!(app.autoplay_seed().is_some(), "an album play");

    // A folder.
    open_local(&mut app, LocalHomeEntry::Folders, now);
    select(&mut app, "Yes", now);
    press(&mut app, &[Action::PlayShuffled], now);
    assert_eq!(queue_len(&app), 7);
    assert!(app.autoplay_seed().is_none());

    // Search results.
    play_album(&mut app, "Yes", "Fragile", now);
    press(&mut app, &[Action::OpenSearch], now);
    for c in "Foxtrot".chars() {
        press(&mut app, &[Action::InputChar(c)], now);
    }
    press(&mut app, &[Action::InputSubmit, Action::Activate], now);
    assert_eq!(queue_len(&app), 3);
    assert!(app.autoplay_seed().is_none());
    press(&mut app, &[Action::Back], now);

    // Adding an album to an empty queue plays it, but leaves no seed.
    press(&mut app, &[Action::SwitchFocus, Action::ClearQueue], now);
    press(&mut app, &[Action::ClearQueue, Action::SwitchFocus], now);
    assert_eq!(queue_len(&app), 0);
    set_mode(&mut app, AutoplayMode::Artist, now);
    open_artist(&mut app, "Yes", now);
    select(&mut app, "Fragile", now);
    press(&mut app, &[Action::Enqueue], now);
    assert_eq!(queue_len(&app), 4);
    assert!(app.autoplay_seed().is_none());
    play_last(&mut app, now);
    assert_eq!(queue_len(&app), 4, "nothing autoplays");
}

#[test]
fn songs_queued_after_the_album_play_first() {
    let (mut app, now) = local_app();
    set_mode(&mut app, AutoplayMode::Artist, now);
    play_album(&mut app, "Yes", "Fragile", now);
    open_artist(&mut app, "Genesis", now);
    press(&mut app, &[Action::Enqueue], now);
    assert_eq!(queue_len(&app), 7);
    assert!(app.autoplay_seed().is_some(), "an add keeps the seed");
    // The album's last track: Foxtrot still follows.
    play_queue_entry(&mut app, 3, now);
    assert_eq!(queue_len(&app), 7);
    // The queue's last entry: autoplay starts.
    play_last(&mut app, now);
    assert_eq!(queue_len(&app), 7 + TOP_UP_TRACKS);
    assert_eq!(app.mix_label().as_deref(), Some("Autoplay: Yes"));
}

#[test]
fn repeat_wins_and_autoplay_starts_once_it_is_off() {
    let (mut app, now) = local_app();
    set_mode(&mut app, AutoplayMode::Artist, now);
    play_album(&mut app, "Yes", "Fragile", now);
    press(&mut app, &[Action::CycleRepeat], now);
    assert_eq!(app.player().repeat(), RepeatMode::All);
    play_last(&mut app, now);
    assert_eq!(queue_len(&app), 4);
    press(&mut app, &[Action::CycleRepeat], now);
    assert_eq!(queue_len(&app), 4, "Repeat one too");
    press(&mut app, &[Action::CycleRepeat], now);
    assert_eq!(app.player().repeat(), RepeatMode::Off);
    assert_eq!(queue_len(&app), 4 + TOP_UP_TRACKS);
}

#[test]
fn a_mix_still_loading_holds_autoplay_back() {
    let client = navidrome::Client::new(
        parse_base_url("https://h.example/nd").unwrap(),
        "u".into(),
        Password::new("p".into()),
    )
    .unwrap();
    let now = Instant::now();
    let mut app = App::with_sources(Some(ROOT.into()), Some(client.clone()));
    app.handle_scan_event(ScanEvent::Batch(library()), now);
    finished(&mut app, now);
    play_album(&mut app, "Yes", "Fragile", now);
    play_last(&mut app, now);
    let mix = Mix::new(
        "Prog",
        MixSource::Navidrome {
            server: navidrome::server_id(&client),
        },
        vec![Ingredient::Genre {
            name: "Prog".into(),
        }],
    )
    .unwrap();
    let commands = app.play_mix(mix, false, now);
    app.dispatch(commands, now);
    assert_eq!(app.pending_mix_name().as_deref(), Some("Prog"));
    set_mode(&mut app, AutoplayMode::Artist, now);
    assert_eq!(queue_len(&app), 4, "the loading mix comes first");
    assert_eq!(app.playing_mix_name(), None);
}

#[test]
fn autoplay_waits_for_the_scan() {
    let now = Instant::now();
    let mut app = App::with_sources(Some(ROOT.into()), None);
    app.handle_scan_event(ScanEvent::Batch(library()), now);
    set_mode(&mut app, AutoplayMode::Artist, now);
    play_album(&mut app, "Yes", "Fragile", now);
    play_last(&mut app, now);
    assert_eq!(queue_len(&app), 4, "still scanning");
    assert!(!app.autoplay_seed().unwrap().is_spent());
    // A failed scan waits too.
    app.scan_closed(now);
    press(&mut app, &[Action::Next], now);
    assert_eq!(queue_len(&app), 4);
    // A finished one starts it.
    let mut app = App::with_sources(Some(ROOT.into()), None);
    app.handle_scan_event(ScanEvent::Batch(library()), now);
    set_mode(&mut app, AutoplayMode::Artist, now);
    play_album(&mut app, "Yes", "Fragile", now);
    play_last(&mut app, now);
    let commands = finished(&mut app, now);
    assert_eq!(queue_len(&app), 4 + TOP_UP_TRACKS);
    assert!(
        commands
            .iter()
            .any(|c| matches!(c, PlaybackCommand::SetNext { next: Some(_), .. })),
        "{commands:?}"
    );
}

#[test]
fn a_one_album_artist_falls_back_to_its_genres() {
    let (mut app, now) = local_app();
    set_mode(&mut app, AutoplayMode::Artist, now);
    play_album(&mut app, "Lonely", "Alone", now);
    play_last(&mut app, now);
    assert_eq!(app.mix_label().as_deref(), Some("Autoplay: Jazz"));
    assert_eq!(queue_len(&app), 2 + TOP_UP_TRACKS);
    let added = &queue_titles(&app)[2..4];
    let mut added: Vec<&str> = added.iter().map(String::as_str).collect();
    added.sort();
    assert_eq!(added, ["Kind of Blue 1", "Kind of Blue 2"]);
}

#[test]
fn nothing_else_to_play_says_so_and_spends_the_seed() {
    let (mut app, now) = local_app();
    set_mode(&mut app, AutoplayMode::Artist, now);
    play_album(&mut app, "Solo", "Only", now);
    play_last(&mut app, now);
    assert_eq!(queue_len(&app), 2);
    assert_eq!(app.mix_label(), None);
    assert_eq!(status(&app, now), NO_SONGS_MESSAGE);
    assert!(app.autoplay_seed().unwrap().is_spent());
    // Not again for this play, also after a restart.
    play_queue_entry(&mut app, 0, now);
    play_last(&mut app, now);
    assert_eq!(app.mix_label(), None);
    let session = app.take_final_save().unwrap();
    assert!(session.autoplay_seed.as_ref().unwrap().is_spent());
}

#[test]
fn switching_off_ends_the_autoplay_mix_but_keeps_its_songs() {
    let (mut app, now) = local_app();
    set_mode(&mut app, AutoplayMode::Artist, now);
    play_album(&mut app, "Yes", "Fragile", now);
    play_last(&mut app, now);
    assert_eq!(app.mix_label().as_deref(), Some("Autoplay: Yes"));
    // Genre leaves it running.
    press(&mut app, &[Action::CycleAutoplay], now);
    assert_eq!(app.mix_label().as_deref(), Some("Autoplay: Yes"));
    // Off ends it.
    press(&mut app, &[Action::CycleAutoplay], now);
    assert_eq!(app.autoplay(), AutoplayMode::Off);
    assert_eq!(app.mix_label(), None);
    assert_eq!(status(&app, now), "Autoplay off");
    let len = queue_len(&app);
    assert_eq!(len, 4 + TOP_UP_TRACKS);
    play_queue_entry(&mut app, len - 2, now);
    assert_eq!(queue_len(&app), len, "no more top-ups");
    assert_eq!(app.take_final_save().unwrap().mix, None);
}

#[test]
fn the_session_saves_and_restores_the_mode_the_seed_and_the_mix() {
    // Mid-album: the seed is saved and autoplays after a restart.
    let (mut app, now) = local_app();
    set_mode(&mut app, AutoplayMode::Artist, now);
    play_album(&mut app, "Yes", "Fragile", now);
    let session = app.take_final_save().unwrap();
    assert_eq!(session.autoplay, AutoplayMode::Artist);
    assert!(session.autoplay_seed.is_some());
    assert_eq!(session.mix, None);
    let mut restored = App::with_sources(Some(ROOT.into()), None);
    restored.restore_session(session, now);
    assert_eq!(restored.autoplay(), AutoplayMode::Artist);
    assert!(restored.autoplay_seed().is_some());
    restored.handle_scan_event(ScanEvent::Batch(library()), now);
    finished(&mut restored, now);
    play_last(&mut restored, now);
    assert_eq!(restored.mix_label().as_deref(), Some("Autoplay: Yes"));

    // With its mix running: saved as an autoplay mix, restored
    // continuing the queue.
    let session = restored.take_final_save().unwrap();
    let Some(SessionMix::Autoplay(mix)) = session.mix.clone() else {
        panic!("{:?}", session.mix);
    };
    assert_eq!(mix.name, "Autoplay: Yes");
    let titles = {
        let entries = &session.tracks;
        entries.iter().map(|t| t.title.clone()).collect::<Vec<_>>()
    };
    let resumed = restore_saved_mix(session.mix.clone(), None);
    assert_eq!(resumed.autoplay, Some(mix));
    let mut again = App::with_sources(Some(ROOT.into()), None);
    again.restore_session(session, now);
    again.restore_mix(resumed.mix, now);
    again.restore_autoplay_mix(resumed.autoplay, now);
    assert_eq!(again.mix_label().as_deref(), Some("Autoplay: Yes"));
    assert!(again.take_final_save().is_none(), "restored, so saved");
    assert_eq!(queue_titles(&again), titles);
    // The scan brings its songs; near the end it tops up.
    again.handle_scan_event(ScanEvent::Batch(library()), now);
    finished(&mut again, now);
    let len = queue_len(&again);
    play_queue_entry(&mut again, len - 2, now);
    assert_eq!(queue_len(&again), len + TOP_UP_TRACKS);
    assert_eq!(queue_titles(&again)[..len], titles[..]);
    assert!(
        again
            .player()
            .queue()
            .entries()
            .iter()
            .all(|e| e.track.artist.as_deref() == Some("Yes"))
    );
}

#[test]
fn a_queue_emptied_with_d_drops_the_seed() {
    // Off while emptying (else the last entry left, once current, would
    // autoplay as it should).
    let (mut app, now) = local_app();
    play_album(&mut app, "Yes", "Fragile", now);
    assert!(app.autoplay_seed().is_some());
    press(&mut app, &[Action::SwitchFocus], now);
    for _ in 0..4 {
        press(&mut app, &[Action::Remove], now);
    }
    assert_eq!(queue_len(&app), 0);
    assert!(app.autoplay_seed().is_none());
    press(&mut app, &[Action::SwitchFocus], now);
    // An album added (`a`) does not continue the old play.
    open_artist(&mut app, "Genesis", now);
    press(&mut app, &[Action::Enqueue], now);
    set_mode(&mut app, AutoplayMode::Artist, now);
    assert_eq!(queue_len(&app), 3);
    play_last(&mut app, now);
    assert_eq!(queue_len(&app), 3);
    assert_eq!(app.mix_label(), None);
    assert!(app.autoplay_seed().is_none());
}

#[test]
fn without_a_local_library_a_local_seed_waits() {
    // Saved where the library was, restored where there is none.
    let (mut app, now) = local_app();
    set_mode(&mut app, AutoplayMode::Artist, now);
    play_album(&mut app, "Yes", "Fragile", now);
    let mid_album = app.take_final_save().unwrap();
    play_last(&mut app, now);
    let with_mix = app.take_final_save().unwrap();
    assert!(matches!(with_mix.mix, Some(SessionMix::Autoplay(_))));

    let mut none = App::with_sources(None, None);
    none.restore_session(mid_album, now);
    play_last(&mut none, now);
    assert_eq!(none.mix_label(), None);
    assert!(!none.autoplay_seed().unwrap().is_spent(), "it waits");
    assert_ne!(status(&none, now), NO_SONGS_MESSAGE);

    // A restored autoplay mix waits too, undecided.
    let mut none = App::with_sources(None, None);
    let resumed = restore_saved_mix(with_mix.mix.clone(), None);
    none.restore_session(with_mix, now);
    none.restore_autoplay_mix(resumed.autoplay, now);
    press(&mut none, &[Action::Next], now);
    assert_eq!(none.mix_label().as_deref(), Some("Autoplay: Yes"));
    assert!(!none.autoplay_seed().unwrap().is_spent());
}

// ----- Navidrome -----------------------------------------------------------

fn ok(body: Value) -> ResponseTemplate {
    let mut response = json!({ "status": "ok", "version": "1.16.1" });
    if let (Some(target), Value::Object(extra)) = (response.as_object_mut(), body) {
        target.extend(extra);
    }
    ResponseTemplate::new(200).set_body_json(json!({ "subsonic-response": response }))
}

fn song_json(prefix: &str, n: usize) -> Vec<Value> {
    (0..n)
        .map(|i| {
            json!({
                "id": format!("{prefix}-{i}"), "title": format!("{prefix} {i}"),
                "album": prefix, "albumId": format!("al-{prefix}"),
                "artist": "Yes", "artistId": "ar-1", "genre": "Prog"
            })
        })
        .collect()
}

/// Yes (`ar-1`) with two albums: `al-y` (the one played) and `al-z`.
async fn yes_server() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/rest/getArtist"))
        .and(query_param("id", "ar-1"))
        .respond_with(ok(
            json!({ "artist": { "id": "ar-1", "name": "Yes", "album": [
                { "id": "al-y", "name": "y", "artist": "Yes" },
                { "id": "al-z", "name": "z", "artist": "Yes" }
            ]}}),
        ))
        .mount(&server)
        .await;
    for prefix in ["y", "z"] {
        Mock::given(method("GET"))
            .and(path("/rest/getAlbum"))
            .and(query_param("id", format!("al-{prefix}")))
            .respond_with(ok(
                json!({ "album": { "id": format!("al-{prefix}"), "song": song_json(prefix, 3) }}),
            ))
            .mount(&server)
            .await;
    }
    server
}

fn server_client(server: &MockServer, user: &str) -> navidrome::Client {
    navidrome::Client::new(
        parse_base_url(&server.uri()).unwrap(),
        user.into(),
        Password::new("s3cret-pass".into()),
    )
    .unwrap()
}

/// The played album's songs as the browser shows them.
fn remote_album() -> Vec<Track> {
    (0..3)
        .map(|i| {
            let mut track = Track::navidrome(
                format!("y-{i}"),
                TrackMetadata {
                    title: Some(format!("y {i}")),
                    artist: Some("Yes".into()),
                    album: Some("y".into()),
                    genres: vec!["Prog".into()],
                    ..TrackMetadata::default()
                },
            );
            track.artist_id = Some("ar-1".into());
            track
        })
        .collect()
}

/// Answers the browser's one outstanding fetch with `content`.
fn answer(app: &mut App, content: Content, now: Instant) {
    let request = app.take_fetch_requests().pop().expect("a fetch request");
    app.handle_fetch_response(
        FetchResponse {
            generation: request.generation,
            id: request.id,
            resource: request.resource,
            result: Ok(content),
        },
        now,
    );
}

/// Navidrome Home → Artists → Yes → Enter on its album `y` (each list
/// answered by hand): an album play.
fn play_remote_album(app: &mut App, now: Instant) {
    let at = browse::HOME_ENTRIES
        .iter()
        .position(|e| *e == browse::HomeEntry::Artists)
        .unwrap();
    for _ in 0..at {
        press(app, &[Action::Down], now);
    }
    press(app, &[Action::Open], now);
    answer(
        app,
        Content::Artists(vec![Artist {
            id: "ar-1".into(),
            name: "Yes".into(),
            album_count: None,
            cover_art: None,
        }]),
        now,
    );
    press(app, &[Action::Open], now);
    answer(
        app,
        Content::Albums(vec![Album {
            id: "al-y".into(),
            name: "y".into(),
            artist: Some("Yes".into()),
            year: None,
            song_count: None,
            duration: None,
            cover_art: None,
            artist_id: Some("ar-1".into()),
            play_count: None,
            genre: None,
        }]),
        now,
    );
    press(app, &[Action::Activate], now);
    let request = app.take_fetch_requests().pop().expect("the album's songs");
    assert_eq!(request.resource, Resource::Album("al-y".into()));
    app.handle_fetch_response(
        FetchResponse {
            generation: request.generation,
            id: request.id,
            resource: request.resource,
            result: Ok(Content::Songs(remote_album())),
        },
        now,
    );
}

/// The loop's mix arm in a test.
struct Arm {
    fetches: Fetches,
    channels: MixChannels,
    fetched_rx: mpsc::UnboundedReceiver<MixFetched>,
}

impl Arm {
    fn new() -> Self {
        let (fetched, fetched_rx) = mpsc::unbounded_channel();
        let (loaded, _) = mpsc::unbounded_channel();
        let (saved, _) = mpsc::unbounded_channel();
        Self {
            fetches: Fetches::new(),
            channels: MixChannels {
                loaded,
                saved,
                fetched,
            },
            fetched_rx,
        }
    }

    fn drive(&self, app: &mut App) {
        drive_mixes(app, &self.fetches, &self.channels, Instant::now());
    }

    async fn next(&mut self, app: &mut App) -> Vec<PlaybackCommand> {
        let (tag, fetched) = tokio::time::timeout(Duration::from_secs(10), self.fetched_rx.recv())
            .await
            .expect("a fetch result")
            .unwrap();
        let commands = app.mix_fetched(tag, fetched, Instant::now());
        self.drive(app);
        commands
    }
}

#[tokio::test]
async fn a_navidrome_album_continues_with_the_artist_through_the_mix_fetches() {
    let server = yes_server().await;
    let client = server_client(&server, "listener");
    let now = Instant::now();
    let mut app = App::with_sources(None, Some(client.clone()));
    let mut arm = Arm::new();
    set_mode(&mut app, AutoplayMode::Artist, now);
    play_remote_album(&mut app, now);
    assert_eq!(queue_titles(&app), ["y 0", "y 1", "y 2"]);
    assert!(app.autoplay_seed().is_some());
    // The last track: autoplay starts and fetches the artist's songs.
    play_last(&mut app, now);
    assert_eq!(app.mix_label().as_deref(), Some("Autoplay: Yes"));
    assert_eq!(queue_len(&app), 3, "nothing before the songs arrive");
    arm.drive(&mut app);
    let mut commands = Vec::new();
    while queue_len(&app) == 3 {
        commands.extend(arm.next(&mut app).await);
    }
    assert_eq!(queue_len(&app), 3 + TOP_UP_TRACKS);
    assert!(
        commands
            .iter()
            .any(|c| matches!(c, PlaybackCommand::SetNext { next: Some(_), .. })),
        "{commands:?}"
    );
    let mut first: Vec<String> = queue_titles(&app)[3..6].to_vec();
    first.sort();
    assert_eq!(first, ["z 0", "z 1", "z 2"], "the other album first");

    // Another account ends it, in autoplay's words.
    app.swap_client(Some(server_client(&server, "someone-else")), false, now);
    assert_eq!(app.mix_label(), None);
    assert_eq!(status(&app, now), mix::AUTOPLAY_OTHER_SERVER);
}

/// Connects `client` through the Settings overlay (from no account), the
/// loop's answers faked: the real path of a reconnect.
fn reconnect(app: &mut App, client: navidrome::Client, now: Instant) {
    app.set_settings_context(settings::Context {
        config_path: Some("/cfg/config.toml".into()),
        music_dir: None,
        music_origin: None,
        file_has_music_dir: false,
        navidrome: settings::Navidrome::NotConfigured,
        env_overrides: Vec::new(),
    });
    press(app, &[Action::OpenSettings], now);
    assert!(app.settings_open());
    app.handle_settings_input(Input::Char('c'), now);
    for text in ["nd.example", "listener", "pw"] {
        for c in text.chars() {
            app.handle_settings_input(Input::Char(c), now);
        }
        app.handle_settings_input(Input::Enter, now);
    }
    let requests = app.take_settings_requests();
    let [settings::Request::Ping { id, .. }] = requests.as_slice() else {
        panic!("expected a ping, got {requests:?}");
    };
    app.handle_settings_response(
        settings::Response::Pinged {
            id: *id,
            result: Ok(()),
        },
        now,
    );
    let requests = app.take_settings_requests();
    let [settings::Request::Save { id, .. }] = requests.as_slice() else {
        panic!("expected a save, got {requests:?}");
    };
    app.handle_settings_response(
        settings::Response::Saved {
            id: *id,
            result: Ok(settings::Saved {
                client,
                scrobble: false,
            }),
        },
        now,
    );
}

#[tokio::test]
async fn a_navidrome_seed_waits_for_a_client() {
    let server = yes_server().await;
    let client = server_client(&server, "listener");
    let now = Instant::now();
    let mut app = App::with_sources(None, Some(client.clone()));
    let mut arm = Arm::new();
    set_mode(&mut app, AutoplayMode::Artist, now);
    play_remote_album(&mut app, now);
    app.swap_client(None, false, now);
    play_last(&mut app, now);
    assert_eq!(app.mix_label(), None, "no client: it waits");
    assert!(!app.autoplay_seed().unwrap().is_spent());
    // The same account again, connected in Settings: it starts at once.
    reconnect(&mut app, client, now);
    assert_eq!(app.mix_label().as_deref(), Some("Autoplay: Yes"));
    arm.drive(&mut app);
    while queue_len(&app) == 3 {
        arm.next(&mut app).await;
    }
    assert_eq!(queue_len(&app), 3 + TOP_UP_TRACKS);
    let session = app.take_final_save().unwrap();
    assert!(matches!(session.mix, Some(SessionMix::Autoplay(_))));
    // Fetches the loop could not send (no client) end it in its words.
    app.mix_fetches_unsent(now);
    assert_eq!(app.mix_label(), None);
    assert_eq!(status(&app, now), mix::AUTOPLAY_NO_SERVER);
}

#[tokio::test]
async fn an_unreachable_server_ends_autoplay_with_its_message() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    let client = server_client(&server, "listener");
    let now = Instant::now();
    let mut app = App::with_sources(None, Some(client));
    let mut arm = Arm::new();
    set_mode(&mut app, AutoplayMode::Artist, now);
    play_remote_album(&mut app, now);
    play_last(&mut app, now);
    assert_eq!(app.mix_label().as_deref(), Some("Autoplay: Yes"));
    arm.drive(&mut app);
    // Every attempt fails; the retries come on the timer.
    for _ in 0..20 {
        if app.mix_label().is_none() {
            break;
        }
        arm.next(&mut app).await;
        if let Some(retry) = app.mix_retry_at() {
            app.mix_retry(retry);
            arm.drive(&mut app);
        }
    }
    assert_eq!(app.mix_label(), None);
    assert_eq!(status(&app, now), UNREACHABLE_MESSAGE);
    assert_eq!(queue_len(&app), 3);
    assert!(app.autoplay_seed().unwrap().is_spent());
    // Spent until a restart only: the session file does not keep it so.
    let session = app.take_final_save().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("session.json");
    coda_core::session::save(&file, &session).unwrap();
    let (read, _) = coda_core::session::load(&file);
    assert!(!read.autoplay_seed.unwrap().is_spent());
}
