//! Files: which program is writing, how much, and to what. What used to be
//! Hot Files. The list itself is shared with Dense and Lite.

use std::path::PathBuf;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use crate::app::{tilde, App, ViewMode};
use crate::model::{File, Program};
use crate::ui::kit::{self, bold, col, m, seg, t, w, Grid, Seg};
use crate::ui::{format, palette as p, words};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Sort {
    #[default]
    Bytes,
    Changes,
    Name,
}

impl Sort {
    pub fn next(self) -> Self {
        match self {
            Sort::Bytes => Sort::Changes,
            Sort::Changes => Sort::Name,
            Sort::Name => Sort::Bytes,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Sort::Bytes => "sort: bytes",
            Sort::Changes => "sort: changes",
            Sort::Name => "sort: name",
        }
    }
}

/// What the cursor is on, by name, so it stays there when the list moves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Key {
    Program(String),
    File(PathBuf),
}

#[derive(Debug, Clone, Default)]
pub struct FilesState {
    pub sel: Option<Key>,
    pub sort: Sort,
    /// Files alone, busiest first, instead of grouped by program.
    pub flat: bool,
    pub detail: bool,
}

/// One row of the list.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Row {
    /// Index into the model's programs, and how many files follow.
    Program(usize, usize),
    /// Index into the model's files, and whether it ends its group.
    File(usize, bool),
    /// Files whose program isn't known.
    Unknown(usize),
    /// Files of the group above that aren't listed.
    More(usize),
}

/// Files listed under one program before "and N more".
const PER_PROGRAM: usize = 6;

/// The whole list in order. The filter matches a program by name, and a
/// file by path or by its program.
pub fn rows(app: &App) -> Vec<Row> {
    let model = &app.model;
    let q = app.filter.to_lowercase();
    let hit = |s: &str| q.is_empty() || s.to_lowercase().contains(&q);
    let file_hit = |f: &File| hit(&f.path.to_string_lossy());
    let sorted = |mut v: Vec<usize>| {
        match app.files.sort {
            Sort::Name => v.sort_by(|a, b| model.files[*a].path.cmp(&model.files[*b].path)),
            _ => v.sort_by(|a, b| model.files[*b].rate.total_cmp(&model.files[*a].rate)),
        }
        v
    };
    if app.files.flat && app.view == ViewMode::Full {
        let by_program = |f: &File| f.program.is_some_and(|x| hit(&model.programs[x].name));
        let all = (0..model.files.len())
            .filter(|i| file_hit(&model.files[*i]) || by_program(&model.files[*i]))
            .collect();
        return sorted(all)
            .into_iter()
            .map(|i| Row::File(i, true))
            .collect();
    }

    let changes = |x: &Program| x.files.iter().map(|f| model.files[*f].rate).sum::<f64>();
    let mut order: Vec<usize> = (0..model.programs.len()).collect();
    match app.files.sort {
        // The model is in this order already.
        Sort::Bytes => {}
        Sort::Changes => order
            .sort_by(|a, b| changes(&model.programs[*b]).total_cmp(&changes(&model.programs[*a]))),
        Sort::Name => order.sort_by(|a, b| model.programs[*a].name.cmp(&model.programs[*b].name)),
    }
    let mut out = Vec::new();
    let mut group = |head: &dyn Fn(usize) -> Row, files: Vec<usize>| {
        out.push(head(files.len()));
        let all = sorted(files);
        // Showing "and 1 more" takes the row the one would have.
        let shown = if all.len() > PER_PROGRAM + 1 {
            PER_PROGRAM
        } else {
            all.len()
        };
        let more = all.len() - shown;
        for (n, i) in all.iter().take(shown).enumerate() {
            out.push(Row::File(*i, n + 1 == shown && more == 0));
        }
        if more > 0 {
            out.push(Row::More(more));
        }
    };
    for i in order {
        let x = &model.programs[i];
        let whole = hit(&x.name);
        let files = x.files.iter().copied();
        let files: Vec<usize> = files
            .filter(|f| whole || file_hit(&model.files[*f]))
            .collect();
        if whole || !files.is_empty() {
            group(&|n| Row::Program(i, n), files);
        }
    }
    let orphans: Vec<usize> = (0..model.files.len())
        .filter(|i| model.files[*i].program.is_none() && file_hit(&model.files[*i]))
        .collect();
    if !orphans.is_empty() {
        group(&Row::Unknown, orphans);
    }
    out
}

