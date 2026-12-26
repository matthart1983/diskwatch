# DiskWatch reference

[Back to the README](../README.md). Detailed views, controls, configuration and measurement limits.

## Verdict

The line under the tabs is the same in every view: what is wrong, worst first, or "all
good" with how many drives are healthy. A drive nobody could read is never called healthy. On a tab
that explains one of the findings, that finding comes first.

## Dense

```bash
diskwatch --dense
```

Six numbered boxes on one screen. A number fills the screen with its box, and the same
number or `Esc` brings the rest back.

| Box | Shows |
|---|---|
| **io** | Read traffic over write traffic, all drives together, on one time axis |
| **drives** | Read, write, how busy, the usual wait and the slowest 1% |
| **wait, by drive** | What share of each drive's requests waited under 1 ms, 1 to 10, 10 to 50, 50 to 100 and over 100 |
| **volumes** | How full, how much is free, and the time left when something is filling it |
| **health** | Each drive's state, temperature and age, worst first |
| **files, by program** | Bytes a second per program and changes a second per file |

Below 110×30 the boxes stack in one column and the ones that don't fit are left out. Their
numbers still open them.

## Tabs

<p align="center">
  <img src="../demo.gif" alt="DiskWatch tabs" width="800">
</p>

| Key | Tab | Shows | Replaces |
|---|---|---|---|
| 1 | Overview | what needs attention, drives, traffic, space, the programs writing | — |
| 2 | Drives | health in plain words with the counts behind it, the wait graph beside the other half of a mirror, the raw SMART table | `lsblk`, `smartctl -H -A`, `nvme smart-log` |
| 3 | Volumes | each filesystem and what it sits on: mdraid with resync progress, LUKS, LVM, ZFS pools and vdevs, APFS containers, down to the drives; space used over time; who is writing there | `df -h`, `lsblk`, `lvs`, `mdadm --detail`, `diskutil apfs list`, `zpool list -v` |
| 4 | IO | traffic for each working drive on one shared scale, beside its waits | `iostat -x 1` |
| 5 | Files | programs by measured bytes, with the files under them by how often they change | `fatrace`, `fs_usage`, `lsof` |
| 6 | Insights | every finding with its evidence, then what was checked and is fine | — |

### Drive health

A drive's own verdict usually stays "passed" until very late, so diskwatch also reads the
raw counts. Sectors it can't read (197, 198) are red whatever the verdict says. Sectors it
has replaced (5) and reads that failed (187) are amber: they only matter if they keep
rising, so the counts are recorded and the Drives tab says how much they have risen since
diskwatch first saw the drive.

On Linux the figures come from `smartctl` when it can read the drive, which needs root, and
from UDisks otherwise, which most desktops run and which needs neither. The kernel supplies
SSD temperatures. A hard disk's isn't asked for between readings, because that would keep it
from sleeping.

### How full, and when

Growth is measured over the last ten minutes and needs one minute to start. A volume filling
within the week has its time left in amber, at the present rate. How full each volume was is
also kept on disk, once an hour for a week, so the Volumes graph can go back further than
this session: `history.tsv` in `~/.local/state/diskwatch` (`$XDG_STATE_HOME` if set),
`~/Library/Application Support/diskwatch` or `%LOCALAPPDATA%\diskwatch`. It also holds each
drive's counts when they change. `history = false` in the config file keeps nothing, and so
does `--no-config`.

### Who is writing that file

Bytes per program are measured. Which files they went to isn't: neither inotify nor
FSEvents carries a pid, so putting a file under a program is a join. diskwatch reads per-process byte rates (`/proc/<pid>/io`, `proc_pidinfo`)
and open file descriptors (`/proc/<pid>/fd`, `PROC_PIDLISTFDS`), then names the busiest
process holding each hot path open. A holder doing no IO at the moment is still named.
Files no program was seen holding are listed last, under "program not seen". diskwatch leaves
itself out. Two limits, both stated on the tab rather than buried here:

- **It is sampled every 2s.** A writer that opens, writes and closes between two samples
  is missed. Compilers, `git` and package managers are the usual casualties.
- **Unprivileged it sees only your uid.** The tab counts the programs it could not
  read, so a short list says why instead of looking broken. `sudo diskwatch`
  attributes the rest.

