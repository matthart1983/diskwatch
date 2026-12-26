//! Overview: what needs attention, then what every drive, volume and
//! program is doing.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;

use crate::app::{App, VisibleColumns};
use crate::model::{Drive, Model, Volume};
use crate::ui::kit::{self, bold, col, k, m, seg, t, tone, w, Grid, Seg};
use crate::ui::{palette as p, words};

pub fn draw(buf: &mut Buffer, area: Rect, app: &App) {
    let model = &app.model;
    let n = model.findings.len() as u16;
    if area.width >= 110 && area.height >= 28 {
        let shown = n.min(4);
        let mut rest = area;
        if n > 0 {
            let (box_, below) = kit::top(rest, shown * 2 + 2 + u16::from(n > shown));
            attention(buf, box_, app, shown as usize, true);
            rest = below;
        }
        if n == 0 && model.drives.len() == 1 {
            let d = &model.drives[0];
            let note = crate::tabs::drives::reading_note(app, d);
            let (box_, below) = kit::top(rest, if note.is_some() { 8 } else { 6 });
            one_drive(buf, box_, app, d, note);
            rest = below;
        } else {
            let want = model.drives.len() as u16 + 3;
            let (box_, below) = kit::top(rest, want.min(rest.height / 3).max(4));
            drives_box(buf, box_, app, true);
            rest = below;
        }
        let (middle, bottom) = kit::top(rest, rest.height.saturating_sub(7));
        let (left, right) = kit::split(middle, middle.width * 16 / 25);
        traffic(buf, left, app);
        space(buf, right, model, true);
        programs(buf, bottom, model);
        return;
    }
    let mut rest = area;
    if n > 0 {
        let shown = n.min(3);
        let (box_, below) = kit::top(rest, shown + 2);
        attention(buf, box_, app, shown as usize, false);
        rest = below;
    }
    if rest.height >= 9 {
        let want = model.drives.len() as u16 + 2;
        let (box_, below) = kit::top(rest, want.min(rest.height / 2).max(3));
        drives_box(buf, box_, app, false);
        rest = below;
    }
    if rest.width >= 70 {
        let (left, right) = kit::split(rest, rest.width * 11 / 20);
        traffic(buf, left, app);
        space(buf, right, model, false);
    } else {
        traffic(buf, rest, app);
    }
}

fn attention(buf: &mut Buffer, area: Rect, app: &App, shown: usize, wide: bool) {
    let findings = &app.model.findings;
    let r = kit::panel(buf, area, &[w("needs attention")], &[m("worst first")]);
    let sel = app.finding.min(findings.len().saturating_sub(1));
    let first = (sel + 1).saturating_sub(shown);
    let longest = findings
        .iter()
        .map(|f| kit::width(&[w(f.title.clone())]))
        .max()
        .unwrap_or(0);
    for (row, (i, f)) in findings
        .iter()
        .enumerate()
        .skip(first)
        .take(shown)
        .enumerate()
    {
        let on = i == sel;
        let head = [
            seg("\u{25cf}", tone(f.sev.tone())),
            w(format!("  {}", f.title)),
        ];
        if wide {
            let dy = row as u16 * 2;
            let to = f.target.tab().label();
            let go: Vec<Seg> = if on {
                vec![k("Enter"), m(format!(" {to}"))]
            } else {
                vec![m(to)]
            };
            kit::line(buf, r, dy, &head, &go);
            kit::line(buf, r, dy + 1, &[t(format!("   {}", f.note))], &[]);
            if on {
                kit::select(buf, r, dy, 2);
            }
        } else {
            // Titles get what they need, up to a bit over half.
            let at = (longest + 5).min(r.width * 3 / 5);
            let clip = Rect {
                width: at.saturating_sub(2),
                ..r
            };
            kit::line(buf, clip, row as u16, &head, &[]);
            let (_, note) = kit::split(r, at);
            kit::line(buf, note, row as u16, &[t(f.short.clone())], &[]);
            if on {
                kit::select(buf, r, row as u16, 1);
            }
        }
    }
    if wide && findings.len() > shown {
        let more = findings.len() - shown;
        kit::line(
            buf,
            r,
            shown as u16 * 2,
            &[m(format!("   and {more} more in Insights"))],
            &[],
        );
    }
}

/// How busy a drive is: amber when it has little left to give.
pub fn busy_color(busy: f64) -> Color {
    if busy > 0.9 {
        p::yellow()
    } else {
        p::fg()
    }
}

