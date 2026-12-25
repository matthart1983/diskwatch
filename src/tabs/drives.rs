//! Drives: each one's health in plain words, how long it makes requests
//! wait, and the raw table behind both. What used to be Devices and SMART.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use crate::app::App;
use crate::collect::smart::{AtaAttr, DriveHealth, SmartTick};
use crate::collect::{DeviceHistory, DeviceKind};
use crate::model::{Drive, Tone};
use crate::tabs::overview::wait_color;
use crate::ui::kit::{self, bold, col, m, seg, t, tone, w, Grid, Seg};
use crate::ui::{palette as p, words};

pub fn draw(buf: &mut Buffer, area: Rect, app: &App) {
    let order = app.model.worst_first();
    let Some(d) = app.selected_drive(&order) else {
        let r = kit::panel(buf, area, &[w("drives")], &[]);
        kit::line(buf, r, 0, &[m("No drives found.")], &[]);
        return;
    };
    let sel = order.iter().position(|x| x.name == d.name).unwrap_or(0);
    let wide = area.width >= 110 && area.height >= 20;
    let detail = if wide {
        let (left, right) = kit::split(area, 46);
        list(buf, left, app, &order, sel);
        right
    } else {
        let rows = (order.len() as u16).min((area.height / 3).max(1));
        let (above, below) = kit::top(area, rows + 2);
        short_list(buf, above, app, &order, sel);
        below
    };
    let counters = counters(d);
    let need = if detail.width >= 90 {
        (counters.len() as u16 * 2 + 1).max(facts(app, d).len() as u16 + 1)
            + 3
            + if d.change.is_some() { 2 } else { 0 }
    } else {
        counters.len() as u16 + 4
    };
    let (health_box, rest) = kit::top(detail, need.min(detail.height));
    health(buf, health_box, app, d, &counters);
    let table = raw_rows(d);
    // Too little left for another box: the health box keeps it.
    if rest.height < 5 {
        if rest.height > 0 {
            health(buf, detail, app, d, &counters);
        }
        return;
    }
    if app.raw_open {
        raw(buf, rest, &table);
    } else if rest.height >= 16 && !table.is_empty() {
        let raw_h = (table.len() as u16 + 3).min(rest.height * 2 / 5);
        let (above, below) = kit::top(rest, rest.height - raw_h);
        wait(buf, above, app, d);
        raw(buf, below, &table);
    } else {
        wait(buf, rest, app, d);
    }
}

fn dot(d: &Drive) -> Seg {
    seg("\u{25cf}", tone(d.tone))
}

fn list(buf: &mut Buffer, area: Rect, app: &App, order: &[&Drive], sel: usize) {
    let r = kit::panel(buf, area, &[w("drives")], &[m("worst first")]);
    // The rule under the list goes when the drives need the room.
    let note = order.len() as u16 * 4 + 3 <= r.height;
    let room = r.height - if note { 3 } else { 0 };
    let each = if order.len() as u16 * 5 < room { 5 } else { 4 };
    let heights = vec![each; order.len()];
    let first = kit::scroll(sel, &heights, room + 1);
    let mut dy = u16::from(each == 5);
    for (i, d) in order.iter().enumerate().skip(first) {
        let name = [
            dot(d),
            w(format!("  {}", d.name)),
            m(format!("  {}", d.what)),
        ];
        let verdict = [bold(d.verdict(), tone(d.tone))];
        kit::line(buf, r, dy, &name, &verdict);
        let temp = d.temp().map(|c| t(app.temp_unit.format_temp(c)));
        let model = [t(format!("   {}", d.model))];
        kit::line(buf, r, dy + 1, &model, temp.as_slice());
        kit::line(buf, r, dy + 2, &[m(format!("   {}", d.age))], &[]);
        if i == sel {
            kit::select(buf, r, dy, 3);
        }
        dy += each;
        if dy >= room {
            break;
        }
    }
    if note {
        let at = r.height - 2;
        kit::line(
            buf,
            r,
            at,
            &[m("\"good\" from the drive itself is shown")],
            &[],
        );
        kit::line(buf, r, at + 1, &[m("only when its counters agree.")], &[]);
    }
}

