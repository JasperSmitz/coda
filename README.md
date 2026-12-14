# Coda

A keyboard-first terminal music player for your local files and a personal [Navidrome](https://www.navidrome.org) (Subsonic/OpenSubsonic) server, with one queue for both. Written in Rust; playback through [mpv](https://mpv.io).

This repository holds one engine and two frontends that use it:
- **`coda`**, the terminal player (this README);
- **Coda App**, a desktop app built with Tauri ([`apps/coda-gui/README.md`](apps/coda-gui/README.md)).

They share the config file and the Navidrome password in the OS keychain; each keeps its own session.

**Status:** the terminal player is at 1.0. Milestones M1–M10 are done; see [`docs/ROADMAP.md`](docs/ROADMAP.md) and [`CHANGELOG.md`](CHANGELOG.md).

## Features
- **Play in context.** Enter plays an album or playlist from the selected track. `s` plays it shuffled, and that includes all of an artist's tracks, a local genre's tracks (up to the queue cap) or up to 500 random songs of a Navidrome genre. "Shuffle all" plays your whole library.
- **Mixes:** endless, balanced shuffles of genres, artists and albums. Play the mixes saved in Coda's desktop app, or mark rows with `m` and press `M` for a quick mix. See [Mixes](docs/USAGE.md#mixes).
- **Autoplay:** `u` turns it on. When an album or artist you played runs out, the queue goes on with more of the same artist, or of the same genres. See [Autoplay](docs/USAGE.md#autoplay).
- **Local library:** browse by playlists (`.m3u`/`.m3u8`), folders, artists, albums or genres. The scan runs in the background.
- **Navidrome:**
  - browse playlists, artists, albums (six sort orders) and genres;
  - stream into the same queue as local tracks;
  - scrobble plays;
  - create, rename, reorder and delete your playlists.
- **Setup:** a first run in the terminal, with the password stored in the macOS Keychain or the Linux Secret Service. You can connect or change Navidrome later without restarting.
- **Gapless playback:** consecutive tracks play without a pause, local files and Navidrome streams alike (the next stream is fetched ahead).
- **Session:** the queue, volume, repeat mode, autoplay and visualizer are restored at the next launch.
- **Visualizer:** an optional spectrum and level meter, in step with what you hear.
- **Cover art:** the cover of the track you hear, in the now-playing bar: a real image in Ghostty and Kitty, colour blocks in other terminals. From the file's tags or its folder, or from Navidrome (cached on disk). See [Cover art](docs/USAGE.md#cover-art).
- **Now playing screen:** `f` swaps the lists for the cover with the title, the timeline and the visualizer beside it (or below it in narrow windows). See [Now playing screen](docs/USAGE.md#now-playing-screen).
- **Privacy:** logs never contain passwords, tokens, stream URLs, file paths or track titles.

## Requirements
- Linux or macOS (Windows is not supported)
- Rust 1.89 or newer, to build from source
- [mpv](https://mpv.io) 0.33 or newer, on `PATH`
- To store a Navidrome password on Linux: a running Secret Service (GNOME Keyring or KWallet). Building needs no D-Bus headers or OpenSSL.

```sh
# Install mpv
sudo pacman -S mpv        # Arch Linux
sudo apt install mpv      # Debian/Ubuntu
brew install mpv          # macOS (Homebrew)

# Build and install Coda (puts `coda` in ~/.cargo/bin)
cargo install --locked --path crates/coda-tui
```

### Install a release
Each [GitHub release](https://github.com/JasperSmitz/coda/releases) has a `coda-<version>-<target>.tar.gz` for Linux (`x86_64`, `aarch64`) and macOS (`aarch64-apple-darwin` for Apple silicon, `x86_64-apple-darwin` for Intel), with a `.sha256` beside it. mpv is still needed.

**macOS:** the binaries are not signed or notarised, so macOS says it "can't verify" a `coda` downloaded in a browser. Remove the quarantine flag once after installing: `xattr -d com.apple.quarantine ~/.local/bin/coda`. Alternatively, open it once, then choose **Open Anyway** in System Settings → Privacy & Security. Downloads made with `curl`, as below, are not quarantined.

```sh
v=1.0.0 t=aarch64-apple-darwin   # pick your version and target
curl -LO https://github.com/JasperSmitz/coda/releases/download/v$v/coda-$v-$t.tar.gz
curl -LO https://github.com/JasperSmitz/coda/releases/download/v$v/coda-$v-$t.tar.gz.sha256
shasum -a 256 -c coda-$v-$t.tar.gz.sha256
tar -xzf coda-$v-$t.tar.gz
mkdir -p ~/.local/bin && install -m 755 coda-$v-$t/coda ~/.local/bin/   # or any folder on PATH
```

**Linux:** the binaries are built on Ubuntu 24.04 (glibc 2.39). If one does not start on an older system, build from source.

## Repository layout

| Path | What it is |
|---|---|
| `crates/coda-core` | The engine (lib `coda_core`): queue, player, mpv playback, local library, Navidrome client, session, config, cover art, setup and settings state. No UI code. |
| `crates/coda-tui` | The terminal player: package `coda-tui`, binary `coda` (Ratatui + Crossterm). |
| `apps/coda-gui` | The desktop app: React + TypeScript in `src/`, the Tauri backend (package `coda-app`) in `src-tauri/`. |

One Cargo workspace and one `Cargo.lock` at the root. The frontends depend on `coda-core` and never on each other. See [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md).

## Building from source
Each frontend builds on its own.

**Terminal player** (needs only Rust and mpv):

```sh
cargo run -p coda-tui -- ~/Music              # run from the checkout
cargo install --locked --path crates/coda-tui # install `coda` to ~/.cargo/bin
```

**Desktop app** (also needs Node 22+, pnpm and the [Tauri prerequisites](https://tauri.app/start/prerequisites/); on Linux e.g. `webkit2gtk-4.1`):

```sh
cd apps/coda-gui
pnpm install
pnpm tauri dev                                              # run in development
pnpm tauri build --no-bundle -- --profile release-gui       # release binary: ../../target/release-gui/coda-app
```

Release builds of the app use the `release-gui` Cargo profile (LTO, `panic = "abort"`, which its mpv cleanup relies on); always pass `-- --profile release-gui`. Bundles (deb, AppImage, rpm, dmg) and the Arch package are described in [`apps/coda-gui/README.md`](apps/coda-gui/README.md).

## Getting started

```sh
coda
```

On the first run, Coda asks for two optional sources:
1. **A local music folder.** `~/Music` is suggested when it exists.
2. **A Navidrome server:** its URL, your username and your password.

Coda tests the connection, stores the password in the OS keychain and saves the config. If you skip both, nothing is saved and Coda asks again next time.

| Command | What it does |
|---|---|
| `coda --setup` | Change the folder or the server later. |
| `O` (in the app) | Open Settings: connect, edit or disconnect Navidrome while music keeps playing. |
| `coda ~/Music` | Play a folder directly, without setup. `CODA_MUSIC_DIR=~/Music coda` does the same. |

## Keys
Press `?` in Coda for the full list.

| Key | Library | Queue |
|---|---|---|
| `j` `k` / `↓` `↑` | move | move |
| `l` `→` / `h` `←` `Backspace` | open / go back | — |
| `Enter` | play in context (replaces the queue) | play this entry |
| `s` | play shuffled (replaces the queue) | shuffle the upcoming entries |
| `a` / `A` | add to the queue / play next | — |
| `D` | remove from a playlist; on a playlist, delete it (asks y/n) | remove |
| `J` `K` | move a song in a playlist (`w` saves, `Esc` discards) | move |
| `/` | search | — |
| `o` / `R` | sort albums / reload (Navidrome) | — |
| `P` / `N` / `e` | add to a playlist / new playlist / rename | — |
| `m` / `M` | mark a genre, artist or album / play the marked ones as a mix | — |
| `S` / `g` / `C C` | — | save as a playlist / jump to current / clear |

| Key | Anywhere |
|---|---|
| `Space` | pause |
| `<` `>` | previous / next track |
| `,` `.` | seek 5 s back / forward |
| `+` `-` | volume |
| `r` | repeat: off, all, one |
| `u` | autoplay: off, artist, genre |
| `v` | visualizer |
| `f` | Now playing screen (`f` or `Esc` goes back) |
| `1` `2` | local / Navidrome library (from the Now playing screen too) |
| `Tab` | switch between library and queue |
| `O` / `?` / `q` | settings / help / quit |

**How Enter works:**
- **On a track:** it plays the album, playlist, folder or search results the track is shown in, starting at that track. The earlier tracks come before it, so `<` goes back through them.
- **On an album or playlist:** it plays it from the start.
- **On an artist, genre or folder:** it opens it.

The queue is temporary: `a` and `A` add to it, and a playlist is how you keep one. Navidrome tracks are marked `☁` in the queue.

## Configuration
Setup writes `~/.config/coda/config.toml` (or `$XDG_CONFIG_HOME/coda/config.toml`; `CODA_CONFIG` points elsewhere). You can also write it yourself:

```toml
music_dir = "~/Music"

[navidrome]
url = "https://music.example.org"
username = "me"
password_keychain = true   # the password is in the OS keychain (written by setup)
scrobble = true            # report plays to Navidrome (default)
# Or, instead of password_keychain (at most one of the three):
# password_command = ["pass", "show", "navidrome"]   # argv, no shell
# password = "..."                                    # only if the file is chmod 600

[ui]
cover_art = true           # cover art in the bar and on the Now playing screen (default); false turns it off
```

`CODA_NAVIDROME_URL`, `CODA_NAVIDROME_USER` and `CODA_NAVIDROME_PASSWORD` override the file.

**Files:**

| File | Where |
|---|---|
| Session (queue, volume, repeat, autoplay, visualizer) | `$XDG_STATE_HOME/coda/state.json` |
| Log | `$XDG_STATE_HOME/coda/coda.log` |
| Navidrome covers (about 100 MB at most: 50 MB for the bar's, 50 MB for the Now playing screen's in `large/`; safe to delete) | `$XDG_CACHE_HOME/coda/covers/` |

`XDG_STATE_HOME` defaults to `~/.local/state`, `XDG_CACHE_HOME` to `~/.cache`. Set `CODA_LOG=debug` for more detail in the log.

**Backups:** when Coda replaces a config file it didn't write itself, it keeps the old one as `config.toml.bak.<time>`. **If that file held a plaintext `password`, so does the backup: delete it once you no longer need it.**

## More detail
- [`docs/USAGE.md`](docs/USAGE.md): the details of setup, settings, the keychain, playlist editing (including how Navidrome-hidden entries are handled), the local playlist rules, and limits.
- [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md): how Coda is built (workspace, engine, terminal frontend).
- [`apps/coda-gui/README.md`](apps/coda-gui/README.md): the desktop app.
- [`docs/ROADMAP.md`](docs/ROADMAP.md): what's done and what's next.
- [`CHANGELOG.md`](CHANGELOG.md): what changed in each release; [`docs/RELEASING.md`](docs/RELEASING.md): how to make one.

## License
MIT
