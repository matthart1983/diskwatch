pub mod devices;
pub mod filesystems;
pub mod growth;
pub mod history;
pub mod hot_files;
pub mod io;
// Linux fills this in; elsewhere parts of it are only for the tests.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub mod lvm;
pub mod mounts;
pub mod processes;
pub mod smart;
// Linux fills this in; elsewhere parts of it are only for the tests.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub mod topology;
pub mod udisks;
pub mod volumes;
// Linux fills this in; elsewhere parts of it are only for the tests.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub mod zfs;

#[cfg(target_os = "macos")]
pub mod iokit;

#[cfg(target_os = "macos")]
pub mod macos;

#[cfg(target_os = "linux")]
pub mod linux;

#[cfg(target_os = "windows")]
pub mod windows;

pub use devices::{DeviceKind, DeviceTick};
pub use filesystems::FsTick;
pub use growth::GrowthTracker;
pub use history::History;
pub use io::{DeviceHistory, IoCollector, Wait};
pub use processes::ProcessCollector;
pub use smart::SmartCollector;
pub use volumes::VolumeTick;
