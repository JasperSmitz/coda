//! The engine's autoplay: arming on album and artist plays only, starting
//! at the last entry by continuing the queue, the fallback (local, and
//! Navidrome through the mix fetch arm against `wiremock`), Off ending it,
//! the session and its restore, and the mode in the snapshot. No window,
//! no mpv.

use super::mix_tests::{
    Arm, has_notice, loads, navidrome_client, navidrome_engine, notices, ok, queue_keys, restored,
    retry_all, sources,
};
use super::settings::SettingsChange;
use super::*;
use crate::bootstrap::RestoredMix;
use crate::browse::dto::LocalContextDto;
use crate::history::SourceKind;
use crate::mixes::{IngredientDto, MixInputDto};
use coda_core::mix::autoplay::{NO_SONGS_MESSAGE, UNREACHABLE_MESSAGE};
use coda_core::mix::{AutoplayMode, MixSource, SessionMix};
use coda_core::playback::EndReason;
use serde_json::json;
use wiremock::ResponseTemplate;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer};

fn song(artist: &str, album: &str, n: usize, genre: &str) -> Track {
    Track::local(
        PathBuf::from(format!("/m/{artist}/{album}/{n}.flac")),
        TrackMetadata {
            title: Some(format!("{album} {n}")),
            artist: Some(artist.into()),
            album: Some(album.into()),
            album_artist: Some(artist.into()),
            track_no: Some(n as u32 + 1),
            duration: Some(Duration::from_secs(200)),
            genres: vec![genre.into()],
            ..Default::default()
        },
    )
}

/// Yes (two Prog Rock albums), Genesis (Prog Rock), Solo (one Folk
/// album), Other (Folk) and Lonely (the only song of its genre).
fn library() -> Vec<Track> {
    let mut tracks = Vec::new();
    for (artist, album, n, genre) in [
        ("Yes", "Close", 3, "Prog Rock"),
        ("Yes", "Fragile", 3, "Prog Rock"),
        ("Genesis", "Foxtrot", 4, "Prog Rock"),
        ("Solo", "Only", 2, "Folk"),
        ("Other", "Tunes", 4, "Folk"),
        ("Lonely", "Alone", 1, "Nowhere"),
    ] {
        tracks.extend((0..n).map(|i| song(artist, album, i, genre)));
    }
    tracks
}

/// A started engine with the library scanned to the end.
fn scanned_engine() -> (Engine, Instant) {
    let now = Instant::now();
    let mut engine = Engine::new(Arc::new(CoverService::new(None)));
    engine.start(sources(None), None, restored(Vec::new(), None), now);
    scan(&mut engine, now);
    (engine, now)
}

fn scan(engine: &mut Engine, now: Instant) -> Vec<PlaybackCommand> {
    let tracks = library();
    let n = tracks.len();
    let mut commands = engine.handle_scan_event(ScanEvent::Batch(tracks), now);
    commands.extend(engine.handle_scan_event(
        ScanEvent::Finished {
            tracks: n,
            skipped: 0,
            errors: 0,
        },
        now,
    ));
    commands
}

fn local_ref(engine: &Engine, track: &Track) -> TrackRef {
    let TrackSource::Local { path } = &track.source else {
        panic!("a local track");
    };
    let id = engine.browse().read_library(|view| {
        let view = view.unwrap();
        let id = view.library.track_id_by_path(path).expect("scanned");
        browse::local_id(view.generation, id.0)
    });
    TrackRef {
        source: SourceDto::Local { id: Some(id) },
        title: None,
        artist: None,
        album: None,
        album_artist: None,
        track_no: None,
        disc_no: None,
        duration_ms: None,
        album_id: None,
        artist_id: None,
        genres: Vec::new(),
    }
}

fn album_tracks(artist: &str, album: &str) -> Vec<Track> {
    library()
        .into_iter()
        .filter(|t| t.artist.as_deref() == Some(artist) && t.album.as_deref() == Some(album))
        .collect()
}

fn named(source: SourceKind, id: &str, name: &str) -> NamedContextDto {
    NamedContextDto {
        source,
        id: id.into(),
        name: Some(name.into()),
        subtitle: None,
        cover_url: None,
    }
}

fn play_tracks(tracks: Vec<TrackRef>, context: Option<PlayContextDto>) -> Intent {
    Intent::PlayTracks {
        tracks,
        start: None,
        shuffle: false,
        context,
        seek_ms: None,
        seek_track: None,
    }
}

