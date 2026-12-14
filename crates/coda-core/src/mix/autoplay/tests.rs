use super::*;
use crate::mix::{SessionMix, StartError, TOP_UP_TRACKS};
use crate::model::TrackMetadata;
use crate::navidrome::client::parse_base_url;
use crate::navidrome::{Client, Password};
use crate::playback::{EndReason, PlaybackEvent};
use crate::player::{PROVEN_PLAYBACK, PlayerCommand, RepeatMode};
use crate::queue::Rng;

fn song(artist: &str, album: &str, n: u32, genres: &[&str]) -> Track {
    Track::local(
        format!("/m/{artist}/{album}/{n:02}.flac").into(),
        TrackMetadata {
            title: Some(format!("{artist} {album} {n}")),
            artist: Some(artist.into()),
            album: Some(album.into()),
            track_no: Some(n),
            genres: genres.iter().map(|g| (*g).to_owned()).collect(),
            ..TrackMetadata::default()
        },
    )
}

fn album_of(artist: &str, album: &str, n: u32, genres: &[&str]) -> Vec<Track> {
    (1..=n).map(|i| song(artist, album, i, genres)).collect()
}

fn library(tracks: &[Track]) -> Library {
    let mut library = Library::new("/m".into());
    library.extend(tracks.iter().cloned());
    library
}

fn remote(id: &str, artist: &str, album: &str, genres: &[&str]) -> Track {
    let mut track = Track::navidrome(
        id.into(),
        TrackMetadata {
            title: Some(id.into()),
            artist: Some(artist.into()),
            album: Some(album.into()),
            genres: genres.iter().map(|g| (*g).to_owned()).collect(),
            ..TrackMetadata::default()
        },
    );
    track.album_id = Some(album.into());
    track.artist_id = Some(format!("ar-{artist}"));
    track
}

fn client(user: &str) -> Client {
    Client::new(
        parse_base_url("http://127.0.0.1:9").unwrap(),
        user.into(),
        Password::new("sesame".into()),
    )
    .unwrap()
}

fn sources(tracks: &[Track]) -> HashSet<TrackSource> {
    tracks.iter().map(|t| t.source.clone()).collect()
}

/// Plays `tracks` as an album play and returns its seed.
fn play_album(player: &mut Player, tracks: &[Track], source: MixSource) -> AutoplaySeed {
    player.play_context(tracks.to_vec(), 0);
    AutoplaySeed::album(source, tracks, player).expect("a seed")
}

/// Skips on to the last entry of the queue.
fn to_last(player: &mut Player) {
    while player.queue().remaining_after_current() > 0 {
        player.play_next();
    }
}

/// The current track starts, plays past the proof of playback and ends
/// at its end.
fn play_to_end(player: &mut Player) {
    let load = player.current_load().expect("loaded");
    player.handle_event(PlaybackEvent::Started { load });
    player.handle_event(PlaybackEvent::Position(PROVEN_PLAYBACK));
    player.handle_event(PlaybackEvent::TrackEnded {
        load,
        reason: EndReason::Eof,
    });
}

fn genre(name: &str) -> Ingredient {
    Ingredient::Genre { name: name.into() }
}

// ----- the seed ----------------------------------------------------------

#[test]
fn an_album_play_arms_a_seed_until_the_queue_is_replaced() {
    let mut tracks = album_of("Yes", "Fragile", 4, &["Prog Rock"]);
    tracks[0].album_artist = Some("Yes".into());
    tracks[1].genres = vec!["prog rock".into(), "Rock".into()];
    tracks[2].genres = vec!["Art Rock".into()];
    let mut player = Player::new();
    let seed = play_album(&mut player, &tracks, MixSource::Local);
    assert_eq!(seed.source(), &MixSource::Local);
    assert_eq!(seed.artist_name(), Some("Yes"));
    assert_eq!(
        seed.genres(),
        [genre("Prog Rock"), genre("Rock"), genre("Art Rock")],
        "distinct ignoring case, in order of first appearance"
    );
    assert_eq!(
        seed.played(),
        tracks.iter().map(|t| t.source.clone()).collect::<Vec<_>>()
    );
    assert!(seed.owns_queue(&player));
    // Adding, skipping and removing keep it.
    player.enqueue(song("Other", "X", 1, &[]));
    player.play_next();
    assert!(seed.owns_queue(&player));
    // A replace drops it, and so does a clear.
    player.play_context(album_of("Genesis", "Foxtrot", 2, &[]), 0);
    assert!(!seed.owns_queue(&player));
    let seed = play_album(&mut player, &tracks, MixSource::Local);
    player.clear_queue();
    assert!(!seed.owns_queue(&player));
}

#[test]
fn a_queue_emptied_entry_by_entry_drops_the_seed() {
    let tracks = album_of("Yes", "Fragile", 2, &["Prog Rock"]);
    let mut player = Player::new();
    let seed = play_album(&mut player, &tracks, MixSource::Local);
    let context = player.queue_context();
    let ids: Vec<_> = player.queue().entries().iter().map(|e| e.id).collect();
    player.remove(ids[0]);
    assert!(seed.owns_queue(&player), "one entry is left");
    player.remove(ids[1]);
    assert_eq!(
        player.queue_context(),
        context,
        "no clear: the same context"
    );
    assert!(!seed.owns_queue(&player));
    assert!(!seed.is_due(AutoplayMode::Artist, None, None, &player));
    // The frontend drops it then (its check runs after every action), so
    // songs added afterwards never continue the old play.
}

