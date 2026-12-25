//! SMART attribute collector via the `smartctl` binary.
//!
//! If `smartctl` is on PATH (`brew install smartmontools` on macOS),
//! `smartctl -H -A --json <device>` returns SMART data as JSON. We parse
//! the drive's own health verdict and the headline fields: temperature,
//! power-on hours, power cycles, and the NVMe-specific data points
//! (percentage_used, available_spare, data_units_*).
//!
//! The verdict is the only source of `DeviceTick.smart_ok` on Linux
//! ([`SmartCollector::fill_verdicts`]). macOS also has diskutil's "SMART
//! Status: Verified", which needs neither smartctl nor root.

use std::collections::HashMap;
use std::process::Command;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Default)]
pub struct SmartTick {
    pub device: String,
    /// The drive's own overall verdict (`smartctl -H`): `Some(false)` is a
    /// drive saying it is failing. `None` when smartctl couldn't ask, or
    /// the device doesn't answer (USB bridges, SMART switched off).
    pub passed: Option<bool>,
    pub temperature_c: Option<i16>,
    pub power_on_hours: Option<u64>,
    pub power_cycles: Option<u64>,
    pub percentage_used: Option<u8>,
    pub available_spare: Option<u8>,
    pub data_units_read: Option<u64>,
    pub data_units_written: Option<u64>,
    /// Reads or writes the NVMe drive couldn't get right.
    pub media_errors: Option<u64>,
    /// Result of the last self-test, in a word. UDisks only.
    pub self_test: Option<String>,
    /// Free-form attributes for ATA drives — name → (raw, value).
    pub ata_attrs: Vec<AtaAttr>,
    /// smartctl was refused the device for lack of privilege, so every
    /// field above is empty because of permissions, not the drive.
    pub needs_root: bool,
    /// The last poll found the disk asleep and left it that way. The fields
    /// above are from the poll before, if there was one.
    pub standby: bool,
}

/// The exit status smartctl is told to use when it finds a disk asleep
/// (`-n standby,3`). Its default, 2, also means the device couldn't be
/// opened. 3 can't happen otherwise: it would mean a bad command line and
/// a failed open together, and a bad command line stops before the open.
const STANDBY_EXIT: i32 = 3;

/// What one poll of one device came back with.
#[derive(Debug)]
enum Poll {
    Read(SmartTick),
    Standby,
    Failed,
}

#[derive(Debug, Clone, Default)]
pub struct AtaAttr {
    pub id: u8,
    pub name: String,
    pub value: u32,
    pub worst: u32,
    pub thresh: Option<u32>,
    pub raw: String,
}

impl AtaAttr {
    /// The raw value as a count. smartctl prints extras after it for some
    /// attributes ("33 (Min/Max 20/41)").
    pub fn count(&self) -> u64 {
        let digits: String = self.raw.chars().take_while(char::is_ascii_digit).collect();
        digits.parse().unwrap_or(0)
    }

    /// Sectors the drive can't read right now. Some SSDs reuse 197 for a
    /// count of corrected ECC errors, which comes and goes on a good drive.
    pub fn is_unreadable(&self) -> bool {
        matches!(self.id, 197 | 198) && !self.name.contains("ECC")
    }

    /// Past damage: sectors swapped for spares (5), reads that failed (187).
    pub fn is_past_damage(&self) -> bool {
        matches!(self.id, 5 | 187)
    }
}

impl SmartTick {
    /// True when the drive told us something. A refused or failed query
    /// leaves a tick with nothing in it.
    pub fn has_reading(&self) -> bool {
        self.passed.is_some()
            || self.temperature_c.is_some()
            || self.power_on_hours.is_some()
            || !self.ata_attrs.is_empty()
    }

    /// Highest raw count among the attributes `which` picks. 197 and 198
    /// count the same sectors, so they aren't added up.
    fn worst(&self, which: impl Fn(&AtaAttr) -> bool) -> u64 {
        let counts = self.ata_attrs.iter().filter(|a| which(a));
        counts.map(AtaAttr::count).max().unwrap_or(0)
    }

