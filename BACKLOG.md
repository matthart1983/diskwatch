# Backlog

One line per PR, in order, each with the check that closes it.

Revised 5 Dec 2026. 0.7.1 and 0.7.2 shipped ahead of their dates. The old
0.7.3 is split: a small release of what's already on main plus two fixes,
then install parity as 0.7.4 on the old 10 Jan date.

## 0.7.3 SMART health and the fade, target 13 Dec 2026

- [x] Graphs fade like btop's, including under the `terminal` theme (#51)
- [x] Dense keeps the file list on screen while a filter is typed (#52)
- [x] #58 Linux reads the drive's SMART verdict (`smartctl -H`). HEALTH stops reading "unknown" for every drive, and "SMART failing" can fire
- [x] Owner check for #58: real `smartctl -H` output from a healthy NVMe drive parses as passed (6 Dec)
- [x] #57 chrono (RUSTSEC-2026-0543, unmaintained) replaced by jiff. `cargo deny check` passes, which the release guard needs
- [x] #55 and #56 (Dependabot) rebased onto #57 and merged
- [x] Overview's "AGG IO 60s" label says what the ring holds: 240 samples at 5 Hz is 48 s
- [ ] Owner: tag v0.7.3

## 0.7.4 install parity, target 10 Jan 2027

- [ ] P09 Static plain Linux asset, with `-static` kept as an alias, and a smoke test on every built binary
- [ ] P10 `.deb` and `.rpm` with an install test, `Recommends: smartmontools`
- [ ] P11 `cargo binstall` metadata, and a Windows `.zip` next to the `.tar.gz`. The `.tar.gz` stays under the same name: Scoop's manifest points at it, and it is 418 of v0.7.2's 736 downloads
- [ ] P12 Shell completions and a man page from `clap_complete` and `clap_mangen`
- [ ] P13 Provenance, SBOM and an auditable build. `PACKAGING.md`, verifying a download, `release.sh`
- [ ] Post: ZFS and LVM, 12 Jan

## Owner steps carried from 0.7.2

None of these blocks a release.

- [ ] Delete diskwatch's `HOMEBREW_TAP_TOKEN` repo secret (still set on 5 Dec), and netwatch's, unused since its tap job stopped. Don't revoke the token itself while syswatch's release still uses one by that name
- [ ] A real disk-backed writer shows in Hot Files, and the docs match what it shows
- [ ] An HDD owner confirms `smartctl -n standby` doesn't wake the disk
- [ ] File the help-wanted Windows NVMe issue now, not in May. Windows is the largest share of release downloads and nobody on the project has the hardware
- [ ] File the dead-mount issue for macOS and Windows (Linux was fixed in 0.7.1, #34)
- [ ] awesome-tuis PRs for diskwatch and netwatch, and the awesome-rust link

## Before 0.8 (Diagnose M0 port)

- [ ] Re-run the trial merge of `wip/diagnose-m0-m1` and re-estimate. On 5 Dec it gave 20 conflicts with main 37 commits ahead; the 9 h and ~28 Feb in the plan were set against 18 files on 31 Oct
- [ ] Check the date against kernwatch's 15 Jan verdict and netwatch 1.1 in late January

## Known, waiting on a planned release

- lru 0.12.5 through ratatui 0.29 (Dependabot alert 1, low, unsound `IterMut`). Goes with ratatui 0.30 in 0.14, like the two ignores in `deny.toml`

## Shipped

### 0.7.2, 14 Nov 2026 (target was 13 Dec)

- [x] P01 fix/terminal-restore-size-floor: signals and panics restore the terminal, Ctrl-C quits, Full view floor. No panic across the size grid; terminal restored after each signal
- [x] P02 mimalloc on the static builds, and stop `top()` and Lite/Dense cloning every tracked path's history on each draw. Static build under 150 MB through the flood test
- [x] P03 Cap Hot Files watches and say what was skipped. A no-flag run stays under 25% of `max_user_watches` and 150 MB RSS
- [x] P04 Hot Files stops counting its own install walk and itself, and names idle holders in PROCESS. A quiet 110-directory tree shows 0 events
- [x] P05 No "nominal" without SMART evidence. The disk-I/O insight skips zram, and "dominating" needs more than one disk
- [x] P06 Width-aware rows in Dense and Hot. CJK and emoji names keep the columns aligned
- [x] P07 `smartctl -n standby`: show "standby" and keep the last values
- [x] P08 Remove the Homebrew tap job. README: running under `sudo` (`secure_path`, `$HOME`), and the dead-mount limit on macOS and Windows (Linux no longer stalls)
- [x] If time: the `ERROR:` header for rootless podman directories, and the bare no-TTY error

### 0.7.1, 2 Nov 2026 (target was 15 Nov)

Release guard, pinned read-only workflows, `SHA256SUMS`, cargo-deny, Dependabot, MSRV 1.95, `SECURITY.md`, the escape-injection fix (GHSA-xgj9-x9c9-g37p) and the stuck-mount fix (#34).
