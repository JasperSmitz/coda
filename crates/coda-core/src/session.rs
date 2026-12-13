//! Session persistence: the queue, its current entry, the volume, the
//! repeat mode, whether the visualizer is shown, the active mix and
//! autoplay (its mode and pending seed), saved as versioned JSON in `$XDG_STATE_HOME/coda/state.json`
//! (see [`crate::config::session_file_path`]).
//!
//! The file holds track sources (local paths and opaque Navidrome song
//! ids) and display metadata only: never credentials, stream URLs or the
//! server address. It is written atomically (a private temp file in the
//! same directory, `fsync`, rename) and read as untrusted input: text is
//! capped like tags, the queue is capped at [`MAX_QUEUE_ENTRIES`] while it
//! is parsed (excess entries are skipped unparsed, so memory stays
//! proportional to the file), and a file that cannot be used is kept as
//! `state.json.bad.<unix-seconds>` rather than being overwritten by the
//! next save. If it cannot be set aside, saving is off for the session.
//!
//! Blocking I/O: call [`save`] off the UI loop (`spawn_blocking`).

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::de::{Deserializer, IgnoredAny, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};

use crate::fsio::{quarantine, read_bounded, write_atomic};
use crate::mix::{
    AutoplayMode, AutoplaySeed, SessionMix, seed_from_value, seed_to_value, session_mix_from_value,
    session_mix_to_value,
};
use crate::model::{MAX_METADATA_CHARS, Track, TrackMetadata, TrackSource};
use crate::player::{DEFAULT_VOLUME, MAX_VOLUME, Player, RepeatMode};

/// The schema version this build reads and writes.
pub const VERSION: u64 = 1;
/// Restored queues are cut to this many entries (the live queue's cap).
pub const MAX_QUEUE_ENTRIES: usize = crate::queue::MAX_QUEUE_LEN;
/// Larger files are rejected unread.
pub const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;
/// Longest accepted local path, in bytes.
const MAX_PATH_BYTES: usize = 4096;

/// What is saved and restored.
#[derive(Debug, Clone, PartialEq)]
pub struct Session {
    pub volume: u8,
    pub repeat: RepeatMode,
    /// Index into `tracks`.
    pub current: Option<usize>,
    pub tracks: Vec<Track>,
    /// The visualizer is shown (off by default).
    pub visualizer: bool,
    /// The mix that owns the queue, if any (the frontend fills it in).
    pub mix: Option<SessionMix>,
    /// The autoplay setting (the frontend fills it in).
    pub autoplay: AutoplayMode,
    /// The autoplay seed, saved only while it owns the queue (the frontend
    /// fills it in). Restored without a queue context: the frontend
    /// [adopts](AutoplaySeed::adopt) the restored queue.
    pub autoplay_seed: Option<AutoplaySeed>,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            volume: DEFAULT_VOLUME,
            repeat: RepeatMode::Off,
            current: None,
            tracks: Vec::new(),
            visualizer: false,
            mix: None,
            autoplay: AutoplayMode::Off,
            autoplay_seed: None,
        }
    }
}

impl Session {
    /// A snapshot of what `player` would restore to, with the visualizer
    /// off, no mix, autoplay off and no seed (the application sets them).
    pub fn from_player(player: &Player) -> Self {
        let queue = player.queue();
        Self {
            volume: player.preferred_volume(),
            repeat: player.repeat(),
            current: queue.current().and_then(|id| queue.position(id)),
            tracks: queue.entries().iter().map(|e| e.track.clone()).collect(),
            visualizer: false,
            mix: None,
            autoplay: AutoplayMode::Off,
            autoplay_seed: None,
        }
    }
}

/// How [`load`] went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadOutcome {
    /// No saved session.
    Missing,
    /// Restored; `skipped` entries were invalid or beyond the cap.
    Restored { skipped: usize },
    /// The file could not be used. It was renamed to `kept_as` if that
    /// succeeded. `reason` never contains file content.
    Rejected {
        reason: String,
        kept_as: Option<PathBuf>,
    },
}

/// The startup result: the session to restore, where to save (`None`
/// disables saving), and a one-time message for the user.
#[derive(Debug, Clone, PartialEq)]
pub struct Restored {
    pub session: Session,
    pub save_path: Option<PathBuf>,
    pub notice: Option<String>,
}

/// Loads the session at `path` (if a state directory is known). When the
/// file was rejected, the notice says so, naming only the kept file; if it
/// could not be set aside, saving is disabled so it is never overwritten.
pub fn restore(path: Option<PathBuf>) -> Restored {
    let Some(path) = path else {
        tracing::warn!("no state directory; the session is not saved");
        return Restored {
            session: Session::default(),
            save_path: None,
            notice: None,
        };
    };
    let (session, outcome) = load(&path);
    let (save_path, notice) = match outcome {
        LoadOutcome::Missing | LoadOutcome::Restored { .. } => (Some(path), None),
        LoadOutcome::Rejected {
            kept_as: Some(kept),
            ..
        } => {
            let name = kept
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let notice = format!("Saved queue could not be read; kept as {name}");
            (Some(path), Some(notice))
        }
        LoadOutcome::Rejected { kept_as: None, .. } => {
            tracing::warn!("saving disabled for this session so the saved state is kept");
            let notice = "Saved queue could not be read; saving is off for this session";
            (None, Some(notice.to_owned()))
        }
    };
    Restored {
        session,
        save_path,
        notice,
    }
}

// ----- file format -----------------------------------------------------

/// Read first, to check the version without building the whole file.
/// Other fields are skipped without being stored.
#[derive(Debug, Deserialize)]
struct Probe {
    version: Option<u64>,
}

#[derive(Debug, Serialize)]
struct FileV1Out {
    version: u64,
    volume: u64,
    repeat: RepeatFile,
    current: Option<usize>,
    queue: Vec<EntryFile>,
    /// Added after version 1 shipped: written only when on, so files with
    /// and without it are both version 1.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    visualizer: bool,
    /// The active mix ([`SessionMix`]). Added after version 1 shipped,
    /// like `visualizer`: written only when a mix is active.
    #[serde(skip_serializing_if = "Option::is_none")]
    mix: Option<serde_json::Value>,
    /// The autoplay mode. Added after version 1 shipped, like `visualizer`:
    /// written only when not off.
    #[serde(skip_serializing_if = "is_off")]
    autoplay: AutoplayMode,
    /// The pending autoplay seed. Added after version 1 shipped, like
    /// `mix`: written only when there is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    autoplay_seed: Option<serde_json::Value>,
}