/// Plays local album `album` of `artist` from its first track.
fn play_album(engine: &mut Engine, artist: &str, album: &str, now: Instant) {
    let refs = album_tracks(artist, album)
        .iter()
        .map(|t| local_ref(engine, t))
        .collect();
    let context = PlayContextDto::Album(named(SourceKind::Local, "1:0", album));
    let commands = engine.handle_intent(play_tracks(refs, Some(context)), now);
    assert_eq!(loads(&commands), 1);
}

fn set_autoplay(engine: &mut Engine, mode: AutoplayDto, now: Instant) -> Vec<PlaybackCommand> {
    engine.handle_intent(Intent::SetAutoplay { mode }, now)
}

fn play_key(engine: &mut Engine, key: &str, now: Instant) -> Vec<PlaybackCommand> {
    engine.handle_intent(Intent::PlayEntry { key: key.into() }, now)
}

/// Plays the queue's last entry.
fn play_last(engine: &mut Engine, now: Instant) -> Vec<PlaybackCommand> {
    let last = queue_keys(engine).pop().unwrap();
    play_key(engine, &last, now)
}

fn queue_albums(engine: &mut Engine) -> Vec<String> {
    engine
        .full_snapshot()
        .queue
        .unwrap()
        .into_iter()
        .map(|i| i.track.album.unwrap_or_default())
        .collect()
}

fn local_artist_id(engine: &Engine, name: &str) -> String {
    engine.browse().read_library(|view| {
        let view = view.unwrap();
        let tags = view.library.tags();
        let id = tags.artist_by_name(name).unwrap();
        browse::local_id(view.generation, id.0)
    })
}

fn play_local(context: LocalContextDto) -> Intent {
    Intent::PlayLocal {
        context,
        start: None,
        shuffle: false,
        seek_ms: None,
        seek_track: None,
    }
}

fn seed_artist(engine: &Engine) -> Option<String> {
    engine
        .autoplay_seed()
        .and_then(|s| s.artist_name().map(str::to_owned))
}

#[test]
fn album_and_artist_plays_arm_autoplay_and_nothing_else_does() {
    let (mut engine, now) = scanned_engine();
    assert_eq!(engine.full_snapshot().autoplay, AutoplayDto::Off);
    // An album play arms it even with autoplay off.
    play_album(&mut engine, "Yes", "Close", now);
    assert_eq!(seed_artist(&engine).as_deref(), Some("Yes"));
    assert_eq!(engine.autoplay_seed().unwrap().source(), &MixSource::Local);

    // A playlist play leaves none.
    let refs = album_tracks("Genesis", "Foxtrot")
        .iter()
        .map(|t| local_ref(&engine, t))
        .collect();
    let playlist = PlayContextDto::Playlist(named(SourceKind::Local, "p", "List"));
    engine.handle_intent(play_tracks(refs, Some(playlist)), now);
    assert!(engine.autoplay_seed().is_none());

    // An artist play (shuffled) arms it with that artist.
    let id = local_artist_id(&engine, "Genesis");
    engine.handle_intent(
        Intent::PlayLocal {
            context: LocalContextDto::Artist { id },
            start: Some(1),
            shuffle: true,
            seek_ms: None,
            seek_track: None,
        },
        now,
    );
    assert_eq!(seed_artist(&engine).as_deref(), Some("Genesis"));

    // Shuffle all drops it.
    engine.handle_intent(Intent::ShuffleLibrary, now);
    assert!(engine.autoplay_seed().is_none());

    // A folder and a genre leave none.
    play_album(&mut engine, "Yes", "Close", now);
    engine.handle_intent(
        play_local(LocalContextDto::Folder {
            path: vec!["Solo".into()],
        }),
        now,
    );
    assert!(engine.autoplay_seed().is_none());
    play_album(&mut engine, "Yes", "Close", now);
    let genre = engine.browse().read_library(|view| {
        let view = view.unwrap();
        browse::local_id(view.generation, view.library.tags().genres()[0].0)
    });
    engine.handle_intent(play_local(LocalContextDto::Genre { id: genre }), now);
    assert!(engine.autoplay_seed().is_none());

    // A mix drops it.
    play_album(&mut engine, "Yes", "Close", now);
    engine.handle_intent(
        Intent::PlayQuickMix {
            mix: MixInputDto {
                name: "Folk".into(),
                source: SourceKind::Local,
                ingredients: vec![IngredientDto::Genre {
                    name: "Folk".into(),
                }],
            },
        },
        now,
    );
    assert!(engine.autoplay_seed().is_none());

    // Adding to the queue keeps the seed; clearing it drops it.
    play_album(&mut engine, "Yes", "Close", now);
    let extra = local_ref(&engine, &album_tracks("Solo", "Only")[0]);
    engine.handle_intent(
        Intent::Enqueue {
            tracks: vec![extra],
            next: false,
        },
        now,
    );
    assert!(engine.autoplay_seed().is_some());
    engine.handle_intent(Intent::ClearQueue, now);
    assert!(engine.autoplay_seed().is_none());
}

