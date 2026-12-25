//! Volumes: every filesystem, how full it is and what it stands on, down to
//! the drives. What used to be Volumes and FS.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use crate::app::{App, VisibleColumns};
use crate::collect::topology::{Layer, Node};
use crate::model::{Tone, Volume};
use crate::tabs::overview::outlook;
use crate::ui::kit::{self, bold, col, m, seg, t, tone, w, Grid, Seg};
use crate::ui::{graph, palette as p, words};

/// A row under a volume: how deep, its name, what it is, how it is doing.
struct Under {
    lead: String,
    name: String,
    what: String,
    state: String,
    tone: Tone,
}

pub fn draw(buf: &mut Buffer, area: Rect, app: &App) {
    let vols = &app.model.volumes;
    if vols.is_empty() {
        let r = kit::panel(buf, area, &[w("volumes")], &[]);
        kit::line(buf, r, 0, &[m("No filesystems found.")], &[]);
        return;
    }
    let sel = app.selected_volume();
    let stacks: Vec<Vec<Under>> = vols.iter().map(|v| under(app, v)).collect();
    let extra = also_here(app);
    let lines: u16 = stacks.iter().map(|s| s.len() as u16 + 2).sum();
    let extra_h = if extra.is_empty() {
        0
    } else {
        extra.len() as u16 + 1
    };
    let want = lines + extra_h + 2;
    let table_h = want.min(area.height * 11 / 20).max(8);
    let graphs = area.height >= 22 || area.height >= want + 6;
    let (table, rest) = if graphs {
        kit::top(area, if area.height >= 22 { table_h } else { want })
    } else {
        (area, Rect::default())
    };
    tree(buf, table, app, sel, &stacks, &extra);
    if !graphs {
        return;
    }
    if rest.width >= 110 {
        let (left, right) = kit::split(rest, rest.width * 16 / 25);
        used(buf, left, app, &vols[sel]);
        filling(buf, right, app, &vols[sel]);
    } else {
        used(buf, rest, app, &vols[sel]);
    }
}

fn tree(
    buf: &mut Buffer,
    area: Rect,
    app: &App,
    sel: usize,
    stacks: &[Vec<Under>],
    extra: &[Under],
) {
    let vols = &app.model.volumes;
    let r = kit::panel(
        buf,
        area,
        &[w("volumes and what they sit on")],
        &[m("next to fill first")],
    );
    let shows = |bit, w| {
        if app.visible_columns.contains(bit) {
            w
        } else {
            0
        }
    };
    let g = Grid::new(
        r,
        vec![
            col("MOUNTED AT", 20).grow(3),
            col("WHAT IT IS", 20).grow(2).drop(2),
            col("FULL", shows(VisibleColumns::USED_PCT, 10))
                .grow(4)
                .drop(3),
            col("", 4).right(),
            col("FREE", shows(VisibleColumns::FREE, 8)).right().drop(1),
            col("SIZE", shows(VisibleColumns::SIZE, 8)).right().drop(4),
            col("OUTLOOK", 17),
        ],
    );
    g.head(buf, 0);
    let body = kit::rows(r, 1, r.height);
    // The gap after each volume is the first thing to go.
    let gap = u16::from(stacks.iter().map(|s| s.len() as u16 + 2).sum::<u16>() <= body.height + 1);
    let heights: Vec<u16> = stacks.iter().map(|s| s.len() as u16 + 1 + gap).collect();
    let first = kit::scroll(sel, &heights, body.height + gap);
    let mut dy = 1;
    let mut shown = 0;
    for (i, v) in vols.iter().enumerate().skip(first) {
        if dy >= r.height {
            break;
        }
        shown += 1;
        let start = dy;
        let name = if v.ignored { m } else { w };
        g.put(buf, 0, dy, &[name(v.label.clone())]);
        g.put(buf, 1, dy, &[t(v.fs_type.clone())]);
        g.bar(buf, 2, dy, v.full(), tone(v.tone()));
        g.put(buf, 3, dy, &[t(words::pct(v.full()))]);
        g.put(buf, 4, dy, &[t(words::size(v.free))]);
        g.put(buf, 5, dy, &[m(words::size(v.size))]);
        g.put(buf, 6, dy, &[outlook(v)]);
        dy += 1;
        for u in &stacks[i] {
            under_row(buf, &g, dy, u);
            dy += 1;
        }
        if i == sel {
            kit::select(buf, r, start, dy.min(r.height) - start);
        }
        dy += gap;
    }
    if first == 0 && shown == vols.len() && !extra.is_empty() {
        for u in extra {
            under_row(buf, &g, dy, u);
            dy += 1;
        }
    }
    if shown < vols.len() {
        let note = format!("{} of {}", words::plural(shown, "volume"), vols.len());
        kit::foot(buf, area, &[m(note)]);
    }
}

