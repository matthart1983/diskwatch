//! Lite: one calm screen. Two graphs, a line about space, a line about
//! drives, and the programs that are writing.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use crate::app::App;
use crate::tabs::files::{self, Row};
use crate::ui::chrome;
use crate::ui::kit::{self, bold, col, m, seg, t, tone, w, Grid, Seg};
use crate::ui::{palette as p, words};

pub fn draw(buf: &mut Buffer, full: Rect, app: &App) {
    chrome::header(buf, full, app);
    if full.height < 3 {
        return;
    }
    chrome::verdict(buf, full, 1, app, None);
    chrome::footer(
        buf,
        full,
        &[
            ("\u{2191}\u{2193}", "select"),
            ("Enter", "details"),
            ("/", "filter"),
            ("p", "pause"),
            ("V", "view"),
            (",", "settings"),
        ],
    );
    let r = chrome::row(full, 2);
    let r = Rect {
        height: full.height - 3,
        ..r
    };
    // Blank lines between the parts, when there is height to spend.
    let gap = u16::from(full.height >= 32);
    let fixed = 2 + 2 + 1 + gap * 4;
    let left = r.height.saturating_sub(fixed);
    let list_want = files::lite_rows(app).len() as u16 + 1;
    // Half for the graphs, more when the list is short.
    let list = list_want.clamp(4, (left / 2).max(4)).min(left);
    let graph = left.saturating_sub(list);

    let mut dy = gap;
    if graph >= 3 {
        let io = &app.io.agg;
        let (rd, wr) = app.model.total;
        let up = kit::points(&io.read_bps, io.pushed, kit::WINDOW, r.width);
        let down = kit::points(&io.write_bps, io.pushed, kit::WINDOW, r.width);
        let (hi_r, hi_w) = (kit::ceiling(&up, 1e5), kit::ceiling(&down, 1e5));
        let read = [m("read "), bold(words::rate(rd), p::read())];
        kit::line(buf, r, dy, &read, &[m(words::axis(hi_r))]);
        let plot = kit::rows(r, dy + 1, graph);
        let up_h = graph * 2 / 5;
        kit::mirror(buf, plot, up_h, (&up, hi_r), (&down, hi_w));
        let span = kit::last(io.read_bps.len(), r.width);
        let ago = format!("{} ago ", span.trim_start_matches("last "));
        kit::line(buf, plot, up_h.max(1), &[m(ago)], &[m(" now")]);
        let mut write = vec![m("write "), bold(words::rate(wr), p::write())];
        if let Some((bps, of)) = &app.model.copies {
            write.push(m(format!(
                "   {} of it is the second copy of {of}",
                words::mb(*bps)
            )));
        }
        dy += 1 + graph;
        kit::line(buf, r, dy, &write, &[m(words::axis(hi_w))]);
        dy += 1 + gap;
    }
    kit::line(buf, r, dy, &space(app, r.width), &[]);
    kit::line(buf, r, dy + 1, &drives(app, r.width), &[]);
    dy += 2 + gap;
    programs(buf, kit::rows(r, dy, r.height), app);
}

/// Whole entries until the line is full, then how many are left.
fn fit(label: &str, items: Vec<Vec<Seg>>, cells: u16) -> Vec<Seg> {
    let mut out = vec![w(format!("{label:<8}"))];
    let n = items.len();
    for (i, item) in items.into_iter().enumerate() {
        // Room for the gap and "and 12 more".
        let more = if i + 1 < n { 16 } else { 0 };
        if i > 0 && kit::width(&out) + kit::width(&item) + more > cells {
            out.push(m(format!("and {} more", n - i)));
            break;
        }
        out.extend(item);
        out.push(t("     "));
    }
    out
}

fn space(app: &App, cells: u16) -> Vec<Seg> {
    let items = app
        .model
        .real_volumes()
        .map(|v| {
            let c = tone(v.tone());
            let pct = words::pct(v.full());
            let mut s = vec![
                t(format!("{} ", v.label)),
                if c == p::fg() { w(pct) } else { bold(pct, c) },
            ];
            if let Some(d) = v.days_left {
                s.push(seg(format!(" {} left", words::left(d)), p::yellow()));
            }
            s
        })
        .collect();
    fit("space", items, cells)
}

fn drives(app: &App, cells: u16) -> Vec<Seg> {
    let items = app
        .model
        .worst_first()
        .into_iter()
        .map(|d| {
            let c = tone(d.tone);
            let state = d.state.clone();
            vec![
                t(format!("{} ", d.name)),
                if d.health.is_bad() {
                    bold(state, c)
                } else {
                    seg(state, c)
                },
            ]
        })
        .collect();
    fit("drives", items, cells)
}

fn programs(buf: &mut Buffer, r: Rect, app: &App) {
    let model = &app.model;
    let mut body = r;
    if app.filter_input || !app.filter.is_empty() {
        kit::line(buf, body, 0, &files::filter_line(app), &[]);
        body = kit::rows(body, 1, body.height);
    }
    if app.files.detail {
        let lines = files::details(app);
        let h = (lines.len() as u16 + 1).min(body.height / 2);
        let (above, below) = kit::top(body, body.height - h);
        kit::rule(buf, below, 0);
        for (i, l) in lines.iter().enumerate() {
            kit::line(buf, below, 1 + i as u16, l, &[]);
        }
        body = above;
    }
    let g = Grid::new(
        body,
        vec![
            col("PROGRAM", 12).grow(1),
            col("WRITTEN", 10).right(),
            col("BUSIEST FILE", 24).grow(6),
            col("CHANGES/S", 9).right().drop(1),
            col("LAST MINUTE", 20).grow(3).drop(2),
        ],
    );
    g.head(buf, 0);
    let rows = files::lite_rows(app);
    if rows.is_empty() {
        kit::line(buf, body, 1, &[m(files::empty(app))], &[]);
        return;
    }
    let sel = files::selected(app);
    let is_sel = |x: &Row| sel.is_some() && files::key(app, x) == sel;
    let at = rows.iter().position(is_sel).unwrap_or(0);
    let room = body.height.saturating_sub(1);
    let first = kit::scroll(at, &vec![1; rows.len()], room);
    let hi = files::top_rate(app, &files::rows(app));
    for (i, row) in rows.iter().enumerate().skip(first).take(room as usize) {
        let dy = 1 + (i - first) as u16;
        let file = match row {
            Row::Program(x, _) => {
                let x = &model.programs[*x];
                g.put(buf, 0, dy, &[w(x.name.clone())]);
                if x.last_minute > 0.0 {
                    g.put(buf, 1, dy, &[files::written(x.bps)]);
                }
                x.files.first().map(|f| (*f, x.files.len() - 1))
            }
            Row::File(f, _) => {
                g.put(buf, 0, dy, &[m("not seen")]);
                Some((*f, 0))
            }
            _ => None,
        };
        if let Some((f, others)) = file {
            let f = &model.files[f];
            let more = if others > 0 {
                format!("  and {others} more")
            } else {
                String::new()
            };
            let cells = g.cell(2, dy).width.saturating_sub(more.len() as u16);
            let mut segs = files::path(f, cells);
            segs.push(m(more));
            g.put(buf, 2, dy, &segs);
            g.put(buf, 3, dy, &[t(files::changes(f.rate))]);
            files::file_spark(buf, g.cell(4, dy), app, f, hi);
        }
        if i == at && sel.is_some() {
            kit::select(buf, body, dy, 1);
        }
    }
}