#[test]
fn artist_autoplay_starts_at_the_last_track_and_continues_the_queue() {
    let (mut engine, now) = scanned_engine();
    let commands = set_autoplay(&mut engine, AutoplayDto::Artist, now);
    assert!(commands.is_empty());
    assert_eq!(engine.full_snapshot().autoplay, AutoplayDto::Artist);
    play_album(&mut engine, "Yes", "Close", now);
    let album = queue_keys(&mut engine);
    // A song queued after the album plays first.
    let extra = local_ref(&engine, &album_tracks("Solo", "Only")[0]);
    engine.handle_intent(
        Intent::Enqueue {
            tracks: vec![extra],
            next: false,
        },
        now,
    );
    play_key(&mut engine, &album[2], now);
    assert!(engine.full_snapshot().mix.is_none());
    assert_eq!(queue_keys(&mut engine).len(), 4);

    // Its last entry: autoplay continues the queue (not replaced), and
    // the next song is announced for gapless playback.
    let commands = play_last(&mut engine, now);
    assert!(
        commands
            .iter()
            .any(|c| matches!(c, PlaybackCommand::SetNext { next: Some(_), .. }))
    );
    let mix = engine.full_snapshot().mix.unwrap();
    assert_eq!(
        (mix.name.as_str(), mix.id, mix.loading, mix.autoplay),
        ("Autoplay: Yes", None, false, true)
    );
    let keys = queue_keys(&mut engine);
    assert_eq!(keys.len(), 4 + 20);
    assert_eq!(keys[..3], album[..]);
    // The same artist, the album that played not first again.
    let albums = queue_albums(&mut engine);
    assert_eq!(albums[4..7], ["Fragile", "Fragile", "Fragile"]);
    assert!(albums[4..].iter().all(|a| a == "Fragile" || a == "Close"));
    assert!(!has_notice(&mut engine, "Playing mix Autoplay: Yes"));

    // The session saves the mode, the seed and the autoplay mix.
    let session = engine.take_final_save().unwrap();
    assert_eq!(session.autoplay, AutoplayMode::Artist);
    assert!(session.autoplay_seed.is_some());
    assert!(matches!(&session.mix, Some(SessionMix::Autoplay(m)) if m.name == "Autoplay: Yes"));

    // It tops up like any mix; replacing the queue ends it and its seed.
    let commands = play_last(&mut engine, now);
    assert_eq!(loads(&commands), 1);
    assert_eq!(queue_keys(&mut engine).len(), 44);
    engine.handle_intent(Intent::ShuffleLibrary, now);
    assert!(engine.full_snapshot().mix.is_none());
    assert!(engine.autoplay_seed().is_none());
}

#[test]
fn autoplay_waits_for_repeat_off_and_reads_the_mode_when_it_starts() {
    let (mut engine, now) = scanned_engine();
    play_album(&mut engine, "Yes", "Close", now);
    // Off: the queue ends as before.
    play_last(&mut engine, now);
    assert!(engine.full_snapshot().mix.is_none());
    assert_eq!(queue_keys(&mut engine).len(), 3);
    // Repeat all wins.
    engine.handle_intent(Intent::CycleRepeat, now);
    set_autoplay(&mut engine, AutoplayDto::Genre, now);
    assert!(engine.full_snapshot().mix.is_none());
    // Repeat one too; then Off: switched on at the last entry, it starts
    // at once, with the mode set then (Genre: all of Prog Rock).
    engine.handle_intent(Intent::CycleRepeat, now);
    engine.handle_intent(Intent::CycleRepeat, now);
    let mix = engine.full_snapshot().mix.unwrap();
    assert_eq!(mix.name, "Autoplay: Prog Rock");
    let albums = queue_albums(&mut engine);
    assert!(
        albums[3..]
            .iter()
            .all(|a| ["Close", "Fragile", "Foxtrot"].contains(&a.as_str()))
    );
    assert!(albums[3..].iter().any(|a| a == "Foxtrot"));
}

