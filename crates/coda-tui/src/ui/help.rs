//! The help overlay: a centred box listing the keymap.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph};

/// [`crate::ui::render::REMOTE_MARKER`] and
/// [`crate::ui::render::MARK_MARKER`] (checked by a test).
pub const MARKERS: &str = "☁ / ✓";

/// Key column, description column.
pub const BINDINGS: &[(&str, &str)] = &[
    ("j/k  ↓/↑", "Move selection"),
    ("Enter", "Play in context / play entry"),
    ("s", "Play shuffled / queue: shuffle"),
    ("l →  h ← Bksp", "Open / go up (Esc: leave results)"),
    ("a / A", "Add / play next (track, album, …)"),
    ("1 / 2  Tab", "Local / Navidrome / switch panel"),
    ("/", "Search (Enter run, Esc cancel)"),
    ("R / o", "Refresh (Navidrome) / sort albums"),
    ("D / J K", "Remove / move (queue, playlist)"),
    ("g / C C / S", "Queue: current / clear / save"),
    ("P", "Add to a Navidrome playlist"),
    ("m / M", "Mark for a quick mix / play marked"),
    ("N / e / D", "Playlists: new / rename / delete"),
    ("w / Esc", "Playlist: save / discard order"),
    ("r / u", "Repeat (off/all/one) / autoplay"),
    ("v / f", "Visualizer / Now playing screen"),
    ("Space  < / >", "Pause / previous / next"),
    (", .  + -", "Seek −5 s, +5 s / volume up, down"),
    ("O", "Settings (Navidrome)"),
    ("?  Esc", "Close help"),
    ("q  Ctrl-C", "Quit"),
    (MARKERS, "Streamed from Navidrome / marked"),
];

const KEY_WIDTH: usize = 14;

/// Draws the help box with its lines starting at `scroll` (clamped).
/// When not every line fits, the title says how to scroll. Returns the
/// largest scroll that still shows a full box of lines.
pub fn draw(frame: &mut Frame, area: Rect, scroll: usize) -> usize {
    let lines: Vec<Line> = BINDINGS
        .iter()
        .map(|(key, what)| {
            Line::from(vec![
                Span::styled(
                    format!(" {key:<KEY_WIDTH$}"),
                    Style::default().add_modifier(Modifier::BOLD),
                ),
                Span::raw(*what),
            ])
        })
        .collect();
    let width = (area.width).min(52);
    let height = (area.height).min(lines.len() as u16 + 2);
    let popup = Rect {
        x: area.x + area.width.saturating_sub(width) / 2,
        y: area.y + area.height.saturating_sub(height) / 2,
        width,
        height,
    };
    let visible = usize::from(height.saturating_sub(2));
    let max_scroll = lines.len().saturating_sub(visible);
    let scroll = scroll.min(max_scroll);
    let title = if max_scroll > 0 {
        format!(" Help {}/{} · j/k scroll ", scroll + visible, lines.len())
    } else {
        " Help ".to_owned()
    };
    let shown: Vec<Line> = lines.into_iter().skip(scroll).take(visible).collect();
    frame.render_widget(Clear, popup);
    frame.render_widget(
        Paragraph::new(shown).block(Block::bordered().title(title)),
        popup,
    );
    max_scroll
}
