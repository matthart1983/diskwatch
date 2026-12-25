//! What each filesystem sits on, down to the drives.
//!
//! `/srv` is md0, md0 is sda and sdb. Knowing that is what lets diskwatch
//! say which data a failing drive puts at risk, and stop counting one write
//! to a mirror as two. Linux answers from `/sys/block/*/slaves`; ZFS pools
//! and APFS containers from the volumes collector.

use std::collections::HashMap;

use crate::collect::devices::short_name;
use crate::collect::volumes::VolumeTick;
use crate::collect::FsTick;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Layer {
    /// A drive, where every branch ends.
    Disk,
    /// An md array, with its level: raid1, raid5…
    Md(String),
    /// dm-crypt: LUKS or plain.
    Crypt,
    /// An LVM logical volume, `vg/lv`.
    Lvm(String),
    /// A ZFS pool.
    Pool,
    /// A group of drives inside a pool: mirror, raidz1…
    Vdev(String),
    /// An APFS container.
    Container,
    /// One filesystem over several drives by itself: btrfs, bcachefs.
    Spread,
    /// Some other device-mapper target.
    Mapped,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub name: String,
    pub layer: Layer,
    pub under: Vec<Node>,
}

impl Node {
    fn disk(name: &str) -> Self {
        Node {
            name: name.to_string(),
            layer: Layer::Disk,
            under: Vec::new(),
        }
    }

    /// Every drive below, each once, in order.
    pub fn disks(&self) -> Vec<&str> {
        fn walk<'a>(n: &'a Node, out: &mut Vec<&'a str>) {
            if n.layer == Layer::Disk && !out.contains(&n.name.as_str()) {
                out.push(&n.name);
            }
            n.under.iter().for_each(|u| walk(u, out));
        }
        let mut out = Vec::new();
        walk(self, &mut out);
        out
    }

    /// Whether every drive below this layer holds a full copy.
    pub fn is_mirror(&self) -> bool {
        let level = match &self.layer {
            Layer::Md(l) => l == "raid1",
            Layer::Vdev(l) => l == "mirror",
            _ => false,
        };
        level && self.under.len() > 1
    }

    /// The mirror in this branch that holds `disk`, if there is one.
    pub fn mirror_of(&self, disk: &str) -> Option<&Node> {
        if self.is_mirror() && self.disks().contains(&disk) {
            return Some(self);
        }
        self.under.iter().find_map(|u| u.mirror_of(disk))
    }

    /// This layer and everything under it, with how deep each is.
    pub fn flat(&self) -> Vec<(usize, bool, &Node)> {
        fn walk<'a>(n: &'a Node, depth: usize, last: bool, out: &mut Vec<(usize, bool, &'a Node)>) {
            out.push((depth, last, n));
            for (i, u) in n.under.iter().enumerate() {
                walk(u, depth + 1, i + 1 == n.under.len(), out);
            }
        }
        let mut out = Vec::new();
        walk(self, 0, true, &mut out);
        out
    }
}

/// What every filesystem sits on, by mount point. Reads sysfs, so it runs
/// when the mounts change rather than every tick.
pub fn read(filesystems: &[FsTick], volumes: &VolumeTick) -> HashMap<String, Node> {
    #[cfg(target_os = "linux")]
    {
        let bcachefs = crate::collect::devices::bcachefs_member_map();
        let sys = std::path::Path::new("/sys");
        filesystems
            .iter()
            .filter_map(|f| {
                let node = linux_stack(sys, f, volumes, &bcachefs)?;
                Some((f.mount.clone(), node))
            })
            .collect()
    }
    #[cfg(not(target_os = "linux"))]
    {
        filesystems
            .iter()
            .filter_map(|f| Some((f.mount.clone(), other_stack(f, volumes)?)))
            .collect()
    }
}

/// macOS: the APFS container the mount is in, and its physical store.
/// Windows: the drive letter, which is also how devices are named there.
#[cfg(not(target_os = "linux"))]
fn other_stack(fs: &FsTick, volumes: &VolumeTick) -> Option<Node> {
    if let Some(c) = volumes.containers.iter().find(|c| {
        c.volumes
            .iter()
            .any(|v| v.mount_point.as_deref() == Some(fs.mount.as_str()))
    }) {
        let store = c.physical_store.as_deref().map(short_name)?;
        return Some(Node {
            name: c.bsd.clone(),
            layer: Layer::Container,
            under: vec![Node::disk(&store)],
        });
    }
    #[cfg(target_os = "windows")]
    {
        let name = crate::collect::windows::normalize_drive_name(&fs.mount);
        Some(Node::disk(&name))
    }
    #[cfg(not(target_os = "windows"))]
    None
}

