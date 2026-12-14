//! Draws the [`App`] with Ratatui: Library and Queue panels, the
//! now-playing bar (with the cover art and the visualizer when shown), or
//! instead of those the Now playing screen (`crate::ui::now_playing`), the
//! status line, the help overlay, the playlist picker and name prompt, and
//! the Settings overlay (`crate::ui::settings`).
//!
//! Untrusted names (tags, file names, server responses, the search input)
//! are sanitised and truncated by display width, so control characters and
//! wide characters cannot break the layout.

use std::time::{Duration, Instant};

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, LineGauge, List, ListItem, ListState, Paragraph, Widget};
use unicode_width::UnicodeWidthStr;

use crate::app::{
    App, Connection, Focus, LocalSearch, NAVIDROME_NOT_CONFIGURED, NO_LOCAL_LIBRARY,
    PRESS_ENTER_TO_CONNECT, ScanState, Source, autoplay_label, count,
};
use crate::ui::cover::{ArtFrame, ArtPainter, Graphics, RESIZE_SETTLE, area_pixels};
use crate::ui::{help, now_playing, settings};
use coda_core::library::browse::{Row as LocalRow, View as LocalView};
use coda_core::library::{Library, LocalPlaylist};
use coda_core::mix::{Ingredient, Marks, Mix};
use coda_core::model::Track;
use coda_core::model::thousands;
use coda_core::navidrome::browse::{Browser, Load, More, NEW_PLAYLIST_ROW, Picker, Resource, Row};
use coda_core::player::{PlaybackStatus, RepeatMode};

/// Below this width only the focused panel is shown.
pub const NARROW_WIDTH: u16 = 60;
const HIGHLIGHT_SYMBOL: &str = "> ";
const NOW_PLAYING_HEIGHT: u16 = 4;
/// The now-playing bar's height with art and without the visualizer:
/// title, artist · album, a blank row and progress, beside the art.
pub const ART_BAR_HEIGHT: u16 = 6;
/// The art hides rather than leave the bar's text fewer columns than this.
const MIN_TEXT_WITH_ART: u16 = 30;
/// Rows the visualizer adds to the now-playing bar.
pub const VISUALIZER_HEIGHT: u16 = 3;
/// Smaller terminals do not show the visualizer, so the panels keep room.
pub const VISUALIZER_MIN_SCREEN: (u16, u16) = (20, 16);
/// Bands at their narrowest: one column each, one apart.
const NARROW_BANDS_WIDTH: u16 = 13;
/// From this visualizer width the bars spread across the area, more of
/// them than there are bands ([`coda_core::visualizer::spread_bands`]).
const WIDE_VISUALIZER: u16 = 42;
/// The level meter is left out when it would be narrower than this.
const MIN_METER_WIDTH: u16 = 6;
const WIDEST_METER: u16 = 24;
/// Vertical bar cells from 1/8 to 8/8 full.
const VERTICAL_EIGHTHS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
/// Horizontal bar cells from 1/8 to 8/8 full.
const HORIZONTAL_EIGHTHS: [char; 8] = ['▏', '▎', '▍', '▌', '▋', '▊', '▉', '█'];
/// Marks tracks streamed from Navidrome in the queue and now-playing bar.
/// U+2601 has no emoji presentation by default, so terminals draw it as a
/// one-column text glyph (and `unicode-width` agrees).
pub const REMOTE_MARKER: &str = "☁";
/// Marks a genre, artist or album row marked for a quick mix (`m`). One
/// column wide, like [`REMOTE_MARKER`].
pub const MARK_MARKER: &str = "✓";
/// What an empty Mixes view says.
pub const NO_MIXES: &str =
    "No saved mixes (make them in Coda's desktop app; m marks rows for a quick mix)";
const SEARCH_PROMPT: &str = "Search: ";
/// Shown right-aligned on the search input line when it fits.
const SEARCH_HINT: &str = "Enter search · Esc cancel";
/// Below the playlist name input.
const PROMPT_HINT: &str = "Enter save · Esc cancel (empty name cancels)";
/// Hint under a y/n question.
const CONFIRM_HINT: &str = "y delete · any other key cancels";
/// The progress line's played part, in the bar and on the Now playing
/// screen.
pub const TIMELINE_PLAYED: Style = Style::new().fg(Color::Cyan);
/// The progress line's remaining part.
pub const TIMELINE_LEFT: Style = Style::new().fg(Color::DarkGray);
/// Secondary text: the default foreground, dimmed. Unlike bright black it
/// stays readable in every terminal theme.
pub const DIM_TEXT: Style = Style::new().add_modifier(Modifier::DIM);
/// Widest the picker and prompt boxes get.
const DIALOG_WIDTH: u16 = 60;

/// Widget state that persists between frames: the first visible row of
/// each panel, so the view does not jump between frames.
#[derive(Debug, Default)]
pub struct ViewState {
    library_offset: usize,
    local_search_offset: usize,
    remote_offset: usize,
    queue_offset: usize,
    /// Navidrome list rows shown in the last frame (0 if none).
    pub remote_rows: usize,
    /// The largest useful help scroll for the last frame's size.
    pub help_max_scroll: usize,
    /// Advances the settings spinner, one step per frame.
    spinner: usize,
    /// Where the last frame drew the visualizer, if it can be redrawn on
    /// its own (no overlay or text input on top, so no cursor either).
    pub visualizer_area: Option<Rect>,
    /// The last frame had room for the visualizer and no overlay (help,
    /// settings, the picker or the name prompt) covered it, whether or not
    /// it is shown. The app polls for readings only while this holds.
    pub visualizer_drawable: bool,
    /// Draws cover art; `None` when cover art is off.
    pub art: Option<ArtPainter>,
    /// The terminal's size at the last full draw, and when it last
    /// changed (for the Kitty resize debounce).
    last_size: Option<(u16, u16)>,
    resized_at: Option<Instant>,
    /// The last full draw showed the Now playing screen's cover with Kitty
    /// graphics in an area of more than [`coda_core::cover::COVER_SIZE`]
    /// pixels: only then is a large cover worth loading.
    pub large_cover_useful: bool,
}

/// Where the art goes in the now-playing bar: `cols` × `rows` cells at the
/// left of the bar's inner area.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArtLayout {
    pub cols: u16,
    pub rows: u16,
}

/// The art's place on a `screen`, if it is shown: cover art is on, the
/// track heard has a cover (or one is loading after a track that had
/// one), and the screen has room (at least [`NARROW_WIDTH`] columns and
/// as many rows as the visualizer needs). The art spans the bar's inner
/// height: 5 rows beside the visualizer, else 4 (the bar grows to
/// [`ART_BAR_HEIGHT`]).
pub fn art_layout(screen: Rect, app: &App, painter: Option<&ArtPainter>) -> Option<ArtLayout> {
    let painter = painter?;
    if app.now_playing_open() || !app.covers().reserve() || app.player().playing_entry().is_none() {
        return None;
    }
    if screen.width < NARROW_WIDTH || screen.height < VISUALIZER_MIN_SCREEN.1 {
        return None;
    }
    let visualizer = app.visualizer_shown() && screen.width >= VISUALIZER_MIN_SCREEN.0;
    let rows = if visualizer {
        NOW_PLAYING_HEIGHT + VISUALIZER_HEIGHT - 2
    } else {
        ART_BAR_HEIGHT - 2
    };
    let cols = painter.columns(rows);
    // Borders, the art and a one-column gap.
    let text = screen.width.saturating_sub(2 + cols + 1);
    (text >= MIN_TEXT_WITH_ART).then_some(ArtLayout { cols, rows })
}

/// What the art area shows on a `screen`: the cover heard, where
/// [`art_layout`] puts it, or on the Now playing screen where
/// [`now_playing::layout_for`] does.
pub fn art_frame(screen: Rect, app: &App, painter: &ArtPainter) -> Option<ArtFrame> {
    if app.now_playing_open() {
        return now_playing::art_frame(main_area(screen), app, painter);
    }
    let layout = art_layout(screen, app, Some(painter))?;
    let (image, picture) = app.covers().picture()?;
    Some(ArtFrame {
        image: image.clone(),
        picture,
        cols: layout.cols,
        rows: layout.rows,
    })
}

/// A full frame: the art's terminal output first (a Kitty image's delete
/// and transmission, sent apart from the cells so no overlay can lose
/// it), then the frame itself. Within [`RESIZE_SETTLE`] of a change of
/// the terminal's size, a Kitty image whose area changed waits (blank);
/// the loop's tick draws again and sends it once the size holds still.
/// Also notes whether a large cover would show better than the small one
/// ([`ViewState::large_cover_useful`]).
pub fn draw_full<'a, B>(
    terminal: &'a mut ratatui::Terminal<B>,
    app: &App,
    view: &mut ViewState,
    now: Instant,
) -> std::io::Result<ratatui::CompletedFrame<'a>>
where
    B: ratatui::backend::Backend<Error = std::io::Error> + std::io::Write,
{
    view.large_cover_useful = false;
    if let Some(painter) = view.art.as_mut() {
        let size = terminal.size()?;
        let size = (size.width, size.height);
        if view.last_size.is_some_and(|last| last != size) {
            view.resized_at = Some(now);
        }
        view.last_size = Some(size);
        let resizing = view
            .resized_at
            .is_some_and(|at| now.saturating_duration_since(at) < RESIZE_SETTLE);
        let screen = Rect::new(0, 0, size.0, size.1);
        if let (true, Graphics::Kitty { cell }) = (app.now_playing_open(), painter.graphics()) {
            let cover = now_playing::layout_for(main_area(screen), app, Some(painter)).cover;
            view.large_cover_useful = cover.is_some_and(|cover| {
                let (width, height) = area_pixels(cover.width, cover.height, cell);
                width.max(height) > coda_core::cover::COVER_SIZE
            });
        }
        painter.prepare_at(art_frame(screen, app, painter), resizing);
        let output = painter.take_output();
        if !output.is_empty() {
            terminal.backend_mut().write_all(&output)?;
        }
    }
    terminal.draw(|frame| draw(frame, app, view, now))
}

/// The first visible row for a list of `len` rows in a viewport of
/// `height` rows, starting from the previous `offset`.
///
/// Scrolls only as far as needed to keep `selected` visible, and keeps the
/// result valid when the list shrinks or the viewport changes: the window
/// never starts past the last page, and an empty list or zero height gives
/// 0. (With a height of 1 the selection is the one visible row.)
fn scroll_offset(offset: usize, selected: usize, len: usize, height: usize) -> usize {
    if len == 0 || height == 0 {
        return 0;
    }
    let selected = selected.min(len - 1);
    let mut offset = offset.min(len - height.min(len));
    if selected < offset {
        offset = selected;
    } else if selected >= offset + height {
        offset = selected + 1 - height;
    }
    offset
}

#[cfg(test)]
thread_local! {
    /// Rows built by the panels, to check work scales with the viewport.
    static ROWS_BUILT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn note_row_built() {
    #[cfg(test)]
    ROWS_BUILT.with(|n| n.set(n.get() + 1));
}

/// The screen above the status line: the Now playing screen's area.
fn main_area(screen: Rect) -> Rect {
    Rect {
        height: screen.height.saturating_sub(1),
        ..screen
    }
}

pub fn draw(frame: &mut Frame, app: &App, view: &mut ViewState, now: Instant) {
    let screen = frame.area();
    let overlay = app.help_open()
        || app.settings_open()
        || app.browser().is_some_and(|b| {
            b.picker().is_some() || b.prompt().is_some() || b.confirmation().is_some()
        });
    if app.now_playing_open() {
        let area = main_area(screen);
        view.visualizer_drawable =
            now_playing::visualizer_room(area, app, view.art.as_ref()) && !overlay;
        let visualizer_area = now_playing::draw(frame, app, view.art.as_ref(), area, now);
        view.visualizer_area = visualizer_area.filter(|_| !overlay && !app.input_open());
        let status = Rect {
            y: screen.y + area.height,
            height: screen.height - area.height,
            ..screen
        };
        draw_status(frame, app, status, now);
        draw_overlays(frame, app, view);
        return;
    }
    let room = screen.width >= VISUALIZER_MIN_SCREEN.0 && screen.height >= VISUALIZER_MIN_SCREEN.1;
    view.visualizer_drawable = room && !overlay;
    let visualizer = app.visualizer_shown() && room;
    let art = art_layout(screen, app, view.art.as_ref());
    let now_playing_height = match (visualizer, art) {
        (true, _) => NOW_PLAYING_HEIGHT + VISUALIZER_HEIGHT,
        (false, Some(_)) => ART_BAR_HEIGHT,
        (false, None) => NOW_PLAYING_HEIGHT,
    };
    let [panels, now_playing, status] = Layout::vertical([
        Constraint::Min(3),
        Constraint::Length(now_playing_height),
        Constraint::Length(1),
    ])
    .areas(screen);

    if panels.width < NARROW_WIDTH {
        match app.focus() {
            Focus::Library => draw_library(frame, app, view, panels, true),
            Focus::Queue => draw_queue(frame, app, view, panels, true),
        }
    } else {
        let [left, right] =
            Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)])
                .areas(panels);
        draw_library(frame, app, view, left, app.focus() == Focus::Library);
        draw_queue(frame, app, view, right, app.focus() == Focus::Queue);
    }
    let visualizer_area = draw_now_playing(
        frame,
        app,
        now_playing,
        visualizer,
        art.map(|layout| (layout, view.art.as_ref())),
    );
    // A text input shows a cursor, which a visualizer-only redraw would
    // hide; while one is open the visualizer waits for full redraws.
    view.visualizer_area = visualizer_area.filter(|_| !overlay && !app.input_open());
    draw_status(frame, app, status, now);
    draw_overlays(frame, app, view);
}

/// Help, the playlist picker, the name prompt, the y/n question and
/// Settings, over whatever is below.
fn draw_overlays(frame: &mut Frame, app: &App, view: &mut ViewState) {
    if app.help_open() {
        view.help_max_scroll = help::draw(frame, frame.area(), app.help_scroll());
    }
    if let Some(browser) = app.browser() {
        if let Some(picker) = browser.picker() {
            draw_picker(frame, picker, frame.area());
        }
        if let Some((title, text)) = browser.prompt() {
            draw_prompt(frame, title, text, frame.area());
        }
        if let Some(question) = browser.confirmation() {
            draw_confirmation(frame, &question, frame.area());
        }
    }
    if app.settings_open() {
        if app.settings().busy().is_some() {
            view.spinner = view.spinner.wrapping_add(1);
        }
        settings::draw(frame, app.settings(), app.connection(), view.spinner);
    }
}

fn panel_block(title: String, focused: bool, width: u16) -> Block<'static> {
    let style = if focused {
        Style::default().fg(Color::Cyan)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let title = fit(&title, usize::from(width.saturating_sub(4)));
    Block::bordered().border_style(style).title(Span::styled(
        format!(" {title} "),
        Style::default().add_modifier(Modifier::BOLD),
    ))
}

fn list_widget<'a>(items: Vec<ListItem<'a>>, block: Block<'a>, focused: bool) -> List<'a> {
    let highlight = if focused {
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::REVERSED)
    } else {
        Style::default().add_modifier(Modifier::REVERSED)
    };
    List::new(items)
        .block(block)
        .highlight_symbol(HIGHLIGHT_SYMBOL)
        .highlight_style(highlight)
}

/// Inner width available for row text (borders and highlight symbol).
fn row_width(area: Rect) -> usize {
    usize::from(area.width.saturating_sub(2)).saturating_sub(HIGHLIGHT_SYMBOL.width())
}

fn draw_library(frame: &mut Frame, app: &App, view: &mut ViewState, area: Rect, focused: bool) {
    if let (Source::Navidrome, Some(browser)) = (app.source(), app.browser()) {
        draw_remote(frame, app, browser, view, area, focused);
        return;
    }
    if app.navidrome_prompt() {
        let block = panel_block("Navidrome".to_owned(), focused, area.width);
        let body = block.inner(area);
        frame.render_widget(block, area);
        let width = usize::from(body.width);
        let mut lines = vec![Line::raw(fit(NAVIDROME_NOT_CONFIGURED, width))];
        if focused {
            lines.push(Line::raw(""));
            lines.push(Line::styled(
                fit(PRESS_ENTER_TO_CONNECT, width),
                Style::default().fg(Color::Cyan),
            ));
        }
        frame.render_widget(Paragraph::new(lines), body);
        return;
    }
    if app.scan_state() == ScanState::NoLibrary {
        let block = panel_block("Local".to_owned(), focused, area.width);
        let body = block.inner(area);
        frame.render_widget(block, area);
        let line = fit(NO_LOCAL_LIBRARY, usize::from(body.width));
        frame.render_widget(Paragraph::new(line), body);
        return;
    }
    let browser = app.local_browser();
    let library = app.library();
    let title = match app.local_search() {
        Some(search) => local_search_title(search),
        None => {
            let prefix = match app.scan_state() {
                ScanState::Scanning { .. } => "Local (scanning…)",
                _ => "Local",
            };
            path_title(prefix, &browser.path_titles(library), area.width)
        }
    };
    let block = panel_block(title, focused, area.width);
    let mut body = block.inner(area);
    frame.render_widget(block, area);
    if let Some(query) = app.local_input() {
        let [input_area, rest] =
            Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).areas(body);
        draw_search_input(frame, query, input_area);
        body = rest;
    }
    if let Some(search) = app.local_search() {
        draw_local_search(frame, search, view, body, focused);
        return;
    }

    let view_shown = browser.current();
    if browser.is_empty(library) {
        let scanning = matches!(app.scan_state(), ScanState::Scanning { .. });
        let message = match view_shown {
            LocalView::Mixes => NO_MIXES.to_owned(),
            _ if scanning => "Scanning…".to_owned(),
            LocalView::Playlists => "No playlists (.m3u or .m3u8 files)".to_owned(),
            LocalView::Playlist(id) => match library.playlist(*id).missing {
                0 => "Empty playlist".to_owned(),
                n => format!("No tracks found ({} missing)", thousands(n)),
            },
            // Music without genre tags: Coda reads genres, never guesses them.
            LocalView::Genres if !library.is_empty() => "No genre tags found".to_owned(),
            _ => format!("No music found in {}", app.music_dir().to_string_lossy()),
        };
        let line = Line::styled(fit(&message, usize::from(body.width)), DIM_TEXT);
        frame.render_widget(Paragraph::new(line), body);
        return;
    }

    let width = usize::from(body.width).saturating_sub(HIGHLIGHT_SYMBOL.width());
    let height = usize::from(body.height);
    let offset = scroll_offset(
        view.library_offset,
        app.library_selected(),
        app.library_row_count(),
        height,
    );
    view.library_offset = offset;
    let marks = app.marks(Source::Local).filter(|m| !m.is_empty());
    let items: Vec<ListItem> = app
        .library_rows_window(offset, height)
        .into_iter()
        .map(|row| {
            note_row_built();
            let marked = is_marked(marks, row.ingredient());
            let line = local_row(library, view_shown, row, marked_width(marked, width));
            ListItem::new(with_mark(line, marked))
        })
        .collect();
    let mut state =
        ListState::default().with_selected(Some(app.library_selected().saturating_sub(offset)));
    frame.render_stateful_widget(list_widget(items, Block::new(), focused), body, &mut state);
}

/// One row of a local view.
fn local_row(
    library: &Library,
    view: &LocalView,
    row: LocalRow<'_>,
    width: usize,
) -> Line<'static> {
    match row {
        LocalRow::Home(entry) => Line::raw(fit(entry.label(), width)),
        LocalRow::Dir(dir) => Line::styled(
            fit(&format!("{}/", dir.name()), width),
            Style::default()
                .fg(Color::Blue)
                .add_modifier(Modifier::BOLD),
        ),
        LocalRow::Track(_, track) => {
            let numbered = |text: String| match track.track_no {
                Some(no) => format!("{no:02} {text}"),
                None => text,
            };
            let left = match view {
                LocalView::Playlist(_) => track.display_name(),
                // A compilation: name the track's own artist.
                LocalView::Album(id) => {
                    let album = library.tags().album(*id);
                    let album_artist = library.tags().artist(album.artist()).name();
                    match &track.artist {
                        Some(artist) if artist.to_lowercase() != album_artist.to_lowercase() => {
                            numbered(track.display_name())
                        }
                        _ => numbered(track.title.clone()),
                    }
                }
                _ => numbered(track.title.clone()),
            };
            row_line(&left, track.duration.map(format_time), width)
        }
        LocalRow::Artist(artist) => row_line(
            artist.name(),
            Some(count(artist.albums().len(), "album")),
            width,
        ),
        LocalRow::Album(album, artist) => {
            let left = match view {
                LocalView::Albums(_) | LocalView::Genre(_) => {
                    format!("{} — {}", album.name(), artist.name())
                }
                _ => album.name().to_owned(),
            };
            let tracks = Some(count(album.tracks().len(), "track"));
            row_line(
                &left,
                album_detail(&left, tracks, album.duration(), width),
                width,
            )
        }
        LocalRow::Playlist(playlist) => {
            row_line(&playlist.name, Some(playlist_counts(playlist)), width)
        }
        LocalRow::Genre(genre) => row_line(
            genre.name(),
            genre_detail(
                genre.name(),
                Some(count(genre.albums().len(), "album")),
                Some(count(genre.track_count(), "track")),
                width,
            ),
            width,
        ),
        LocalRow::Mix(mix) => mix_row(mix, width),
    }
}