fn short_list(buf: &mut Buffer, area: Rect, app: &App, order: &[&Drive], sel: usize) {
    let r = kit::panel(buf, area, &[w("drives")], &[m("worst first")]);
    let g = Grid::new(
        r,
        vec![
            col("", 11),
            col("", 13),
            col("", 5).right().drop(1),
            col("", 20).grow(1).drop(2),
        ],
    );
    let first = kit::scroll(sel, &vec![1; order.len()], r.height);
    for (row, (i, d)) in order
        .iter()
        .enumerate()
        .skip(first)
        .take(r.height as usize)
        .enumerate()
    {
        let dy = row as u16;
        let name = if d.health.is_bad() { w } else { t };
        g.put(buf, 0, dy, &[dot(d), name(format!(" {}", d.name))]);
        g.put(buf, 1, dy, &[seg(d.verdict(), tone(d.tone))]);
        if let Some(c) = d.temp() {
            g.put(buf, 2, dy, &[t(app.temp_unit.format_temp(c))]);
        }
        g.put(buf, 3, dy, &[m(d.age.clone())]);
        if i == sel {
            kit::select(buf, r, dy, 1);
        }
    }
}

/// One line of the health box: a count, what it means, and what the drive
/// calls it.
struct Counter {
    n: String,
    means: &'static str,
    called: String,
    tone: Tone,
}

fn counters(d: &Drive) -> Vec<Counter> {
    let Some(tick) = &d.smart else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let find = |id: u8| tick.ata_attrs.iter().find(|a| a.id == id);
    let mut add = |id: u8, means, called: &str, bad: Tone| {
        let Some(a) = find(id) else { return };
        let n = a.count();
        out.push(Counter {
            n: words::thousands(n),
            means,
            called: format!("{called}, id {id}"),
            tone: if n > 0 { bad } else { Tone::Good },
        });
    };
    let unread = if find(197).is_some() { 197 } else { 198 };
    add(unread, "can't be read now", "pending sectors", Tone::Bad);
    add(5, "were replaced", "reallocated sectors", Tone::Warn);
    add(
        187,
        "reads failed outright",
        "reported uncorrectable",
        Tone::Warn,
    );
    let cable = find(199).map_or(0, AtaAttr::count);
    let why = if cable == 0 && d.health.is_bad() {
        "so it is the drive, not the cable"
    } else {
        "a loose or bad cable"
    };
    add(199, "cable errors", why, Tone::Warn);

    if let Some(n) = tick.percentage_used {
        out.push(Counter {
            n: format!("{n}%"),
            means: "worn",
            called: "share of the writes it is rated for".into(),
            tone: if n >= 80 { Tone::Warn } else { Tone::Good },
        });
    }
    if let Some(n) = tick.available_spare {
        out.push(Counter {
            n: format!("{n}%"),
            means: "spare blocks left",
            called: "diskwatch warns at 10%".into(),
            tone: if n <= 10 { Tone::Bad } else { Tone::Good },
        });
    }
    if let Some(n) = tick.media_errors {
        out.push(Counter {
            n: words::thousands(n),
            means: "media errors",
            called: "data it couldn't read or write correctly".into(),
            tone: if n > 0 { Tone::Warn } else { Tone::Good },
        });
    }
    out
}

/// Bytes from NVMe data units of 1000 × 512.
fn units(n: u64) -> String {
    words::size(n.saturating_mul(512_000))
}

/// What is known about a drive apart from its health, most useful first.
pub fn facts(app: &App, d: &Drive) -> Vec<(&'static str, String)> {
    let mut v = Vec::new();
    let tick = d.smart.clone().unwrap_or_default();
    if let Some(c) = tick.temperature_c {
        v.push(("temperature", app.temp_unit.format_temp(c)));
    }
    if let Some(h) = tick.power_on_hours {
        v.push(("powered on", words::hours_on(h)));
    }
    if let Some(n) = tick.power_cycles {
        v.push(("started", format!("{} times", words::thousands(n))));
    }
    if let Some(n) = tick.data_units_written {
        v.push(("written", units(n)));
    }
    if let Some(n) = tick.data_units_read {
        v.push(("read", units(n)));
    }
    if let Some(s) = tick.self_test {
        v.push(("last self-test", s));
    }
    v.push(("holds", d.holds_long.clone()));
    v
}