/// Amber for a drive that is slow enough to be in the findings.
pub fn wait_color(app: &App, d: &Drive) -> Color {
    let slow = app
        .model
        .findings
        .iter()
        .any(|i| matches!(&i.target, crate::insights::Target::Io(n) if *n == d.name));
    if slow {
        p::yellow()
    } else {
        p::fg()
    }
}

/// Bold for a drive in trouble.
pub fn drive_name(d: &Drive) -> Seg {
    if d.health.is_bad() {
        w(d.name.clone())
    } else {
        t(d.name.clone())
    }
}

fn drives_box(buf: &mut Buffer, area: Rect, app: &App, wide: bool) {
    let drives = &app.model.drives;
    let meta = if wide {
        "busiest first     MB/s"
    } else {
        "MB/s"
    };
    let r = kit::panel(buf, area, &[w("drives")], &[m(meta)]);
    let shows = |bit, w| {
        if app.visible_columns.contains(bit) {
            w
        } else {
            0
        }
    };
    let name_w = drives.iter().map(|d| d.name.len()).max().unwrap_or(5);
    let head = |text: &'static str| if wide { text } else { "" };
    let g = Grid::new(
        r,
        vec![
            col(head("DRIVE"), name_w.clamp(7, 14) as u16),
            col(head("MODEL"), if wide { 19 } else { 0 })
                .grow(1)
                .drop(5),
            col(head("HOLDS"), if wide { 13 } else { 0 })
                .grow(1)
                .drop(6),
            col(
                head("TEMP"),
                shows(VisibleColumns::TEMP, if wide { 5 } else { 0 }),
            )
            .right()
            .drop(4),
            col(head("READ"), if wide { 7 } else { 5 }).right(),
            col(head("WRITE"), if wide { 7 } else { 5 }).right(),
            col(head("BUSY"), if wide { 12 } else { 8 }).grow(1).drop(7),
            col("", 4).right(),
            col(head("USUAL WAIT"), if wide { 10 } else { 7 })
                .right()
                .drop(2),
            col(head("SLOWEST 1%"), if wide { 10 } else { 0 })
                .right()
                .drop(8),
            col(head("HEALTH"), shows(VisibleColumns::SMART, 23)).drop(1),
        ],
    );
    let top = u16::from(wide);
    if wide {
        g.head(buf, 0);
    }
    let room = r.height.saturating_sub(top) as usize;
    // One row to say how many didn't fit.
    let shown = if drives.len() > room {
        room.saturating_sub(1)
    } else {
        drives.len()
    };
    for (i, d) in drives.iter().take(shown).enumerate() {
        let dy = top + i as u16;
        g.put(buf, 0, dy, &[drive_name(d)]);
        g.put(buf, 1, dy, &[m(d.model.clone())]);
        let holds = if d.mounts.is_empty() { m } else { t };
        g.put(buf, 2, dy, &[holds(d.holds.clone())]);
        if let Some(c) = d.temp() {
            g.put(buf, 3, dy, &[t(app.temp_unit.format_temp(c))]);
        }
        let color = tone(d.tone);
        let state = if d.health.is_bad() {
            bold(d.state.clone(), color)
        } else {
            seg(d.state.clone(), color)
        };
        g.put(buf, 10, dy, &[state]);
        if d.idle {
            let at = if g.cell(6, dy).width > 0 { 6 } else { 7 };
            g.put(buf, at, dy, &[m("idle")]);
            continue;
        }
        g.put(buf, 4, dy, &[seg(words::mb(d.read), p::read())]);
        g.put(buf, 5, dy, &[seg(words::mb(d.write), p::write())]);
        if let Some(b) = d.busy {
            g.bar(buf, 6, dy, b, busy_color(b));
            g.put(buf, 7, dy, &[seg(words::pct(b), busy_color(b))]);
        } else {
            g.put(buf, 7, dy, &[m("--")]);
        }
        if let Some(wait) = d.wait {
            let c = wait_color(app, d);
            g.put(buf, 8, dy, &[seg(words::ms(wait.usual_ms), c)]);
            g.put(buf, 9, dy, &[seg(words::ms(wait.worst_ms), c)]);
        }
    }
    if drives.len() > shown {
        let more = format!("and {} more in Drives", drives.len() - shown);
        kit::line(buf, r, top + shown as u16, &[m(more)], &[]);
    }
}

