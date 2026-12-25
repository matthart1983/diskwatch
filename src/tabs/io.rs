//! IO: one band per working drive, its traffic beside how long it made
//! requests wait. The bands share a scale, so they compare by eye.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use crate::app::App;
use crate::collect::io::WAIT_BANDS;
use crate::model::Drive;
use crate::tabs::overview::{busy_color, wait_color};
use crate::ui::kit::{self, bold, m, seg, t, w, Seg};
use crate::ui::{palette as p, words};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum IoSort {
    #[default]
    Busiest,
    Name,
}

impl IoSort {
    pub fn next(self) -> Self {
        match self {
            IoSort::Busiest => IoSort::Name,
            IoSort::Name => IoSort::Busiest,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            IoSort::Busiest => "sort: busiest",
            IoSort::Name => "sort: name",
        }
    }
}

/// The drives with a band: those doing something, or all of them when none
/// is.
pub fn order(app: &App) -> Vec<&Drive> {
    let working: Vec<&Drive> = app.model.drives.iter().filter(|d| !d.idle).collect();
    let mut v = if working.is_empty() {
        app.model.drives.iter().collect()
    } else {
        working
    };
    if app.io_sort == IoSort::Name {
        v.sort_by(|a, b| a.name.cmp(&b.name));
    }
    v
}

/// The least a band can be drawn in: a line each for reads and writes, two
/// rows of graph either side of the middle, and the border.
const MIN_BAND: u16 = 8;

pub fn draw(buf: &mut Buffer, area: Rect, app: &App) {
    let order = order(app);
    let Some(d) = app.selected_drive(&order) else {
        let r = kit::panel(buf, area, &[w("io")], &[]);
        kit::line(buf, r, 0, &[m("No drives found.")], &[]);
        return;
    };
    let sel = order.iter().position(|x| x.name == d.name).unwrap_or(0);
    let (bands, below) = kit::top(area, area.height.saturating_sub(1));
    let fit = (bands.height / MIN_BAND).clamp(1, order.len() as u16);
    let first = (sel + 1).saturating_sub(fit as usize);
    let shown = &order[first..first + fit as usize];

    let left_w = if area.width >= 96 {
        area.width - 46
    } else {
        area.width
    };
    let cells = left_w.saturating_sub(4);
    let series: Vec<(Vec<f64>, Vec<f64>)> = shown
        .iter()
        .map(|d| match app.io.history.get(&d.name) {
            Some(h) => (
                kit::points(&h.read_bps, h.pushed, kit::WINDOW, cells),
                kit::points(&h.write_bps, h.pushed, kit::WINDOW, cells),
            ),
            None => Default::default(),
        })
        .collect();
    let (mut hi_r, mut hi_w) = (0.0_f64, 0.0_f64);
    for (up, down) in &series {
        hi_r = hi_r.max(kit::ceiling(up, 1e5));
        hi_w = hi_w.max(kit::ceiling(down, 1e5));
    }

    let mut y = bands.y;
    for (i, d) in shown.iter().enumerate() {
        let left = shown.len() as u16 - i as u16;
        let band = Rect {
            y,
            height: (bands.bottom() - y) / left,
            ..bands
        };
        y += band.height;
        let (graph, side) = kit::split(band, left_w);
        let on = order.len() > 1 && first + i == sel;
        traffic(buf, graph, app, d, &series[i], (hi_r, hi_w), on);
        if side.width > 0 {
            waiting(buf, side, app, d);
        }
    }
    kit::line(
        buf,
        crate::ui::chrome::row(below, 0),
        0,
        &rest(app, &order, first, fit, below.width),
        &[],
    );
}

fn traffic(
    buf: &mut Buffer,
    area: Rect,
    app: &App,
    d: &Drive,
    (up, down): &(Vec<f64>, Vec<f64>),
    (hi_r, hi_w): (f64, f64),
    selected: bool,
) {
    let holds = if d.mounts.is_empty() {
        d.what.clone()
    } else {
        format!("{}   {}", d.what, d.holds_long)
    };
    let mark = if selected { "\u{25b8} " } else { "" };
    let r = kit::panel(
        buf,
        area,
        &[bold(mark, p::cyan()), w(d.name.clone())],
        &[m(holds)],
    );
    let mut read = vec![m("read "), bold(words::rate(d.read), p::read())];
    if area.width < 96 {
        // No room for the panel beside it, so its headline goes here.
        if let Some(x) = d.wait {
            read.push(m("   usual wait "));
            read.push(seg(words::ms(x.usual_ms), wait_color(app, d)));
        }
        if let Some(b) = d.busy {
            read.push(m("   busy "));
            read.push(seg(words::pct(b), busy_color(b)));
        }
    }
    kit::line(buf, r, 0, &read, &[m(words::axis(hi_r))]);
    let graph = kit::rows(r, 1, r.height.saturating_sub(2));
    kit::mirror(buf, graph, graph.height * 2 / 5, (up, hi_r), (down, hi_w));
    let write = [m("write "), bold(words::rate(d.write), p::write())];
    kit::line(
        buf,
        r,
        r.height.saturating_sub(1),
        &write,
        &[m(words::axis(hi_w))],
    );
}