/// Where the figures come from, or what to do when there are none.
pub fn reading_note(app: &App, d: &Drive) -> String {
    let read = d.smart.as_ref().is_some_and(SmartTick::has_reading);
    if d.health == DriveHealth::Unknown {
        return why_unread(app, d);
    }
    if cfg!(target_os = "linux") && read && !app.smart.smartctl_reads(&d.name) {
        return "No sudo needed: the temperature comes from the kernel, the rest from UDisks, \
                which most desktops run."
            .into();
    }
    format!(
        "Read every {}. r reads it now.",
        words::span(app.smart_interval_secs as f64)
    )
}

fn why_unread(app: &App, d: &Drive) -> String {
    let tick = d.smart.as_ref();
    let text = if tick.is_some_and(|t| t.standby) {
        "It is asleep, and asking would wake it. diskwatch reads it once it spins up."
    } else if d.kind == DeviceKind::UsbMassStorage {
        "The USB bridge it sits behind doesn't pass health on."
    } else if app.smart.needs_root(&d.name) {
        "Reading it needs root: run sudo diskwatch."
    } else if !app.smart.smartctl_available() {
        "Reading it needs smartctl, from the smartmontools package, or UDisks."
    } else {
        "It gave no answer. Virtual and RAID-card drives often don't."
    };
    text.into()
}

fn headline(app: &App, d: &Drive) -> (&'static str, String) {
    let passed = d.smart.as_ref().and_then(|t| t.passed) == Some(true);
    match d.health {
        DriveHealth::Failing => (
            "Back this drive up now.",
            "Its own health check no longer passes.".into(),
        ),
        DriveHealth::BadSectors => (
            "Replace this drive soon.",
            if passed {
                "Its own check still says \"passed\", but parts of it can't be read.".into()
            } else {
                "Parts of it can't be read.".into()
            },
        ),
        DriveHealth::Watch => (
            "Keep an eye on this drive.",
            "It has had trouble before. It only matters if the counts keep rising.".into(),
        ),
        DriveHealth::Good if d.tone == Tone::Warn => (
            "Plan to replace this drive.",
            "It works, but it has used most of the writes it is rated for.".into(),
        ),
        DriveHealth::Good => (
            "Nothing wrong with this drive.",
            if counters(d).is_empty() {
                "Its own check passes.".into()
            } else {
                "Its own check passes and its counters agree.".into()
            },
        ),
        DriveHealth::Unknown => ("Its health isn't known.", why_unread(app, d)),
    }
}

fn health(buf: &mut Buffer, area: Rect, app: &App, d: &Drive, counters: &[Counter]) {
    ratatui::widgets::Widget::render(ratatui::widgets::Clear, area.intersection(buf.area), buf);
    buf.set_style(area, ratatui::style::Style::default().bg(p::bg()));
    let wide = area.width >= 90;
    let mut meta = d.model.clone();
    if wide {
        for (label, v) in [("serial", &d.serial), ("firmware", &d.firmware)] {
            if let Some(v) = v.as_ref().filter(|v| !v.trim().is_empty()) {
                meta += &format!("   {label} {}", v.trim());
            }
        }
    } else {
        meta = format!("{}, {}", d.what, d.holds_long);
    }
    let r = kit::panel(buf, area, &[w(d.name.clone())], &[m(meta)]);
    let (head, why) = headline(app, d);
    let both = [w(head), t(format!("  {why}"))];
    if kit::width(&both) <= r.width || r.height < counters.len() as u16 + 2 {
        kit::line(buf, r, 0, &both, &[]);
    } else {
        kit::line(buf, r, 0, &both[..1], &[]);
        kit::line(buf, r, 1, &[t(why)], &[]);
    }
    let room = r.height;
    let two = wide && room > counters.len() as u16 * 2;
    let body = if wide {
        kit::split(r, r.width.min(56)).0
    } else {
        r
    };
    let num = counters.iter().map(|c| c.n.len()).max().unwrap_or(0).max(4) as u16;
    for (i, c) in counters.iter().enumerate() {
        let dy = if two {
            2 + i as u16 * 2
        } else {
            1 + u16::from(room > counters.len() as u16 + 1) + i as u16
        };
        let text = |s: Seg| {
            if c.tone == Tone::Good {
                s
            } else {
                w(s.content)
            }
        };
        let n = bold(format!("{:>w$}", c.n, w = num as usize), tone(c.tone));
        if two {
            kit::line(buf, body, dy, &[n, text(t(format!("  {}", c.means)))], &[]);
            let below = format!("{:w$}  {}", "", c.called, w = num as usize);
            kit::line(buf, body, dy + 1, &[m(below)], &[]);
        } else {
            let means = format!("  {:<23}", c.means);
            kit::line(
                buf,
                body,
                dy,
                &[n, text(t(means)), m(c.called.clone())],
                &[],
            );
        }
    }
    if wide {
        let at = if counters.is_empty() { 0 } else { 56 };
        let side = kit::split(r, at.min(r.width)).1;
        let side = Rect {
            width: side.width.min(56),
            ..side
        };
        for (i, (label, value)) in facts(app, d).iter().enumerate() {
            let at = 2 + i as u16;
            kit::line(buf, side, at, &[m(*label)], &[t(value.clone())]);
        }
    }
    if let Some(c) = &d.change {
        let below = 2 + counters.len() as u16 * if two { 2 } else { 1 } + 1;
        if below < room {
            kit::line(buf, r, room - 1, &[t(c.clone())], &[]);
        }
    }
}

