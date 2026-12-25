//! What needs attention, and what was checked and is fine.
//!
//! Each rule reads the [`Model`] and says, in one finding, what is wrong,
//! the numbers behind it, and where to look. CRIT is for data at risk or a
//! volume about to stop taking writes, WARN for something heading there.
//! There is no third level: a fact that needs no action isn't a finding.

use std::path::PathBuf;

use crate::app::App;
use crate::collect::lvm::LvmVg;
use crate::collect::smart::DriveHealth;
use crate::collect::topology::Node;
use crate::collect::{DeviceKind, VolumeTick};
use crate::model::{Check, Drive, Model, Volume};
use crate::ui::words;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Crit,
    Warn,
}

/// Where Enter goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Drive(String),
    /// A volume, by its first mount point.
    Volume(String),
    Volumes,
    Io(String),
}

#[derive(Debug, Clone)]
pub struct Insight {
    pub sev: Severity,
    pub title: String,
    /// The Overview's sentence under the title.
    pub note: String,
    /// The same in 40 columns, for a small terminal.
    pub short: String,
    /// The Insights tab's evidence, up to three lines.
    pub body: Vec<String>,
    /// The verdict line: what is wrong, then the numbers.
    pub head: String,
    pub detail: String,
    pub target: Target,
}

/// Percent full at which a volume is worth mentioning, and is urgent.
const FULL_WARN: f64 = 0.80;
const FULL_CRIT: f64 = 0.95;
const HOT_C: i16 = 70;
const WORN_PCT: u8 = 80;
const SPARE_PCT: u8 = 10;

pub fn evaluate(m: &Model, app: &App, not_responding: &[PathBuf]) -> Vec<Insight> {
    let mut out: Vec<Insight> = Vec::new();
    out.extend(m.drives.iter().filter_map(failing));
    out.extend(arrays_degraded(&app.volumes));
    out.extend(lvm_unhealthy(&app.volumes.lvm));
    out.extend(lvm_space_running_out(&app.volumes.lvm));
    out.extend(m.drives.iter().filter_map(|d| bad_sectors(d, m, app)));
    out.extend(m.real_volumes().filter_map(|v| filling(v, m)));
    out.extend(mounts_not_responding(not_responding));
    out.extend(m.drives.iter().filter_map(wearing_out));
    out.extend(m.drives.iter().filter_map(|d| hot(d, app)));
    let held: Vec<(Insight, String)> = m
        .real_volumes()
        .filter_map(|v| holding_back(v, m, app))
        .collect();
    let slow = m.drives.iter().filter(|d| {
        // One finding per slow drive is enough.
        !held.iter().any(|(_, name)| *name == d.name)
    });
    let slow: Vec<Insight> = slow.filter_map(slow_to_answer).collect();
    out.extend(held.into_iter().map(|(i, _)| i));
    out.extend(slow);
    // Stable, so within a level the order above holds.
    out.sort_by_key(|i| i.sev);
    out
}

fn failing(d: &Drive) -> Option<Insight> {
    if d.health != DriveHealth::Failing {
        return None;
    }
    let holds = d.holds_long.clone();
    Some(Insight {
        sev: Severity::Crit,
        title: format!("{} says it is failing", d.name),
        note: format!("Its own check no longer passes. It holds {holds}. Back that up now and replace the drive."),
        short: "back it up now".into(),
        body: vec![
            format!("{}, {}. Its own health check no longer passes.", d.model, d.what),
            format!("It holds {holds}."),
            "Makers set this limit late: copy the data off before doing anything else.".into(),
        ],
        head: format!("{} says it is failing", d.name),
        detail: "back it up now".into(),
        target: Target::Drive(d.name.clone()),
    })
}

/// Where the other copy of this drive's data is, if there is one that a
/// degraded array hasn't lost.
fn second_copy(d: &Drive, m: &Model, app: &App) -> Option<(String, String)> {
    m.volumes.iter().find_map(|v| {
        let mirror = v.stack.as_ref()?.mirror_of(&d.name)?;
        if app
            .volumes
            .mdraid
            .iter()
            .any(|a| a.name == mirror.name && a.members_present < a.members_total)
        {
            return None;
        }
        let other = mirror
            .disks()
            .into_iter()
            .find(|n| *n != d.name && m.drive(n).is_some_and(|o| !o.health.is_bad()))?;
        Some((v.mounts[0].clone(), other.to_string()))
    })
}