#[test]
fn an_albums_artist_is_its_album_artist_else_its_track_artist() {
    let player = Player::new();
    let mut tracks = album_of("Various", "Hits", 2, &[]);
    tracks[1].album_artist = Some("Compilers".into());
    let seed = AutoplaySeed::album(MixSource::Local, &tracks, &player).unwrap();
    assert_eq!(seed.artist_name(), Some("Compilers"));
    let tracks = album_of("Yes", "Fragile", 2, &[]);
    let seed = AutoplaySeed::album(MixSource::Local, &tracks, &player).unwrap();
    assert_eq!(seed.artist_name(), Some("Yes"));
    // Navidrome: the artist id goes with the artist it belongs to.
    let server = MixSource::Navidrome {
        server: server_id(&client("me")),
    };
    let mut tracks = vec![remote("s1", "Yes", "al-1", &[])];
    let seed = AutoplaySeed::album(server.clone(), &tracks, &player).unwrap();
    assert_eq!(
        seed.artist_ingredient(),
        Some(&Ingredient::Artist {
            name: "Yes".into(),
            id: Some("ar-Yes".into())
        })
    );
    tracks[0].album_artist = Some("Various Artists".into());
    let seed = AutoplaySeed::album(server.clone(), &tracks, &player).unwrap();
    assert_eq!(
        seed.artist_ingredient(),
        Some(&Ingredient::Artist {
            name: "Various Artists".into(),
            id: None
        })
    );
    // Tracks of the other source are left out; none left, no seed.
    assert_eq!(
        AutoplaySeed::album(MixSource::Local, &tracks, &player),
        None
    );
    // Nothing to go on: no artist, no genre.
    let bare = Track::local("/m/x.flac".into(), TrackMetadata::default());
    assert_eq!(
        AutoplaySeed::album(MixSource::Local, &[bare], &player),
        None
    );
}

#[test]
fn an_artist_play_arms_a_seed_with_that_artist() {
    let tracks = album_of("Yes", "Fragile", 3, &["Prog Rock"]);
    let mut player = Player::new();
    player.play_context(tracks.clone(), 1);
    let seed =
        AutoplaySeed::artist(MixSource::Local, "Yes", Some("ignored"), &tracks, &player).unwrap();
    assert_eq!(
        seed.artist_ingredient(),
        Some(&Ingredient::Artist {
            name: "Yes".into(),
            id: None
        }),
        "a local seed has no ids"
    );
    assert_eq!(seed.genres(), [genre("Prog Rock")]);
    assert!(seed.owns_queue(&player));
}

// ----- the trigger -------------------------------------------------------

#[test]
fn autoplay_is_due_once_nothing_follows_the_current_entry() {
    let tracks = album_of("Yes", "Fragile", 3, &["Prog Rock"]);
    let mut player = Player::new();
    let mut seed = play_album(&mut player, &tracks, MixSource::Local);
    let artist = AutoplayMode::Artist;
    assert!(!seed.is_due(artist, None, None, &player), "two follow");
    player.play_next();
    assert!(!seed.is_due(artist, None, None, &player), "one follows");
    player.play_next();
    assert!(
        seed.is_due(artist, None, None, &player),
        "the last is current"
    );
    assert!(seed.is_due(AutoplayMode::Genre, None, None, &player));
    assert!(!seed.is_due(AutoplayMode::Off, None, None, &player));
    // Songs queued after the album play first.
    player.enqueue(song("User", "U", 1, &[]));
    assert!(!seed.is_due(artist, None, None, &player));
    player.play_next();
    assert!(seed.is_due(artist, None, None, &player));
    // Playback stopped at the end of the queue: still due.
    play_to_end(&mut player);
    assert!(player.stopped_at_end());
    assert!(seed.is_due(artist, None, None, &player));
    // Not while a mix owns the queue.
    let lib = library(&[tracks.clone(), album_of("Yes", "Close", 5, &[])].concat());
    let active = seed.start_local(artist, &lib, false, &player).unwrap();
    assert!(!seed.is_due(artist, Some(&active), None, &player));
    // Not once the queue was replaced.
    player.play_context(album_of("Genesis", "Foxtrot", 1, &[]), 0);
    assert!(!seed.is_due(artist, None, None, &player));
}

#[test]
fn the_mode_is_read_when_autoplay_starts() {
    let fragile = album_of("Yes", "Fragile", 3, &["Prog Rock"]);
    let lib = library(
        &[
            fragile.clone(),
            album_of("Yes", "Close", 5, &["Prog Rock"]),
            album_of("Genesis", "Foxtrot", 5, &["Prog Rock"]),
        ]
        .concat(),
    );
    let mut player = Player::new();
    let mut seed = play_album(&mut player, &fragile, MixSource::Local);
    to_last(&mut player);
    let artist = seed
        .start_local(AutoplayMode::Artist, &lib, false, &player)
        .unwrap();
    assert_eq!(artist.mix().name, "Autoplay: Yes");
    let genre = seed
        .start_local(AutoplayMode::Genre, &lib, false, &player)
        .unwrap();
    assert_eq!(genre.mix().name, "Autoplay: Prog Rock");
    assert_eq!(
        seed.start_local(AutoplayMode::Off, &lib, false, &player)
            .unwrap_err(),
        AutoplayError::Off
    );
}