    /// What the sector counters say, in words, worst first. Empty when they
    /// are all zero.
    pub fn sector_trouble(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut say = |n: u64, what: &str| {
            if n > 0 {
                out.push(format!("{n} {what}"));
            }
        };
        say(self.worst(AtaAttr::is_unreadable), "can't be read");
        say(self.worst(|a| a.id == 187), "failed reads");
        say(self.worst(|a| a.id == 5), "replaced");
        out
    }
}

/// A drive's health from its own verdict and its sector counters. The
/// verdict alone isn't enough: a drive goes on passing its self-check with
/// sectors it can no longer read, because the maker's threshold is far off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriveHealth {
    /// The drive says it is failing.
    Failing,
    /// Some sectors can't be read, whatever the verdict.
    BadSectors,
    /// Damage it has recovered from. Fine if the counts stay put.
    Watch,
    Good,
    Unknown,
}

impl DriveHealth {
    pub fn is_bad(self) -> bool {
        matches!(self, DriveHealth::Failing | DriveHealth::BadSectors)
    }

    /// Working normally, as far as was read.
    pub fn is_good(self) -> bool {
        matches!(self, DriveHealth::Good | DriveHealth::Watch)
    }
}

pub struct SmartCollector {
    /// `None` until first probe; `Some(false)` if probe failed.
    have_smartctl: Option<bool>,
    pub by_device: HashMap<String, SmartTick>,
    last_refresh: Instant,
    /// Configurable poll interval. Defaults to 5 minutes; lowered by the
    /// `+` / `-` keys in the TUI for live temperature monitoring.
    interval: Duration,
    /// Time of the most recent successful refresh — exposed so the SMART
    /// tab can render a "next refresh in Ns" countdown without re-querying
    /// the collector's internals.
    pub last_refresh_at: Option<Instant>,
    /// Drives whose figures came from UDisks.
    from_udisks: Vec<String>,
    last_sensors: Option<Instant>,
}

/// How often [`SmartCollector::read_sensors`] reads them.
const SENSOR_INTERVAL: Duration = Duration::from_secs(5);

impl SmartCollector {
    pub fn new() -> Self {
        Self {
            have_smartctl: None,
            by_device: HashMap::new(),
            last_refresh: Instant::now() - Duration::from_secs(3600),
            interval: Duration::from_secs(300),
            last_refresh_at: None,
            from_udisks: Vec::new(),
            last_sensors: None,
        }
    }

    pub fn smartctl_available(&self) -> bool {
        matches!(self.have_smartctl, Some(true))
    }

    /// True when the last poll of `device` was refused for lack of root.
    /// Whether smartctl, rather than UDisks, reads this drive.
    pub fn smartctl_reads(&self, device: &str) -> bool {
        self.smartctl_available() && !self.from_udisks.iter().any(|d| d == device)
    }

    pub fn needs_root(&self, device: &str) -> bool {
        self.by_device.get(device).is_some_and(|t| t.needs_root)
    }

    pub fn health(&self, d: &crate::collect::DeviceTick) -> DriveHealth {
        if d.smart_ok == Some(false) {
            return DriveHealth::Failing;
        }
        if let Some(t) = self.by_device.get(&d.name) {
            if t.worst(AtaAttr::is_unreadable) > 0 {
                return DriveHealth::BadSectors;
            }
            if t.worst(AtaAttr::is_past_damage) > 0 {
                return DriveHealth::Watch;
            }
        }
        match d.smart_ok {
            Some(_) => DriveHealth::Good,
            None => DriveHealth::Unknown,
        }
    }

    pub fn set_interval(&mut self, d: Duration) {
        self.interval = d;
    }

    /// Bypass the cadence gate and refresh every device immediately.
    /// Used by the `r` hotkey in the TUI.
    pub fn force_refresh(&mut self, devices: &[crate::collect::DeviceTick]) {
        if self.have_smartctl.is_none() {
            self.have_smartctl = Some(probe_smartctl());
        }
        self.poll(devices);
    }