#[test]
fn artist_autoplay_falls_back_to_the_genre_then_says_it_found_nothing() {
    let (mut engine, now) = scanned_engine();
    set_autoplay(&mut engine, AutoplayDto::Artist, now);
    // Solo has one album: its genre instead.
    play_album(&mut engine, "Solo", "Only", now);
    play_last(&mut engine, now);
    let mix = engine.full_snapshot().mix.unwrap();
    assert_eq!(mix.name, "Autoplay: Folk");
    let albums = queue_albums(&mut engine);
    assert_eq!(albums[2..6], ["Tunes", "Tunes", "Tunes", "Tunes"]);

    // Lonely's genre has nothing else either: said once, playback stops
    // at the end as before, and the seed is spent.
    play_album(&mut engine, "Lonely", "Alone", now);
    play_last(&mut engine, now);
    assert!(engine.full_snapshot().mix.is_none());
    assert!(has_notice(&mut engine, NO_SONGS_MESSAGE));
    assert!(engine.autoplay_seed().unwrap().is_spent());
    assert_eq!(queue_keys(&mut engine).len(), 1);
    let session = engine.take_final_save().unwrap();
    assert!(session.autoplay_seed.is_some_and(|s| s.is_spent()));
    let notice = engine.full_snapshot().notices;
    let id = notice
        .iter()
        .find(|n| n.text == NO_SONGS_MESSAGE)
        .unwrap()
        .id;
    engine.handle_intent(Intent::DismissNotice { id }, now);
    play_last(&mut engine, now);
    assert!(!has_notice(&mut engine, NO_SONGS_MESSAGE));
}

#[test]
fn switching_autoplay_off_ends_its_mix_and_keeps_the_seed() {
    let (mut engine, now) = scanned_engine();
    set_autoplay(&mut engine, AutoplayDto::Artist, now);
    play_album(&mut engine, "Yes", "Close", now);
    play_last(&mut engine, now);
    assert!(engine.full_snapshot().mix.is_some_and(|m| m.autoplay));
    // Artist → Genre leaves it running.
    set_autoplay(&mut engine, AutoplayDto::Genre, now);
    assert_eq!(engine.full_snapshot().mix.unwrap().name, "Autoplay: Yes");
    // Off ends it; its songs stay, no more top-ups.
    let len = queue_keys(&mut engine).len();
    set_autoplay(&mut engine, AutoplayDto::Off, now);
    assert!(engine.full_snapshot().mix.is_none());
    assert_eq!(engine.full_snapshot().autoplay, AutoplayDto::Off);
    assert_eq!(queue_keys(&mut engine).len(), len);
    play_last(&mut engine, now);
    assert_eq!(queue_keys(&mut engine).len(), len);
    let session = engine.take_final_save().unwrap();
    assert_eq!(session.autoplay, AutoplayMode::Off);
    assert_eq!(session.mix, None);
    assert!(session.autoplay_seed.is_some());
    // On again at the last entry: it continues again.
    set_autoplay(&mut engine, AutoplayDto::Artist, now);
    assert_eq!(engine.full_snapshot().mix.unwrap().name, "Autoplay: Yes");
    assert_eq!(queue_keys(&mut engine).len(), len + 20);
}

#[test]
fn a_restored_seed_and_autoplay_mix_go_on_after_the_scan() {
    let (mut first, now) = scanned_engine();
    set_autoplay(&mut first, AutoplayDto::Artist, now);
    play_album(&mut first, "Yes", "Close", now);
    play_last(&mut first, now);
    let session = first.take_final_save().unwrap();
    let Some(SessionMix::Autoplay(mix)) = session.mix.clone() else {
        panic!("{:?}", session.mix);
    };

    // Restart with the mix near the end of the queue, before the scan.
    let restart = |current: usize, mix: Option<RestoredMix>| {
        let mut engine = Engine::new(Arc::new(CoverService::new(None)));
        let mut restored = restored(session.tracks.clone(), Some(current));
        restored.session.autoplay = session.autoplay;
        restored.session.autoplay_seed = session.autoplay_seed.clone();
        engine.start(sources(None), None, restored, now);
        engine.restore_session_mix(mix, now);
        engine
    };
    let len = session.tracks.len();
    let mut engine = restart(len - 1, Some(RestoredMix::Autoplay(mix.clone())));
    let snapshot = engine.full_snapshot();
    assert_eq!(snapshot.autoplay, AutoplayDto::Artist);
    let active = snapshot.mix.unwrap();
    assert_eq!(
        (active.name.as_str(), active.autoplay),
        ("Autoplay: Yes", true)
    );
    assert!(engine.autoplay_seed().is_some());
    assert_eq!(queue_keys(&mut engine).len(), len);
    // The scan brings its songs: it tops up without playing.
    let commands = scan(&mut engine, now);
    assert_eq!(loads(&commands), 0);
    assert_eq!(queue_keys(&mut engine).len(), len + 20);
    let session2 = engine.take_final_save().unwrap();
    assert!(matches!(session2.mix, Some(SessionMix::Autoplay(_))));
    assert!(session2.autoplay_seed.is_some());

    // Only the seed (autoplay was off when it was saved, and switched on
    // since): restarted at the album's last track, autoplay starts once
    // the scan finished, not before.
    let (mut first, now) = scanned_engine();
    play_album(&mut first, "Yes", "Close", now);
    let session = first.take_final_save().unwrap();
    assert_eq!(session.mix, None);
    let mut restored = restored(session.tracks.clone(), Some(2));
    restored.session.autoplay = AutoplayMode::Artist;
    restored.session.autoplay_seed = session.autoplay_seed.clone();
    let mut engine = Engine::new(Arc::new(CoverService::new(None)));
    engine.start(sources(None), None, restored, now);
    engine.restore_session_mix(None, now);
    engine.handle_scan_event(ScanEvent::Batch(library()), now);
    assert!(engine.full_snapshot().mix.is_none(), "waits for the scan");
    let commands = engine.handle_scan_event(
        ScanEvent::Finished {
            tracks: library().len(),
            skipped: 0,
            errors: 0,
        },
        now,
    );
    assert_eq!(loads(&commands), 0, "restoring never plays");
    assert_eq!(engine.full_snapshot().mix.unwrap().name, "Autoplay: Yes");
    assert_eq!(queue_keys(&mut engine).len(), 23);
}

