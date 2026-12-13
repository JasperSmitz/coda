//! What the frontend sees: serializable DTOs (camelCase JSON), mirrored by
//! hand in `src/lib/types.ts`. Library types never cross the IPC boundary.
//!
//! Nothing here may carry a password, token or signed stream URL: tracks
//! name their source by local library id or Navidrome song id only.

use serde::{Deserialize, Serialize};

/// Where a track comes from, as the UI names it. Sent back unchanged in
/// [`TrackRef`]s.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum SourceDto {
    /// A file in the local library, by its library id
    /// (`"<generation>:<n>"`, see `browse`), so any path plays; `None`
    /// for a queued file the library does not (yet) hold.
    Local { id: Option<String> },
    /// A Navidrome song. `cover_art` is the server's opaque cover id.
    Navidrome {
        song_id: String,
        #[serde(default)]
        cover_art: Option<String>,
    },
}

/// A track for display. Serializes to the shape a [`TrackRef`] accepts,
/// so the UI can hand a `TrackDto` it got back in an intent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackDto {
    pub source: SourceDto,
    pub title: String,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    pub track_no: Option<u32>,
    pub disc_no: Option<u32>,
    pub duration_ms: Option<u64>,
    /// Base URL of the cover (`<base>/small` or `<base>/large`), served by
    /// our `coda` URI scheme; `None` without art or with covers disabled.
    pub cover_url: Option<String>,
    /// The album to go to (a local id, or Navidrome's album id), if known.
    pub album_id: Option<String>,
    /// The artist to go to, like `album_id`.
    pub artist_id: Option<String>,
    /// The genres, in tag order (`Track::genres`).
    pub genres: Vec<String>,
}

/// A track the UI asks to play or enqueue: a [`TrackDto`] it received
/// (unknown fields such as `coverUrl` are ignored). A local track is
/// looked up in the scanned library by id (a stale generation is
/// rejected), so its metadata comes from the scan, not from the UI; a
/// Navidrome track is built from the
/// metadata given (the backend keeps no browse cache), which is cleaned
/// and capped like server data.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackRef {
    pub source: SourceDto,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub artist: Option<String>,
    #[serde(default)]
    pub album: Option<String>,
    #[serde(default)]
    pub album_artist: Option<String>,
    #[serde(default)]
    pub track_no: Option<u32>,
    #[serde(default)]
    pub disc_no: Option<u32>,
    #[serde(default)]
    pub duration_ms: Option<u64>,
    /// Navidrome only (kept for "Go to album/artist" from the queue).
    #[serde(default)]
    pub album_id: Option<String>,
    #[serde(default)]
    pub artist_id: Option<String>,
    /// Navidrome only: the song's genres, cleaned and capped like server
    /// data by `Track::navidrome`.
    #[serde(default)]
    pub genres: Vec<String>,
}