Getting an exact pid per event needs fanotify with `FAN_REPORT_PID` or eBPF, both root.
diskwatch runs as you, so it infers instead and shows its working.

Activity means a change: a create, write, removal, rename or metadata change. Opening or
reading a file isn't one, so listing a tree or reading a log leaves the list quiet. inotify
reports opens and FSEvents doesn't, and counting them on Linux put diskwatch's own
directory walks in the list.

Files on a tmpfs, such as `/tmp` on Fedora, are marked "memory": they never reach a drive.

### ZFS pools

A ZFS dataset is mounted from `pool/dataset`, which names no disk, so on Linux diskwatch
reads each pool's layout from `zpool list -v` instead of the mount table. That needs no
root. Each disk gets what it physically holds of its pool's `ALLOC`. Every member of a
mirror holds the whole vdev, raidz and dRAID members hold an even share, and cache and
spare devices hold nothing. A pool mirrored over two disks shows its allocation on both,
because both hold it, so what a drive holds is raw bytes on disk rather than
usable space. A pool counts once however many of its datasets are mounted. If `zpool`
fails or takes more than 2s to answer, diskwatch keeps the pools from the last listing that
worked and the Volumes tab says they're out of date. If it has never answered, or isn't
installed, the pools are left out and the tab says why.

LVM volume groups come from `vgs`, `lvs` and `pvs` JSON reports, which need root. Run
unprivileged, diskwatch lists the active LVs from sysfs instead (`/sys/block/dm-*/dm`),
with their sizes and the PVs under them, but no VG free space, health, or thin pool and
snapshot usage, and the Volumes tab says so. Thin pools are hidden in that mode, because
sysfs shows them only as internal sub-devices. LVs on dm-crypt list the crypt device as their PV.

## Lite

```bash
diskwatch --lite
```

One calm screen with no tabs: the verdict, traffic, how full each volume is with the time
left, every drive's health, and a line per program that is writing. `Enter` shows more about
the selected one. Blank lines and extra rows go first in a small terminal, so it suits a tmux
split or an SSH session to a NAS.

## Install

```bash
brew install diskwatch                # macOS / Linux
nix-shell -p diskwatch                # NixOS / Nix
paru -S diskwatch                     # Arch
cargo install diskwatch               # anywhere with Rust
x eget use matthart1983/diskwatch     # prebuilt release binary
```

