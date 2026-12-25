//! What the screens show, worked out once from what the collectors read.
//!
//! Every view draws from this, so a drive's health, a volume's outlook or a
//! usual wait can't differ between two of them. Collectors know about the
//! machine, this knows what it means, and the tabs only lay it out.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::time::Instant;

use crate::app::App;
use crate::collect::growth::Growth;
use crate::collect::history::{self, History};
use crate::collect::hot_files::ActivityKind;
use crate::collect::smart::{AtaAttr, DriveHealth, SmartCollector, SmartTick};
use crate::collect::topology::{Layer, Node};
use crate::collect::{DeviceKind, DeviceTick, FsTick, Wait};
use crate::insights::{Insight, Severity, Target};
use crate::ui::words;

/// How good or bad something is. Views turn it into a colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Good,
    Plain,
    Dim,
    Warn,
    Bad,
}

#[derive(Debug, Clone)]
pub struct Drive {
    pub name: String,
    /// "8 TB hard disk".
    pub what: String,
    pub model: String,
    pub kind: DeviceKind,
    pub serial: Option<String>,
    pub firmware: Option<String>,
    /// Labels of the volumes on it.
    pub mounts: Vec<String>,
    /// "/srv, mirror", for a table.
    pub holds: String,
    /// "half of the /srv mirror", for a sentence.
    pub holds_long: String,
    pub smart: Option<SmartTick>,
    pub read: f64,
    pub write: f64,
    pub busy: Option<f64>,
    pub wait: Option<Wait>,
    /// No reads or writes for two minutes.
    pub idle: bool,
    pub health: DriveHealth,
    /// "good, 11% worn", "bad sectors: 24", "can't be read over USB".
    pub state: String,
    pub tone: Tone,
    /// The one fact that says how old it is: "4.2 years on", "11% worn".
    pub age: String,
    /// How its bad-sector counts have moved since diskwatch first saw it.
    pub change: Option<String>,
}

impl Drive {
    pub fn temp(&self) -> Option<i16> {
        self.smart.as_ref()?.temperature_c
    }

