//! The one thing diskwatch writes to disk: how full each volume was, once an
//! hour for a week, and each drive's bad-sector counts whenever they change.
//!
//! A two-minute trend can't tell a backup from a leak, and "128 sectors
//! replaced" means little without "120 last month". Both need yesterday, so
//! they need a file. It is plain text, one line per reading, and it stays
//! small: a week of hourly lines per volume, and a drive's counts only when
//! they move. `history = false` in the config, or `--no-config`, turns it
//! off.
//!
//! ```text
//! 1798161600  space  /srv     8000000000000  7360000000000
//! 1798161600  drive  WWZ2K9   197=24,5=128,187=12
//! ```
//!
//! Fields are separated by tabs. A line that doesn't parse is skipped.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::collect::smart::SmartTick;
use crate::collect::{DeviceTick, FsTick};

/// Attributes worth comparing over time: sectors that can't be read, were
/// replaced, or failed a read, and cable errors.
pub const COUNTED: [u8; 5] = [197, 198, 5, 187, 199];

const HOUR: u64 = 3600;
const WEEK: u64 = 7 * 24 * HOUR;
/// Readings of one drive's counts to keep. They are written on change, so
/// this is a long time.
const DRIVE_KEEP: usize = 60;

#[derive(Debug, Clone, PartialEq)]
struct Space {
    at: u64,
    mount: String,
    size: u64,
    used: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Counts {
    pub at: u64,
    drive: String,
    pub counts: Vec<(u8, u64)>,
}

#[derive(Debug, Default)]
pub struct History {
    /// `None` when recording is off or the file can't be written.
    path: Option<PathBuf>,
    space: Vec<Space>,
    drives: Vec<Counts>,
}

pub fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |d| d.as_secs())
}

/// Where the file goes: the state directory, not the config one.
pub fn default_path() -> Option<PathBuf> {
    let var = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty());
    let dir = if cfg!(target_os = "windows") {
        PathBuf::from(var("LOCALAPPDATA")?)
    } else if cfg!(target_os = "macos") {
        PathBuf::from(var("HOME")?).join("Library/Application Support")
    } else {
        match var("XDG_STATE_HOME") {
            Some(d) => PathBuf::from(d),
            None => PathBuf::from(var("HOME")?).join(".local/state"),
        }
    };
    Some(dir.join("diskwatch").join("history.tsv"))
}

impl History {
    /// Read the file at `path` and drop what is too old. `None` records
    /// nothing and remembers nothing.
    pub fn open(path: Option<PathBuf>) -> Self {
        let Some(path) = path else {
            return Self::default();
        };
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let mut h = Self::parse(&text);
        let before = h.space.len() + h.drives.len();
        h.prune(now());
        h.path = Some(path);
        if h.space.len() + h.drives.len() < before {
            h.rewrite();
        }
        h
    }

    pub fn is_on(&self) -> bool {
        self.path.is_some()
    }

    fn parse(text: &str) -> Self {
        let mut h = Self::default();
        for line in text.lines() {
            let f: Vec<&str> = line.split('\t').collect();
            let Some(Ok(at)) = f.first().map(|t| t.parse()) else {
                continue;
            };
            match f[1..] {
                ["space", mount, size, used] => {
                    if let (Ok(size), Ok(used)) = (size.parse(), used.parse()) {
                        h.space.push(Space {
                            at,
                            mount: mount.into(),
                            size,
                            used,
                        });
                    }
                }
                ["drive", drive, counts] => h.drives.push(Counts {
                    at,
                    drive: drive.into(),
                    counts: counts
                        .split(',')
                        .filter_map(|c| {
                            let (id, n) = c.split_once('=')?;
                            Some((id.parse().ok()?, n.parse().ok()?))
                        })
                        .collect(),
                }),
                _ => {}
            }
        }
        h
    }

    fn prune(&mut self, now: u64) {
        self.space.retain(|s| s.at + WEEK + HOUR >= now);
        let mut seen = std::collections::HashMap::<String, usize>::new();
        for d in &self.drives {
            *seen.entry(d.drive.clone()).or_default() += 1;
        }
        self.drives.retain(|d| {
            let left = seen.get_mut(&d.drive).expect("counted above");
            *left -= 1;
            *left < DRIVE_KEEP
        });
    }