fn bad_sectors(d: &Drive, m: &Model, app: &App) -> Option<Insight> {
    if !matches!(d.health, DriveHealth::BadSectors | DriveHealth::Watch) {
        return None;
    }
    let tick = d.smart.as_ref()?;
    let trouble = tick.sector_trouble();
    let count = |id: u8| {
        let a = tick.ata_attrs.iter().find(|a| a.id == id);
        a.map_or(0, |a| a.count())
    };
    let (unread, replaced, failed) = (count(197).max(count(198)), count(5), count(187));
    let unreadable = d.health == DriveHealth::BadSectors;
    let copy = second_copy(d, m, app);
    let passes = tick.passed == Some(true);

    let counts = match (unread, replaced) {
        (u, r) if u > 0 && r > 0 => format!("{u} sectors can't be read and {r} were replaced."),
        (u, _) if u > 0 => format!("{u} sectors can't be read."),
        (_, r) if r > 0 => format!("{r} sectors went bad and were replaced. Nothing is lost."),
        _ => format!("{failed} reads failed outright."),
    };
    let still = if passes && unreadable {
        " The drive still calls itself healthy."
    } else {
        ""
    };
    let safety = match (&copy, unreadable) {
        (Some((mount, other)), _) => format!(" {mount} has a second copy on {other}."),
        (None, true) => " Back it up and plan to replace it.".into(),
        (None, false) => " Replace it if the counts keep rising.".into(),
    };
    let mut evidence = vec![format!(
        "Can't be read: {unread}.  Replaced: {replaced}.  Failed reads: {failed}.  Any of these above zero is a warning."
    )];
    if passes && unreadable {
        evidence.push(
            "The drive's own verdict is still \"passed\". It usually stays that way until very late."
                .into(),
        );
    } else if let Some(c) = &d.change {
        evidence.push(c.clone());
    }
    evidence.push(match (&copy, unreadable) {
        (Some((mount, other)), true) => format!(
            "{mount} is a mirror, so its data is also on {other}. Replacing {} now keeps it that way.",
            d.name
        ),
        (Some((mount, other)), false) => {
            format!("{mount} is a mirror, so its data is also on {other}.")
        }
        (None, true) => format!("It holds {}. Back that up now.", d.holds_long),
        (None, false) => "A few that stay put are fine. Replace the drive if they keep rising.".into(),
    });
    let title = if unreadable {
        format!("{} has bad sectors", d.name)
    } else if replaced > 0 {
        format!("{} has replaced bad sectors", d.name)
    } else {
        format!("{} has failed reads", d.name)
    };
    Some(Insight {
        sev: if unreadable {
            Severity::Crit
        } else {
            Severity::Warn
        },
        note: format!("{counts}{still}{safety}"),
        short: trouble.join(", "),
        body: evidence,
        head: title.clone(),
        detail: format!("{}.", trouble.join(", ")),
        title,
        target: Target::Drive(d.name.clone()),
    })
}

/// Who is writing most to a volume, if anyone stands out.
fn main_writer(v: &Volume, m: &Model) -> Option<(String, f64, String)> {
    let p = m.writing_to(v).into_iter().find(|p| p.bps >= 0.05e6)?;
    let dir = p.dir.clone().unwrap_or_else(|| v.mounts[0].clone());
    Some((p.name.clone(), p.bps, dir))
}

fn filling(v: &Volume, m: &Model) -> Option<Insight> {
    let full = v.full();
    // Days away and half empty, a volume that is merely being written to
    // isn't in trouble.
    let soon = v.days_left.filter(|d| *d < 1.0 && full >= 0.5);
    if full < FULL_WARN && soon.is_none() {
        return None;
    }
    let mount = &v.mounts[0];
    let pct = words::pct(full);
    let left = words::size(v.free);
    let rate = v.growth.map_or(0.0, |g| g.bytes_per_day / 86_400.0);
    let writer = main_writer(v, m);
    let growing = v.days_left.map(|d| (words::left(d), words::rate(rate)));

    let (note, short) = match &growing {
        Some((when, rate)) => {
            let who = writer.as_ref().map_or(String::new(), |(p, _, _)| {
                format!(" {p} is the main writer.")
            });
            (
                format!("{left} left and filling at {rate}, so about {when} at this rate.{who}"),
                format!("{left} left, +{rate}"),
            )
        }
        None => (
            format!("{left} of {} left. It {}.", words::size(v.size), {
                match v.outlook.as_str() {
                    "measuring" => "takes a minute to see whether it is growing",
                    "growing slowly" => "is growing slowly",
                    "emptying" => "is emptying",
                    _ => "isn't growing",
                }
            }),
            format!("{left} left"),
        ),
    };
    let mut body = vec![match &growing {
        Some((_, rate)) => format!("{pct} used, {left} left, growing {rate}."),
        None => format!("{pct} used, {left} of {} left.", words::size(v.size)),
    }];
    if let Some((p, bps, dir)) = &writer {
        body.push(format!(
            "{p} is the main writer: {} into {dir}.",
            words::rate(*bps)
        ));
    }
    if growing.is_some() {
        body.push(
            "A one-off copy may finish first. The estimate follows the rate and clears when it stops."
                .into(),
        );
    }
    let title = if full >= FULL_WARN {
        format!("{mount} is {pct} full")
    } else {
        format!("{mount} is filling up")
    };
    let (head, detail) = match &growing {
        Some((when, _)) => (
            format!("{mount} full in about {when}"),
            "at the present rate".to_string(),
        ),
        None => (title.clone(), format!("{left} left")),
    };
    Some(Insight {
        sev: if full >= FULL_CRIT {
            Severity::Crit
        } else {
            Severity::Warn
        },
        title,
        note,
        short,
        body,
        head,
        detail,
        target: Target::Volume(mount.clone()),
    })
}