    /// "bad sectors", "good", "no reading".
    pub fn verdict(&self) -> &'static str {
        match self.health {
            DriveHealth::Failing => "failing",
            DriveHealth::BadSectors => "bad sectors",
            DriveHealth::Watch => "watch",
            DriveHealth::Good => "good",
            DriveHealth::Unknown => "no reading",
        }
    }

    fn rank(&self) -> u8 {
        match self.health {
            DriveHealth::Failing => 0,
            DriveHealth::BadSectors => 1,
            DriveHealth::Watch => 2,
            DriveHealth::Good => 3,
            DriveHealth::Unknown => 4,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Volume {
    /// "/", or "/ and /home" where one filesystem is mounted twice.
    pub label: String,
    pub mounts: Vec<String>,
    pub fs_type: String,
    pub size: u64,
    pub used: u64,
    pub free: u64,
    pub growth: Option<Growth>,
    /// Days until it is full at the present rate, when that is under a month
    /// away. Any further is a guess dressed up as a date.
    pub days_left: Option<f64>,
    /// "full in 9h", "not growing", "measuring".
    pub outlook: String,
    pub stack: Option<Node>,
    /// Never raises an alert: an image, or listed in the config.
    pub ignored: bool,
}

impl Volume {
    pub fn full(&self) -> f64 {
        self.used as f64 / self.size.max(1) as f64
    }

    pub fn tone(&self) -> Tone {
        match self.full() {
            _ if self.ignored => Tone::Dim,
            f if f >= 0.95 => Tone::Bad,
            f if f >= 0.80 => Tone::Warn,
            _ => Tone::Plain,
        }
    }

    pub fn disks(&self) -> Vec<&str> {
        self.stack.as_ref().map(Node::disks).unwrap_or_default()
    }

    /// Whether `path` is on this volume.
    fn holds(&self, path: &std::path::Path) -> bool {
        self.mounts.iter().any(|m| path.starts_with(m))
    }
}

#[derive(Debug, Clone)]
pub struct File {
    pub path: PathBuf,
    /// Index into [`Model::programs`].
    pub program: Option<usize>,
    pub pid: Option<u32>,
    /// Changes a second.
    pub rate: f64,
    pub total: u64,
    pub last_seen: Instant,
    pub kind: ActivityKind,
    /// Changes a second, one entry a refresh, newest last.
    pub history: VecDeque<f64>,
    /// Entries `history` ever had.
    pub pushed: u64,
    /// On a tmpfs: writing it never reaches a drive.
    pub memory: bool,
}

#[derive(Debug, Clone)]
pub struct Program {
    pub name: String,
    /// Bytes written a second, measured by the system.
    pub bps: f64,
    pub last_minute: f64,
    pub history: VecDeque<f64>,
    /// Where most of its changes are, as far as the watched files show.
    pub dir: Option<String>,
    /// Indexes into [`Model::files`], busiest first.
    pub files: Vec<usize>,
}

/// One line of "checked and fine". `ok` is `None` for something this
/// machine doesn't have or that couldn't be read.
#[derive(Debug, Clone)]
pub struct Check {
    pub ok: Option<bool>,
    pub what: &'static str,
    pub text: String,
}

#[derive(Debug, Clone, Default)]
pub struct Model {
    /// Busiest first.
    pub drives: Vec<Drive>,
    /// Next to fill first, ignored ones last.
    pub volumes: Vec<Volume>,
    /// Most bytes first.
    pub programs: Vec<Program>,
    /// Busiest first.
    pub files: Vec<File>,
    pub findings: Vec<Insight>,
    pub checks: Vec<Check>,
    /// Bytes read and written a second, all physical drives.
    pub total: (f64, f64),
    /// How much of the writing is further copies of the same data, and of
    /// which volume.
    pub copies: Option<(f64, String)>,
    /// When this was put together: what "12s ago" counts from, so a paused
    /// screen stays still.
    pub at: Option<Instant>,
    /// Once-a-second program readings so far, for lining their graphs up.
    pub minute: u64,
    /// Processes that belong to someone else and can't be measured.
    pub hidden: usize,
}

/// Files looked at for programs and the Files tab. The rest change too
/// rarely to be on any screen.
const FILES: usize = 300;

impl Model {
    pub fn build(app: &App) -> Self {
        let volumes = volumes(app);
        let drives = drives(app, &volumes);
        let (programs, files) = programs(app, &volumes);
        let mut m = Model {
            copies: copies(app, &volumes),
            total: app.io.agg.now(),
            at: Some(Instant::now()),
            minute: app.processes.readings,
            hidden: app.processes.coverage().hidden,
            drives,
            volumes,
            programs,
            files,
            ..Default::default()
        };
        m.findings = crate::insights::evaluate(&m, app, &app.not_responding);
        m.checks = crate::insights::checks(&m, app, &app.not_responding);
        m
    }

    pub fn drive(&self, name: &str) -> Option<&Drive> {
        self.drives.iter().find(|d| d.name == name)
    }

    /// Drives with the ones in trouble first.
    pub fn worst_first(&self) -> Vec<&Drive> {
        let mut v: Vec<&Drive> = self.drives.iter().collect();
        v.sort_by_key(|d| d.rank());
        v
    }

    /// Volumes that count: no images, nothing the config ignores.
    pub fn real_volumes(&self) -> impl Iterator<Item = &Volume> {
        self.volumes.iter().filter(|v| !v.ignored)
    }

    /// Programs with a file open on `v` that has changed lately.
    pub fn writing_to(&self, v: &Volume) -> Vec<&Program> {
        let on = |p: &&Program| {
            p.files
                .iter()
                .any(|f| !self.files[*f].memory && self.volume_of(&self.files[*f].path) == Some(v))
        };
        self.programs.iter().filter(on).collect()
    }

    /// The volume a path is on: the one with the deepest mount above it.
    pub fn volume_of(&self, path: &std::path::Path) -> Option<&Volume> {
        volume_of(&self.volumes, path)
    }

    /// The one-line answer for the top of the screen. Findings about the tab
    /// being looked at come first.
    pub fn verdict(&self, tab: Option<crate::tabs::TabId>) -> Verdict {
        let mut order: Vec<&Insight> = self.findings.iter().collect();
        if let Some(tab) = tab.filter(|t| {
            use crate::tabs::TabId::*;
            matches!(t, Volumes | Io)
        }) {
            order.sort_by_key(|i| i.target.tab() != tab);
        }
        if let Some(first) = order.first() {
            return Verdict {
                tone: first.sev.tone(),
                parts: order
                    .iter()
                    .map(|i| (i.head.clone(), i.detail.clone()))
                    .collect(),
            };
        }
        let read = self.drives.iter().filter(|d| d.health.is_good()).count();
        let unread: Vec<&Drive> = self
            .drives
            .iter()
            .filter(|d| d.health == DriveHealth::Unknown)
            .collect();
        let (r, w) = self.total;
        let disks = if self.drives.len() == 1 {
            "disk"
        } else {
            "disks"
        };
        let activity = if r.max(w) < 1e6 {
            format!("{disks} quiet")
        } else if w >= r {
            format!("writing {}", words::rate(w))
        } else {
            format!("reading {}", words::rate(r))
        };
        let healthy = match read {
            0 => String::new(),
            n => format!("{} healthy, ", words::plural(n, "drive")),
        };
        // A drive whose health nobody could read isn't a healthy one. One
        // behind a USB bridge never can be, so it doesn't spoil the line.
        let blocked: Vec<&&Drive> = unread
            .iter()
            .filter(|d| d.kind != DeviceKind::UsbMassStorage)
            .collect();
        if let Some(d) = blocked.first() {
            let names: Vec<&str> = blocked.iter().map(|d| d.name.as_str()).collect();
            return Verdict {
                tone: Tone::Dim,
                parts: vec![(
                    "no problems found".into(),
                    format!(
                        "{healthy}nothing filling up, {activity}.  Health of {}: {}",
                        words::list(&names),
                        d.state
                    ),
                )],
            };
        }
        Verdict {
            tone: Tone::Good,
            parts: vec![(
                "all good".into(),
                format!("{healthy}nothing filling up, {activity}"),
            )],
        }
    }
}

pub struct Verdict {
    pub tone: Tone,
    /// (what is wrong, the numbers), worst first.
    pub parts: Vec<(String, String)>,
}

fn volume_of<'a>(volumes: &'a [Volume], path: &std::path::Path) -> Option<&'a Volume> {
    let depth = |v: &&Volume| {
        let on = v.mounts.iter().filter(|m| path.starts_with(m));
        on.map(|m| m.len()).max()
    };
    volumes
        .iter()
        .filter(|v| v.holds(path))
        .max_by_key(|v| depth(v))
}