/// A saved mix: its name, and what it holds on the right (`2 genres, 1
/// artist`).
fn mix_row(mix: &Mix, width: usize) -> Line<'static> {
    let (mut genres, mut artists, mut albums) = (0, 0, 0);
    for ingredient in &mix.ingredients {
        match ingredient {
            Ingredient::Genre { .. } => genres += 1,
            Ingredient::Artist { .. } => artists += 1,
            Ingredient::Album { .. } => albums += 1,
        }
    }
    let parts: Vec<String> = [(genres, "genre"), (artists, "artist"), (albums, "album")]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, what)| count(n, what))
        .collect();
    row_line(&mix.name, Some(parts.join(", ")), width)
}

/// Whether a row (as an ingredient) is among `marks`.
fn is_marked(marks: Option<&Marks>, ingredient: Option<Ingredient>) -> bool {
    match (marks, ingredient) {
        (Some(marks), Some(ingredient)) => marks.contains(&ingredient),
        _ => false,
    }
}

/// The width left for a row's text beside the mark.
fn marked_width(marked: bool, width: usize) -> usize {
    if marked {
        width.saturating_sub(MARK_MARKER.width() + 1)
    } else {
        width
    }
}

/// `line` with the mark in front, if `marked`.
fn with_mark(line: Line<'static>, marked: bool) -> Line<'static> {
    if !marked {
        return line;
    }
    let mut spans = vec![Span::styled(
        format!("{MARK_MARKER} "),
        Style::default()
            .fg(Color::Green)
            .add_modifier(Modifier::BOLD),
    )];
    spans.extend(line.spans);
    Line::from(spans).style(line.style)
}

/// Columns an album row's name keeps before its length gives way.
const MIN_NAME_WITH_LENGTH: usize = 20;

/// The right-hand side of an album row with name `left` in a row `width`
/// columns wide: `length · first` (`46:12 · 1959`, or `1:12:05 · 12
/// tracks` for a local album), or whichever of the two is known. The
/// length comes first so the fixed-width year sits at the right edge and
/// the separators line up. When
/// both are known but would leave the name fewer than
/// [`MIN_NAME_WITH_LENGTH`] columns (or fewer than it needs), `first`
/// wins and the length is left out.
fn album_detail(
    left: &str,
    first: Option<String>,
    length: Option<Duration>,
    width: usize,
) -> Option<String> {
    joined_detail(
        left,
        first,
        length.map(format_time),
        Join::ExtraFirst,
        width,
    )
}

/// The right-hand side of a genre row named `name`: `albums · tracks`
/// (`3 albums · 42 tracks`), or whichever is known. When both would leave
/// the name fewer than [`MIN_NAME_WITH_LENGTH`] columns (or fewer than it
/// needs), the album count wins, as the album rows the genre opens on do.
fn genre_detail(
    name: &str,
    albums: Option<String>,
    tracks: Option<String>,
    width: usize,
) -> Option<String> {
    joined_detail(name, albums, tracks, Join::KeptFirst, width)
}

/// Which of [`joined_detail`]'s two parts is shown first.
#[derive(Clone, Copy)]
enum Join {
    KeptFirst,
    ExtraFirst,
}

/// The right-hand side of a row named `name`: `kept` and `extra` joined
/// with ` · ` (in `order`), or whichever is known. When both would leave
/// the name fewer than [`MIN_NAME_WITH_LENGTH`] columns (or fewer than it
/// needs), `kept` wins and `extra` is left out.
fn joined_detail(
    name: &str,
    kept: Option<String>,
    extra: Option<String>,
    order: Join,
    width: usize,
) -> Option<String> {
    let (kept, extra) = match (kept, extra) {
        (Some(kept), Some(extra)) => (kept, extra),
        (kept, extra) => return kept.or(extra),
    };
    let both = match order {
        Join::KeptFirst => format!("{kept} · {extra}"),
        Join::ExtraFirst => format!("{extra} · {kept}"),
    };
    // At least one column for the name, as `row_line` requires.
    let name = fit(name, MIN_NAME_WITH_LENGTH).width().max(1);
    if both.width() + 1 + name <= width {
        Some(both)
    } else {
        Some(kept)
    }
}

/// `12 tracks`, or `12 tracks, 3 missing`.
fn playlist_counts(playlist: &LocalPlaylist) -> String {
    let tracks = count(playlist.tracks.len(), "track");
    match playlist.missing {
        0 => tracks,
        n => format!("{tracks}, {} missing", thousands(n)),
    }
}

/// `Local: 12 results for "blue"`; with more matches than are kept,
/// `1,000 of 2,345 results`; while the scan was still running, the title
/// says only the tracks scanned so far were searched. The query comes
/// last, so a narrow panel cuts it rather than the counts.
fn local_search_title(search: &LocalSearch) -> String {
    let results = &search.results;
    let shown = results.tracks.len();
    let counts = if shown < results.total {
        format!("{} of {}", thousands(shown), count(results.total, "result"))
    } else {
        count(results.total, "result")
    };
    let scope = if search.partial {
        " (scanned so far)"
    } else {
        ""
    };
    format!("Local{scope}: {counts} for \"{}\"", results.query)
}

fn draw_local_search(
    frame: &mut Frame,
    search: &LocalSearch,
    view: &mut ViewState,
    area: Rect,
    focused: bool,
) {
    let tracks = &search.results.tracks;
    if tracks.is_empty() {
        let line = Line::styled(
            fit("No matches (h or Esc to go back)", usize::from(area.width)),
            DIM_TEXT,
        );
        frame.render_widget(Paragraph::new(line), area);
        return;
    }
    let width = usize::from(area.width).saturating_sub(HIGHLIGHT_SYMBOL.width());
    let height = usize::from(area.height);
    let offset = scroll_offset(
        view.local_search_offset,
        search.selected,
        tracks.len(),
        height,
    );
    view.local_search_offset = offset;
    let items: Vec<ListItem> = tracks
        .iter()
        .skip(offset)
        .take(height)
        .map(|track| {
            note_row_built();
            ListItem::new(row_line(
                &track.display_name(),
                track.duration.map(format_time),
                width,
            ))
        })
        .collect();
    let mut state =
        ListState::default().with_selected(Some(search.selected.saturating_sub(offset)));
    frame.render_stateful_widget(list_widget(items, Block::new(), focused), area, &mut state);
}

/// Separates the views of the path in a library panel title.
pub const PATH_SEPARATOR: &str = " › ";

/// `prefix › view › view`, fitted to a panel of `width` columns; just
/// `prefix` at Home. When too long, the start of the path is cut so the
/// shown view stays visible.
fn path_title(prefix: &str, path: &[String], width: u16) -> String {
    if path.is_empty() {
        return prefix.to_owned();
    }
    let prefix = format!("{prefix}{PATH_SEPARATOR}");
    let room = usize::from(width.saturating_sub(4)).saturating_sub(prefix.width());
    format!("{prefix}{}", fit_tail(&path.join(PATH_SEPARATOR), room))
}

/// `Navidrome (<state>) › Albums (newest) › <album>`, fitted to a panel
/// of `width` columns; Home is the bare `Navidrome (<state>)`. When too
/// long, the start of the path is cut so the shown view stays visible.
fn remote_title(connection: &Connection, browser: &Browser, width: u16) -> String {
    let state = match connection {
        Connection::Connecting => "connecting…",
        Connection::Connected => "connected",
        Connection::Failed(_) => "not connected",
    };
    let path: Vec<String> = browser
        .stack()
        .iter()
        .filter(|v| v.resource != Resource::Home)
        .map(|v| browser.title(v))
        .collect();
    path_title(&format!("Navidrome ({state})"), &path, width)
}

fn draw_remote(
    frame: &mut Frame,
    app: &App,
    browser: &Browser,
    view: &mut ViewState,
    area: Rect,
    focused: bool,
) {
    let title = remote_title(app.connection(), browser, area.width);
    let block = panel_block(title, focused, area.width);
    let mut body = block.inner(area);
    frame.render_widget(block, area);
    if let Some(query) = browser.input() {
        let [input_area, rest] =
            Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).areas(body);
        draw_search_input(frame, query, input_area);
        body = rest;
    }
    let message = |frame: &mut Frame, text: &str, style: Style| {
        let line = Line::styled(fit(text, usize::from(body.width)), style);
        frame.render_widget(Paragraph::new(line), body);
    };
    view.remote_rows = 0;
    let Some(current) = browser.current() else {
        return;
    };
    match &current.load {
        Load::Loading(_) => message(frame, "Loading…", Style::default().fg(Color::Yellow)),
        Load::Failed(error) => message(
            frame,
            &format!("Error: {error} (R to retry)"),
            Style::default().fg(Color::Red),
        ),
        Load::Ready => {
            let Some(content) = browser.content(current) else {
                return;
            };
            if content.is_empty() {
                let text = match current.resource {
                    Resource::Home => "",
                    Resource::Artists => "No artists",
                    Resource::Artist(_)
                    | Resource::Albums(_)
                    | Resource::AlbumPage { .. }
                    | Resource::Genre(_)
                    | Resource::GenreAlbums { .. } => "No albums",
                    Resource::Album(_)
                    | Resource::Playlist(_)
                    | Resource::RandomSongs
                    | Resource::GenreRandomSongs(_) => "No songs",
                    Resource::Genres => "No genres",
                    Resource::Search(_) => "No results",
                    Resource::Playlists => "No playlists",
                    Resource::Mixes => NO_MIXES,
                };
                message(frame, text, DIM_TEXT);
                return;
            }
            let footer = match browser.more(current) {
                More::Idle => None,
                More::Loading => Some(Line::styled(
                    fit("Loading more…", usize::from(body.width)),
                    Style::default().fg(Color::Yellow),
                )),
                More::Failed(_) => Some(Line::styled(
                    fit("Could not load more — R to retry", usize::from(body.width)),
                    Style::default().fg(Color::Red),
                )),
            };
            if let Some(footer) = footer
                && body.height > 1
            {
                let [list, footer_area] =
                    Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(body);
                frame.render_widget(Paragraph::new(footer), footer_area);
                body = list;
            }
            let style = RowStyle::of(&current.resource);
            let width = usize::from(body.width).saturating_sub(HIGHLIGHT_SYMBOL.width());
            let height = usize::from(body.height);
            view.remote_rows = height;
            let offset = scroll_offset(view.remote_offset, current.selected, content.len(), height);
            view.remote_offset = offset;
            let marks = app.marks(Source::Navidrome).filter(|m| !m.is_empty());
            let items: Vec<ListItem> = content
                .rows(offset, height)
                .into_iter()
                .map(|row| {
                    note_row_built();
                    let marked = is_marked(marks, row.ingredient());
                    let line = remote_row(row, style, marked_width(marked, width));
                    ListItem::new(with_mark(line, marked))
                })
                .collect();
            let mut state =
                ListState::default().with_selected(Some(current.selected.saturating_sub(offset)));
            frame.render_stateful_widget(
                list_widget(items, Block::new(), focused),
                body,
                &mut state,
            );
        }
    }
}

/// How rows of a remote view show their item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RowStyle {
    /// Albums with their artist (lists across artists).
    album_artist: bool,
    /// Songs as `artist - title` rather than `NN title` (lists that are
    /// not one album).
    song_artist: bool,
}

impl RowStyle {
    fn of(resource: &Resource) -> Self {
        Self {
            album_artist: matches!(
                resource,
                Resource::Search(_)
                    | Resource::Albums(_)
                    | Resource::AlbumPage { .. }
                    | Resource::Genre(_)
            ),
            song_artist: matches!(resource, Resource::Search(_) | Resource::Playlist(_)),
        }
    }
}

fn remote_row(row: Row<'_>, style: RowStyle, width: usize) -> Line<'static> {
    match row {
        Row::Header(section) => Line::styled(
            fit(section.label(), width),
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ),
        Row::Home(entry) => Line::raw(fit(entry.label(), width)),
        Row::Playlist(playlist) => {
            let songs = playlist.song_count.map(|n| count(n as usize, "song"));
            let right = match (songs, playlist.duration.map(format_time)) {
                (Some(songs), Some(time)) => Some(format!("{time} · {songs}")),
                (songs, time) => songs.or(time),
            };
            row_line(&playlist.name, right, width)
        }
        Row::Artist(artist) => row_line(
            &artist.name,
            artist.album_count.map(|n| count(n as usize, "album")),
            width,
        ),
        Row::Genre(genre) => row_line(
            &genre.name,
            genre_detail(
                &genre.name,
                genre.album_count.map(|n| count(n as usize, "album")),
                genre.song_count.map(|n| count(n as usize, "song")),
                width,
            ),
            width,
        ),
        Row::Album(album) => {
            let left = match (&album.artist, style.album_artist) {
                (Some(artist), true) => format!("{} — {artist}", album.name),
                _ => album.name.clone(),
            };
            let detail = album_detail(
                &left,
                album.year.map(|y| y.to_string()),
                album.duration,
                width,
            );
            row_line(&left, detail, width)
        }
        Row::Mix(mix) => mix_row(mix, width),
        Row::Song(track) => {
            let left = if style.song_artist {
                track.display_name()
            } else {
                match track.track_no {
                    Some(no) => format!("{no:02} {}", track.title),
                    None => track.title.clone(),
                }
            };
            row_line(&left, track.duration.map(format_time), width)
        }
    }
}

/// A box of at most `width` × `height`, centred in `area`.
fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
    }
}

/// The "Add to playlist" picker: "New playlist…", then the user's own
/// playlists A–Z, with a note while the list loads or when it failed.
/// Builds only the visible rows.
fn draw_picker(frame: &mut Frame, picker: &Picker, area: Rect) {
    let note = match picker.load() {
        Load::Loading(_) => Some((
            "Loading your playlists…".to_owned(),
            Style::new().fg(Color::Yellow),
        )),
        Load::Failed(error) => Some((
            format!("Could not load playlists: {error}"),
            Style::new().fg(Color::Red),
        )),
        Load::Ready if picker.choices().is_empty() => {
            Some(("No playlists of your own yet".to_owned(), DIM_TEXT))
        }
        Load::Ready => None,
    };
    let rows = picker.len().saturating_add(usize::from(note.is_some()));
    let height = u16::try_from(rows.saturating_add(2)).unwrap_or(u16::MAX);
    let popup = centered(area, DIALOG_WIDTH, height);
    frame.render_widget(Clear, popup);
    let title = format!("Add {} to", picker.label());
    let block = panel_block(title, true, popup.width);
    let mut body = block.inner(popup);
    frame.render_widget(block, popup);
    if let Some((text, note_style)) = note
        && body.height > 1
    {
        let [list, footer] =
            Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(body);
        let line = Line::styled(fit(&text, usize::from(footer.width)), note_style);
        frame.render_widget(Paragraph::new(line), footer);
        body = list;
    }
    let width = usize::from(body.width).saturating_sub(HIGHLIGHT_SYMBOL.width());
    let height = usize::from(body.height);
    let offset = scroll_offset(0, picker.selected(), picker.len(), height);
    let items: Vec<ListItem> = (offset..picker.len().min(offset.saturating_add(height)))
        .map(|i| {
            note_row_built();
            match i.checked_sub(1).and_then(|j| picker.choices().get(j)) {
                Some(playlist) => ListItem::new(row_line(
                    &playlist.name,
                    playlist.song_count.map(|n| count(n as usize, "song")),
                    width,
                )),
                None => ListItem::new(Line::styled(
                    fit(NEW_PLAYLIST_ROW, width),
                    Style::default().add_modifier(Modifier::ITALIC),
                )),
            }
        })
        .collect();
    let mut state = ListState::default().with_selected(Some(picker.selected() - offset));
    frame.render_stateful_widget(list_widget(items, Block::new(), true), body, &mut state);
}

/// The playlist name prompt: a box with the input (the end of the text,
/// with the cursor after it) and a hint.
fn draw_prompt(frame: &mut Frame, title: &str, text: &str, area: Rect) {
    let popup = centered(area, DIALOG_WIDTH, 4);
    frame.render_widget(Clear, popup);
    let block = panel_block(title.to_owned(), true, popup.width);
    let body = block.inner(popup);
    frame.render_widget(block, popup);
    if body.height == 0 || body.width == 0 {
        return;
    }
    let shown = fit_tail(text, usize::from(body.width).saturating_sub(1));
    let cursor_x = shown.width();
    frame.render_widget(Paragraph::new(Line::raw(shown)), Rect { height: 1, ..body });
    let x = body.x + (cursor_x as u16).min(body.width - 1);
    frame.set_cursor_position((x, body.y));
    if body.height > 1 {
        let hint = Line::styled(fit(PROMPT_HINT, usize::from(body.width)), DIM_TEXT);
        frame.render_widget(
            Paragraph::new(hint),
            Rect {
                y: body.y + 1,
                height: 1,
                ..body
            },
        );
    }
}

/// A y/n question in a box like the name prompt, without a cursor.
fn draw_confirmation(frame: &mut Frame, question: &str, area: Rect) {
    let popup = centered(area, DIALOG_WIDTH, 4);
    frame.render_widget(Clear, popup);
    let block = panel_block("Delete playlist".to_owned(), true, popup.width);
    let body = block.inner(popup);
    frame.render_widget(block, popup);
    let width = usize::from(body.width);
    let lines = vec![
        Line::raw(fit(question, width)),
        Line::styled(fit(CONFIRM_HINT, width), DIM_TEXT),
    ];
    frame.render_widget(Paragraph::new(lines), body);
}