fn is_off(mode: &AutoplayMode) -> bool {
    *mode == AutoplayMode::Off
}

#[derive(Debug, Deserialize)]
struct FileV1In {
    volume: u64,
    repeat: RepeatFile,
    current: Option<usize>,
    queue: CappedQueue,
    #[serde(default, deserialize_with = "lenient_bool")]
    visualizer: bool,
    /// Read leniently: an unusable mix is dropped (the queue then plays
    /// as a plain queue), never the session.
    #[serde(default)]
    mix: Option<serde_json::Value>,
    /// Read leniently: an unknown mode is off.
    #[serde(default)]
    autoplay: Option<serde_json::Value>,
    /// Read leniently, like `mix`: an unusable seed is dropped.
    #[serde(default)]
    autoplay_seed: Option<serde_json::Value>,
}

/// A display preference: anything but `true` is off, rather than making
/// the whole session unusable.
fn lenient_bool<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    struct LenientBool;

    impl<'de> Visitor<'de> for LenientBool {
        type Value = bool;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("any value")
        }

        fn visit_bool<E>(self, value: bool) -> Result<bool, E> {
            Ok(value)
        }
        fn visit_i64<E>(self, _: i64) -> Result<bool, E> {
            Ok(false)
        }
        fn visit_u64<E>(self, _: u64) -> Result<bool, E> {
            Ok(false)
        }
        fn visit_f64<E>(self, _: f64) -> Result<bool, E> {
            Ok(false)
        }
        fn visit_str<E>(self, _: &str) -> Result<bool, E> {
            Ok(false)
        }
        fn visit_unit<E>(self) -> Result<bool, E> {
            Ok(false)
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<bool, A::Error> {
            while seq.next_element::<IgnoredAny>()?.is_some() {}
            Ok(false)
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<bool, A::Error> {
            while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
            Ok(false)
        }
    }

    deserializer.deserialize_any(LenientBool)
}

/// The first [`MAX_QUEUE_ENTRIES`] entries; the rest are skipped unparsed
/// (`IgnoredAny`) and only counted.
#[derive(Debug)]
struct CappedQueue {
    entries: Vec<EntryFile>,
    total: usize,
}

impl<'de> Deserialize<'de> for CappedQueue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct CappedVisitor;

        impl<'de> Visitor<'de> for CappedVisitor {
            type Value = CappedQueue;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a list of queue entries")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<CappedQueue, A::Error> {
                // No `size_hint` preallocation: the input is untrusted.
                let mut entries = Vec::new();
                let mut total = 0;
                loop {
                    let more = if entries.len() < MAX_QUEUE_ENTRIES {
                        match seq.next_element::<EntryFile>()? {
                            Some(entry) => {
                                entries.push(entry);
                                true
                            }
                            None => false,
                        }
                    } else {
                        seq.next_element::<IgnoredAny>()?.is_some()
                    };
                    if !more {
                        return Ok(CappedQueue { entries, total });
                    }
                    total += 1;
                }
            }
        }

        deserializer.deserialize_seq(CappedVisitor)
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum RepeatFile {
    Off,
    All,
    One,
}

/// A track's source as the file holds it: `{"local": "<path>"}` or
/// `{"navidrome": "<song id>"}`. Also the autoplay seed's played tracks.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum SourceFile {
    Local(String),
    Navidrome(String),
}

impl SourceFile {
    /// `None` for a source that cannot be represented (a non-UTF-8 path,
    /// which mpv could not open either).
    pub(crate) fn of(source: &TrackSource) -> Option<Self> {
        Some(match source {
            TrackSource::Local { path } => Self::Local(path.to_str()?.to_owned()),
            TrackSource::Navidrome { song_id } => Self::Navidrome(song_id.clone()),
        })
    }

    /// The source, checked as untrusted input: an absolute local path of
    /// at most [`MAX_PATH_BYTES`] without NUL, or a usable song id.
    pub(crate) fn into_source(self) -> Option<TrackSource> {
        match self {
            Self::Local(path) => {
                let valid = path.len() <= MAX_PATH_BYTES
                    && !path.contains('\0')
                    && Path::new(&path).is_absolute();
                valid.then(|| TrackSource::Local {
                    path: PathBuf::from(path),
                })
            }
            Self::Navidrome(id) => valid_id(&id).then_some(TrackSource::Navidrome { song_id: id }),
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct EntryFile {
    source: SourceFile,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    artist: Option<String>,
    #[serde(default)]
    album: Option<String>,
    /// Added after version 1 shipped: optional, and left out when absent,
    /// so files with and without it are both version 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    album_artist: Option<String>,
    #[serde(default)]
    track_no: Option<u32>,
    #[serde(default)]
    disc_no: Option<u32>,
    #[serde(default)]
    duration_ms: Option<u64>,
    /// Navidrome's `coverArt` id. Added after version 1 shipped, like
    /// `album_artist`. A Navidrome entry without it (an older file) falls
    /// back to its song id, which Navidrome also serves art for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cover_art: Option<String>,
    /// The track's genres, as split when read. Added after version 1
    /// shipped, like `album_artist`: left out when empty, and an entry
    /// without it (an older file) has none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    genres: Vec<String>,
}

impl From<RepeatMode> for RepeatFile {
    fn from(mode: RepeatMode) -> Self {
        match mode {
            RepeatMode::Off => Self::Off,
            RepeatMode::All => Self::All,
            RepeatMode::One => Self::One,
        }
    }
}

impl From<RepeatFile> for RepeatMode {
    fn from(mode: RepeatFile) -> Self {
        match mode {
            RepeatFile::Off => Self::Off,
            RepeatFile::All => Self::All,
            RepeatFile::One => Self::One,
        }
    }
}

impl EntryFile {
    /// `None` for a track that cannot be represented (a non-UTF-8 path,
    /// which mpv could not open either).
    fn from_track(track: &Track) -> Option<Self> {
        Some(Self {
            source: SourceFile::of(&track.source)?,
            title: Some(track.title.clone()),
            artist: track.artist.clone(),
            album: track.album.clone(),
            album_artist: track.album_artist.clone(),
            track_no: track.track_no,
            disc_no: track.disc_no,
            duration_ms: track
                .duration
                .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX)),
            cover_art: track.cover_art.clone(),
            genres: track.genres.clone(),
        })
    }

    /// Validates the source and rebuilds the track through the same
    /// constructors (and caps) as tags and server responses.
    fn into_track(self) -> Option<Track> {
        let metadata = TrackMetadata {
            title: self.title,
            artist: self.artist,
            album: self.album,
            album_artist: self.album_artist,
            track_no: self.track_no,
            disc_no: self.disc_no,
            duration: self.duration_ms.map(Duration::from_millis),
            cover_art: None,
            genres: self.genres,
            year: None,
        };
        match self.source.into_source()? {
            TrackSource::Local { path } => Some(Track::local(path, metadata)),
            TrackSource::Navidrome { song_id } => {
                // An invalid cover id is dropped (no art), not the entry.
                let cover_art = match self.cover_art {
                    Some(cover) => Some(cover).filter(|c| valid_id(c)),
                    None => Some(song_id.clone()),
                };
                Some(Track::navidrome(
                    song_id,
                    TrackMetadata {
                        cover_art,
                        ..metadata
                    },
                ))
            }
        }
    }
}

/// A usable Navidrome id (song or cover): non-empty, capped, no control
/// characters.
fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.chars().count() <= MAX_METADATA_CHARS && !id.chars().any(char::is_control)
}