impl PartialEq for Volume {
    fn eq(&self, other: &Self) -> bool {
        self.mounts == other.mounts
    }
}

// ── volumes ────────────────────────────────────────────────────────────────

/// What makes two mounts one filesystem. btrfs subvolumes and bind mounts
/// share a device; the datasets of a pool and the volumes of an APFS
/// container share their free space.
fn same_filesystem(f: &FsTick, node: Option<&Node>) -> String {
    match (f.fs_type.as_str(), node) {
        ("zfs", _) => format!("zfs {}", f.device.split('/').next().unwrap_or("")),
        (_, Some(n)) if n.layer == Layer::Container => format!("apfs {}", n.name),
        ("tmpfs" | "overlay", _) => f.mount.clone(),
        _ => format!("{} {}", f.device, f.size_bytes),
    }
}

fn volumes(app: &App) -> Vec<Volume> {
    let mut groups: Vec<(String, Vec<&FsTick>)> = Vec::new();
    for f in app.filesystems.iter().filter(|f| f.size_bytes > 0) {
        let key = same_filesystem(f, app.topology.get(&f.mount));
        match groups.iter_mut().find(|(k, _)| *k == key) {
            Some((_, g)) => g.push(f),
            None => groups.push((key, vec![f])),
        }
    }
    let mut out: Vec<Volume> = groups.into_iter().map(|(_, g)| volume(app, g)).collect();
    out.sort_by(|a, b| {
        a.ignored
            .cmp(&b.ignored)
            .then_with(|| {
                let key = |v: &Volume| v.days_left.unwrap_or(f64::MAX);
                key(a).total_cmp(&key(b))
            })
            .then_with(|| b.full().total_cmp(&a.full()))
            .then_with(|| a.label.cmp(&b.label))
    });
    out
}