fn wearing_out(d: &Drive) -> Option<Insight> {
    let t = d.smart.as_ref()?;
    let spare = t.available_spare.filter(|s| *s <= SPARE_PCT);
    let worn = t.percentage_used.filter(|w| *w >= WORN_PCT);
    let (sev, title, note) = match (spare, worn) {
        (Some(s), _) => (
            Severity::Crit,
            format!("{} is almost out of spare blocks", d.name),
            format!("{s}% left. When they run out it stops taking writes. Replace it soon."),
        ),
        (None, Some(w)) => (
            Severity::Warn,
            format!("{} is {w}% worn", d.name),
            "That share of the writes it is rated for has been used. Plan a replacement.".into(),
        ),
        _ => return None,
    };
    Some(Insight {
        sev,
        short: spare.map_or("plan a replacement".into(), |s| format!("{s}% spare left")),
        body: vec![note.clone(), format!("It holds {}.", d.holds_long)],
        head: title.clone(),
        detail: spare.map_or(String::new(), |s| format!("{s}% left")),
        title,
        note,
        target: Target::Drive(d.name.clone()),
    })
}

fn hot(d: &Drive, app: &App) -> Option<Insight> {
    let t = d.temp().filter(|t| *t >= HOT_C)?;
    let (t, limit) = (
        app.temp_unit.format_temp(t),
        app.temp_unit.format_temp(HOT_C),
    );
    let title = format!("{} is running hot", d.name);
    Some(Insight {
        sev: Severity::Warn,
        note: format!(
            "{t}. Above {limit} drives slow down to protect themselves. Check its airflow."
        ),
        short: format!("{t}, warns at {limit}"),
        body: vec![
            format!("{t}, and diskwatch warns at {limit}."),
            "Hot drives slow themselves down and wear faster. Check its airflow.".into(),
        ],
        head: title.clone(),
        detail: t,
        title,
        target: Target::Drive(d.name.clone()),
    })
}

/// One half of a mirror answering much later than the other. Every write
/// waits for both, so the whole volume runs at the slow one's pace.
fn holding_back(v: &Volume, m: &Model, app: &App) -> Option<(Insight, String)> {
    let mirror = v.stack.as_ref()?.flat().into_iter().map(|(_, _, n)| n);
    let mirror: &Node = mirror.into_iter().find(|n| n.is_mirror())?;
    let mut waits: Vec<(&str, f64)> = mirror
        .disks()
        .into_iter()
        .filter_map(|d| {
            let h = app.io.history.get(d)?;
            // A trickle says little about a drive.
            (h.recent_bytes() > 10e6).then_some(())?;
            Some((d, h.write_wait()?.usual_ms))
        })
        .collect();
    waits.sort_by(|a, b| a.1.total_cmp(&b.1));
    let (fast, slow) = (*waits.first()?, *waits.last()?);
    if slow.1 < 10.0 || slow.1 < fast.1 * 3.0 {
        return None;
    }
    let mount = &v.mounts[0];
    let (fast_ms, slow_ms) = (words::ms(fast.1), words::ms(slow.1));
    let busy = |n: &str| m.drive(n).and_then(|d| d.busy);
    // The waits cover two minutes and this the last second, so once the
    // writing stops it would only confuse.
    let how_busy = busy(slow.0)
        .filter(|b| *b >= 0.5)
        .map(|b| format!("{} busy", words::pct(b)));
    let title = format!("{} is holding {mount} back", slow.0);
    let mut body = vec![format!(
        "Writes to a mirror finish when the slower drive does: usually {slow_ms} on {}, {fast_ms} on {}, same writes.",
        slow.0, fast.0
    )];
    if let (Some(s), Some(f)) = (busy(slow.0), busy(fast.0)) {
        body.push(format!(
            "{} is {} busy and {} {}.",
            slow.0,
            words::pct(s),
            fast.0,
            words::pct(f)
        ));
    }
    if m.drive(slow.0).is_some_and(|d| d.health.is_bad()) {
        body.push("Probably the same cause as its bad sectors.".into());
    }
    let insight = Insight {
        sev: Severity::Warn,
        note: format!(
            "Every write waits for both copies: {fast_ms} on {}, {slow_ms} on {}.{}",
            fast.0,
            slow.0,
            how_busy
                .as_ref()
                .map_or(String::new(), |b| format!(" {} is {b}.", slow.0))
        ),
        short: format!("{slow_ms} a write, {} {fast_ms}", fast.0),
        body,
        head: title.clone(),
        detail: format!(
            "{}every write to the mirror waits for it: {slow_ms}, against {fast_ms} on {}",
            how_busy.map_or(String::new(), |b| format!("{b}, and ")),
            fast.0
        ),
        title,
        target: Target::Io(slow.0.to_string()),
    };
    Some((insight, slow.0.to_string()))
}