fn under_row(buf: &mut Buffer, g: &Grid, dy: u16, u: &Under) {
    g.put(
        buf,
        0,
        dy,
        &[seg(u.lead.clone(), p::faint()), t(u.name.clone())],
    );
    g.put(buf, 1, dy, &[m(u.what.clone())]);
    // The state takes the place of the bar and everything after it.
    let (a, z) = (g.cell(2, dy), g.cell(6, dy));
    let a = if a.width == 0 { g.cell(3, dy) } else { a };
    let room = Rect {
        width: z.right().saturating_sub(a.x),
        ..a
    };
    if a.width > 0 && a.height > 0 {
        let c = if u.tone == Tone::Good {
            p::green()
        } else {
            tone(u.tone)
        };
        kit::put(buf, room, a.x, a.y, &[seg(u.state.clone(), c)]);
    }
}

fn copies(level: &str, n: usize) -> String {
    match level {
        "raid1" | "mirror" => format!("mirror of {n} drives"),
        l if l.starts_with("raid") => format!("{} over {n} drives", l.to_uppercase()),
        l => format!("{l} over {n} drives"),
    }
}

fn under(app: &App, v: &Volume) -> Vec<Under> {
    let Some(stack) = &v.stack else {
        return Vec::new();
    };
    // Which ancestors still have rows to come decides where a line runs on.
    let mut open: Vec<bool> = Vec::new();
    stack
        .flat()
        .into_iter()
        .map(|(depth, last, node)| {
            open.truncate(depth);
            let mut lead = String::from("  ");
            for o in open.iter().skip(1) {
                lead += if *o { "\u{2502}  " } else { "   " };
            }
            if depth > 0 {
                lead += "   ";
            }
            lead += if last { "\u{2514} " } else { "\u{251c} " };
            open.push(!last);
            let (what, state, tone) = describe(app, node);
            let name = match &node.layer {
                Layer::Lvm(lv) => lv.clone(),
                _ => node.name.clone(),
            };
            Under {
                lead,
                name,
                what,
                state,
                tone,
            }
        })
        .collect()
}

/// (what it is, how it is doing)
fn describe(app: &App, node: &Node) -> (String, String, Tone) {
    let n = node.under.len();
    let plain = |what: String| (what, String::new(), Tone::Dim);
    match &node.layer {
        Layer::Disk => match app.model.drive(&node.name) {
            Some(d) => {
                let state = if d.health.is_bad() {
                    let trouble = d.smart.as_ref().map(|t| t.sector_trouble());
                    match trouble.filter(|t| !t.is_empty()) {
                        Some(t) => format!("sectors: {}", t.join(", ")),
                        None => d.state.clone(),
                    }
                } else {
                    d.state.clone()
                };
                (d.what.clone(), state, d.tone)
            }
            None => plain("not present".into()),
        },
        Layer::Md(level) => {
            let what = copies(level, n);
            let Some(a) = app.volumes.mdraid.iter().find(|a| a.name == node.name) else {
                return plain(what);
            };
            let (state, tone) = md_state(a);
            (copies(level, a.members_total.max(1) as usize), state, tone)
        }
        Layer::Crypt => ("encrypted, LUKS".into(), "unlocked".into(), Tone::Good),
        Layer::Lvm(_) => plain("LVM volume".into()),
        Layer::Pool => {
            let pool = app.volumes.zfs.iter().find(|z| z.name == node.name);
            let health = pool.map_or("", |z| z.health.as_str());
            let (state, tone) = zfs_state(health);
            ("ZFS pool".into(), state, tone)
        }
        Layer::Vdev(layout) => {
            let vdev = app
                .volumes
                .zfs
                .iter()
                .flat_map(|z| &z.vdevs)
                .find(|x| x.name == node.name);
            let (state, tone) = zfs_state(vdev.map_or("", |x| x.health.as_str()));
            (copies(layout, n), state, tone)
        }
        Layer::Container => plain("APFS container".into()),
        Layer::Spread => plain(format!("one filesystem over {n} drives")),
        Layer::Mapped => plain("mapped device".into()),
    }
}