// ----- the recipe --------------------------------------------------------

#[test]
fn artist_autoplay_continues_with_the_same_artist_and_no_repeat() {
    let fragile = album_of("Yes", "Fragile", 10, &["Prog Rock"]);
    let close = album_of("Yes", "Close to the Edge", 5, &["Prog Rock"]);
    let others = album_of("Genesis", "Foxtrot", 8, &["Prog Rock"]);
    let lib = library(&[fragile.clone(), close.clone(), others].concat());
    let mut player = Player::new();
    let mut seed = play_album(&mut player, &fragile, MixSource::Local);
    to_last(&mut player);
    let mut active = seed
        .start_local(AutoplayMode::Artist, &lib, false, &player)
        .unwrap();
    assert!(active.is_autoplay());
    assert!(!active.is_saved());
    assert_eq!(
        active.mix().ingredients,
        [Ingredient::Artist {
            name: "Yes".into(),
            id: None
        }]
    );
    assert_eq!(active.mix().source, MixSource::Local);
    assert!(active.owns_queue(&player), "it adopted the queue");
    let current = player.queue().current();
    let appended = active.top_up(&mut player, &mut Rng::from_seed(3));
    assert_eq!(appended.added, TOP_UP_TRACKS);
    assert!(appended.commands.is_empty(), "the last track still plays");
    assert_eq!(player.queue().current(), current, "playback untouched");
    let entries = player.queue().entries();
    assert_eq!(entries.len(), fragile.len() + TOP_UP_TRACKS, "appended");
    let added: Vec<&Track> = entries[fragile.len()..].iter().map(|e| &e.track).collect();
    assert!(added.iter().all(|t| t.artist.as_deref() == Some("Yes")));
    // The album that played waits until every other song played.
    let first: HashSet<TrackSource> = added[..close.len()]
        .iter()
        .map(|t| t.source.clone())
        .collect();
    assert_eq!(first, sources(&close));
}

#[test]
fn genre_autoplay_plays_all_the_seeds_genres_balanced() {
    let mut fragile = album_of("Yes", "Fragile", 4, &["Prog Rock"]);
    fragile[3].genres = vec!["Jazz".into()];
    let prog: Vec<Track> = (0..10)
        .flat_map(|a| album_of(&format!("Prog {a}"), "P", 10, &["Prog Rock"]))
        .collect();
    let jazz = album_of("Miles", "Kind of Blue", 10, &["Jazz"]);
    let lib = library(&[fragile.clone(), prog, jazz].concat());
    let mut player = Player::new();
    let mut seed = play_album(&mut player, &fragile, MixSource::Local);
    to_last(&mut player);
    let mut active = seed
        .start_local(AutoplayMode::Genre, &lib, false, &player)
        .unwrap();
    assert_eq!(
        active.mix().ingredients,
        [genre("Prog Rock"), genre("Jazz")]
    );
    assert_eq!(active.mix().name, "Autoplay: Prog Rock + Jazz");
    let _ = active.top_up(&mut player, &mut Rng::from_seed(9));
    let added = &player.queue().entries()[fragile.len()..];
    let jazz_count = added.iter().filter(|e| e.track.genres == ["Jazz"]).count();
    // Ten jazz songs beside a hundred prog songs: half each, by turns.
    assert_eq!(jazz_count, TOP_UP_TRACKS / 2);
    assert!(
        added
            .iter()
            .all(|e| !sources(&fragile).contains(&e.track.source)),
        "the album that played waits"
    );
}

#[test]
fn artist_autoplay_falls_back_to_the_genres_then_to_nothing() {
    // A one-album artist: the genres play instead.
    let fragile = album_of("Yes", "Fragile", 4, &["Prog Rock"]);
    let foxtrot = album_of("Genesis", "Foxtrot", 4, &["Prog Rock"]);
    let lib = library(&[fragile.clone(), foxtrot.clone()].concat());
    let mut player = Player::new();
    let mut seed = play_album(&mut player, &fragile, MixSource::Local);
    to_last(&mut player);
    let mut active = seed
        .start_local(AutoplayMode::Artist, &lib, false, &player)
        .unwrap();
    assert_eq!(active.mix().ingredients, [genre("Prog Rock")]);
    let _ = active.top_up(&mut player, &mut Rng::from_seed(1));
    let added: HashSet<TrackSource> = player.queue().entries()[fragile.len()..][..foxtrot.len()]
        .iter()
        .map(|e| e.track.source.clone())
        .collect();
    assert_eq!(added, sources(&foxtrot));
    // The genre holds only the album: nothing found, and the seed is
    // spent (never due again, nothing retried).
    let lib = library(&fragile);
    for mode in [AutoplayMode::Artist, AutoplayMode::Genre] {
        let mut seed = play_album(&mut player, &fragile, MixSource::Local);
        to_last(&mut player);
        assert!(seed.is_due(mode, None, None, &player));
        assert_eq!(
            seed.start_local(mode, &lib, false, &player).unwrap_err(),
            AutoplayError::NoSongs,
            "{mode:?}"
        );
        assert!(seed.is_spent());
        assert!(!seed.is_due(mode, None, None, &player));
        assert_eq!(
            seed.start_local(mode, &lib, false, &player).unwrap_err(),
            AutoplayError::Spent
        );
    }
    assert_eq!(AutoplayError::NoSongs.to_string(), NO_SONGS_MESSAGE);
    // No genres at all: the artist or nothing.
    let bare = album_of("Yes", "Fragile", 4, &[]);
    let lib = library(&[bare.clone(), album_of("Genesis", "Foxtrot", 4, &[])].concat());
    for mode in [AutoplayMode::Artist, AutoplayMode::Genre] {
        let mut seed = play_album(&mut player, &bare, MixSource::Local);
        assert_eq!(
            seed.start_local(mode, &lib, false, &player).unwrap_err(),
            AutoplayError::NoSongs,
            "{mode:?}"
        );
    }
}