/// Mean wait of each sample, the last known one where nothing was asked:
/// a gap isn't an instant answer.
fn wait_points(h: &DeviceHistory, writes: bool, cells: u16) -> Vec<f64> {
    let ms = h
        .wait
        .iter()
        .map(|s| {
            let v = if writes {
                s.write.map(|(ms, _)| ms)
            } else {
                s.mean_ms()
            };
            v.unwrap_or(0.0)
        })
        .collect();
    kit::points(&ms, h.pushed, kit::WINDOW, cells)
}

pub fn wait(buf: &mut Buffer, area: Rect, app: &App, d: &Drive) {
    let cells = area.width.saturating_sub(4);
    let h = app.io.history.get(&d.name);
    let recorded = h.map_or(0, |h| h.wait.len());
    // In a mirror both halves get the same writes, so theirs compare.
    let partner = app.model.volumes.iter().find_map(|v| {
        let mirror = v.stack.as_ref()?.mirror_of(&d.name)?;
        let other = mirror.disks().into_iter().find(|n| *n != d.name)?;
        Some((other.to_string(), app.io.history.get(other)?))
    });
    let both = partner.is_some();
    let title = if both {
        "wait for each write"
    } else {
        "wait for each request"
    };
    let r = kit::panel(
        buf,
        area,
        &[w(title)],
        &[m(format!("{}   ms", kit::last(recorded, cells)))],
    );
    let stats = h.and_then(|h| if both { h.write_wait() } else { h.wait() });
    let (Some(h), Some(stats)) = (h, stats) else {
        let text = format!("No requests to {} in the last two minutes.", d.name);
        kit::line(buf, r, 0, &[m(text)], &[]);
        return;
    };
    let own = wait_points(h, both, cells);
    let hi = crate::ui::graph::nice_ceil(own.iter().copied().fold(0.1, f64::max));
    let c = wait_color(app, d);
    let strong = |s: String| {
        if c == p::fg() {
            w(s)
        } else {
            bold(s, c)
        }
    };
    let axis = [m(format!("{hi}"))];
    let left = [
        t(format!("{} ", d.name)),
        strong(words::ms(stats.usual_ms)),
        m(" usual   "),
        strong(words::ms(stats.worst_ms)),
        m(" slowest 1%"),
    ];
    kit::line(buf, r, 0, &left, &axis);
    let split = both && r.height >= 9;
    let own_h = if split {
        (r.height - 3) * 3 / 4
    } else {
        r.height - 1
    };
    kit::area(buf, kit::rows(r, 1, own_h), &own, hi, c);
    let Some((name, other)) = partner.filter(|_| split) else {
        return;
    };
    let at = own_h + 2;
    let usual = other
        .write_wait()
        .map_or("nothing".into(), |x| words::ms(x.usual_ms));
    kit::line(
        buf,
        r,
        at,
        &[
            t(format!("{name} ")),
            w(usual),
            m(" usual, on the same writes"),
        ],
        &axis,
    );
    let pts = wait_points(other, true, cells);
    kit::area(buf, kit::rows(r, at + 1, r.height), &pts, hi, p::fg());
}

