//! Drive health without root, on Linux.
//!
//! smartctl needs root to open a drive. UDisks2, which most desktops run,
//! has already read the same data as root and hands it to any user over
//! D-Bus. diskwatch asks it through `busctl`, which ships with systemd, so
//! this adds no library. The kernel's own temperature sensors fill in the
//! one figure that changes by the minute.
//!
//! Nothing here wakes a drive: UDisks reads on its own schedule and leaves
//! sleeping disks alone, and diskwatch only reads what it already has.

use std::collections::HashMap;

use serde_json::Value;

use crate::collect::smart::{AtaAttr, SmartTick};

const NVME: &str = "org.freedesktop.UDisks2.NVMe.Controller";
const ATA: &str = "org.freedesktop.UDisks2.Drive.Ata";
const BLOCK: &str = "org.freedesktop.UDisks2.Block";

/// One drive as UDisks sees it: the object to ask for the full attribute
/// list, which interface answers, and what the object's properties said.
#[derive(Debug, Clone)]
struct Found {
    path: String,
    interface: &'static str,
    tick: SmartTick,
}

/// Every drive UDisks has health data for, by kernel name. Empty when there
/// is no busctl, no UDisks, or not Linux.
pub fn read() -> HashMap<String, SmartTick> {
    let Some(objects) = call(&[
        "/org/freedesktop/UDisks2",
        "org.freedesktop.DBus.ObjectManager",
        "GetManagedObjects",
    ]) else {
        return HashMap::new();
    };
    let mut out = HashMap::new();
    for (name, mut found) in drives(&objects) {
        // busctl prints strings and numbers, never raw bytes, so a drive
        // can't put anything but text in the reply.
        if let Some(attrs) = call(&[
            &found.path,
            found.interface,
            "SmartGetAttributes",
            "a{sv}",
            "0",
        ]) {
            if found.interface == NVME {
                nvme_attributes(&attrs, &mut found.tick);
            } else {
                ata_attributes(&attrs, &mut found.tick);
            }
        }
        out.insert(name, found.tick);
    }
    out
}

#[cfg(target_os = "linux")]
fn call(args: &[&str]) -> Option<Value> {
    let out = std::process::Command::new("busctl")
        .args([
            "--system",
            "--json=short",
            "--timeout=2",
            "call",
            "org.freedesktop.UDisks2",
        ])
        .args(args)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| serde_json::from_slice(&out.stdout).ok())?
}

#[cfg(not(target_os = "linux"))]
fn call(_: &[&str]) -> Option<Value> {
    None
}

/// busctl wraps every variant as `{"type": .., "data": ..}`.
fn prop<'a>(interface: &'a Value, name: &str) -> Option<&'a Value> {
    interface.get(name)?.get("data")
}

/// Whole disks with a health interface, from a GetManagedObjects reply.
fn drives(reply: &Value) -> HashMap<String, Found> {
    let mut out = HashMap::new();
    let Some(objects) = reply.pointer("/data/0").and_then(Value::as_object) else {
        return out;
    };
    for (path, interfaces) in objects {
        let Some(block) = interfaces.get(BLOCK) else {
            continue;
        };
        if interfaces
            .get("org.freedesktop.UDisks2.Partition")
            .is_some()
        {
            continue;
        }
        let Some(name) = path.rsplit('/').next() else {
            continue;
        };
        let Some(drive) = prop(block, "Drive").and_then(Value::as_str) else {
            continue;
        };
        let Some(d) = objects.get(drive) else {
            continue;
        };
        let (interface, tick) = if let Some(n) = d.get(NVME) {
            (NVME, nvme_properties(n))
        } else if let Some(a) = d.get(ATA) {
            (ATA, ata_properties(a))
        } else {
            continue;
        };
        let Some(mut tick) = tick else { continue };
        tick.device = name.to_string();
        out.insert(
            name.to_string(),
            Found {
                path: drive.to_string(),
                interface,
                tick,
            },
        );
    }
    out
}

/// `None` until UDisks has read the drive once.
fn nvme_properties(n: &Value) -> Option<SmartTick> {
    prop(n, "SmartUpdated")?.as_u64().filter(|t| *t > 0)?;
    Some(SmartTick {
        passed: prop(n, "SmartCriticalWarning")
            .and_then(Value::as_array)
            .map(|w| w.is_empty()),
        temperature_c: prop(n, "SmartTemperature")
            .and_then(Value::as_f64)
            .and_then(kelvin),
        power_on_hours: prop(n, "SmartPowerOnHours").and_then(Value::as_u64),
        self_test: prop(n, "SmartSelftestStatus")
            .and_then(Value::as_str)
            .and_then(self_test_words),
        ..Default::default()
    })
}