#[test]
fn a_seed_starts_only_for_its_own_source() {
    let fragile = album_of("Yes", "Fragile", 2, &["Prog Rock"]);
    let mut player = Player::new();
    let mut local = play_album(&mut player, &fragile, MixSource::Local);
    assert_eq!(
        local
            .start_navidrome(AutoplayMode::Artist, &client("me"), &player)
            .unwrap_err(),
        AutoplayError::OtherSource
    );
    let me = client("me");
    let tracks = vec![remote("s1", "Yes", "al-1", &["Rock"])];
    let source = MixSource::Navidrome {
        server: server_id(&me),
    };
    let remote_seed = play_album(&mut player, &tracks, source);
    let mut seed = remote_seed.clone();
    assert_eq!(
        seed.start_local(AutoplayMode::Artist, &library(&fragile), false, &player)
            .unwrap_err(),
        AutoplayError::OtherSource
    );
    assert!(seed.is_spent());
    let mut seed = remote_seed.clone();
    assert_eq!(
        seed.start_navidrome(AutoplayMode::Artist, &client("someone else"), &player)
            .unwrap_err(),
        AutoplayError::OtherSource,
        "another account"
    );
    assert!(seed.is_spent());
    let mut seed = remote_seed.clone();
    assert!(
        seed.start_navidrome(AutoplayMode::Artist, &me, &player)
            .is_ok()
    );
    assert!(!seed.is_spent());
}

// ----- Navidrome ---------------------------------------------------------

/// A Navidrome album play of `played` by Yes, at its last entry.
fn remote_album(played: &[Track]) -> (Client, Player, AutoplaySeed) {
    let client = client("me");
    let mut player = Player::new();
    let source = MixSource::Navidrome {
        server: server_id(&client),
    };
    let seed = play_album(&mut player, played, source);
    to_last(&mut player);
    (client, player, seed)
}

#[test]
fn navidrome_artist_autoplay_waits_for_the_artist_then_plays_it() {
    let played: Vec<Track> = (0..3)
        .map(|i| remote(&format!("f{i}"), "Yes", "fragile", &["Prog Rock", "Rock"]))
        .collect();
    let (client, mut player, mut seed) = remote_album(&played);
    let mut active = seed
        .start_navidrome(AutoplayMode::Artist, &client, &player)
        .unwrap();
    assert_eq!(
        active.mix().ingredients,
        [Ingredient::Artist {
            name: "Yes".into(),
            id: Some("ar-Yes".into())
        }]
    );
    assert_eq!(
        active.mix().source,
        MixSource::Navidrome {
            server: server_id(&client)
        }
    );
    assert!(active.owns_queue(&player));
    assert_eq!(active.picker().pending(), [0], "to be fetched");
    assert_eq!(active.wants_top_up(&player), None, "nothing to add yet");
    // The artist's songs arrive: the album that played and others.
    let close: Vec<Track> = (0..4)
        .map(|i| remote(&format!("c{i}"), "Yes", "close", &["Prog Rock"]))
        .collect();
    active
        .picker_mut()
        .set_pool(0, [played.clone(), close.clone()].concat());
    assert!(matches!(
        active.autoplay_check(true, &player),
        AutoplayCheck::Continue
    ));
    let _ = active.top_up(&mut player, &mut Rng::from_seed(4));
    let added: HashSet<TrackSource> = player.queue().entries()[played.len()..][..close.len()]
        .iter()
        .map(|e| e.track.source.clone())
        .collect();
    assert_eq!(added, sources(&close), "the album that played waits");
}

