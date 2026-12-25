//! Per-device IO sampling at 5Hz.
//!
//! Both supported platforms expose cumulative split-direction byte +
//! operation + service-time counters:
//! - **macOS**: `IOBlockStorageDriver` Statistics dict via
//!   `collect::iokit` (`ioreg -c IOBlockStorageDriver -r -l -w 0`).
//! - **Linux**: `/proc/diskstats` columns 5/9 (sectors) and 6/10
//!   (milliseconds spent on IO).
//!
//! Each sample at 5Hz computes the average time a request took (total time
//! Δ / operations Δ) per direction. [`Wait`] turns two minutes of those into
//! the usual wait, the slowest 1% and how requests spread over the bands.
//! Every view reads that one definition.
//!
//! **Honest scope:** a request counts at the mean of its 200 ms sample, so
//! a sustained slow stretch shows and a single 50 ms outlier among fast
//! requests doesn't. Real per-request times need eBPF biolatency (Linux) or
//! an IOReport subscription (macOS), both deferred.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

/// How often the kernel's counters are read.
pub const SAMPLE_MS: usize = 200;
const SAMPLE_INTERVAL: Duration = Duration::from_millis(SAMPLE_MS as u64);

/// Samples kept per series: twice the two minutes every graph covers, so a
/// graph that rounds its samples per column up still has data on the left.
pub const RING_LEN: usize = 1200;

/// Samples behind "now" figures, two seconds of them. One 200 ms sample
/// jumps about too much to read.
const NOW_SAMPLES: usize = 10;

/// Samples behind the usual and slowest waits: the two minutes the graphs
/// cover.
const WAIT_SAMPLES: usize = 600;

/// Upper edges, in ms, of all but the last [`WAIT_BANDS`] band.
pub const WAIT_EDGES_MS: [f64; 4] = [1.0, 10.0, 50.0, 100.0];
pub const WAIT_BANDS: [&str; 5] = [
    "under 1 ms",
    "1 to 10 ms",
    "10 to 50 ms",
    "50 to 100 ms",
    "over 100 ms",
];

#[derive(Debug, Default, Clone)]
pub struct IoTick {
    pub device: String,
    /// Per-direction byte rates.
    pub split: Option<(f64, f64)>,
}

/// What one sample says about waiting, per direction: the mean time a
/// request took in ms, and how many there were.
#[derive(Debug, Default, Clone, Copy)]
pub struct WaitSample {
    pub read: Option<(f64, f64)>,
    pub write: Option<(f64, f64)>,
}

impl WaitSample {
    /// Mean over both directions, in ms.
    pub fn mean_ms(&self) -> Option<f64> {
        let parts = [self.read, self.write];
        let ops: f64 = parts.iter().flatten().map(|(_, n)| n).sum();
        let ms: f64 = parts.iter().flatten().map(|(ms, n)| ms * n).sum();
        (ops > 0.0).then_some(ms / ops)
    }
}

/// How long requests have taken over the last two minutes. The kernel gives
/// a total time per sample, not one per request, so a request counts at its
/// sample's mean: a long slow stretch shows, one slow request among many
/// quick ones doesn't.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Wait {
    /// Half of all requests took no longer than this.
    pub usual_ms: f64,
    /// The slowest 1% took longer than this.
    pub worst_ms: f64,
    /// Share of requests in each of [`WAIT_BANDS`], adding up to 1.
    pub shares: [f64; 5],
}

fn wait_of(mut samples: Vec<(f64, f64)>) -> Option<Wait> {
    samples.retain(|(ms, ops)| *ops > 0.0 && ms.is_finite());
    let total: f64 = samples.iter().map(|(_, n)| n).sum();
    if total <= 0.0 {
        return None;
    }
    samples.sort_by(|a, b| a.0.total_cmp(&b.0));
    let at = |q: f64| {
        let mut seen = 0.0;
        for (ms, n) in &samples {
            seen += n;
            if seen >= q * total {
                return *ms;
            }
        }
        samples[samples.len() - 1].0
    };
    let mut shares = [0.0; 5];
    for (ms, n) in &samples {
        let band = WAIT_EDGES_MS.iter().position(|e| ms < e).unwrap_or(4);
        shares[band] += n / total;
    }
    Some(Wait {
        usual_ms: at(0.50),
        worst_ms: at(0.99),
        shares,
    })
}

