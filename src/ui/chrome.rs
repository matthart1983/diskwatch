//! What stays put from tab to tab: the header, the tab bar, the one-line
//! verdict, the keys at the bottom, and the help overlay.

use jiff::ZonedDateTime;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::widgets::{Clear, Widget};

use crate::app::{App, LiveState, ViewMode};
use crate::tabs::{TabId, ALL_TABS};
use crate::ui::format::cut_end;
use crate::ui::kit::{self, bold, k, m, put, seg, t, w, Seg};
use crate::ui::{palette as p, words};

/// Row `dy` of the screen, one column in from each side.
pub fn row(full: Rect, dy: u16) -> Rect {
    let r = kit::rows(full, dy, 1);
    Rect {
        x: r.x + 1.min(r.width),
        width: r.width.saturating_sub(2),
        ..r
    }
}

/// The machine's name in at most `cells`: without its domain when that is
/// what it takes, then cut. Some names run past 60 characters, and what is
/// wrong matters more.
pub fn host(app: &App, cells: u16) -> String {
    let name = &app.host.hostname;
    let cells = usize::from(cells);
    if unicode_width::UnicodeWidthStr::width(name.as_str()) <= cells {
        return name.clone();
    }
    cut_end(name.split('.').next().unwrap_or(name), cells)
}

fn live(app: &App) -> Vec<Seg> {
    let clock = w(ZonedDateTime::now().strftime("%H:%M:%S").to_string());
    match app.live {
        LiveState::Live => vec![seg("\u{25cf}", p::green()), t(" live  "), clock],
        LiveState::Paused => vec![
            seg("\u{25cf}", p::yellow()),
            bold(" paused", p::yellow()),
            m("  p goes on  "),
            clock,
        ],
    }
}

pub fn header(buf: &mut Buffer, full: Rect, app: &App) {
    let mut left = vec![
        w("diskwatch"),
        t(format!("  {}", host(app, full.width / 3))),
    ];
    left.push(m(format!(
        "  {}",
        words::plural(app.model.drives.len(), "drive")
    )));
    if full.width > 100 {
        left.push(m("   up "));
        left.push(t(words::uptime(app.host.uptime_secs)));
    }
    kit::line(buf, row(full, 0), 0, &left, &live(app));
}

pub fn tabs(buf: &mut Buffer, full: Rect, app: &App) {
    let r = row(full, 1);
    let findings = app.model.findings.len();
    let sev = app
        .model
        .findings
        .first()
        .map_or(p::fg(), |i| kit::tone(i.sev.tone()));
    // On a narrow screen only the current tab keeps its name.
    let label = |tab: &TabId, named: bool| {
        let on = *tab == app.active_tab;
        let mut v = vec![k(format!(" {}", tab.number()))];
        if named || on {
            let name = format!(" {}", tab.label());
            v.push(if on { w(name) } else { m(name) });
        }
        if *tab == TabId::Insights && findings > 0 {
            v.push(bold(format!(" {findings}"), sev));
        }
        v.push(t(" "));
        v
    };
    let gap = u16::from(full.width > 100);
    let total: u16 = ALL_TABS
        .iter()
        .map(|t| kit::width(&label(t, true)) + gap)
        .sum();
    let mut x = r.x;
    for tab in ALL_TABS {
        let start = x;
        x = put(buf, r, x, r.y, &label(tab, total <= r.width));
        if *tab == app.active_tab {
            let on = Rect {
                x: start + 1,
                width: (x - start).saturating_sub(2),
                ..r
            };
            kit::select(buf, on, 0, 1);
        }
        x += gap;
    }
}

/// What is wrong, worst first, and the numbers where there is room for them.
pub fn verdict(buf: &mut Buffer, full: Rect, dy: u16, app: &App, tab: Option<TabId>) {
    verdict_in(buf, row(full, dy), app, tab);
}