    /// Called periodically (default 5 min, lowered for live monitoring).
    /// Refreshes SMART data for every device in the list when the
    /// configured interval has elapsed.
    pub fn refresh_if_due(&mut self, devices: &[crate::collect::DeviceTick]) {
        if self.have_smartctl.is_none() {
            self.have_smartctl = Some(probe_smartctl());
        }
        if self.last_refresh.elapsed() < self.interval {
            return;
        }
        self.poll(devices);
    }

    /// Copy each drive's verdict into `DeviceTick.smart_ok`, which every
    /// view reads. A failing verdict always wins. A passing one only fills
    /// a gap, so it can't overrule a platform source that said otherwise.
    /// Devices are re-collected without a verdict on Linux, so this runs
    /// after every refresh.
    pub fn fill_verdicts(&self, devices: &mut [crate::collect::DeviceTick]) {
        for d in devices {
            match self.by_device.get(&d.name).and_then(|t| t.passed) {
                Some(false) => d.smart_ok = Some(false),
                Some(true) if d.smart_ok.is_none() => d.smart_ok = Some(true),
                _ => {}
            }
        }
    }

    fn poll(&mut self, devices: &[crate::collect::DeviceTick]) {
        self.last_refresh = Instant::now();
        self.last_refresh_at = Some(self.last_refresh);
        let smartctl = self.smartctl_available();
        let mut unread = Vec::new();
        for d in devices {
            let poll = if smartctl {
                query_device(&d.name)
            } else {
                Poll::Failed
            };
            match &poll {
                Poll::Standby => {}
                Poll::Read(tick) if tick.has_reading() => {}
                _ => unread.push(d.name.as_str()),
            }
            self.apply(&d.name, poll);
        }
        if cfg!(target_os = "linux") && !unread.is_empty() {
            self.ask_udisks(&unread, crate::collect::udisks::read());
        }
        self.last_sensors = None;
        self.read_sensors(devices);
    }

    /// Drives smartctl couldn't read, usually for want of root, may still
    /// have been read by UDisks. See [`udisks`](crate::collect::udisks).
    fn ask_udisks(&mut self, unread: &[&str], mut known: HashMap<String, SmartTick>) {
        self.from_udisks.clear();
        for name in unread {
            if let Some(tick) = known.remove(*name) {
                self.from_udisks.push(name.to_string());
                self.by_device.insert(name.to_string(), tick);
            }
        }
    }

    /// Temperatures from the kernel's sensors, which change faster than
    /// anything else here and need neither root nor a SMART query. Rate
    /// limited, so it can be called every tick.
    ///
    /// Solid-state drives only: asking a hard disk this often would keep it
    /// from ever spinning down.
    pub fn read_sensors(&mut self, devices: &[crate::collect::DeviceTick]) {
        use crate::collect::DeviceKind;
        let due = self
            .last_sensors
            .is_none_or(|t| t.elapsed() >= SENSOR_INTERVAL);
        if cfg!(not(target_os = "linux")) || !due {
            return;
        }
        self.last_sensors = Some(Instant::now());
        for d in devices {
            if !matches!(d.kind, DeviceKind::Nvme | DeviceKind::Ssd) {
                continue;
            }
            let sys = std::path::Path::new("/sys");
            if let Some(t) = crate::collect::udisks::sensor_temp(sys, &d.name) {
                let tick = self.by_device.entry(d.name.clone()).or_default();
                tick.temperature_c = Some(t);
            }
        }
    }

    /// A sleeping disk keeps its last reading rather than losing it; the
    /// tab says it's asleep.
    fn apply(&mut self, name: &str, poll: Poll) {
        match poll {
            Poll::Read(tick) => {
                self.by_device.insert(name.to_string(), tick);
            }
            Poll::Standby => {
                let tick = self
                    .by_device
                    .entry(name.to_string())
                    .or_insert_with(|| SmartTick {
                        device: name.to_string(),
                        ..Default::default()
                    });
                tick.standby = true;
            }
            Poll::Failed => {}
        }
    }
}