#[derive(Debug, Default, Clone)]
pub struct DeviceHistory {
    pub read_bps: VecDeque<f64>,
    pub write_bps: VecDeque<f64>,
    /// Fraction of each sample the device had IO in flight, 0..1. Empty
    /// where the platform doesn't expose it. Linux has `io_ticks`
    /// (`/proc/diskstats` field 13), which is exactly this. macOS's
    /// `IOBlockStorageDriver` exposes summed *service* time, which on a
    /// deep-queue NVMe routinely exceeds wall-clock and would read as a
    /// permanent 100%, so macOS reports nothing.
    pub util: VecDeque<f64>,
    /// One entry per sample, empty ones included, so it lines up with the
    /// byte rates.
    pub wait: VecDeque<WaitSample>,
    /// Samples ever pushed, including those that have aged out. A graph
    /// groups samples into columns by this count rather than by position in
    /// the ring, or every column would change each time one ages out.
    pub pushed: u64,
}

/// Mean of the newest `n` entries.
fn newest_mean(q: &VecDeque<f64>, n: usize) -> f64 {
    let n = n.min(q.len());
    q.iter().rev().take(n).sum::<f64>() / n.max(1) as f64
}

impl DeviceHistory {
    /// Read and write bytes a second, now.
    pub fn now(&self) -> (f64, f64) {
        (
            newest_mean(&self.read_bps, NOW_SAMPLES),
            newest_mean(&self.write_bps, NOW_SAMPLES),
        )
    }

    /// Busy fraction now, where the platform measures it.
    pub fn busy(&self) -> Option<f64> {
        (!self.util.is_empty()).then(|| newest_mean(&self.util, NOW_SAMPLES))
    }

    /// (mean busy fraction, mean bytes/sec) over the last two minutes: how
    /// busy the device has been, for ranking one against another. Averaged
    /// so the order doesn't change with every 200 ms sample.
    pub fn load(&self) -> (f64, f64) {
        let mean = |q: &VecDeque<f64>| newest_mean(q, WAIT_SAMPLES);
        (
            mean(&self.util),
            mean(&self.read_bps) + mean(&self.write_bps),
        )
    }

    /// Bytes read and written over the last two minutes.
    pub fn recent_bytes(&self) -> f64 {
        let sum = |q: &VecDeque<f64>| q.iter().rev().take(WAIT_SAMPLES).sum::<f64>();
        (sum(&self.read_bps) + sum(&self.write_bps)) * SAMPLE_MS as f64 / 1000.0
    }

    /// Waits for reads and writes together.
    pub fn wait(&self) -> Option<Wait> {
        let recent = self.wait.iter().rev().take(WAIT_SAMPLES);
        wait_of(recent.flat_map(|s| [s.read, s.write]).flatten().collect())
    }

    /// Waits for writes alone, the fair comparison between the two halves
    /// of a mirror: they get the same writes but not the same reads.
    pub fn write_wait(&self) -> Option<Wait> {
        let recent = self.wait.iter().rev().take(WAIT_SAMPLES);
        wait_of(recent.filter_map(|s| s.write).collect())
    }
}

#[derive(Debug, Default, Clone, Copy)]
struct DeviceTotals {
    bytes_read: u64,
    bytes_written: u64,
    ops_read: u64,
    ops_written: u64,
    total_time_read_ns: u64,
    total_time_write_ns: u64,
    /// Cumulative time the device had IO in flight. `None` where the platform
    /// doesn't measure it, see [`IoTick::util`].
    busy_ns: Option<u64>,
}

pub struct IoCollector {
    last_sample: Instant,
    prev_totals: HashMap<String, DeviceTotals>,
    pub history: HashMap<String, DeviceHistory>,
    /// The physical disks added up, sample by sample. Only the byte rates
    /// are filled in.
    pub agg: DeviceHistory,
    pub latest: Vec<IoTick>,
    #[cfg(target_os = "windows")]
    cached_drives: Vec<WindowsDrive>,
    #[cfg(target_os = "windows")]
    last_drives_refresh: Instant,
}

impl IoCollector {
    pub fn new() -> Self {
        Self {
            // Offset the baseline back so the first `sample()` actually runs.
            last_sample: Instant::now() - SAMPLE_INTERVAL,
            prev_totals: HashMap::new(),
            history: HashMap::new(),
            agg: DeviceHistory::default(),
            latest: Vec::new(),
            #[cfg(target_os = "windows")]
            cached_drives: enumerate_windows_drives(),
            #[cfg(target_os = "windows")]
            last_drives_refresh: Instant::now(),
        }
    }