fn encode(session: &Session) -> serde_json::Result<Vec<u8>> {
    let mut queue = Vec::with_capacity(session.tracks.len());
    let mut current = None;
    for (i, track) in session.tracks.iter().enumerate() {
        if let Some(entry) = EntryFile::from_track(track) {
            if session.current == Some(i) {
                current = Some(queue.len());
            }
            queue.push(entry);
        }
    }
    serde_json::to_vec(&FileV1Out {
        version: VERSION,
        volume: u64::from(session.volume),
        repeat: session.repeat.into(),
        current,
        queue,
        visualizer: session.visualizer,
        mix: session.mix.as_ref().map(session_mix_to_value),
        autoplay: session.autoplay,
        autoplay_seed: session.autoplay_seed.as_ref().map(seed_to_value),
    })
}

/// Parses a saved session. Errors are short and never quote file content.
fn decode(bytes: &[u8]) -> Result<(Session, usize), String> {
    let probe: Probe = serde_json::from_slice(bytes).map_err(describe)?;
    match probe.version {
        Some(VERSION) => {}
        Some(other) => return Err(format!("unknown version {other}")),
        None => return Err("no version".into()),
    }
    let file: FileV1In = serde_json::from_slice(bytes).map_err(describe)?;
    let total = file.queue.total;
    let mut tracks = Vec::new();
    let mut current = None;
    for (i, entry) in file.queue.entries.into_iter().enumerate() {
        if let Some(track) = entry.into_track() {
            if file.current == Some(i) {
                current = Some(tracks.len());
            }
            tracks.push(track);
        }
    }
    let session = Session {
        volume: u8::try_from(file.volume.min(u64::from(MAX_VOLUME))).unwrap_or(MAX_VOLUME),
        repeat: file.repeat.into(),
        current,
        tracks,
        visualizer: file.visualizer,
        mix: file.mix.and_then(|value| {
            let mix = session_mix_from_value(value);
            if mix.is_none() {
                tracing::warn!("saved active mix unusable; the queue plays as a plain queue");
            }
            mix
        }),
        autoplay: file
            .autoplay
            .and_then(|value| serde_json::from_value(value).ok())
            .unwrap_or_default(),
        autoplay_seed: file.autoplay_seed.and_then(|value| {
            let seed = seed_from_value(value);
            if seed.is_none() {
                tracing::warn!("saved autoplay seed unusable; dropped");
            }
            seed
        }),
    };
    let skipped = total - session.tracks.len();
    Ok((session, skipped))
}

/// serde_json's `Display` can quote values from the file; report only the
/// kind of error and where it is.
fn describe(error: serde_json::Error) -> String {
    let kind = match error.classify() {
        serde_json::error::Category::Io => "read error",
        serde_json::error::Category::Syntax => "invalid JSON",
        serde_json::error::Category::Data => "unexpected content",
        serde_json::error::Category::Eof => "truncated JSON",
    };
    format!("{kind} at line {} column {}", error.line(), error.column())
}

// ----- I/O -------------------------------------------------------------

/// Reads the saved session at `path`. A missing file is an empty session.
/// A file that cannot be used (not a regular file, unreadable, too large,
/// invalid, or of an unknown version) is renamed to a new
/// `<path>.bad.<unix-seconds>[.n]`, logged, and an empty session is
/// returned. Never panics on hostile content.
pub fn load(path: &Path) -> (Session, LoadOutcome) {
    let bytes = match read_bounded(path, MAX_FILE_BYTES) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return (Session::default(), LoadOutcome::Missing),
        Err(reason) => return (Session::default(), reject(path, reason)),
    };
    match decode(&bytes) {
        Ok((session, skipped)) => {
            if skipped > 0 {
                tracing::warn!(
                    skipped,
                    "saved queue entries skipped (invalid or over the cap)"
                );
            }
            tracing::info!(entries = session.tracks.len(), "session restored");
            (session, LoadOutcome::Restored { skipped })
        }
        Err(reason) => (Session::default(), reject(path, reason)),
    }
}

/// The bytes of a valid session file at `path`, read like [`load`]
/// (non-blocking open, regular files only, size cap) but **read-only**:
/// an unusable file is left exactly as it is and `None` is returned. For
/// importing another program's session (the desktop app copies the
/// TUI's).
pub fn read_valid(path: &Path) -> Option<Vec<u8>> {
    let bytes = read_bounded(path, MAX_FILE_BYTES).ok()??;
    decode(&bytes).ok().map(|_| bytes)
}