/// Half of all requests waiting far longer than this kind of drive should
/// make them, while it is kept busy.
fn slow_to_answer(d: &Drive) -> Option<Insight> {
    let w = d.wait?;
    let limit = match d.kind {
        DeviceKind::Hdd | DeviceKind::UsbMassStorage | DeviceKind::Unknown => 100.0,
        DeviceKind::Nvme | DeviceKind::Ssd => 20.0,
    };
    if d.idle || w.usual_ms < limit || d.busy.is_some_and(|b| b < 0.5) {
        return None;
    }
    let (usual, worst) = (words::ms(w.usual_ms), words::ms(w.worst_ms));
    let busy = d
        .busy
        .map_or(String::new(), |b| format!(" It is {} busy.", words::pct(b)));
    let title = format!("{} is slow to answer", d.name);
    Some(Insight {
        sev: Severity::Warn,
        note: format!(
            "Half of its requests take {usual} or longer, the slowest 1% over {worst}.{busy}"
        ),
        short: format!("usually {usual}"),
        body: vec![
            format!(
                "Half of its requests take {usual} or longer, the slowest 1% over {worst}.{busy}"
            ),
            format!(
                "For a drive of this kind, diskwatch mentions it above {}.",
                words::ms(limit)
            ),
        ],
        head: title.clone(),
        detail: format!("usually {usual}"),
        title,
        target: Target::Io(d.name.clone()),
    })
}

/// A mount that didn't answer is left out of every list, so say so rather
/// than let it look as if it isn't there.
fn mounts_not_responding(mounts: &[PathBuf]) -> Option<Insight> {
    let first = mounts.first()?;
    let names: Vec<String> = mounts.iter().map(|m| m.display().to_string()).collect();
    let title = match mounts.len() {
        1 => format!("{} isn't answering", first.display()),
        n => format!("{n} mounts aren't answering"),
    };
    Some(Insight {
        sev: Severity::Warn,
        note: format!(
            "No reply within a second from {}, so how full it is isn't known. diskwatch asks again on every refresh.",
            words::list(&names)
        ),
        short: "no reply within a second".into(),
        body: vec![
            format!("No reply within a second from {}.", words::list(&names)),
            "It is left out of every list until it answers. diskwatch asks again on every refresh.".into(),
        ],
        head: title.clone(),
        detail: "no reply within a second".into(),
        title,
        target: Target::Volumes,
    })
}

/// An md array or ZFS pool running without all its drives. It still works,
/// which is why it has to be said: the next failure may take the data.
fn arrays_degraded(volumes: &VolumeTick) -> Vec<Insight> {
    let make = |name: &str, state: String, extra: Option<String>| {
        let title = format!("{name} is running without all its drives");
        let mut body = vec![
            state.clone(),
            "It still works, and one more failure may lose the data.".to_string(),
        ];
        body.extend(extra.clone());
        Insight {
            sev: Severity::Crit,
            note: format!(
                "{state} It still works, and one more failure may lose the data.{}",
                extra.map_or(String::new(), |e| format!(" {e}"))
            ),
            short: state.trim_end_matches('.').into(),
            body,
            head: title.clone(),
            detail: state,
            title,
            target: Target::Volumes,
        }
    };
    let mut out = Vec::new();
    for a in &volumes.mdraid {
        if a.members_present < a.members_total {
            let state = format!(
                "{} of {} drives present ({}).",
                a.members_present, a.members_total, a.level
            );
            let rebuild = a
                .progress
                .as_ref()
                .map(|p| format!("It is {:.0}% through a {}.", p.percent, p.op));
            out.push(make(&a.name, state, rebuild));
        }
    }
    for z in &volumes.zfs {
        if matches!(
            z.health.as_str(),
            "DEGRADED" | "FAULTED" | "UNAVAIL" | "SUSPENDED"
        ) {
            let bad: Vec<&str> = z
                .vdevs
                .iter()
                .flat_map(|v| &v.members)
                .filter(|m| m.health != "ONLINE" && !m.health.is_empty())
                .map(|m| m.display())
                .collect();
            let state = if bad.is_empty() {
                format!("ZFS says {}.", z.health)
            } else {
                format!("ZFS says {}: {}.", z.health, words::list(&bad))
            };
            out.push(make(&format!("pool {}", z.name), state, None));
        }
    }
    out
}

/// `what` holds one line per volume, worst first.
fn lvm_insight(sev: Severity, title: &str, why: Option<&str>, mut what: Vec<String>) -> Insight {
    let first = what[0].clone();
    let rest = what.len() - 1;
    let more = if rest > 0 {
        format!(", and {rest} more")
    } else {
        String::new()
    };
    what.truncate(3 - usize::from(why.is_some()));
    what.extend(why.map(str::to_string));
    Insight {
        sev,
        title: title.into(),
        note: format!(
            "{first}{more}.{}",
            why.map_or(String::new(), |w| format!(" {w}"))
        ),
        short: first.clone(),
        body: what,
        head: title.into(),
        detail: format!("{first}{more}"),
        target: Target::Volumes,
    }
}