fn volume(app: &App, mut g: Vec<&FsTick>) -> Volume {
    g.sort_by(|a, b| (a.mount.len(), &a.mount).cmp(&(b.mount.len(), &b.mount)));
    let first = g[0];
    let mut mounts: Vec<String> = Vec::new();
    for f in &g {
        // macOS mounts its own helpers beside "/", all on one container.
        let helper = f.mount.starts_with("/System/Volumes/") && first.mount == "/";
        if !helper && !mounts.contains(&f.mount) {
            mounts.push(f.mount.clone());
        }
    }
    let label = match mounts.as_slice() {
        [one] => one.clone(),
        [a, b] => format!("{a} and {b}"),
        [a, rest @ ..] => format!("{a}  and {} more", rest.len()),
        [] => first.mount.clone(),
    };
    let free = g.iter().map(|f| f.avail_bytes).max().unwrap_or(0);
    // Each dataset reports its own use plus the pool's free space, so the
    // pool holds their sum. Everything else reports the whole filesystem.
    let used = if first.fs_type == "zfs" {
        g.iter().map(|f| f.used_bytes).sum()
    } else {
        g.iter().map(|f| f.used_bytes).max().unwrap_or(0)
    };
    let size = if first.fs_type == "zfs" {
        used + free
    } else {
        first.size_bytes
    };
    let ignored = g.iter().all(|f| f.ignored);
    let growth = app.growth.growth(&first.mount, used, size);
    let days_left = growth
        .and_then(|g| g.days_until_full)
        .filter(|d| *d < 30.0 && !ignored);
    let outlook = match (growth, days_left) {
        (_, Some(d)) => format!("full in {}", words::left(d)),
        (None, _) if ignored => String::new(),
        (None, _) => "measuring".into(),
        (Some(g), _) if g.bytes_per_day < -86_400.0 * 1024.0 => "emptying".into(),
        (Some(g), _) if g.days_until_full.is_some() => "growing slowly".into(),
        _ => "not growing".into(),
    };
    Volume {
        label,
        mounts,
        fs_type: first.fs_type.clone(),
        size,
        used,
        free,
        growth,
        days_left,
        outlook,
        stack: app.topology.get(&first.mount).cloned(),
        ignored,
    }
}

/// Every write to an n-way md mirror reaches n drives. The total counts
/// them all, because the drives do the work, and this says how many were
/// copies.
fn copies(app: &App, volumes: &[Volume]) -> Option<(f64, String)> {
    let mut seen: Vec<&str> = Vec::new();
    let mut extra = 0.0;
    let mut of: Vec<&str> = Vec::new();
    for v in volumes {
        let Some(node) = &v.stack else { continue };
        for (_, _, n) in node.flat() {
            if !n.is_mirror() || seen.contains(&n.name.as_str()) {
                continue;
            }
            seen.push(&n.name);
            let Some(h) = app.io.history.get(&n.name) else {
                continue;
            };
            let write = h.now().1 * (n.under.len() - 1) as f64;
            if write > 0.0 {
                extra += write;
                of.push(&v.mounts[0]);
            }
        }
    }
    (extra >= 0.05e6).then(|| (extra, words::list(&of)))
}