fn md_state(a: &crate::collect::volumes::MdRaidArray) -> (String, Tone) {
    let work = a.progress.as_ref().map(|x| {
        let eta = if x.eta.is_empty() {
            String::new()
        } else {
            format!(", {} to go", x.eta)
        };
        format!("{} {:.0}% done{eta}", x.op, x.percent)
    });
    if a.state != "active" {
        return (a.state.clone(), Tone::Bad);
    }
    if a.members_present < a.members_total {
        let mut state = format!("{} of {} drives", a.members_present, a.members_total);
        let failed = a
            .members
            .iter()
            .filter(|m| m.flag.as_deref() == Some("(F)"));
        let failed: Vec<&str> = failed.map(|m| m.device.as_str()).collect();
        if !failed.is_empty() {
            state += &format!(", {} failed", words::list(&failed));
        }
        let state = work.map_or(state.clone(), |w| format!("{state}, {w}"));
        return (state, Tone::Bad);
    }
    match work {
        Some(w) => (w, Tone::Warn),
        None if a.level == "raid1" && a.members_total == 2 => {
            ("both copies in place".into(), Tone::Good)
        }
        None => (
            format!("all {} drives in place", a.members_total),
            Tone::Good,
        ),
    }
}

fn zfs_state(health: &str) -> (String, Tone) {
    match health {
        "" => (String::new(), Tone::Dim),
        "ONLINE" => ("online".into(), Tone::Good),
        h => (h.to_lowercase(), Tone::Bad),
    }
}

/// Storage nothing on screen is mounted from: a spare array, an exported
/// pool, the free room in a volume group.
fn also_here(app: &App) -> Vec<Under> {
    let seen: Vec<&str> = app
        .model
        .volumes
        .iter()
        .filter_map(|v| v.stack.as_ref())
        .flat_map(|s| s.flat().into_iter().map(|(_, _, n)| n.name.as_str()))
        .collect();
    let row = |name: &str, what: String, state: String, tone| Under {
        lead: String::new(),
        name: name.to_string(),
        what,
        state,
        tone,
    };
    let mut out = Vec::new();
    for a in app
        .volumes
        .mdraid
        .iter()
        .filter(|a| !seen.contains(&a.name.as_str()))
    {
        let (state, tone) = md_state(a);
        let what = copies(&a.level, a.members_total.max(1) as usize);
        out.push(row(&a.name, what, format!("{state}, not mounted"), tone));
    }
    for z in app
        .volumes
        .zfs
        .iter()
        .filter(|z| !seen.contains(&z.name.as_str()))
    {
        let (state, tone) = zfs_state(&z.health);
        let state = format!("{state}, {} free, not mounted", words::size(z.free_bytes));
        out.push(row(&z.name, "ZFS pool".into(), state, tone));
    }
    for vg in &app.volumes.lvm {
        let mut state = vec![format!("{} unassigned", words::size(vg.free_bytes))];
        if vg.size_bytes == 0 {
            // The lvm2 tools need root; sysfs doesn't know the sizes.
            state.clear();
        }
        state.push(words::plural(vg.lvs.len(), "volume"));
        for lv in vg
            .lvs
            .iter()
            .filter(|l| l.is_thin_pool() || l.is_snapshot())
        {
            if let Some(d) = lv.fullest_percent() {
                let kind = if lv.is_thin_pool() {
                    "thin pool"
                } else {
                    "snapshot"
                };
                state.push(format!("{kind} {} {d:.0}% full", lv.name));
            }
        }
        out.push(row(
            &vg.name,
            format!("LVM group on {}", words::plural(vg.pvs.len(), "drive")),
            state.join(", "),
            Tone::Dim,
        ));
    }
    let vols = &app.volumes;
    for (name, note) in [("ZFS", &vols.zfs_note), ("LVM", &vols.lvm_note)] {
        if let Some(note) = note {
            out.push(row(
                name,
                "not read in full".into(),
                note.clone(),
                Tone::Dim,
            ));
        }
    }
    out
}