fn waiting(buf: &mut Buffer, area: Rect, app: &App, d: &Drive) {
    let r = kit::panel(
        buf,
        area,
        &[w(format!("wait on {}", d.name))],
        &[m("how long requests took")],
    );
    let c = wait_color(app, d);
    let strong = |s: String| if c == p::fg() { w(s) } else { bold(s, c) };
    match d.busy {
        Some(b) => {
            let pct = [bold(format!("{:>5}", words::pct(b)), busy_color(b))];
            kit::line(buf, r, 0, &[m("busy")], &pct);
            let bar = Rect {
                x: r.x + 7,
                width: r.width.saturating_sub(14),
                ..kit::rows(r, 0, 1)
            };
            kit::bar(buf, bar, b, busy_color(b));
        }
        None => kit::line(buf, r, 0, &[m("busy: not measured on this system")], &[]),
    }
    let Some(x) = d.wait else {
        kit::line(buf, r, 1, &[m("no requests in two minutes")], &[]);
        return;
    };
    kit::line(
        buf,
        r,
        1,
        &[
            m("usual "),
            strong(words::ms(x.usual_ms)),
            m("      slowest 1% "),
            strong(words::ms(x.worst_ms)),
        ],
        &[],
    );
    if r.height < 7 {
        // Name the band most requests were in.
        let top = (0..5).max_by(|a, b| x.shares[*a].total_cmp(&x.shares[*b]));
        let top = top.unwrap_or(0);
        let text = if x.shares[top] > 0.995 {
            format!("all {}", WAIT_BANDS[top])
        } else {
            format!("{} {}", words::pct(x.shares[top]), WAIT_BANDS[top])
        };
        kit::line(buf, r, 3, &[m(text)], &[]);
        return;
    }
    let from = if r.height >= 8 { 3 } else { 2 };
    for (i, (label, share)) in WAIT_BANDS.iter().zip(x.shares).enumerate() {
        let row = kit::rows(r, from + i as u16, 1);
        let pct = if share > 0.0 {
            words::pct(share)
        } else {
            String::new()
        };
        kit::line(buf, row, 0, &[m(*label)], &[t(pct)]);
        let bar = Rect {
            x: row.x + 14,
            width: row.width.saturating_sub(21),
            ..row
        };
        // Amber from the band the drive is being called slow for.
        let slow = c != p::fg() && i >= 2;
        kit::bar(buf, bar, share, if slow { p::yellow() } else { p::fg() });
    }
    // A single tall band has room to show when it was slow, as well as
    // how much.
    let used = from + 6;
    if r.height >= used + 5 {
        let Some(h) = app.io.history.get(&d.name) else {
            return;
        };
        let ms = h.wait.iter().map(|s| s.mean_ms().unwrap_or(0.0)).collect();
        let pts = kit::points(&ms, h.pushed, kit::WINDOW, r.width);
        let hi = crate::ui::graph::nice_ceil(pts.iter().copied().fold(0.1, f64::max));
        let span = kit::last(h.wait.len(), r.width);
        kit::line(buf, r, used, &[m(span)], &[m(words::ms(hi))]);
        kit::area(buf, kit::rows(r, used + 1, r.height), &pts, hi, c);
    }
}

/// What has no band, and why.
fn rest(app: &App, order: &[&Drive], first: usize, fit: u16, cells: u16) -> Vec<Seg> {
    let mut out: Vec<Seg> = Vec::new();
    let hidden = order.len() - fit as usize;
    if hidden > 0 {
        let of = format!(
            "{} to {} of {}.   ",
            first + 1,
            first + fit as usize,
            order.len()
        );
        out.push(m(of));
    }
    let idle: Vec<&str> = app
        .model
        .drives
        .iter()
        .filter(|d| !order.iter().any(|o| o.name == d.name))
        .map(|d| d.name.as_str())
        .collect();
    if !idle.is_empty() {
        out.push(t(words::list(&idle)));
        out.push(m(" idle.   "));
    }
    let mut stacked: Vec<&str> = Vec::new();
    for v in &app.model.volumes {
        let Some(stack) = &v.stack else { continue };
        for (_, _, n) in stack.flat() {
            let measured = app.io.history.contains_key(&n.name);
            if measured && !n.under.is_empty() && !stacked.contains(&n.name.as_str()) {
                stacked.push(&n.name);
            }
        }
    }
    if !stacked.is_empty() {
        stacked.sort();
        let (verb, are) = if stacked.len() == 1 {
            ("sits", "it is")
        } else {
            ("sit", "they are")
        };
        out.push(t(words::list(&stacked)));
        out.push(m(if cells >= 120 {
            format!(" {verb} on these drives, so {are} listed in Volumes and not counted twice.")
        } else {
            format!(" {verb} on these: see Volumes.")
        }));
    }
    out
}
