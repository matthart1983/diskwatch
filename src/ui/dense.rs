//! Dense: everything on one screen in six numbered boxes, for a monitor on
//! the wall or anyone who knows the tabs already. A number fills the screen
//! with its box.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use crate::app::App;
use crate::collect::io::WAIT_BANDS;
use crate::model::{Drive, Tone};
use crate::tabs::files::{self, Row};
use crate::tabs::overview::{busy_color, drive_name, outlook, wait_color};
use crate::ui::chrome;
use crate::ui::kit::{self, bold, col, k, m, seg, t, tone, w, Grid, Seg};
use crate::ui::{palette as p, words};

pub fn draw(buf: &mut Buffer, full: Rect, app: &App) {
    let clock = kit::rows(full, 0, 1);
    let live = match app.live {
        crate::app::LiveState::Live => vec![seg("\u{25cf}", p::green()), t(" live  ")],
        crate::app::LiveState::Paused => vec![bold("\u{25cf} paused  ", p::yellow())],
    };
    let mut right = vec![m(format!("{}  ", chrome::host(app, full.width / 5)))];
    right.extend(live);
    right.push(w(jiff::ZonedDateTime::now()
        .strftime("%H:%M:%S")
        .to_string()));
    let r = chrome::row(clock, 0);
    let rw = if r.width >= 60 { kit::width(&right) } else { 0 };
    let line = Rect {
        width: r.width.saturating_sub(rw + 2),
        ..r
    };
    chrome::verdict_in(buf, line, app, None);
    if rw > 0 {
        kit::line(buf, r, 0, &[], &right);
    }
    let area = Rect {
        y: full.y + 1.min(full.height),
        height: full.height.saturating_sub(2),
        ..full
    };
    match app.zoomed {
        Some(n) => one(buf, area, app, n),
        None => grid(buf, area, app),
    }
    if full.height > 1 {
        let zoom = if app.zoomed.is_some() {
            "back"
        } else {
            "zoom a box"
        };
        chrome::footer(
            buf,
            full,
            &[
                ("1-6", zoom),
                ("\u{2191}\u{2193}", "select"),
                ("Enter", "details"),
                ("/", "filter"),
                ("s", app.files.sort.label()),
                ("V", "view"),
                (",", "settings"),
            ],
        );
    }
}

fn one(buf: &mut Buffer, area: Rect, app: &App, n: u8) {
    match n {
        1 => io(buf, area, app),
        2 => drives(buf, area, app),
        3 => wait(buf, area, app),
        4 => volumes(buf, area, app),
        5 => health(buf, area, app),
        _ => file_list(buf, area, app),
    }
}

fn grid(buf: &mut Buffer, area: Rect, app: &App) {
    let n_drives = app.model.drives.len() as u16;
    let n_vols = app.model.volumes.len() as u16;
    if area.width >= 110 && area.height >= 28 {
        let mid = (n_drives + 4).clamp(8, 12);
        let low = (n_drives.max(n_vols) + 2).clamp(5, 9);
        let spare = area.height - mid - low;
        // The files take what is left once the graph has a readable size.
        let graph = (spare * 11 / 20).clamp(7, 18);
        let (a, rest) = kit::top(area, graph);
        let (b, rest) = kit::top(rest, mid);
        let (c, d) = kit::top(rest, low);
        let half = area.width / 2;
        io(buf, a, app);
        let (left, right) = kit::split(b, half);
        drives(buf, left, app);
        wait(buf, right, app);
        let (left, right) = kit::split(c, half);
        volumes(buf, left, app);
        health(buf, right, app);
        file_list(buf, d, app);
        return;
    }
    // One column: as many boxes as fit, in the order they are missed.
    let mut rest = area;
    let boxes: [(u8, u16); 4] = [
        (1, (area.height * 2 / 7).clamp(5, 9)),
        (2, (n_drives + 2).min(6)),
        (4, (n_vols + 2).min((area.height / 4).max(3))),
        (6, 0),
    ];
    for (n, h) in boxes {
        if rest.height < 3 {
            break;
        }
        // Whatever can't be followed by another box takes the rest.
        let h = if h == 0 || rest.height < h + 3 {
            rest.height
        } else {
            h
        };
        let (a, below) = kit::top(rest, h);
        one(buf, a, app, n);
        rest = below;
    }
}