/// The one-line search input: the prompt and the end of the query (the
/// part being typed), with the terminal cursor after it.
fn draw_search_input(frame: &mut Frame, query: &str, area: Rect) {
    let room = usize::from(area.width).saturating_sub(SEARCH_PROMPT.width() + 1);
    let shown = fit_tail(query, room);
    let cursor_x = SEARCH_PROMPT.width() + shown.width();
    let mut spans = vec![
        Span::styled(SEARCH_PROMPT, Style::default().fg(Color::Cyan)),
        Span::raw(shown),
    ];
    // The hint only appears with at least two spare columns before it.
    let spare = usize::from(area.width).saturating_sub(cursor_x + 1);
    if spare >= SEARCH_HINT.width() + 2 {
        spans.push(Span::raw(" ".repeat(spare - SEARCH_HINT.width())));
        spans.push(Span::styled(SEARCH_HINT, DIM_TEXT));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
    if area.width > 0 && area.height > 0 {
        let x = area.x + (cursor_x as u16).min(area.width - 1);
        frame.set_cursor_position((x, area.y));
    }
}

/// Like [`fit`], but keeps the end of `text`, starting with `…` when
/// shortened. Bounded the same way: only the last [`MAX_FIT_CHARS`] chars
/// are considered and the cut is found by binary search over measured
/// suffixes.
pub fn fit_tail(text: &str, width: usize) -> String {
    let skip = text.chars().count().saturating_sub(MAX_FIT_CHARS);
    let clean: String = text
        .chars()
        .skip(skip)
        .map(|c| if is_unsafe(c) { ' ' } else { c })
        .collect();
    if skip == 0 && clean.width() <= width {
        return clean;
    }
    if width == 0 {
        return String::new();
    }
    let budget = width - 1;
    let starts: Vec<usize> = clean
        .char_indices()
        .map(|(i, _)| i)
        .chain([clean.len()])
        .collect();
    // Smallest k whose suffix (from starts[k]) fits; the empty suffix
    // always fits.
    let (mut lo, mut hi) = (0, starts.len() - 1);
    while lo < hi {
        let mid = (lo + hi) / 2;
        if clean[starts[mid]..].width() <= budget {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    format!("…{}", &clean[starts[lo]..])
}

fn draw_queue(frame: &mut Frame, app: &App, view: &mut ViewState, area: Rect, focused: bool) {
    let queue = app.player().queue();
    let block = panel_block(
        format!("Queue ({})", thousands(queue.len())),
        focused,
        area.width,
    );
    if queue.is_empty() {
        let inner = usize::from(area.width.saturating_sub(2));
        frame.render_widget(
            Paragraph::new(fit("Queue is empty. Press a in the library to add.", inner))
                .block(block),
            area,
        );
        return;
    }
    let width = row_width(area).saturating_sub(2);
    let height = usize::from(block.inner(area).height);
    let offset = scroll_offset(view.queue_offset, app.queue_selected(), queue.len(), height);
    view.queue_offset = offset;
    // The entry heard, which during a gapless change is still the previous
    // one for a moment.
    let current = app.player().playing_entry().map(|e| e.id);
    let items: Vec<ListItem> = queue
        .entries()
        .iter()
        .skip(offset)
        .take(height)
        .map(|entry| {
            note_row_built();
            let is_current = current == Some(entry.id);
            let marker = if is_current { "▶ " } else { "  " };
            let mut line = row_line(
                &entry.track.display_name(),
                queue_right(&entry.track),
                width,
            );
            line.spans.insert(0, Span::raw(marker));
            if is_current {
                line = line.style(
                    Style::default()
                        .fg(Color::Green)
                        .add_modifier(Modifier::BOLD),
                );
            }
            ListItem::new(line)
        })
        .collect();
    let mut state =
        ListState::default().with_selected(Some(app.queue_selected().saturating_sub(offset)));
    frame.render_stateful_widget(list_widget(items, block, focused), area, &mut state);
}

/// The right column of a queue row: the remote marker and the duration.
fn queue_right(track: &Track) -> Option<String> {
    let time = track.duration.map(format_time);
    if !track.is_remote() {
        return time;
    }
    Some(match time {
        Some(time) => format!("{REMOTE_MARKER} {time}"),
        None => REMOTE_MARKER.to_owned(),
    })
}

fn status_label(status: PlaybackStatus) -> (&'static str, Style) {
    match status {
        PlaybackStatus::Stopped => ("Stopped", DIM_TEXT),
        PlaybackStatus::Loading => ("Loading", Style::new().fg(Color::Yellow)),
        PlaybackStatus::Playing => ("Playing", Style::new().fg(Color::Green)),
        PlaybackStatus::Paused => ("Paused", Style::new().fg(Color::Yellow)),
        PlaybackStatus::Unavailable => ("Unavailable", Style::new().fg(Color::Red)),
    }
}

/// Draws the now-playing bar; with `visualizer`, the visualizer below the
/// progress line; with `art`, the cover at the left and everything else
/// beside it (without the visualizer: title, artist · album, a blank row,
/// progress). Returns the visualizer's area.
fn draw_now_playing(
    frame: &mut Frame,
    app: &App,
    area: Rect,
    visualizer: bool,
    art: Option<(ArtLayout, Option<&ArtPainter>)>,
) -> Option<Rect> {
    let player = app.player();
    let block = Block::bordered()
        .border_style(Style::default().fg(Color::DarkGray))
        .title(" Now Playing ");
    let mut inner = block.inner(area);
    frame.render_widget(block, area);
    let mut details = None;
    if let Some((layout, painter)) = art {
        let art_area = Rect {
            width: layout.cols.min(inner.width),
            height: layout.rows.min(inner.height),
            ..inner
        };
        if let Some(painter) = painter {
            painter.draw(frame.buffer_mut(), art_area);
        }
        let gap = art_area.width.saturating_add(1).min(inner.width);
        inner = Rect {
            x: inner.x + gap,
            width: inner.width - gap,
            ..inner
        };
        if !visualizer {
            let [title, second, _, progress] =
                Layout::vertical([Constraint::Length(1); 4]).areas(inner);
            details = Some((title, second, progress));
        }
    }
    let [info, progress, visualizer_area] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(if visualizer { VISUALIZER_HEIGHT } else { 0 }),
    ])
    .areas(inner);
    let (info, second, progress) = match details {
        Some((title, second, progress)) => (title, Some(second), progress),
        None => (info, None, progress),
    };

    let (label, status_style) = status_label(player.status());
    let label = format!("[{label}] ");
    let entry = player.playing_entry();
    let mut spans = vec![Span::styled(
        label.clone(),
        status_style.add_modifier(Modifier::BOLD),
    )];
    let mut room = usize::from(info.width).saturating_sub(label.width());
    if entry.is_some_and(|e| e.track.is_remote()) {
        let marker = fit(&format!("{REMOTE_MARKER} "), room);
        room = room.saturating_sub(marker.width());
        spans.push(Span::styled(marker, Style::default().fg(Color::Cyan)));
    }
    match entry {
        Some(entry) => {
            let title = fit(&entry.track.title, room);
            let rest = room.saturating_sub(title.width());
            spans.push(Span::styled(
                title,
                Style::default().add_modifier(Modifier::BOLD),
            ));
            match second {
                // Artist and album get their own row beside the art.
                Some(second) => {
                    let line = [entry.track.artist.as_deref(), entry.track.album.as_deref()]
                        .into_iter()
                        .flatten()
                        .collect::<Vec<_>>()
                        .join(" · ");
                    frame.render_widget(
                        Paragraph::new(fit(&line, usize::from(second.width))),
                        second,
                    );
                }
                None => {
                    if let Some(artist) = &entry.track.artist {
                        spans.push(Span::raw(fit(&format!(" — {artist}"), rest)));
                    }
                }
            }
        }
        None => spans.push(Span::styled(fit("Nothing playing", room), DIM_TEXT)),
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), info);

    let repeat = match player.repeat() {
        RepeatMode::Off => String::new(),
        mode => format!(" Repeat {}", mode.label()),
    };
    let duration = player
        .duration()
        .or_else(|| entry.and_then(|e| e.track.duration))
        .filter(|_| entry.is_some());
    let position = player.position().unwrap_or_default();
    let ratio = match duration {
        Some(total) if !total.is_zero() => {
            (position.as_secs_f64() / total.as_secs_f64()).clamp(0.0, 1.0)
        }
        _ => 0.0,
    };
    let time = format!(
        "{} / {}",
        format_time(position),
        duration.map_or_else(|| "--:--".to_owned(), format_time)
    );
    // Shown like the repeat mode (nothing when off), and left out first
    // when the bar is narrow, so the timeline keeps its time and a line; a
    // running autoplay mix's name (`Autoplay: <artist>`) shows in the
    // status bar instead.
    let volume = format!("{repeat} Vol {:>3}%", player.volume());
    let volume = match autoplay_label(app.autoplay()) {
        Some(mode) => {
            let with = format!(" Autoplay {mode}{volume}");
            let needed = with.width() + time.width() + MIN_TIMELINE_LINE;
            if usize::from(progress.width) >= needed {
                with
            } else {
                volume
            }
        }
        None => volume,
    };
    let [gauge_area, volume_area] = Layout::horizontal([
        Constraint::Min(0),
        Constraint::Length(volume.width() as u16),
    ])
    .areas(progress);
    frame.render_widget(
        LineGauge::default()
            .ratio(ratio)
            .label(time)
            .filled_style(TIMELINE_PLAYED)
            .unfilled_style(TIMELINE_LEFT),
        gauge_area,
    );
    frame.render_widget(Paragraph::new(volume), volume_area);
    let visualizer_area = visualizer_area.inner(ratatui::layout::Margin::new(1, 0));
    (visualizer && !visualizer_area.is_empty()).then(|| {
        draw_visualizer(frame.buffer_mut(), app, visualizer_area);
        visualizer_area
    })
}

/// Draws the visualizer into `area` of `buffer`, replacing what was there.
/// Shape carries all the meaning (block characters), so it reads the same
/// without colour (`NO_COLOR`) and with 16 colours. Silent unless the
/// current track is playing. Too narrow for even one-column bands, it
/// draws nothing. On the Now playing screen it is dim grey and has no
/// level meter, just the bars across the whole area.
pub fn draw_visualizer(buffer: &mut Buffer, app: &App, area: Rect) {
    Clear.render(area, buffer);
    if area.width < NARROW_BANDS_WIDTH || area.height == 0 {
        return;
    }
    let player = app.player();
    let meter = app.meter();
    let live = player.status() == PlaybackStatus::Playing
        && meter.load().is_some()
        && meter.load() == player.audible_load();
    let (levels, bands) = if live {
        (meter.levels(), meter.bands())
    } else {
        ([0.0; 2], [Some(0.0); coda_core::playback::VISUALIZER_BANDS])
    };

    // On the Now playing screen: the bars only, no level meter, dim grey.
    let calm = app.now_playing_open();
    let Some(layout) = visualizer_layout(area.width, !calm) else {
        return;
    };
    let values = if layout.spread {
        coda_core::visualizer::spread_bands(&bands, layout.bars.len())
    } else {
        bands.to_vec()
    };
    let band_style = Style::default().fg(if calm { Color::DarkGray } else { Color::Cyan });
    for (&(offset, bar_width), value) in layout.bars.iter().zip(&values) {
        let x = area.x + offset;
        // A band the track cannot contain stays empty.
        let Some(value) = value else { continue };
        let eighths = eighths(*value, area.height);
        for row in 0..area.height {
            let filled = eighths.saturating_sub(row * 8).min(8);
            if filled == 0 {
                break;
            }
            let symbol = VERTICAL_EIGHTHS[usize::from(filled - 1)];
            let y = area.y + area.height - 1 - row;
            for dx in 0..bar_width {
                buffer[(x + dx, y)].set_char(symbol).set_style(band_style);
            }
        }
    }

    // Left/right meter on the bottom two rows, to the right of the bands.
    let Some((offset, width)) = layout.meter else {
        return;
    };
    if area.height < 2 {
        return;
    }
    let x = area.x + offset;
    let label_style = DIM_TEXT;
    let bar_style = Style::default().fg(Color::Green);
    for (row, (label, value)) in ["L", "R"].iter().zip(levels).enumerate() {
        let y = area.y + area.height - 2 + row as u16;
        buffer.set_string(x, y, label, label_style);
        let bar = width - 2;
        let eighths = eighths(value, bar);
        for cell in 0..bar {
            let filled = eighths.saturating_sub(cell * 8).min(8);
            if filled == 0 {
                break;
            }
            buffer[(x + 2 + cell, y)]
                .set_char(HORIZONTAL_EIGHTHS[usize::from(filled - 1)])
                .set_style(bar_style);
        }
    }
}

/// Where the visualizer's parts go in an area of some width. Offsets are
/// columns from the area's left edge.
#[derive(Debug, Clone, PartialEq, Eq)]
struct VisualizerLayout {
    /// Each bar's offset and width, left to right, one column apart.
    bars: Vec<(u16, u16)>,
    /// Whether the bars are spread over the bands (more bars than bands)
    /// rather than one per band.
    spread: bool,
    /// The L/R meter's offset and width (label included), if it fits.
    meter: Option<(u16, u16)>,
}

/// The visualizer's layout for an area `width` columns wide; `None` when
/// too narrow for even one-column bands.
///
/// - Narrower than [`WIDE_VISUALIZER`]: one one-column bar per band, one
///   apart, and the meter on the right when at least [`MIN_METER_WIDTH`]
///   columns are left after a two-column gap (at most [`WIDEST_METER`]).
/// - Wider: the meter takes what the old three-column bands left it (13
///   columns at 42, growing to [`WIDEST_METER`]), and the bars fill the
///   rest: about 2.5 columns each plus a one-column gap, at least one per
///   band and at most [`coda_core::visualizer::MAX_BARS`], their widths
///   differing by at most one column so they reach the meter's gap.
fn visualizer_layout(width: u16, meter: bool) -> Option<VisualizerLayout> {
    let bands = coda_core::playback::VISUALIZER_BANDS as u16;
    if width < NARROW_BANDS_WIDTH {
        return None;
    }
    if !meter {
        // Bars only (the Now playing screen): spread over the whole width.
        return Some(spread_bars(width));
    }
    if width < WIDE_VISUALIZER {
        let room = width.saturating_sub(NARROW_BANDS_WIDTH + 2);
        let meter = (room >= MIN_METER_WIDTH).then(|| {
            let meter = room.min(WIDEST_METER);
            (width - meter, meter)
        });
        return Some(VisualizerLayout {
            bars: (0..bands).map(|i| (i * 2, 1)).collect(),
            spread: false,
            meter,
        });
    }
    // Seven three-column bands and a gap used 29 columns.
    let meter = (width - 29).min(WIDEST_METER);
    Some(VisualizerLayout {
        meter: Some((width - meter, meter)),
        ..spread_bars(width - meter - 2)
    })
}

/// Bars spread over `bars_width` columns: about 2.5 columns each plus a
/// one-column gap, at least one per band and at most
/// [`coda_core::visualizer::MAX_BARS`], their widths differing by at most
/// one column so they fill it exactly.
fn spread_bars(bars_width: u16) -> VisualizerLayout {
    let bands = coda_core::playback::VISUALIZER_BANDS as u16;
    let max_bars = coda_core::visualizer::MAX_BARS as u16;
    // In u32: a huge width must not overflow.
    let count =
        ((u32::from(bars_width) + 1) * 2 / 7).clamp(u32::from(bands), u32::from(max_bars)) as u16;
    let columns = bars_width - (count - 1);
    let (base, extra) = (columns / count, columns % count);
    let mut bars = Vec::with_capacity(usize::from(count));
    let mut offset = 0;
    for i in 0..count {
        // Spread the wider bars evenly.
        let wider = (i + 1) * extra / count > i * extra / count;
        let bar = base + u16::from(wider);
        bars.push((offset, bar));
        offset += bar + 1;
    }
    VisualizerLayout {
        bars,
        spread: true,
        meter: None,
    }
}

/// Redraws only the visualizer: draws it into `last_frame` (a copy of the
/// last full frame, which `area` belongs to) and sends the terminal the
/// difference, which is just the visualizer's cells. Only valid while
/// nothing covers `area` and no cursor is shown (see
/// [`ViewState::visualizer_area`]).
pub fn redraw_visualizer<B: ratatui::backend::Backend>(
    terminal: &mut ratatui::Terminal<B>,
    last_frame: &mut Buffer,
    app: &App,
    area: Rect,
) -> Result<(), B::Error> {
    draw_visualizer(last_frame, app, area);
    terminal.current_buffer_mut().clone_from(last_frame);
    terminal.apply_buffer()?;
    Ok(())
}

/// `value` (`0.0..=1.0`) in eighths of `cells` cells.
fn eighths(value: f32, cells: u16) -> u16 {
    let value = if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    };
    (value * f32::from(cells) * 8.0).round() as u16
}

/// The player bar shows the autoplay mode only while the timeline beside
/// it keeps at least this many columns of line after its time.
const MIN_TIMELINE_LINE: usize = 6;

/// The status bar keeps at least this many columns for its message when
/// the mix's label is added.
const MIN_STATUS_MESSAGE: usize = 20;
/// The mix's label is left out of the status bar when it would be
/// narrower than this.
const MIN_MIX_LABEL: usize = 8;
const MIX_SEPARATOR: &str = " · ";

fn draw_status(frame: &mut Frame, app: &App, area: Rect, now: Instant) {
    let mut right = match app.scan_state() {
        ScanState::Scanning { tracks } => format!("Scanning… {} ", count(tracks, "track")),
        ScanState::Failed { .. } => "Scan incomplete ".to_owned(),
        ScanState::Finished { .. } | ScanState::NoLibrary => "? help ".to_owned(),
    };
    // The mix that plays (or loads): at most a third of the bar, and only
    // in what the scan or help text leaves while the message area keeps
    // its minimum; left out when too little room is left.
    if let Some(label) = app.mix_label() {
        let width = usize::from(area.width);
        let room = (width / 3)
            .min(width.saturating_sub(right.width() + MIN_STATUS_MESSAGE))
            .saturating_sub(MIX_SEPARATOR.width());
        if room >= MIN_MIX_LABEL {
            right = format!("{}{MIX_SEPARATOR}{right}", fit(&label, room));
        }
    }
    let [left_area, right_area] =
        Layout::horizontal([Constraint::Min(0), Constraint::Length(right.width() as u16)])
            .areas(area);
    let width = usize::from(left_area.width);
    let left = match (app.status(now), app.player().unavailable_reason()) {
        (Some(message), _) => Span::raw(fit(&format!(" {message}"), width)),
        (None, Some(reason)) => Span::styled(
            fit(
                &format!(" Playback unavailable: {reason} (restart Coda)"),
                width,
            ),
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
        ),
        (None, None) => Span::raw(""),
    };
    frame.render_widget(Paragraph::new(left), left_area);
    frame.render_widget(Paragraph::new(Span::styled(right, DIM_TEXT)), right_area);
}

/// `left` truncated, with `right` right-aligned, within `width` columns.
fn row_line(left: &str, right: Option<String>, width: usize) -> Line<'static> {
    let right = right.unwrap_or_default();
    let right_width = right.width();
    if right_width == 0 || right_width + 2 > width {
        return Line::raw(fit(left, width));
    }
    // Saturating throughout: width arithmetic must never underflow, even
    // if a measured width disagrees with expectations.
    let left = fit(left, width.saturating_sub(right_width + 1));
    let pad = width.saturating_sub(right_width + left.width());
    Line::from(vec![
        Span::raw(left),
        Span::raw(" ".repeat(pad)),
        Span::styled(right, DIM_TEXT),
    ])
}

/// Upper bound on the chars `fit` looks at. No row is anywhere near this
/// wide; anything beyond it counts as truncated.
const MAX_FIT_CHARS: usize = 1024;

/// Replaces control and bidi-override characters and truncates to `width`
/// display columns, ending in `…` when shortened.
///
/// Prefixes are measured as strings, not as sums of per-char widths:
/// sequences such as `❤️` (U+2764 U+FE0F) are wider than their chars
/// summed. Work is bounded for hostile input (e.g. thousands of combining
/// marks): at most [`MAX_FIT_CHARS`] chars are considered, and the cut is
/// found by binary search, so the cost is O(n log n) in that bound. Only
/// measured prefixes are returned, so the result never exceeds `width`
/// even where string width is not monotonic.
pub fn fit(text: &str, width: usize) -> String {
    let mut chars = text.chars();
    let clean: String = chars
        .by_ref()
        .take(MAX_FIT_CHARS)
        .map(|c| if is_unsafe(c) { ' ' } else { c })
        .collect();
    let cut_off = chars.next().is_some();
    if !cut_off && clean.width() <= width {
        return clean;
    }
    if width == 0 {
        return String::new();
    }
    let budget = width - 1;
    let ends: Vec<usize> = clean
        .char_indices()
        .map(|(i, _)| i)
        .skip(1)
        .chain([clean.len()])
        .collect();
    // Largest k whose prefix (k chars) fits; k = 0 always fits.
    let (mut lo, mut hi) = (0, ends.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if clean[..ends[mid - 1]].width() <= budget {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let mut out = match lo {
        0 => String::new(),
        k => clean[..ends[k - 1]].to_owned(),
    };
    out.push('…');
    out
}

/// Characters that must not reach the terminal from untrusted names:
/// control characters, and bidi controls that could reorder the
/// surrounding layout.
fn is_unsafe(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}' | '\u{061C}'
        )
}