fn probe_smartctl() -> bool {
    Command::new("smartctl")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
    // We deliberately don't print to stderr on failure — the SMART tab
    // surfaces the missing-binary state via its own banner.
}

fn query_device(name: &str) -> Poll {
    let dev = format!("/dev/{}", name);
    // `-n standby`: a disk that has spun down stays down. Polling every
    // five minutes otherwise woke it every five minutes, the complaint in
    // Scrutiny #157. ATA and SCSI only; NVMe ignores it.
    let standby = format!("standby,{STANDBY_EXIT}");
    match Command::new("smartctl")
        .args(["-n", &standby, "-H", "-A", "--json", &dev])
        .output()
    {
        Ok(out) => classify(name, out.status.code(), &out.stdout),
        Err(_) => Poll::Failed,
    }
}

fn classify(name: &str, status: Option<i32>, stdout: &[u8]) -> Poll {
    if status == Some(STANDBY_EXIT) {
        return Poll::Standby;
    }
    // smartctl returns nonzero exit on warning-class issues but still
    // emits valid JSON; parse the output regardless of status.
    match serde_json::from_slice::<serde_json::Value>(stdout) {
        Ok(v) => Poll::Read(parse_smartctl(name, &v)),
        Err(_) => Poll::Failed,
    }
}

/// True when smartctl was refused the device for lack of privilege. As a
/// normal user it exits 2 with no data and says why in `smartctl.messages`:
/// "Smartctl open device: /dev/nvme0n1 failed: Permission denied" when the
/// node is root-only, or EPERM from the admin passthrough when it isn't.
fn refused(v: &serde_json::Value) -> bool {
    let Some(messages) = v.pointer("/smartctl/messages").and_then(|m| m.as_array()) else {
        return false;
    };
    messages.iter().any(|m| {
        m.get("string").and_then(|s| s.as_str()).is_some_and(|s| {
            s.contains("Permission denied") || s.contains("Operation not permitted")
        })
    })
}