/// One value per graph sub-column over the time the samples cover, each
/// holding until the next.
fn over_time(samples: &[(f64, u64)], cells: u16) -> Vec<f64> {
    let n = cells as usize * graph::samples_per_column();
    let Some((span, _)) = samples.first() else {
        return Vec::new();
    };
    let low = samples.iter().map(|(_, u)| *u).min().unwrap_or(0);
    let mut at = 0;
    (0..n)
        .map(|i| {
            let ago = span * (1.0 - (i + 1) as f64 / n as f64);
            while at + 1 < samples.len() && samples[at + 1].0 >= ago {
                at += 1;
            }
            (samples[at].1 - low) as f64
        })
        .collect()
}

/// Hours of history from which the graph shows the week, not this session.
const WEEK_FROM_SECS: f64 = 3.0 * 3600.0;

fn used(buf: &mut Buffer, area: Rect, app: &App, v: &Volume) {
    let first = &v.mounts[0];
    let mut week = app.history.space(first, crate::collect::history::now());
    let recent = app.growth.samples(first);
    let long = week.first().is_some_and(|(ago, _)| *ago >= WEEK_FROM_SECS);
    let samples = if long {
        week.push((0.0, v.used));
        week
    } else {
        recent
    };
    let span = samples.first().map_or(0.0, |(ago, _)| *ago);
    let r = kit::panel(
        buf,
        area,
        &[w(format!("{first}, space used"))],
        &[m(if span < 2.0 {
            String::new()
        } else {
            format!("last {}", words::span(span))
        })],
    );
    let mut head = vec![
        w(words::size(v.used)),
        m(format!(" of {}   ", words::size(v.size))),
    ];
    match v.growth {
        Some(g) if g.days_until_full.is_some() => {
            let c = if v.days_left.is_some() {
                p::yellow()
            } else {
                p::fg()
            };
            head.push(bold(
                format!("+{}", words::rate(g.bytes_per_day / 86_400.0)),
                c,
            ));
            head.push(m(" now"));
        }
        Some(_) => head.push(m("not growing")),
        None => head.push(m("measuring, one minute")),
    }
    kit::line(buf, r, 0, &head, &[]);
    let mut notes: Vec<&str> = Vec::new();
    if v.days_left.is_some() {
        notes.push("The estimate is this line carried on. It clears when the writing stops.");
    }
    if !long && app.history.is_on() {
        notes.push("Kept in one small file, a line an hour, so tomorrow this goes back further.");
    }
    let notes_h = if r.height >= 9 { notes.len() as u16 } else { 0 };
    let h = r.height.saturating_sub(3 + notes_h);
    if h == 0 || samples.len() < 2 {
        return;
    }
    let points = over_time(&samples, r.width);
    let top = points.iter().copied().fold(0.0, f64::max);
    let plot = kit::rows(r, 1, h);
    // Below a megabyte it is a flat line, not a mountain of noise.
    kit::area(buf, plot, &points, (top * 1.15).max(1e6), p::fg());
    kit::rule(buf, r, 1 + h);
    let low = samples.iter().map(|(_, u)| *u).min().unwrap_or(0);
    let high = samples.iter().map(|(_, u)| *u).max().unwrap_or(0);
    let range = if high - low >= 1_000_000 {
        format!("{} between lowest and highest", words::size(high - low))
    } else {
        "steady".into()
    };
    let ago = format!("{} ago", words::span(span));
    kit::line(buf, r, 2 + h, &[m(ago)], &[m("now")]);
    let mid = kit::width(&[m(range.clone())]);
    if r.width > mid + 24 {
        let x = r.x + (r.width - mid) / 2;
        kit::put(buf, r, x, r.y + 2 + h, &[m(range)]);
    }
    for (i, n) in notes.iter().take(notes_h as usize).enumerate() {
        kit::line(buf, r, 3 + h + i as u16, &[m(*n)], &[]);
    }
}