#[test]
fn navidrome_artist_autoplay_falls_back_once_the_artist_has_arrived() {
    let played: Vec<Track> = (0..3)
        .map(|i| remote(&format!("f{i}"), "Yes", "fragile", &["Prog Rock", "Rock"]))
        .collect();
    let (client, mut player, mut seed) = remote_album(&played);
    let mut active = seed
        .start_navidrome(AutoplayMode::Artist, &client, &player)
        .unwrap();
    // Not settled yet: nothing decided.
    assert!(matches!(
        active.autoplay_check(false, &player),
        AutoplayCheck::Continue
    ));
    // The artist holds only the album that played.
    active.picker_mut().set_pool(0, played.clone());
    assert_eq!(active.wants_top_up(&player), None, "only played songs");
    assert!(matches!(
        active.autoplay_check(false, &player),
        AutoplayCheck::Continue
    ));
    let AutoplayCheck::Fallback(fallback) = active.autoplay_check(true, &player) else {
        panic!("falls back");
    };
    let mut fallback = *fallback;
    assert!(fallback.is_autoplay());
    assert!(fallback.owns_queue(&player));
    assert_eq!(
        fallback.mix().ingredients,
        [genre("Prog Rock"), genre("Rock")]
    );
    assert_eq!(fallback.mix().name, "Autoplay: Prog Rock + Rock");
    assert_eq!(fallback.picker().pending(), [0, 1]);
    // The genres' songs arrive (one sample with the album in it).
    let other: Vec<Track> = (0..4)
        .map(|i| remote(&format!("g{i}"), "Genesis", "foxtrot", &["Prog Rock"]))
        .collect();
    fallback
        .picker_mut()
        .set_pool(0, [played.clone(), other.clone()].concat());
    assert!(matches!(
        fallback.autoplay_check(false, &player),
        AutoplayCheck::Continue
    ));
    let _ = fallback.top_up(&mut player, &mut Rng::from_seed(2));
    let added: HashSet<TrackSource> = player.queue().entries()[played.len()..][..other.len()]
        .iter()
        .map(|e| e.track.source.clone())
        .collect();
    assert_eq!(added, sources(&other));

    // The genres hold nothing else either: nothing found.
    let (client, player, mut seed) = remote_album(&played);
    let mut active = seed
        .start_navidrome(AutoplayMode::Artist, &client, &player)
        .unwrap();
    active.picker_mut().set_pool(0, played.clone());
    let AutoplayCheck::Fallback(fallback) = active.autoplay_check(true, &player) else {
        panic!("falls back");
    };
    let mut fallback = *fallback;
    fallback.picker_mut().set_pool(0, played.clone());
    fallback.picker_mut().set_pool(1, Vec::new());
    assert!(matches!(
        fallback.autoplay_check(true, &player),
        AutoplayCheck::NoSongs
    ));
    // Genre mode has no fallback.
    let mut genres = seed
        .start_navidrome(AutoplayMode::Genre, &client, &player)
        .unwrap();
    genres.picker_mut().set_pool(0, Vec::new());
    genres.picker_mut().set_pool(1, played.clone());
    assert!(matches!(
        genres.autoplay_check(true, &player),
        AutoplayCheck::NoSongs
    ));
}

#[test]
fn a_late_navidrome_autoplay_resumes_after_the_end_of_the_queue() {
    let played: Vec<Track> = (0..2)
        .map(|i| remote(&format!("f{i}"), "Yes", "fragile", &["Rock"]))
        .collect();
    let (client, mut player, mut seed) = remote_album(&played);
    let mut active = seed
        .start_navidrome(AutoplayMode::Artist, &client, &player)
        .unwrap();
    play_to_end(&mut player);
    assert!(player.stopped_at_end());
    let close: Vec<Track> = (0..3)
        .map(|i| remote(&format!("c{i}"), "Yes", "close", &["Rock"]))
        .collect();
    active.picker_mut().set_pool(0, close);
    let _ = active.autoplay_check(true, &player);
    let appended = active.top_up(&mut player, &mut Rng::from_seed(5));
    assert_eq!(appended.added, TOP_UP_TRACKS);
    let first = &player.queue().entries()[played.len()];
    assert!(matches!(
        appended.commands.as_slice(),
        [PlayerCommand::Load { source, .. }] if *source == first.track.source
    ));
}

// ----- the continuing mix ------------------------------------------------

#[test]
fn a_continuing_mix_adopts_the_queue_and_never_replaces_it() {
    let fragile = album_of("Yes", "Fragile", 3, &["Prog Rock"]);
    let lib = library(&[fragile.clone(), album_of("Yes", "Close", 30, &[])].concat());
    let mut player = Player::new();
    player.restore(fragile.clone(), Some(2), crate::player::RepeatMode::Off, 50);
    let mix = Mix::new(
        "Autoplay: Yes",
        MixSource::Local,
        vec![Ingredient::Artist {
            name: "Yes".into(),
            id: None,
        }],
    )
    .unwrap();
    let mut active = ActiveMix::continuing(mix.clone(), local::picker(&lib, &mix), None, &player);
    assert!(active.is_autoplay());
    assert!(active.owns_queue(&player));
    let mut rng = Rng::from_seed(8);
    assert_eq!(active.start(&mut player, &mut rng), Ok(Vec::new()));
    assert_eq!(player.queue().len(), fragile.len(), "not replaced");
    assert_eq!(active.wants_top_up(&player), Some(TOP_UP_TRACKS));
    assert_eq!(active.top_up(&mut player, &mut rng).added, TOP_UP_TRACKS);
    assert_eq!(active.session(), SessionMix::Autoplay(mix));
    // Replacing the queue ends it, like any mix.
    player.play_context(album_of("Genesis", "Foxtrot", 1, &[]), 0);
    assert!(active.has_ended(&player));
    assert_eq!(active.start(&mut player, &mut rng), Err(StartError::Ended));
}