    /// Host-wide read/write rates, over the physical devices only.
    ///
    /// A LUKS volume on an NVMe reports its traffic as `dm-0` AND as
    /// `nvme0n1`; summing both double-counts every block, which is a silent
    /// 2× on exactly the machines that encrypt their disks. Summing zram
    /// would count swap, which is memory traffic, as disk IO.
    pub fn totals_bps(&self) -> (f64, f64) {
        self.latest
            .iter()
            .filter(|t| is_summed(&t.device))
            .filter_map(|t| t.split)
            .fold((0.0, 0.0), |(r, w), (dr, dw)| (r + dr, w + dw))
    }

    /// Called from the main loop. Internally rate-limits to 5Hz, so
    /// it's safe to call as often as the loop tick fires.
    pub fn sample(&mut self) {
        let now = Instant::now();
        let elapsed_dur = now - self.last_sample;
        if elapsed_dur < SAMPLE_INTERVAL {
            return;
        }
        let elapsed = elapsed_dur.as_secs_f64().max(0.001);
        self.last_sample = now;

        let totals = self.read_totals();
        let mut new_latest: Vec<IoTick> = Vec::new();
        for (device, t) in &totals {
            // The counters are cumulative since boot. On the first
            // sighting of a device there is nothing to subtract, so a
            // zero baseline would report every byte written since boot
            // as this tick's throughput — a 400 GB/s spike that then
            // sets the scale for every chart and poisons peak/avg for
            // the rest of the session. Record the baseline, report
            // nothing, and start measuring on the next tick.
            let Some(prev) = self.prev_totals.get(device).copied() else {
                new_latest.push(IoTick {
                    device: device.clone(),
                    split: Some((0.0, 0.0)),
                });
                continue;
            };

            let read_bytes_delta = t.bytes_read.saturating_sub(prev.bytes_read) as f64;
            let write_bytes_delta = t.bytes_written.saturating_sub(prev.bytes_written) as f64;
            let read_ops_delta = t.ops_read.saturating_sub(prev.ops_read);
            let write_ops_delta = t.ops_written.saturating_sub(prev.ops_written);
            let read_time_delta = t.total_time_read_ns.saturating_sub(prev.total_time_read_ns);
            let write_time_delta = t
                .total_time_write_ns
                .saturating_sub(prev.total_time_write_ns);

            let read_bps = read_bytes_delta / elapsed;
            let write_bps = write_bytes_delta / elapsed;

            let mean =
                |ns: u64, ops: u64| (ops > 0).then_some((ns as f64 / ops as f64 / 1e6, ops as f64));
            let wait = WaitSample {
                read: mean(read_time_delta, read_ops_delta),
                write: mean(write_time_delta, write_ops_delta),
            };

            // Busy fraction. `busy_ns` is time-with-IO-in-flight, so it is
            // bounded by wall clock by construction and the clamp only ever
            // absorbs counter jitter across a sample boundary.
            let util = match (t.busy_ns, prev.busy_ns) {
                (Some(now_ns), Some(prev_ns)) => {
                    let busy = now_ns.saturating_sub(prev_ns) as f64;
                    Some((busy / (elapsed * 1e9)).clamp(0.0, 1.0))
                }
                _ => None,
            };

            let h = self.history.entry(device.clone()).or_default();
            h.pushed += 1;
            push_ring(&mut h.read_bps, read_bps, RING_LEN);
            push_ring(&mut h.write_bps, write_bps, RING_LEN);
            if let Some(u) = util {
                push_ring(&mut h.util, u, RING_LEN);
            }
            if h.wait.len() == RING_LEN {
                h.wait.pop_front();
            }
            h.wait.push_back(wait);

            new_latest.push(IoTick {
                device: device.clone(),
                split: Some((read_bps, write_bps)),
            });
        }
        new_latest.sort_by(|a, b| a.device.cmp(&b.device));

        self.publish(new_latest);
        self.prev_totals = totals;
    }

    /// Make `ticks` the latest reading and add it to the host-wide rings.
    fn publish(&mut self, ticks: Vec<IoTick>) {
        self.latest = ticks;
        // Host-wide rings, over the same devices as every other total.
        // Done here rather than from `latest` on demand so a paused UI
        // doesn't leave a hole in the series it later scrolls through.
        let (agg_r, agg_w) = self.totals_bps();
        self.agg.pushed += 1;
        push_ring(&mut self.agg.read_bps, agg_r, RING_LEN);
        push_ring(&mut self.agg.write_bps, agg_w, RING_LEN);
    }