#[test]
fn a_failed_scan_never_spends_a_local_seed() {
    let now = Instant::now();
    let mut engine = Engine::new(Arc::new(CoverService::new(None)));
    engine.start(sources(None), None, restored(Vec::new(), None), now);
    // The scan stops partway: only Lonely's album and Solo's arrived.
    let partial: Vec<Track> = library()
        .into_iter()
        .filter(|t| matches!(t.artist.as_deref(), Some("Lonely" | "Solo")))
        .collect();
    engine.handle_scan_event(ScanEvent::Batch(partial), now);
    engine.scan_closed(now);
    assert_eq!(engine.full_snapshot().scan.state, ScanStateDto::Failed);
    set_autoplay(&mut engine, AutoplayDto::Artist, now);
    // Lonely's album at its (only) last track: no verdict from a partial
    // library, and the seed is kept.
    play_album(&mut engine, "Lonely", "Alone", now);
    assert!(engine.full_snapshot().mix.is_none());
    assert!(!has_notice(&mut engine, NO_SONGS_MESSAGE));
    assert!(!engine.autoplay_seed().unwrap().is_spent());
    // Solo's too: it waits rather than playing from what arrived.
    play_album(&mut engine, "Solo", "Only", now);
    play_last(&mut engine, now);
    assert!(engine.full_snapshot().mix.is_none());
    assert!(!engine.autoplay_seed().unwrap().is_spent());
}

#[test]
fn a_new_music_folder_is_scanned_before_autoplay_decides() {
    // A seed restored at the album's last track, with no library yet.
    let (mut first, now) = scanned_engine();
    play_album(&mut first, "Yes", "Close", now);
    let session = first.take_final_save().unwrap();
    let mut restored = restored(session.tracks.clone(), Some(2));
    restored.session.autoplay = AutoplayMode::Artist;
    restored.session.autoplay_seed = session.autoplay_seed.clone();
    let mut sources = sources(None);
    sources.music_dir = None;
    let mut engine = Engine::new(Arc::new(CoverService::new(None)));
    engine.start(sources, None, restored, now);
    engine.handle_intent(Intent::SetVolume { volume: 40 }, now);
    assert!(
        engine.full_snapshot().mix.is_none(),
        "no library to play from"
    );
    // Choosing a music folder: its library is empty until scanned, which
    // must not count as "no other songs".
    engine
        .apply_settings(SettingsChange::MusicDir(PathBuf::from("/m")), now)
        .unwrap();
    assert!(!has_notice(&mut engine, NO_SONGS_MESSAGE));
    assert!(!engine.autoplay_seed().unwrap().is_spent());
    scan(&mut engine, now);
    assert_eq!(engine.full_snapshot().mix.unwrap().name, "Autoplay: Yes");
}

// ----- Navidrome ---------------------------------------------------------

fn remote_song(id: &str, n: u32) -> TrackRef {
    TrackRef {
        source: SourceDto::Navidrome {
            song_id: id.into(),
            cover_art: None,
        },
        title: Some(format!("Close {n}")),
        artist: Some("Yes".into()),
        album: Some("Close".into()),
        album_artist: Some("Yes".into()),
        track_no: Some(n),
        disc_no: None,
        duration_ms: Some(120_000),
        album_id: Some("al-close".into()),
        artist_id: Some("ar-yes".into()),
        genres: vec!["Prog Rock".into(), "Polka".into()],
    }
}