#[test]
fn switching_autoplay_off_ends_an_autoplay_mix_only() {
    let fragile = album_of("Yes", "Fragile", 3, &["Prog Rock"]);
    let lib = library(&[fragile.clone(), album_of("Yes", "Close", 5, &[])].concat());
    let mut player = Player::new();
    let mut seed = play_album(&mut player, &fragile, MixSource::Local);
    to_last(&mut player);
    let active = seed
        .start_local(AutoplayMode::Artist, &lib, false, &player)
        .unwrap();
    assert!(active.ended_by(AutoplayMode::Off));
    assert!(!active.ended_by(AutoplayMode::Genre));
    assert!(!active.ended_by(AutoplayMode::Artist));
    // The seed stays: switched on again, it is due again.
    assert!(seed.is_due(AutoplayMode::Artist, None, None, &player));
    let mix = Mix::new("Quick", MixSource::Local, vec![genre("Prog Rock")]).unwrap();
    let quick = ActiveMix::new(mix, false, Picker::new(1), &player);
    assert!(!quick.ended_by(AutoplayMode::Off));
}

#[test]
fn the_mode_cycles() {
    assert_eq!(AutoplayMode::default(), AutoplayMode::Off);
    assert_eq!(AutoplayMode::Off.next(), AutoplayMode::Artist);
    assert_eq!(AutoplayMode::Artist.next(), AutoplayMode::Genre);
    assert_eq!(AutoplayMode::Genre.next(), AutoplayMode::Off);
}

#[test]
fn a_seed_is_cleaned_and_capped() {
    let many: Vec<TrackSource> = (0..MAX_SEED_TRACKS + 5)
        .map(|i| TrackSource::Local {
            path: format!("/m/{i}.flac").into(),
        })
        .collect();
    let genres: Vec<Ingredient> = (0..MAX_INGREDIENTS + 5)
        .map(|i| genre(&format!("g{i}")))
        .chain([genre(" "), genre("G0")])
        .collect();
    let seed =
        AutoplaySeed::from_parts(MixSource::Local, None, genres, many.clone(), false).unwrap();
    assert_eq!(seed.played().len(), MAX_SEED_TRACKS);
    assert_eq!(seed.played()[0], many[0], "the first kept");
    assert_eq!(seed.genres().len(), MAX_INGREDIENTS);
    assert!(!seed.owns_queue(&Player::new()), "no context until adopted");
    let bad_server = MixSource::Navidrome {
        server: "https://x".into(),
    };
    assert_eq!(
        AutoplaySeed::from_parts(bad_server, None, vec![genre("Rock")], vec![], false),
        None
    );
    assert_eq!(
        AutoplaySeed::from_parts(MixSource::Local, None, vec![genre(" ")], vec![], false),
        None
    );
}

// ----- review follow-up --------------------------------------------------

#[test]
fn repeat_and_a_pending_mix_keep_autoplay_waiting() {
    let tracks = album_of("Yes", "Fragile", 2, &["Prog Rock"]);
    let mut player = Player::new();
    let seed = play_album(&mut player, &tracks, MixSource::Local);
    to_last(&mut player);
    let artist = AutoplayMode::Artist;
    assert!(seed.is_due(artist, None, None, &player));
    for repeat in [RepeatMode::All, RepeatMode::One] {
        player.set_repeat(repeat);
        assert!(!seed.is_due(artist, None, None, &player), "{repeat:?}");
    }
    player.set_repeat(RepeatMode::Off);
    // A mix still fetching before it replaces the queue blocks it.
    let mix = Mix::new("Prog", MixSource::Local, vec![genre("Prog Rock")]).unwrap();
    let pending = ActiveMix::new(mix, true, Picker::new(1), &player);
    assert!(!seed.is_due(artist, None, Some(&pending), &player));
    assert!(!seed.is_due(artist, Some(&pending), None, &player));
}

#[test]
fn nothing_starts_while_the_library_is_scanning() {
    let fragile = album_of("Yes", "Fragile", 3, &["Prog Rock"]);
    let mut player = Player::new();
    let mut seed = play_album(&mut player, &fragile, MixSource::Local);
    to_last(&mut player);
    // Only the album is scanned so far.
    let partial = library(&fragile);
    assert_eq!(
        seed.start_local(AutoplayMode::Artist, &partial, true, &player)
            .unwrap_err(),
        AutoplayError::Scanning
    );
    assert!(!seed.is_spent());
    assert!(seed.is_due(AutoplayMode::Artist, None, None, &player));
    let full = library(&[fragile.clone(), album_of("Yes", "Close", 4, &[])].concat());
    assert!(
        seed.start_local(AutoplayMode::Artist, &full, false, &player)
            .is_ok()
    );
}