fn boxed(buf: &mut Buffer, area: Rect, n: u8, title: &str, meta: &[Seg]) -> Rect {
    kit::panel(buf, area, &[k(format!("{n} ")), w(title.to_string())], meta)
}

fn io(buf: &mut Buffer, area: Rect, app: &App) {
    let io = &app.io.agg;
    let (rd, wr) = app.model.total;
    let meta = [
        m("read "),
        bold(words::rate(rd), p::read()),
        m("   write "),
        bold(words::rate(wr), p::write()),
        m(format!(
            "   {}",
            words::plural(app.model.drives.len(), "drive")
        )),
    ];
    let r = boxed(buf, area, 1, "io", &meta);
    let gutter = if r.width >= 60 { 7 } else { 0 };
    let (axis, plot) = kit::split(r, gutter);
    let up_h = plot.height * 2 / 5;
    let up = kit::points(&io.read_bps, io.pushed, kit::WINDOW, plot.width);
    let down = kit::points(&io.write_bps, io.pushed, kit::WINDOW, plot.width);
    let (hi_r, hi_w) = (kit::ceiling(&up, 1e5), kit::ceiling(&down, 1e5));
    kit::mirror(buf, plot, up_h, (&up, hi_r), (&down, hi_w));
    let short = |v: f64| {
        let s = words::axis(v);
        s.trim_end_matches("B/s").replace(' ', "")
    };
    let labels = Rect {
        width: axis.width.saturating_sub(1),
        ..axis
    };
    kit::line(buf, labels, 0, &[], &[m(short(hi_r))]);
    kit::line(buf, labels, up_h.max(1), &[], &[m("0")]);
    kit::line(
        buf,
        labels,
        r.height.saturating_sub(1),
        &[],
        &[m(short(hi_w))],
    );
    if plot.height >= 5 {
        let span = kit::last(io.read_bps.len(), plot.width);
        let ago = format!(" {} ", span.trim_start_matches("last "));
        kit::line(buf, plot, up_h, &[m(ago)], &[m(" now")]);
    }
}

fn mb(bps: f64) -> String {
    match words::mb(bps) {
        s if s == "0" => s,
        s => s + "M",
    }
}

fn drives(buf: &mut Buffer, area: Rect, app: &App) {
    let list = &app.model.drives;
    let r = boxed(buf, area, 2, "drives", &[m("busiest first")]);
    let head = r.height as usize > list.len();
    let h = |s| if head { s } else { "" };
    let g = Grid::new(
        r,
        vec![
            col(h("DRIVE"), 9).grow(1),
            col(h("READ"), 6).right(),
            col(h("WRITE"), 6).right(),
            col(h("BUSY"), 8).grow(2).drop(2),
            col("", 4).right(),
            col(h("WAIT"), 7).right().drop(1),
            col(h("WORST 1%"), 8).right().drop(3),
        ],
    );
    let top = u16::from(head);
    if head {
        g.head(buf, 0);
    }
    for (i, d) in list.iter().enumerate() {
        let dy = top + i as u16;
        g.put(buf, 0, dy, &[drive_name(d)]);
        if d.idle {
            let at = if g.cell(3, dy).width > 0 { 3 } else { 4 };
            g.put(buf, at, dy, &[m("idle")]);
            continue;
        }
        g.put(buf, 1, dy, &[seg(mb(d.read), p::read())]);
        g.put(buf, 2, dy, &[seg(mb(d.write), p::write())]);
        if let Some(b) = d.busy {
            g.bar(buf, 3, dy, b, busy_color(b));
            g.put(buf, 4, dy, &[seg(words::pct(b), busy_color(b))]);
        } else {
            g.put(buf, 4, dy, &[m("--")]);
        }
        if let Some(x) = d.wait {
            let c = wait_color(app, d);
            g.put(buf, 5, dy, &[seg(words::ms(x.usual_ms), c)]);
            g.put(buf, 6, dy, &[seg(words::ms(x.worst_ms), c)]);
        }
    }
    let busiest = list.iter().filter(|d| d.busy.is_some_and(|b| b > 0.9));
    if let Some(d) = busiest.max_by(|a, b| a.busy.unwrap_or(0.0).total_cmp(&b.busy.unwrap_or(0.0)))
    {
        let text = format!("{} {} busy", d.name, words::pct(d.busy.unwrap_or(0.0)));
        kit::foot(buf, area, &[seg(text, p::yellow())]);
    }
}