/// Lite has a line per program, so its cursor stops only on those.
pub fn lite_rows(app: &App) -> Vec<Row> {
    let mut out = Vec::new();
    let mut loose = false;
    for r in rows(app) {
        match r {
            Row::Program(..) => {
                loose = false;
                out.push(r);
            }
            Row::Unknown(_) => loose = true,
            Row::File(..) if loose => out.push(r),
            _ => {}
        }
    }
    out
}

pub fn key(app: &App, row: &Row) -> Option<Key> {
    match row {
        Row::Program(i, _) => Some(Key::Program(app.model.programs[*i].name.clone())),
        Row::File(i, _) => Some(Key::File(app.model.files[*i].path.clone())),
        _ => None,
    }
}

/// Everything the cursor can stop on, in order.
pub fn selectable(app: &App) -> Vec<Key> {
    let rows = match app.view {
        ViewMode::Lite => lite_rows(app),
        // A program shares its line with its first file there.
        ViewMode::Dense => rows(app)
            .into_iter()
            .filter(|r| !matches!(r, Row::Program(_, n) if *n > 0))
            .collect(),
        ViewMode::Full => rows(app),
    };
    rows.iter().filter_map(|r| key(app, r)).collect()
}

pub fn position(app: &App, list: &[Key]) -> usize {
    let at = |s: &Key| list.iter().position(|k| k == s);
    app.files.sel.as_ref().and_then(at).unwrap_or(0)
}

/// The key under the cursor, if there is a list.
pub fn selected(app: &App) -> Option<Key> {
    let list = selectable(app);
    list.get(position(app, &list)).cloned()
}

/// "/srv/pg/base/" quiet and "24817" plain, cut from the left to fit.
pub fn path(f: &File, cells: u16) -> Vec<Seg> {
    let full = tilde(&f.path);
    let tag = if f.memory { "  memory" } else { "" };
    let room = (cells as usize).saturating_sub(tag.len());
    let cut = format::cut_start(&full, room);
    let (dir, name) = match cut.rfind('/') {
        Some(i) => cut.split_at(i + 1),
        None => ("", cut.as_str()),
    };
    let mut v = vec![m(dir.to_string()), t(name.to_string())];
    if !tag.is_empty() {
        v.push(seg(tag, p::faint()));
    }
    v
}

/// What a program writes, quiet while that is nothing.
pub fn written(bps: f64) -> Seg {
    if bps < 500.0 {
        m("0 KB/s")
    } else {
        bold(words::rate(bps), p::write())
    }
}

/// "30", "0.4": changes a second.
pub fn changes(rate: f64) -> String {
    match rate {
        r if r >= 9.95 => format!("{r:.0}"),
        r if r >= 0.05 => format!("{r:.1}"),
        _ => "0".into(),
    }
}

/// "now", "12s": when it last changed.
fn ago(app: &App, f: &File) -> String {
    let at = app.model.at.unwrap_or(f.last_seen);
    let s = at.saturating_duration_since(f.last_seen).as_secs();
    if s < 3 {
        "now".into()
    } else {
        format!("{s}s")
    }
}

/// The busiest rate on screen, which every file's sparkline is drawn
/// against so they compare.
pub fn top_rate(app: &App, rows: &[Row]) -> f64 {
    let model = &app.model;
    let minute = minute_entries(app);
    rows.iter()
        .filter_map(|r| match r {
            Row::File(i, _) => Some(&model.files[*i]),
            _ => None,
        })
        .flat_map(|f| f.history.iter().rev().take(minute))
        .copied()
        .fold(1.0, f64::max)
}

/// A file's rate is noted once per refresh, which is adjustable.
fn minute_entries(app: &App) -> usize {
    (60_000 / app.refresh_interval_ms.max(1)).clamp(10, 300) as usize
}

pub fn file_spark(buf: &mut Buffer, r: Rect, app: &App, f: &File, hi: f64) {
    if r.width == 0 {
        return;
    }
    let pts = kit::points(&f.history, f.pushed, minute_entries(app), r.width);
    kit::area(buf, r, &pts, hi, p::fg());
}

fn grid(r: Rect) -> Grid {
    Grid::new(
        r,
        vec![
            col("PROGRAM AND FILE", 28).grow(5),
            col("WRITTEN", 10).right(),
            col("CHANGES/S", 9).right().drop(1),
            col("LAST", 5).right().drop(3),
            col("LAST MINUTE", 24).grow(2).drop(2),
        ],
    )
}