fn close_refs() -> Vec<TrackRef> {
    (0..3).map(|n| remote_song(&format!("c-{n}"), n)).collect()
}

/// Yes has one album (the one played); Prog Rock has 30 songs, Polka
/// none.
async fn yes_server() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/rest/getArtist"))
        .and(query_param("id", "ar-yes"))
        .respond_with(ok(
            json!({ "artist": { "id": "ar-yes", "name": "Yes", "album": [
                { "id": "al-close", "name": "Close", "artist": "Yes" }
            ]}}),
        ))
        .mount(&server)
        .await;
    let close: Vec<_> = (0..3)
        .map(|n| {
            json!({ "id": format!("c-{n}"), "title": format!("Close {n}"), "album": "Close",
                    "albumId": "al-close", "artist": "Yes", "genre": "Prog Rock" })
        })
        .collect();
    Mock::given(method("GET"))
        .and(path("/rest/getAlbum"))
        .and(query_param("id", "al-close"))
        .respond_with(ok(json!({ "album": { "id": "al-close", "song": close }})))
        .mount(&server)
        .await;
    let prog: Vec<_> = (0..30)
        .map(|n| {
            json!({ "id": format!("p-{n}"), "title": format!("Prog {n}"), "album": "Foxtrot",
                    "albumId": "al-fox", "artist": "Genesis", "genre": "Prog Rock" })
        })
        .collect();
    Mock::given(method("GET"))
        .and(path("/rest/getRandomSongs"))
        .and(query_param("genre", "Prog Rock"))
        .respond_with(ok(json!({ "randomSongs": { "song": prog } })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/rest/getRandomSongs"))
        .and(query_param("genre", "Polka"))
        .respond_with(ok(json!({ "randomSongs": {} })))
        .mount(&server)
        .await;
    server
}

#[tokio::test]
async fn navidrome_album_and_artist_plays_arm_autoplay_and_playlists_do_not() {
    let server = yes_server().await;
    let client = navidrome_client(&server, "listener");
    let server_id = navidrome::server_id(&client);
    let mut engine = navidrome_engine(client);
    let now = Instant::now();
    let album = PlayContextDto::Album(named(SourceKind::Navidrome, "al-close", "Close"));
    engine.handle_intent(play_tracks(close_refs(), Some(album)), now);
    let seed = engine.autoplay_seed().unwrap();
    assert_eq!(seed.artist_name(), Some("Yes"));
    assert_eq!(
        seed.source(),
        &MixSource::Navidrome {
            server: server_id.clone()
        }
    );
    let playlist = PlayContextDto::Playlist(named(SourceKind::Navidrome, "pl-1", "List"));
    engine.handle_intent(play_tracks(close_refs(), Some(playlist)), now);
    assert!(engine.autoplay_seed().is_none());
    // Shuffle all (random songs, no context) leaves none.
    engine.handle_intent(play_tracks(close_refs(), None), now);
    assert!(engine.autoplay_seed().is_none());
    let artist = PlayContextDto::Artist(named(SourceKind::Navidrome, "ar-yes", "Yes"));
    engine.handle_intent(play_tracks(close_refs(), Some(artist)), now);
    assert_eq!(seed_artist(&engine).as_deref(), Some("Yes"));

    // Without a client autoplay waits; with it back, it starts.
    set_autoplay(&mut engine, AutoplayDto::Artist, now);
    let client = engine.client.take();
    play_last(&mut engine, now);
    assert!(engine.full_snapshot().mix.is_none());
    assert!(!engine.autoplay_seed().unwrap().is_spent());
    engine.client = client;
    engine.handle_intent(Intent::SetVolume { volume: 50 }, now);
    let mix = engine.full_snapshot().mix.unwrap();
    assert_eq!((mix.name.as_str(), mix.autoplay), ("Autoplay: Yes", true));
}

#[tokio::test]
async fn navidrome_artist_autoplay_falls_back_through_the_fetch_arm() {
    let server = yes_server().await;
    let mut engine = navidrome_engine(navidrome_client(&server, "listener"));
    let mut arm = Arm::new();
    let now = Instant::now();
    set_autoplay(&mut engine, AutoplayDto::Artist, now);
    let album = PlayContextDto::Album(named(SourceKind::Navidrome, "al-close", "Close"));
    engine.handle_intent(play_tracks(close_refs(), Some(album)), now);
    play_last(&mut engine, now);
    assert_eq!(engine.full_snapshot().mix.unwrap().name, "Autoplay: Yes");
    assert_eq!(queue_keys(&mut engine).len(), 3, "nothing yet");
    // The artist's songs are the album that played: the genres instead.
    arm.drive(&mut engine);
    arm.next(&mut engine).await;
    let name = "Autoplay: Prog Rock + Polka";
    assert_eq!(engine.full_snapshot().mix.unwrap().name, name);
    assert_eq!(queue_keys(&mut engine).len(), 3);
    // Polka finds nothing (not said: autoplay speaks for itself), Prog
    // Rock plays.
    let mut commands = arm.next(&mut engine).await;
    commands.extend(arm.next(&mut engine).await);
    assert!(
        commands
            .iter()
            .any(|c| matches!(c, PlaybackCommand::SetNext { next: Some(_), .. }))
    );
    let queue = engine.full_snapshot().queue.unwrap();
    assert_eq!(queue.len(), 23);
    assert!(
        queue[3..]
            .iter()
            .all(|i| i.track.album.as_deref() == Some("Foxtrot"))
    );
    let texts = notices(&mut engine);
    assert!(
        !texts.iter().any(|t| t.starts_with("No songs for")),
        "{texts:?}"
    );
    assert!(!texts.iter().any(|t| t == UNREACHABLE_MESSAGE), "{texts:?}");
    assert!(matches!(
        engine.take_final_save().unwrap().mix,
        Some(SessionMix::Autoplay(m)) if m.name == name
    ));
}

/// A Navidrome engine that played the Close album (genres as given) to
/// its last track with autoplay `mode`.
fn at_close_end(
    client: Client,
    mode: AutoplayDto,
    genres: &[&str],
) -> (Engine, Vec<PlaybackCommand>) {
    let mut engine = navidrome_engine(client);
    let now = Instant::now();
    set_autoplay(&mut engine, mode, now);
    let refs = close_refs()
        .into_iter()
        .map(|mut r| {
            r.genres = genres.iter().map(|g| g.to_string()).collect();
            r
        })
        .collect();
    let album = PlayContextDto::Album(named(SourceKind::Navidrome, "al-close", "Close"));
    engine.handle_intent(play_tracks(refs, Some(album)), now);
    let commands = play_last(&mut engine, now);
    (engine, commands)
}

#[tokio::test]
async fn an_unreachable_server_ends_navidrome_autoplay_with_its_message() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    let client = navidrome_client(&server, "listener");
    let (mut engine, _) = at_close_end(client, AutoplayDto::Genre, &["Prog Rock"]);
    let mut arm = Arm::new();
    assert_eq!(
        engine.full_snapshot().mix.unwrap().name,
        "Autoplay: Prog Rock"
    );
    arm.drive(&mut engine);
    arm.next(&mut engine).await;
    // Still waiting while retries are left; then it gives up.
    assert!(engine.full_snapshot().mix.is_some());
    assert!(!has_notice(&mut engine, UNREACHABLE_MESSAGE));
    retry_all(&mut engine, &mut arm).await;
    assert!(engine.full_snapshot().mix.is_none());
    assert!(has_notice(&mut engine, UNREACHABLE_MESSAGE));
    assert!(engine.autoplay_seed().unwrap().is_spent());
    assert_eq!(queue_keys(&mut engine).len(), 3);
    // Spent only for this run: the session saves the seed as not spent.
    let session = engine.take_final_save().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("session.json");
    session::save(&file, &session).unwrap();
    let reread = session::restore(Some(file)).session;
    assert!(reread.autoplay_seed.is_some_and(|s| !s.is_spent()));
}