/// A machine with one drive and nothing wrong: a table of one row would say
/// little, so its health gets the room.
fn one_drive(buf: &mut Buffer, area: Rect, app: &App, d: &Drive, note: Option<String>) {
    let r = kit::panel(
        buf,
        area,
        &[w(d.name.clone())],
        &[
            m(format!("{}   ", d.model)),
            seg(d.state.clone(), tone(d.tone)),
        ],
    );
    let facts = crate::tabs::drives::facts(app, d);
    let each = r.width / facts.len().clamp(1, 6) as u16;
    for (i, (label, value)) in facts.iter().take(6).enumerate() {
        let (_, at) = kit::split(r, i as u16 * each);
        let at = Rect {
            width: each.saturating_sub(1).min(at.width),
            ..at
        };
        kit::line(buf, at, 1, &[m(*label)], &[]);
        kit::line(buf, at, 2, &[w(value.clone())], &[]);
    }
    if let Some(note) = note {
        kit::line(buf, r, 4, &[m(note)], &[]);
    }
}

/// Reads over writes, all drives together. The label rows sit outside the
/// graph so a full one can't cover them.
pub fn traffic(buf: &mut Buffer, area: Rect, app: &App) {
    let io = &app.io.agg;
    let wide = area.width >= 60;
    let inner_w = area.width.saturating_sub(4);
    let title = if wide { "disk traffic" } else { "traffic" };
    let r = kit::panel(
        buf,
        area,
        &[w(title)],
        &[m(kit::last(io.read_bps.len(), inner_w))],
    );
    let (reads, writes) = app.model.total;
    let up = kit::points(&io.read_bps, io.pushed, kit::WINDOW, r.width);
    let down = kit::points(&io.write_bps, io.pushed, kit::WINDOW, r.width);
    let (hi_r, hi_w) = (kit::ceiling(&up, 1e5), kit::ceiling(&down, 1e5));
    let read = [m("read "), bold(words::rate(reads), p::read())];
    let mut write = vec![m("write "), bold(words::rate(writes), p::write())];
    if r.height < 7 || !wide {
        let graph = kit::rows(r, 0, r.height.saturating_sub(1));
        kit::mirror(buf, graph, graph.height * 2 / 5, (&up, hi_r), (&down, hi_w));
        let mut both = read.to_vec();
        both.push(t("   "));
        both.extend(write);
        kit::line(buf, r, r.height.saturating_sub(1), &both, &[]);
        return;
    }
    if let Some((bps, of)) = &app.model.copies {
        write.push(m(format!(
            "   {} of it is the second copy of {of}",
            words::mb(*bps)
        )));
    }
    kit::line(buf, r, 0, &read, &[m(words::axis(hi_r))]);
    let graph = kit::rows(r, 1, r.height - 2);
    kit::mirror(buf, graph, graph.height * 2 / 5, (&up, hi_r), (&down, hi_w));
    kit::line(buf, r, r.height - 1, &write, &[m(words::axis(hi_w))]);
}

/// The time left in amber, everything else quiet.
pub fn outlook(v: &Volume) -> Seg {
    let c = if v.days_left.is_some_and(|d| d < 1.0) {
        p::yellow()
    } else {
        p::dim()
    };
    seg(v.outlook.clone(), c)
}

/// "one btrfs, counted once" for a filesystem mounted more than once.
fn what_it_is(v: &Volume) -> String {
    if v.mounts.len() > 1 {
        format!("one {}, counted once", v.fs_type)
    } else {
        v.fs_type.clone()
    }
}