/// One queue entry. `key` is stable for the entry's lifetime in this run
/// (an opaque string such as `q12`), so the UI can use it as a React key
/// and in intents; it is not stable across restarts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueItemDto {
    pub key: String,
    pub track: TrackDto,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    /// Config, password, mpv and the session are being loaded.
    Starting,
    Ready,
    /// Quitting: final save and mpv shutdown under way.
    ShuttingDown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum StatusDto {
    Stopped,
    Loading,
    Playing,
    Paused,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum RepeatDto {
    Off,
    All,
    One,
}

/// The autoplay setting (M13): what continues the queue once an album or
/// artist play runs out. Sent back in `setAutoplay`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AutoplayDto {
    Off,
    /// The same artist's other songs.
    Artist,
    /// Songs of the played genres.
    Genre,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ScanStateDto {
    /// No music folder configured.
    NoLibrary,
    Scanning,
    Finished,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanDto {
    pub state: ScanStateDto,
    pub tracks: usize,
    pub playlists: usize,
    pub skipped: usize,
    pub errors: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ConnectionDto {
    NotConfigured,
    Connecting,
    Connected,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NavidromeDto {
    pub state: ConnectionDto,
    /// Why the connection failed (never credentials).
    pub message: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ProblemKind {
    /// No music folder or Navidrome server configured: the UI shows
    /// onboarding.
    NoConfig,
    /// The config file could not be used.
    Config,
    /// mpv is not installed (or not on `PATH`).
    MpvMissing,
    /// mpv could not be started, or exited; playback is unavailable.
    Playback,
    /// The Navidrome password could not be obtained, or the client failed.
    Navidrome,
}

/// A persistent problem, shown as a banner until it is resolved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProblemDto {
    pub kind: ProblemKind,
    pub message: String,
}

/// A transient message (player messages, errors), shown as a toast. Ids
/// increase; the backend drops a notice after a few seconds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NoticeDto {
    pub id: u64,
    pub text: String,
}

/// The full UI state, sent as the `snapshot` event (coalesced, only when
/// something changed) and returned by the `snapshot` command.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub phase: Phase,
    pub status: StatusDto,
    /// The queue's current entry (what plays, or would play on Space).
    pub current_key: Option<String>,
    /// The entry heard; differs from `current_key` during a gapless change.
    pub playing_key: Option<String>,
    pub up_next_key: Option<String>,
    /// The track heard, else the current one.
    pub playing: Option<TrackDto>,
    /// The queue in order. In `snapshot` events it is `null` when the
    /// entries are unchanged since the previous event (keep the last one);
    /// the `snapshot` command always includes it.
    pub queue: Option<Vec<QueueItemDto>>,
    /// Effective volume, 0..=100.
    pub volume: u8,
    pub repeat: RepeatDto,
    pub scan: ScanDto,
    pub navidrome: NavidromeDto,
    pub problems: Vec<ProblemDto>,
    pub notices: Vec<NoticeDto>,
    /// `false` once mpv said it cannot provide visualizer data.
    pub visualizer_available: bool,
    /// Browse generations: a change means browse ids and cached answers
    /// of that source are stale (reload).
    pub browse: BrowseGenerationsDto,
    /// The play history's revision: a change means Home's Where you left
    /// off (and its stops) may have changed (reload it).
    pub history_revision: u64,
    /// The context whose queue is playing (Home's Now Playing).
    pub playing_context: Option<PlayingContextDto>,
    /// The mix that owns the queue (or is loading its songs), if any.
    pub mix: Option<ActiveMixDto>,
    /// The autoplay setting.
    pub autoplay: AutoplayDto,
}

/// The mix loading, if one is (`loading`; the mix that played goes on
/// meanwhile), else the one playing, for "Mix: <name>".
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveMixDto {
    pub name: String,
    /// The saved mix's id; `None` for a quick mix.
    pub id: Option<String>,
    /// Its songs are still being fetched (Navidrome): not playing yet,
    /// and the mix that played (if any) goes on until it starts.
    pub loading: bool,
    /// An autoplay mix: shown by its name as it is ("Autoplay: …").
    pub autoplay: bool,
}

/// The library and Navidrome client generations (see `browse`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowseGenerationsDto {
    pub library: u64,
    pub server: u64,
}

/// The `progress` event: the heard track's position (at most 10 per
/// second, only when it changed).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProgressDto {
    pub position_ms: Option<u64>,
    pub duration_ms: Option<u64>,
}

/// The `visualizer` event: one raw reading for the audible track (up to
/// 30 per second, only while a view asked for it). Values are 0..=1;
/// `null` bands are above the track's Nyquist frequency.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VisualizerDto {
    pub levels: [f32; 2],
    pub bands: [Option<f32>; coda_core::playback::VISUALIZER_BANDS],
}

/// A context play's descriptor from the UI (`playTracks`' `context`): the
/// view it plays from, for the play history.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum PlayContextDto {
    Album(NamedContextDto),
    Artist(NamedContextDto),
    Playlist(NamedContextDto),
    /// A local folder (names from the music root).
    Folder {
        path: Vec<String>,
    },
}