pub fn draw(buf: &mut Buffer, area: Rect, app: &App) {
    let rows = rows(app);
    let foot_h = if area.height >= 24 { 7 } else { 0 };
    let detail = app.files.detail && selected(app).is_some();
    let foot_h = if detail {
        6.min(area.height / 2)
    } else {
        foot_h
    };
    let (list, below) = kit::top(area, area.height - foot_h);

    let (_, roots, error) = app.hot_files.snapshot_meta();
    let n = app.model.files.len();
    let watching = if roots.is_empty() {
        "nothing watched".to_string()
    } else {
        let names: Vec<String> = roots.iter().map(|r| tilde(r)).collect();
        format!("watching {}", format::cut_end(&names.join("  "), 60))
    };
    let title = if app.files.flat {
        "files, busiest first"
    } else {
        "who is writing, and to what"
    };
    let count = format!("   {} changing", words::plural(n, "file"));
    let r = kit::panel(buf, list, &[w(title)], &[m(watching), m(count)]);
    let mut top = 0;
    if app.filter_input || !app.filter.is_empty() {
        kit::line(buf, r, 0, &filter_line(app), &[]);
        top = 1;
    }
    if let Some(e) = &error {
        let what = [bold("Can't watch: ", p::red()), t(e.clone())];
        kit::line(buf, r, top, &what, &[]);
        top += 1;
    } else if let Some(note) = app.hot_files.limit_note() {
        kit::line(buf, r, top, &[m(note)], &[]);
        top += 1;
    }
    let body = kit::rows(r, top, r.height);
    let g = grid(body);
    g.head(buf, 0);
    if rows.is_empty() {
        kit::line(buf, body, 1, &[m(empty(app))], &[]);
    }
    let sel = selected(app);
    let at = rows
        .iter()
        .position(|x| sel.is_some() && key(app, x) == sel)
        .unwrap_or(0);
    let spaced = !app.files.flat;
    let head = |r: &Row| matches!(r, Row::Program(..) | Row::Unknown(_));
    let heights: Vec<u16> = rows
        .iter()
        .enumerate()
        .map(|(i, x)| 1 + u16::from(spaced && i > 0 && head(x)))
        .collect();
    let first = kit::scroll(at, &heights, body.height.saturating_sub(1));
    let hi = top_rate(app, &rows);
    let mut dy = 1;
    for (i, x) in rows.iter().enumerate().skip(first) {
        if i > first {
            dy += heights[i] - 1;
        }
        if dy >= body.height {
            break;
        }
        draw_row(buf, &g, dy, app, x, hi);
        if i == at && sel.is_some() {
            kit::select(buf, body, dy, 1);
        }
        dy += 1;
    }
    if detail {
        let r = kit::panel(buf, below, &[w("details")], &[m("Enter closes")]);
        for (i, l) in details(app).iter().enumerate() {
            kit::line(buf, r, i as u16, l, &[]);
        }
    } else if foot_h > 0 {
        how_to_read(buf, below, app);
    }
}

fn draw_row(buf: &mut Buffer, g: &Grid, dy: u16, app: &App, row: &Row, hi: f64) {
    let model = &app.model;
    match row {
        Row::Program(i, _) => {
            let x = &model.programs[*i];
            g.put(buf, 0, dy, &[w(x.name.clone())]);
            if x.last_minute > 0.0 {
                g.put(buf, 1, dy, &[written(x.bps)]);
                let r = g.cell(4, dy);
                if r.width > 0 {
                    let top = x.history.iter().copied().fold(1e3, f64::max);
                    let pts = kit::points(&x.history, model.minute, 60, r.width);
                    kit::area(buf, r, &pts, top, p::write());
                }
            }
        }
        Row::Unknown(_) => g.put(buf, 0, dy, &[m("program not seen")]),
        Row::More(n) => {
            g.put(
                buf,
                0,
                dy,
                &[seg("  \u{2514} ", p::faint()), m(format!("and {n} more"))],
            );
        }
        Row::File(i, last) => {
            let f = &model.files[*i];
            let lead = match (app.files.flat, last) {
                (true, _) => "",
                (_, true) => "  \u{2514} ",
                (_, false) => "  \u{251c} ",
            };
            let mut segs = vec![seg(lead, p::faint())];
            let room = g.cell(0, dy).width.saturating_sub(kit::width(&segs));
            segs.extend(path(f, room));
            g.put(buf, 0, dy, &segs);
            if app.files.flat {
                if let Some(x) = f.program.map(|x| &model.programs[x]) {
                    g.put(buf, 1, dy, &[m(format::cut_end(&x.name, 10))]);
                }
            }
            g.put(buf, 2, dy, &[t(changes(f.rate))]);
            g.put(buf, 3, dy, &[m(ago(app, f))]);
            file_spark(buf, g.cell(4, dy), app, f, hi);
        }
    }
}