    fn read_totals(&mut self) -> HashMap<String, DeviceTotals> {
        #[cfg(target_os = "macos")]
        {
            totals_macos()
        }
        #[cfg(target_os = "linux")]
        {
            diskstats_totals_linux()
        }
        #[cfg(target_os = "windows")]
        {
            // Re-enumerate drives every 10s to discover hot-plugged devices (USB, etc.),
            // avoiding heavy sysinfo volume queries on every 5Hz sample.
            if self.last_drives_refresh.elapsed() >= Duration::from_secs(10) {
                self.cached_drives = enumerate_windows_drives();
                self.last_drives_refresh = Instant::now();
            }
            totals_windows(&self.cached_drives)
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        {
            HashMap::new()
        }
    }
}

#[cfg(target_os = "windows")]
struct WindowsDrive {
    name: String,
    device_path: Vec<u16>,
}

#[cfg(target_os = "windows")]
fn enumerate_windows_drives() -> Vec<WindowsDrive> {
    use sysinfo::Disks;

    let disks = Disks::new_with_refreshed_list();
    disks
        .list()
        .iter()
        .filter_map(|d| {
            let mount = d.mount_point().to_string_lossy();
            Some(WindowsDrive {
                name: crate::collect::windows::normalize_drive_name(&mount),
                device_path: win32::volume_device_path(d.mount_point())?,
            })
        })
        .collect()
}

#[cfg(target_os = "windows")]
fn totals_windows(drives: &[WindowsDrive]) -> HashMap<String, DeviceTotals> {
    let mut out = HashMap::new();
    const TICKS_TO_NS: u64 = 100;

    for drive in drives {
        let Some(perf) = win32::query_disk_performance(&drive.device_path) else {
            continue;
        };

        out.insert(
            drive.name.clone(),
            DeviceTotals {
                bytes_read: perf.bytes_read as u64,
                bytes_written: perf.bytes_written as u64,
                ops_read: perf.read_count as u64,
                ops_written: perf.write_count as u64,
                total_time_read_ns: (perf.read_time as u64).saturating_mul(TICKS_TO_NS),
                total_time_write_ns: (perf.write_time as u64).saturating_mul(TICKS_TO_NS),
                // Windows does not expose a cumulative busy-time counter the
                // way Linux's io_ticks does, so utilisation stays `--`.
                busy_ns: None,
            },
        );
    }
    out
}

/// Minimal Win32 FFI for `IOCTL_DISK_PERFORMANCE`.
///
/// Declared here rather than pulling in the `windows` or `winapi` crate so
/// the dependency list stays unchanged. Every symbol is private to this
/// module; volume paths are resolved on discovery and queried on each tick.
#[cfg(target_os = "windows")]
mod win32 {
    use std::mem;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::ptr;

    // --- handles and flags ---------------------------------------------------
    type Handle = *mut std::ffi::c_void;
    const INVALID_HANDLE: Handle = -1_isize as Handle;
    // IOCTL_DISK_PERFORMANCE is defined with FILE_ANY_ACCESS, so access 0 is
    // sufficient. Opening volume handles (\\.\C:) with read access requires
    // elevated administrator rights, whereas access 0 allows standard,
    // unprivileged users to query drive performance counters.
    const FILE_QUERY_ACCESS: u32 = 0;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
    const OPEN_EXISTING: u32 = 3;

    /// `CTL_CODE(IOCTL_DISK_BASE, 0x0008, METHOD_BUFFERED, FILE_ANY_ACCESS)`
    const IOCTL_DISK_PERFORMANCE: u32 = 0x0007_0020;

    // --- DISK_PERFORMANCE layout (88 bytes on x86-64) ------------------------
    // https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ns-winioctl-disk_performance
    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct DiskPerformance {
        pub bytes_read: i64,
        pub bytes_written: i64,
        pub read_time: i64,
        pub write_time: i64,
        pub idle_time: i64,
        pub read_count: u32,
        pub write_count: u32,
        pub queue_depth: u32,
        pub split_count: u32,
        pub query_time: i64,
        pub storage_device_number: u32,
        pub storage_manager_name: [u16; 8],
    }

    extern "system" {
        fn GetVolumeNameForVolumeMountPointW(
            mount_point: *const u16,
            volume_name: *mut u16,
            buffer_length: u32,
        ) -> i32;

        fn CreateFileW(
            name: *const u16,
            access: u32,
            share: u32,
            security: *mut std::ffi::c_void,
            disposition: u32,
            flags: u32,
            template: Handle,
        ) -> Handle;

        fn DeviceIoControl(
            device: Handle,
            control_code: u32,
            in_buffer: *mut std::ffi::c_void,
            in_size: u32,
            out_buffer: *mut std::ffi::c_void,
            out_size: u32,
            bytes_returned: *mut u32,
            overlapped: *mut std::ffi::c_void,
        ) -> i32;

        fn CloseHandle(handle: Handle) -> i32;
    }