fn pool_node(pool: &crate::collect::zfs::ZfsPool) -> Node {
    let vdevs = pool.vdevs.iter().map(|v| {
        let members: Vec<Node> = v
            .members
            .iter()
            .map(|m| Node::disk(&short_name(m.display())))
            .collect();
        match v.layout() {
            "disk" => members
                .into_iter()
                .next()
                .unwrap_or_else(|| Node::disk(&v.name)),
            layout => Node {
                name: v.name.clone(),
                layer: Layer::Vdev(layout.to_string()),
                under: members,
            },
        }
    });
    Node {
        name: pool.name.clone(),
        layer: Layer::Pool,
        under: vdevs.collect(),
    }
}

#[cfg(target_os = "linux")]
fn linux_stack(
    sys: &std::path::Path,
    fs: &FsTick,
    volumes: &VolumeTick,
    bcachefs: &HashMap<String, Vec<String>>,
) -> Option<Node> {
    if fs.fs_type == "zfs" {
        let name = fs.device.split('/').next()?;
        return volumes.zfs.iter().find(|p| p.name == name).map(pool_node);
    }
    let kernel = |piece: &str| -> Option<String> {
        let dev = piece.strip_prefix("/dev/")?;
        // /dev/mapper/x, /dev/vg/lv and /dev/disk/by-* are links to dm-N or
        // the partition, which is what sysfs goes by.
        let real = std::fs::canonicalize(piece)
            .ok()
            .and_then(|p| Some(p.file_name()?.to_string_lossy().into_owned()));
        Some(real.unwrap_or_else(|| dev.to_string()))
    };
    let mut members: Vec<String> = fs.device.split(':').filter_map(kernel).collect();
    let first = members.first()?.clone();
    if let Some(all) = bcachefs.get(&short_name(&first)) {
        members = all.clone();
    } else if fs.fs_type == "btrfs" {
        if let Some(all) = btrfs_members(sys, &first) {
            members = all;
        }
    }
    let mut nodes: Vec<Node> = members.iter().map(|m| block(sys, m, 6)).collect();
    if nodes.len() == 1 {
        return nodes.pop();
    }
    Some(Node {
        name: fs.fs_type.clone(),
        layer: Layer::Spread,
        under: nodes,
    })
}

/// Every device of the btrfs filesystem `dev` belongs to.
#[cfg(target_os = "linux")]
fn btrfs_members(sys: &std::path::Path, dev: &str) -> Option<Vec<String>> {
    for fs in std::fs::read_dir(sys.join("fs/btrfs")).ok()?.flatten() {
        let Ok(rd) = std::fs::read_dir(fs.path().join("devices")) else {
            continue;
        };
        let mut names: Vec<String> = rd
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        if names.iter().any(|n| n == dev) {
            names.sort();
            return Some(names);
        }
    }
    None
}