// ── drives ─────────────────────────────────────────────────────────────────

fn what(d: &DeviceTick) -> String {
    let kind = match d.kind {
        DeviceKind::Nvme => "NVMe",
        DeviceKind::Ssd => "SSD",
        DeviceKind::Hdd => "hard disk",
        DeviceKind::UsbMassStorage => "USB",
        DeviceKind::Unknown => "drive",
    };
    if d.size_bytes == 0 {
        kind.to_string()
    } else {
        format!("{} {kind}", words::nominal(d.size_bytes))
    }
}

/// Why a drive's health isn't known, in words that say what to do about it.
fn unread(d: &DeviceTick, smart: &SmartCollector) -> &'static str {
    let tick = smart.by_device.get(&d.name);
    if tick.is_some_and(|t| t.standby) {
        "asleep, not woken"
    } else if d.kind == DeviceKind::UsbMassStorage {
        "can't be read over USB"
    } else if smart.needs_root(&d.name) {
        "needs sudo"
    } else if !smart.smartctl_available() {
        "needs smartctl"
    } else {
        "no reading"
    }
}

/// (words, tone) for the HEALTH column.
fn state(d: &DeviceTick, health: DriveHealth, smart: &SmartCollector) -> (String, Tone) {
    let tick = smart.by_device.get(&d.name);
    let worst = |which: fn(&AtaAttr) -> bool| {
        let attrs = tick.map(|t| t.ata_attrs.as_slice()).unwrap_or_default();
        attrs.iter().filter(|a| which(a)).map(AtaAttr::count).max()
    };
    match health {
        DriveHealth::Failing => ("says it is failing".into(), Tone::Bad),
        DriveHealth::BadSectors => {
            let n = worst(AtaAttr::is_unreadable).unwrap_or(0);
            (format!("bad sectors: {n}"), Tone::Bad)
        }
        DriveHealth::Watch => {
            let n = worst(|a| a.id == 5).unwrap_or(0);
            let text = if n > 0 {
                format!("{n} sectors replaced")
            } else {
                "some reads failed".into()
            };
            (text, Tone::Warn)
        }
        DriveHealth::Good => {
            let worn = tick.and_then(|t| t.percentage_used);
            let tone = if worn.is_some_and(|w| w >= 80) {
                Tone::Warn
            } else {
                Tone::Good
            };
            (
                worn.map_or("good".into(), |w| format!("good, {w}% worn")),
                tone,
            )
        }
        DriveHealth::Unknown => (unread(d, smart).into(), Tone::Dim),
    }
}

/// What the drive's counters have done since diskwatch first wrote them
/// down. `None` for a drive that has none.
fn change(d: &DeviceTick, tick: Option<&SmartTick>, history: &History) -> Option<String> {
    let tick = tick.filter(|t| !t.ata_attrs.is_empty())?;
    if !history.is_on() {
        return Some("Recording is off, so changes over time aren't known.".into());
    }
    let first = history.first_counts(d)?;
    let days = history::now().saturating_sub(first.at) as f64 / 86_400.0;
    if days < 1.0 {
        return Some(
            "Recording starts today. From tomorrow this line says how fast the counts rise.".into(),
        );
    }
    let since = words::day(first.at);
    let mut grown = Vec::new();
    for (id, before) in &first.counts {
        let Some(a) = tick.ata_attrs.iter().find(|a| a.id == *id) else {
            continue;
        };
        let what = match id {
            197 => "can't be read",
            5 => "replaced",
            187 => "failed reads",
            199 => "cable errors",
            _ => continue,
        };
        let n = a.count();
        if n > *before {
            grown.push(format!("{} {what}", words::thousands(n - before)));
        }
    }
    Some(if grown.is_empty() {
        format!("Nothing has risen since {since}.")
    } else {
        format!("Up since {since}: {}.", words::list(&grown))
    })
}

