use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use crate::app::App;

pub mod drives;
pub mod files;
pub mod insights;
pub mod io;
pub mod overview;
pub mod volumes;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabId {
    Overview,
    Drives,
    Volumes,
    Io,
    Files,
    Insights,
}

pub const ALL_TABS: &[TabId] = &[
    TabId::Overview,
    TabId::Drives,
    TabId::Volumes,
    TabId::Io,
    TabId::Files,
    TabId::Insights,
];

/// The names `--tab` and the config file's `tab` key take, in tab order.
/// Names from before two pairs of tabs were merged still work through
/// [`TabId::from_str`]; this is the list on offer.
pub const TAB_NAMES: &[&str] = &["overview", "drives", "volumes", "io", "files", "insights"];

impl TabId {
    pub fn label(&self) -> &'static str {
        match self {
            TabId::Overview => "Overview",
            TabId::Drives => "Drives",
            TabId::Volumes => "Volumes",
            TabId::Io => "IO",
            TabId::Files => "Files",
            TabId::Insights => "Insights",
        }
    }

    /// The key that opens it: its place in the tab bar, counted from 1.
    pub fn number(&self) -> usize {
        ALL_TABS.iter().position(|t| t == self).unwrap_or(0) + 1
    }

    pub fn from_digit(c: char) -> Option<Self> {
        let n = c.to_digit(10)? as usize;
        ALL_TABS.get(n.checked_sub(1)?).copied()
    }

    pub fn from_str(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "overview" => Some(TabId::Overview),
            "drives" | "devices" | "smart" => Some(TabId::Drives),
            "volumes" | "fs" | "filesystems" => Some(TabId::Volumes),
            "io" => Some(TabId::Io),
            "files" | "hot" | "hotfiles" => Some(TabId::Files),
            "insights" => Some(TabId::Insights),
            _ => None,
        }
    }
}

pub fn draw(buf: &mut Buffer, area: Rect, app: &App) {
    match app.active_tab {
        TabId::Overview => overview::draw(buf, area, app),
        TabId::Drives => drives::draw(buf, area, app),
        TabId::Volumes => volumes::draw(buf, area, app),
        TabId::Io => io::draw(buf, area, app),
        TabId::Files => files::draw(buf, area, app),
        TabId::Insights => insights::draw(buf, area, app),
    }
}

/// The keys worth showing on the current tab.
pub fn keys(app: &App) -> Vec<(&'static str, &'static str)> {
    let mut v = match app.active_tab {
        TabId::Overview | TabId::Insights if app.model.findings.is_empty() => {
            vec![("\u{2190}\u{2192}", "tab")]
        }
        TabId::Overview | TabId::Insights => {
            vec![("\u{2191}\u{2193}", "select"), ("Enter", "open")]
        }
        TabId::Drives => vec![
            ("\u{2191}\u{2193}", "drive"),
            (
                "Enter",
                if app.raw_open {
                    "wait graph"
                } else {
                    "raw table"
                },
            ),
            ("r", "read again"),
        ],
        TabId::Volumes => vec![
            ("\u{2191}\u{2193}", "volume"),
            ("Enter", "the drive under it"),
        ],
        TabId::Io => vec![
            ("\u{2191}\u{2193}", "drive"),
            ("Enter", "open in Drives"),
            ("s", app.io_sort.label()),
        ],
        TabId::Files => vec![
            ("\u{2191}\u{2193}", "select"),
            ("Enter", "details"),
            (
                "g",
                if app.files.flat {
                    "by program"
                } else {
                    "flat list"
                },
            ),
            ("/", "filter"),
            ("s", app.files.sort.label()),
        ],
    };
    if matches!(app.active_tab, TabId::Overview) {
        v.push(("/", "find a file"));
    }
    v.extend([("V", "view"), ("p", "pause"), (",", "settings")]);
    v
}