/// A context as the UI names it: its source, kind and the id it opens
/// by (a local id of the library generation it was played in, Navidrome's
/// id, a folder's path joined by `/`, a mix id).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayingContextDto {
    pub source: crate::history::SourceKind,
    pub kind: crate::history::ContextKind,
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NamedContextDto {
    pub source: crate::history::SourceKind,
    /// A local id of the current library, or the server's id.
    pub id: String,
    /// Navidrome: what to show (local names come from the library).
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub subtitle: Option<String>,
    /// Navidrome: the cover URL the UI was given for it.
    #[serde(default)]
    pub cover_url: Option<String>,
}

/// What the UI asks the engine to do (the `intent` command's argument),
/// tagged by `type`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Intent {
    TogglePause,
    Next,
    Previous,
    /// Seek to `seconds` from the start of the heard track.
    SeekTo {
        seconds: f64,
    },
    /// Seek by `seconds` (negative: back).
    SeekBy {
        seconds: f64,
    },
    SetVolume {
        volume: u8,
    },
    CycleRepeat,
    /// The autoplay setting; `off` ends a running autoplay mix.
    SetAutoplay {
        mode: AutoplayDto,
    },
    PlayEntry {
        key: String,
    },
    RemoveEntry {
        key: String,
    },
    ClearQueue,
    /// A view showing the visualizer appeared (`true`) or went away.
    SetVisualizerVisible {
        visible: bool,
    },
    /// Replace the queue with `tracks` and play from `start` (shuffled with
    /// `start` first, or all shuffled without a start, when `shuffle`).
    PlayTracks {
        tracks: Vec<TrackRef>,
        #[serde(default)]
        start: Option<usize>,
        #[serde(default)]
        shuffle: bool,
        /// The album, artist, playlist or folder it plays from, for the
        /// play history (Home).
        #[serde(default)]
        context: Option<PlayContextDto>,
        /// Resume: seek here (ms) once the start track plays, if it is
        /// `seek_track` (the stopped track's id as a `TrackDto` names it).
        #[serde(default)]
        seek_ms: Option<u64>,
        #[serde(default)]
        seek_track: Option<String>,
    },
    /// Add `tracks` at the end, or after the current entry when `next`.
    Enqueue {
        tracks: Vec<TrackRef>,
        #[serde(default)]
        next: bool,
    },
    DismissNotice {
        id: u64,
    },
    /// "Shuffle all" for the local library: replaces the queue with every
    /// scanned track (a random sample at the queue cap), shuffled, as in
    /// Coda. Navidrome's "Shuffle all" is `playTracks` with random songs.
    ShuffleLibrary,
    /// Move the entries `keys` (one block, in queue order) to the gap
    /// before the entry `before` (`None`: the end). The gap is named by an
    /// entry, not an index, so a queue that changed since the UI drew it
    /// still gets the block where it was dropped; an unknown `before`
    /// (removed meanwhile) moves nothing.
    MoveEntries {
        keys: Vec<String>,
        #[serde(default)]
        before: Option<String>,
    },
    /// Remove the entries `keys` (the playing one last, so playback moves
    /// on to an entry that stays).
    RemoveEntries {
        keys: Vec<String>,
    },
    /// Move the entries `keys` right after the current entry.
    PlayNextEntries {
        keys: Vec<String>,
    },
    /// Shuffle the entries after the current one.
    ShuffleUpcoming,
    /// Play (or shuffle) a local folder, artist or genre resolved in the engine,
    /// from track `start` of the context when given.
    PlayLocal {
        context: crate::browse::dto::LocalContextDto,
        #[serde(default)]
        start: Option<usize>,
        #[serde(default)]
        shuffle: bool,
        /// Resume: as `playTracks`'s.
        #[serde(default)]
        seek_ms: Option<u64>,
        #[serde(default)]
        seek_track: Option<String>,
    },
    /// Play the saved mix `id` (read again from the mixes file): replaces
    /// the queue and tops it up while the mix owns it.
    PlayMix {
        id: String,
    },
    /// Play a recipe without saving it (a quick mix).
    PlayQuickMix {
        mix: crate::mixes::MixInputDto,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn track() -> TrackDto {
        TrackDto {
            source: SourceDto::Navidrome {
                song_id: "s1".into(),
                cover_art: Some("al-1".into()),
            },
            title: "Song".into(),
            artist: Some("Artist".into()),
            album: None,
            album_artist: None,
            track_no: Some(3),
            disc_no: None,
            duration_ms: Some(61_500),
            cover_url: Some("coda://localhost/cover/00ff".into()),
            album_id: Some("al-1".into()),
            artist_id: None,
            genres: vec!["Rock".into()],
        }
    }

    #[test]
    fn track_dto_serializes_camel_case() {
        let value = serde_json::to_value(track()).unwrap();
        assert_eq!(
            value,
            json!({
                "source": {"kind": "navidrome", "songId": "s1", "coverArt": "al-1"},
                "title": "Song",
                "artist": "Artist",
                "album": null,
                "albumArtist": null,
                "trackNo": 3,
                "discNo": null,
                "durationMs": 61500,
                "coverUrl": "coda://localhost/cover/00ff",
                "albumId": "al-1",
                "artistId": null,
                "genres": ["Rock"],
            })
        );
        let local = SourceDto::Local {
            id: Some("1:7".into()),
        };
        assert_eq!(
            serde_json::to_value(local).unwrap(),
            json!({"kind": "local", "id": "1:7"})
        );
    }

    #[test]
    fn a_track_dto_round_trips_as_a_track_ref() {
        let value = serde_json::to_value(track()).unwrap();
        let back: TrackRef = serde_json::from_value(value).unwrap();
        assert_eq!(back.title.as_deref(), Some("Song"));
        assert_eq!(back.duration_ms, Some(61_500));
        assert_eq!(back.album_id.as_deref(), Some("al-1"));
        assert_eq!(back.genres, ["Rock"]);
        assert_eq!(
            back.source,
            SourceDto::Navidrome {
                song_id: "s1".into(),
                cover_art: Some("al-1".into())
            }
        );
        // A bare local ref is enough.
        let local: TrackRef =
            serde_json::from_value(json!({"source": {"kind": "local", "id": "1:7"}})).unwrap();
        assert_eq!(local.title, None);
        assert_eq!(
            local.source,
            SourceDto::Local {
                id: Some("1:7".into())
            }
        );
    }

    #[test]
    fn intents_deserialize_from_tagged_json() {
        let cases = [
            (json!({"type": "togglePause"}), Intent::TogglePause),
            (
                json!({"type": "seekTo", "seconds": 12.5}),
                Intent::SeekTo { seconds: 12.5 },
            ),
            (
                json!({"type": "setVolume", "volume": 40}),
                Intent::SetVolume { volume: 40 },
            ),
            (
                json!({"type": "playEntry", "key": "q3"}),
                Intent::PlayEntry { key: "q3".into() },
            ),
            (
                json!({"type": "setVisualizerVisible", "visible": true}),
                Intent::SetVisualizerVisible { visible: true },
            ),
            (
                json!({"type": "enqueue", "tracks": [], "next": true}),
                Intent::Enqueue {
                    tracks: vec![],
                    next: true,
                },
            ),
            (
                json!({"type": "playTracks", "tracks": []}),
                Intent::PlayTracks {
                    tracks: vec![],
                    start: None,
                    shuffle: false,
                    context: None,
                    seek_ms: None,
                    seek_track: None,
                },
            ),
            (
                json!({"type": "dismissNotice", "id": 7}),
                Intent::DismissNotice { id: 7 },
            ),
            (json!({"type": "shuffleLibrary"}), Intent::ShuffleLibrary),
            (
                json!({"type": "setAutoplay", "mode": "artist"}),
                Intent::SetAutoplay {
                    mode: AutoplayDto::Artist,
                },
            ),
            (
                json!({"type": "playLocal", "context": {"kind": "folder", "path": ["a"]}, "shuffle": true}),
                Intent::PlayLocal {
                    context: crate::browse::dto::LocalContextDto::Folder {
                        path: vec!["a".into()],
                    },
                    start: None,
                    shuffle: true,
                    seek_ms: None,
                    seek_track: None,
                },
            ),
        ];
        for (value, intent) in cases {
            assert_eq!(serde_json::from_value::<Intent>(value).unwrap(), intent);
        }
        assert!(
            serde_json::from_value::<Intent>(json!({"type": "setVolume", "volume": 300})).is_err()
        );
        assert!(serde_json::from_value::<Intent>(json!({"type": "explode"})).is_err());
    }

    #[test]
    fn snapshot_serializes_camel_case() {
        let snapshot = Snapshot {
            phase: Phase::Ready,
            status: StatusDto::Paused,
            current_key: Some("q1".into()),
            playing_key: Some("q1".into()),
            up_next_key: None,
            playing: None,
            queue: Some(vec![QueueItemDto {
                key: "q1".into(),
                track: track(),
            }]),
            volume: 80,
            repeat: RepeatDto::All,
            scan: ScanDto {
                state: ScanStateDto::NoLibrary,
                tracks: 0,
                playlists: 0,
                skipped: 0,
                errors: 0,
            },
            navidrome: NavidromeDto {
                state: ConnectionDto::NotConfigured,
                message: None,
            },
            problems: vec![ProblemDto {
                kind: ProblemKind::MpvMissing,
                message: "mpv was not found".into(),
            }],
            notices: vec![NoticeDto {
                id: 1,
                text: "Repeat all".into(),
            }],
            visualizer_available: true,
            browse: BrowseGenerationsDto {
                library: 2,
                server: 1,
            },
            history_revision: 3,
            playing_context: None,
            mix: Some(ActiveMixDto {
                name: "Prog".into(),
                id: None,
                loading: false,
                autoplay: false,
            }),
            autoplay: AutoplayDto::Genre,
        };
        let value = serde_json::to_value(&snapshot).unwrap();
        assert_eq!(value["browse"], json!({"library": 2, "server": 1}));
        assert_eq!(value["phase"], "ready");
        assert_eq!(value["status"], "paused");
        assert_eq!(value["currentKey"], "q1");
        assert_eq!(value["upNextKey"], json!(null));
        assert_eq!(value["queue"][0]["key"], "q1");
        assert_eq!(value["queue"][0]["track"]["title"], "Song");
        assert_eq!(value["repeat"], "all");
        assert_eq!(
            value["mix"],
            json!({"name": "Prog", "id": null, "loading": false, "autoplay": false})
        );
        assert_eq!(value["autoplay"], "genre");
        assert_eq!(value["scan"]["state"], "noLibrary");
        assert_eq!(value["navidrome"]["state"], "notConfigured");
        assert_eq!(value["problems"][0]["kind"], "mpvMissing");
        assert_eq!(value["notices"][0], json!({"id": 1, "text": "Repeat all"}));
        assert_eq!(value["visualizerAvailable"], true);
        assert_eq!(value["historyRevision"], 3);
        let keys: Vec<&str> = value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(keys.len(), 19, "{keys:?}");
    }

    #[test]
    fn progress_and_visualizer_serialize_camel_case() {
        let progress = ProgressDto {
            position_ms: Some(1500),
            duration_ms: None,
        };
        assert_eq!(
            serde_json::to_value(progress).unwrap(),
            json!({"positionMs": 1500, "durationMs": null})
        );
        let frame = VisualizerDto {
            levels: [0.5, 0.25],
            bands: [Some(0.5), None, None, None, None, None, None],
        };
        assert_eq!(
            serde_json::to_value(frame).unwrap(),
            json!({"levels": [0.5, 0.25], "bands": [0.5, null, null, null, null, null, null]})
        );
    }
}