    /// Note how full each volume is, if an hour has passed since the last
    /// time.
    pub fn record_space(&mut self, filesystems: &[FsTick], now: u64) {
        if self.path.is_none() {
            return;
        }
        let mut lines = String::new();
        for f in filesystems
            .iter()
            .filter(|f| f.size_bytes > 0 && !f.ignored)
        {
            // Tabs and newlines separate the fields, and a mount point may
            // hold either.
            if f.mount.contains(['\t', '\n', '\r']) {
                continue;
            }
            let last = self.space.iter().rev().find(|s| s.mount == f.mount);
            if last.is_some_and(|s| now < s.at + HOUR) {
                continue;
            }
            let s = Space {
                at: now,
                mount: f.mount.clone(),
                size: f.size_bytes,
                used: f.used_bytes,
            };
            lines += &space_line(&s);
            self.space.push(s);
        }
        self.append(&lines);
    }

    /// Note a drive's counts if they differ from the last ones.
    pub fn record_drive(&mut self, d: &DeviceTick, tick: &SmartTick, now: u64) {
        if self.path.is_none() || tick.ata_attrs.is_empty() {
            return;
        }
        let counts: Vec<(u8, u64)> = COUNTED
            .iter()
            .filter_map(|id| {
                let a = tick.ata_attrs.iter().find(|a| a.id == *id)?;
                Some((*id, a.count()))
            })
            .collect();
        let drive = drive_key(d);
        let last = self.drives.iter().rev().find(|c| c.drive == drive);
        if counts.is_empty() || last.is_some_and(|c| c.counts == counts) {
            return;
        }
        let c = Counts {
            at: now,
            drive,
            counts,
        };
        self.append(&drive_line(&c));
        self.drives.push(c);
    }

    /// (seconds ago, bytes used) for a volume, oldest first.
    pub fn space(&self, mount: &str, now: u64) -> Vec<(f64, u64)> {
        self.space
            .iter()
            .filter(|s| s.mount == mount)
            .map(|s| (now.saturating_sub(s.at) as f64, s.used))
            .collect()
    }

    /// A drive's counts when diskwatch first saw it, which is what today's
    /// are compared with.
    pub fn first_counts(&self, d: &DeviceTick) -> Option<&Counts> {
        let key = drive_key(d);
        self.drives.iter().find(|c| c.drive == key)
    }

    fn append(&mut self, lines: &str) {
        let Some(path) = self.path.as_ref().filter(|_| !lines.is_empty()) else {
            return;
        };
        let done = prepare(path).and_then(|()| {
            let mut options = std::fs::OpenOptions::new();
            options.create(true).append(true);
            options.open(path)?.write_all(lines.as_bytes())?;
            give_to_home_owner(path);
            Ok(())
        });
        // A read-only home or a full disk: carry on without it rather than
        // try, and fail, every hour.
        if done.is_err() {
            self.path = None;
        }
    }

    fn rewrite(&self) {
        let Some(path) = &self.path else { return };
        let mut text = String::new();
        self.space.iter().for_each(|s| text += &space_line(s));
        self.drives.iter().for_each(|c| text += &drive_line(c));
        // Through a second file, so stopping halfway can't lose the week.
        let tmp = path.with_extension("tsv.new");
        if std::fs::write(&tmp, text).is_ok() {
            give_to_home_owner(&tmp);
            let _ = std::fs::rename(&tmp, path);
        }
    }
}

fn space_line(s: &Space) -> String {
    format!("{}\tspace\t{}\t{}\t{}\n", s.at, s.mount, s.size, s.used)
}

fn drive_line(c: &Counts) -> String {
    let counts: Vec<String> = c.counts.iter().map(|(i, n)| format!("{i}={n}")).collect();
    format!("{}\tdrive\t{}\t{}\n", c.at, c.drive, counts.join(","))
}