#[test]
fn a_genre_holding_only_the_album_is_left_out() {
    let fragile = album_of("Yes", "Fragile", 3, &["Prog Rock", "Symphonic Prog"]);
    let others = album_of("Genesis", "Foxtrot", 3, &["Prog Rock"]);
    let lib = library(&[fragile.clone(), others.clone()].concat());
    let mut player = Player::new();
    let mut seed = play_album(&mut player, &fragile, MixSource::Local);
    to_last(&mut player);
    let mut active = seed
        .start_local(AutoplayMode::Genre, &lib, false, &player)
        .unwrap();
    assert_eq!(active.mix().ingredients, [genre("Prog Rock")]);
    assert_eq!(active.mix().name, "Autoplay: Prog Rock");
    // The fallback too (a one-album artist).
    let mut seed = play_album(&mut player, &fragile, MixSource::Local);
    to_last(&mut player);
    let mut fallback = seed
        .start_local(AutoplayMode::Artist, &lib, false, &player)
        .unwrap();
    assert_eq!(fallback.mix().ingredients, [genre("Prog Rock")]);
    let mut rng = Rng::from_seed(6);
    for mix in [&mut active, &mut fallback] {
        let _ = mix.top_up(&mut player, &mut rng);
    }
    // Navidrome: a pool that arrives holding only played songs is emptied
    // once another has songs, so the album never comes back.
    let played: Vec<Track> = (0..3)
        .map(|i| remote(&format!("f{i}"), "Yes", "fragile", &["Prog Rock", "Symph"]))
        .collect();
    let (client, mut player, mut seed) = remote_album(&played);
    let mut active = seed
        .start_navidrome(AutoplayMode::Genre, &client, &player)
        .unwrap();
    let other: Vec<Track> = (0..4)
        .map(|i| remote(&format!("g{i}"), "Genesis", "foxtrot", &["Prog Rock"]))
        .collect();
    active.picker_mut().set_pool(0, other);
    active.picker_mut().set_pool(1, played.clone());
    let played_set = sources(&played);
    for _ in 0..5 {
        let _ = active.top_up(&mut player, &mut rng);
        for _ in 0..TOP_UP_TRACKS {
            player.play_next();
        }
    }
    assert!(player.queue().len() > 80);
    assert!(
        player.queue().entries()[played.len()..]
            .iter()
            .all(|e| !played_set.contains(&e.track.source)),
        "the played-only genre never plays"
    );
}

#[test]
fn an_ended_autoplay_mix_keeps_its_answer_and_never_tops_up() {
    let played: Vec<Track> = (0..3)
        .map(|i| remote(&format!("f{i}"), "Yes", "fragile", &["Rock"]))
        .collect();
    let (client, player, mut seed) = remote_album(&played);
    let mut active = seed
        .start_navidrome(AutoplayMode::Artist, &client, &player)
        .unwrap();
    active.picker_mut().set_pool(0, played.clone());
    for _ in 0..2 {
        let AutoplayCheck::Fallback(fallback) = active.autoplay_check(true, &player) else {
            panic!("the same answer each time");
        };
        assert_eq!(fallback.mix().ingredients, [genre("Rock")]);
        assert_eq!(fallback.picker().pending(), [0], "made anew");
    }
    // Even with new songs, an ended mix adds nothing.
    let close: Vec<Track> = (0..3)
        .map(|i| remote(&format!("c{i}"), "Yes", "close", &["Rock"]))
        .collect();
    active.picker_mut().set_pool(0, close);
    assert_eq!(active.wants_top_up(&player), None);
    assert!(matches!(
        active.autoplay_check(true, &player),
        AutoplayCheck::Fallback(_)
    ));
    // NoSongs too (a restored local genre mix whose genre holds only the
    // album), and the seed is spent for good.
    let fragile = album_of("Yes", "Fragile", 3, &["Prog Rock"]);
    let lib = library(&fragile);
    let mut player = Player::new();
    player.restore(fragile.clone(), Some(2), RepeatMode::Off, 50);
    let mut seed = local_seed(&fragile, vec![genre("Prog Rock")], &player);
    let mix = Mix::new(
        "Autoplay: Prog Rock",
        MixSource::Local,
        vec![genre("Prog Rock")],
    )
    .unwrap();
    let mut genres = ActiveMix::continuing(mix, Picker::new(1), Some(&seed), &player);
    let pools = AutoplayPools::Local {
        library: &lib,
        scanning: false,
    };
    assert!(matches!(
        seed.check(&mut genres, pools, &player),
        AutoplayCheck::NoSongs
    ));
    assert!(seed.is_spent());
    assert!(seed.spent_for_good());
    assert!(matches!(
        seed.check(&mut genres, pools, &player),
        AutoplayCheck::NoSongs
    ));
    assert_eq!(genres.wants_top_up(&player), None);
}

/// A local seed of `played` by Yes with `genres`, owning `player`'s queue.
fn local_seed(played: &[Track], genres: Vec<Ingredient>, player: &Player) -> AutoplaySeed {
    let mut seed = AutoplaySeed::from_parts(
        MixSource::Local,
        Some(Ingredient::Artist {
            name: "Yes".into(),
            id: None,
        }),
        genres,
        played.iter().map(|t| t.source.clone()).collect(),
        false,
    )
    .unwrap();
    seed.adopt(player);
    seed
}

/// An artist's autoplay mix as the session restores it: pools still to
/// come (a frontend resolves them as the library or fetches allow).
fn restored_artist_mix(seed: &AutoplaySeed, player: &Player) -> ActiveMix {
    let mix = Mix::new(
        "Autoplay: Yes",
        MixSource::Local,
        vec![Ingredient::Artist {
            name: "Yes".into(),
            id: None,
        }],
    )
    .unwrap();
    ActiveMix::continuing(mix, Picker::new(1), Some(seed), player)
}