/// `m:ss`, or `h:mm:ss` from an hour.
pub fn format_time(duration: Duration) -> String {
    let secs = duration.as_secs();
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

#[cfg(test)]
mod art_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Action;
    use crate::ui::help;
    use coda_core::library::scan::ScanEvent;
    use coda_core::model::{Track, TrackMetadata};
    use coda_core::playback::{PlaybackCommand, PlaybackEvent};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn render(app: &App, width: u16, height: u16, now: Instant) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        let mut view = ViewState::default();
        terminal
            .draw(|frame| draw(frame, app, &mut view, now))
            .unwrap();
        buffer_text(&terminal)
    }

    fn buffer_text(terminal: &Terminal<TestBackend>) -> String {
        let buffer = terminal.backend().buffer();
        let mut out = String::new();
        for y in 0..buffer.area.height {
            let mut x = 0;
            while x < buffer.area.width {
                // A wide character's trailing cell is a placeholder.
                let symbol = buffer[(x, y)].symbol();
                out.push_str(symbol);
                x += symbol.width().max(1) as u16;
            }
            out.push('\n');
        }
        out
    }

    /// From the local Home (as a new app starts), opens Folders.
    fn open_folders(app: &mut App, now: Instant) {
        app.handle_action(Action::Down, now);
        app.handle_action(Action::Down, now);
        app.handle_action(Action::Activate, now);
        assert_eq!(app.library_path(), [] as [String; 0]);
        assert!(matches!(
            app.local_browser().current(),
            coda_core::library::browse::View::Folder(_)
        ));
    }

    fn tagged(rel: &str, title: &str, artist: &str, secs: u64) -> Track {
        Track::local(
            format!("/music/{rel}").into(),
            TrackMetadata {
                title: Some(title.into()),
                artist: Some(artist.into()),
                duration: Some(Duration::from_secs(secs)),
                ..TrackMetadata::default()
            },
        )
    }

    #[test]
    fn navidrome_only_shows_no_local_library_and_ping_status() {
        let now = Instant::now();
        let client = coda_core::navidrome::Client::new(
            coda_core::navidrome::client::parse_base_url("https://h.example").unwrap(),
            "u".into(),
            coda_core::navidrome::Password::new("p".into()),
        )
        .unwrap();
        let mut app = App::with_sources(None, Some(client));
        let screen = render(&app, 100, 20, now);
        assert!(screen.contains("Navidrome (connecting…) "), "{screen}");
        assert!(!screen.contains("Scanning"), "{screen}");
        assert!(screen.contains("? help"), "{screen}");
        app.handle_action(Action::SelectLocal, now);
        let screen = render(&app, 100, 20, now);
        assert!(
            screen.contains("No local music directory configured"),
            "{screen}"
        );
        app.handle_navidrome_ping(Ok(()), now);
        let screen = render(&app, 100, 20, now);
        assert!(screen.contains("Navidrome connected"), "{screen}");
        app.handle_navidrome_ping(Err(coda_core::navidrome::Error::Auth), now);
        let screen = render(&app, 100, 20, now);
        assert!(
            screen.contains("Navidrome: authentication failed"),
            "{screen}"
        );
    }

    #[test]
    fn navidrome_prompt_and_settings_overlay() {
        let now = Instant::now();
        let mut app = App::new("/music".into());
        app.handle_action(Action::SelectNavidrome, now);
        let screen = render(&app, 100, 20, now);
        assert!(screen.contains("Navidrome is not configured"), "{screen}");
        assert!(screen.contains("Press Enter to connect"), "{screen}");
        // The prompt is only offered while the panel is focused.
        app.handle_action(Action::SwitchFocus, now);
        let screen = render(&app, 100, 20, now);
        assert!(screen.contains("Navidrome is not configured"), "{screen}");
        assert!(!screen.contains("Press Enter"), "{screen}");
        app.handle_action(Action::OpenSettings, now);
        let screen = render(&app, 100, 24, now);
        assert!(screen.contains(" Settings "), "{screen}");
        assert!(screen.contains("Music folder  /music"), "{screen}");
        // Help lists the key.
        let mut app = App::new("/music".into());
        app.handle_action(Action::ToggleHelp, now);
        let screen = render(&app, 80, 24, now);
        assert!(screen.contains("Settings (Navidrome)"), "{screen}");
    }

    #[test]
    fn empty_library_after_scan() {
        let now = Instant::now();
        let mut app = App::new("/music".into());
        app.handle_scan_event(
            ScanEvent::Finished {
                tracks: 0,
                skipped: 0,
                errors: 0,
            },
            now,
        );
        let screen = render(&app, 100, 20, now);
        assert!(screen.contains("│> Shuffle all"), "Home first: {screen}");
        open_folders(&mut app, now);
        let screen = render(&app, 100, 20, now);
        assert!(screen.contains("No music found in /music"), "{screen}");
        assert!(screen.contains("Queue is empty"), "{screen}");
        assert!(screen.contains("[Stopped]"), "{screen}");
        assert!(screen.contains("Nothing playing"), "{screen}");
        assert!(!screen.contains("Scanning"), "{screen}");
    }

    #[test]
    fn scanning_shows_progress() {
        let now = Instant::now();
        let mut app = App::new("/music".into());
        let screen = render(&app, 100, 20, now);
        assert!(screen.contains("┌ Local (scanning…) "), "{screen}");
        open_folders(&mut app, now);
        let screen = render(&app, 100, 20, now);
        assert!(screen.contains("│Scanning…"), "{screen}");
        let tracks: Vec<Track> = (0..1234)
            .map(|i| tagged(&format!("a/{i:04}.flac"), &format!("t{i}"), "x", 1))
            .collect();
        app.handle_scan_event(ScanEvent::Batch(tracks), now);
        let screen = render(&app, 100, 20, now);
        assert!(screen.contains("Scanning… 1,234 tracks"), "{screen}");
        assert!(screen.contains("a/"), "{screen}");
    }

    #[test]
    fn now_playing_shows_track_state_progress_and_volume() {
        let now = Instant::now();
        let mut app = App::new("/music".into());
        app.handle_scan_event(
            ScanEvent::Batch(vec![tagged(
                "song.flac",
                "Blue Train",
                "John Coltrane",
                643,
            )]),
            now,
        );
        open_folders(&mut app, now);
        let commands = app.handle_action(Action::Activate, now);
        let Some(PlaybackCommand::Load { load, .. }) = commands.first() else {
            panic!("{commands:?}");
        };
        let screen = render(&app, 100, 20, now);
        assert!(screen.contains("[Loading]"), "{screen}");
        app.handle_playback_event(PlaybackEvent::Started { load: *load }, now);
        app.handle_playback_event(PlaybackEvent::Position(Duration::from_secs(83)), now);
        app.handle_playback_event(PlaybackEvent::Volume(80), now);
        let screen = render(&app, 100, 20, now);
        assert!(
            screen.contains("[Playing] Blue Train — John Coltrane"),
            "{screen}"
        );
        assert!(screen.contains("1:23 / 10:43"), "{screen}");
        assert!(screen.contains("Vol  80%"), "{screen}");
        assert!(screen.contains("▶ John Coltrane - Blue Train"), "{screen}");
        app.handle_playback_event(PlaybackEvent::Paused(true), now);
        assert!(render(&app, 100, 20, now).contains("[Paused]"));
    }

    /// An app playing one track with the visualizer shown and fed
    /// `frame` twice (so the smoothed bars are near it).
    fn visualizer_app(frame: coda_core::playback::VisualizerFrame, now: Instant) -> App {
        let mut app = App::new("/music".into());
        app.handle_scan_event(
            ScanEvent::Batch(vec![tagged("song.flac", "Song", "Artist", 100)]),
            now,
        );
        open_folders(&mut app, now);
        let commands = app.handle_action(Action::Activate, now);
        let Some(PlaybackCommand::Load { load, .. }) = commands.first() else {
            panic!("{commands:?}");
        };
        let load = *load;
        app.handle_playback_event(PlaybackEvent::Started { load }, now);
        app.handle_action(Action::ToggleVisualizer, now);
        assert!(app.handle_visualizer(load, &frame, now));
        assert!(app.handle_visualizer(load, &frame, now));
        app
    }

    fn loud() -> coda_core::playback::VisualizerFrame {
        coda_core::playback::VisualizerFrame {
            levels: [1.0, 0.5],
            bands: [Some(1.0); coda_core::playback::VISUALIZER_BANDS],
        }
    }

    fn drawn(
        app: &App,
        width: u16,
        height: u16,
        now: Instant,
    ) -> (Terminal<TestBackend>, ViewState) {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        let mut view = ViewState::default();
        terminal
            .draw(|frame| draw(frame, app, &mut view, now))
            .unwrap();
        (terminal, view)
    }

    /// The text of `area` in the backend's buffer, row by row.
    fn area_text(terminal: &Terminal<TestBackend>, area: Rect) -> Vec<String> {
        let buffer = terminal.backend().buffer();
        (area.y..area.bottom())
            .map(|y| {
                (area.x..area.right())
                    .map(|x| buffer[(x, y)].symbol())
                    .collect()
            })
            .collect()
    }

    #[test]
    fn the_visualizer_is_off_by_default_and_takes_three_rows_when_shown() {
        let now = Instant::now();
        let mut app = visualizer_app(loud(), now);
        let (terminal, view) = drawn(&app, 80, 24, now);
        let area = view.visualizer_area.expect("shown");
        assert_eq!(area.height, VISUALIZER_HEIGHT);
        // Below the progress line, inside the now-playing box.
        let screen = buffer_text(&terminal);
        let rows: Vec<&str> = screen.lines().collect();
        assert!(rows[usize::from(area.y) - 1].contains("Vol"), "{screen}");
        assert!(
            rows[usize::from(area.bottom())].starts_with('└'),
            "{screen}"
        );
        assert!(rows[23].contains("Playing"), "{screen}");
        // Hidden: back to the plain bar, with no visualizer rows.
        app.handle_action(Action::ToggleVisualizer, now);
        let (terminal, view) = drawn(&app, 80, 24, now);
        assert_eq!(view.visualizer_area, None);
        let hidden = buffer_text(&terminal);
        assert!(!hidden.contains('█') && !hidden.contains('▏'), "{hidden}");
        assert_eq!(
            hidden.lines().position(|l| l.contains("Now Playing")),
            Some(24 - 1 - 4)
        );
    }

    #[test]
    fn the_visualizer_draws_bands_and_meter_at_several_sizes() {
        let now = Instant::now();
        let app = visualizer_app(loud(), now);
        for (width, height) in [(80, 24), (120, 40), (60, 20), (40, 18), (20, 16)] {
            let (terminal, view) = drawn(&app, width, height, now);
            let area = view
                .visualizer_area
                .unwrap_or_else(|| panic!("{width}x{height}"));
            let rows = area_text(&terminal, area);
            let text = rows.join("\n");
            // Loud bands (smoothed to 0.91 of full) fill the lower rows and
            // most of the top one.
            assert!(
                rows[1..].iter().all(|r| r.contains('█')),
                "{width}x{height}:\n{text}"
            );
            assert!(rows[0].contains('▆'), "{width}x{height}:\n{text}");
            let meter = area.width >= 13 + 2 + MIN_METER_WIDTH;
            assert_eq!(rows[1].contains('L'), meter, "{width}x{height}:\n{text}");
            assert_eq!(rows[2].contains('R'), meter, "{width}x{height}:\n{text}");
            // Nothing escapes the area: the panels and status are intact.
            let screen = buffer_text(&terminal);
            assert!(screen.contains("Now Playing"), "{screen}");
            for line in screen.lines() {
                assert_eq!(line.width(), usize::from(width), "{screen}");
            }
        }
    }

    #[test]
    fn small_terminals_leave_the_visualizer_out() {
        let now = Instant::now();
        let app = visualizer_app(loud(), now);
        for (width, height) in [(80, 15), (19, 30), (10, 5), (1, 1)] {
            let (terminal, view) = drawn(&app, width, height, now);
            assert_eq!(view.visualizer_area, None, "{width}x{height}");
            let screen = buffer_text(&terminal);
            assert!(!screen.contains('█'), "{width}x{height}: {screen}");
        }
        // At the smallest size that shows it, the panels keep their rows.
        let (terminal, _) = drawn(&app, 20, 16, now);
        let screen = buffer_text(&terminal);
        assert!(screen.lines().next().unwrap().starts_with('┌'), "{screen}");
    }

    #[test]
    fn the_visualizer_is_silent_unless_playing() {
        let now = Instant::now();
        let mut app = visualizer_app(loud(), now);
        app.handle_playback_event(PlaybackEvent::Paused(true), now);
        let (terminal, view) = drawn(&app, 80, 24, now);
        let rows = area_text(&terminal, view.visualizer_area.unwrap());
        assert!(
            rows.iter().all(|r| !r.contains(['█', '▏', '▁'])),
            "{rows:?}"
        );
        // The meter labels stay, so the layout does not jump.
        assert!(rows[1].contains('L') && rows[2].contains('R'), "{rows:?}");
    }

    #[test]
    fn unreachable_bands_stay_empty_and_quiet_bands_are_low() {
        let now = Instant::now();
        let mut frame = loud();
        frame.bands[5] = None;
        frame.bands[6] = None;
        frame.bands[0] = Some(0.1);
        let app = visualizer_app(frame, now);
        for width in [40, 80] {
            let (terminal, view) = drawn(&app, width, 24, now);
            let area = view.visualizer_area.unwrap();
            let layout = visualizer_layout(area.width, true).unwrap();
            let rows = area_text(&terminal, area);
            let column = |bar: usize| -> String {
                let x = usize::from(layout.bars[bar].0);
                rows.iter().map(|r| r.chars().nth(x).unwrap()).collect()
            };
            // Band 0 at 0.091 of 24 eighths: two eighths, bottom row only.
            assert_eq!(column(0), "  ▂", "{width}: {rows:?}");
            assert_eq!(column(layout.bars.len() - 1), "   ", "{width}: {rows:?}");
            if !layout.spread {
                assert_eq!(column(3), "▆██", "{rows:?}");
                assert_eq!(column(5), "   ", "{rows:?}");
                continue;
            }
            // Spread: full bars up to the 2500 Hz band, none past it.
            let count = layout.bars.len();
            let last = (0..count).rev().find(|&bar| column(bar) != "   ").unwrap();
            assert_eq!(column(last - 1), "▆██", "{rows:?}");
            let fraction = |hz: f32| (hz / 63.0).ln() / (16000.0f32 / 63.0).ln();
            let at = |bar: usize| bar as f32 / (count - 1) as f32;
            assert!(at(last) <= fraction(2500.0), "{rows:?}");
            assert!(at(last + 1) > fraction(2500.0), "{rows:?}");
        }
    }

    #[test]
    fn visualizer_layout_at_several_widths() {
        let bars = |width: u16| visualizer_layout(width, true).unwrap().bars;
        // Too narrow for anything.
        assert_eq!(visualizer_layout(0, true), None);
        assert_eq!(visualizer_layout(12, true), None);
        // Narrow: seven one-column bands as before; a meter once 6 columns
        // are left after the gap.
        for width in [13, 20, 21, 41] {
            let layout = visualizer_layout(width, true).unwrap();
            assert!(!layout.spread, "{width}");
            assert_eq!(layout.bars, (0..7).map(|i| (i * 2, 1)).collect::<Vec<_>>());
        }
        assert_eq!(visualizer_layout(20, true).unwrap().meter, None);
        assert_eq!(visualizer_layout(21, true).unwrap().meter, Some((15, 6)));
        assert_eq!(visualizer_layout(41, true).unwrap().meter, Some((17, 24)));
        // Wide: the bars spread across up to the meter's gap.
        let expected = [
            // (width, bars, meter width)
            (42, 8, 13),
            (52, 8, 23),
            (53, 8, 24),
            (76, 14, 24),
            (116, 26, 24),
            (196, 48, 24),
            (500, 48, 24),
            (u16::MAX, 48, 24),
        ];
        for (width, count, meter) in expected {
            let layout = visualizer_layout(width, true).unwrap();
            assert!(layout.spread, "{width}");
            assert_eq!(layout.bars.len(), count, "{width}");
            assert_eq!(layout.meter, Some((width - meter, meter)), "{width}");
            let bars = &layout.bars;
            // One column apart, no wider than the room left of the meter's
            // two-column gap, which they reach.
            assert_eq!(bars[0].0, 0);
            for pair in bars.windows(2) {
                assert_eq!(pair[1].0, pair[0].0 + pair[0].1 + 1, "{width}");
            }
            let end = bars.last().map(|&(x, w)| x + w).unwrap();
            assert_eq!(end, width - meter - 2, "{width}");
            // Widths differ by at most one column; 2–3 columns below the cap.
            let narrowest = bars.iter().map(|b| b.1).min().unwrap();
            let widest = bars.iter().map(|b| b.1).max().unwrap();
            assert!(widest - narrowest <= 1, "{width}: {bars:?}");
            if count < 48 {
                assert!(narrowest >= 2 && widest <= 3, "{width}: {bars:?}");
            }
        }
        assert_eq!(
            bars(42),
            [
                (0, 2),
                (3, 3),
                (7, 2),
                (10, 3),
                (14, 2),
                (17, 3),
                (21, 2),
                (24, 3)
            ]
        );
    }

    /// A reading with a shape: a peak at 400 Hz and nothing at 16 kHz.
    fn shaped() -> coda_core::playback::VisualizerFrame {
        coda_core::playback::VisualizerFrame {
            levels: [1.0, 0.5],
            bands: [
                Some(0.2),
                Some(0.5),
                Some(1.0),
                Some(0.6),
                Some(0.3),
                Some(0.1),
                None,
            ],
        }
    }

    #[test]
    fn visualizer_snapshots_at_narrow_medium_and_wide_widths() {
        let now = Instant::now();
        let app = visualizer_app(shaped(), now);
        // Narrow (below 42 columns): seven one-column bands, as before.
        // Medium: eight bars of 2–3 columns, a 13-column meter. Wide: the
        // bars spread up to the meter; the 16 kHz band is missing, so
        // nothing is drawn past 6.3 kHz.
        let expected: [(u16, [&str; 3]); 3] = [
            (
                34,
                [
                    "    ▆                         ",
                    "  ▃ █ ▅        L ███████████▉ ",
                    "▄ █ █ █ ▇ ▂    R █████▉       ",
                ],
            ),
            (
                50,
                [
                    "       ▄▄ ▂▂▂                                 ",
                    "   ▂▂▂ ██ ███ ▂▂             L █████████████▋ ",
                    "▄▄ ███ ██ ███ ██ ▅▅▅         R ██████▉        ",
                ],
            ),
            (
                120,
                [
                    "                        ▄▄▄ ▆▆ ▅▅▅ ▃▃ ▁▁▁                                                                           ",
                    "          ▁▁▁ ▃▃ ▅▅▅ ██ ███ ██ ███ ██ ███ ▆▆ ▄▄▄ ▂▂ ▁▁▁                                     L ████████████████████  ",
                    "▄▄ ▆▆▆ ▇▇ ███ ██ ███ ██ ███ ██ ███ ██ ███ ██ ███ ██ ███ ▇▇ ▆▆▆ ▅▅ ▄▄▄ ▃▃                    R ██████████            ",
                ],
            ),
        ];
        for (width, rows) in expected {
            let (terminal, view) = drawn(&app, width, 24, now);
            let area = view.visualizer_area.unwrap();
            assert_eq!(area.width, width - 4);
            assert_eq!(area_text(&terminal, area), rows, "{width}");
        }
    }

    #[test]
    fn the_visualizer_reads_without_colour() {
        // With NO_COLOR, crossterm drops every colour; the bars must still
        // read. Every cell the visualizer sets is a block character or a
        // label, in one of the 16 basic colours, and bar heights differ by
        // shape alone.
        let now = Instant::now();
        let mut frame = loud();
        frame.bands[2] = Some(0.5);
        let app = visualizer_app(frame, now);
        let (terminal, view) = drawn(&app, 80, 24, now);
        let area = view.visualizer_area.unwrap();
        let buffer = terminal.backend().buffer();
        for y in area.y..area.bottom() {
            for x in area.x..area.right() {
                let cell = &buffer[(x, y)];
                assert!(
                    matches!(
                        cell.fg,
                        Color::Reset | Color::Cyan | Color::Green | Color::DarkGray
                    ),
                    "{:?}",
                    cell.fg
                );
                assert_eq!(cell.bg, Color::Reset);
                let c = cell.symbol().chars().next().unwrap();
                assert!(
                    c == ' '
                        || c == 'L'
                        || c == 'R'
                        || VERTICAL_EIGHTHS.contains(&c)
                        || HORIZONTAL_EIGHTHS.contains(&c),
                    "{c:?}"
                );
            }
        }
        let rows = area_text(&terminal, area);
        // Bar 4 of 14 lies near the quieter 400 Hz band.
        let layout = visualizer_layout(area.width, true).unwrap();
        let x = usize::from(layout.bars[4].0);
        let full: String = rows.iter().map(|r| r.chars().next().unwrap()).collect();
        let half: String = rows.iter().map(|r| r.chars().nth(x).unwrap()).collect();
        assert_ne!(full, half, "{rows:?}");
    }

    #[test]
    fn the_now_playing_bar_switches_when_the_next_track_is_heard() {
        let now = Instant::now();
        let mut app = App::new("/music".into());
        app.handle_scan_event(
            ScanEvent::Batch(vec![
                tagged("1.flac", "First Song", "Artist", 100),
                tagged("2.flac", "Second Song", "Artist", 100),
            ]),
            now,
        );
        open_folders(&mut app, now);
        let commands = app.handle_action(Action::Activate, now);
        let (load, next) = match commands.as_slice() {
            [
                PlaybackCommand::Load { load, .. },
                PlaybackCommand::SetNext {
                    next: Some((next, _)),
                    ..
                },
            ] => (*load, *next),
            other => panic!("{other:?}"),
        };
        app.handle_playback_event(PlaybackEvent::Started { load }, now);
        app.handle_playback_event(PlaybackEvent::Position(Duration::from_secs(99)), now);
        // mpv went on to the second song, which is not heard yet.
        app.handle_playback_event(
            PlaybackEvent::Advanced {
                from: load,
                to: next,
            },
            now,
        );
        let (terminal, _) = drawn(&app, 100, 24, now);
        let text = buffer_text(&terminal);
        let bar = text
            .lines()
            .find(|l| l.contains("[Playing]"))
            .unwrap_or_else(|| panic!("{text}"));
        assert!(bar.contains("First Song"), "{bar}");
        assert!(text.contains("1:39 / 1:40"), "{text}");
        assert!(text.contains("▶ Artist - First Song"), "{text}");
        // It is heard.
        app.handle_playback_event(PlaybackEvent::Started { load: next }, now);
        let (terminal, _) = drawn(&app, 100, 24, now);
        let text = buffer_text(&terminal);
        let bar = text.lines().find(|l| l.contains("[Playing]")).unwrap();
        assert!(bar.contains("Second Song"), "{bar}");
        assert!(text.contains("▶ Artist - Second Song"), "{text}");
    }

    #[test]
    fn a_visualizer_only_redraw_matches_a_full_redraw() {
        // Narrow, medium and wide layouts.
        for width in [34, 80, 160] {
            let now = Instant::now();
            let later = now + Duration::from_millis(40);
            let mut app = visualizer_app(shaped(), now);
            let (mut terminal, view) = drawn(&app, width, 24, now);
            let area = view.visualizer_area.unwrap();
            let mut last = terminal.backend().buffer().clone();
            let mut quiet = loud();
            quiet.levels = [0.0, 0.0];
            quiet.bands = [Some(0.0); coda_core::playback::VISUALIZER_BANDS];
            let load = app.player().current_load().unwrap();
            assert!(app.handle_visualizer(load, &quiet, later));
            redraw_visualizer(&mut terminal, &mut last, &app, area).unwrap();
            let partial = terminal.backend().buffer().clone();
            let (full, _) = drawn(&app, width, 24, now);
            assert_eq!(&partial, full.backend().buffer(), "{width}");
            assert_eq!(&last, full.backend().buffer(), "{width}");
            // A full draw after a partial one still works (buffers swapped).
            terminal
                .draw(|frame| draw(frame, &app, &mut ViewState::default(), now))
                .unwrap();
            assert_eq!(terminal.backend().buffer(), full.backend().buffer());
        }
    }

    #[test]
    fn overlays_and_inputs_turn_off_visualizer_only_redraws() {
        let now = Instant::now();
        let mut app = visualizer_app(loud(), now);
        assert!(drawn(&app, 80, 24, now).1.visualizer_drawable);
        app.handle_action(Action::ToggleHelp, now);
        let (_, view) = drawn(&app, 80, 24, now);
        assert_eq!(view.visualizer_area, None);
        assert!(!view.visualizer_drawable, "help covers it: no polling");
        app.handle_action(Action::CloseHelp, now);
        app.handle_action(Action::OpenSettings, now);
        assert!(!drawn(&app, 80, 24, now).1.visualizer_drawable);
        app.handle_settings_input(coda_core::onboarding::Input::Esc, now);
        assert!(!app.settings_open());
        app.handle_action(Action::OpenSearch, now);
        assert!(app.input_open());
        let (_, view) = drawn(&app, 80, 24, now);
        assert_eq!(view.visualizer_area, None);
        assert!(
            view.visualizer_drawable,
            "still shown, updated by full redraws"
        );
        // Too small: not drawable, whatever the setting.
        app.handle_action(Action::InputCancel, now);
        assert!(!drawn(&app, 80, 15, now).1.visualizer_drawable);
        app.handle_action(Action::ToggleVisualizer, now);
        assert!(drawn(&app, 80, 24, now).1.visualizer_drawable);
        assert!(!drawn(&app, 19, 24, now).1.visualizer_drawable);
    }

    #[test]
    fn help_overlay_lists_keys() {
        let now = Instant::now();
        let mut app = App::new("/music".into());
        app.handle_action(Action::ToggleHelp, now);
        let screen = render(&app, 80, 24, now);
        assert!(screen.contains(" Help "), "{screen}");
        assert!(screen.contains("switch panel"), "{screen}");
        assert!(screen.contains("Ctrl-C"), "{screen}");
        for text in [
            "Play in context / play entry",
            "Play shuffled / queue: shuffle",
            "Open / go up (Esc: leave results)",
            "Remove / move (queue, playlist)",
            "Queue: current / clear / save",
            "Seek −5 s, +5 s / volume up, down",
            "Add to a Navidrome playlist",
            "Playlists: new / rename / delete",
            "Mark for a quick mix / play marked",
            "Playlist: save / discard order",
            "Repeat (off/all/one) / autoplay",
            "Visualizer / Now playing screen",
            "Local / Navidrome / switch panel",
            "Streamed from Navidrome / marked",
        ] {
            assert!(screen.contains(text), "{text}: {screen}");
        }
        assert_eq!(
            help::MARKERS,
            format!("{REMOTE_MARKER} / {MARK_MARKER}"),
            "the help names the markers drawn"
        );
        // Also fits a tiny terminal without panicking.
        render(&app, 10, 5, now);
    }

    #[test]
    fn every_help_binding_is_reachable_at_80x24_and_smaller() {
        let now = Instant::now();
        for (width, height) in [(80, 24), (80, 12), (60, 8)] {
            let mut app = App::new("/music".into());
            app.handle_action(Action::ToggleHelp, now);
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            let mut view = ViewState::default();
            let mut seen = String::new();
            for _ in 0..help::BINDINGS.len() {
                terminal
                    .draw(|frame| draw(frame, &app, &mut view, now))
                    .unwrap();
                app.clamp_help_scroll(view.help_max_scroll);
                seen.push_str(&buffer_text(&terminal));
                app.handle_action(Action::Down, now);
            }
            for (key, what) in help::BINDINGS {
                assert!(seen.contains(what), "{width}x{height}: {key} {what}");
            }
            let fits = view.help_max_scroll == 0;
            assert_eq!(fits, height == 24, "{width}x{height}");
        }
    }

    #[test]
    fn now_playing_shows_the_repeat_mode() {
        let now = Instant::now();
        let mut app = App::new("/music".into());
        let screen = render(&app, 100, 20, now);
        assert!(!screen.contains("Repeat"), "off is not shown: {screen}");
        assert!(screen.contains("Vol 100%"), "{screen}");
        app.handle_action(Action::CycleRepeat, now);
        let screen = render(&app, 100, 20, now);
        assert!(screen.contains("Repeat all Vol 100%"), "{screen}");
        assert!(screen.contains("Repeat all"), "status line: {screen}");
        app.handle_action(Action::CycleRepeat, now);
        let screen = render(&app, 100, 20, now);
        assert!(screen.contains("Repeat one Vol 100%"), "{screen}");
        // Narrow terminals do not break the layout.
        render(&app, 12, 8, now);
        app.handle_action(Action::CycleRepeat, now);
        assert!(!render(&app, 100, 20, now).contains("Repeat one"));
    }

    #[test]
    fn the_player_bar_shows_the_autoplay_mode_beside_repeat() {
        let now = Instant::now();
        let mut app = App::new("/music".into());
        assert!(!render(&app, 100, 20, now).contains("Autoplay"));
        app.handle_action(Action::CycleAutoplay, now);
        let screen = render(&app, 100, 20, now);
        assert!(screen.contains(" Autoplay artist Vol 100%"), "{screen}");
        app.handle_action(Action::CycleRepeat, now);
        app.handle_action(Action::CycleAutoplay, now);
        let screen = render(&app, 100, 20, now);
        assert!(
            screen.contains(" Autoplay genre Repeat all Vol 100%"),
            "{screen}"
        );
        render(&app, 12, 8, now);
        app.handle_action(Action::CycleAutoplay, now);
        let screen = render(&app, 100, 20, now);
        assert!(screen.contains(" Repeat all Vol 100%"), "{screen}");
        assert!(!screen.contains("Autoplay genre"), "{screen}");
    }

    #[test]
    fn a_narrow_player_bar_drops_the_autoplay_mode_before_the_timeline() {
        let now = Instant::now();
        let mut app = App::new("/music".into());
        app.handle_action(Action::CycleAutoplay, now);
        assert!(render(&app, 70, 20, now).contains(" Autoplay artist Vol 100%"));
        for width in [30, 38] {
            let screen = render(&app, width, 20, now);
            assert!(!screen.contains("Autoplay artist"), "{width}: {screen}");
            assert!(screen.contains(" Vol 100%"), "{width}: {screen}");
            assert!(screen.contains("0:00 / --:-- ──"), "{width}: {screen}");
        }
    }

    #[test]
    fn narrow_layout_shows_only_the_focused_panel() {
        let now = Instant::now();
        let mut app = App::new("/music".into());
        app.handle_scan_event(ScanEvent::Batch(vec![tagged("a.flac", "A", "B", 1)]), now);
        let wide = render(&app, 80, 20, now);
        assert!(
            wide.contains("Local") && wide.contains("Queue (0)"),
            "{wide}"
        );
        let narrow = render(&app, 59, 20, now);
        assert!(narrow.contains("Local"), "{narrow}");
        assert!(!narrow.contains("Queue (0)"), "{narrow}");
        app.handle_action(Action::SwitchFocus, now);
        let narrow = render(&app, 59, 20, now);
        assert!(narrow.contains("Queue (0)"), "{narrow}");
        assert!(!narrow.contains("Local"), "{narrow}");
    }

    #[test]
    fn long_and_wide_names_truncate_without_breaking_the_layout() {
        let now = Instant::now();
        let mut app = App::new("/music".into());
        let long = "雨".repeat(80);
        app.handle_scan_event(
            ScanEvent::Batch(vec![tagged("x.flac", &long, "Ärtist\u{1b}[31m", 100)]),
            now,
        );
        app.handle_action(Action::Enqueue, now);
        for width in [40, 61, 100] {
            let screen = render(&app, width, 12, now);
            for line in screen.lines() {
                assert_eq!(line.width(), usize::from(width), "{screen}");
            }
            assert!(screen.contains('…'), "{screen}");
            assert!(!screen.contains('\u{1b}'), "{screen}");
        }
    }

    #[test]
    fn persistent_backend_error_shows_after_messages_expire() {
        let now = Instant::now();
        let mut app = App::new("/music".into());
        app.handle_playback_event(PlaybackEvent::BackendExited("mpv exited".into()), now);
        let later = now + crate::app::STATUS_TTL * 2;
        let screen = render(&app, 100, 12, later);
        assert!(
            screen.contains("Playback unavailable: mpv exited"),
            "{screen}"
        );
        assert!(screen.contains("[Unavailable]"), "{screen}");
    }

    /// Strings whose width differs between per-char and string measuring,
    /// plus other hostile input.
    const TRICKY: &[&str] = &[
        "",
        "❤️❤️❤️❤️❤️❤️❤️❤️❤️❤️❤️❤️❤️❤️❤️❤️❤️❤️❤️❤️",
        "👨‍👩‍👧‍👦👨‍👩‍👧‍👦👨‍👩‍👧‍👦 family",
        "👍🏽👍🏿 thumbs 👍🏻",
        "e\u{301}e\u{301}e\u{301} combining a\u{308}\u{308}",
        "雨雨雨雨雨雨雨雨雨雨雨雨雨雨雨",
        "🇳🇱🇯🇵🇺🇸🇧🇷 flags",
        "tab\there\nnew\u{1b}[31mline\u{7f}",
        "\u{202E}evil\u{202C} \u{2066}iso\u{2069} \u{200E}\u{200F}\u{061C}x",
        "mixed ❤️ 雨 e\u{301} 👨‍👩‍👧 🇳🇱 \u{202E}end",
    ];

    #[test]
    fn fit_never_exceeds_the_width() {
        for text in TRICKY {
            for width in 0..=40 {
                let out = fit(text, width);
                assert!(
                    out.width() <= width,
                    "fit({text:?}, {width}) = {out:?} has width {}",
                    out.width()
                );
                assert!(!out.chars().any(is_unsafe), "{out:?}");
            }
        }
    }

    #[test]
    fn row_line_never_exceeds_the_width() {
        for text in TRICKY {
            for width in 0..=40 {
                let line = row_line(text, Some("12:34".into()), width);
                assert!(
                    line.width() <= width,
                    "{text:?} at {width}: {}",
                    line.width()
                );
            }
        }
    }

    fn hostile_inputs() -> Vec<String> {
        let combining = format!("a{}{}", "\u{301}".repeat(100_000), "b".repeat(200));
        let mut mixed = String::new();
        while mixed.len() < 1_000_000 {
            mixed.push_str(TRICKY[(mixed.len() / 7) % TRICKY.len()]);
            mixed.push_str("\u{301}\u{301}\u{FE0F}\u{200D}");
        }
        vec![combining, mixed]
    }

    #[test]
    fn fit_tail_keeps_the_end_and_never_exceeds_the_width() {
        assert_eq!(fit_tail("hello", 5), "hello");
        assert_eq!(fit_tail("hello", 4), "…llo");
        assert_eq!(fit_tail("hello", 0), "");
        assert_eq!(fit_tail("雨雨雨", 4), "…雨");
        for text in TRICKY {
            for width in 0..=40 {
                let out = fit_tail(text, width);
                assert!(out.width() <= width, "{text:?} at {width}: {out:?}");
                assert!(!out.chars().any(is_unsafe), "{out:?}");
            }
        }
        for text in hostile_inputs() {
            for width in [0, 1, 10, 200] {
                let started = Instant::now();
                let out = fit_tail(&text, width);
                assert!(out.width() <= width);
                assert!(started.elapsed() < Duration::from_secs(1));
            }
        }
    }

    #[test]
    fn fit_is_bounded_on_hostile_input() {
        for text in hostile_inputs() {
            for width in [0, 1, 2, 10, 40, 200] {
                let started = Instant::now();
                let out = fit(&text, width);
                let elapsed = started.elapsed();
                assert!(out.width() <= width, "{width}: {}", out.width());
                assert!(out.chars().count() <= MAX_FIT_CHARS + 1);
                // Only guards against a quadratic regression; real cost is microseconds.
                assert!(
                    elapsed < Duration::from_secs(1),
                    "fit of {} bytes at width {width} took {elapsed:?}",
                    text.len()
                );
            }
        }
    }

    #[test]
    fn hostile_names_render_quickly() {
        let now = Instant::now();
        let mut app = App::new("/music".into());
        // Bypasses the ingestion cap on purpose: render must cope alone.
        let tracks = hostile_inputs()
            .into_iter()
            .enumerate()
            .map(|(i, name)| {
                let mut t = tagged(&format!("d/{i}.wav"), "x", "y", 60);
                t.title = name.clone();
                t.artist = Some(name);
                t
            })
            .collect();
        app.handle_scan_event(ScanEvent::Batch(tracks), now);
        open_folders(&mut app, now);
        app.handle_action(Action::Activate, now);
        app.handle_action(Action::Enqueue, now);
        let commands = app.handle_action(Action::Activate, now);
        assert!(!commands.is_empty());
        for width in [40, 120] {
            let started = Instant::now();
            let screen = render(&app, width, 14, now);
            let elapsed = started.elapsed();
            for line in screen.lines() {
                assert_eq!(line.width(), usize::from(width), "{screen}");
            }
            // Only guards against a quadratic regression; real cost is microseconds.
            assert!(elapsed < Duration::from_secs(1), "render took {elapsed:?}");
        }
    }

    #[test]
    fn scroll_follows_the_selection_minimally() {
        // Within the window: unchanged.
        assert_eq!(scroll_offset(0, 3, 100, 10), 0);
        assert_eq!(scroll_offset(5, 14, 100, 10), 5);
        // Past the bottom: the selection becomes the last visible row.
        assert_eq!(scroll_offset(0, 10, 100, 10), 1);
        assert_eq!(scroll_offset(5, 15, 100, 10), 6);
        // Past the top: the selection becomes the first visible row.
        assert_eq!(scroll_offset(20, 19, 100, 10), 19);
        // Jump to the end and back.
        assert_eq!(scroll_offset(0, 99, 100, 10), 90);
        assert_eq!(scroll_offset(90, 0, 100, 10), 0);
    }

    #[test]
    fn scroll_stays_valid_when_the_list_shrinks() {
        // Removing the last entries with the selection clamped to the end.
        assert_eq!(scroll_offset(90, 94, 95, 10), 85);
        assert_eq!(scroll_offset(85, 89, 90, 10), 80);
        // The list shrinks below the offset, or to fewer rows than a page.
        assert_eq!(scroll_offset(90, 3, 5, 10), 0);
        assert_eq!(scroll_offset(90, 4, 50, 10), 4);
        assert_eq!(scroll_offset(40, 45, 50, 10), 40);
        // A stale out-of-range selection is clamped.
        assert_eq!(scroll_offset(0, 500, 20, 10), 10);
    }

    #[test]
    fn scroll_handles_viewport_changes_and_degenerate_sizes() {
        // Shrinking keeps the selection visible, growing uses the room.
        assert_eq!(scroll_offset(10, 19, 100, 10), 10);
        assert_eq!(scroll_offset(10, 19, 100, 5), 15);
        assert_eq!(scroll_offset(15, 19, 100, 20), 15);
        assert_eq!(scroll_offset(95, 97, 100, 20), 80);
        // Empty list and zero height.
        assert_eq!(scroll_offset(7, 0, 0, 10), 0);
        assert_eq!(scroll_offset(7, 3, 100, 0), 0);
        // Height one: the selection is the only row.
        assert_eq!(scroll_offset(0, 0, 100, 1), 0);
        assert_eq!(scroll_offset(0, 42, 100, 1), 42);
        assert_eq!(scroll_offset(42, 41, 100, 1), 41);
    }

    /// An app whose queue holds `n` tracks from one folder, focused on the
    /// queue with entry 0 playing.
    fn queue_app(n: usize, title: impl Fn(usize) -> String, now: Instant) -> App {
        let mut app = App::new("/music".into());
        let tracks = (0..n)
            .map(|i| {
                let mut t = tagged(&format!("d/{i:05}.flac"), "x", "x", 60);
                t.title = title(i);
                t
            })
            .collect();
        app.handle_scan_event(ScanEvent::Batch(tracks), now);
        open_folders(&mut app, now);
        app.handle_action(Action::Enqueue, now); // the folder, recursively
        app.handle_action(Action::SwitchFocus, now);
        app.handle_action(Action::Activate, now);
        assert_eq!(app.player().queue().len(), n);
        app
    }

    fn rows_built_by(f: impl FnOnce()) -> usize {
        ROWS_BUILT.with(|n| n.set(0));
        f();
        ROWS_BUILT.with(|n| n.get())
    }

    fn draw_to(
        terminal: &mut Terminal<TestBackend>,
        app: &App,
        view: &mut ViewState,
        now: Instant,
    ) {
        terminal.draw(|f| draw(f, app, view, now)).unwrap();
    }

    #[test]
    fn large_queue_shows_the_selected_window_and_markers() {
        let now = Instant::now();
        let mut app = queue_app(10_000, |i| format!("song{i:05}"), now);
        let mut view = ViewState::default();
        // 14 rows - now playing (4) - status (1) = 9 panel rows, 7 inner.
        let mut terminal = Terminal::new(TestBackend::new(100, 14)).unwrap();
        draw_to(&mut terminal, &app, &mut view, now);
        let screen = buffer_text(&terminal);
        assert!(screen.contains("▶ x - song00000"), "{screen}");

        for _ in 0..9_995 {
            app.handle_action(Action::Down, now);
        }
        let built = rows_built_by(|| draw_to(&mut terminal, &app, &mut view, now));
        let screen = buffer_text(&terminal);
        // Selection is the last visible row; the window ends there.
        assert_eq!(view.queue_offset, 9_995 + 1 - 7);
        assert!(screen.contains("x - song09989"), "{screen}");
        assert!(
            screen.contains("> ") && screen.contains("x - song09995"),
            "{screen}"
        );
        assert!(!screen.contains("x - song09996"), "{screen}");
        assert!(!screen.contains("x - song00000"), "{screen}");
        assert!(!screen.contains('▶'), "{screen}");
        // Work scales with the viewport: queue rows plus library rows.
        assert!(built <= 2 * 7, "built {built} rows");

        // Selecting the playing entry again shows its marker.
        for _ in 0..9_995 {
            app.handle_action(Action::Up, now);
        }
        draw_to(&mut terminal, &app, &mut view, now);
        assert_eq!(view.queue_offset, 0);
        assert!(buffer_text(&terminal).contains("▶ x - song00000"));
    }

    #[test]
    fn offset_persists_and_follows_removal_and_resize() {
        let now = Instant::now();
        let mut app = queue_app(30, |i| format!("song{i:02}"), now);
        let mut view = ViewState::default();
        let mut terminal = Terminal::new(TestBackend::new(100, 14)).unwrap();
        for _ in 0..12 {
            app.handle_action(Action::Down, now);
        }
        draw_to(&mut terminal, &app, &mut view, now);
        assert_eq!(view.queue_offset, 6);
        // Moving up within the window does not scroll.
        app.handle_action(Action::Up, now);
        app.handle_action(Action::Up, now);
        draw_to(&mut terminal, &app, &mut view, now);
        assert_eq!(view.queue_offset, 6);
        // Growing the terminal keeps the selection visible.
        terminal.backend_mut().resize(100, 40);
        terminal
            .resize(ratatui::layout::Rect::new(0, 0, 100, 40))
            .unwrap();
        draw_to(&mut terminal, &app, &mut view, now);
        assert!(buffer_text(&terminal).contains("song10"));
        assert_eq!(view.queue_offset, 0);
        // Shrinking too (down to a one-row panel).
        terminal.backend_mut().resize(100, 7);
        terminal
            .resize(ratatui::layout::Rect::new(0, 0, 100, 7))
            .unwrap();
        draw_to(&mut terminal, &app, &mut view, now);
        assert!(buffer_text(&terminal).contains("song10"));
        // Removing entries from the end keeps the last rows on screen.
        terminal.backend_mut().resize(100, 14);
        terminal
            .resize(ratatui::layout::Rect::new(0, 0, 100, 14))
            .unwrap();
        for _ in 0..30 {
            app.handle_action(Action::Down, now);
        }
        draw_to(&mut terminal, &app, &mut view, now);
        for _ in 0..10 {
            app.handle_action(Action::Remove, now);
            draw_to(&mut terminal, &app, &mut view, now);
            let screen = buffer_text(&terminal);
            let last = app.player().queue().len() - 1;
            assert!(screen.contains(&format!("x - song{last:02}")), "{screen}");
        }
        assert_eq!(app.player().queue().len(), 20);
        assert_eq!(view.queue_offset, 13);
    }

    #[test]
    fn hostile_large_queue_renders_quickly() {
        let now = Instant::now();
        // Maximum-length (as capped at ingestion), mostly zero-width names.
        let hostile: Vec<String> = hostile_inputs()
            .into_iter()
            .map(|s| {
                s.chars()
                    .take(coda_core::model::MAX_METADATA_CHARS)
                    .collect()
            })
            .collect();
        let mut app = queue_app(10_000, |i| hostile[i % hostile.len()].clone(), now);
        for _ in 0..9_990 {
            app.handle_action(Action::Down, now);
        }
        let mut view = ViewState::default();
        let mut terminal = Terminal::new(TestBackend::new(100, 24)).unwrap();
        let started = Instant::now();
        let built = rows_built_by(|| draw_to(&mut terminal, &app, &mut view, now));
        let elapsed = started.elapsed();
        // Only guards against a regression to per-entry work.
        assert!(elapsed < Duration::from_secs(1), "render took {elapsed:?}");
        assert!(built <= 2 * 19, "built {built} rows");
    }

    #[test]
    fn bidi_controls_are_neutralised() {
        assert_eq!(fit("a\u{202E}b\u{2067}c\u{200F}d\u{061C}", 20), "a b c d ");
    }

    #[test]
    fn emoji_names_render_in_every_panel_without_breaking_the_layout() {
        let now = Instant::now();
        let mut app = App::new("/music".into());
        let heart = "❤️".repeat(60);
        let family = "👨‍👩‍👧‍👦".repeat(30);
        app.handle_scan_event(
            ScanEvent::Batch(vec![
                tagged(&format!("{heart}/{heart}.wav"), &heart, &family, 61),
                tagged(&format!("{heart}/b.wav"), &family, &heart, 62),
                tagged("x/c.wav", "🇳🇱👍🏽e\u{301}", "\u{202E}rtl", 63),
            ]),
            now,
        );
        // Open the emoji folder, enqueue both and play the first (fills
        // the library, queue and now-playing bar).
        open_folders(&mut app, now);
        app.handle_action(Action::Activate, now);
        app.handle_action(Action::Enqueue, now);
        app.handle_action(Action::Down, now);
        app.handle_action(Action::Enqueue, now);
        let commands = app.handle_action(Action::Up, now);
        assert!(commands.is_empty());
        let commands = app.handle_action(Action::Activate, now);
        let Some(PlaybackCommand::Load { load, .. }) = commands.first() else {
            panic!("{commands:?}");
        };
        app.handle_playback_event(PlaybackEvent::Started { load: *load }, now);
        for focus_queue in [false, true] {
            for width in [20, 40, 59, 60, 61, 80, 133] {
                let screen = render(&app, width, 14, now);
                for line in screen.lines() {
                    assert_eq!(line.width(), usize::from(width), "{width}:\n{screen}");
                }
                assert!(screen.contains('…'), "{screen}");
            }
            if !focus_queue {
                app.handle_action(Action::SwitchFocus, now);
            }
        }
    }

    #[test]
    fn fit_truncates_by_display_width() {
        assert_eq!(fit("hello", 5), "hello");
        assert_eq!(fit("hello", 4), "hel…");
        assert_eq!(fit("hello", 0), "");
        assert_eq!(fit("雨雨雨", 5), "雨雨…");
        assert_eq!(fit("雨雨雨", 4), "雨…");
        assert_eq!(fit("a\nb", 3), "a b");
    }

    #[test]
    fn time_formatting() {
        assert_eq!(format_time(Duration::from_secs(0)), "0:00");
        assert_eq!(format_time(Duration::from_secs(83)), "1:23");
        assert_eq!(format_time(Duration::from_secs(3725)), "1:02:05");
    }

    #[test]
    fn album_details_join_year_and_length_and_the_year_wins_when_narrow() {
        let mins = Some(Duration::from_secs(46 * 60 + 12));
        let hours = Some(Duration::from_secs(3600 + 12 * 60 + 5));
        let year = || Some("1959".to_owned());
        let detail = |first, length, width| album_detail("Kind of Blue", first, length, width);
        assert_eq!(detail(year(), mins, 80), Some("46:12 · 1959".into()));
        assert_eq!(detail(year(), hours, 80), Some("1:12:05 · 1959".into()));
        // Only what is known.
        assert_eq!(detail(None, mins, 80), Some("46:12".into()));
        assert_eq!(detail(year(), None, 80), Some("1959".into()));
        assert_eq!(detail(None, None, 80), None);
        // "Kind of Blue" (12) + a space + "46:12 · 1959" (12) = 25 columns.
        assert_eq!(detail(year(), mins, 25), Some("46:12 · 1959".into()));
        assert_eq!(detail(year(), mins, 24), Some("1959".into()));
        // A long name keeps at least MIN_NAME_WITH_LENGTH columns.
        let long = "A Love Supreme (Deluxe Edition, Remastered)";
        let width = MIN_NAME_WITH_LENGTH + 1 + 12;
        assert_eq!(
            album_detail(long, year(), mins, width),
            Some("46:12 · 1959".into())
        );
        assert_eq!(
            album_detail(long, year(), mins, width - 1),
            Some("1959".into())
        );
        // A hostile length never pushes the year out.
        assert_eq!(detail(year(), Some(Duration::MAX), 40), Some("1959".into()));
        // In a row: a short name is never cut for the length, and the
        // year shows wherever it did before.
        for width in 0..40 {
            let line = row_line("Kind of Blue", detail(year(), mins, width), width);
            let text = line.to_string();
            assert!(line.width() <= width, "{width}: {text:?}");
            if text.contains("46:12") {
                assert!(
                    text.starts_with("Kind of Blue ") && text.ends_with(" 46:12 · 1959"),
                    "{width}: {text:?}"
                );
            }
            let year_only = row_line("Kind of Blue", year(), width).to_string();
            assert_eq!(text.contains("1959"), year_only.contains("1959"), "{width}");
        }
    }

    #[test]
    fn navidrome_album_rows_show_year_and_length() {
        let style = RowStyle {
            album_artist: false,
            song_artist: false,
        };
        let mut album = Album {
            cover_art: None,
            artist_id: None,
            play_count: None,
            genre: None,
            id: "k".into(),
            name: "Kind of Blue".into(),
            artist: Some("Miles Davis".into()),
            year: Some(1959),
            song_count: Some(5),
            duration: Some(Duration::from_secs(2772)),
        };
        let row = |album: &Album, width| remote_row(Row::Album(album), style, width).to_string();
        assert_eq!(
            row(&album, 40),
            format!("Kind of Blue{}46:12 · 1959", " ".repeat(16))
        );
        assert_eq!(row(&album, 20), "Kind of Blue    1959");
        album.duration = Some(Duration::from_secs(4325));
        assert!(row(&album, 40).ends_with(" 1:12:05 · 1959"));
        album.year = None;
        assert!(row(&album, 40).ends_with(" 1:12:05"));
        album.duration = None;
        assert_eq!(row(&album, 40).trim_end(), "Kind of Blue");
    }

    // ----- local search ------------------------------------------------

    fn search_local(app: &mut App, query: &str, now: Instant) {
        app.handle_action(Action::OpenSearch, now);
        for c in query.chars() {
            app.handle_action(Action::InputChar(c), now);
        }
        app.handle_action(Action::InputSubmit, now);
    }

    fn finish_scan(app: &mut App, tracks: usize, now: Instant) {
        app.handle_scan_event(
            ScanEvent::Finished {
                tracks,
                skipped: 0,
                errors: 0,
            },
            now,
        );
    }

    #[test]
    fn local_search_input_and_results() {
        let now = Instant::now();
        let mut app = App::new("/music".into());
        app.handle_scan_event(
            ScanEvent::Batch(vec![
                tagged("a/1.flac", "Blue in Green", "Miles Davis", 337),
                tagged("a/2.flac", "So What", "Miles Davis", 562),
                tagged(
                    "b/3.flac",
                    "\u{202E}Blue\u{1b}[31m Evil",
                    "❤️".repeat(40).as_str(),
                    60,
                ),
            ]),
            now,
        );
        open_folders(&mut app, now);
        // The input line sits at the top of the Local panel, with its hint.
        app.handle_action(Action::OpenSearch, now);
        for c in "blue".chars() {
            app.handle_action(Action::InputChar(c), now);
        }
        let mut terminal = Terminal::new(TestBackend::new(100, 14)).unwrap();
        let mut view = ViewState::default();
        draw_to(&mut terminal, &app, &mut view, now);
        let screen = buffer_text(&terminal);
        assert!(screen.contains("│Search: blue"), "{screen}");
        assert!(screen.contains("Enter search · Esc cancel"), "{screen}");
        assert!(screen.contains("a/"), "the tree stays visible: {screen}");
        terminal
            .backend_mut()
            .assert_cursor_position((1 + 8 + 4, 1));
        app.handle_action(Action::InputSubmit, now);
        let screen = render(&app, 100, 14, now);
        assert!(!screen.contains("Search: "), "{screen}");
        assert!(
            screen.contains("Local (scanned so far): 2 results for \"blue\""),
            "{screen}"
        );
        assert!(screen.contains("> Miles Davis - Blue in Green"), "{screen}");
        assert!(screen.contains("5:37"), "{screen}");
        assert!(!screen.contains("So What"), "{screen}");
        assert!(
            !screen.contains('\u{1b}') && !screen.contains('\u{202E}'),
            "{screen}"
        );
        for width in [20, 59, 100] {
            assert_full_width(&render(&app, width, 14, now), width);
        }
        // After the scan, the title no longer qualifies the results.
        finish_scan(&mut app, 3, now);
        search_local(&mut app, "nothing here", now);
        let screen = render(&app, 100, 14, now);
        assert!(
            screen.contains("Local: 0 results for \"nothing here\""),
            "{screen}"
        );
        assert!(
            screen.contains("No matches (h or Esc to go back)"),
            "{screen}"
        );
        // Back to the tree.
        app.handle_action(Action::Back, now);
        let screen = render(&app, 100, 14, now);
        assert!(screen.contains("┌ Local › Folders ─"), "{screen}");
        assert!(screen.contains("> a/"), "{screen}");
    }

    #[test]
    fn local_search_results_are_capped_and_scroll_with_the_selection() {
        let now = Instant::now();
        let mut app = App::new("/music".into());
        let tracks: Vec<Track> = (0..1234)
            .map(|i| tagged(&format!("d/{i:04}.flac"), &format!("Song {i:04}"), "x", 1))
            .collect();
        app.handle_scan_event(ScanEvent::Batch(tracks), now);
        finish_scan(&mut app, 1234, now);
        search_local(&mut app, "song", now);
        let mut terminal = Terminal::new(TestBackend::new(100, 14)).unwrap();
        let mut view = ViewState::default();
        let built = rows_built_by(|| draw_to(&mut terminal, &app, &mut view, now));
        let screen = buffer_text(&terminal);
        assert!(
            screen.contains("Local: 1,000 of 1,234 results for \"song\""),
            "{screen}"
        );
        assert!(built < 30, "only visible rows are built: {built}");
        for _ in 0..1500 {
            app.handle_action(Action::Down, now);
        }
        draw_to(&mut terminal, &app, &mut view, now);
        let screen = buffer_text(&terminal);
        assert!(screen.contains("> x - Song 0999"), "{screen}");
        assert!(!screen.contains("Song 1000"), "{screen}");
    }

    // ----- Navidrome ---------------------------------------------------

    use coda_core::navidrome::browse::{Content, FetchRequest, FetchResponse};
    use coda_core::navidrome::{Album, Artist, SearchResults};

    fn nav_client() -> coda_core::navidrome::Client {
        coda_core::navidrome::Client::new(
            coda_core::navidrome::client::parse_base_url("https://secret-host.example/nd").unwrap(),
            "u".into(),
            coda_core::navidrome::Password::new("p".into()),
        )
        .unwrap()
    }

    /// Navidrome only, with Artists opened from Home; its request is
    /// returned unanswered.
    fn nav_app() -> (App, FetchRequest) {
        let mut app = App::with_sources(None, Some(nav_client()));
        let now = Instant::now();
        // Past "Shuffle all" and Playlists, to Artists.
        app.handle_action(Action::Down, now);
        app.handle_action(Action::Down, now);
        app.handle_action(Action::Activate, now);
        let request = app.take_fetch_requests().remove(0);
        (app, request)
    }

    fn answer(
        app: &mut App,
        request: &FetchRequest,
        result: Result<Content, coda_core::navidrome::Error>,
    ) {
        app.handle_fetch_response(
            FetchResponse {
                generation: Default::default(),
                id: request.id,
                resource: request.resource.clone(),
                result,
            },
            Instant::now(),
        );
    }

    fn nav_artist(id: &str, name: &str) -> Artist {
        Artist {
            cover_art: None,
            id: id.into(),
            name: name.into(),
            album_count: Some(3),
        }
    }

    fn nav_track(id: &str, title: &str, artist: &str, secs: u64) -> Track {
        Track::navidrome(
            id.into(),
            TrackMetadata {
                title: Some(title.into()),
                artist: Some(artist.into()),
                duration: Some(Duration::from_secs(secs)),
                ..TrackMetadata::default()
            },
        )
    }

    fn assert_full_width(screen: &str, width: u16) {
        for line in screen.lines() {
            assert_eq!(line.width(), usize::from(width), "{screen}");
        }
    }

    #[test]
    fn navidrome_loading_and_artists() {
        let now = Instant::now();
        let (mut app, request) = nav_app();
        let screen = render(&app, 100, 14, now);
        assert!(screen.contains("Loading…"), "{screen}");
        app.handle_navidrome_ping(Ok(()), now);
        answer(
            &mut app,
            &request,
            Ok(Content::Artists(vec![
                nav_artist("1", "Miles Davis"),
                nav_artist("2", "\u{202E}Evil\u{1b}[31m"),
            ])),
        );
        let screen = render(&app, 100, 14, now);
        assert!(
            screen.contains("Navidrome (connected) › Artists"),
            "{screen}"
        );
        assert!(screen.contains("> Miles Davis"), "{screen}");
        assert!(screen.contains("3 albums"), "{screen}");
        assert!(
            !screen.contains('\u{1b}') && !screen.contains('\u{202E}'),
            "{screen}"
        );
        assert!(!screen.contains("Loading…"), "{screen}");
        assert_full_width(&screen, 100);
        // Albums of an artist: breadcrumb title and loading.
        app.handle_action(Action::Activate, now);
        let screen = render(&app, 100, 14, now);
        assert!(
            screen.contains("Navidrome (connected) › Artists › Miles Davis"),
            "{screen}"
        );
        assert!(screen.contains("Loading…"), "{screen}");
        let albums = app.take_fetch_requests().remove(0);
        answer(
            &mut app,
            &albums,
            Ok(Content::Albums(vec![Album {
                cover_art: None,
                artist_id: None,
                play_count: None,
                genre: None,
                id: "k".into(),
                name: "Kind of Blue".into(),
                artist: Some("Miles Davis".into()),
                year: Some(1959),
                song_count: None,
                duration: None,
            }])),
        );
        let screen = render(&app, 100, 14, now);
        assert!(screen.contains("> Kind of Blue"), "{screen}");
        assert!(screen.contains("1959"), "{screen}");
    }

    #[test]
    fn navidrome_errors_render_inline_without_urls() {
        let now = Instant::now();
        let (mut app, request) = nav_app();
        answer(&mut app, &request, Err(coda_core::navidrome::Error::Auth));
        app.handle_navidrome_ping(Err(coda_core::navidrome::Error::Auth), now);
        let screen = render(&app, 100, 14, now);
        assert!(
            screen.contains("Error: authentication failed (R to retry)"),
            "{screen}"
        );
        assert!(screen.contains("Navidrome (not connected)"), "{screen}");
        assert!(!screen.contains("secret-host"), "{screen}");
        // Hostile server message: sanitised and truncated.
        app.handle_action(Action::Refresh, now);
        let retry = app.take_fetch_requests().remove(0);
        answer(
            &mut app,
            &retry,
            Err(coda_core::navidrome::Error::Server {
                code: 0,
                message: format!("\u{1b}[2J{}", "❤️".repeat(200)),
            }),
        );
        for width in [40, 100] {
            let screen = render(&app, width, 14, now);
            assert!(screen.contains("Error: server error 0:"), "{screen}");
            assert!(!screen.contains('\u{1b}'), "{screen}");
            assert_full_width(&screen, width);
        }
    }

    #[test]
    fn search_input_and_results() {
        let now = Instant::now();
        let (mut app, request) = nav_app();
        answer(&mut app, &request, Ok(Content::Artists(Vec::new())));
        let screen = render(&app, 100, 14, now);
        assert!(screen.contains("No artists"), "{screen}");
        app.handle_action(Action::OpenSearch, now);
        for c in "blue\u{202E}x".chars() {
            app.handle_action(Action::InputChar(c), now);
        }
        let mut terminal = Terminal::new(TestBackend::new(100, 14)).unwrap();
        let mut view = ViewState::default();
        draw_to(&mut terminal, &app, &mut view, now);
        let screen = buffer_text(&terminal);
        assert!(screen.contains("│Search: blue x"), "{screen}");
        assert!(screen.contains("No artists"), "{screen}");
        // The cursor sits after the query (border + prompt + 6 chars).
        terminal
            .backend_mut()
            .assert_cursor_position((1 + 8 + 6, 1));
        assert!(screen.contains("Enter search · Esc cancel"), "{screen}");
        // Too narrow for the hint: only the query.
        let narrow = render(&app, 30, 14, now);
        assert!(!narrow.contains("Esc cancel"), "{narrow}");
        assert_full_width(&narrow, 30);
        // A long query shows its end.
        for _ in 0..200 {
            app.handle_action(Action::InputChar('z'), now);
        }
        app.handle_action(Action::InputChar('!'), now);
        for width in [30, 100] {
            let screen = render(&app, width, 14, now);
            assert!(screen.contains("Search: …zzz"), "{screen}");
            assert!(screen.contains("z!"), "{screen}");
            assert_full_width(&screen, width);
        }
        for _ in 0..201 {
            app.handle_action(Action::InputBackspace, now);
        }
        app.handle_action(Action::InputSubmit, now);
        let search = app.take_fetch_requests().remove(0);
        let screen = render(&app, 140, 14, now);
        assert!(!screen.contains("Search: "), "{screen}");
        assert!(
            screen.contains("Navidrome (connected) › Artists › Search \"blue x\""),
            "{screen}"
        );
        // A narrow panel cuts the start of the path, not the shown view.
        let screen = render(&app, 40, 14, now);
        assert!(
            screen.contains("(connected) › …") && screen.contains("\"blue x\" ┐"),
            "{screen}"
        );
        answer(
            &mut app,
            &search,
            Ok(Content::Search(SearchResults {
                artists: vec![nav_artist("1", "Blue Note Band")],
                albums: vec![Album {
                    cover_art: None,
                    artist_id: None,
                    play_count: None,
                    genre: None,
                    id: "b".into(),
                    name: "Blue Train".into(),
                    artist: Some("John Coltrane".into()),
                    year: None,
                    song_count: None,
                    duration: None,
                }],
                tracks: vec![nav_track("s", "Blue in Green", "Miles Davis", 337)],
            })),
        );
        let screen = render(&app, 100, 14, now);
        for expected in [
            "Artists",
            "> Blue Note Band",
            "Albums",
            "Blue Train — John Coltrane",
            "Songs",
            "Miles Davis - Blue in Green",
            "5:37",
        ] {
            assert!(screen.contains(expected), "{expected}:\n{screen}");
        }
        let screen = render(&app, 20, 14, now);
        assert_full_width(&screen, 20);
    }

    #[test]
    fn remote_tracks_are_marked_in_the_queue_and_now_playing_bar() {
        let now = Instant::now();
        assert_eq!(REMOTE_MARKER.width(), 1);
        assert_eq!(REMOTE_MARKER.chars().count(), 1);
        assert_eq!(MARK_MARKER.width(), 1);
        assert_eq!(MARK_MARKER.chars().count(), 1);
        let mut app = App::with_sources(Some("/music".into()), Some(nav_client()));
        app.handle_scan_event(
            ScanEvent::Batch(vec![tagged("l.flac", "Local Song", "Band", 61)]),
            now,
        );
        open_folders(&mut app, now);
        app.handle_action(Action::Enqueue, now);
        app.handle_action(Action::SelectNavidrome, now);
        app.handle_action(Action::Down, now);
        app.handle_action(Action::Activate, now);
        let request = app.take_fetch_requests().remove(0);
        answer(
            &mut app,
            &request,
            Ok(Content::Artists(vec![nav_artist("1", "A")])),
        );
        app.handle_action(Action::Activate, now);
        let albums = app.take_fetch_requests().remove(0);
        answer(
            &mut app,
            &albums,
            Ok(Content::Albums(vec![Album {
                cover_art: None,
                artist_id: None,
                play_count: None,
                genre: None,
                id: "x".into(),
                name: "X".into(),
                artist: None,
                year: None,
                song_count: None,
                duration: None,
            }])),
        );
        app.handle_action(Action::Open, now);
        let songs = app.take_fetch_requests().remove(0);
        let mut no_duration = nav_track("r2", "No Length", "Remote", 0);
        no_duration.duration = None;
        answer(
            &mut app,
            &songs,
            Ok(Content::Songs(vec![
                nav_track("r1", "Remote Song", "Cloud", 125),
                no_duration,
            ])),
        );
        app.handle_action(Action::Down, now);
        app.handle_action(Action::Enqueue, now);
        app.handle_action(Action::Up, now);
        app.handle_action(Action::Enqueue, now);
        // Play the remote song from the queue, keeping the local one.
        app.handle_action(Action::SwitchFocus, now);
        app.handle_action(Action::Down, now);
        app.handle_action(Action::Down, now);
        let commands = app.handle_action(Action::Activate, now);
        let Some(PlaybackCommand::Load { load, .. }) = commands.first() else {
            panic!("{commands:?}");
        };
        app.handle_playback_event(PlaybackEvent::Started { load: *load }, now);
        let screen = render(&app, 100, 14, now);
        assert!(
            screen.contains("[Playing] ☁ Remote Song — Cloud"),
            "{screen}"
        );
        let lines: Vec<&str> = screen.lines().collect();
        let row = |text: &str| {
            *lines
                .iter()
                .find(|l| l.contains(text))
                .unwrap_or_else(|| panic!("{text}:\n{screen}"))
        };
        assert!(row("Band - Local Song").contains("1:01"), "{screen}");
        assert!(!row("Band - Local Song").contains('☁'), "{screen}");
        assert!(row("▶ Cloud - Remote Song").contains("☁ 2:05"), "{screen}");
        assert!(
            row("Remote - No Length")
                .trim_end_matches('│')
                .trim_end()
                .ends_with('☁')
        );
        // The marker never breaks the layout, at any width.
        for width in [10, 20, 40, 59, 61, 100] {
            for focus_queue in [false, true] {
                if focus_queue != (app.focus() == Focus::Queue) {
                    app.handle_action(Action::SwitchFocus, now);
                }
                let screen = render(&app, width, 14, now);
                assert_full_width(&screen, width);
            }
        }
    }

    // ----- local Home, tag lists and playlists ---------------------------

    fn album_track(rel: &str, title: &str, artist: &str, album_artist: &str, album: &str) -> Track {
        let some = |s: &str| (!s.is_empty()).then(|| s.to_owned());
        Track::local(
            format!("/music/{rel}").into(),
            TrackMetadata {
                title: Some(title.into()),
                artist: some(artist),
                album_artist: some(album_artist),
                album: some(album),
                track_no: rel
                    .rsplit('/')
                    .next()
                    .and_then(|f| f.get(..2)?.parse().ok()),
                duration: Some(Duration::from_secs(90)),
                ..TrackMetadata::default()
            },
        )
    }

    #[test]
    fn local_album_rows_show_a_length_only_when_every_track_has_one() {
        let now = Instant::now();
        let mut app = App::new("/music".into());
        let mut unknown = album_track("p/02.flac", "Two", "Band", "", "Partial");
        unknown.duration = None;
        let mut long = album_track("l/01.flac", "Suite", "Band", "", "Long");
        long.duration = Some(Duration::from_secs(4325));
        app.handle_scan_event(
            ScanEvent::Batch(vec![
                album_track("p/01.flac", "One", "Band", "", "Partial"),
                unknown,
                long,
                album_track("w/01.flac", "A", "Band", "", "Whole"),
                album_track("w/02.flac", "B", "Band", "", "Whole"),
            ]),
            now,
        );
        // Home → Albums.
        local_press(
            &mut app,
            &[
                Action::Down,
                Action::Down,
                Action::Down,
                Action::Down,
                Action::Activate,
            ],
            now,
        );
        let screen = render(&app, 100, 16, now);
        assert!(screen.contains("› Albums (A–Z)"), "{screen}");
        let lines: Vec<&str> = screen.lines().collect();
        let line = |text: &str| *lines.iter().find(|l| l.contains(text)).unwrap();
        assert!(
            line("Long — Band").contains(" 1:12:05 · 1 track│"),
            "{screen}"
        );
        assert!(
            line("Whole — Band").contains(" 3:00 · 2 tracks│"),
            "{screen}"
        );
        // A track of unknown length: no total rather than a short one.
        assert!(line("Partial — Band").contains(" 2 tracks│"), "{screen}");
        assert!(!line("Partial — Band").contains('·'), "{screen}");
    }

    fn local_press(app: &mut App, actions: &[Action], now: Instant) {
        for action in actions {
            app.handle_action(*action, now);
        }
    }

    fn genre_track(rel: &str, artist: &str, album: &str, genres: &[&str]) -> Track {
        let mut track = album_track(rel, rel, artist, "", album);
        track.genres = genres.iter().map(|g| (*g).to_owned()).collect();
        track
    }

    #[test]
    fn marked_rows_saved_mixes_and_the_playing_mix_show() {
        let now = Instant::now();
        let mut app = App::new("/music".into());
        app.handle_scan_event(
            ScanEvent::Batch(vec![
                genre_track("k/01.flac", "Miles Davis", "Kind of Blue", &["Jazz"]),
                genre_track("p/01.flac", "Yes", "Close to the Edge", &["Prog"]),
            ]),
            now,
        );
        // Home lists Mixes after Genres.
        let screen = render(&app, 100, 16, now);
        let lines: Vec<&str> = screen.lines().collect();
        let at = |text: &str| lines.iter().position(|l| l.contains(text)).unwrap();
        assert_eq!(at("Mixes"), at("Genres") + 1, "{screen}");
        // `m` on a genre marks it.
        local_press(&mut app, &[Action::Down; 5], now);
        local_press(
            &mut app,
            &[Action::Activate, Action::Down, Action::ToggleMark],
            now,
        );
        let screen = render(&app, 100, 16, now);
        assert!(
            screen.contains(&format!("> {MARK_MARKER} Prog")),
            "{screen}"
        );
        assert!(!screen.contains(&format!("{MARK_MARKER} Jazz")), "{screen}");

        // An empty Mixes view says how to make one.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mixes.json");
        app.set_mixes_path(Some(path.clone()));
        local_press(&mut app, &[Action::Parent, Action::Down, Action::Open], now);
        let read = app.take_mixes_read().unwrap();
        app.mixes_loaded(read.read(), now);
        let screen = render(&app, 120, 16, now);
        assert!(screen.contains("No saved mixes"), "{screen}");
        // A saved mix shows what it holds; playing it names it in the
        // status bar.
        let mix = coda_core::mix::Mix::new(
            "Late night",
            coda_core::mix::MixSource::Local,
            vec![
                coda_core::mix::Ingredient::Genre {
                    name: "Jazz".into(),
                },
                coda_core::mix::Ingredient::Genre {
                    name: "Prog".into(),
                },
                coda_core::mix::Ingredient::Artist {
                    name: "Yes".into(),
                    id: None,
                },
            ],
        )
        .unwrap();
        coda_core::mix::store::add(&path, mix).unwrap();
        local_press(&mut app, &[Action::Refresh], now);
        let read = app.take_mixes_read().unwrap();
        app.mixes_loaded(read.read(), now);
        let screen = render(&app, 100, 16, now);
        assert!(screen.contains("› Mixes"), "{screen}");
        assert!(screen.contains("> Late night"), "{screen}");
        assert!(screen.contains("2 genres, 1 artist"), "{screen}");
        local_press(&mut app, &[Action::Activate], now);
        let load = app.take_mix_load().unwrap();
        app.mix_loaded(load.read(), now);
        let screen = render(&app, 100, 16, now);
        let status = screen.lines().last().unwrap();
        assert!(status.contains("Mix: Late night · "), "{screen}");
        // A long name gives way to the rest of the bar: while scanning
        // ("Scanning… 2 tracks "), 52 columns leave the label 10 and the
        // message 20.
        let narrow = render(&app, 52, 16, now);
        let status = narrow.lines().last().unwrap();
        assert!(
            status.contains("Mix: Late… · Scanning… 2 tracks"),
            "{narrow}"
        );
        assert!(status.contains("Playing mix Late"), "{narrow}");
        // Narrower, the label is left out and the message keeps its room.
        for width in [30, 38] {
            let narrow = render(&app, width, 16, now);
            let status = narrow.lines().last().unwrap();
            assert!(!status.contains("Mix:"), "{width}: {narrow}");
            assert!(status.contains("Scanning…"), "{width}: {narrow}");
            assert!(status.contains(" Playing"), "{width}: {narrow}");
        }
    }

    #[test]
    fn local_genres_list_their_counts_and_open_on_their_albums() {
        let now = Instant::now();
        let mut app = App::new("/music".into());
        app.handle_scan_event(
            ScanEvent::Batch(vec![
                genre_track("k/01.flac", "Miles Davis", "Kind of Blue", &["Jazz"]),
                genre_track("k/02.flac", "Miles Davis", "Kind of Blue", &["Jazz"]),
                genre_track("p/01.flac", "Yes", "Close to the Edge", &["Rock", "Prog"]),
                genre_track("r/01.flac", "Abba", "Arrival", &["rock"]),
                genre_track("x/01.flac", "Nobody", "Untagged", &[]),
            ]),
            now,
        );
        // Home → Genres, the last entry.
        local_press(&mut app, &[Action::Down; 5], now);
        local_press(&mut app, &[Action::Activate], now);
        let screen = render(&app, 100, 16, now);
        assert!(
            screen.contains("┌ Local (scanning…) › Genres ─"),
            "{screen}"
        );
        let lines: Vec<&str> = screen.lines().collect();
        let at = |text: &str| lines.iter().position(|l| l.contains(text)).unwrap();
        // A–Z, grouped case-insensitively, with album and track counts.
        assert!(
            at("> Jazz") < at("Prog") && at("Prog") < at("Rock"),
            "{screen}"
        );
        assert!(
            lines[at("Jazz")].contains("1 album · 2 tracks│"),
            "{screen}"
        );
        assert!(
            lines[at("Rock")].contains("2 albums · 2 tracks│"),
            "{screen}"
        );
        assert!(!screen.contains("Untagged"), "{screen}");
        // Narrow: the album count wins, on the Jazz row itself.
        let narrow = render(&app, 24, 16, now);
        let narrow_lines: Vec<&str> = narrow.lines().collect();
        let jazz = narrow_lines.iter().find(|l| l.contains("> Jazz")).unwrap();
        assert!(jazz.contains("1 album│"), "{narrow}");
        assert!(!jazz.contains("track"), "{narrow}");
        // A genre's albums, each with its artist, by artist.
        local_press(&mut app, &[Action::Down, Action::Down, Action::Open], now);
        let screen = render(&app, 100, 16, now);
        assert!(
            screen.contains("┌ Local (scanning…) › Genres › Rock ─"),
            "{screen}"
        );
        let lines: Vec<&str> = screen.lines().collect();
        let at = |text: &str| lines.iter().position(|l| l.contains(text)).unwrap();
        assert!(
            at("> Arrival — Abba") < at("Close to the Edge — Yes"),
            "{screen}"
        );
        assert!(lines[at("Arrival")].contains("1:30 · 1 track│"), "{screen}");
    }

    #[test]
    fn local_genres_without_genre_tags_say_so() {
        let now = Instant::now();
        let mut app = App::new("/music".into());
        app.handle_scan_event(
            ScanEvent::Batch(vec![genre_track("a/01.flac", "A", "A", &[])]),
            now,
        );
        app.handle_scan_event(
            ScanEvent::Finished {
                tracks: 1,
                skipped: 0,
                errors: 0,
            },
            now,
        );
        local_press(&mut app, &[Action::Down; 5], now);
        local_press(&mut app, &[Action::Activate], now);
        let screen = render(&app, 100, 12, now);
        assert!(screen.contains("No genre tags found"), "{screen}");
        // An empty library says what it always says.
        let mut app = App::new("/music".into());
        app.handle_scan_event(
            ScanEvent::Finished {
                tracks: 0,
                skipped: 0,
                errors: 0,
            },
            now,
        );
        local_press(&mut app, &[Action::Down; 5], now);
        local_press(&mut app, &[Action::Activate], now);
        let screen = render(&app, 100, 12, now);
        assert!(screen.contains("No music found in /music"), "{screen}");
    }

    #[test]
    fn genre_details_join_albums_and_tracks_and_albums_win_when_narrow() {
        let albums = || Some("2 albums".to_owned());
        let tracks = || Some("14 tracks".to_owned());
        let detail = |a, t, width| genre_detail("Jazz", a, t, width);
        assert_eq!(
            detail(albums(), tracks(), 80),
            Some("2 albums · 14 tracks".into())
        );
        assert_eq!(detail(None, tracks(), 80), Some("14 tracks".into()));
        assert_eq!(detail(albums(), None, 80), Some("2 albums".into()));
        assert_eq!(detail(None, None, 80), None);
        // "Jazz" (4) + a space + "2 albums · 14 tracks" (20) = 25 columns.
        assert_eq!(
            detail(albums(), tracks(), 25),
            Some("2 albums · 14 tracks".into())
        );
        assert_eq!(detail(albums(), tracks(), 24), Some("2 albums".into()));
        for width in 0..40 {
            let line = row_line("Jazz", detail(albums(), tracks(), width), width);
            assert!(line.width() <= width, "{width}: {line}");
        }
        // A long name keeps at least MIN_NAME_WITH_LENGTH columns.
        let long = "Progressive Electronic Berlin School";
        let width = MIN_NAME_WITH_LENGTH + 1 + "2 albums · 14 tracks".width();
        assert_eq!(
            genre_detail(long, albums(), tracks(), width),
            Some("2 albums · 14 tracks".into())
        );
        assert_eq!(
            genre_detail(long, albums(), tracks(), width - 1),
            Some("2 albums".into())
        );
        // Navidrome's shapes: songs, and counts the server may leave out.
        let songs = || Some("12 songs".to_owned());
        assert_eq!(detail(None, songs(), 80), Some("12 songs".into()));
        assert_eq!(
            detail(Some("3 albums".into()), songs(), 80),
            Some("3 albums · 12 songs".into())
        );
    }

    #[test]
    fn local_home_lists_and_playlists_render() {
        use coda_core::library::m3u::PlaylistFile;
        let now = Instant::now();
        let mut app = App::new("/music".into());
        app.handle_scan_event(
            ScanEvent::Batch(vec![
                album_track("k/01.flac", "So What", "Miles Davis", "", "Kind of Blue"),
                album_track("k/02.flac", "Freddie", "Miles Davis", "", "Kind of Blue"),
                album_track("h/01.flac", "Hit", "Guest", "Various Artists", "Hits"),
                album_track(
                    "h/02.flac",
                    "Other",
                    "Miles Davis",
                    "Various Artists",
                    "Hits",
                ),
                album_track("loose.flac", "Loose", "", "", ""),
            ]),
            now,
        );
        // Home, with the scanning note in the title.
        let screen = render(&app, 140, 16, now);
        assert!(screen.contains("┌ Local (scanning…) ─"), "{screen}");
        for (i, entry) in [
            "Shuffle all",
            "Playlists",
            "Folders",
            "Artists",
            "Albums",
            "Genres",
        ]
        .iter()
        .enumerate()
        {
            let mark = if i == 0 { "> " } else { "  " };
            assert!(screen.contains(&format!("│{mark}{entry} ")), "{screen}");
        }
        // Artists, with album counts.
        local_press(
            &mut app,
            &[Action::Down, Action::Down, Action::Down, Action::Activate],
            now,
        );
        let screen = render(&app, 140, 16, now);
        assert!(
            screen.contains("┌ Local (scanning…) › Artists ─"),
            "{screen}"
        );
        assert!(screen.contains("> Miles Davis"), "{screen}");
        assert!(screen.contains("Various Artists"), "{screen}");
        assert!(screen.contains("Unknown artist"), "{screen}");
        assert!(screen.contains("1 album"), "{screen}");
        // A compilation names each track's artist.
        local_press(
            &mut app,
            &[Action::Down, Action::Activate, Action::Open],
            now,
        );
        let screen = render(&app, 140, 16, now);
        assert!(
            screen.contains("Local (scanning…) › Artists › Various Artists › Hits"),
            "{screen}"
        );
        assert!(screen.contains("> 01 Guest - Hit"), "{screen}");
        assert!(screen.contains("02 Miles Davis - Other"), "{screen}");
        // The note goes once the scan finishes; playlists come before.
        app.handle_scan_event(
            ScanEvent::Playlist(PlaylistFile {
                path: "/music/Road.m3u".into(),
                name: "Road Trip".into(),
                entries: vec!["/music/k/02.flac".into(), "/music/gone.flac".into()],
                unresolved: 2,
                cut: false,
            }),
            now,
        );
        app.handle_scan_event(
            ScanEvent::Playlist(PlaylistFile {
                path: "/music/All.m3u".into(),
                name: "All good".into(),
                entries: vec!["/music/k/01.flac".into()],
                unresolved: 0,
                cut: true,
            }),
            now,
        );
        app.handle_scan_event(
            ScanEvent::Finished {
                tracks: 5,
                skipped: 0,
                errors: 0,
            },
            now,
        );
        let screen = render(&app, 140, 16, now);
        assert!(
            screen.contains("┌ Local › Artists › Various Artists › Hits ─"),
            "{screen}"
        );
        // Albums A–Z and by artist, each row with its artist.
        for _ in 0..4 {
            app.handle_action(Action::Parent, now);
        }
        local_press(&mut app, &[Action::Down, Action::Activate], now);
        let screen = render(&app, 140, 16, now);
        assert!(screen.contains("┌ Local › Albums (A–Z) ─"), "{screen}");
        let lines: Vec<&str> = screen.lines().collect();
        let at = |text: &str| lines.iter().position(|l| l.contains(text)).unwrap();
        assert!(at("Hits — Various Artists") < at("Kind of Blue — Miles Davis"));
        assert!(at("Kind of Blue — Miles Davis") < at("Unknown album — Unknown artist"));
        assert!(
            lines[at("Kind of Blue")].contains("3:00 · 2 tracks│"),
            "{screen}"
        );
        app.handle_action(Action::CycleSort, now);
        let screen = render(&app, 140, 16, now);
        assert!(
            screen.contains("┌ Local › Albums (by artist) ─"),
            "{screen}"
        );
        let lines: Vec<&str> = screen.lines().collect();
        let at = |text: &str| lines.iter().position(|l| l.contains(text)).unwrap();
        assert!(at("Kind of Blue — Miles Davis") < at("Hits — Various Artists"));
        // Playlists with their counts, A–Z.
        app.handle_action(Action::Parent, now);
        local_press(
            &mut app,
            &[Action::Up, Action::Up, Action::Up, Action::Activate],
            now,
        );
        let screen = render(&app, 140, 16, now);
        assert!(screen.contains("┌ Local › Playlists ─"), "{screen}");
        let lines: Vec<&str> = screen.lines().collect();
        let all = lines.iter().position(|l| l.contains("All good")).unwrap();
        let road = lines.iter().position(|l| l.contains("Road Trip")).unwrap();
        assert!(all < road, "{screen}");
        assert!(lines[all].contains("1 track│"), "{screen}");
        assert!(lines[road].contains("1 track, 3 missing"), "{screen}");
        // A playlist cut at the cap says so; its tracks show the artist.
        app.handle_action(Action::Open, now);
        let screen = render(&app, 140, 16, now);
        assert!(
            screen.contains("Local › Playlists › All good (cut: file too long)"),
            "{screen}"
        );
        assert!(screen.contains("> Miles Davis - So What"), "{screen}");
        for width in [20, 59, 100] {
            assert_full_width(&render(&app, width, 16, now), width);
        }
    }

    #[test]
    fn empty_local_lists_explain_themselves() {
        use coda_core::library::m3u::PlaylistFile;
        let now = Instant::now();
        let mut app = App::new("/music".into());
        local_press(&mut app, &[Action::Down, Action::Activate], now);
        let screen = render(&app, 100, 14, now);
        assert!(screen.contains("│Scanning…"), "{screen}");
        app.handle_scan_event(
            ScanEvent::Playlist(PlaylistFile {
                path: "/music/x.m3u".into(),
                name: "Gone".into(),
                entries: Vec::new(),
                unresolved: 4,
                cut: false,
            }),
            now,
        );
        app.handle_scan_event(
            ScanEvent::Finished {
                tracks: 0,
                skipped: 0,
                errors: 0,
            },
            now,
        );
        app.handle_action(Action::Open, now);
        let screen = render(&app, 100, 14, now);
        assert!(screen.contains("No tracks found (4 missing)"), "{screen}");
        app.handle_action(Action::Parent, now);
        app.handle_action(Action::Parent, now);
        local_press(
            &mut app,
            &[Action::Down, Action::Down, Action::Activate],
            now,
        );
        let screen = render(&app, 100, 14, now);
        assert!(screen.contains("No music found in /music"), "{screen}");
        let mut app = App::new("/music".into());
        app.handle_scan_event(
            ScanEvent::Finished {
                tracks: 0,
                skipped: 0,
                errors: 0,
            },
            now,
        );
        // "Shuffle all" in an empty library plays nothing and says so.
        local_press(&mut app, &[Action::Activate], now);
        let screen = render(&app, 100, 14, now);
        assert!(screen.contains("Nothing to play"), "{screen}");
        local_press(&mut app, &[Action::Down, Action::Activate], now);
        let screen = render(&app, 100, 14, now);
        assert!(
            screen.contains("No playlists (.m3u or .m3u8 files)"),
            "{screen}"
        );
    }

    #[test]
    fn a_large_local_album_list_renders_only_visible_rows() {
        let now = Instant::now();
        let mut app = App::new("/music".into());
        let tracks: Vec<Track> = (0..20_000)
            .map(|i| {
                album_track(
                    &format!("d/{i:05}.flac"),
                    "t",
                    &format!("Artist {}", i % 997),
                    "",
                    &format!("Album {i}"),
                )
            })
            .collect();
        app.handle_scan_event(ScanEvent::Batch(tracks), now);
        local_press(
            &mut app,
            &[
                Action::Down,
                Action::Down,
                Action::Down,
                Action::Down,
                Action::Activate,
            ],
            now,
        );
        assert_eq!(app.library_row_count(), 20_000);
        let mut terminal = Terminal::new(TestBackend::new(100, 24)).unwrap();
        let mut view = ViewState::default();
        let built = rows_built_by(|| draw_to(&mut terminal, &app, &mut view, now));
        assert!(built <= 19, "built {built} rows");
    }

    // ----- Navidrome Home, playlists and album lists ---------------------

    use coda_core::navidrome::browse::Resource as Res;
    use coda_core::navidrome::{AlbumPage, AlbumSort, Playlist};

    /// Navidrome only, connected, on Home, with Playlists (the entry
    /// below "Shuffle all") selected.
    fn nav_home() -> App {
        let mut app = App::with_sources(None, Some(nav_client()));
        app.handle_navidrome_ping(Ok(()), Instant::now());
        app.handle_action(Action::Down, Instant::now());
        app
    }

    fn press(app: &mut App, actions: &[Action]) {
        for action in actions {
            app.handle_action(*action, Instant::now());
        }
    }

    fn nav_album(id: &str, name: &str, artist: &str) -> Album {
        Album {
            cover_art: None,
            artist_id: None,
            play_count: None,
            genre: None,
            id: id.into(),
            name: name.into(),
            artist: Some(artist.into()),
            year: Some(1959),
            song_count: None,
            duration: None,
        }
    }

    #[test]
    fn home_and_playlists_render() {
        let now = Instant::now();
        let mut app = nav_home();
        let screen = render(&app, 100, 14, now);
        for expected in [
            "┌ Navidrome (connected) ─",
            "  Shuffle all",
            "> Playlists",
            "Artists",
            "Albums",
        ] {
            assert!(screen.contains(expected), "{expected}:\n{screen}");
        }
        assert!(!screen.contains("›"), "Home has no path: {screen}");
        press(&mut app, &[Action::Activate]);
        let request = app.take_fetch_requests().remove(0);
        assert_eq!(request.resource, Res::Playlists);
        answer(
            &mut app,
            &request,
            Ok(Content::Playlists(vec![
                Playlist {
                    cover_art: None,
                    id: "p1".into(),
                    name: "Road Trip".into(),
                    song_count: Some(12),
                    duration: Some(Duration::from_secs(2712)),
                    access: Default::default(),
                },
                Playlist {
                    cover_art: None,
                    id: "p2".into(),
                    name: "\u{202E}Huge\u{1b}[2J".into(),
                    song_count: Some(u32::MAX),
                    duration: Some(Duration::MAX),
                    access: Default::default(),
                },
                Playlist {
                    cover_art: None,
                    id: "p3".into(),
                    name: "Bare".into(),
                    song_count: None,
                    duration: None,
                    access: Default::default(),
                },
            ])),
        );
        let screen = render(&app, 100, 14, now);
        for expected in [
            "Navidrome (connected) › Playlists",
            "> Road Trip",
            "45:12 · 12 songs",
            "4,294,967,295 songs",
            "Bare",
        ] {
            assert!(screen.contains(expected), "{expected}:\n{screen}");
        }
        assert!(!screen.contains('\u{1b}') && !screen.contains('\u{202E}'));
        assert_full_width(&screen, 100);
        assert_full_width(&render(&app, 30, 14, now), 30);
        // A playlist's songs show their artist.
        press(&mut app, &[Action::Open]);
        let songs = app.take_fetch_requests().remove(0);
        answer(
            &mut app,
            &songs,
            Ok(Content::Songs(vec![
                nav_track("s1", "So What", "Miles Davis", 562),
                nav_track("s1", "So What", "Miles Davis", 562),
            ])),
        );
        let screen = render(&app, 100, 14, now);
        assert!(
            screen.contains("Navidrome (connected) › Playlists › Road Trip"),
            "{screen}"
        );
        assert_eq!(
            screen.matches("Miles Davis - So What").count(),
            2,
            "{screen}"
        );
        assert!(screen.contains("9:22"), "{screen}");
    }

    #[test]
    fn navidrome_genre_rows_show_albums_and_songs() {
        use coda_core::navidrome::api::RawGenre;
        let now = Instant::now();
        let mut app = nav_home();
        press(
            &mut app,
            &[Action::Down, Action::Down, Action::Down, Action::Activate],
        );
        let request = app.take_fetch_requests().remove(0);
        assert_eq!(request.resource, Res::Genres);
        let genre = |value: &str, album_count, song_count| {
            RawGenre {
                value: Some(value.into()),
                song_count,
                album_count,
            }
            .into_genre()
            .unwrap()
        };
        let genres = vec![
            genre("Jazz", Some(3), Some(12)),
            genre("Rock", None, Some(1)),
        ];
        answer(&mut app, &request, Ok(Content::Genres(genres)));
        let screen = render(&app, 100, 14, now);
        let lines: Vec<&str> = screen.lines().collect();
        let at = |text: &str| lines.iter().position(|l| l.contains(text)).unwrap();
        assert!(
            lines[at("> Jazz")].contains("3 albums · 12 songs│"),
            "{screen}"
        );
        // No album count from the server: the song count alone.
        assert!(lines[at("Rock")].contains(" 1 song│"), "{screen}");
        assert!(!lines[at("Rock")].contains("album"), "{screen}");
    }

    #[test]
    fn navidrome_home_lists_genres_after_albums() {
        let now = Instant::now();
        let mut app = nav_home();
        let screen = render(&app, 100, 14, now);
        let lines: Vec<&str> = screen.lines().collect();
        let at = |text: &str| lines.iter().position(|l| l.contains(text)).unwrap();
        assert!(at("  Albums ") + 1 == at("  Genres "), "{screen}");
        // Past Playlists, Artists and Albums.
        press(
            &mut app,
            &[Action::Down, Action::Down, Action::Down, Action::Activate],
        );
        let request = app.take_fetch_requests().remove(0);
        assert_eq!(request.resource, Res::Genres);
        let screen = render(&app, 100, 14, now);
        assert!(
            screen.contains("Navidrome (connected) › Genres"),
            "{screen}"
        );
        assert!(screen.contains("Loading…"), "{screen}");
        answer(&mut app, &request, Ok(Content::Genres(Vec::new())));
        let screen = render(&app, 100, 14, now);
        assert!(screen.contains("No genres"), "{screen}");
    }

    #[test]
    fn album_lists_show_the_sort_and_a_paging_footer() {
        let now = Instant::now();
        let mut app = nav_home();
        press(&mut app, &[Action::Down, Action::Down, Action::Activate]);
        let first = app.take_fetch_requests().remove(0);
        let screen = render(&app, 100, 14, now);
        assert!(
            screen.contains("Navidrome (connected) › Albums (A–Z)"),
            "{screen}"
        );
        assert!(screen.contains("Loading…"), "{screen}");
        let albums: Vec<Album> = (0..500)
            .map(|i| nav_album(&format!("al{i}"), &format!("Record {i:03}"), "Band"))
            .collect();
        answer(
            &mut app,
            &first,
            Ok(Content::AlbumPage(AlbumPage {
                albums,
                served: 500,
            })),
        );
        let mut terminal = Terminal::new(TestBackend::new(100, 14)).unwrap();
        let mut view = ViewState::default();
        draw_to(&mut terminal, &app, &mut view, now);
        let screen = buffer_text(&terminal);
        assert!(screen.contains("> Record 000 — Band"), "{screen}");
        assert!(screen.contains("1959"), "{screen}");
        assert!(!screen.contains("Loading more"), "{screen}");
        // 14 rows - 5 (now playing, status) - 2 borders.
        assert_eq!(view.remote_rows, 7);
        app.set_remote_rows(view.remote_rows);
        for _ in 0..493 {
            press(&mut app, &[Action::Down]);
        }
        let more = app.take_fetch_requests().remove(0);
        assert_eq!(
            more.resource,
            Res::AlbumPage {
                sort: AlbumSort::Name,
                offset: 500
            }
        );
        draw_to(&mut terminal, &app, &mut view, now);
        let screen = buffer_text(&terminal);
        assert!(screen.contains("> Record 493 — Band"), "{screen}");
        assert!(screen.contains("Loading more…"), "{screen}");
        assert_eq!(view.remote_rows, 6, "the footer takes a row");
        answer(&mut app, &more, Err(coda_core::navidrome::Error::Http(500)));
        draw_to(&mut terminal, &app, &mut view, now);
        let screen = buffer_text(&terminal);
        assert!(
            screen.contains("Could not load more — R to retry"),
            "{screen}"
        );
        assert!(!screen.contains("secret-host"), "{screen}");
        // The sort shows in the title.
        press(&mut app, &[Action::CycleSort, Action::CycleSort]);
        let screen = render(&app, 100, 14, now);
        assert!(
            screen.contains("Navidrome (connected) › Albums (newest)"),
            "{screen}"
        );
    }

    #[test]
    fn a_huge_playlist_renders_only_visible_rows() {
        let now = Instant::now();
        let mut app = nav_home();
        press(&mut app, &[Action::Activate]);
        let lists = app.take_fetch_requests().remove(0);
        answer(
            &mut app,
            &lists,
            Ok(Content::Playlists(vec![Playlist {
                cover_art: None,
                id: "big".into(),
                name: "Big".into(),
                song_count: Some(10_000),
                duration: None,
                access: Default::default(),
            }])),
        );
        press(&mut app, &[Action::Open]);
        let songs = app.take_fetch_requests().remove(0);
        let tracks: Vec<Track> = (0..10_000)
            .map(|i| nav_track(&format!("s{i}"), &format!("Song {i:05}"), "x", 60))
            .collect();
        answer(&mut app, &songs, Ok(Content::Songs(tracks)));
        for _ in 0..9_990 {
            press(&mut app, &[Action::Down]);
        }
        let mut terminal = Terminal::new(TestBackend::new(100, 24)).unwrap();
        let mut view = ViewState::default();
        let started = Instant::now();
        let built = rows_built_by(|| draw_to(&mut terminal, &app, &mut view, now));
        let elapsed = started.elapsed();
        assert!(elapsed < Duration::from_secs(1), "render took {elapsed:?}");
        assert!(built <= 2 * 19, "built {built} rows");
        let screen = buffer_text(&terminal);
        assert!(screen.contains("> x - Song 09990"), "{screen}");
    }

    #[test]
    fn help_lists_play_next_and_sort() {
        let keys: Vec<&str> = help::BINDINGS.iter().map(|(k, _)| *k).collect();
        assert!(keys.contains(&"a / A"), "{keys:?}");
        assert!(keys.contains(&"R / o"), "{keys:?}");
    }

    fn nav_playlist(
        id: &str,
        name: &str,
        owner: &str,
        songs: u32,
    ) -> coda_core::navidrome::Playlist {
        coda_core::navidrome::Playlist {
            cover_art: None,
            id: id.into(),
            name: name.into(),
            song_count: Some(songs),
            duration: None,
            access: coda_core::navidrome::Access {
                owner: Some(owner.into()),
                readonly: false,
            },
        }
    }

    /// Navidrome only, in the Playlists list holding `lists`.
    fn nav_playlists(lists: Vec<coda_core::navidrome::Playlist>) -> App {
        let mut app = nav_home();
        press(&mut app, &[Action::Activate]);
        let request = app.take_fetch_requests().remove(0);
        answer(&mut app, &request, Ok(Content::Playlists(lists)));
        app
    }

    #[test]
    fn the_playlist_picker_renders_new_playlist_first_then_own_playlists() {
        let mut app = nav_playlists(vec![
            nav_playlist("p1", "Zebra", "u", 3),
            nav_playlist("p2", "Theirs", "someone", 9),
            nav_playlist("p3", "apple", "u", 1),
        ]);
        press(&mut app, &[Action::AddToPlaylist, Action::Down]);
        let now = Instant::now();
        let screen = render(&app, 80, 24, now);
        assert!(screen.contains("Add Zebra to"), "{screen}");
        let new = screen.find(NEW_PLAYLIST_ROW).expect(&screen);
        let apple = screen.find("> apple").expect(&screen);
        let zebra = screen.rfind("Zebra").unwrap();
        assert!(new < apple && apple < zebra, "{screen}");
        assert!(
            screen.contains("1 song") && screen.contains("3 songs"),
            "{screen}"
        );
        // The other user's playlist appears in the list behind, not in the
        // picker: it shows once.
        assert_eq!(screen.matches("Theirs").count(), 1, "{screen}");
        assert_full_width(&screen, 80);
        render(&app, 20, 6, now);
        render(&app, 1, 1, now);
    }

    #[test]
    fn the_picker_says_when_the_playlists_are_loading_or_failed() {
        let (mut app, request) = nav_app();
        answer(
            &mut app,
            &request,
            Ok(Content::Artists(vec![nav_artist("a1", "Miles")])),
        );
        press(&mut app, &[Action::AddToPlaylist]);
        let lists = app.take_fetch_requests().remove(0);
        let now = Instant::now();
        let screen = render(&app, 80, 24, now);
        assert!(screen.contains("Add Miles to"), "{screen}");
        assert!(screen.contains(NEW_PLAYLIST_ROW), "{screen}");
        assert!(screen.contains("Loading your playlists…"), "{screen}");
        answer(
            &mut app,
            &lists,
            Err(coda_core::navidrome::Error::Http(503)),
        );
        let screen = render(&app, 80, 24, now);
        assert!(
            screen.contains("Could not load playlists: server returned HTTP 503"),
            "{screen}"
        );
        assert!(!screen.contains("secret-host"), "{screen}");
    }

    #[test]
    fn a_large_picker_builds_only_visible_rows() {
        let lists = (0..10_000)
            .map(|i| nav_playlist(&format!("p{i}"), &format!("List {i:05}"), "u", 1))
            .collect();
        let mut app = nav_playlists(lists);
        press(&mut app, &[Action::AddToPlaylist]);
        for _ in 0..5_000 {
            app.handle_action(Action::Down, Instant::now());
        }
        let now = Instant::now();
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        let mut view = ViewState::default();
        let built = rows_built_by(|| draw_to(&mut terminal, &app, &mut view, now));
        assert!(built < 60, "{built}");
        let screen = buffer_text(&terminal);
        assert!(screen.contains("> List 04999"), "{screen}");
    }

    #[test]
    fn the_name_prompt_shows_its_title_text_and_hint() {
        let mut app = nav_playlists(vec![nav_playlist("p1", "Road Trip", "u", 3)]);
        press(&mut app, &[Action::RenamePlaylist]);
        let now = Instant::now();
        let screen = render(&app, 80, 24, now);
        assert!(screen.contains("Rename playlist"), "{screen}");
        assert!(screen.contains("Road Trip"), "{screen}");
        assert!(screen.contains("Enter save · Esc cancel"), "{screen}");
        // Hostile pasted text stays on its line.
        app.handle_paste(&format!("\u{202E}{}", "雨".repeat(300)));
        let screen = render(&app, 80, 24, now);
        assert_full_width(&screen, 80);
        assert!(screen.contains("…雨"), "the end is shown: {screen}");
        render(&app, 10, 3, now);
        render(&app, 1, 1, now);
    }

    #[test]
    fn a_reordered_playlist_says_modified_and_read_only_edits_say_why() {
        let mut app = nav_playlists(vec![
            nav_playlist("p1", "Mine", "u", 2),
            nav_playlist("p2", "Theirs", "someone", 2),
        ]);
        press(&mut app, &[Action::Open]);
        let request = app.take_fetch_requests().remove(0);
        let songs = |owner: &str| {
            Content::PlaylistSongs(coda_core::navidrome::PlaylistSongs {
                tracks: vec![
                    nav_track("s1", "One", "Band", 60),
                    nav_track("s2", "Two", "Band", 60),
                ],
                served: 2,
                access: coda_core::navidrome::Access {
                    owner: Some(owner.into()),
                    readonly: false,
                },
                song_count: None,
            })
        };
        answer(&mut app, &request, Ok(songs("u")));
        press(&mut app, &[Action::MoveEntryDown]);
        let now = Instant::now();
        let screen = render(&app, 100, 24, now);
        assert!(screen.contains("› Mine (modified) ┐"), "{screen}");
        let two = screen.find("Band - Two").unwrap();
        let one = screen.find("> Band - One").unwrap();
        assert!(two < one, "{screen}");
        press(
            &mut app,
            &[Action::Back, Action::Parent, Action::Down, Action::Open],
        );
        let request = app.take_fetch_requests().remove(0);
        answer(&mut app, &request, Ok(songs("someone")));
        press(&mut app, &[Action::Remove]);
        let screen = render(&app, 100, 24, now);
        assert!(
            screen.contains(coda_core::navidrome::browse::READ_ONLY_OTHER),
            "{screen}"
        );
        assert!(!screen.contains("(modified)"), "{screen}");
    }
}