fn reject(path: &Path, reason: String) -> LoadOutcome {
    let kept_as = match quarantine(path) {
        Ok(kept) => Some(kept),
        Err(error) => {
            tracing::warn!(error = %error.kind(), "could not set the saved session aside");
            None
        }
    };
    tracing::warn!(
        %reason,
        kept = kept_as.is_some(),
        "saved session ignored; starting with an empty queue (kept = renamed to state.json.bad.*)"
    );
    LoadOutcome::Rejected { reason, kept_as }
}

/// Writes `session` to `path` atomically: a temp file (mode 0600) in the
/// same directory is written, `fsync`ed and renamed over `path`, so a
/// crash leaves either the old or the new file. Blocking.
pub fn save(path: &Path, session: &Session) -> io::Result<()> {
    let json = encode(session).map_err(io::Error::other)?;
    write_atomic(path, &json)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, Permissions};
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn read_valid_never_changes_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        assert_eq!(read_valid(&path), None, "missing");
        std::fs::write(&path, "not json").unwrap();
        assert_eq!(read_valid(&path), None);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "not json");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "no .bad");
        save(&path, &Session::default()).unwrap();
        let bytes = read_valid(&path).unwrap();
        assert_eq!(bytes, std::fs::read(&path).unwrap());
        // A FIFO is refused without blocking.
        let fifo = dir.path().join("fifo.json");
        let c = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        assert_eq!(read_valid(&fifo), None);
        // A directory too.
        assert_eq!(read_valid(dir.path()), None);
    }
    use serde_json::Value;

    fn local(path: &str, title: &str) -> Track {
        Track::local(
            path.into(),
            TrackMetadata {
                title: Some(title.into()),
                artist: Some("Artist".into()),
                album: Some("Album".into()),
                album_artist: Some("Album Artist".into()),
                track_no: Some(3),
                disc_no: Some(1),
                duration: Some(Duration::from_millis(183_250)),
                cover_art: None,
                genres: vec!["Rock".into(), "Progressive Rock".into()],
                year: None,
            },
        )
    }

    fn sample() -> Session {
        Session {
            volume: 35,
            repeat: RepeatMode::One,
            current: Some(1),
            tracks: vec![
                local("/music/a b/01 Ünïcode.flac", "Song A"),
                Track::navidrome(
                    "song-42".into(),
                    TrackMetadata {
                        title: Some("Remote".into()),
                        cover_art: Some("al-7_ab12".into()),
                        ..TrackMetadata::default()
                    },
                ),
                local("/music/c.mp3", "C"),
            ],
            visualizer: true,
            mix: None,
            autoplay: AutoplayMode::Off,
            autoplay_seed: None,
        }
    }

    fn state_path(dir: &tempfile::TempDir) -> PathBuf {
        dir.path().join("coda").join("state.json")
    }

    fn entries(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = state_path(&dir);
        let session = sample();
        save(&path, &session).unwrap();
        let (loaded, outcome) = load(&path);
        assert_eq!(outcome, LoadOutcome::Restored { skipped: 0 });
        assert_eq!(loaded, session);
        // Saving again replaces the file.
        let empty = Session::default();
        save(&path, &empty).unwrap();
        assert_eq!(load(&path).0, empty);
    }

    #[test]
    fn album_artist_is_optional_within_version_1() {
        // A version 1 file written before `album_artist` existed.
        let old = br#"{"version":1,"volume":50,"repeat":"off","current":0,
            "queue":[{"source":{"local":"/music/a.flac"},"title":"A",
            "artist":"X","album":"Y","track_no":1,"disc_no":null,"duration_ms":1000}]}"#;
        let (session, skipped) = decode(old).unwrap();
        assert_eq!(skipped, 0);
        assert_eq!(session.tracks[0].album_artist, None);
        assert_eq!(session.tracks[0].artist.as_deref(), Some("X"));
        // Absent: left out of the file, which stays version 1.
        let json = String::from_utf8(encode(&session).unwrap()).unwrap();
        assert!(!json.contains("album_artist"), "{json}");
        assert!(json.contains(r#""version":1"#), "{json}");
        // Present: kept through a round trip, capped like other tags.
        let mut with = sample();
        with.tracks[0].album_artist = Some("Album Artist".into());
        let json = encode(&with).unwrap();
        assert!(String::from_utf8_lossy(&json).contains(r#""album_artist":"Album Artist""#));
        assert_eq!(decode(&json).unwrap().0, with);
        let long = format!(
            r#"{{"version":1,"volume":50,"repeat":"off","current":null,
            "queue":[{{"source":{{"navidrome":"s"}},"album_artist":"{}"}}]}}"#,
            "x".repeat(10_000)
        );
        let (session, _) = decode(long.as_bytes()).unwrap();
        assert_eq!(
            session.tracks[0].album_artist.as_ref().unwrap().len(),
            MAX_METADATA_CHARS
        );
    }

    #[test]
    fn the_cover_id_is_optional_within_version_1() {
        // A version 1 file written before `cover_art` existed: Navidrome
        // entries fall back to their song id, local ones have none.
        let old = br#"{"version":1,"volume":50,"repeat":"off","current":1,
            "queue":[{"source":{"local":"/music/a.flac"},"title":"A"},
            {"source":{"navidrome":"song-9"},"title":"B"}]}"#;
        let (session, skipped) = decode(old).unwrap();
        assert_eq!(skipped, 0);
        assert_eq!(session.current, Some(1));
        assert_eq!(session.tracks[0].cover_art, None);
        assert_eq!(session.tracks[1].cover_art.as_deref(), Some("song-9"));
        // Kept through a round trip, and the file stays version 1; a
        // local track writes none.
        let json = String::from_utf8(encode(&sample()).unwrap()).unwrap();
        assert!(json.contains(r#""cover_art":"al-7_ab12""#), "{json}");
        assert_eq!(json.matches("cover_art").count(), 1, "{json}");
        assert!(json.contains(r#""version":1"#), "{json}");
        assert_eq!(decode(json.as_bytes()).unwrap().0, sample());
        // An unusable cover id is dropped, not the entry; another type is
        // a malformed entry, like any other field.
        let bad = format!(
            r#"{{"version":1,"volume":50,"repeat":"off","current":null,
            "queue":[{{"source":{{"navidrome":"s1"}},"cover_art":""}},
            {{"source":{{"navidrome":"s2"}},"cover_art":"a\u0007b"}},
            {{"source":{{"navidrome":"s3"}},"cover_art":"{}"}}]}}"#,
            "x".repeat(MAX_METADATA_CHARS + 1)
        );
        let (session, skipped) = decode(bad.as_bytes()).unwrap();
        assert_eq!(skipped, 0);
        assert!(session.tracks.iter().all(|t| t.cover_art.is_none()));
        // Saved without one, the field is left out, so the next load falls
        // back to the song id (Navidrome sets `coverArt` on every song, so
        // this only affects other servers, where no art shows either way).
        let json = encode(&session).unwrap();
        assert!(!String::from_utf8_lossy(&json).contains("cover_art"));
        let (again, _) = decode(&json).unwrap();
        assert_eq!(again.tracks[0].cover_art.as_deref(), Some("s1"));
    }

    #[test]
    fn genres_are_optional_within_version_1() {
        // A version 1 file written before `genres` existed: none.
        let old = br#"{"version":1,"volume":50,"repeat":"off","current":0,
            "queue":[{"source":{"local":"/music/a.flac"},"title":"A"},
            {"source":{"navidrome":"s"},"title":"B"}]}"#;
        let (session, skipped) = decode(old).unwrap();
        assert_eq!(skipped, 0);
        assert!(session.tracks.iter().all(|t| t.genres.is_empty()));
        // Empty: left out of the file, which stays version 1.
        let json = String::from_utf8(encode(&session).unwrap()).unwrap();
        assert!(!json.contains("genres"), "{json}");
        assert!(json.contains(r#""version":1"#), "{json}");
        // Present: kept in order through a round trip (the remote sample
        // track has none, so it writes none).
        let json = String::from_utf8(encode(&sample()).unwrap()).unwrap();
        assert!(
            json.contains(r#""genres":["Rock","Progressive Rock"]"#),
            "{json}"
        );
        assert_eq!(json.matches("genres").count(), 2, "{json}");
        let loaded = decode(json.as_bytes()).unwrap().0;
        assert_eq!(loaded.tracks[0].genres, ["Rock", "Progressive Rock"]);
        assert_eq!(loaded, sample());
        // A saved list is cleaned and capped like tags, but not split
        // again.
        let many: Vec<String> = (0..40).map(|i| format!(r#""g{i}""#)).collect();
        let edited = format!(
            r#"{{"version":1,"volume":50,"repeat":"off","current":null,
            "queue":[{{"source":{{"navidrome":"s"}},"genres":[" AC/DC ","ac/dc",""]}},
            {{"source":{{"navidrome":"t"}},"genres":[{}]}}]}}"#,
            many.join(",")
        );
        let (session, _) = decode(edited.as_bytes()).unwrap();
        assert_eq!(session.tracks[0].genres, ["AC/DC"]);
        assert_eq!(session.tracks[1].genres.len(), crate::model::MAX_GENRES);
    }

    #[test]
    fn the_active_mix_is_optional_within_version_1_and_read_leniently() {
        use crate::mix::{Ingredient, Mix, MixId, MixSource};
        // Without a mix (an older file, or none active): left out.
        let json = String::from_utf8(encode(&sample()).unwrap()).unwrap();
        assert!(!json.contains("\"mix\""), "{json}");
        // A saved mix by id, a quick mix by recipe: both round-trip.
        let saved = Session {
            mix: Some(SessionMix::Saved(MixId::parse("0123abcd0123abcd").unwrap())),
            ..sample()
        };
        let json = encode(&saved).unwrap();
        assert!(String::from_utf8_lossy(&json).contains(r#""version":1"#));
        assert_eq!(decode(&json).unwrap().0, saved);
        let quick = Mix::new(
            "Quick mix",
            MixSource::Navidrome {
                server: "00c36aa1074c465c".into(),
            },
            vec![
                Ingredient::Genre {
                    name: "Prog Rock".into(),
                },
                Ingredient::Album {
                    artist: "Yes".into(),
                    name: "Fragile".into(),
                    id: Some("al-1".into()),
                },
            ],
        )
        .unwrap();
        let quick = Session {
            mix: Some(SessionMix::Quick(quick)),
            ..sample()
        };
        assert_eq!(decode(&encode(&quick).unwrap()).unwrap().0, quick);
        // An unusable mix is dropped; the queue is kept.
        for value in [
            r#""x""#,
            r#"{"saved":"bad id!"}"#,
            r#"{"saved":"a","quick":{}}"#,
            r#"{"quick":{"id":"a","name":" ","source":{"kind":"local"},"ingredients":[{"kind":"genre","name":"Rock"}]}}"#,
            r#"{"other":1}"#,
        ] {
            let text = format!(
                r#"{{"version":1,"volume":50,"repeat":"off","current":0,"queue":[{{"source":{{"local":"/m/a.flac"}}}}],"mix":{value}}}"#
            );
            let (session, _) = decode(text.as_bytes()).unwrap();
            assert_eq!(session.mix, None, "{value}");
            assert_eq!(session.tracks.len(), 1, "{value}");
        }
    }

    #[test]
    fn autoplay_is_optional_within_version_1_and_read_leniently() {
        use crate::mix::{Ingredient, Mix, MixSource};
        // Off and no seed (an older file, or autoplay unused): left out.
        let json = String::from_utf8(encode(&sample()).unwrap()).unwrap();
        assert!(!json.contains("autoplay"), "{json}");
        let old = br#"{"version":1,"volume":50,"repeat":"off","current":null,"queue":[]}"#;
        let (session, _) = decode(old).unwrap();
        assert_eq!(session.autoplay, AutoplayMode::Off);
        assert_eq!(session.autoplay_seed, None);
        // The mode, a seed and an autoplay mix round-trip, still version 1.
        let server = "00c36aa1074c465c";
        let source = MixSource::Navidrome {
            server: server.into(),
        };
        let seed = AutoplaySeed::from_parts(
            source.clone(),
            Some(Ingredient::Artist {
                name: "Yes".into(),
                id: Some("ar-1".into()),
            }),
            vec![
                Ingredient::Genre {
                    name: "Prog Rock".into(),
                },
                Ingredient::Genre {
                    name: "Rock".into(),
                },
            ],
            vec![
                TrackSource::Navidrome {
                    song_id: "s1".into(),
                },
                TrackSource::Navidrome {
                    song_id: "s2".into(),
                },
            ],
            false,
        )
        .unwrap();
        let mix = Mix::new(
            "Autoplay: Yes",
            source,
            vec![Ingredient::Artist {
                name: "Yes".into(),
                id: Some("ar-1".into()),
            }],
        )
        .unwrap();
        for autoplay in [AutoplayMode::Artist, AutoplayMode::Genre] {
            let session = Session {
                autoplay,
                autoplay_seed: Some(seed.clone()),
                mix: Some(SessionMix::Autoplay(mix.clone())),
                ..sample()
            };
            let json = encode(&session).unwrap();
            let text = String::from_utf8_lossy(&json);
            assert!(text.contains(r#""version":1"#), "{text}");
            assert!(text.contains(r#""mix":{"autoplay":"#), "{text}");
            assert_eq!(decode(&json).unwrap().0, session);
        }
        // A local seed without an artist.
        let local = AutoplaySeed::from_parts(
            MixSource::Local,
            None,
            vec![Ingredient::Genre {
                name: "Jazz".into(),
            }],
            vec![TrackSource::Local {
                path: "/m/a.flac".into(),
            }],
            false,
        )
        .unwrap();
        let session = Session {
            autoplay_seed: Some(local.clone()),
            ..sample()
        };
        let json = String::from_utf8(encode(&session).unwrap()).unwrap();
        assert!(!json.contains("spent"), "{json}");
        assert_eq!(decode(json.as_bytes()).unwrap().0, session);
        // A spent seed stays spent, so it never retries after a restart.
        let mut spent = local;
        let mut player = Player::new();
        player.restore(vec![], None, RepeatMode::Off, 50);
        assert!(
            spent
                .start_navidrome(
                    AutoplayMode::Artist,
                    &crate::navidrome::Client::new(
                        crate::navidrome::client::parse_base_url("http://127.0.0.1:9").unwrap(),
                        "me".into(),
                        crate::navidrome::Password::new("x".into()),
                    )
                    .unwrap(),
                    &player,
                )
                .is_err()
        );
        assert!(spent.is_spent());
        let session = Session {
            autoplay_seed: Some(spent),
            ..sample()
        };
        let json = String::from_utf8(encode(&session).unwrap()).unwrap();
        assert!(json.contains(r#""spent":true"#), "{json}");
        let restored = decode(json.as_bytes()).unwrap().0.autoplay_seed.unwrap();
        assert!(restored.is_spent());
        // An unknown mode is off; an unusable seed is dropped, an unusable
        // part of one only drops itself; the queue is kept.
        let base = r#""version":1,"volume":50,"repeat":"off","current":0,"queue":[{"source":{"local":"/m/a.flac"}}]"#;
        for (value, mode) in [
            (r#""shuffle""#, AutoplayMode::Off),
            ("3", AutoplayMode::Off),
            (r#""genre""#, AutoplayMode::Genre),
        ] {
            let text = format!(r#"{{{base},"autoplay":{value}}}"#);
            let (session, _) = decode(text.as_bytes()).unwrap();
            assert_eq!(session.autoplay, mode, "{value}");
            assert_eq!(session.tracks.len(), 1, "{value}");
        }
        for value in [
            r#""x""#,
            r#"{"source":{"kind":"local"}}"#,
            r#"{"source":{"kind":"navidrome","server":"https://x"},"genres":["Rock"]}"#,
            r#"{"source":{"kind":"other"},"genres":["Rock"]}"#,
            r#"{"source":{"kind":"local"},"genres":[" ", 3]}"#,
        ] {
            let text = format!(r#"{{{base},"autoplay_seed":{value}}}"#);
            let (session, _) = decode(text.as_bytes()).unwrap();
            assert_eq!(session.autoplay_seed, None, "{value}");
            assert_eq!(session.tracks.len(), 1, "{value}");
        }
        let text = format!(
            r#"{{{base},"autoplay_seed":{{"source":{{"kind":"local"}},"artist":{{"name":7}},"genres":["Jazz",1],"played":[{{"local":"relative.flac"}},{{"local":"/m/a.flac"}},{{"navidrome":""}},"x"]}}}}"#
        );
        let (session, _) = decode(text.as_bytes()).unwrap();
        let seed = session.autoplay_seed.unwrap();
        assert_eq!(seed.artist_name(), None);
        assert_eq!(seed.played().len(), 1);
        // An autoplay mix that cannot be used is dropped like any mix.
        let text = format!(r#"{{{base},"mix":{{"autoplay":{{"id":"a"}}}}}}"#);
        assert_eq!(decode(text.as_bytes()).unwrap().0.mix, None);
    }

    #[test]
    fn the_visualizer_setting_is_optional_within_version_1() {
        // A version 1 file written before the setting existed: off.
        let old = br#"{"version":1,"volume":50,"repeat":"off","current":null,"queue":[]}"#;
        let (session, _) = decode(old).unwrap();
        assert!(!session.visualizer);
        // Off: left out of the file, which is then what older builds wrote.
        let json = String::from_utf8(encode(&session).unwrap()).unwrap();
        assert!(!json.contains("visualizer"), "{json}");
        assert!(json.contains(r#""version":1"#), "{json}");
        // On: kept through a round trip, still version 1.
        let on = Session {
            visualizer: true,
            ..Session::default()
        };
        let json = encode(&on).unwrap();
        let text = String::from_utf8_lossy(&json);
        assert!(text.contains(r#""visualizer":true"#), "{text}");
        assert!(text.contains(r#""version":1"#), "{text}");
        assert_eq!(decode(&json).unwrap().0, on);
        // Not a bool: off, and the rest of the session is kept.
        for value in [
            r#""yes""#,
            "1",
            "-1",
            "0.5",
            "null",
            "[true, [1, {}]]",
            r#"{"on": true}"#,
        ] {
            let text = format!(
                r#"{{"version":1,"volume":50,"repeat":"all","current":0,"queue":[{{"source":{{"local":"/m/a.flac"}}}}],"visualizer":{value}}}"#
            );
            let (session, skipped) =
                decode(text.as_bytes()).unwrap_or_else(|e| panic!("{value}: {e}"));
            assert!(!session.visualizer, "{value}");
            assert_eq!((session.tracks.len(), skipped), (1, 0), "{value}");
            assert_eq!(session.repeat, RepeatMode::All, "{value}");
        }
        // Malformed JSON is still malformed.
        let broken =
            br#"{"version":1,"volume":50,"repeat":"off","current":null,"queue":[],"visualizer":[}"#;
        assert!(decode(broken).is_err());
    }

    #[test]
    fn missing_file_is_an_empty_session() {
        let dir = tempfile::tempdir().unwrap();
        let (session, outcome) = load(&state_path(&dir));
        assert_eq!(outcome, LoadOutcome::Missing);
        assert_eq!(session, Session::default());
    }

    #[test]
    fn atomic_write_is_private_and_leaves_no_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = state_path(&dir);
        save(&path, &sample()).unwrap();
        save(&path, &sample()).unwrap();
        assert_eq!(entries(path.parent().unwrap()), ["state.json"]);
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn failed_save_leaves_the_old_file_and_no_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = state_path(&dir);
        save(&path, &sample()).unwrap();
        // The target is now a non-empty directory: rename fails.
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        fs::write(path.join("x"), "keep").unwrap();
        assert!(save(&path, &sample()).is_err());
        assert_eq!(entries(path.parent().unwrap()), ["state.json"]);
        assert_eq!(fs::read_to_string(path.join("x")).unwrap(), "keep");
    }

    #[test]
    fn file_never_contains_urls_or_credentials() {
        let json = String::from_utf8(encode(&sample()).unwrap()).unwrap();
        let value: Value = serde_json::from_str(&json).unwrap();
        let keys: Vec<&String> = value.as_object().unwrap().keys().collect();
        // version, volume, repeat, current, queue and (on) visualizer.
        assert_eq!(keys.len(), 6, "{keys:?}");
        for needle in ["http", "token", "password", "salt", "server", "url"] {
            assert!(!json.to_lowercase().contains(needle), "{needle}: {json}");
        }
        assert!(json.contains(r#"{"navidrome":"song-42"}"#), "{json}");
        assert!(json.contains(r#"{"local":"/music/c.mp3"}"#), "{json}");
        assert!(json.contains(r#""repeat":"one""#), "{json}");
        assert!(json.contains(r#""duration_ms":183250"#), "{json}");
    }

    /// Loads `content`; asserts it was moved aside unchanged and returns
    /// the kept file's name.
    fn rejected(content: &[u8]) -> (Session, LoadOutcome, String) {
        let dir = tempfile::tempdir().unwrap();
        let path = state_path(&dir);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, content).unwrap();
        let (session, outcome) = load(&path);
        assert!(!path.exists(), "moved aside");
        let LoadOutcome::Rejected {
            kept_as: Some(kept),
            ..
        } = &outcome
        else {
            panic!("{outcome:?}");
        };
        assert_eq!(fs::read(kept).unwrap(), content, "kept unchanged");
        let name = kept.file_name().unwrap().to_string_lossy().into_owned();
        (session, outcome, name)
    }

    #[test]
    fn invalid_files_are_kept_as_bad_and_start_empty() {
        let cases: [&[u8]; 7] = [
            b"",
            b"{not json",
            b"[]",
            br#"{"version": 1}"#,
            br#"{"version": 1, "volume": 50, "repeat": "sideways", "current": null, "queue": []}"#,
            br#"{"version": 1, "volume": 50, "repeat": "off", "current": null, "queue": [{"source": {"ftp": "x"}}]}"#,
            b"\xff\xfe",
        ];
        for content in cases {
            let (session, outcome, name) = rejected(content);
            assert_eq!(session, Session::default());
            assert!(name.starts_with("state.json.bad."), "{name}");
            let LoadOutcome::Rejected { reason, .. } = outcome else {
                unreachable!()
            };
            assert!(
                !reason.contains("sideways") && !reason.contains("ftp"),
                "{reason}"
            );
        }
    }

    #[test]
    fn unknown_version_is_rejected() {
        let (_, outcome, _) = rejected(
            br#"{"version": 2, "volume": 50, "repeat": "off", "current": null, "queue": []}"#,
        );
        assert!(
            matches!(&outcome, LoadOutcome::Rejected { reason, .. } if reason == "unknown version 2"),
            "{outcome:?}"
        );
    }

    #[test]
    fn non_regular_files_are_rejected_without_reading() {
        let dir = tempfile::tempdir().unwrap();
        let path = state_path(&dir);
        fs::create_dir_all(&path).unwrap();
        let (session, outcome) = load(&path);
        assert_eq!(session, Session::default());
        let LoadOutcome::Rejected {
            kept_as: Some(kept),
            reason,
        } = outcome
        else {
            panic!("{outcome:?}");
        };
        assert_eq!(reason, "not a regular file");
        assert!(kept.is_dir());

        // A FIFO with no writer must not block startup.
        let c_path = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: a valid NUL-terminated path; mkfifo has no other effects.
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
        let (session, outcome) = load(&path);
        assert_eq!(session, Session::default());
        assert!(
            matches!(&outcome, LoadOutcome::Rejected { reason, kept_as: Some(_) } if reason == "not a regular file"),
            "{outcome:?}"
        );
    }

    #[test]
    fn earlier_bad_files_are_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = state_path(&dir);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut kept = Vec::new();
        for content in ["first", "second", "third"] {
            fs::write(&path, content).unwrap();
            let (_, outcome) = load(&path);
            let LoadOutcome::Rejected {
                kept_as: Some(bad), ..
            } = outcome
            else {
                panic!("{outcome:?}");
            };
            assert_eq!(fs::read_to_string(&bad).unwrap(), content);
            kept.push(bad);
        }
        kept.sort();
        kept.dedup();
        assert_eq!(kept.len(), 3, "{kept:?}");
        for bad in &kept {
            assert!(bad.exists());
        }
    }

    #[test]
    fn restore_reports_a_rejected_file_by_name_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = state_path(&dir);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "nope").unwrap();
        let restored = restore(Some(path.clone()));
        assert_eq!(restored.session, Session::default());
        assert_eq!(restored.save_path, Some(path.clone()));
        let notice = restored.notice.unwrap();
        assert!(
            notice.starts_with("Saved queue could not be read; kept as state.json.bad."),
            "{notice}"
        );
        assert!(!notice.contains('/'), "no directories: {notice}");

        // Fine or missing files: no notice.
        assert_eq!(restore(Some(path.clone())).notice, None);
        save(&path, &sample()).unwrap();
        let restored = restore(Some(path.clone()));
        assert_eq!(restored.notice, None);
        assert_eq!(restored.session, sample());
        assert_eq!(restore(None).save_path, None);
    }

    #[test]
    fn saving_is_disabled_when_the_bad_file_cannot_be_kept() {
        // SAFETY: geteuid has no preconditions.
        if unsafe { libc::geteuid() } == 0 {
            return; // root ignores the permissions this test relies on
        }
        let dir = tempfile::tempdir().unwrap();
        let path = state_path(&dir);
        let parent = path.parent().unwrap().to_path_buf();
        fs::create_dir_all(&parent).unwrap();
        fs::write(&path, "nope").unwrap();
        fs::set_permissions(&parent, Permissions::from_mode(0o500)).unwrap();
        let restored = restore(Some(path.clone()));
        fs::set_permissions(&parent, Permissions::from_mode(0o700)).unwrap();
        assert_eq!(restored.save_path, None);
        assert_eq!(
            restored.notice.as_deref(),
            Some("Saved queue could not be read; saving is off for this session")
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), "nope", "left in place");
    }

    #[test]
    fn hostile_entries_are_capped_or_skipped() {
        let huge = "é".repeat(100_000);
        let mut queue = vec![
            serde_json::json!({"source": {"local": "relative/x.flac"}, "title": "rel"}),
            serde_json::json!({"source": {"local": "/m/nul\u{0}.flac"}}),
            serde_json::json!({"source": {"local": format!("/{}", "a".repeat(5000))}}),
            serde_json::json!({"source": {"navidrome": ""}}),
            serde_json::json!({"source": {"navidrome": "a\nb"}}),
            serde_json::json!({"source": {"navidrome": "x".repeat(600)}}),
            serde_json::json!({"source": {"local": "/m/ok.flac"}, "title": huge, "artist": huge,
                               "duration_ms": u64::MAX}),
        ];
        queue.push(serde_json::json!({"source": {"navidrome": "s1"}}));
        let file = serde_json::json!({
            "version": 1, "volume": 999, "repeat": "all", "current": 7, "queue": queue,
            "extra": "ignored"
        });
        let (session, skipped) = decode(file.to_string().as_bytes()).unwrap();
        assert_eq!(skipped, 6);
        assert_eq!(session.volume, MAX_VOLUME);
        assert_eq!(session.repeat, RepeatMode::All);
        assert_eq!(session.tracks.len(), 2);
        assert_eq!(session.current, Some(1), "index follows skipped entries");
        assert_eq!(session.tracks[0].title.chars().count(), MAX_METADATA_CHARS);
        assert_eq!(
            session.tracks[0].artist.as_ref().unwrap().chars().count(),
            MAX_METADATA_CHARS
        );
        assert_eq!(session.tracks[1].title, crate::model::UNKNOWN_TITLE);
    }

    #[test]
    fn queue_is_capped_and_current_beyond_the_cap_is_dropped() {
        let n = MAX_QUEUE_ENTRIES + 5;
        let queue: Vec<Value> = (0..n)
            .map(|i| serde_json::json!({"source": {"local": format!("/m/{i}.flac")}}))
            .collect();
        let file = serde_json::json!({
            "version": 1, "volume": 50, "repeat": "off", "current": n - 1, "queue": queue
        });
        let (session, skipped) = decode(file.to_string().as_bytes()).unwrap();
        assert_eq!(session.tracks.len(), MAX_QUEUE_ENTRIES);
        assert_eq!(skipped, 5);
        assert_eq!(session.current, None);
        assert_eq!(session.tracks.last().unwrap().title, "9999");
        // Entries beyond the cap are skipped unparsed, whatever they hold.
        let mut queue: Vec<Value> = (0..MAX_QUEUE_ENTRIES)
            .map(|i| serde_json::json!({"source": {"local": format!("/m/{i}.flac")}}))
            .collect();
        queue.push(serde_json::json!({"not": ["an", {"entry": 1}]}));
        queue.push(serde_json::json!(42));
        let file = serde_json::json!({
            "version": 1, "volume": 50, "repeat": "off", "current": 0, "queue": queue
        });
        let (session, skipped) = decode(file.to_string().as_bytes()).unwrap();
        assert_eq!(session.tracks.len(), MAX_QUEUE_ENTRIES);
        assert_eq!(skipped, 2);
        assert_eq!(session.current, Some(0));
        // An out-of-range index is just no current entry.
        let file = r#"{"version": 1, "volume": 50, "repeat": "off", "current": 3, "queue": []}"#;
        assert_eq!(decode(file.as_bytes()).unwrap().0.current, None);
    }

    #[test]
    fn unrepresentable_paths_are_left_out_of_the_file() {
        use std::os::unix::ffi::OsStrExt;
        let odd = std::ffi::OsStr::from_bytes(b"/m/\xff.flac");
        let session = Session {
            current: Some(2),
            tracks: vec![
                local("/m/a.flac", "A"),
                Track::local(odd.into(), TrackMetadata::default()),
                local("/m/c.flac", "C"),
            ],
            ..Session::default()
        };
        let (decoded, _) = decode(&encode(&session).unwrap()).unwrap();
        assert_eq!(decoded.tracks.len(), 2);
        assert_eq!(decoded.current, Some(1));
        assert_eq!(decoded.tracks[1].title, "C");
    }

    #[test]
    fn snapshot_of_a_player() {
        let mut player = Player::new();
        let cmds = player.restore(sample().tracks, Some(2), RepeatMode::All, 70);
        assert_eq!(cmds.len(), 1);
        let session = Session::from_player(&player);
        assert_eq!(session.current, Some(2));
        assert_eq!(session.volume, 70);
        assert_eq!(session.repeat, RepeatMode::All);
        assert_eq!(session.tracks, sample().tracks);
        assert!(!session.visualizer, "the application's setting");
    }
}