/// Pull the verdict and headline fields out of `smartctl -H -A --json`
/// output.
fn parse_smartctl(name: &str, v: &serde_json::Value) -> SmartTick {
    let mut tick = SmartTick {
        device: name.to_string(),
        needs_root: refused(v),
        // Present only when the drive answered the health query. A failing
        // drive also sets bit 3 of the exit status; the JSON is the same
        // fact and doesn't collide with the standby status.
        passed: v.pointer("/smart_status/passed").and_then(|x| x.as_bool()),
        ..Default::default()
    };

    // Top-level temperature summary that smartctl emits for both NVMe
    // (under nvme_smart_health_information_log) and ATA (as
    // `.temperature.current`). This is the value the SMART tab's
    // headline row and the Overview page's TEMP column render.
    if let Some(t) = v
        .get("temperature")
        .and_then(|x| x.get("current"))
        .and_then(|x| x.as_i64())
    {
        tick.temperature_c = Some(t as i16);
    }
    if let Some(t) = v.get("temperature").and_then(|x| x.as_i64()) {
        // Some smartctl versions (notably 7.4) emit just `.temperature`
        // as a bare integer rather than nested `.temperature.current`.
        if tick.temperature_c.is_none() {
            tick.temperature_c = Some(t as i16);
        }
    }

    // NVMe path.
    if let Some(log) = v.get("nvme_smart_health_information_log") {
        // Only override the top-level temperature parsed above when the
        // NVMe log actually carries the field, so a log missing it can't
        // clobber a good value with None.
        if let Some(t) = log.get("temperature").and_then(|x| x.as_i64()) {
            tick.temperature_c = Some(t as i16);
        }
        tick.power_on_hours = log.get("power_on_hours").and_then(|x| x.as_u64());
        tick.power_cycles = log.get("power_cycles").and_then(|x| x.as_u64());
        tick.percentage_used = log
            .get("percentage_used")
            .and_then(|x| x.as_u64())
            .map(|n| n as u8);
        tick.available_spare = log
            .get("available_spare")
            .and_then(|x| x.as_u64())
            .map(|n| n as u8);
        tick.data_units_read = log.get("data_units_read").and_then(|x| x.as_u64());
        tick.data_units_written = log.get("data_units_written").and_then(|x| x.as_u64());
        tick.media_errors = log.get("media_errors").and_then(|x| x.as_u64());
    }

    // ATA / SATA path.
    if let Some(attrs) = v
        .get("ata_smart_attributes")
        .and_then(|x| x.get("table"))
        .and_then(|x| x.as_array())
    {
        for a in attrs {
            let Some(id) = a.get("id").and_then(|x| x.as_u64()) else {
                continue;
            };
            let name = a
                .get("name")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            let value = a.get("value").and_then(|x| x.as_u64()).unwrap_or(0) as u32;
            let worst = a.get("worst").and_then(|x| x.as_u64()).unwrap_or(0) as u32;
            let thresh = a.get("thresh").and_then(|x| x.as_u64()).map(|n| n as u32);
            let raw = a
                .get("raw")
                .and_then(|x| x.get("string"))
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            tick.ata_attrs.push(AtaAttr {
                id: id as u8,
                name,
                value,
                worst,
                thresh,
                raw,
            });

            // Lift a few headline attributes into SmartTick so the
            // Summary block at the top of the SMART panel has the same
            // fields populated for ATA drives as for NVMe. The raw
            // value for these attributes is always an integer (for the
            // ones we lift), parsed via `raw` as string — we look at the
            // first numeric token instead, which sidesteps ATA's
            // tradition of suffixing raw values with units ("33 (Min/Max
            // 33/33)" etc.).
            let raw_int: Option<u64> = a
                .get("raw")
                .and_then(|x| x.get("value"))
                .and_then(|x| x.as_u64());
            // Reallocated_Sector_Ct (0x05) is deliberately NOT lifted into
            // `percentage_used`: that field is the NVMe write-endurance
            // gauge (consumed by the `nvme_wear_high` insight at >=80%), and
            // a reallocated-sector *count* is an unrelated metric. Mapping
            // any non-zero count to 100% falsely flagged healthy ATA/SATA
            // drives — including spinning HDDs — as "worn out". The raw
            // count still appears in the attribute table below.
            match id as u8 {
                0x09 if tick.power_on_hours.is_none() => {
                    tick.power_on_hours = raw_int;
                }
                0x0C if tick.power_cycles.is_none() => {
                    tick.power_cycles = raw_int;
                }
                _ => {}
            }
        }
    }
    tick
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn attr(id: u8, name: &str, raw: &str) -> AtaAttr {
        AtaAttr {
            id,
            name: name.into(),
            value: 99,
            worst: 99,
            thresh: Some(10),
            raw: raw.into(),
        }
    }

    #[test]
    fn sector_counters_overrule_a_passing_verdict() {
        let mut c = SmartCollector::new();
        let d = device("sdb", Some(true));
        let mut health = |attrs: Vec<AtaAttr>| {
            let t = SmartTick {
                ata_attrs: attrs,
                ..Default::default()
            };
            c.by_device.insert("sdb".into(), t);
            c.health(&d)
        };
        let pending = |raw| attr(197, "Current_Pending_Sector", raw);
        assert_eq!(health(vec![pending("0")]), DriveHealth::Good);
        assert_eq!(health(vec![pending("24")]), DriveHealth::BadSectors);
        let moved = attr(5, "Reallocated_Sector_Ct", "128");
        assert_eq!(health(vec![moved.clone()]), DriveHealth::Watch);
        assert_eq!(
            health(vec![moved, pending("24 (Average 3)")]),
            DriveHealth::BadSectors
        );
        // Crucial SSDs: a corrected-error count under the same id.
        let ecc = attr(197, "Current_Pending_ECC_Cnt", "1");
        assert_eq!(health(vec![ecc]), DriveHealth::Good);
        // Temperature's raw value isn't a count of anything bad.
        let temp = attr(194, "Temperature_Celsius", "43 (Min/Max 20/54)");
        assert_eq!(health(vec![temp]), DriveHealth::Good);
        assert_eq!(c.health(&device("sdc", None)), DriveHealth::Unknown);
        assert_eq!(c.health(&device("sdb", Some(false))), DriveHealth::Failing);
    }

    #[test]
    fn standby_is_its_own_exit_status_and_keeps_the_last_reading() {
        // smartctl's default for a sleeping disk, 2, is also "couldn't
        // open it", so only 3 means asleep.
        assert!(matches!(classify("sda", Some(3), b""), Poll::Standby));
        assert!(matches!(
            classify("sda", Some(2), b"not json"),
            Poll::Failed
        ));
        let mut c = SmartCollector::new();
        c.apply(
            "sda",
            Poll::Read(SmartTick {
                temperature_c: Some(38),
                ..Default::default()
            }),
        );
        c.apply("sda", Poll::Standby);
        let t = &c.by_device["sda"];
        assert!(t.standby);
        assert_eq!(t.temperature_c, Some(38), "the last reading is kept");
        c.apply(
            "sda",
            Poll::Read(SmartTick {
                temperature_c: Some(40),
                ..Default::default()
            }),
        );
        assert!(!c.by_device["sda"].standby, "awake again");
        // Asleep from the first poll: a tick that says so, with no reading.
        c.apply("sdb", Poll::Standby);
        assert!(c.by_device["sdb"].standby && c.by_device["sdb"].temperature_c.is_none());
    }

    /// `smartctl -A --json /dev/nvme0n1` as a normal user, verbatim from
    /// smartctl 7.5 on Fedora 44.
    const REFUSED: &str = r#"{
  "json_format_version": [
    1,
    0
  ],
  "smartctl": {
    "version": [
      7,
      5
    ],
    "pre_release": false,
    "svn_revision": "5714",
    "platform_info": "x86_64-linux-7.1.13-200.fc44.x86_64",
    "build_info": "(local build)",
    "argv": [
      "smartctl",
      "-A",
      "--json",
      "/dev/nvme0n1"
    ],
    "messages": [
      {
        "string": "Smartctl open device: /dev/nvme0n1 failed: Permission denied",
        "severity": "error"
      }
    ],
    "exit_status": 2
  },
  "local_time": {
    "time_t": 1791358805,
    "asctime": "Wed Oct  7 18:40:05 2026 AEDT"
  }
}"#;

    /// The same query as root, trimmed to the fields diskwatch reads.
    const NVME: &str = r#"{
  "smartctl": { "version": [7, 4], "exit_status": 0 },
  "device": { "name": "/dev/nvme0n1", "type": "nvme", "protocol": "NVMe" },
  "nvme_smart_health_information_log": {
    "critical_warning": 0,
    "temperature": 41,
    "available_spare": 100,
    "percentage_used": 2,
    "data_units_read": 19446553,
    "data_units_written": 25771349,
    "power_cycles": 412,
    "power_on_hours": 3150
  },
  "temperature": { "current": 41 },
  "power_cycle_count": 412,
  "power_on_time": { "hours": 3150 }
}"#;

    fn parse(text: &str) -> SmartTick {
        parse_smartctl("nvme0n1", &serde_json::from_str(text).unwrap())
    }

    #[test]
    fn a_permission_refusal_is_told_apart_from_no_data() {
        // Issue #25: without sudo every SMART field read "—" with nothing
        // to say that root was the reason.
        let t = parse(REFUSED);
        assert!(t.needs_root);
        assert_eq!(t.temperature_c, None);
        assert_eq!(t.power_on_hours, None);
    }

    #[test]
    fn a_successful_read_does_not_need_root() {
        let t = parse(NVME);
        assert!(!t.needs_root);
        assert_eq!(t.temperature_c, Some(41));
        assert_eq!(t.percentage_used, Some(2));
        assert_eq!(t.power_on_hours, Some(3150));
    }

    #[test]
    fn other_failures_are_not_blamed_on_root() {
        let t = parse(
            r#"{"smartctl": {"messages": [{"string": "/dev/zram0: Unable to detect device type", "severity": "error"}], "exit_status": 1}}"#,
        );
        assert!(!t.needs_root);
    }

    /// What `-H` adds to the output, on a healthy NVMe drive and on an ATA
    /// drive that says it is failing (smartctl 7.5).
    const PASSED: &str = r#"{
  "smartctl": { "version": [7, 5], "exit_status": 0 },
  "smart_status": { "passed": true, "nvme": { "value": 0 } },
  "temperature": { "current": 41 }
}"#;
    const FAILING: &str = r#"{
  "smartctl": { "version": [7, 5], "exit_status": 8 },
  "smart_status": { "passed": false },
  "temperature": { "current": 38 }
}"#;

    fn device(name: &str, smart_ok: Option<bool>) -> crate::collect::DeviceTick {
        crate::collect::DeviceTick {
            name: name.into(),
            kind: crate::collect::devices::DeviceKind::Nvme,
            model: String::new(),
            size_bytes: 0,
            used_bytes: 0,
            firmware: None,
            serial: None,
            smart_ok,
        }
    }

    fn collector_with(name: &str, text: &str) -> SmartCollector {
        let mut c = SmartCollector::new();
        // Exit 8 is "disk failing", which must still be read, not dropped.
        let status = if text == FAILING { 8 } else { 0 };
        c.apply(name, classify(name, Some(status), text.as_bytes()));
        c
    }

    #[test]
    fn the_health_verdict_is_read_and_absent_when_the_drive_was_not_asked() {
        assert_eq!(parse(PASSED).passed, Some(true));
        assert_eq!(parse(FAILING).passed, Some(false));
        // No root, and a query without the verdict: unknown, never healthy.
        assert_eq!(parse(REFUSED).passed, None);
        assert_eq!(parse(NVME).passed, None);
    }

    #[test]
    fn a_verdict_reaches_the_device_every_view_reads() {
        // Linux collects devices with no verdict, so HEALTH read "unknown"
        // for every drive and "SMART failing" could never fire.
        let mut devs = vec![device("nvme0n1", None)];
        collector_with("nvme0n1", PASSED).fill_verdicts(&mut devs);
        assert_eq!(devs[0].smart_ok, Some(true));

        let mut devs = vec![device("sda", None)];
        collector_with("sda", FAILING).fill_verdicts(&mut devs);
        assert_eq!(devs[0].smart_ok, Some(false));
    }

    #[test]
    fn failing_wins_and_passing_only_fills_a_gap() {
        let mut devs = vec![device("sda", Some(true))];
        collector_with("sda", FAILING).fill_verdicts(&mut devs);
        assert_eq!(devs[0].smart_ok, Some(false));

        let mut devs = vec![device("sda", Some(false))];
        collector_with("sda", PASSED).fill_verdicts(&mut devs);
        assert_eq!(devs[0].smart_ok, Some(false));

        // No verdict leaves whatever the platform said.
        let mut devs = vec![device("sda", None), device("sdb", Some(true))];
        collector_with("sda", REFUSED).fill_verdicts(&mut devs);
        assert_eq!(devs[0].smart_ok, None);
        assert_eq!(devs[1].smart_ok, Some(true));
    }

    #[test]
    fn a_sleeping_disk_keeps_its_last_verdict() {
        let mut c = collector_with("sda", PASSED);
        c.apply("sda", classify("sda", Some(STANDBY_EXIT), b""));
        let mut devs = vec![device("sda", None)];
        c.fill_verdicts(&mut devs);
        assert_eq!(devs[0].smart_ok, Some(true));
    }
}