fn space(buf: &mut Buffer, area: Rect, model: &Model, wide: bool) {
    let meta = if wide { "next to fill first" } else { "" };
    let r = kit::panel(buf, area, &[w("space")], &[m(meta)]);
    let vols = &model.volumes;
    if vols.is_empty() {
        kit::line(buf, r, 0, &[m("No filesystems found.")], &[]);
        return;
    }
    let calm = vols.iter().all(|v| v.ignored || v.outlook == "not growing");
    if !wide {
        let shown = (r.height as usize).min(vols.len());
        let g = Grid::new(
            r,
            vec![
                col("", 13).grow(2),
                col("", 5).grow(1).drop(1),
                col("", 4).right(),
                col("", 8).right().drop(2),
            ],
        );
        for (i, v) in vols.iter().take(shown).enumerate() {
            let dy = i as u16;
            g.put(buf, 0, dy, &[t(v.label.clone())]);
            g.bar(buf, 1, dy, v.full(), tone(v.tone()));
            g.put(buf, 2, dy, &[t(words::pct(v.full()))]);
            if let Some(d) = v.days_left {
                g.put(
                    buf,
                    3,
                    dy,
                    &[seg(format!("{} left", words::left(d)), p::yellow())],
                );
            }
        }
        if r.height as usize >= vols.len() + 2 {
            if let Some(prog) = model.programs.first().filter(|x| x.bps >= 1e5) {
                let dy = r.height - 2;
                let who = [
                    w(prog.name.clone()),
                    seg(format!(" {}", words::rate(prog.bps)), p::write()),
                ];
                kit::line(buf, r, dy, &who, &[]);
                if let Some(dir) = &prog.dir {
                    kit::line(buf, r, dy + 1, &[m(format!("into {dir}"))], &[]);
                }
            }
        }
        return;
    }
    let note = u16::from(calm);
    let each = if r.height >= vols.len() as u16 * 3 + note {
        3
    } else {
        2
    };
    let fits = (r.height / each).max(1) as usize;
    let shown = if vols.len() > fits {
        fits.saturating_sub(1).max(1)
    } else {
        vols.len()
    };
    for (i, v) in vols.iter().take(shown).enumerate() {
        let dy = i as u16 * each;
        let right = if calm { m(what_it_is(v)) } else { outlook(v) };
        kit::line(buf, r, dy, &[w(v.label.clone())], &[right]);
        let free = format!("{} free", words::size(v.free));
        let numbers = [
            t(format!("{:>4}", words::pct(v.full()))),
            m(format!("{free:>14}")),
        ];
        kit::line(buf, r, dy + 1, &[], &numbers);
        let bar = Rect {
            width: r.width.saturating_sub(20),
            ..kit::rows(r, dy + 1, 1)
        };
        kit::bar(buf, bar, v.full(), tone(v.tone()));
    }
    let below = shown as u16 * each;
    if vols.len() > shown {
        let more = format!("and {} more in Volumes", vols.len() - shown);
        kit::line(buf, r, below, &[m(more)], &[]);
    } else if calm {
        kit::line(buf, r, below, &[m("Nothing is growing.")], &[]);
    }
}

/// "sudo diskwatch adds the 415 that belong to other users."
pub fn hidden_note(model: &Model) -> Option<Vec<Seg>> {
    (model.hidden > 0).then(|| {
        vec![
            m("Your own programs only. "),
            k("sudo diskwatch"),
            m(format!(
                " adds the {} that belong to other users.",
                model.hidden
            )),
        ]
    })
}

fn programs(buf: &mut Buffer, area: Rect, model: &Model) {
    let r = kit::panel(buf, area, &[w("programs writing")], &[m("measured bytes")]);
    let note = hidden_note(model);
    let writing: Vec<_> = model
        .programs
        .iter()
        .filter(|x| x.last_minute > 0.0)
        .collect();
    let total: f64 = writing.iter().map(|x| x.last_minute).sum();
    // When next to nothing is being written the minute's total says more
    // than a rate that is mostly zero.
    let quiet = total < 60.0 * 1e5;
    let g = Grid::new(
        r,
        vec![
            col("PROGRAM", 14).grow(1),
            col(if quiet { "LAST MINUTE" } else { "WRITING" }, 11).right(),
            col("MOSTLY IN", 25).grow(2).drop(1),
            col("SHARE OF THE LAST MINUTE", 40).grow(4).drop(2),
            col("", 4).right(),
        ],
    );
    g.head(buf, 0);
    let room = r.height.saturating_sub(1 + u16::from(note.is_some())) as usize;
    if writing.is_empty() {
        let what = if model.hidden > 0 {
            "None of your programs has written anything in the last minute."
        } else {
            "Nothing has been written in the last minute."
        };
        kit::line(buf, r, 1, &[m(what)], &[]);
    }
    for (i, x) in writing.iter().take(room).enumerate() {
        let dy = 1 + i as u16;
        let share = x.last_minute / total.max(1.0);
        g.put(buf, 0, dy, &[t(x.name.clone())]);
        let amount = if quiet {
            words::size(x.last_minute as u64)
        } else {
            words::rate(x.bps)
        };
        g.put(buf, 1, dy, &[seg(amount, p::write())]);
        if let Some(dir) = &x.dir {
            g.put(buf, 2, dy, &[t(dir.clone())]);
        }
        g.bar(buf, 3, dy, share, p::write());
        g.put(buf, 4, dy, &[m(words::pct(share))]);
    }
    if let Some(note) = note {
        kit::line(buf, r, r.height.saturating_sub(1), &note, &[]);
    }
}