/// (id, name, value, worst, fails at, raw, tone)
type RawRow = ([String; 6], Tone);

fn raw_rows(d: &Drive) -> Vec<RawRow> {
    let Some(tick) = &d.smart else {
        return Vec::new();
    };
    // The ones that matter, first.
    let rank = |a: &AtaAttr| {
        let at = crate::collect::history::COUNTED
            .iter()
            .position(|i| *i == a.id);
        at.unwrap_or(usize::MAX)
    };
    let mut attrs: Vec<&AtaAttr> = tick.ata_attrs.iter().collect();
    attrs.sort_by_key(|a| (rank(a), a.id));
    let mut out: Vec<RawRow> = attrs
        .into_iter()
        .map(|a| {
            let below = a.thresh.is_some_and(|t| t > 0 && a.value <= t);
            let tone = match a {
                _ if below || (a.is_unreadable() && a.count() > 0) => Tone::Bad,
                _ if a.is_past_damage() && a.count() > 0 => Tone::Warn,
                _ if rank(a) < usize::MAX => Tone::Plain,
                _ => Tone::Dim,
            };
            let row = [
                a.id.to_string(),
                a.name.clone(),
                a.value.to_string(),
                a.worst.to_string(),
                a.thresh.map_or(String::new(), |t| t.to_string()),
                a.raw.clone(),
            ];
            (row, tone)
        })
        .collect();
    if out.is_empty() {
        let n = |v: Option<u64>| v.map(words::thousands);
        for (name, v) in [
            (
                "percentage used",
                tick.percentage_used.map(|v| v.to_string()),
            ),
            (
                "available spare",
                tick.available_spare.map(|v| v.to_string()),
            ),
            ("media errors", n(tick.media_errors)),
            ("data units written", n(tick.data_units_written)),
            ("data units read", n(tick.data_units_read)),
            ("power on hours", n(tick.power_on_hours)),
            ("power cycles", n(tick.power_cycles)),
        ] {
            if let Some(v) = v {
                let e = String::new;
                out.push(([e(), name.into(), e(), e(), e(), v], Tone::Plain));
            }
        }
    }
    out
}

fn raw(buf: &mut Buffer, area: Rect, table: &[RawRow]) {
    let nvme = table.first().is_some_and(|(r, _)| r[0].is_empty());
    let meta = if nvme {
        "the NVMe health log".into()
    } else {
        format!(
            "{}, the ones that matter first",
            words::plural(table.len(), "attribute")
        )
    };
    let r = kit::panel(buf, area, &[w("raw table")], &[m(meta)]);
    if table.is_empty() {
        kit::line(
            buf,
            r,
            0,
            &[m("Nothing has been read from this drive.")],
            &[],
        );
        return;
    }
    let ata = |w: u16| if nvme { 0 } else { w };
    let g = Grid::new(
        r,
        vec![
            col("ID", ata(3)),
            col(if nvme { "FIELD" } else { "ATTRIBUTE" }, 24).grow(2),
            col("VALUE", ata(6)).right().grow(1),
            col("WORST", ata(6)).right().grow(1).drop(1),
            col("FAILS AT", ata(8)).right().grow(1).drop(2),
            col("RAW", 14).right().grow(1),
        ],
    );
    g.head(buf, 0);
    let room = r.height.saturating_sub(1) as usize;
    for (i, (row, tn)) in table.iter().take(room).enumerate() {
        let dy = 1 + i as u16;
        let plain = if *tn == Tone::Dim { m } else { t };
        for (c, text) in row.iter().enumerate() {
            let s = match c {
                0 | 3 | 4 => m(text.clone()),
                5 => seg(text.clone(), tone(*tn)),
                _ => plain(text.clone()),
            };
            g.put(buf, c, dy, &[s]);
        }
    }
    if table.len() > room {
        let more = format!("{} more, Enter shows them", table.len() - room);
        kit::foot(buf, area, &[m(more)]);
    }
}