/// The serial number, which stays with the drive when sda becomes sdb.
fn drive_key(d: &DeviceTick) -> String {
    let key = d.serial.as_deref().filter(|s| !s.trim().is_empty());
    key.unwrap_or(&d.name)
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

fn prepare(path: &Path) -> std::io::Result<()> {
    let Some(dir) = path.parent() else {
        return Ok(());
    };
    if !dir.is_dir() {
        std::fs::create_dir_all(dir)?;
        give_to_home_owner(dir);
    }
    Ok(())
}

/// Some `sudo` setups keep `$HOME`. A file root makes there would lock its
/// owner out of their own history, so hand it over.
#[cfg(unix)]
fn give_to_home_owner(path: &Path) {
    use std::os::unix::fs::MetadataExt;
    // SAFETY: geteuid takes nothing and can't fail.
    if unsafe { libc::geteuid() } != 0 {
        return;
    }
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return;
    };
    let Ok(owner) = std::fs::metadata(&home) else {
        return;
    };
    if owner.uid() != 0 && path.starts_with(&home) {
        let _ = std::os::unix::fs::lchown(path, Some(owner.uid()), Some(owner.gid()));
    }
}

#[cfg(not(unix))]
fn give_to_home_owner(_: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collect::smart::tests::attr;

    fn fs(mount: &str, used: u64) -> FsTick {
        FsTick {
            mount: mount.into(),
            device: String::new(),
            fs_type: "ext4".into(),
            size_bytes: 1000,
            used_bytes: used,
            avail_bytes: 1000 - used,
            is_system: false,
            ignored: false,
        }
    }

    fn drive(serial: Option<&str>) -> DeviceTick {
        DeviceTick {
            name: "sdb".into(),
            serial: serial.map(str::to_string),
            ..Default::default()
        }
    }

    fn file(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("diskwatch-hist-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("history.tsv")
    }

    #[test]
    fn space_is_kept_hourly_and_survives_a_restart() {
        let path = file("space");
        let t = now();
        let mut h = History::open(Some(path.clone()));
        h.record_space(&[fs("/srv", 100)], t - 2 * HOUR);
        h.record_space(&[fs("/srv", 150)], t - 2 * HOUR + 60);
        h.record_space(&[fs("/srv", 200)], t - HOUR);
        let again = History::open(Some(path.clone()));
        assert_eq!(
            again.space("/srv", t),
            [(7200.0, 100), (3600.0, 200)],
            "a minute later is not an hour later"
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_week_is_all_it_keeps() {
        let path = file("prune");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let t = now();
        let old = t - WEEK - 2 * HOUR;
        std::fs::write(
            &path,
            format!("{old}\tspace\t/srv\t1000\t1\n{t}\tspace\t/srv\t1000\t2\nnot a line\n"),
        )
        .unwrap();
        let h = History::open(Some(path.clone()));
        assert_eq!(h.space("/srv", t), [(0.0, 2)]);
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text, format!("{t}\tspace\t/srv\t1000\t2\n"));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_drives_counts_are_written_when_they_change() {
        let path = file("drive");
        let mut h = History::open(Some(path.clone()));
        let mut tick = SmartTick {
            ata_attrs: vec![attr(5, "Reallocated_Sector_Ct", "120")],
            ..Default::default()
        };
        let d = drive(Some("WWZ2K9"));
        h.record_drive(&d, &tick, 100);
        h.record_drive(&d, &tick, 200);
        tick.ata_attrs[0].raw = "128".into();
        h.record_drive(&d, &tick, 300);
        let again = History::open(Some(path.clone()));
        assert_eq!(again.drives.len(), 2, "{:?}", again.drives);
        let first = again.first_counts(&d).expect("the first");
        assert_eq!((first.at, &first.counts), (100, &vec![(5, 120)]));
        assert!(again.first_counts(&drive(None)).is_none(), "by serial");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn switched_off_it_touches_nothing() {
        let mut h = History::open(None);
        h.record_space(&[fs("/srv", 100)], now());
        assert!(!h.is_on() && h.space("/srv", now()).is_empty());
    }

    #[test]
    fn a_mount_point_cannot_add_a_line() {
        let path = file("inject");
        let mut h = History::open(Some(path.clone()));
        h.record_space(&[fs("/mnt/a\n1\tspace\t/\t1\t1", 1)], now());
        assert!(!path.exists());
    }
}