fn wait(buf: &mut Buffer, area: Rect, app: &App) {
    let meta = [m("share of requests")];
    let r = boxed(buf, area, 3, "wait, by drive", &meta);
    let list: Vec<&Drive> = app
        .model
        .drives
        .iter()
        .filter(|d| d.wait.is_some())
        .collect();
    if list.is_empty() {
        kit::line(buf, r, 0, &[m("No requests in the last two minutes.")], &[]);
        return;
    }
    let (labels, cols) = kit::split(r, 14);
    let each = 15.min(cols.width.max(1));
    let shown = (cols.width / each).max(1) as usize;
    let each = (cols.width / list.len().min(shown) as u16).min(28);
    for (q, label) in WAIT_BANDS.iter().enumerate() {
        kit::line(buf, labels, 1 + q as u16, &[m(*label)], &[]);
    }
    for (i, d) in list.iter().take(shown).enumerate() {
        let Some(x) = d.wait else { continue };
        let c = wait_color(app, d);
        let at = Rect {
            x: cols.x + i as u16 * each + 2,
            width: each.saturating_sub(2),
            ..cols
        };
        kit::line(buf, at, 0, &[], &[drive_name(d)]);
        for (q, share) in x.shares.into_iter().enumerate().filter(|(_, s)| *s > 0.0) {
            let row = kit::rows(at, 1 + q as u16, 1);
            let c = if q >= 2 { c } else { p::fg() };
            kit::line(buf, row, 0, &[], &[seg(words::pct(share), c)]);
            let bar = Rect {
                width: row.width.saturating_sub(5),
                ..row
            };
            kit::bar(buf, bar, share, c);
        }
    }
    if list.len() > shown {
        let more = format!("{} more in IO", list.len() - shown);
        kit::foot(buf, area, &[m(more)]);
    }
}

fn volumes(buf: &mut Buffer, area: Rect, app: &App) {
    let list = &app.model.volumes;
    let r = boxed(buf, area, 4, "volumes", &[m("next to fill first")]);
    let g = Grid::new(
        r,
        vec![
            col("", 12).grow(1),
            col("", 8).grow(2).drop(3),
            col("", 4).right(),
            col("", 12).right().drop(1),
            col("", 15).right(),
        ],
    );
    for (i, v) in list.iter().enumerate() {
        let dy = i as u16;
        let name = match v.tone() {
            Tone::Warn | Tone::Bad => w,
            Tone::Dim => m,
            _ => t,
        };
        g.put(buf, 0, dy, &[name(v.label.clone())]);
        g.bar(buf, 1, dy, v.full(), tone(v.tone()));
        g.put(buf, 2, dy, &[t(words::pct(v.full()))]);
        g.put(buf, 3, dy, &[m(format!("{} free", words::size(v.free)))]);
        g.put(buf, 4, dy, &[outlook(v)]);
    }
    let hidden = list.len().saturating_sub(r.height as usize);
    if hidden > 0 {
        kit::foot(buf, area, &[m(format!("{hidden} more"))]);
    }
}

