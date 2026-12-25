//! The pieces every screen is built from: panels, lines, tables, bars and
//! graphs. All of them take the space they may use and stay inside it, so a
//! small terminal clips instead of panicking.

use std::collections::VecDeque;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;

use crate::collect::io::SAMPLE_MS;
use crate::model::Tone;
use crate::ui::format::cells;
use crate::ui::{graph, palette as p, words};

/// A piece of a line: some text in one style.
pub type Seg = Span<'static>;

pub fn seg(s: impl Into<String>, c: Color) -> Seg {
    Span::styled(s.into(), Style::default().fg(c))
}
pub fn bold(s: impl Into<String>, c: Color) -> Seg {
    Span::styled(
        s.into(),
        Style::default().fg(c).add_modifier(Modifier::BOLD),
    )
}
/// Plain text.
pub fn t(s: impl Into<String>) -> Seg {
    seg(s, p::fg())
}
/// Quiet text: labels, units, notes.
pub fn m(s: impl Into<String>) -> Seg {
    seg(s, p::dim())
}
/// The thing to read first.
pub fn w(s: impl Into<String>) -> Seg {
    bold(s, p::strong())
}
/// A key to press.
pub fn k(s: impl Into<String>) -> Seg {
    bold(s, p::cyan())
}

pub fn tone(t: Tone) -> Color {
    match t {
        Tone::Good => p::green(),
        Tone::Plain => p::fg(),
        Tone::Dim => p::dim(),
        Tone::Warn => p::yellow(),
        Tone::Bad => p::red(),
    }
}

pub fn width(segs: &[Seg]) -> u16 {
    let n: usize = segs.iter().map(|s| cells(&s.content)).sum();
    n.min(u16::MAX as usize) as u16
}

/// Write `segs` at `x`, `y`, inside `clip`, and return where they ended.
/// What doesn't fit is cut with an ellipsis.
pub fn put(buf: &mut Buffer, clip: Rect, x: u16, y: u16, segs: &[Seg]) -> u16 {
    let clip = clip.intersection(buf.area);
    if y < clip.y || y >= clip.bottom() || x < clip.x || x >= clip.right() {
        return x;
    }
    let room = clip.right() - x;
    let cut = width(segs) > room;
    let end = clip.right() - u16::from(cut);
    let mut at = x;
    for s in segs {
        if at >= end {
            break;
        }
        at = buf
            .set_stringn(at, y, &s.content, (end - at) as usize, s.style)
            .0;
    }
    if cut {
        let style = segs.last().map_or(Style::default(), |s| s.style);
        at = buf.set_stringn(at, y, "\u{2026}", 1, style).0;
    }
    at
}

/// Row `dy` of `r`: `left` from the left edge, `right` against the right
/// one. The right side wins when both don't fit.
pub fn line(buf: &mut Buffer, r: Rect, dy: u16, left: &[Seg], right: &[Seg]) {
    if dy >= r.height || r.width == 0 {
        return;
    }
    let y = r.y + dy;
    let rw = width(right).min(r.width);
    if rw > 0 {
        put(buf, r, r.right() - rw, y, right);
    }
    let gap = if rw > 0 { 2 } else { 0 };
    let room = Rect {
        width: r.width.saturating_sub(rw + gap),
        ..r
    };
    put(buf, room, r.x, y, left);
}

/// The rows of `r` from `dy` on, at most `h` of them.
pub fn rows(r: Rect, dy: u16, h: u16) -> Rect {
    let dy = dy.min(r.height);
    Rect {
        y: r.y + dy,
        height: h.min(r.height - dy),
        ..r
    }
}

/// Split off the left `w` columns.
pub fn split(r: Rect, w: u16) -> (Rect, Rect) {
    let w = w.min(r.width);
    (
        Rect { width: w, ..r },
        Rect {
            x: r.x + w,
            width: r.width - w,
            ..r
        },
    )
}

/// Split off the top `h` rows.
pub fn top(r: Rect, h: u16) -> (Rect, Rect) {
    let h = h.min(r.height);
    (
        Rect { height: h, ..r },
        Rect {
            y: r.y + h,
            height: r.height - h,
            ..r
        },
    )
}