fn ata_properties(a: &Value) -> Option<SmartTick> {
    prop(a, "SmartUpdated")?.as_u64().filter(|t| *t > 0)?;
    Some(SmartTick {
        passed: prop(a, "SmartFailing").and_then(Value::as_bool).map(|f| !f),
        temperature_c: prop(a, "SmartTemperature")
            .and_then(Value::as_f64)
            .and_then(kelvin),
        power_on_hours: prop(a, "SmartPowerOnSeconds")
            .and_then(Value::as_u64)
            .filter(|s| *s > 0)
            .map(|s| s / 3600),
        self_test: prop(a, "SmartSelftestStatus")
            .and_then(Value::as_str)
            .and_then(self_test_words),
        ..Default::default()
    })
}

/// UDisks gives 0 K for "not known".
fn kelvin(k: f64) -> Option<i16> {
    (k > 0.0).then(|| (k - 273.15).round() as i16)
}

fn self_test_words(status: &str) -> Option<String> {
    let words = match status {
        "success" => "passed",
        "inprogress" => "running",
        "aborted" | "interrupted" | "ctrl_reset" | "aborted_sanitize" => "stopped before it ended",
        "" | "unknown" | "unknown_seg_fail" => return None,
        s if s.starts_with("error") || s.contains("fail") || s == "fatal" => "failed",
        _ => return None,
    };
    Some(words.into())
}

/// The reply's one argument, a map of variants.
fn nvme_attributes(reply: &Value, tick: &mut SmartTick) {
    let Some(map) = reply.pointer("/data/0") else {
        return;
    };
    let n = |k: &str| prop(map, k).and_then(Value::as_u64);
    // The NVMe units are 1000 sectors of 512 bytes; UDisks has already
    // turned them into bytes.
    let units = |k: &str| n(k).map(|b| b / 512_000);
    tick.available_spare = n("avail_spare").map(|v| v.min(255) as u8);
    tick.percentage_used = n("percent_used").map(|v| v.min(255) as u8);
    tick.data_units_read = units("total_data_read");
    tick.data_units_written = units("total_data_written");
    tick.power_cycles = n("power_cycles");
    tick.media_errors = n("media_errors");
}

/// `a(ysqiiixia{sv})`: id, name, flags, value, worst, threshold, pretty,
/// pretty unit, extras. The raw bytes aren't given, so only counts are
/// kept: unit 1 is a plain number, 3 is sectors.
fn ata_attributes(reply: &Value, tick: &mut SmartTick) {
    let Some(rows) = reply.pointer("/data/0").and_then(Value::as_array) else {
        return;
    };
    for r in rows {
        let int = |i: usize| r.get(i).and_then(Value::as_i64);
        let (Some(id), Some(name)) = (int(0), r.get(1).and_then(Value::as_str)) else {
            continue;
        };
        let raw = match (int(6), int(7)) {
            (Some(v), Some(1 | 3)) if v >= 0 => v.to_string(),
            _ => String::new(),
        };
        let level = |i: usize| int(i).filter(|v| *v >= 0).map(|v| v as u32);
        if id == 12 {
            tick.power_cycles = raw.parse().ok();
        }
        tick.ata_attrs.push(AtaAttr {
            id: id as u8,
            name: kernel_style(name),
            value: level(3).unwrap_or(0),
            worst: level(4).unwrap_or(0),
            thresh: level(5),
            raw,
        });
    }
}

/// libatasmart writes `reallocated-sector-count`, smartctl
/// `Reallocated_Sector_Ct`. The tab shows one style.
fn kernel_style(name: &str) -> String {
    let words = name.split('-').map(|w| {
        let mut c = w.chars();
        c.next().map_or(String::new(), |f| {
            f.to_uppercase().collect::<String>() + c.as_str()
        })
    });
    words.collect::<Vec<_>>().join("_")
}