#[tokio::test]
async fn a_loading_mix_keeps_autoplay_waiting() {
    let server = yes_server().await;
    let mut engine = navidrome_engine(navidrome_client(&server, "listener"));
    let now = Instant::now();
    let album = PlayContextDto::Album(named(SourceKind::Navidrome, "al-close", "Close"));
    engine.handle_intent(play_tracks(close_refs(), Some(album)), now);
    engine.handle_intent(
        Intent::PlayQuickMix {
            mix: MixInputDto {
                name: "Prog".into(),
                source: SourceKind::Navidrome,
                ingredients: vec![IngredientDto::Genre {
                    name: "Prog Rock".into(),
                }],
            },
        },
        now,
    );
    assert!(engine.pending_mix_tag().is_some());
    set_autoplay(&mut engine, AutoplayDto::Artist, now);
    play_last(&mut engine, now);
    // The quick mix still loads: no autoplay, the seed untouched.
    assert_eq!(engine.playing_mix_name(), None);
    let shown = engine.full_snapshot().mix.unwrap();
    assert_eq!((shown.name.as_str(), shown.loading), ("Prog", true));
    assert!(!engine.autoplay_seed().unwrap().is_spent());
}

#[tokio::test]
async fn a_restored_navidrome_autoplay_mix_fetches_and_tops_up() {
    let server = yes_server().await;
    let client = navidrome_client(&server, "listener");
    let (mut first, _) = at_close_end(client.clone(), AutoplayDto::Genre, &["Prog Rock"]);
    let session = first.take_final_save().unwrap();
    let Some(SessionMix::Autoplay(mix)) = session.mix.clone() else {
        panic!("{:?}", session.mix);
    };
    assert_eq!(mix.name, "Autoplay: Prog Rock");
    // Restart at the album's last track, before its songs had arrived.
    let now = Instant::now();
    let mut restored = restored(session.tracks.clone(), Some(2));
    restored.session.autoplay = session.autoplay;
    restored.session.autoplay_seed = session.autoplay_seed.clone();
    let mut sources = sources(Some(client));
    sources.music_dir = None;
    let mut engine = Engine::new(Arc::new(CoverService::new(None)));
    engine.start(sources, None, restored, now);
    engine.restore_session_mix(Some(RestoredMix::Autoplay(mix)), now);
    assert!(engine.autoplay_seed().is_some());
    let shown = engine.full_snapshot().mix.unwrap();
    assert_eq!(
        (shown.name.as_str(), shown.autoplay),
        ("Autoplay: Prog Rock", true)
    );
    let mut arm = Arm::new();
    arm.drive(&mut engine);
    let commands = arm.next(&mut engine).await;
    assert_eq!(loads(&commands), 0, "restoring never plays");
    let queue = engine.full_snapshot().queue.unwrap();
    assert_eq!(queue.len(), 23);
    assert!(
        queue[3..]
            .iter()
            .all(|i| i.track.album.as_deref() == Some("Foxtrot"))
    );
}