    /// Resolve a drive root or mounted folder to a volume device path.
    /// Keep this separate from the display name: `\\.\C:\Data` names a
    /// directory, whereas CreateFileW needs `\\?\Volume{GUID}` for its volume.
    /// Resolution happens on the 10s discovery cadence, not every I/O tick.
    pub fn volume_device_path(mount: &Path) -> Option<Vec<u16>> {
        let mut wide: Vec<u16> = mount.as_os_str().encode_wide().collect();
        if wide.last() != Some(&(b'\\' as u16)) {
            wide.push(b'\\' as u16);
        }
        wide.push(0);
        // Microsoft documents 50 WCHARs as sufficient for a volume GUID path.
        let mut volume = [0u16; 50];
        let ok = unsafe {
            GetVolumeNameForVolumeMountPointW(
                wide.as_ptr(),
                volume.as_mut_ptr(),
                volume.len() as u32,
            )
        };
        if ok == 0 {
            return None;
        }
        let end = volume.iter().position(|&c| c == 0)?;
        // The API returns a root path with a trailing backslash. Omit it
        // when opening the volume itself, and retain the UTF-16 terminator.
        let end = end.checked_sub(1)?;
        if volume[end] != b'\\' as u16 {
            return None;
        }
        let mut device = volume[..end].to_vec();
        device.push(0);
        Some(device)
    }