/// A rounded box with its title and a note in the top edge. Returns the
/// space inside, one column in from the border.
pub fn panel(buf: &mut Buffer, area: Rect, title: &[Seg], meta: &[Seg]) -> Rect {
    let area = area.intersection(buf.area);
    if area.width < 2 || area.height < 2 {
        return Rect::new(area.x, area.y, 0, 0);
    }
    let edge = Style::default().fg(p::faint());
    let (x1, y1) = (area.right() - 1, area.bottom() - 1);
    for x in area.x..=x1 {
        buf[(x, area.y)].set_char('\u{2500}').set_style(edge);
        buf[(x, y1)].set_char('\u{2500}').set_style(edge);
    }
    for y in area.y..=y1 {
        buf[(area.x, y)].set_char('\u{2502}').set_style(edge);
        buf[(x1, y)].set_char('\u{2502}').set_style(edge);
    }
    for (x, y, c) in [
        (area.x, area.y, '\u{256d}'),
        (x1, area.y, '\u{256e}'),
        (area.x, y1, '\u{2570}'),
        (x1, y1, '\u{256f}'),
    ] {
        buf[(x, y)].set_char(c);
    }
    if area.width > 8 {
        let head = Rect {
            x: area.x + 2,
            width: area.width - 4,
            height: 1,
            ..area
        };
        let pad = |s: &[Seg]| {
            let mut v = vec![t(" ")];
            v.extend_from_slice(s);
            v.push(t(" "));
            v
        };
        let title_w = width(title) + 2;
        if !title.is_empty() {
            put(buf, head, head.x, head.y, &pad(title));
        }
        // The note goes when it would leave no line between the two.
        let meta_w = width(meta) + 2;
        if meta_w > 2 && title_w + meta_w + 2 <= head.width {
            put(buf, head, head.right() - meta_w, head.y, &pad(meta));
        }
    }
    Rect {
        x: area.x + 2.min(area.width / 2),
        y: area.y + 1,
        width: area.width.saturating_sub(4),
        height: area.height - 2,
    }
}

/// A note in a panel's bottom edge.
pub fn foot(buf: &mut Buffer, area: Rect, note: &[Seg]) {
    let w = width(note) + 2;
    if area.height < 2 || w + 6 > area.width {
        return;
    }
    let mut v = vec![t(" ")];
    v.extend_from_slice(note);
    v.push(t(" "));
    put(buf, area, area.right() - 3 - w, area.bottom() - 1, &v);
}

/// Mark rows `dy..dy + h` of a panel's inside as selected. Called after
/// they are drawn, because graphs set their own background.
pub fn select(buf: &mut Buffer, r: Rect, dy: u16, h: u16) {
    let band = Rect {
        x: r.x.saturating_sub(1),
        width: r.width + 2,
        ..rows(r, dy, h)
    }
    .intersection(buf.area);
    let (sel, faint, dim) = (p::sel_bg(), p::faint(), p::dim());
    for y in band.y..band.bottom() {
        for x in band.x..band.right() {
            let c = &mut buf[(x, y)];
            c.set_bg(sel);
            // Under the terminal theme the two are the same grey.
            if c.fg == faint {
                c.set_fg(dim);
            }
        }
    }
}

// ── tables ─────────────────────────────────────────────────────────────────

pub struct Col {
    head: &'static str,
    w: u16,
    grow: u16,
    right: bool,
    /// Columns go in descending order of this when space is short. 0 stays.
    drop: u8,
}

pub fn col(head: &'static str, w: u16) -> Col {
    Col {
        head,
        w,
        grow: 0,
        right: false,
        drop: 0,
    }
}

impl Col {
    pub fn right(mut self) -> Self {
        self.right = true;
        self
    }
    /// Take `n` shares of whatever width is left over.
    pub fn grow(mut self, n: u16) -> Self {
        self.grow = n;
        self
    }
    pub fn drop(mut self, order: u8) -> Self {
        self.drop = order;
        self
    }
}

const GAP: u16 = 2;

/// Column positions worked out for one width.
pub struct Grid {
    area: Rect,
    cols: Vec<(Col, Option<(u16, u16)>)>,
}

impl Grid {
    pub fn new(area: Rect, cols: Vec<Col>) -> Self {
        let mut shown: Vec<bool> = cols.iter().map(|c| c.w > 0).collect();
        let need = |shown: &[bool]| -> u16 {
            let on = cols.iter().zip(shown).filter(|(_, s)| **s);
            on.map(|(c, _)| c.w + GAP).sum::<u16>().saturating_sub(GAP)
        };
        while need(&shown) > area.width {
            let next = (0..cols.len())
                .filter(|i| shown[*i] && cols[*i].drop > 0)
                .max_by_key(|i| cols[*i].drop);
            match next {
                Some(i) => shown[i] = false,
                None => break,
            }
        }
        let spare = area.width.saturating_sub(need(&shown));
        let shares: u16 = cols
            .iter()
            .zip(&shown)
            .filter(|(_, s)| **s)
            .map(|(c, _)| c.grow)
            .sum();
        let mut x = area.x;
        let placed = cols
            .into_iter()
            .zip(shown)
            .map(|(c, on)| {
                if !on {
                    return (c, None);
                }
                let extra = (spare * c.grow).checked_div(shares).unwrap_or(0);
                let w = c.w + extra;
                let at = (x, w);
                x += w + GAP;
                (c, Some(at))
            })
            .collect();
        Self { area, cols: placed }
    }