Or a pre-built binary from [Releases](https://github.com/matthart1983/diskwatch/releases/latest)
— Linux and macOS, x86_64 and aarch64, plus static musl builds, plus an armv5te build for older
Marvell Kirkwood NAS boxes (e.g. Iomega ix2-dl) running Debian. Windows x86_64 binaries
are also available; extract the archive and run `diskwatch-windows-x86_64.exe`.

No system dependencies on Linux. macOS uses the preinstalled `ioreg`, `diskutil` and
`system_profiler`. Optional: `smartmontools` for full SMART attribute tables. Without it the
Drives tab has UDisks to go on (Linux) or the basic verified/failing flag (macOS).

Nix and Arch packages are maintained by community packagers — file packaging issues with
them, diskwatch bugs here. [Repology](https://repology.org/project/diskwatch/versions) shows
which are current.

<details>
<summary><strong>From source</strong></summary>

```bash
git clone https://github.com/matthart1983/diskwatch.git && cd diskwatch
cargo build --release
./target/release/diskwatch
```

Rust 1.95+.

</details>

## Keys

| Key | Action |
|---|---|
| `1`–`6` | Switch tabs. In Dense, `1`–`6` fill the screen with a box |
| `←` `→` `h` `l` / `Shift+Tab` `Tab` | Previous / next tab (Full view) |
| `V` | Cycle view: full → lite → dense |
| `L` | Jump straight to Lite |
| `↑` `↓` `j` `k` `PgUp` `PgDn` `Home` `End` | Move the selection |
| `Enter` | Go to the drive or volume behind a finding; open the raw table (Drives) or details (files) |
| `/` | Find a file or program, from any tab |
| `s` | Change the order (Files, IO, Lite, Dense) |
| `g` | Files: group by program, or list files alone |
| `p` | Pause / resume |
| `,` | Settings — columns, temperature unit, SMART interval, theme, view. `S` saves them |
| `r` | Read drive health again now |
| `+` `-` `0` | Read it less often, more often, or at the default five minutes |
| `?` | Help |
| `Esc` | Close what is open, one thing at a time, then quit |
| `q` / `Ctrl-C` | Quit |

The full view needs a terminal of at least 40×12 and says so below that. Lite and Dense draw at any size.

## Options

| Flag | |
|---|---|
| `--dense` | Start in Dense (`--v2`, `--btop` still work) |
| `--lite` | Start in Lite |
| `--view` | `full`, `lite`, `dense` |
| `--tab` | Start on a named tab |
| `--theme` | `terminal` (default), `dark`, `light`, `ocean`, `solarized`, `dracula`, `nord` |
| `--graph` | `dots` (default) for btop-style braille, or `bars` for fonts without braille |
| `--graph-fade` | btop's gradient: each part of a chart coloured by its height. On by default |
| `--no-graph-fade` | Turn the gradient off, for one flat colour per chart |
| `--watch PATH` | Watch this path in the Files tab **instead of** the defaults. Repeatable |
| `--watch-add PATH` | Watch this path **in addition to** the defaults. Repeatable |
| `--config PATH` | Read this config file instead of the default location |
| `--no-config` | Ignore any config file and run on built-in defaults |
| `--write-config` | Write a commented config file listing every setting, then exit |
| `--diag` | Print collected state and exit, no TUI |

**diskwatch defers to your terminal's palette by default.** It pins no colours of its
own: every slot resolves to an ANSI entry and foreground/background use `Reset`, so a
terminal profile, pywal, matugen or a system-wide rice carries straight through and
diskwatch sits beside your other tools instead of fighting them.

Pass `--theme dark` for diskwatch's own designed palette, or any of the other built-ins.

Graphs fade the way btop's do: dim at the baseline, the series colour through the body,
bright at the peak. A 16-colour palette has no shades in between, so under the default
theme diskwatch asks the terminal what RGB its own green, cyan and background are (OSC 4
and OSC 11) and builds the gradient from those. Your terminal theme still decides the
colours. A terminal that doesn't answer gets a two-step fade, from each colour to its
bright variant. `--no-graph-fade` turns it off.

Theme and graph style are also live in the settings overlay. Changes there last for the
session unless you press `S`, which saves them to the config file below.

## Config

diskwatch runs with zero config. If you want one anyway:

```
diskwatch --write-config
```

writes a commented file listing every setting at its default, to
`$XDG_CONFIG_HOME/diskwatch/config.toml` (`~/.config/diskwatch/config.toml` if that's
unset — macOS included; `%USERPROFILE%\.config\diskwatch\config.toml` on Windows). `$DISKWATCH_CONFIG` or `--config PATH` points elsewhere;
`--no-config` ignores it entirely.

`S` in the settings overlay (`,`) saves what the overlay shows (theme, graph style and
fade, view, SMART interval, refresh speed, temperature unit and columns) into the file the
settings came from, or the default location if there wasn't one, creating it from the
commented default. It updates those keys in place. Comments, watch paths, ignores and
anything else you wrote are left as they are.

```toml
theme = "nord"
view = "dense"
tab = "files"
smart_interval_secs = 60
temp_unit = "fahrenheit"
columns = ["size", "free", "used_pct", "temp", "smart"]

# Files to watch. Replaces the defaults ($HOME plus the OS log and tmp dirs).
watch_paths = ["~/src", "/var/log"]
# ...or keep the defaults and add to them.
extra_watch_paths = ["/srv/data"]

# Read-only images (squashfs, AppImage, ISO) are always full: they show dimmed
# and never raise capacity alerts. Ignore more of your own.
ignore_fs_types = ["nfs"]
ignore_mounts = ["/mnt/backup"]

# Keep a week of space readings and the drives' bad-sector counts. See "How full, and when".
history = true
```

**Precedence: CLI flag > environment variable > config file > built-in default.** A flag
you just typed always beats a file you wrote months ago.

Nothing in the file is fatal. An unknown key, an unparseable value, an unreadable file:
each becomes a warning on stderr, the rest of the file still applies, and diskwatch still
starts. `--diag` reprints the warnings, and the settings overlay says how many there were.

The format is a deliberate subset of TOML — flat `key = value`, `#` comments, no tables —
so diskwatch parses it without taking on a dependency that would move its MSRV. Every file
it accepts is also valid TOML.

### Watch paths

The Files tab watches `$HOME` plus the OS log and tmp directories by default. To point
it somewhere else, in descending precedence:

```
diskwatch --watch ~/src --watch /var/log     # replace the defaults
diskwatch --watch-add /srv/data              # keep them, add one
DISKWATCH_WATCH_PATHS=/srv:/var/log diskwatch
```

On macOS and Windows each root is watched whole. On Linux every directory needs an inotify
watch of its own, from a per-user pool (`fs.inotify.max_user_watches`) that editors, IDEs
and sync tools share. diskwatch takes at most a quarter of that pool, and never more than
65,536 directories. It walks all the roots together, level by level, so the top of each
root is watched before the depths of any one. An eighth of the budget is kept for
directories made after startup. When the limit stops it short, the Files tab says which
roots aren't watched all the way down, and `--diag` shows the numbers. Unreadable
directories are skipped and counted rather than failing the root.

If the pool itself runs out, diskwatch names the path and says so rather than reporting the
kernel's bare "No space left on device", which sends people looking at `df`. A root that
doesn't exist is named too, and doesn't stop the others being watched.

## What's real, what's deferred

| Metric | macOS | Linux |
|---|---|---|
| Device model / serial / firmware | ✅ `system_profiler` + IOKit | ✅ `/sys/block/*/device/*` |
| Per-device used bytes | ✅ via APFS container map | ✅ summed from mounts, plus ZFS pool `ALLOC` |
| Read/write byte rates, split | ✅ IOKit `Statistics` | ✅ `/proc/diskstats` 5/9 |
| Usual wait and slowest 1% | ✅ IOKit `Total Time / Operations`, sampled over 2 min | ✅ `/proc/diskstats` 6/10, sampled over 2 min |
| Share of requests per wait band | ✅ sample means weighted by requests | ✅ sample means weighted by requests |
| True per-request timing | ❌ needs IOReport entitlement | ❌ needs eBPF biolatency |
| Busy | ❌ IOKit has no busy-time counter | ✅ `/proc/diskstats` 13 |
| SMART attributes | ✅ `smartctl` if installed | ✅ `smartctl` as root, or UDisks |
| What a volume sits on | ✅ APFS container and drive | ✅ md, LUKS, LVM, ZFS, btrfs and bcachefs members |
| Volumes — APFS / mdraid | ✅ `diskutil apfs list` | ✅ `/proc/mdstat` |
| Volumes — ZFS | ⏳ deferred | ✅ `zpool list -v`, no root needed |
| Volumes — LVM | — | ✅ `vgs`/`lvs`/`pvs` as root; active LVs from sysfs otherwise |
| Files — paths | ✅ FSEvents | ✅ inotify |
| Files — bytes / pid | ❌ needs root or entitlement | ❌ needs eBPF biosnoop |
| Programs — bytes written | ✅ `proc_pidinfo`, your own without root | ✅ `/proc/<pid>/io`, your own without root |
| Capacity growth + time-to-full | ✅ 10-min usage window | ✅ 10-min usage window |

Anything a platform can't measure shows as `--` or says it isn't measured. Worth knowing:

- **macOS reports no busy figure.** IOKit counts service time, not time with IO in flight,
  which on a deep-queue NVMe exceeds wall clock. Drives are ordered by traffic there.
- **A sleeping disk isn't woken.** SMART polls pass `smartctl -n standby`, so an ATA or
  SCSI disk in standby is skipped and keeps its last reading. smartctl
  warns that working out the device type can still wake some disks; that hasn't been
  tried on a spinning disk yet.
- **Waits are sampled.** Each 200 ms sample counts with its number of requests, at that
  sample's mean time. It shows a sustained slow stretch and smears a lone 50 ms outlier into
  whatever its sample averaged.

## Anti-goals

- **Not multi-host.** Use NetWatch Cloud for a fleet view.
- **Not a daemon.** No background collector. The only thing kept is one small text file, and only while
  diskwatch runs.
- **Not a cleaner.** It surfaces what's eating disk; it deletes nothing.
- **Not a backup product.** Snapshots are observed, not authored.
- **Not a benchmark.** It measures what's happening, not what's possible.

