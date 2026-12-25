<p align="center">
  <h1 align="center">DiskWatch</h1>
  <p align="center">
    <strong>Disk diagnostics in your terminal.</strong>
  </p>
  <p align="center">
    <a href="https://crates.io/crates/diskwatch"><img src="https://img.shields.io/crates/v/diskwatch.svg" alt="crates.io"></a>
    <a href="https://github.com/matthart1983/diskwatch/releases"><img src="https://img.shields.io/github/v/release/matthart1983/diskwatch" alt="Release"></a>
    <a href="https://repology.org/project/diskwatch/versions"><img src="https://repology.org/badge/tiny-repos/diskwatch.svg" alt="Packaging status"></a>
    <img src="https://img.shields.io/badge/platform-macOS%20%7C%20Linux-blue" alt="Platform">
    <img src="https://img.shields.io/badge/license-MIT-green" alt="License">
  </p>
  <p align="center">
    <a href="https://trendshift.io/repositories/31365?utm_source=trendshift-badge&amp;utm_medium=badge&amp;utm_campaign=badge-trendshift-31365" target="_blank" rel="noopener noreferrer"><img src="https://trendshift.io/api/badge/trendshift/repositories/31365/daily" alt="matthart1983%2Fdiskwatch | Trendshift" width="250" height="55"/></a>
  </p>
</p>

<p align="center">
  <img src="demo-dense.gif" alt="DiskWatch Dense: disk throughput, devices, latency, capacity, SMART health and busy files on one screen" width="900">
</p>

<p align="center">
  <em>Live disk activity in <code>diskwatch --dense</code>.</em>
</p>

DiskWatch says what's wrong first: a drive with bad sectors, an array missing a drive, a
volume that will be full tonight. Then it shows the drives, volumes, IO and programs behind
it. It is read-only and needs no configuration to get started.

## Install

```bash
brew install diskwatch                # macOS / Linux
nix-shell -p diskwatch                # NixOS / Nix
paru -S diskwatch                     # Arch (AUR)
cargo install diskwatch               # build from source with Rust
x eget use matthart1983/diskwatch     # prebuilt release binary
```

[Prebuilt binaries](https://github.com/matthart1983/diskwatch/releases/latest)
are available for macOS and Linux (x86_64 and aarch64), including static Linux
builds, plus Linux armv5te and Windows x86_64.
[Build from source](docs/REFERENCE.md#install).

On most Linux desktops drive health needs neither root nor `smartmontools`: the figures come
from UDisks and the temperature of an SSD from the kernel. Elsewhere install
`smartmontools`, which on Linux needs root to read a drive. A spun-down hard disk is left
asleep and keeps its last reading.

Two things change under sudo. Its `secure_path` won't find a cargo or Homebrew install,
and on most Linux distributions `$HOME` becomes root's, so the Files tab watches `/root`.
Resolve both in your own shell first:

```bash
sudo "$(command -v diskwatch)" --watch "$HOME"
```

## Run

```bash
diskwatch                       # six tabs
diskwatch --lite                # one calm screen
diskwatch --dense               # six panels on one screen
diskwatch --watch ~/src         # watch a specific tree instead of the defaults
diskwatch --diag                # print collected state and exit
```

The number beside a tab opens it, `Enter` goes from a finding to its drive or volume, `V`
cycles views, `,` opens settings, `?` shows help, `q` quits.
[Every keybinding](docs/REFERENCE.md#keys) · [All options](docs/REFERENCE.md#options)

## The tabs

| Key | Tab | Shows |
|---|---|---|
| 1 | Overview | What needs attention, then every drive, volume and writing program |
| 2 | Drives | Health in plain words, how long the drive makes requests wait, SMART attributes |
| 3 | Volumes | Each filesystem, what it sits on down to the drives, and when it will be full |
| 4 | IO | Traffic per drive beside how long its requests waited |
| 5 | Files | Which program is writing, how much, and to which files |
| 6 | Insights | Every finding with its evidence, and what was checked and is fine |

[Full-view demo](demo.gif). Available measurements vary by platform and permissions.

## Views

| View | Size | For |
|---|---|---|
| Full | Tabbed | Finding out why |
| Lite (`--lite`) | 80×24 and up | Traffic, space, drive health and writing programs in an SSH session or tmux split |
| Dense (`--dense`) | Six boxes at 110×30 or larger | Everything at once |

Dense drops boxes in smaller terminals; `1`–`6` fill the screen with one. `/` filters files
in every view and `s` changes their order.
[View details](docs/REFERENCE.md#dense).

## Measurement limits

Bytes are measured per program. No system reports them per file without root, so files show
how often they change, under the busiest program holding them open. Sampling can miss
short-lived writers, and without root only your own programs can be seen.

On macOS and Windows a network or FUSE mount that stops answering can stall diskwatch,
at startup or later. On Linux each mount gets a second to answer, and one that doesn't is
left out and named in Insights.

Waits are sampled averages, five a second, not individual IO timings. macOS does not expose the device busy-time counter used for Linux
utilisation. Unsupported measurements display `--`.
[Capability matrix](docs/REFERENCE.md#whats-real-whats-deferred).

## Docs

| | |
|---|---|
| [Reference](docs/REFERENCE.md) | Views, controls, installation and CLI options |
| [Configuration](docs/REFERENCE.md#config) | Themes, columns, refresh settings and config precedence |
| [Watch paths](docs/REFERENCE.md#watch-paths) | Watch roots, defaults and Linux inotify limits |
| [Process attribution](docs/REFERENCE.md#who-is-writing-that-file) | How the Files tab matches files with programs |
| [Capabilities](docs/REFERENCE.md#whats-real-whats-deferred) | Platform support and measurement limits |

## Related

[NetWatch](https://github.com/matthart1983/netwatch) covers network diagnostics;
[SysWatch](https://github.com/matthart1983/syswatch) covers system activity.
They share the terminal layout and palette.

## Thanks

Community packagers maintain the Nix and Arch packages.
[Repology](https://repology.org/project/diskwatch/versions) tracks package versions.
File packaging issues with the packagers and
[DiskWatch bugs here](https://github.com/matthart1983/diskwatch/issues).

## License

MIT