/// A VG missing a PV, or an LV lvm2 reports unhealthy. CRIT where data is
/// unreachable or a write will fail; WARN where it still works but needs
/// a hand (`lvchange --refresh`, a scrub that found mismatches).
fn lvm_unhealthy(vgs: &[LvmVg]) -> Option<Insight> {
    let mut sev = Severity::Warn;
    let mut body = Vec::new();
    for vg in vgs {
        if vg.is_partial() {
            sev = Severity::Crit;
            let n = vg.missing_pvs.max(1);
            body.push(format!(
                "VG {}: {} PV{} missing",
                vg.name,
                n,
                if n == 1 { "" } else { "s" }
            ));
        }
        for lv in &vg.lvs {
            let what = if lv.is_invalid_snapshot() {
                "snapshot overflowed and was invalidated"
            } else if lv.health.is_empty() {
                continue;
            } else {
                lv.health.as_str()
            };
            if lv.is_invalid_snapshot()
                || matches!(
                    lv.health.as_str(),
                    "partial" | "failed" | "out of data" | "metadata read only"
                )
            {
                sev = Severity::Crit;
            }
            body.push(format!("{}/{}: {}", vg.name, lv.name, what));
        }
    }
    if body.is_empty() {
        return None;
    }
    Some(lvm_insight(sev, "LVM volume unhealthy", None, body))
}

/// Thin pools and classic snapshots that are filling. Neither degrades
/// gracefully: a full thin pool stops all writes to every thin volume in
/// it, and a full snapshot is invalidated.
fn lvm_space_running_out(vgs: &[LvmVg]) -> Option<Insight> {
    let mut hits: Vec<(f32, String)> = Vec::new();
    for vg in vgs {
        for lv in &vg.lvs {
            if lv.is_invalid_snapshot() {
                continue; // already reported as unhealthy
            }
            let line = if lv.is_thin_pool() {
                let (d, m) = (
                    lv.data_percent.unwrap_or(0.0),
                    lv.metadata_percent.unwrap_or(0.0),
                );
                let worst = d.max(m);
                if worst < 80.0 {
                    continue;
                }
                (
                    worst,
                    format!(
                        "thin pool {}/{}: data {d:.0}%, metadata {m:.0}%",
                        vg.name, lv.name
                    ),
                )
            } else if lv.is_snapshot() {
                let d = lv.data_percent.unwrap_or(0.0);
                if d < 80.0 {
                    continue;
                }
                (d, format!("snapshot {}/{}: {d:.0}% full", vg.name, lv.name))
            } else {
                continue;
            };
            hits.push(line);
        }
    }
    if hits.is_empty() {
        return None;
    }
    hits.sort_by(|a, b| b.0.total_cmp(&a.0));
    let sev = if hits[0].0 >= 95.0 {
        Severity::Crit
    } else {
        Severity::Warn
    };
    let why = "Writes stop when a thin pool fills; a full snapshot is dropped.";
    let hits = hits.into_iter().map(|(_, l)| l).collect();
    Some(lvm_insight(sev, "LVM space running out", Some(why), hits))
}