    /// Where column `i` is on row `dy`, or an empty rect if it was dropped.
    pub fn cell(&self, i: usize, dy: u16) -> Rect {
        let r = rows(self.area, dy, 1);
        match self.cols[i].1 {
            Some((x, w)) => Rect { x, width: w, ..r }.intersection(r),
            None => Rect { width: 0, ..r },
        }
    }

    pub fn head(&self, buf: &mut Buffer, dy: u16) {
        for i in 0..self.cols.len() {
            let text = self.cols[i].0.head;
            if !text.is_empty() {
                self.put(buf, i, dy, &[m(text)]);
            }
        }
    }

    pub fn put(&self, buf: &mut Buffer, i: usize, dy: u16, segs: &[Seg]) {
        let r = self.cell(i, dy);
        if r.width == 0 || r.height == 0 {
            return;
        }
        let x = if self.cols[i].0.right {
            r.right() - width(segs).min(r.width)
        } else {
            r.x
        };
        put(buf, r, x, r.y, segs);
    }

    pub fn bar(&self, buf: &mut Buffer, i: usize, dy: u16, frac: f64, c: Color) {
        let r = self.cell(i, dy);
        bar(buf, r, frac, c);
    }
}

/// How far down a list to start so that row `sel` is in view. Works from
/// the selection alone, so there is no scroll position to keep in step.
pub fn scroll(sel: usize, heights: &[u16], room: u16) -> usize {
    let mut start = 0;
    let mut used: u16 = heights.iter().take(sel + 1).sum();
    while used > room && start < sel {
        used -= heights[start];
        start += 1;
    }
    start
}

// ── bars and graphs ────────────────────────────────────────────────────────