pub fn verdict_in(buf: &mut Buffer, r: Rect, app: &App, tab: Option<TabId>) {
    let v = app.model.verdict(tab);
    let mut segs = vec![bold("\u{258c}", kit::tone(v.tone))];
    let roomy = r.width >= 100;
    for (i, (head, detail)) in v.parts.iter().enumerate() {
        let mut part = Vec::new();
        if i > 0 {
            part.push(t("   "));
        }
        part.push(w(head.clone()));
        // The first finding's numbers matter more than a second finding's
        // name, except on a small screen where they are in the list below.
        if !detail.is_empty() && (roomy || v.parts.len() == 1) {
            part.push(t(format!("  {detail}")));
        }
        if i > 0 && kit::width(&segs) + kit::width(&part) > r.width {
            break;
        }
        segs.extend(part);
    }
    kit::line(buf, r, 0, &segs, &[]);
}

pub fn footer(buf: &mut Buffer, full: Rect, keys: &[(&str, &str)]) {
    let r = row(full, full.height.saturating_sub(1));
    let right = [k("?"), m(" help   "), k("q"), m(" quit")];
    let room = r.width.saturating_sub(kit::width(&right) + 1);
    let mut left: Vec<Seg> = Vec::new();
    for (key, what) in keys {
        let next = [k(key.to_string()), m(format!(" {what}   "))];
        // Whole keys or none: half a key name is worse than a missing one.
        if kit::width(&left) + kit::width(&next) > room + 3 {
            break;
        }
        left.extend(next);
    }
    kit::line(buf, r, 0, &left, &right);
}

/// Keys that do the same everywhere, then the view's own.
fn help_lines(view: ViewMode) -> Vec<(&'static str, &'static str)> {
    let mut v: Vec<(&str, &str)> = match view {
        ViewMode::Full => vec![
            ("\u{2190} \u{2192}  Tab", "previous and next tab"),
            ("1 to 6", "go to a tab"),
            ("\u{2191} \u{2193}  Home End", "select"),
            ("Enter", "open what is selected"),
            ("s", "IO, Files: sort"),
            ("g", "Files: by program, or one flat list"),
        ],
        ViewMode::Lite => vec![
            ("\u{2191} \u{2193}  Home End", "select a program"),
            ("Enter", "details"),
            ("s", "sort"),
        ],
        ViewMode::Dense => vec![
            ("1 to 6", "one box full screen, and back"),
            ("\u{2191} \u{2193}  Home End", "select a file"),
            ("Enter", "details"),
            ("s", "sort"),
        ],
    };
    v.extend([
        ("/", "find a file or program"),
        ("Esc", "close, step by step, then quit"),
        ("", ""),
        ("p", "pause and go on"),
        ("r", "read drive health again now"),
        ("+ -  0", "read it less or more often, back to 5 min"),
        ("V", "next view: full, lite, dense"),
        ("L", "to Lite and back"),
        (",", "settings"),
        ("q", "quit"),
    ]);
    v
}

pub fn help(buf: &mut Buffer, full: Rect, view: ViewMode) {
    let keys = help_lines(view);
    let mut lines: Vec<Vec<Seg>> = keys
        .iter()
        .map(|(key, what)| vec![k(format!("{key:<15}")), t(*what)])
        .collect();
    lines.push(Vec::new());
    lines.push(vec![m(
        "diskwatch only reads. It never deletes, trims or repairs.",
    )]);
    lines.push(vec![m("Any key closes this.")]);
    let (wd, h) = (
        64.min(full.width),
        (lines.len() as u16 + 2).min(full.height),
    );
    let area = Rect {
        x: full.x + (full.width - wd) / 2,
        y: full.y + (full.height - h) / 2,
        width: wd,
        height: h,
    };
    Clear.render(area, buf);
    let bg: Color = p::bg();
    buf.set_style(area, ratatui::style::Style::default().bg(bg));
    let version = format!("diskwatch {}", env!("CARGO_PKG_VERSION"));
    let r = kit::panel(buf, area, &[w("keys")], &[m(version)]);
    for (i, l) in lines.iter().enumerate() {
        kit::line(buf, r, i as u16, l, &[]);
    }
}