/// The drive's own temperature sensor as the kernel exposes it: NVMe always,
/// SATA with the `drivetemp` module. World-readable.
pub fn sensor_temp(sys: &std::path::Path, disk: &str) -> Option<i16> {
    let device = sys.join("block").join(disk).join("device");
    for dir in [device.join("hwmon"), device] {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            if !e.file_name().to_string_lossy().starts_with("hwmon") {
                continue;
            }
            let text = std::fs::read_to_string(e.path().join("temp1_input"));
            if let Some(milli) = text.ok().and_then(|t| t.trim().parse::<i64>().ok()) {
                return Some((milli as f64 / 1000.0).round() as i16);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Trimmed from a real reply (Fedora 44, UDisks 2.10).
    const OBJECTS: &str = r#"{"type":"a{oa{sa{sv}}}","data":[{
      "/org/freedesktop/UDisks2/drives/WD":{
        "org.freedesktop.UDisks2.NVMe.Controller":{
          "SmartUpdated":{"type":"t","data":1798162032},
          "SmartCriticalWarning":{"type":"as","data":[]},
          "SmartPowerOnHours":{"type":"t","data":163},
          "SmartTemperature":{"type":"q","data":312},
          "SmartSelftestStatus":{"type":"s","data":"success"}},
        "org.freedesktop.UDisks2.Drive":{}},
      "/org/freedesktop/UDisks2/drives/ST":{
        "org.freedesktop.UDisks2.Drive.Ata":{
          "SmartUpdated":{"type":"t","data":1798162000},
          "SmartFailing":{"type":"b","data":false},
          "SmartPowerOnSeconds":{"type":"t","data":7200},
          "SmartTemperature":{"type":"d","data":0.0}}},
      "/org/freedesktop/UDisks2/drives/USB":{"org.freedesktop.UDisks2.Drive":{}},
      "/org/freedesktop/UDisks2/block_devices/nvme0n1":{
        "org.freedesktop.UDisks2.Block":{"Drive":{"type":"o","data":"/org/freedesktop/UDisks2/drives/WD"}}},
      "/org/freedesktop/UDisks2/block_devices/nvme0n1p1":{
        "org.freedesktop.UDisks2.Partition":{},
        "org.freedesktop.UDisks2.Block":{"Drive":{"type":"o","data":"/org/freedesktop/UDisks2/drives/WD"}}},
      "/org/freedesktop/UDisks2/block_devices/sda":{
        "org.freedesktop.UDisks2.Block":{"Drive":{"type":"o","data":"/org/freedesktop/UDisks2/drives/ST"}}},
      "/org/freedesktop/UDisks2/block_devices/sdc":{
        "org.freedesktop.UDisks2.Block":{"Drive":{"type":"o","data":"/org/freedesktop/UDisks2/drives/USB"}}},
      "/org/freedesktop/UDisks2/block_devices/zram0":{
        "org.freedesktop.UDisks2.Block":{"Drive":{"type":"o","data":"/"}}}
    }]}"#;

    #[test]
    fn whole_disks_with_health_are_found_by_kernel_name() {
        let found = drives(&serde_json::from_str(OBJECTS).unwrap());
        let mut names: Vec<_> = found.keys().map(String::as_str).collect();
        names.sort();
        assert_eq!(names, ["nvme0n1", "sda"], "no partitions, USB or zram");
        let n = &found["nvme0n1"].tick;
        assert_eq!(n.passed, Some(true));
        assert_eq!(n.temperature_c, Some(39));
        assert_eq!(n.power_on_hours, Some(163));
        assert_eq!(n.self_test.as_deref(), Some("passed"));
        let a = &found["sda"].tick;
        assert_eq!((a.passed, a.power_on_hours), (Some(true), Some(2)));
        assert_eq!(a.temperature_c, None, "0 K means it doesn't know");
    }

    #[test]
    fn nvme_attributes_match_smartctls_units() {
        let reply = serde_json::from_str(
            r#"{"type":"a{sv}","data":[{"avail_spare":{"type":"y","data":100},
            "percent_used":{"type":"y","data":2},"total_data_read":{"type":"t","data":1400000000000},
            "total_data_written":{"type":"t","data":11600000000000},"media_errors":{"type":"t","data":0},
            "power_cycles":{"type":"t","data":88}}]}"#,
        )
        .unwrap();
        let mut t = SmartTick::default();
        nvme_attributes(&reply, &mut t);
        assert_eq!((t.available_spare, t.percentage_used), (Some(100), Some(2)));
        assert_eq!(t.data_units_written, Some(22_656_250));
        assert_eq!((t.media_errors, t.power_cycles), (Some(0), Some(88)));
    }

    #[test]
    fn ata_counts_reach_the_same_health_rule_as_smartctl() {
        let reply = serde_json::from_str(
            r#"{"type":"a(ysqiiixia{sv})","data":[[
            [5,"reallocated-sector-count",51,99,99,10,128,3,{}],
            [197,"current-pending-sector",18,98,98,0,24,3,{}],
            [194,"temperature-celsius-2",34,43,50,0,316150,4,{}]]]}"#,
        )
        .unwrap();
        let mut t = SmartTick::default();
        ata_attributes(&reply, &mut t);
        assert_eq!(t.sector_trouble(), ["24 can't be read", "128 replaced"]);
        assert_eq!(t.ata_attrs[0].name, "Reallocated_Sector_Count");
        assert_eq!(t.ata_attrs[2].raw, "", "millikelvin isn't a count");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_sensor_is_found_in_either_place() {
        let sys = std::env::temp_dir().join(format!("diskwatch-hwmon-{}", std::process::id()));
        let nvme = sys.join("block/nvme0n1/device/hwmon4");
        let sata = sys.join("block/sda/device/hwmon/hwmon2");
        for (dir, t) in [(&nvme, "38850\n"), (&sata, "43000\n")] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join("temp1_input"), t).unwrap();
        }
        assert_eq!(sensor_temp(&sys, "nvme0n1"), Some(39));
        assert_eq!(sensor_temp(&sys, "sda"), Some(43));
        assert_eq!(sensor_temp(&sys, "sdb"), None);
        let _ = std::fs::remove_dir_all(&sys);
    }
}