fn filling(buf: &mut Buffer, area: Rect, app: &App, v: &Volume) {
    let r = kit::panel(
        buf,
        area,
        &[w(format!("writing to {}", v.mounts[0]))],
        &[m("programs, measured bytes")],
    );
    let writers: Vec<_> = app
        .model
        .writing_to(v)
        .into_iter()
        .filter(|x| x.last_minute > 0.0)
        .collect();
    let total: f64 = writers.iter().map(|x| x.last_minute).sum();
    let note = crate::tabs::overview::hidden_note(&app.model);
    let room = r.height.saturating_sub(if note.is_some() { 2 } else { 0 });
    if writers.is_empty() {
        kit::line(buf, r, 0, &[m("No program seen writing here.")], &[]);
        let why = "Only files in the watched folders can be matched.";
        kit::line(buf, r, 1, &[m(why)], &[]);
    }
    let each = if room >= writers.len() as u16 * 3 {
        3
    } else {
        2
    };
    for (i, x) in writers.iter().take((room / each) as usize).enumerate() {
        let dy = i as u16 * each;
        let rate: [Seg; 1] = [seg(words::rate(x.bps), p::write())];
        kit::line(buf, r, dy, &[w(x.name.clone())], &rate);
        let (left, right) = kit::split(kit::rows(r, dy + 1, 1), r.width * 2 / 5);
        if let Some(dir) = &x.dir {
            let clip = Rect {
                width: left.width.saturating_sub(1),
                ..left
            };
            kit::line(buf, clip, 0, &[m(dir.clone())], &[]);
        }
        kit::bar(buf, right, x.last_minute / total.max(1.0), p::write());
    }
    if note.is_some() {
        let n = app.model.hidden;
        let text = format!("{n} programs of other users can't be seen.");
        kit::line(buf, r, r.height.saturating_sub(1), &[m(text)], &[]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reading_holds_until_the_next_one() {
        graph::with_style(graph::GraphStyle::Bars, || {
            let samples = [(100.0, 10), (50.0, 30), (0.0, 40)];
            let v = over_time(&samples, 10);
            assert_eq!(v.len(), 10);
            assert_eq!((v[0], v[3]), (0.0, 0.0));
            assert_eq!((v[4], v[8]), (20.0, 20.0));
            assert_eq!(v[9], 30.0);
            assert!(over_time(&[], 10).is_empty());
        });
    }

    #[test]
    fn a_rebuilding_array_says_how_far_it_is() {
        let md = |status: &str, extra: &str| {
            crate::collect::volumes::parse_mdstat(&format!(
                "Personalities : [raid1]\nmd0 : active raid1 sdb1[1] sda1[0]\n      \
                 7813767168 blocks super 1.2 {status}\n{extra}\nunused devices: <none>\n"
            ))
            .remove(0)
        };
        let ok = md_state(&md("[2/2] [UU]", ""));
        assert_eq!(ok, ("both copies in place".into(), Tone::Good));
        let (state, tone) = md_state(&md("[2/1] [U_]", ""));
        assert_eq!((state.as_str(), tone), ("1 of 2 drives", Tone::Bad));
    }
}