/// The "checked and fine" list. Things already in [`evaluate`]'s findings
/// are left out of their line rather than contradicted by it.
pub fn checks(m: &Model, app: &App, not_responding: &[PathBuf]) -> Vec<Check> {
    let mut out = Vec::new();
    let mut add = |ok: Option<bool>, what: &'static str, text: String| {
        if !text.is_empty() {
            out.push(Check { ok, what, text });
        }
    };

    let good: Vec<&str> = m
        .drives
        .iter()
        .filter(|d| d.health == DriveHealth::Good)
        .map(|d| d.name.as_str())
        .collect();
    let mut health = Vec::new();
    if !good.is_empty() {
        health.push(format!("{} good", words::list(&good)));
    }
    for d in &m.drives {
        if d.health == DriveHealth::Unknown {
            health.push(format!("{} {}", d.name, d.state));
        }
    }
    add(
        (!good.is_empty()).then_some(true),
        "drive health",
        health.join(".  "),
    );

    let hottest = m
        .drives
        .iter()
        .filter_map(|d| Some((d.temp()?, &d.name)))
        .max();
    if let Some((t, name)) = hottest.filter(|(t, _)| *t < HOT_C) {
        let unit = app.temp_unit;
        let text = format!(
            "{}{name} at {}, warns at {}",
            if m.drives.len() > 1 {
                "hottest is "
            } else {
                ""
            },
            unit.format_temp(t),
            unit.format_temp(HOT_C)
        );
        add(Some(true), "temperature", text);
    }

    let nvme = m.drives.iter().filter_map(|d| {
        let t = d.smart.as_ref()?;
        let (w, s) = (t.percentage_used?, t.available_spare?);
        (w < WORN_PCT && s > SPARE_PCT).then_some((w, s, &d.name))
    });
    if let Some((w, s, name)) = nvme.max() {
        add(
            Some(true),
            "NVMe wear",
            format!("{name} {w}% used, {s}% spare left"),
        );
    }

    let whole: Vec<String> = app
        .volumes
        .mdraid
        .iter()
        .filter(|a| a.members_present >= a.members_total)
        .map(|a| match a.members_total {
            2 => format!("{} has both drives", a.name),
            n => format!("{} has all {n} drives", a.name),
        })
        .chain(
            app.volumes
                .zfs
                .iter()
                .filter(|z| z.health == "ONLINE")
                .map(|z| format!("pool {} is online", z.name)),
        )
        .collect();
    add(Some(true), "arrays", whole.join(", "));

    let mentioned = |v: &&Volume| {
        let on = Target::Volume(v.mounts[0].clone());
        !m.findings.iter().any(|i| i.target == on)
    };
    let calm: Vec<&str> = m
        .real_volumes()
        .filter(mentioned)
        .filter(|v| v.growth.is_some())
        .map(|v| v.mounts[0].as_str())
        .collect();
    let measuring = m.real_volumes().any(|v| v.growth.is_none());
    if !calm.is_empty() {
        let text = format!("nothing to worry about on {}", calm.join("  "));
        add(Some(true), "space", text);
    } else if measuring {
        add(None, "space", "growth is known after a minute".into());
    }

    if not_responding.is_empty() && !app.filesystems.is_empty() {
        let text = match app.filesystems.len() {
            1 => "the only one answers".into(),
            n => format!("all {n} answer"),
        };
        add(Some(true), "mounts", text);
    }

    let vols = &app.volumes;
    for note in vols.zfs_note.iter().chain(&vols.lvm_note) {
        add(None, "not read", note.clone());
    }
    let mut absent = Vec::new();
    for (there, what) in [
        (!vols.mdraid.is_empty(), "software RAID"),
        (!vols.lvm.is_empty() || vols.lvm_note.is_some(), "LVM"),
        (!vols.zfs.is_empty() || vols.zfs_note.is_some(), "ZFS"),
    ] {
        if !there && cfg!(target_os = "linux") {
            absent.push(what);
        }
    }
    add(
        None,
        "not here",
        if absent.is_empty() {
            String::new()
        } else {
            format!(
                "no {} on this machine",
                words::list(&absent).replace(" and ", " or ")
            )
        },
    );
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::app::ViewMode;
    use crate::collect::growth::Growth;
    use crate::collect::io::{DeviceHistory, WaitSample};
    use crate::collect::smart::{tests::attr, SmartTick};
    use crate::collect::topology::Layer;
    use crate::collect::DeviceTick;
    use crate::tabs::TabId;

    /// The staged NAS: /srv on a mirror of sda and sdb, / on an NVMe.
    pub(crate) fn nas() -> App {
        let mut app = App::new_for_test(TabId::Overview, ViewMode::Full);
        app.host.hostname = "nas".into();
        app.hot_files.wait();
        app.hot_files.state.lock().unwrap().activity.clear();
        app.processes.programs.clear();
        app.not_responding.clear();
        app.volumes = VolumeTick::default();
        app.smart = crate::collect::SmartCollector::new();
        app.io = crate::collect::IoCollector::new();
        app.growth = crate::collect::GrowthTracker::new();
        let dev = |name: &str, kind| DeviceTick {
            name: name.into(),
            kind,
            model: format!("Model {name}"),
            size_bytes: 8_000_000_000_000,
            smart_ok: Some(true),
            ..Default::default()
        };
        app.devices = vec![
            dev("sda", DeviceKind::Hdd),
            dev("sdb", DeviceKind::Hdd),
            dev("nvme0n1", DeviceKind::Nvme),
        ];
        let fs = |mount: &str, device: &str, used: u64| crate::collect::FsTick {
            mount: mount.into(),
            device: device.into(),
            fs_type: "ext4".into(),
            size_bytes: 1000,
            used_bytes: used,
            avail_bytes: 1000 - used,
            is_system: false,
            ignored: false,
        };
        app.filesystems = vec![fs("/srv", "/dev/md0", 500), fs("/", "/dev/nvme0n1p2", 400)];
        let disk = |n: &str| Node {
            name: n.into(),
            layer: Layer::Disk,
            under: vec![],
        };
        app.topology = [
            (
                "/srv".to_string(),
                Node {
                    name: "md0".into(),
                    layer: Layer::Md("raid1".into()),
                    under: vec![disk("sda"), disk("sdb")],
                },
            ),
            ("/".to_string(), disk("nvme0n1")),
        ]
        .into();
        app
    }

    fn titles(app: &App) -> Vec<String> {
        let m = Model::build(app);
        m.findings.into_iter().map(|i| i.title).collect()
    }

    #[test]
    fn a_healthy_machine_has_no_findings() {
        let app = nas();
        assert_eq!(titles(&app), Vec::<String>::new());
        let v = Model::build(&app).verdict(None);
        assert_eq!(v.parts[0].0, "all good");
        assert!(
            v.parts[0].1.starts_with("3 drives healthy"),
            "{:?}",
            v.parts
        );
    }

    #[test]
    fn a_drive_nobody_could_read_is_not_called_healthy() {
        let mut app = nas();
        app.devices[0].smart_ok = None;
        let v = Model::build(&app).verdict(None);
        assert_eq!(v.parts[0].0, "no problems found");
        assert!(v.parts[0].1.contains("Health of sda"), "{:?}", v.parts);
        assert_eq!(v.tone, crate::model::Tone::Dim);
    }

    #[test]
    fn bad_sectors_are_reported_on_a_drive_that_passes() {
        let mut app = nas();
        app.smart.by_device.insert(
            "sdb".into(),
            SmartTick {
                passed: Some(true),
                ata_attrs: vec![
                    attr(5, "Reallocated_Sector_Ct", "128"),
                    attr(197, "Current_Pending_Sector", "24"),
                ],
                ..Default::default()
            },
        );
        let m = Model::build(&app);
        let i = &m.findings[0];
        assert_eq!(
            (i.sev, i.title.as_str()),
            (Severity::Crit, "sdb has bad sectors")
        );
        assert!(i.note.contains("still calls itself healthy"), "{}", i.note);
        assert!(
            i.note.contains("/srv has a second copy on sda"),
            "{}",
            i.note
        );
        assert_eq!(i.target, Target::Drive("sdb".into()));
        assert_eq!(m.worst_first()[0].name, "sdb");

        // With sda gone from the array there is no second copy to promise.
        app.volumes.mdraid = crate::collect::volumes::parse_mdstat(
            "Personalities : [raid1]\nmd0 : active raid1 sdb1[1]\n      \
             7813767168 blocks super 1.2 [2/1] [_U]\n\nunused devices: <none>\n",
        );
        let m = Model::build(&app);
        let i = m.findings.iter().find(|i| i.title.contains("bad sectors"));
        assert!(!i.unwrap().note.contains("second copy"), "{i:?}");
        assert!(
            m.findings[0].title.starts_with("md0 is running without"),
            "{:?}",
            m.findings[0].title
        );
    }

    #[test]
    fn past_damage_is_a_warning() {
        let mut app = nas();
        let tick = SmartTick {
            ata_attrs: vec![attr(5, "Reallocated_Sector_Ct", "8")],
            ..Default::default()
        };
        app.smart.by_device.insert("sda".into(), tick);
        let m = Model::build(&app);
        assert_eq!(m.findings[0].sev, Severity::Warn);
        assert_eq!(m.findings[0].title, "sda has replaced bad sectors");
    }

    fn volume(used: u64, days_left: Option<f64>) -> Volume {
        Volume {
            label: "/srv".into(),
            mounts: vec!["/srv".into()],
            fs_type: "ext4".into(),
            size: 1_000_000_000_000,
            used: used * 10_000_000_000,
            free: (100 - used) * 10_000_000_000,
            growth: days_left.map(|d| Growth {
                bytes_per_day: 1e12 / d.max(0.01),
                days_until_full: Some(d),
            }),
            days_left,
            outlook: String::new(),
            stack: None,
            ignored: false,
        }
    }

    #[test]
    fn a_volume_is_raised_when_full_or_nearly_out_of_time() {
        let m = Model::default();
        let at = |used, left| filling(&volume(used, left), &m);
        assert!(at(79, None).is_none());
        assert_eq!(at(85, None).unwrap().sev, Severity::Warn);
        assert_eq!(at(96, None).unwrap().sev, Severity::Crit);
        // A big copy onto a mostly empty disk isn't news.
        assert!(at(10, Some(0.2)).is_none());
        assert!(at(60, Some(5.0)).is_none());
        let i = at(60, Some(0.375)).expect("full tonight");
        assert_eq!(i.head, "/srv full in about 9h");
        assert_eq!(i.title, "/srv is filling up");
    }

    #[test]
    fn ignored_mounts_raise_no_capacity_alerts() {
        let mut app = nas();
        app.filesystems[0].used_bytes = 1000;
        app.filesystems[0].ignored = true;
        assert!(titles(&app).is_empty());
        app.filesystems[1].used_bytes = 960;
        assert_eq!(titles(&app), ["/ is 96% full"]);
    }

    fn writes(ms: f64) -> DeviceHistory {
        let mut h = DeviceHistory::default();
        for _ in 0..100 {
            h.write_bps.push_back(20e6);
            h.read_bps.push_back(0.0);
            h.util.push_back(if ms > 20.0 { 0.97 } else { 0.3 });
            h.wait.push_back(WaitSample {
                read: None,
                write: Some((ms, 40.0)),
            });
        }
        h
    }

    #[test]
    fn the_slow_half_of_a_mirror_is_named() {
        let mut app = nas();
        app.io.history.insert("sda".into(), writes(6.0));
        app.io.history.insert("sdb".into(), writes(45.0));
        assert_eq!(titles(&app), ["sdb is holding /srv back"]);
        // Two equally slow halves are just slow drives, and 45 ms is within
        // reason for a hard disk.
        app.io.history.insert("sda".into(), writes(45.0));
        assert!(titles(&app).is_empty());
    }

    #[test]
    fn what_counts_as_slow_depends_on_the_drive() {
        let mut app = nas();
        app.io.history.insert("nvme0n1".into(), writes(45.0));
        assert_eq!(titles(&app), ["nvme0n1 is slow to answer"]);
        app.io.history.insert("nvme0n1".into(), writes(6.0));
        assert!(titles(&app).is_empty());
    }

    #[test]
    fn a_mirrors_second_copy_is_counted_once_and_named() {
        let mut app = nas();
        for d in ["sda", "sdb", "md0"] {
            app.io.history.insert(d.into(), writes(6.0));
        }
        let (bps, of) = Model::build(&app).copies.expect("copies");
        assert!((bps - 20e6).abs() < 1.0, "{bps}");
        assert_eq!(of, "/srv");
    }

    #[test]
    fn one_filesystem_mounted_twice_is_one_volume() {
        let mut app = nas();
        let mut home = app.filesystems[1].clone();
        home.mount = "/home".into();
        app.filesystems.push(home);
        let m = Model::build(&app);
        let labels: Vec<&str> = m.volumes.iter().map(|v| v.label.as_str()).collect();
        assert_eq!(labels, ["/srv", "/ and /home"]);
    }

    #[test]
    fn a_pool_adds_its_datasets_up() {
        let mut app = nas();
        app.filesystems.clear();
        for (mount, used) in [("/tank", 100), ("/tank/home", 300)] {
            app.filesystems.push(crate::collect::FsTick {
                mount: mount.into(),
                device: format!("tank{}", mount.trim_start_matches("/tank")),
                fs_type: "zfs".into(),
                size_bytes: used + 600,
                used_bytes: used,
                avail_bytes: 600,
                is_system: false,
                ignored: false,
            });
        }
        let m = Model::build(&app);
        assert_eq!(m.volumes.len(), 1);
        let v = &m.volumes[0];
        assert_eq!((v.used, v.free, v.size), (400, 600, 1000));
    }

    #[test]
    fn an_array_missing_a_drive_is_critical() {
        let md = |status: &str| VolumeTick {
            mdraid: crate::collect::volumes::parse_mdstat(&format!(
                "Personalities : [raid1]\nmd0 : active raid1 sdb1[1] sda1[0]\n      \
                 7813767168 blocks super 1.2 {status}\n\nunused devices: <none>\n"
            )),
            ..Default::default()
        };
        assert!(arrays_degraded(&md("[2/2] [UU]")).is_empty());
        let i = &arrays_degraded(&md("[2/1] [U_]"))[0];
        assert_eq!(i.sev, Severity::Crit);
        assert!(
            i.note.starts_with("1 of 2 drives present (raid1)"),
            "{}",
            i.note
        );

        use crate::collect::zfs::fixtures::{pools, DEGRADED, RAIDZ1};
        let zfs = |text| VolumeTick {
            zfs: pools(text),
            ..Default::default()
        };
        assert!(arrays_degraded(&zfs(RAIDZ1)).is_empty());
        let found = arrays_degraded(&zfs(DEGRADED));
        assert!(found[0].note.contains("DEGRADED"), "{:?}", found[0].note);
    }

    #[test]
    fn a_mount_that_does_not_answer_is_named() {
        let i = mounts_not_responding(&[PathBuf::from("/mnt/NTFS1")]).expect("a finding");
        assert_eq!(i.sev, Severity::Warn);
        assert_eq!(i.title, "/mnt/NTFS1 isn't answering");
        assert!(mounts_not_responding(&[]).is_none());
    }

    #[test]
    fn a_healthy_lvm_setup_raises_nothing() {
        let vgs = crate::collect::lvm::fixtures::vgs();
        assert!(lvm_unhealthy(&vgs).is_none());
        // The snapshot at 83% is worth a warning, the pool at 61% isn't.
        let i = lvm_space_running_out(&vgs).expect("snapshot warning");
        assert_eq!(i.sev, Severity::Warn);
        assert!(i.body.iter().any(|l| l.contains("snapshot data/home_snap")));
        assert!(!i.body.iter().any(|l| l.contains("thin pool data/")));
    }

    #[test]
    fn a_degraded_vg_is_critical() {
        let vgs = crate::collect::lvm::fixtures::degraded();
        let i = lvm_unhealthy(&vgs).expect("unhealthy");
        assert_eq!(i.sev, Severity::Crit);
        let body = i.body.join("\n");
        assert!(body.contains("VG data: 1 PV missing"), "{body}");
        assert!(body.contains("data/mirror: partial"), "{body}");
        assert!(
            body.contains("data/old_snap: snapshot overflowed"),
            "{body}"
        );

        let i = lvm_space_running_out(&vgs).expect("pool nearly full");
        assert_eq!(i.sev, Severity::Crit, "96% data");
        assert!(
            !i.body.iter().any(|l| l.contains("old_snap")),
            "reported once"
        );
    }

    #[test]
    fn refresh_needed_is_a_warning() {
        let mut vgs = crate::collect::lvm::fixtures::vgs();
        vgs[0].lvs[2].health = "refresh needed".into();
        let i = lvm_unhealthy(&vgs).expect("unhealthy");
        assert_eq!(i.sev, Severity::Warn);
    }
}