/// One block device and what is under it. `depth` stops a loop in sysfs.
#[cfg(target_os = "linux")]
fn block(sys: &std::path::Path, name: &str, depth: u8) -> Node {
    let whole = short_name(name);
    let dir = sys.join("block").join(&whole);
    let read = |f: &str| {
        let text = std::fs::read_to_string(dir.join(f)).ok()?;
        let text = text.trim().to_string();
        (!text.is_empty()).then_some(text)
    };
    let mut under: Vec<String> = std::fs::read_dir(dir.join("slaves"))
        .map(|rd| {
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    if under.is_empty() || depth == 0 {
        return Node::disk(&whole);
    }
    under.sort();
    let uuid = read("dm/uuid").unwrap_or_default();
    let layer = if let Some(level) = read("md/level") {
        Layer::Md(level)
    } else if uuid.starts_with("CRYPT-") {
        Layer::Crypt
    } else if uuid.starts_with("LVM-") {
        let dm = read("dm/name").unwrap_or_else(|| whole.clone());
        let lv = crate::collect::lvm::split_dm_name(&dm);
        Layer::Lvm(lv.map_or(dm, |(vg, lv)| format!("{vg}/{lv}")))
    } else {
        Layer::Mapped
    };
    Node {
        name: whole,
        layer,
        under: under.iter().map(|u| block(sys, u, depth - 1)).collect(),
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    fn fs(mount: &str, device: &str, fs_type: &str) -> FsTick {
        FsTick {
            mount: mount.into(),
            device: device.into(),
            fs_type: fs_type.into(),
            size_bytes: 1,
            used_bytes: 0,
            avail_bytes: 1,
            is_system: false,
            ignored: false,
        }
    }

    /// /srv on an md mirror, / on LUKS on LVM, /data on a two-disk btrfs.
    fn sysfs(tag: &str) -> std::path::PathBuf {
        let sys = std::env::temp_dir().join(format!("diskwatch-topo-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&sys);
        for (dev, under) in [
            ("md90", vec!["sdx1", "sdy1"]),
            ("dm-91", vec!["dm-90"]),
            ("dm-90", vec!["nvme9n1p3"]),
            ("sdx", vec![]),
            ("sdy", vec![]),
            ("nvme9n1", vec![]),
        ] {
            let d = sys.join("block").join(dev).join("slaves");
            std::fs::create_dir_all(&d).unwrap();
            for u in under {
                std::fs::create_dir_all(d.join(u)).unwrap();
            }
        }
        let put = |p: &str, text: &str| {
            let p = sys.join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        };
        put("block/md90/md/level", "raid1\n");
        put("block/dm-91/dm/uuid", "CRYPT-LUKS2-0f-root\n");
        put("block/dm-90/dm/uuid", "LVM-abc\n");
        put("block/dm-90/dm/name", "vg0-my--root\n");
        put("fs/btrfs/u-1/devices/sdx2", "");
        put("fs/btrfs/u-1/devices/sdy2", "");
        sys
    }

    #[test]
    fn a_mirror_and_an_encrypted_lvm_root_resolve_to_drives() {
        let sys = sysfs("a");
        let none = HashMap::new();
        let at = |f: &FsTick| linux_stack(&sys, f, &VolumeTick::default(), &none).unwrap();

        let srv = at(&fs("/srv", "/dev/md90", "ext4"));
        assert_eq!(srv.layer, Layer::Md("raid1".into()));
        assert_eq!(srv.disks(), ["sdx", "sdy"]);
        assert_eq!(srv.mirror_of("sdy").map(|n| n.name.as_str()), Some("md90"));
        assert!(srv.mirror_of("nvme9n1").is_none());

        let root = at(&fs("/", "/dev/dm-91", "ext4"));
        let layers: Vec<&Layer> = root.flat().iter().map(|(_, _, n)| &n.layer).collect();
        assert_eq!(
            layers,
            [
                &Layer::Crypt,
                &Layer::Lvm("vg0/my-root".into()),
                &Layer::Disk
            ]
        );
        assert_eq!(root.disks(), ["nvme9n1"]);

        let boot = at(&fs("/boot", "/dev/nvme9n1p1", "ext4"));
        assert_eq!(boot, Node::disk("nvme9n1"));

        let data = at(&fs("/data", "/dev/sdy2", "btrfs"));
        assert_eq!(data.layer, Layer::Spread);
        assert_eq!(data.disks(), ["sdx", "sdy"]);
        assert!(
            data.mirror_of("sdx").is_none(),
            "btrfs's profile isn't known"
        );
        let _ = std::fs::remove_dir_all(&sys);
    }

    #[test]
    fn a_dataset_resolves_through_its_pool() {
        use crate::collect::zfs::fixtures::{pools, MIRROR};
        let vols = VolumeTick {
            zfs: pools(MIRROR),
            ..Default::default()
        };
        let pool = vols.zfs[0].name.clone();
        let f = fs("/tank/home", &format!("{pool}/home"), "zfs");
        let sys = std::path::Path::new("/nonexistent");
        let n = linux_stack(sys, &f, &vols, &HashMap::new()).expect("the pool");
        assert_eq!((n.name, n.layer.clone()), (pool, Layer::Pool));
        assert!(n.under[0].is_mirror(), "{:?}", n.under);
    }
}