#[tokio::test]
async fn late_navidrome_songs_resume_playback_after_the_end() {
    let server = yes_server().await;
    let client = navidrome_client(&server, "listener");
    let (mut engine, commands) = at_close_end(client, AutoplayDto::Genre, &["Prog Rock"]);
    let now = Instant::now();
    let load = commands
        .iter()
        .find_map(|c| match c {
            PlaybackCommand::Load { load, .. } => Some(*load),
            _ => None,
        })
        .expect("the last track loads");
    engine.handle_playback_event(PlaybackEvent::Started { load }, now);
    engine.handle_playback_event(PlaybackEvent::Position(Duration::from_secs(30)), now);
    engine.handle_playback_event(
        PlaybackEvent::TrackEnded {
            load,
            reason: EndReason::Eof,
        },
        now,
    );
    assert_eq!(engine.full_snapshot().status, StatusDto::Stopped);
    // The songs arrive after the end: playback goes on with the first.
    let mut arm = Arm::new();
    arm.drive(&mut engine);
    let commands = arm.next(&mut engine).await;
    assert_eq!(loads(&commands), 1);
    assert_eq!(queue_keys(&mut engine).len(), 23);
}

#[tokio::test]
async fn another_server_stops_navidrome_autoplay_in_its_own_words() {
    let server = yes_server().await;
    let client = navidrome_client(&server, "listener");
    let (mut engine, _) = at_close_end(client, AutoplayDto::Artist, &["Prog Rock"]);
    assert!(engine.full_snapshot().mix.is_some_and(|m| m.autoplay));
    let other = navidrome_client(&server, "someone-else");
    engine
        .apply_settings(
            SettingsChange::Client {
                client: Some(other),
                scrobble: false,
            },
            Instant::now(),
        )
        .unwrap();
    assert!(engine.full_snapshot().mix.is_none());
    let texts = notices(&mut engine);
    assert!(
        texts.contains(&"Autoplay stopped: another Navidrome server".to_owned()),
        "{texts:?}"
    );
    assert!(
        !texts.iter().any(|t| t.starts_with("This mix")),
        "{texts:?}"
    );
}

#[tokio::test]
async fn reconnecting_starts_a_navidrome_seed_that_waited() {
    let server = yes_server().await;
    let client = navidrome_client(&server, "listener");
    let (mut engine, _) = at_close_end(client.clone(), AutoplayDto::Artist, &["Prog Rock"]);
    let now = Instant::now();
    let change = |client| SettingsChange::Client {
        client,
        scrobble: false,
    };
    engine.apply_settings(change(None), now).unwrap();
    assert!(engine.full_snapshot().mix.is_none(), "no client: it waits");
    engine.apply_settings(change(Some(client)), now).unwrap();
    assert!(
        engine.full_snapshot().mix.is_some_and(|m| m.autoplay),
        "back at once, without another intent"
    );
}