/// A thin bar filling the first row of `r`.
pub fn bar(buf: &mut Buffer, r: Rect, frac: f64, c: Color) {
    let r = r.intersection(buf.area);
    if r.width == 0 || r.height == 0 {
        return;
    }
    let frac = if frac.is_finite() {
        frac.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let mut on = (frac * r.width as f64).round() as u16;
    if frac > 0.0 {
        on = on.max(1);
    }
    for i in 0..r.width {
        let c = if i < on { c } else { p::faint() };
        buf[(r.x + i, r.y)].set_char('\u{2501}').set_fg(c);
    }
}

/// Samples every graph of the 5Hz rings covers: two minutes.
pub const WINDOW: usize = 120_000 / SAMPLE_MS;

/// Samples behind each point of a graph `cells` wide that covers `window`.
fn per_point(window: usize, cells: u16) -> usize {
    let points = cells as usize * graph::samples_per_column();
    let n = (window as f64 / points.max(1) as f64).round();
    (n as usize).max(1)
}

/// Fold a ring into one point per graph sub-column, keeping each group's
/// highest value so a spike can't vanish. `pushed` counts every sample ever
/// taken: groups start at multiples of it, so a point keeps its value as it
/// moves left instead of flickering.
pub fn points(data: &VecDeque<f64>, pushed: u64, window: usize, cells: u16) -> Vec<f64> {
    let group = per_point(window, cells) as u64;
    let want = cells as u64 * graph::samples_per_column() as u64;
    let first = pushed.saturating_sub(data.len() as u64);
    let last = pushed.saturating_sub(1) / group;
    let mut out: Vec<f64> = Vec::new();
    let mut at = None;
    for (i, v) in data.iter().enumerate() {
        let g = (first + i as u64) / group;
        if g + want <= last {
            continue;
        }
        if at == Some(g) {
            let top = out.last_mut().expect("a group was started");
            *top = top.max(*v);
        } else {
            out.push(*v);
            at = Some(g);
        }
    }
    out
}

/// "last 40s", "last 2 min": what a graph of a 5Hz ring really shows.
pub fn last(recorded: usize, cells: u16) -> String {
    let shown = per_point(WINDOW, cells) * cells as usize * graph::samples_per_column();
    let secs = recorded.min(shown) as f64 * SAMPLE_MS as f64 / 1000.0;
    // The widths don't divide evenly; it is two minutes give or take a
    // column or two.
    let secs = if recorded >= shown { 120.0 } else { secs };
    format!("last {}", words::span(secs))
}

/// The top of an axis: a round number at or above everything shown, and at
/// least `floor`, so an idle disk's noise doesn't fill the graph.
pub fn ceiling(points: &[f64], floor: f64) -> f64 {
    let max = points.iter().copied().fold(floor, f64::max);
    graph::nice_ceil(max / 1e6) * 1e6
}

pub fn area(buf: &mut Buffer, r: Rect, points: &[f64], hi: f64, c: Color) {
    graph::render_with_max(buf, r, points, hi, c, graph::opts());
}

/// Reads up from a line and writes down from it, `up` rows of the first.
pub fn mirror(buf: &mut Buffer, r: Rect, up: u16, reads: (&[f64], f64), writes: (&[f64], f64)) {
    if r.height < 3 {
        return;
    }
    let up = up.clamp(1, r.height - 2);
    let opts = graph::GraphOpts {
        baseline: false,
        ..graph::opts()
    };
    let (above, rest) = top(r, up);
    graph::render_with_max(buf, above, reads.0, reads.1, p::read(), opts);
    rule(buf, r, up);
    let below = rows(rest, 1, rest.height);
    let opts = graph::GraphOpts { flip: true, ..opts };
    graph::render_with_max(buf, below, writes.0, writes.1, p::write(), opts);
}

pub fn rule(buf: &mut Buffer, r: Rect, dy: u16) {
    let r = rows(r, dy, 1).intersection(buf.area);
    for y in r.y..r.bottom() {
        for x in r.x..r.right() {
            buf[(x, y)].set_char('\u{2500}').set_fg(p::faint());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(buf: &Buffer, y: u16) -> String {
        (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect()
    }

    #[test]
    fn text_never_leaves_its_space() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 12, 1));
        let r = Rect::new(2, 0, 6, 1);
        put(&mut buf, r, 2, 0, &[t("abc"), m("defgh")]);
        assert_eq!(text(&buf, 0), "  abcde\u{2026}    ");
        let mut buf = Buffer::empty(Rect::new(0, 0, 12, 1));
        let area = buf.area;
        line(&mut buf, area, 0, &[t("a long name")], &[t("9%")]);
        assert_eq!(text(&buf, 0), "a long \u{2026}  9%");
    }

    #[test]
    fn a_table_drops_columns_in_order_and_shares_what_is_left() {
        let make = |w| {
            Grid::new(
                Rect::new(0, 0, w, 3),
                vec![
                    col("A", 5),
                    col("B", 10).drop(1).grow(1),
                    col("C", 5).drop(2),
                ],
            )
        };
        let at = |g: &Grid| (0..3).map(|i| g.cell(i, 0).width).collect::<Vec<_>>();
        assert_eq!(at(&make(24)), [5, 10, 5]);
        assert_eq!(at(&make(30)), [5, 16, 5]);
        assert_eq!(at(&make(20)), [5, 13, 0]);
        assert_eq!(at(&make(9)), [5, 0, 0]);
        assert_eq!(at(&make(3)), [3, 0, 0], "clipped, not overflowing");
    }

    #[test]
    fn a_list_scrolls_just_far_enough() {
        assert_eq!(scroll(0, &[2, 2, 2], 4), 0);
        assert_eq!(scroll(1, &[2, 2, 2], 4), 0);
        assert_eq!(scroll(2, &[2, 2, 2], 4), 1);
        assert_eq!(scroll(1, &[9, 9], 4), 1, "one too tall still starts at it");
        assert_eq!(scroll(0, &[], 4), 0);
    }

    #[test]
    fn a_graph_point_keeps_its_value_as_it_ages() {
        graph::with_style(graph::GraphStyle::Dots, || {
            // 5 cells are 10 points, so 40 samples go four to a point.
            let mut ring: VecDeque<f64> = (0..60).map(|i| (i * 7 % 13) as f64).collect();
            let before = points(&ring, 60, 40, 5);
            assert_eq!(before.len(), 10);
            for i in 60..64 {
                ring.pop_front();
                ring.push_back((i * 7 % 13) as f64);
            }
            let after = points(&ring, 64, 40, 5);
            assert_eq!(before[1..], after[..9], "moved one to the left, unchanged");
        });
    }

    #[test]
    fn the_time_label_is_what_has_been_recorded() {
        graph::with_style(graph::GraphStyle::Dots, || {
            assert_eq!(last(100, 91), "last 20s");
            assert_eq!(last(1200, 91), "last 2 min");
            assert_eq!(last(1200, 40), "last 2 min");
        });
    }

    #[test]
    fn nothing_here_panics_without_room() {
        for w in 0..5 {
            for h in 0..4 {
                let r = Rect::new(0, 0, w, h);
                let mut buf = Buffer::empty(Rect::new(0, 0, 4, 3));
                let inner = panel(&mut buf, r, &[t("title")], &[m("note")]);
                foot(&mut buf, r, &[t("x")]);
                line(&mut buf, inner, 0, &[t("left")], &[t("right")]);
                select(&mut buf, inner, 0, 9);
                mirror(&mut buf, r, 3, (&[1.0], 1.0), (&[1.0], 1.0));
                bar(&mut buf, r, 0.5, Color::Red);
                Grid::new(r, vec![col("A", 3), col("B", 9)]).head(&mut buf, 1);
            }
        }
    }
}