fn drives(app: &App, volumes: &[Volume]) -> Vec<Drive> {
    let mut out: Vec<(f64, f64, Drive)> = app
        .devices
        .iter()
        .map(|d| {
            let h = app.io.history.get(&d.name);
            let (busy_avg, bps_avg) = h.map_or((0.0, 0.0), |h| h.load());
            // In whole percent, so two quiet drives don't keep swapping.
            ((busy_avg * 100.0).round(), bps_avg, drive(app, volumes, d))
        })
        .collect();
    out.sort_by(|a, b| {
        b.0.total_cmp(&a.0)
            .then_with(|| (b.1 / 1e5).round().total_cmp(&(a.1 / 1e5).round()))
            .then_with(|| a.2.idle.cmp(&b.2.idle))
            .then_with(|| a.2.name.cmp(&b.2.name))
    });
    out.into_iter().map(|(_, _, d)| d).collect()
}

fn drive(app: &App, volumes: &[Volume], d: &DeviceTick) -> Drive {
    let smart = app.smart.by_device.get(&d.name);
    let health = app.smart.health(d);
    let (state, tone) = state(d, health, &app.smart);
    let h = app.io.history.get(&d.name);
    let (read, write) = h.map_or((0.0, 0.0), |h| h.now());

    let mut mounts = Vec::new();
    let mut mirrors = Vec::new();
    let mut parts = Vec::new();
    for v in volumes.iter().filter(|v| v.disks().contains(&&*d.name)) {
        let label = &v.mounts[0];
        mounts.push(label.clone());
        match v.stack.as_ref().and_then(|n| n.mirror_of(&d.name)) {
            Some(m) => {
                mirrors.push(label.clone());
                parts.push(match m.under.len() {
                    2 => format!("half of the {label} mirror"),
                    n => format!("one of {n} copies of {label}"),
                });
            }
            None if v.disks().len() > 1 => parts.push(format!(
                "part of {label}, with {} others",
                v.disks().len() - 1
            )),
            None => parts.extend(v.mounts.iter().cloned()),
        }
    }
    let holds = if mounts.is_empty() {
        "nothing mounted".to_string()
    } else if mirrors.len() == mounts.len() {
        format!("{}, mirror", mounts.join(", "))
    } else {
        mounts.join(", ")
    };
    let age = match smart {
        Some(t) if t.percentage_used.is_some() => {
            format!("{}% worn", t.percentage_used.unwrap_or(0))
        }
        Some(t) if t.power_on_hours.is_some() => words::age(t.power_on_hours.unwrap_or(0)),
        _ if health == DriveHealth::Unknown => match unread(d, &app.smart) {
            "can't be read over USB" => "the USB bridge hides it".into(),
            why => why.into(),
        },
        _ => String::new(),
    };
    Drive {
        name: d.name.clone(),
        what: what(d),
        model: d.model.clone(),
        kind: d.kind,
        serial: d.serial.clone(),
        firmware: d.firmware.clone(),
        holds_long: if parts.is_empty() {
            holds.clone()
        } else {
            words::list(&parts)
        },
        mounts,
        holds,
        change: change(d, smart, &app.history),
        smart: smart.cloned(),
        read,
        write,
        busy: h.and_then(|h| h.busy()),
        wait: h.and_then(|h| h.wait()),
        idle: h.is_none_or(|h| h.recent_bytes() < 1.0),
        health,
        state,
        tone,
        age,
    }
}

// ── programs ───────────────────────────────────────────────────────────────