    /// Query cumulative I/O counters using a resolved, null-terminated
    /// volume device path (without a trailing backslash).
    ///
    /// Returns `None` when the drive cannot be opened or the ioctl fails —
    /// both are normal on drives that don't support the performance counter
    /// (e.g. network-mapped or some virtual drives).
    pub fn query_disk_performance(device_path: &[u16]) -> Option<DiskPerformance> {
        let handle = unsafe {
            CreateFileW(
                device_path.as_ptr(),
                FILE_QUERY_ACCESS,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                ptr::null_mut(),
                OPEN_EXISTING,
                0,
                ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE {
            return None;
        }

        let mut perf: DiskPerformance = unsafe { mem::zeroed() };
        let mut returned: u32 = 0;
        let ok = unsafe {
            DeviceIoControl(
                handle,
                IOCTL_DISK_PERFORMANCE,
                ptr::null_mut(),
                0,
                &mut perf as *mut _ as *mut std::ffi::c_void,
                mem::size_of::<DiskPerformance>() as u32,
                &mut returned,
                ptr::null_mut(),
            )
        };
        unsafe { CloseHandle(handle) };

        if ok == 0 {
            return None;
        }
        Some(perf)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        extern "system" {
            fn SetVolumeMountPointW(mount_point: *const u16, volume_name: *const u16) -> i32;
            fn DeleteVolumeMountPointW(mount_point: *const u16) -> i32;
        }

        struct MountedFolder {
            path: std::path::PathBuf,
            wide: Vec<u16>,
            mounted: bool,
        }

        impl Drop for MountedFolder {
            fn drop(&mut self) {
                if self.mounted {
                    unsafe { DeleteVolumeMountPointW(self.wide.as_ptr()) };
                }
                // Never recursively delete a mount: even if detaching failed,
                // cleanup must not descend into the mounted volume.
                let _ = std::fs::remove_dir(&self.path);
            }
        }

        #[test]
        #[ignore = "requires administrator rights to create a volume mount; run by Windows CI"]
        fn windows_folder_mount_reads_io_counters() {
            let root = std::env::var_os("SystemDrive").expect("Windows system drive");
            let device = volume_device_path(Path::new(&root)).expect("system volume GUID");
            let mut volume_root = device[..device.len() - 1].to_vec();
            volume_root.extend([b'\\' as u16, 0]);

            let path = std::env::temp_dir().join(format!(
                "diskwatch-mount-test-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir(&path).expect("create empty mount folder");
            let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
            wide.extend([b'\\' as u16, 0]);
            let mut folder = MountedFolder {
                path,
                wide,
                mounted: false,
            };
            let ok = unsafe { SetVolumeMountPointW(folder.wide.as_ptr(), volume_root.as_ptr()) };
            assert_ne!(
                ok,
                0,
                "mount system volume: {}",
                std::io::Error::last_os_error()
            );
            folder.mounted = true;

            let resolved = volume_device_path(&folder.path).expect("mounted folder GUID");
            assert_eq!(
                resolved, device,
                "folder and drive letter name the same volume"
            );
            let name =
                crate::collect::windows::normalize_drive_name(&folder.path.to_string_lossy());
            let drives = super::super::enumerate_windows_drives();
            assert!(drives
                .iter()
                .any(|d| d.name == name && d.device_path == device));
            let totals = super::super::totals_windows(&drives);
            let counters = totals.get(&name).expect("mounted folder has I/O counters");
            assert!(counters.bytes_read > 0 || counters.bytes_written > 0);
        }
    }
}

#[cfg(target_os = "macos")]
fn totals_macos() -> HashMap<String, DeviceTotals> {
    let raw = crate::collect::iokit::collect();
    raw.into_iter()
        .map(|(name, s)| {
            (
                name,
                DeviceTotals {
                    bytes_read: s.bytes_read,
                    bytes_written: s.bytes_written,
                    ops_read: s.ops_read,
                    ops_written: s.ops_written,
                    total_time_read_ns: s.total_time_read_ns,
                    total_time_write_ns: s.total_time_write_ns,
                    // IOBlockStorageDriver counts service time, not
                    // time-with-IO-in-flight. See `IoTick::util`.
                    busy_ns: None,
                },
            )
        })
        .collect()
}

#[cfg(target_os = "linux")]
fn diskstats_totals_linux() -> HashMap<String, DeviceTotals> {
    let Ok(text) = std::fs::read_to_string("/proc/diskstats") else {
        return HashMap::new();
    };
    parse_diskstats(&text)
}

/// Parse `/proc/diskstats`.
///
/// Split out from the file read, and compiled on every platform, so the field
/// arithmetic is testable where Linux isn't — the fixtures below are real
/// lines from a 6.x kernel and from a pre-2.6.25 short-form one.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_diskstats(text: &str) -> HashMap<String, DeviceTotals> {
    const SECTOR_BYTES: u64 = 512;
    const MS_TO_NS: u64 = 1_000_000;
    let mut out = HashMap::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 11 {
            continue;
        }
        let name = fields[2];
        if name.starts_with("loop") || name.starts_with("ram") {
            continue;
        }
        if is_partition_name(name) {
            continue;
        }
        let Ok(reads) = fields[3].parse::<u64>() else {
            continue;
        };
        let Ok(sectors_read) = fields[5].parse::<u64>() else {
            continue;
        };
        let Ok(ms_reading) = fields[6].parse::<u64>() else {
            continue;
        };
        let Ok(writes) = fields[7].parse::<u64>() else {
            continue;
        };
        let Ok(sectors_written) = fields[9].parse::<u64>() else {
            continue;
        };
        let Ok(ms_writing) = fields[10].parse::<u64>() else {
            continue;
        };
        // Field 13: milliseconds spent with at least one request queued,
        // which is exactly `%util`. It arrived in 2.6.25; a short line means
        // an older kernel rather than a parse failure, so it's None there.
        let busy_ns = fields
            .get(12)
            .and_then(|f| f.parse::<u64>().ok())
            .map(|ms| ms.saturating_mul(MS_TO_NS));
        out.insert(
            name.to_string(),
            DeviceTotals {
                bytes_read: sectors_read.saturating_mul(SECTOR_BYTES),
                bytes_written: sectors_written.saturating_mul(SECTOR_BYTES),
                ops_read: reads,
                ops_written: writes,
                total_time_read_ns: ms_reading.saturating_mul(MS_TO_NS),
                total_time_write_ns: ms_writing.saturating_mul(MS_TO_NS),
                busy_ns,
            },
        );
    }
    out
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn is_partition_name(name: &str) -> bool {
    if name.starts_with("nvme") || name.starts_with("mmcblk") {
        return name.contains('p');
    }
    // Whole devices whose names END IN A DIGIT that is an index, not a
    // partition number. The trailing-digit heuristic below is right for
    // sda1 / vdb2 / hda3 and wrong for every one of these — and being wrong
    // means the device is dropped from /proc/diskstats entirely, so an md
    // array simply never appeared in the IO list at all. Their own
    // partitions do carry a `p` (md0p1), same as nvme.
    for whole in ["dm-", "md", "sr", "zram", "nbd", "zd"] {
        if name.starts_with(whole) {
            return name.contains('p');
        }
    }
    name.chars()
        .last()
        .map(|c| c.is_ascii_digit())
        .unwrap_or(false)
}

/// True for a device that is stacked on top of others — md, dm, LVM, LUKS.
///
/// Their traffic also passes through the physical devices beneath them, so
/// anything summing across devices has to exclude them or it counts every
/// block twice. They stay in the list because the UI shows them as rows; it is
/// the SUMS they must stay out of.
pub fn is_stacked_name(name: &str) -> bool {
    name.starts_with("dm-") || name.starts_with("md") || name.starts_with("zd")
}

/// Devices whose traffic belongs in a host-wide disk IO sum: neither
/// stacked on another disk nor backed by memory.
pub fn is_summed(name: &str) -> bool {
    !is_stacked_name(name) && !crate::collect::devices::is_memory_backed(name)
}

fn push_ring(q: &mut VecDeque<f64>, v: f64, cap: usize) {
    if q.len() == cap {
        q.pop_front();
    }
    q.push_back(v);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sata_disks_and_partitions() {
        assert!(!is_partition_name("sda"));
        assert!(!is_partition_name("sdb"));
        assert!(is_partition_name("sda1"));
        assert!(is_partition_name("sdb12"));
    }

    #[test]
    fn nvme_disks_and_partitions() {
        assert!(!is_partition_name("nvme0n1"));
        assert!(is_partition_name("nvme0n1p1"));
        assert!(is_partition_name("nvme1n2p5"));
    }

    #[test]
    fn mmc_quirks() {
        assert!(!is_partition_name("mmcblk0"));
        assert!(is_partition_name("mmcblk0p1"));
    }

    #[test]
    fn device_mapper_is_whole() {
        assert!(!is_partition_name("dm-0"));
        assert!(!is_partition_name("dm-12"));
    }

    fn slow_then_fast(slow: f64, fast: f64) -> DeviceHistory {
        let mut h = DeviceHistory::default();
        for (ms, ops) in [(45.0, slow), (0.4, fast)] {
            h.wait.push_back(WaitSample {
                read: None,
                write: Some((ms, ops)),
            });
        }
        h
    }

    #[test]
    fn waits_count_requests_not_samples() {
        // One slow sample of 1 request and one fast one of 999: nearly
        // every request was fast, and the slowest 1% was too.
        let w = slow_then_fast(1.0, 999.0).wait().expect("requests");
        assert_eq!((w.usual_ms, w.worst_ms), (0.4, 0.4));
        let w = slow_then_fast(100.0, 900.0).wait().expect("requests");
        assert_eq!((w.usual_ms, w.worst_ms), (0.4, 45.0));
        assert!((w.shares[0] - 0.9).abs() < 1e-9, "{:?}", w.shares);
        assert!((w.shares[2] - 0.1).abs() < 1e-9, "{:?}", w.shares);
    }

    #[test]
    fn no_requests_is_no_wait_rather_than_zero() {
        assert_eq!(DeviceHistory::default().wait(), None);
        let mut h = DeviceHistory::default();
        h.wait.push_back(WaitSample::default());
        assert_eq!(h.wait(), None);
        assert_eq!(h.busy(), None, "never measured is not 0% busy");
    }

    #[test]
    fn an_old_slow_stretch_ages_out() {
        let mut h = slow_then_fast(100.0, 0.0);
        for _ in 0..WAIT_SAMPLES {
            h.wait.push_back(WaitSample {
                read: Some((0.5, 10.0)),
                write: None,
            });
        }
        assert_eq!(h.wait().unwrap().worst_ms, 0.5);
        assert_eq!(h.write_wait(), None);
    }
}

#[cfg(test)]
mod diskstats_tests {
    use super::*;

    /// Real lines from a 6.x kernel: an NVMe whole disk, one of its
    /// partitions, a dm mapping, a loop device, and an md array.
    const MODERN: &str = "\
 259       0 nvme0n1 1204485 154403 92216832 419827 2274743 1385042 128793104 1936114 0 1123456 2372123 0 0 0 0 74521 25631
 259       1 nvme0n1p1 1180 0 45888 108 12 0 24 3 0 128 111 0 0 0 0 0 0
 252       0 dm-0 1189042 0 91755024 431223 3487211 0 128512488 3612991 0 1198877 4044214 0 0 0 0 0 0
   7       0 loop0 44 0 1408 6 0 0 0 0 0 24 6 0 0 0 0 0 0
   9       0 md0 92211 0 8192000 12042 411223 0 42112000 92113 0 84221 104155 0 0 0 0 0 0";

    /// Pre-2.6.25: eleven fields, no in-flight and no io_ticks.
    const SHORT: &str = " 8 0 sda 1204485 154403 92216832 419827 2274743 1385042 128793104 1936114";

    #[test]
    fn parses_a_modern_diskstats_line() {
        let out = parse_diskstats(MODERN);
        let d = out.get("nvme0n1").expect("nvme0n1 present");
        // Sectors are always 512 bytes in this interface, whatever the
        // drive's physical sector size — a kernel API constant, not a
        // property of the device.
        assert_eq!(d.bytes_read, 92_216_832 * 512);
        assert_eq!(d.bytes_written, 128_793_104 * 512);
        assert_eq!(d.ops_read, 1_204_485);
        assert_eq!(d.ops_written, 2_274_743);
        assert_eq!(d.total_time_read_ns, 419_827 * 1_000_000);
        assert_eq!(d.total_time_write_ns, 1_936_114 * 1_000_000);
        // Field 13 is io_ticks, the number that makes utilisation real.
        assert_eq!(d.busy_ns, Some(1_123_456 * 1_000_000));
    }

    #[test]
    fn skips_partitions_loops_and_keeps_stacked_devices() {
        let out = parse_diskstats(MODERN);
        assert!(!out.contains_key("nvme0n1p1"), "partitions double-count");
        assert!(!out.contains_key("loop0"));
        // dm and md ARE kept: the view lists them and marks them stacked,
        // then leaves them out of the system totals. Dropping them here
        // would lose the rows entirely.
        assert!(out.contains_key("dm-0"));
        assert!(out.contains_key("md0"));
    }

    #[test]
    fn an_old_kernel_loses_util_not_the_device() {
        let out = parse_diskstats(SHORT);
        let d = out.get("sda").expect("sda still parsed");
        assert_eq!(d.ops_read, 1_204_485);
        assert_eq!(d.busy_ns, None);
    }

    #[test]
    fn a_truncated_or_garbled_line_is_skipped_not_fatal() {
        assert!(parse_diskstats("8 0 sda 1 2 3").is_empty());
        assert!(parse_diskstats("8 0 sda x x x x x x x x").is_empty());
        assert!(parse_diskstats("").is_empty());
    }

    #[test]
    fn whole_devices_whose_names_end_in_a_digit_are_not_partitions() {
        // The bug this pins: `md0` ends in a digit, so the trailing-digit
        // heuristic called it a partition and dropped the array from
        // /proc/diskstats entirely. It never appeared in the IO list at all.
        for whole in [
            "md0", "md127", "dm-0", "sr0", "zram0", "nbd0", "sda", "nvme0n1",
        ] {
            assert!(!is_partition_name(whole), "{whole} treated as a partition");
        }
        for part in ["sda1", "vdb2", "hda3", "nvme0n1p1", "mmcblk0p2", "md0p1"] {
            assert!(is_partition_name(part), "{part} treated as a whole device");
        }
    }

    #[test]
    fn stacked_devices_stay_out_of_the_totals() {
        // A LUKS volume on an NVMe reports its traffic twice — once as dm-0
        // and once as nvme0n1. Summing both is a silent 2x on exactly the
        // machines that encrypt their disks.
        let tick = |name: &str, r: f64, w: f64| IoTick {
            device: name.to_string(),
            split: Some((r, w)),
        };
        let latest = vec![
            tick("nvme0n1", 100.0, 200.0),
            tick("dm-0", 90.0, 190.0),
            tick("md0", 10.0, 10.0),
            // Swap to zram is memory traffic, not disk IO.
            tick("zram0", 500.0, 900.0),
        ];
        let mut c = IoCollector::new();
        c.publish(latest);
        assert_eq!(c.totals_bps(), (100.0, 200.0));
        assert!(is_stacked_name("dm-0") && is_stacked_name("md0"));
        assert!(!is_stacked_name("nvme0n1") && !is_stacked_name("sda"));
    }

    #[test]
    fn the_history_rings_count_the_same_devices_as_the_totals() {
        // Every view draws and prints these rings. They used to add dm and
        // md on top of the disks beneath: 10 MB/s to an encrypted disk was
        // shown as 20.
        let tick = |name: &str, r: f64, w: f64| IoTick {
            device: name.to_string(),
            split: Some((r, w)),
        };
        let mut c = IoCollector::new();
        for _ in 0..6 {
            let ticks = vec![
                tick("dm-0", 1.0, 10.0),
                tick("nvme0n1", 1.0, 10.0),
                tick("zram0", 5.0, 5.0),
            ];
            c.publish(ticks);
        }
        assert_eq!(c.agg.now(), (1.0, 10.0));
        assert_eq!(c.agg.pushed, 6);
        assert_eq!(c.totals_bps(), (1.0, 10.0));
    }

    #[test]
    #[cfg(target_os = "windows")]
    fn windows_totals_queries_system_drives() {
        let drives = enumerate_windows_drives();
        let totals = totals_windows(&drives);
        if std::path::Path::new("C:\\").exists() {
            let c = totals
                .get("C:")
                .expect("C: drive must be collected in Windows totals");
            assert!(c.bytes_read > 0 || c.bytes_written > 0);
            assert!(c.ops_read > 0 || c.ops_written > 0);
        }
    }
}