/// "/ atlas_   2 match": the filter as it is typed.
pub fn filter_line(app: &App) -> Vec<Seg> {
    let mut v = vec![kit::k("/ "), w(app.filter.clone())];
    if app.filter_input {
        v.push(seg("\u{2588}", p::fg()));
        v.push(m("   Enter keeps it, Esc clears it"));
    } else {
        v.push(m("   Esc clears it"));
    }
    v
}

/// Why the list is empty.
pub fn empty(app: &App) -> String {
    if !app.filter.is_empty() {
        format!("Nothing matches \"{}\".", app.filter)
    } else if app.hot_files.installing() {
        "Setting up the file watch. Large folders take a few seconds.".into()
    } else {
        "No watched file has changed in the last 30 seconds.".into()
    }
}

/// What Enter shows about the selected program or file.
pub fn details(app: &App) -> Vec<Vec<Seg>> {
    let model = &app.model;
    match selected(app) {
        Some(Key::Program(name)) => {
            let Some(x) = model.programs.iter().find(|x| x.name == name) else {
                return Vec::new();
            };
            let pids = app.processes.programs.get(&name);
            let pids: Vec<String> = pids
                .iter()
                .flat_map(|x| x.pids.iter().map(u32::to_string))
                .collect();
            let shown = pids.iter().take(8).cloned().collect::<Vec<_>>().join(" ");
            let more = pids.len().saturating_sub(8);
            let mut out = vec![vec![
                w(x.name.clone()),
                m("   process "),
                t(if pids.is_empty() {
                    "gone".into()
                } else {
                    shown
                }),
                m(if more > 0 {
                    format!(" and {more} more")
                } else {
                    String::new()
                }),
            ]];
            out.push(vec![
                m("written  "),
                seg(words::rate(x.bps), p::write()),
                m(" now, "),
                seg(words::size(x.last_minute as u64), p::write()),
                m(" in the last minute"),
            ]);
            if let Some(dir) = &x.dir {
                out.push(vec![m("mostly in  "), t(dir.clone())]);
            }
            out.push(vec![
                m("changing  "),
                t(words::plural(x.files.len(), "file")),
            ]);
            out
        }
        Some(Key::File(at)) => {
            let Some(f) = model.files.iter().find(|f| f.path == at) else {
                return Vec::new();
            };
            let place = if f.memory {
                "in memory, so it doesn't touch a drive".to_string()
            } else {
                match model.volume_of(&f.path) {
                    Some(v) if v.disks().is_empty() => format!("on {}", v.label),
                    Some(v) => format!("on {}, {}", v.label, words::list(&v.disks())),
                    None => "volume not known".into(),
                }
            };
            let who = match (f.program, f.pid) {
                (Some(x), Some(pid)) => {
                    format!("{}, process {pid}", model.programs[x].name)
                }
                _ => "not seen holding it open".into(),
            };
            vec![
                vec![w(f.path.display().to_string())],
                vec![m("program  "), t(who)],
                vec![
                    m("changes  "),
                    t(format!("{} a second, {} so far", changes(f.rate), f.total)),
                    m("   last  "),
                    t(format!("{}, {}", f.kind.label(), ago(app, f))),
                ],
                vec![m("where  "), t(place)],
            ]
        }
        None => Vec::new(),
    }
}

fn how_to_read(buf: &mut Buffer, area: Rect, app: &App) {
    let r = kit::panel(buf, area, &[w("how to read this")], &[]);
    let mut lines = vec![
        [
            t("WRITTEN"),
            m(" is measured per program. No system reports bytes per file, so files show how often they change."),
        ],
        [
            t("Which program"),
            m(" is the busiest one holding the file open, checked every 2 seconds. One that opens and closes in between is missed."),
        ],
        [
            t("Files in memory"),
            m(" (tmpfs, such as /tmp on Fedora) are marked \"memory\": they don't touch a drive."),
        ],
    ];
    let hidden = app.model.hidden;
    if hidden > 0 {
        lines.push([
            t("Without sudo"),
            m(format!(
                " only your own programs can be measured. {hidden} belong to other users."
            )),
        ]);
    }
    for (i, l) in lines.iter().enumerate() {
        kit::line(buf, r, i as u16, l, &[]);
    }
}