fn programs(app: &App, volumes: &[Volume]) -> (Vec<Program>, Vec<File>) {
    let mut programs: Vec<Program> = app
        .processes
        .programs
        .iter()
        .map(|(name, p)| Program {
            name: name.clone(),
            bps: p.now(),
            last_minute: p.last_minute(),
            history: p.write_bps.clone(),
            dir: None,
            files: Vec::new(),
        })
        .collect();
    let mut files: Vec<File> = Vec::new();
    let mut names: Vec<Option<String>> = Vec::new();
    for a in app.hot_files.top(FILES) {
        let owner = app.processes.likely_owner(&a.path);
        names.push(owner.map(|o| o.name.clone()));
        files.push(File {
            pid: owner.map(|o| o.pid),
            memory: crate::collect::mounts::in_memory(&app.memory_map, &a.path),
            path: a.path,
            program: None,
            rate: a.events_per_sec,
            total: a.total_events,
            last_seen: a.last_seen,
            kind: a.last_kind,
            history: a.history,
            pushed: a.pushed,
        });
    }
    // A program that holds a changing file but hasn't written a byte: it
    // may be a delete, or bytes still on their way.
    for name in names.iter().flatten() {
        if !programs.iter().any(|p| p.name == *name) {
            programs.push(Program {
                name: name.clone(),
                bps: 0.0,
                last_minute: 0.0,
                history: VecDeque::new(),
                dir: None,
                files: Vec::new(),
            });
        }
    }
    // By the minute rather than the moment, so rows hold still.
    programs.sort_by(|a, b| {
        b.last_minute
            .total_cmp(&a.last_minute)
            .then_with(|| a.name.cmp(&b.name))
    });
    let index: HashMap<String, usize> = programs
        .iter()
        .enumerate()
        .map(|(i, p)| (p.name.clone(), i))
        .collect();
    for (i, name) in names.iter().enumerate() {
        let Some(p) = name.as_ref().and_then(|n| index.get(n)) else {
            continue;
        };
        files[i].program = Some(*p);
        programs[*p].files.push(i);
    }
    for p in &mut programs {
        p.dir = busiest_dir(&p.files, &files, volumes);
    }
    (programs, files)
}

/// The directory most of a program's changes are under, one step below the
/// volume or home directory it is on.
fn busiest_dir(mine: &[usize], files: &[File], volumes: &[Volume]) -> Option<String> {
    let mut dirs: Vec<(String, f64)> = Vec::new();
    for f in mine.iter().map(|i| &files[*i]) {
        let dir = short_dir(&f.path, volumes);
        match dirs.iter_mut().find(|(d, _)| *d == dir) {
            Some((_, n)) => *n += f.rate,
            None => dirs.push((dir, f.rate)),
        }
    }
    dirs.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    dirs.into_iter().next().map(|(d, _)| d)
}

fn short_dir(path: &std::path::Path, volumes: &[Volume]) -> String {
    let parent = path.parent().unwrap_or(path);
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let base = home
        .filter(|h| h.components().count() > 1 && parent.starts_with(h))
        .or_else(|| {
            let v = volume_of(volumes, path)?;
            let on = v.mounts.iter().filter(|m| path.starts_with(m));
            Some(PathBuf::from(on.max_by_key(|m| m.len())?))
        })
        .unwrap_or_else(|| PathBuf::from("/"));
    let below = parent.strip_prefix(&base).ok();
    let dir = match below.and_then(|b| b.components().next()) {
        Some(first) => base.join(first),
        None => base,
    };
    crate::app::tilde(&dir)
}

impl Severity {
    pub fn tone(self) -> Tone {
        match self {
            Severity::Crit => Tone::Bad,
            Severity::Warn => Tone::Warn,
        }
    }
}

impl Target {
    pub fn tab(&self) -> crate::tabs::TabId {
        use crate::tabs::TabId;
        match self {
            Target::Drive(_) => TabId::Drives,
            Target::Volume(_) | Target::Volumes => TabId::Volumes,
            Target::Io(_) => TabId::Io,
        }
    }
}