#[test]
fn a_restored_undecided_mix_decides_again_with_its_seed() {
    // Saved while the artist's songs were still to come; the artist has
    // only the album that played.
    let fragile = album_of("Yes", "Fragile", 3, &["Prog Rock"]);
    let foxtrot = album_of("Genesis", "Foxtrot", 3, &["Prog Rock"]);
    let lib = library(&[fragile.clone(), foxtrot.clone()].concat());
    let mut player = Player::new();
    player.restore(fragile.clone(), Some(2), RepeatMode::Off, 50);
    let mut seed = local_seed(&fragile, vec![genre("Prog Rock")], &player);
    // Only `check` is called: it sets the pools from the library itself.
    let mut active = restored_artist_mix(&seed, &player);
    assert_eq!(active.picker().pending(), [0]);
    // While the scan goes on, nothing is decided and nothing added.
    let partial = library(&fragile);
    let scanning = AutoplayPools::Local {
        library: &partial,
        scanning: true,
    };
    assert!(matches!(
        seed.check(&mut active, scanning, &player),
        AutoplayCheck::Continue
    ));
    assert!(active.picker().is_ready(), "resolved by check");
    assert_eq!(active.wants_top_up(&player), None, "the album is held back");
    assert!(active.is_undecided());
    // Scanned: the artist has nothing else; the genre plays instead.
    let done = AutoplayPools::Local {
        library: &lib,
        scanning: false,
    };
    let AutoplayCheck::Fallback(fallback) = seed.check(&mut active, done, &player) else {
        panic!("falls back to the genre");
    };
    let mut active = *fallback;
    assert_eq!(active.mix().ingredients, [genre("Prog Rock")]);
    assert_eq!(active.picker().pending(), [0], "still to come");
    assert!(active.is_undecided());
    assert!(matches!(
        seed.check(&mut active, done, &player),
        AutoplayCheck::Continue
    ));
    assert!(!active.is_undecided(), "decided: it has songs");
    let _ = active.top_up(&mut player, &mut Rng::from_seed(2));
    let added: HashSet<TrackSource> = player.queue().entries()[fragile.len()..][..foxtrot.len()]
        .iter()
        .map(|e| e.track.source.clone())
        .collect();
    assert_eq!(added, sources(&foxtrot));
    assert!(!seed.is_spent());
}

#[test]
fn a_restored_mix_holds_the_album_back_again() {
    let fragile = album_of("Yes", "Fragile", 6, &["Prog Rock"]);
    let close = album_of("Yes", "Close", 4, &["Prog Rock"]);
    let lib = library(&[fragile.clone(), close.clone()].concat());
    let mut player = Player::new();
    player.restore(fragile.clone(), Some(5), RepeatMode::Off, 50);
    let mut seed = local_seed(&fragile, vec![], &player);
    let mut active = restored_artist_mix(&seed, &player);
    let pools = AutoplayPools::Local {
        library: &lib,
        scanning: false,
    };
    assert!(matches!(
        seed.check(&mut active, pools, &player),
        AutoplayCheck::Continue
    ));
    let _ = active.top_up(&mut player, &mut Rng::from_seed(4));
    let added: HashSet<TrackSource> = player.queue().entries()[fragile.len()..][..close.len()]
        .iter()
        .map(|e| e.track.source.clone())
        .collect();
    assert_eq!(added, sources(&close), "the album waits");
    // Without its seed, a restored mix plays on as it is.
    let mut active = ActiveMix::continuing(
        active.mix().clone(),
        local::picker(&lib, active.mix()),
        None,
        &player,
    );
    assert!(matches!(
        seed.check(&mut active, pools, &player),
        AutoplayCheck::Continue
    ));
}

#[test]
fn freshness_is_judged_by_the_songs_a_pool_draws_from() {
    // "Art Rock" holds the album and song X, but X belongs to the smaller
    // "Prog Rock" pool: Art Rock would draw only the album, so it is left
    // out.
    let mut fragile = album_of("Yes", "Fragile", 4, &["Art Rock"]);
    fragile[3].genres = vec!["Prog Rock".into()];
    let x = song("Genesis", "Foxtrot", 1, &["Art Rock", "Prog Rock"]);
    let y = song("Genesis", "Foxtrot", 2, &["Prog Rock"]);
    let lib = library(&[fragile.clone(), vec![x.clone(), y.clone()]].concat());
    let mut player = Player::new();
    let mut seed = play_album(&mut player, &fragile, MixSource::Local);
    to_last(&mut player);
    let mut active = seed
        .start_local(AutoplayMode::Genre, &lib, false, &player)
        .unwrap();
    assert_eq!(active.mix().ingredients, [genre("Prog Rock")]);
    let mut rng = Rng::from_seed(5);
    for _ in 0..3 {
        let _ = active.top_up(&mut player, &mut rng);
        for _ in 0..TOP_UP_TRACKS {
            player.play_next();
        }
    }
    let played = sources(&fragile[..3]);
    assert!(
        player.queue().entries()[fragile.len()..]
            .iter()
            .all(|e| !played.contains(&e.track.source)),
        "the Art Rock tracks of the album never come back"
    );
    // The same for pools that arrive (Navidrome), judged after each.
    let mut picker = Picker::new(2);
    let art: Vec<Track> = [&fragile[..3], &[x.clone()][..]].concat();
    picker.set_pool(0, art);
    picker.set_pool(1, vec![fragile[3].clone(), x, y]);
    let played = sources(&fragile);
    assert!(picker.drop_played_only(&played));
    assert_eq!(picker.empty(), [0]);
    assert!(!picker.drop_played_only(&played), "stable");
}