fn health(buf: &mut Buffer, area: Rect, app: &App) {
    let list = app.model.worst_first();
    let r = boxed(buf, area, 5, "health", &[m("worst first")]);
    let g = Grid::new(
        r,
        vec![
            col("", 11),
            col("", 23).grow(1),
            col("", 5).right(),
            col("", 23).grow(1).drop(1),
        ],
    );
    for (i, d) in list.iter().enumerate() {
        let dy = i as u16;
        let c = tone(d.tone);
        g.put(buf, 0, dy, &[seg("\u{25cf} ", c), t(d.name.clone())]);
        let words_c = if d.tone == Tone::Good { p::fg() } else { c };
        g.put(buf, 1, dy, &[seg(d.state.clone(), words_c)]);
        if let Some(x) = d.temp() {
            g.put(buf, 2, dy, &[t(app.temp_unit.format_temp(x))]);
        }
        let hours = d.smart.as_ref().and_then(|t| t.power_on_hours);
        // The wear is in the state already.
        let age = match hours {
            Some(h) => words::age(h),
            None => String::new(),
        };
        g.put(buf, 3, dy, &[m(age)]);
    }
    let read = list
        .iter()
        .filter(|d| d.smart.as_ref().is_some_and(|s| s.passed.is_some()) || d.health.is_good());
    let read = read.count();
    if read < list.len() {
        kit::foot(
            buf,
            area,
            &[m(format!("{read} of {} drives read", list.len()))],
        );
    }
}

fn file_list(buf: &mut Buffer, area: Rect, app: &App) {
    let model = &app.model;
    let all = files::rows(app);
    let r = boxed(
        buf,
        area,
        6,
        "files, by program",
        &[m(app.files.sort.label())],
    );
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
    // A program shares its line with its first file.
    let mut lines: Vec<(Option<Row>, Option<Row>)> = Vec::new();
    for row in &all {
        match row {
            Row::Program(..) | Row::Unknown(_) => lines.push((Some(*row), None)),
            _ => match lines.last_mut() {
                Some((_, file @ None)) => *file = Some(*row),
                _ => lines.push((None, Some(*row))),
            },
        }
    }
    let g = Grid::new(
        body,
        vec![
            col("PROGRAM", 12).grow(1),
            col("WRITTEN", 10).right(),
            col("FILE", 24).grow(6),
            col("CHANGES/S", 9).right().drop(1),
            col("LAST MINUTE", 20).grow(3).drop(2),
        ],
    );
    // Two lines of files beat one under a header.
    let head = u16::from(body.height >= 4);
    if head > 0 {
        g.head(buf, 0);
    }
    if lines.is_empty() {
        kit::line(buf, body, head, &[m(files::empty(app))], &[]);
        return;
    }
    let sel = files::selected(app);
    let is_sel = |l: &(Option<Row>, Option<Row>)| {
        let row = l.1.or(l.0);
        sel.is_some() && row.and_then(|x| files::key(app, &x)) == sel
    };
    let at = lines.iter().position(is_sel).unwrap_or(0);
    let room = body.height.saturating_sub(head);
    let first = kit::scroll(at, &vec![1; lines.len()], room);
    let hi = files::top_rate(app, &all);
    for (i, line) in lines.iter().enumerate().skip(first).take(room as usize) {
        let dy = head + (i - first) as u16;
        match line.0 {
            Some(Row::Program(x, _)) => {
                let x = &model.programs[x];
                g.put(buf, 0, dy, &[w(x.name.clone())]);
                if x.last_minute > 0.0 {
                    g.put(buf, 1, dy, &[files::written(x.bps)]);
                }
            }
            Some(_) => g.put(buf, 0, dy, &[m("not seen")]),
            None => {}
        }
        match line.1 {
            Some(Row::File(f, _)) => {
                let f = &model.files[f];
                g.put(buf, 2, dy, &files::path(f, g.cell(2, dy).width));
                g.put(buf, 3, dy, &[t(files::changes(f.rate))]);
                files::file_spark(buf, g.cell(4, dy), app, f, hi);
            }
            Some(Row::More(n)) => g.put(buf, 2, dy, &[m(format!("and {n} more"))]),
            _ => {}
        }
        if i == at && sel.is_some() {
            kit::select(buf, body, dy, 1);
        }
    }
}
