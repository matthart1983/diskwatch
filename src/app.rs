use std::io;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use std::collections::HashMap;

use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::widgets::Paragraph;
use ratatui::Terminal;
use sysinfo::System;

use crate::collect;
use crate::insights::Target;
use crate::model::Model;
use crate::tabs::files::{self, FilesState};
use crate::tabs::{self, TabId, ALL_TABS};
use crate::ui::chrome;
use crate::ui::palette as p;

/// Default SMART poll interval. Upstream shipped 5 minutes because
/// polling more often shortens drive life on some models. Users who want
/// live temperature monitoring can dial it down with `+`/`-` (down to
/// `MIN_SMART_INTERVAL_SECS`).
pub const DEFAULT_SMART_INTERVAL_SECS: u64 = 300;
/// Lower bound for SMART polls. Below 5s we'd be issuing more than one
/// smartctl subprocess per second per disk, which costs CPU and battery
/// for no temperature-resolution benefit (drives typically report
/// temperature at 1-2 Hz internally).
pub const MIN_SMART_INTERVAL_SECS: u64 = 5;
/// Step size for `+`/`-` interval nudges, in seconds.
pub const INTERVAL_STEP_SECS: u64 = 60;

/// Default cadence for refreshing on-screen usage figures — device %,
/// filesystem/volume tables, hot-file decay. Matches the io collector's own
/// 1Hz aggregate ring, so the two don't visibly drift apart at the default.
///
/// This does not touch the io throughput graphs: those sample at their own
/// fixed rate because a graph column has a defined width in time (one
/// second, one row of the 5Hz history), and slowing that would change what
/// the graph means rather than just how often the screen redraws.
pub const DEFAULT_REFRESH_INTERVAL_MS: u64 = 1000;
/// Floor for the refresh cadence. Below this we're re-polling sysinfo
/// faster than most of these counters actually change, for no benefit.
pub const MIN_REFRESH_INTERVAL_MS: u64 = 250;
/// Presets the settings overlay's Refresh speed row cycles through.
pub const REFRESH_INTERVAL_PRESETS_MS: [u64; 5] = [250, 500, 1000, 2000, 4000];

/// Everything the CLI, the environment and the config file have already
/// agreed on by the time the TUI starts. Resolving precedence is main.rs's
/// job; by the time an `Options` exists, every value is final.
pub struct Options {
    pub start_tab: TabId,
    /// Which view to open in. Opt-in only — the full tabbed TUI stays the
    /// default at every terminal size.
    pub view: ViewMode,
    pub smart_interval_secs: u64,
    pub refresh_interval_ms: u64,
    pub temp_unit: TempUnit,
    pub visible_columns: VisibleColumns,
    /// Roots for the Hot Files watcher, already resolved and expanded.
    pub watch_roots: Vec<PathBuf>,
    /// The config file these came from, if there was one. Shown in the
    /// settings overlay so "where do I make this stick?" is answered on
    /// screen rather than in the README.
    pub config_source: Option<PathBuf>,
    /// Problems found while reading that file. Also printed to stderr
    /// before the alternate screen opens, but the overlay is where a user
    /// who missed that scrollback will look.
    pub config_warnings: Vec<String>,
    /// `--no-config`: settings last for this session, and `S` writes nothing.
    pub no_config: bool,
    /// Where the week of space readings is kept. `None` keeps none.
    pub history_path: Option<PathBuf>,
}

impl Options {
    /// Every setting at its built-in default, opening on `start_tab` in
    /// `view`, except `watch_roots`: those stay empty so tests never install
    /// watches on the real filesystem. Only the tests build an `Options`
    /// this way — main.rs always has resolved values for every field, and
    /// going through here would mean computing defaults it is about to
    /// overwrite.
    #[cfg(test)]
    pub fn new(start_tab: TabId, view: ViewMode) -> Self {
        Self {
            start_tab,
            view,
            smart_interval_secs: DEFAULT_SMART_INTERVAL_SECS,
            refresh_interval_ms: DEFAULT_REFRESH_INTERVAL_MS,
            temp_unit: TempUnit::Celsius,
            visible_columns: VisibleColumns(VisibleColumns::ALL),
            watch_roots: Vec::new(),
            config_source: None,
            config_warnings: Vec::new(),
            no_config: false,
            history_path: None,
        }
    }
}

/// Which view is on screen. Lite and Dense are modes, not tabs: each has
/// its own key surface and its own layout contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewMode {
    Full,
    Lite,
    /// The dense screen: six btop-style boxes, zero chrome rows. Named to
    /// match netwatch's equivalent view, so the vocabulary carries across the
    /// family along with the `V` that cycles it.
    Dense,
}

/// Config / CLI spellings, in cycle order. `V` walks this list, and the
/// settings overlay's View row shows the current entry. Same convention as
/// netwatch, so the muscle memory carries between the two tools.
pub const VIEW_MODE_NAMES: &[&str] = &["full", "lite", "dense"];

impl ViewMode {
    /// Resolve a config / CLI spelling. `None` for anything not in
    /// [`VIEW_MODE_NAMES`], so a typo is rejected at the CLI rather than
    /// silently starting the default view and looking like a no-op flag.
    pub fn from_name(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "full" => Some(ViewMode::Full),
            "lite" => Some(ViewMode::Lite),
            // `v2` and `btop` are what this view was called in v0.2.x. Kept
            // so a script or a shell history from then still resolves.
            "dense" | "v2" | "btop" | "2.0" => Some(ViewMode::Dense),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            ViewMode::Full => "full",
            ViewMode::Lite => "lite",
            ViewMode::Dense => "dense",
        }
    }

    pub fn next(self) -> Self {
        match self {
            ViewMode::Full => ViewMode::Lite,
            ViewMode::Lite => ViewMode::Dense,
            ViewMode::Dense => ViewMode::Full,
        }
    }
}

/// Show another view. A half-typed filter or an open detail pane belongs to
/// the view it was opened in.
fn show_view(app: &mut App, view: ViewMode) {
    app.view = view;
    app.filter_input = false;
    app.files.detail = false;
}

/// Bitflags for which optional columns the drive and volume tables show. Stored as a single `u8` so toggling one
/// column doesn't have to read/write the whole struct.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VisibleColumns(pub u8);

impl VisibleColumns {
    pub const SIZE: u8 = 1 << 0;
    pub const FREE: u8 = 1 << 1;
    pub const USED_PCT: u8 = 1 << 2;
    pub const TEMP: u8 = 1 << 3;
    pub const SMART: u8 = 1 << 4;
    /// All columns visible — the default.
    pub const ALL: u8 = Self::SIZE | Self::FREE | Self::USED_PCT | Self::TEMP | Self::SMART;

    pub fn contains(self, other: u8) -> bool {
        self.0 & other != 0
    }
    pub fn toggle(&mut self, col: u8) {
        self.0 ^= col;
    }
}

/// Display unit for SMART-reported temperatures. Drive firmware always
/// reports °C, so `temp_unit` only governs the display layer; the
/// conversion happens in the render functions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TempUnit {
    Celsius,
    Fahrenheit,
}
impl TempUnit {
    pub fn next(self) -> Self {
        match self {
            TempUnit::Celsius => TempUnit::Fahrenheit,
            TempUnit::Fahrenheit => TempUnit::Celsius,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            TempUnit::Celsius => "Celsius (°C)",
            TempUnit::Fahrenheit => "Fahrenheit (°F)",
        }
    }
    /// Convert a Celsius temperature (the form drive firmware reports)
    /// to the configured display unit.
    pub fn format_temp(self, c: i16) -> String {
        match self {
            TempUnit::Celsius => format!("{}°C", c),
            TempUnit::Fahrenheit => {
                let f = c as f64 * 9.0 / 5.0 + 32.0;
                format!("{:.0}°F", f)
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveState {
    Live,
    Paused,
}

#[derive(Debug, Clone)]
pub struct HostInfo {
    pub hostname: String,
    pub uptime_secs: u64,
}

pub struct App {
    pub active_tab: TabId,
    pub view: ViewMode,
    /// What every screen draws from. Rebuilt from the collectors a few
    /// times a second, and not at all while paused.
    pub model: Model,
    model_built: Option<Instant>,
    /// Which finding is selected, on Overview and Insights.
    pub finding: usize,
    /// The selected drive and volume, by name so a table that reorders
    /// under the cursor doesn't move it. `None` is the first in the list.
    pub drive: Option<String>,
    pub volume: Option<String>,
    /// The Drives tab gives the raw table the room of the wait graph.
    pub raw_open: bool,
    pub io_sort: tabs::io::IoSort,
    /// The file list's selection and order, shared by the Files tab, Dense
    /// and Lite.
    pub files: FilesState,
    pub filter: String,
    /// True while typing into `filter`.
    pub filter_input: bool,
    /// Dense's box shown full screen, 1 to 6.
    pub zoomed: Option<u8>,
    /// Last drawn size.
    pub last_area: Rect,
    pub live: LiveState,
    pub host: HostInfo,
    pub devices: Vec<collect::DeviceTick>,
    pub filesystems: Vec<collect::FsTick>,
    /// Mounts that don't answer, such as a network share gone away.
    pub not_responding: Vec<PathBuf>,
    pub volumes: collect::VolumeTick,
    pub io: collect::IoCollector,
    pub smart: collect::SmartCollector,
    pub hot_files: collect::hot_files::HotFileWatcher,
    /// Who is doing the IO. Crossed with `hot_files` to name a process
    /// per path; see `collect::processes` for what that inference is and
    /// is not worth.
    pub processes: collect::ProcessCollector,
    /// Per-mount capacity trend. Feeds Lite's growth + time-to-full.
    pub growth: collect::GrowthTracker,
    /// What each filesystem sits on, by mount point.
    pub topology: HashMap<String, collect::topology::Node>,
    /// Every mount point, and whether it is held in memory.
    pub memory_map: Vec<(PathBuf, bool)>,
    /// How full each volume was over the last week, and each drive's
    /// bad-sector counts over time.
    pub history: collect::History,
    /// Last full enumeration (slow path — system_profiler + diskutil).
    last_metadata_refresh: Instant,
    /// Last usage refresh (fast path — sysinfo only).
    last_usage_refresh: Instant,
    /// The mounts there were when the topology was last read.
    mounts_seen: Vec<String>,
    /// The SMART refresh whose counts are already in the history.
    counts_from: Option<Instant>,
    /// Configured SMART poll cadence. Mutable at runtime via `+` / `-`
    /// and `Shift+1..4` presets.
    pub smart_interval_secs: u64,
    /// Cached label for the footer ("+ 60s") so we don't allocate per
    /// draw frame.
    pub smart_interval_label: String,
    /// Cadence for refreshing on-screen usage figures, in milliseconds.
    /// Mutable at runtime from the settings overlay's Refresh speed row.
    pub refresh_interval_ms: u64,
    /// True while the `?` help overlay is being shown.
    pub show_help: bool,
    /// True while the `,` settings overlay is being shown.
    pub show_settings: bool,
    /// Currently highlighted row inside the settings overlay (0-indexed).
    pub settings_cursor: usize,
    /// Optional columns, on or off. Default: all on.
    pub visible_columns: VisibleColumns,
    /// Temperature unit (`C` for Celsius, `F` for Fahrenheit). Affects
    /// every place that renders a temperature: Overview TEMP column,
    /// SMART tab summary header, and the smartctl collector's display
    /// of raw values from the SMART tab (which stay in °C since they
    /// come straight from device firmware).
    pub temp_unit: TempUnit,
    /// Set by `r` to force a SMART refresh on the next tick, regardless
    /// of the elapsed-since-last interval.
    pub smart_refresh_requested: bool,
    pub should_quit: bool,
    /// The config file the startup settings came from, if any.
    pub no_config: bool,
    pub config_source: Option<PathBuf>,
    /// Problems found reading it. Surfaced in the settings overlay.
    pub config_warnings: Vec<String>,
    /// Outcome of the last `S` in the settings overlay, and when. Shown in
    /// its footer for [`SETTINGS_STATUS_SECS`].
    pub settings_status: Option<(String, Instant)>,
}

impl App {
    #[cfg(test)]
    pub fn new_for_test(start: TabId, view: ViewMode) -> Self {
        Self::new(start, view)
    }
    /// Defaults everywhere — the no-config, no-flags startup, and what the
    /// tests build. Real startup goes through [`App::with_options`].
    #[cfg(test)]
    fn new(start: TabId, view: ViewMode) -> Self {
        Self::with_options(Options::new(start, view))
    }

    fn with_options(opts: Options) -> Self {
        let mut devices = collect::devices::collect();
        let filesystems = collect::filesystems::collect();
        let volumes = collect::volumes::collect();
        let topology = collect::topology::read(&filesystems, &volumes);
        let io = collect::IoCollector::new();
        let mut smart = collect::SmartCollector::new();
        smart.set_interval(Duration::from_secs(opts.smart_interval_secs));
        smart.refresh_if_due(&devices);
        smart.fill_verdicts(&mut devices);
        let root_refs: Vec<&std::path::Path> =
            opts.watch_roots.iter().map(|p| p.as_path()).collect();
        // Install watches off the startup path: a recursive watch of $HOME
        // can take seconds, and that must not gate the first frame.
        let hot_files = collect::hot_files::HotFileWatcher::start_background(&root_refs);
        Self {
            active_tab: opts.start_tab,
            view: opts.view,
            model: Model::default(),
            model_built: None,
            finding: 0,
            drive: None,
            volume: None,
            raw_open: false,
            io_sort: Default::default(),
            files: FilesState::default(),
            filter: String::new(),
            filter_input: false,
            zoomed: None,
            last_area: Rect::new(0, 0, 0, 0),
            live: LiveState::Live,
            host: read_host(),
            devices,
            filesystems,
            not_responding: collect::mounts::not_responding(),
            volumes,
            io,
            smart,
            hot_files,
            processes: collect::ProcessCollector::new(),
            growth: collect::GrowthTracker::new(),
            topology,
            memory_map: collect::mounts::memory_map(),
            history: collect::History::open(opts.history_path),
            last_metadata_refresh: Instant::now(),
            last_usage_refresh: Instant::now(),
            mounts_seen: Vec::new(),
            counts_from: None,
            smart_interval_secs: opts.smart_interval_secs,
            smart_interval_label: format_smart_label(opts.smart_interval_secs),
            refresh_interval_ms: opts.refresh_interval_ms,
            show_help: false,
            show_settings: false,
            settings_cursor: 0,
            visible_columns: opts.visible_columns,
            temp_unit: opts.temp_unit,
            smart_refresh_requested: false,
            should_quit: false,
            config_source: opts.config_source,
            no_config: opts.no_config,
            settings_status: None,
            config_warnings: opts.config_warnings,
        }
    }

    fn tick(&mut self) {
        if matches!(self.live, LiveState::Paused) {
            return;
        }
        // IO is hot enough to warrant 5Hz sampling for its own latency
        // percentile window. The collector rate-limits internally, so
        // calling every frame is fine.
        self.io.sample();
        // Rate-limited internally (1 Hz rates, 2 Hz-halved fd scan), so
        // this is a cheap no-op on most frames.
        self.processes.refresh();

        // Slower path: sysinfo-only — used bytes + mounts list. Cadence is
        // user-configurable (Refresh speed in the settings overlay); 1Hz
        // is only the default.
        let usage_elapsed = self.last_usage_refresh.elapsed();
        if usage_elapsed >= Duration::from_millis(self.refresh_interval_ms) {
            collect::devices::refresh_usage(&mut self.devices);
            self.filesystems = collect::filesystems::collect();
            self.not_responding = collect::mounts::not_responding();
            self.growth.observe(&self.filesystems);
            self.history
                .record_space(&self.filesystems, collect::history::now());
            let same = self.mounts_seen.len() == self.filesystems.len()
                && self
                    .mounts_seen
                    .iter()
                    .zip(&self.filesystems)
                    .all(|(m, f)| *m == f.mount);
            if !same {
                self.read_topology();
            }
            // Decay per-file EWMA rates and prune idle / overflowed
            // entries. The watcher thread keeps writing into the same
            // map between calls; we just shape it back down.
            self.hot_files.decay(usage_elapsed);
            self.hot_files.adopt_new_dirs();
            self.host.uptime_secs = System::uptime();
            self.last_usage_refresh = Instant::now();
        }
        // Slow path: system_profiler + diskutil. Picks up new drives.
        if self.last_metadata_refresh.elapsed() >= Duration::from_secs(30) {
            self.devices = collect::devices::collect();
            self.volumes = collect::volumes::collect();
            self.read_topology();
            self.last_metadata_refresh = Instant::now();
        }
        // SMART cadence is configurable at runtime via `+` / `-` / Shift+1..4.
        // Push the current setting into the collector before each tick so
        // user changes take effect immediately.
        self.smart
            .set_interval(Duration::from_secs(self.smart_interval_secs));
        if self.smart_refresh_requested {
            self.smart.force_refresh(&self.devices);
            self.smart_refresh_requested = false;
        } else {
            self.smart.refresh_if_due(&self.devices);
        }
        self.smart.read_sensors(&self.devices);
        self.smart.fill_verdicts(&mut self.devices);
        if self.smart.last_refresh_at != self.counts_from {
            self.counts_from = self.smart.last_refresh_at;
            for d in &self.devices {
                if let Some(tick) = self.smart.by_device.get(&d.name) {
                    self.history.record_drive(d, tick, collect::history::now());
                }
            }
        }
    }

    fn read_topology(&mut self) {
        self.topology = collect::topology::read(&self.filesystems, &self.volumes);
        self.memory_map = collect::mounts::memory_map();
        self.mounts_seen = self.filesystems.iter().map(|f| f.mount.clone()).collect();
    }

    /// Bring the model up to date, if it's due. Paused, it stays as it was:
    /// the file watcher goes on collecting, and the screen must not.
    fn refresh_model(&mut self) {
        let due = match self.model_built {
            None => true,
            Some(_) if cfg!(test) => true,
            Some(_) if self.live == LiveState::Paused => false,
            Some(at) => at.elapsed() >= MODEL_INTERVAL,
        };
        if due {
            self.model = Model::build(self);
            self.model_built = Some(Instant::now());
        }
    }

    /// The selected drive, or the first of `order`.
    pub fn selected_drive<'a>(
        &self,
        order: &[&'a crate::model::Drive],
    ) -> Option<&'a crate::model::Drive> {
        let named = |n: &String| order.iter().find(|d| d.name == *n);
        self.drive
            .as_ref()
            .and_then(named)
            .or(order.first())
            .copied()
    }

    /// Where the selected volume is in the model's list.
    pub fn selected_volume(&self) -> usize {
        let at = |n: &String| self.model.volumes.iter().position(|v| v.mounts[0] == *n);
        self.volume.as_ref().and_then(at).unwrap_or(0)
    }
}

/// How often the model is rebuilt. Graphs draw from the rings on every
/// frame; figures that change faster than this can't be read anyway.
const MODEL_INTERVAL: Duration = Duration::from_millis(250);

pub fn run(opts: Options) -> Result<()> {
    let mut app = App::with_options(opts);
    let res = {
        let _session = crate::term::Session::enter()?;
        // In raw mode, so the replies aren't echoed, and before the key
        // reader starts, so it never sees them.
        crate::ui::term_palette::init();
        let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
        main_loop(&mut terminal, &mut app)
    };
    // Exit the way a shell expects after a signal, with the terminal back.
    if let Some(sig) = crate::term::stop_signal() {
        std::process::exit(128 + sig);
    }
    res
}

fn main_loop(terminal: &mut Terminal<CrosstermBackend<io::Stdout>>, app: &mut App) -> Result<()> {
    let frame_budget = Duration::from_millis(50);
    loop {
        terminal.draw(|f| draw(f, app))?;
        if event::poll(frame_budget)? {
            if let Event::Key(k) = event::read()? {
                // Raw mode turns Ctrl-C into a key, so it quits from here,
                // even while a filter is taking input.
                if k.code == KeyCode::Char('c') && k.modifiers.contains(KeyModifiers::CONTROL) {
                    return Ok(());
                }
                if k.kind != KeyEventKind::Release {
                    handle_key(app, k.code);
                }
            }
        }
        app.tick();
        if app.should_quit || crate::term::stop_signal().is_some() {
            return Ok(());
        }
    }
}

pub(crate) fn handle_key(app: &mut App, key: KeyCode) {
    app.refresh_model();
    if app.show_help {
        app.show_help = false;
        return;
    }
    if app.show_settings {
        handle_settings_key(app, key);
        return;
    }
    // Typing a filter takes every printable key, so it comes before
    // anything that binds a letter.
    if app.filter_input {
        match key {
            KeyCode::Esc => {
                app.filter_input = false;
                app.filter.clear();
            }
            KeyCode::Enter => app.filter_input = false,
            KeyCode::Backspace => {
                app.filter.pop();
            }
            KeyCode::Char(c) => app.filter.push(c),
            _ => {}
        }
        return;
    }

    let full = app.view == ViewMode::Full;
    let on_files = !full || app.active_tab == TabId::Files;
    match key {
        KeyCode::Char('q') => app.should_quit = true,
        KeyCode::Esc => unwind(app),
        KeyCode::Char('?') => app.show_help = true,
        KeyCode::Char(',') => {
            app.show_settings = true;
            app.settings_cursor = 0;
        }
        KeyCode::Char('p') => {
            app.live = match app.live {
                LiveState::Live => LiveState::Paused,
                LiveState::Paused => LiveState::Live,
            };
        }
        // `V` walks full, lite, dense, netwatch's convention. `L` jumps to
        // Lite and back.
        KeyCode::Char('v' | 'V') => show_view(app, app.view.next()),
        KeyCode::Char('L') => {
            let to = if app.view == ViewMode::Lite {
                ViewMode::Full
            } else {
                ViewMode::Lite
            };
            show_view(app, to);
        }

        KeyCode::Char('r' | 'R') => app.smart_refresh_requested = true,
        KeyCode::Char('+' | '=') => {
            set_smart_interval(app, app.smart_interval_secs + INTERVAL_STEP_SECS);
        }
        KeyCode::Char('-' | '_') => {
            let next = app.smart_interval_secs.saturating_sub(INTERVAL_STEP_SECS);
            set_smart_interval(app, next.max(MIN_SMART_INTERVAL_SECS));
        }
        KeyCode::Char('0') => {
            set_smart_interval(app, DEFAULT_SMART_INTERVAL_SECS);
            app.smart_refresh_requested = true;
        }

        // Files are what there is to search, so `/` elsewhere goes there.
        KeyCode::Char('/') => {
            if full {
                app.active_tab = TabId::Files;
            }
            app.filter_input = true;
            app.filter.clear();
        }
        KeyCode::Char('s') if on_files => app.files.sort = app.files.sort.next(),
        KeyCode::Char('s') if app.active_tab == TabId::Io => app.io_sort = app.io_sort.next(),
        KeyCode::Char('g') if full && on_files => app.files.flat = !app.files.flat,

        KeyCode::Char(c @ '1'..='9') if full => {
            if let Some(t) = TabId::from_digit(c) {
                app.active_tab = t;
            }
        }
        KeyCode::Char(c @ '1'..='6') if app.view == ViewMode::Dense => {
            let n = c as u8 - b'0';
            app.zoomed = (app.zoomed != Some(n)).then_some(n);
        }
        // Sideways always changes tab, on every tab (issue #13).
        KeyCode::BackTab | KeyCode::Left | KeyCode::Char('h') if full => cycle_tab(app, -1),
        KeyCode::Tab | KeyCode::Right | KeyCode::Char('l') if full => cycle_tab(app, 1),

        KeyCode::Up | KeyCode::Char('k') => move_selection(app, Step::By(-1)),
        KeyCode::Down | KeyCode::Char('j') => move_selection(app, Step::By(1)),
        KeyCode::PageUp => move_selection(app, Step::By(-5)),
        KeyCode::PageDown => move_selection(app, Step::By(5)),
        KeyCode::Home => move_selection(app, Step::First),
        KeyCode::End => move_selection(app, Step::Last),
        KeyCode::Enter => open(app),
        _ => {}
    }
}

/// Esc closes one thing at a time, and quits when nothing is open.
fn unwind(app: &mut App) {
    let on_files = app.view != ViewMode::Full || app.active_tab == TabId::Files;
    if on_files && app.files.detail {
        app.files.detail = false;
    } else if app.view == ViewMode::Full && app.active_tab == TabId::Drives && app.raw_open {
        app.raw_open = false;
    } else if on_files && !app.filter.is_empty() {
        app.filter.clear();
    } else if app.view == ViewMode::Dense && app.zoomed.is_some() {
        app.zoomed = None;
    } else {
        app.should_quit = true;
    }
}

fn set_smart_interval(app: &mut App, secs: u64) {
    app.smart_interval_secs = secs;
    app.smart_interval_label = format_smart_label(secs);
    app.smart.set_interval(Duration::from_secs(secs));
}

#[derive(Clone, Copy)]
enum Step {
    By(isize),
    First,
    Last,
}

impl Step {
    fn from(self, at: usize, len: usize) -> usize {
        let last = len.saturating_sub(1);
        match self {
            Step::First => 0,
            Step::Last => last,
            Step::By(n) => at.saturating_add_signed(n).min(last),
        }
    }
}

/// Move the selection of the list on screen. Every tab draws one.
fn move_selection(app: &mut App, step: Step) {
    if app.view != ViewMode::Full || app.active_tab == TabId::Files {
        let list = files::selectable(app);
        let at = files::position(app, &list);
        if let Some(next) = list.get(step.from(at, list.len())) {
            app.files.sel = Some(next.clone());
        }
        return;
    }
    let drives = match app.active_tab {
        TabId::Overview | TabId::Insights => {
            app.finding = step.from(app.finding, app.model.findings.len());
            return;
        }
        TabId::Volumes => {
            let next = step.from(app.selected_volume(), app.model.volumes.len());
            app.volume = app.model.volumes.get(next).map(|v| v.mounts[0].clone());
            return;
        }
        TabId::Io => tabs::io::order(app),
        _ => app.model.worst_first(),
    };
    let at = app
        .selected_drive(&drives)
        .and_then(|s| drives.iter().position(|d| d.name == s.name));
    let next = drives.get(step.from(at.unwrap_or(0), drives.len()));
    app.drive = next.map(|d| d.name.clone());
}

/// Enter: go to where the selected thing is explained.
fn open(app: &mut App) {
    if app.view != ViewMode::Full || app.active_tab == TabId::Files {
        app.files.detail = !app.files.detail && !files::selectable(app).is_empty();
        return;
    }
    match app.active_tab {
        TabId::Overview | TabId::Insights => {
            let at = app.finding.min(app.model.findings.len().saturating_sub(1));
            let Some(target) = app.model.findings.get(at).map(|i| i.target.clone()) else {
                return;
            };
            app.active_tab = target.tab();
            match target {
                Target::Drive(d) | Target::Io(d) => app.drive = Some(d),
                Target::Volume(v) => app.volume = Some(v),
                Target::Volumes => {}
            }
        }
        TabId::Drives => app.raw_open = !app.raw_open,
        TabId::Volumes => {
            let v = app.model.volumes.get(app.selected_volume());
            let under = v.and_then(|v| v.disks().first().map(|d| d.to_string()));
            if under.is_some() {
                app.drive = under;
                app.active_tab = TabId::Drives;
            }
        }
        TabId::Io => {
            app.drive = app
                .selected_drive(&tabs::io::order(app))
                .map(|d| d.name.clone());
            app.active_tab = TabId::Drives;
        }
        TabId::Files => {}
    }
}

// Settings modal: how many rows in the dialog. Kept as a constant so
// `handle_settings_key` and `draw_settings_overlay` agree on the bounds.
const SETTINGS_ROWS: usize = 12;
// Below this index, rows are toggles (column visibility bitflags);
// at or above, rows are cycle setters (temp unit, SMART interval, theme).
const SETTINGS_FIRST_CYCLE: usize = 5;

/// How long "Saved to …" stays in the settings footer.
const SETTINGS_STATUS_SECS: u64 = 5;

/// Where `S` writes: the file the settings came from, else the default
/// location.
fn settings_save_path(app: &App) -> Option<PathBuf> {
    if app.no_config {
        return None;
    }
    app.config_source
        .clone()
        .or_else(crate::config::config_path)
}

/// `S` in the settings overlay: write what the overlay shows into the
/// config file, as netwatch does.
fn save_settings(app: &mut App) {
    let Some(path) = settings_save_path(app) else {
        let why = if app.no_config {
            "\u{2717} Not saved: started with --no-config"
        } else {
            "\u{2717} Save failed: no config location (set DISKWATCH_CONFIG)"
        };
        app.settings_status = Some((why.into(), Instant::now()));
        return;
    };
    let values = crate::config::OverlaySettings {
        theme: crate::ui::theme::name(),
        graph: crate::ui::graph::name(),
        graph_fade: crate::ui::graph::fade_enabled(),
        view: app.view,
        smart_interval_secs: app.smart_interval_secs,
        refresh_interval_ms: app.refresh_interval_ms,
        temp_unit: app.temp_unit,
        columns: app.visible_columns,
    }
    .values();
    let status = match crate::config::save_values(&path, &values) {
        Ok(()) => {
            let msg = format!("\u{2713} Saved to {}", tilde(&path));
            app.config_source = Some(path);
            msg
        }
        Err(e) => format!("\u{2717} Save failed: {e}"),
    };
    app.settings_status = Some((status, Instant::now()));
}

fn handle_settings_key(app: &mut App, key: KeyCode) {
    match key {
        KeyCode::Char('S') => save_settings(app),
        KeyCode::Esc | KeyCode::Char(',') | KeyCode::Char('q') => {
            app.show_settings = false;
        }
        KeyCode::Up | KeyCode::Char('k') => {
            if app.settings_cursor == 0 {
                app.settings_cursor = SETTINGS_ROWS - 1;
            } else {
                app.settings_cursor -= 1;
            }
        }
        KeyCode::Down | KeyCode::Char('j') => {
            app.settings_cursor = (app.settings_cursor + 1) % SETTINGS_ROWS;
        }
        KeyCode::Char(' ') | KeyCode::Enter => {
            // Toggle if the row is a column flag, cycle if it's the
            // temp-unit or SMART-interval row.
            match app.settings_cursor {
                // Column visibility toggles — rows 0..5.
                0 => app.visible_columns.toggle(VisibleColumns::SIZE),
                1 => app.visible_columns.toggle(VisibleColumns::FREE),
                2 => app.visible_columns.toggle(VisibleColumns::USED_PCT),
                3 => app.visible_columns.toggle(VisibleColumns::TEMP),
                4 => app.visible_columns.toggle(VisibleColumns::SMART),
                // Cycling setters — rows 5 and 6.
                5 => {
                    app.temp_unit = app.temp_unit.next();
                }
                6 => {
                    // Cycle SMART interval through the four preset
                    // buckets. Used `r` key for "force refresh" and
                    // `+`/`-` to nudge — this is the third dial.
                    let current = app.smart_interval_secs;
                    let presets = [10u64, 30, 60, 300];
                    let next = presets
                        .iter()
                        .find(|&&p| p > current)
                        .copied()
                        .unwrap_or(presets[0]);
                    app.smart_interval_secs = next;
                    app.smart_interval_label = format_smart_label(next);
                    app.smart.set_interval(Duration::from_secs(next));
                    app.smart_refresh_requested = true;
                }
                7 => {
                    // Cycle the refresh cadence through the presets,
                    // wrapping. Governs how often on-screen usage figures
                    // (device %, filesystem/volume tables) refresh — the io
                    // throughput graphs sample at their own fixed rate
                    // regardless, since a graph column has a defined width
                    // in time and slowing that would change what the graph
                    // means, not just how often the screen redraws.
                    let current = app.refresh_interval_ms;
                    let next = REFRESH_INTERVAL_PRESETS_MS
                        .iter()
                        .find(|&&p| p > current)
                        .copied()
                        .unwrap_or(REFRESH_INTERVAL_PRESETS_MS[0]);
                    app.refresh_interval_ms = next;
                }
                8 => {
                    // Theme lives in a global rather than on App, so the
                    // palette accessors can read it without threading a
                    // reference through every render fn. Nothing to store
                    // here — the next draw picks it up.
                    crate::ui::theme::cycle();
                }
                // The same cycle `V` walks, reachable for anyone who found
                // the views through the menu rather than the keybinding.
                // The overlay stays open across the switch, so the next
                // press keeps cycling and you can see each view behind it.
                9 => app.view = app.view.next(),
                // Graph style and fade live in the same kind of global as
                // the theme, for the same reason.
                10 => {
                    crate::ui::graph::cycle();
                }
                11 => {
                    crate::ui::graph::toggle_fade();
                }
                _ => {}
            }
        }
        _ => {}
    }
}

fn cycle_tab(app: &mut App, delta: i32) {
    let cur = ALL_TABS
        .iter()
        .position(|t| *t == app.active_tab)
        .unwrap_or(0);
    let n = ALL_TABS.len() as i32;
    let next = ((cur as i32 + delta) % n + n) % n;
    app.active_tab = ALL_TABS[next as usize];
}

fn format_smart_label(secs: u64) -> String {
    if secs < 60 {
        format!("{}s", secs)
    } else if secs < 3600 {
        format!("{}m", secs / 60)
    } else {
        format!("{}h", secs / 3600)
    }
}

/// "250ms", "1s", "1.5s" — whichever reads more naturally at that size.
fn format_refresh_label(ms: u64) -> String {
    if ms < 1000 {
        return format!("{ms}ms");
    }
    let secs = ms as f64 / 1000.0;
    if ms.is_multiple_of(1000) {
        format!("{}s", ms / 1000)
    } else {
        format!("{secs:.1}s")
    }
}

fn draw(f: &mut ratatui::Frame, app: &mut App) {
    app.last_area = f.area();
    app.refresh_model();
    draw_inner(f, app);
    crate::sanitize::scrub_buffer(f.buffer_mut());
}

fn draw_inner(f: &mut ratatui::Frame, app: &App) {
    // Some terminals report 0×0 for the first frame after the alternate
    // screen opens, and ratatui panics on drawing into that.
    let full = f.area();
    if full.width == 0 || full.height == 0 {
        return;
    }
    f.render_widget(
        Paragraph::new("").style(Style::default().bg(p::bg()).fg(p::fg())),
        full,
    );
    let buf = f.buffer_mut();
    match app.view {
        ViewMode::Lite => crate::ui::lite::draw(buf, full, app),
        ViewMode::Dense => crate::ui::dense::draw(buf, full, app),
        ViewMode::Full if full.width < FULL_MIN_W || full.height < FULL_MIN_H => {
            draw_too_small(f, full);
            return;
        }
        ViewMode::Full => {
            chrome::header(buf, full, app);
            chrome::tabs(buf, full, app);
            chrome::verdict(buf, full, 2, app, Some(app.active_tab));
            let content = Rect {
                y: full.y + 3,
                height: full.height - 4,
                ..full
            };
            tabs::draw(buf, content, app);
            chrome::footer(buf, full, &tabs::keys(app));
        }
    }
    if app.show_settings {
        draw_settings_overlay(f, full, app);
    }
    if app.show_help {
        chrome::help(f.buffer_mut(), full, app.view);
    }
}

/// The smallest terminal the full view lays out in: four rows of header and
/// footer leave eight for a tab. Below it the view says so instead of
/// drawing a clipped tab, as netwatch's dense view does. Lite and Dense have
/// no floor.
const FULL_MIN_W: u16 = 40;
const FULL_MIN_H: u16 = 12;

fn draw_too_small(f: &mut ratatui::Frame, area: Rect) {
    use ratatui::text::Line;
    use ratatui::widgets::Wrap;
    let text = vec![
        Line::styled(
            "terminal too small for the full view",
            Style::default().fg(p::yellow()),
        ),
        Line::styled(
            format!(
                "need {FULL_MIN_W}\u{d7}{FULL_MIN_H}, have {}\u{d7}{}",
                area.width, area.height
            ),
            Style::default().fg(p::dim()),
        ),
        Line::styled("V switches view, q quits", Style::default().fg(p::dim())),
    ];
    f.render_widget(
        Paragraph::new(text)
            .style(Style::default().bg(p::bg()))
            .wrap(Wrap { trim: true }),
        area,
    );
}

/// Popup width, and the columns the row renderer gives to the label.
/// The value gets whatever is left, which is why several values below are
/// written tersely — see `settings_values_fit_their_column`.
const SETTINGS_POPUP_W: u16 = 60;
const SETTINGS_LABEL_W: u16 = 38;
/// Columns the cursor marker occupies (`" > "` / `"   "`).
const SETTINGS_MARKER_W: u16 = 3;

/// Columns a settings row's *value* may occupy before the renderer
/// truncates it mid-word. Two borders eat 2 of the popup width.
const fn settings_value_w() -> u16 {
    SETTINGS_POPUP_W - 2 - SETTINGS_MARKER_W - SETTINGS_LABEL_W
}

/// The settings rows, as (label, value) pairs. Extracted from the
/// renderer so the value-width constraint can be asserted in a test
/// instead of restated as a comment on every row that has to respect it.
fn settings_rows(app: &App) -> Vec<(&'static str, String)> {
    let on = "[x]";
    let off = "[ ]";
    vec![
        (
            "Volumes: SIZE column",
            (if app.visible_columns.contains(VisibleColumns::SIZE) {
                on
            } else {
                off
            })
            .to_string(),
        ),
        (
            "Volumes: FREE column",
            (if app.visible_columns.contains(VisibleColumns::FREE) {
                on
            } else {
                off
            })
            .to_string(),
        ),
        (
            "Volumes: FULL column",
            (if app.visible_columns.contains(VisibleColumns::USED_PCT) {
                on
            } else {
                off
            })
            .to_string(),
        ),
        (
            "Overview, drives: TEMP column",
            (if app.visible_columns.contains(VisibleColumns::TEMP) {
                on
            } else {
                off
            })
            .to_string(),
        ),
        (
            "Overview, drives: HEALTH column",
            (if app.visible_columns.contains(VisibleColumns::SMART) {
                on
            } else {
                off
            })
            .to_string(),
        ),
        ("Temperature unit", app.temp_unit.label().to_string()),
        (
            "SMART poll interval",
            // "(r refreshes now)" overran the 17-column value slot and
            // rendered as "(r refreshes n". Same constraint as the Theme
            // and Graph fade rows below.
            format!("{} (r refreshes)", app.smart_interval_label),
        ),
        (
            "Refresh speed",
            format_refresh_label(app.refresh_interval_ms),
        ),
        (
            // Value stays a bare name: the popup is 60 cols and the row
            // renderer truncates, so an explanatory parenthetical here
            // gets cut off mid-word. What `terminal` means is documented
            // in the README and `--help`.
            "Theme",
            crate::ui::theme::name().to_string(),
        ),
        // Value is the bare name, matching `VIEW_MODE_NAMES` and the
        // `--lite` / `--dense` flags, so what the menu says is what the CLI
        // takes. `V` walks the same list.
        ("View", app.view.name().to_string()),
        ("Graph style", crate::ui::graph::name().to_string()),
        (
            "Graph fade (btop gradient)",
            if crate::ui::graph::fade_enabled() {
                "on".to_string()
            } else {
                "off".to_string()
            },
        ),
    ]
}

/// Shorten a path for display by folding `$HOME` back to `~`. The overlay
/// is 60 columns wide and truncates, and a home-relative config path is
/// both shorter and more recognisable than the absolute one.
pub fn tilde(path: &std::path::Path) -> String {
    let display = path.display().to_string();
    let Some(home) = std::env::var_os("HOME") else {
        return display;
    };
    let home = std::path::PathBuf::from(home).display().to_string();
    if home.is_empty() {
        return display;
    }
    match display.strip_prefix(&home) {
        Some(rest) => format!("~{rest}"),
        None => display,
    }
}

/// The lines under the settings list. The overlay's whole job is to change
/// settings, so it has to answer the obvious next question — how do I keep
/// these? — and report a config file it couldn't fully read, which is
/// otherwise only visible in stderr the alternate screen has covered.
fn settings_footer(app: &App) -> Vec<String> {
    let fresh = app
        .settings_status
        .as_ref()
        .filter(|(_, at)| at.elapsed() < Duration::from_secs(SETTINGS_STATUS_SECS));
    let mut out = vec![match (fresh, settings_save_path(app)) {
        (Some((msg, _)), _) => format!("  {msg}"),
        (None, Some(path)) => format!("  S saves to {}", tilde(&path)),
        (None, None) if app.no_config => {
            "  changes last for this session (--no-config)".to_string()
        }
        (None, None) => "  changes last for this session (no config location)".to_string(),
    }];
    if !app.config_warnings.is_empty() {
        out.push(format!(
            "  config: {} problem(s) — `diskwatch --diag` lists them",
            app.config_warnings.len()
        ));
    }
    out
}

fn draw_settings_overlay(f: &mut ratatui::Frame, area: Rect, app: &App) {
    use ratatui::style::Modifier;
    use ratatui::text::{Line, Span};
    use ratatui::widgets::{Block, Borders, Clear, Paragraph};

    // Same defensive guard as the help overlay — ratatui 0.29 panics on
    // 0×0 areas. See comment in `draw()`.
    if area.width < 4 || area.height < 4 {
        return;
    }

    let footer = settings_footer(app);
    let popup_w = SETTINGS_POPUP_W.min(area.width.saturating_sub(4));
    // header + blank + rows + blank + footer, inside a 1-cell border:
    // SETTINGS_ROWS + 5 content lines plus one per footer line.
    let popup_h =
        (SETTINGS_ROWS as u16 + 5 + footer.len() as u16).min(area.height.saturating_sub(4));
    let x = area.x + (area.width.saturating_sub(popup_w)) / 2;
    let y = area.y + (area.height.saturating_sub(popup_h)) / 2;
    let popup = Rect {
        x,
        y,
        width: popup_w,
        height: popup_h,
    };
    if popup.width == 0 || popup.height == 0 {
        return;
    }

    f.render_widget(Clear, popup);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(ratatui::widgets::BorderType::Rounded)
        .border_style(Style::default().fg(p::faint()))
        .title(Span::styled(
            " diskwatch settings ",
            Style::default()
                .fg(p::strong())
                .add_modifier(Modifier::BOLD),
        ))
        .style(Style::default().bg(p::bg()));
    let inner = block.inner(popup);
    f.render_widget(block, popup);

    let rows = settings_rows(app);

    let mut lines: Vec<Line> = Vec::new();
    lines.push(Line::from(Span::styled(
        "  Move: ↑ ↓   Toggle: Space / Enter   Save: S   Close: Esc / , / q",
        Style::default().fg(p::dim()),
    )));
    lines.push(Line::from(""));
    for (i, (label, value)) in rows.iter().enumerate() {
        // Both forms are padded to SETTINGS_MARKER_W so the value-column
        // arithmetic in `settings_value_w` stays true of what's drawn.
        let marker = format!(
            "{:^width$}",
            if i == app.settings_cursor { ">" } else { "" },
            width = SETTINGS_MARKER_W as usize
        );
        let is_cycle = i >= SETTINGS_FIRST_CYCLE;
        let label_color = p::fg();
        let value_color = if is_cycle {
            p::strong()
        } else if value.contains("[x]") {
            p::green()
        } else {
            p::dim()
        };
        let marker_color = if i == app.settings_cursor {
            p::strong()
        } else {
            p::dim()
        };
        lines.push(Line::from(vec![
            Span::styled(marker, Style::default().fg(marker_color)),
            Span::styled(
                format!("{:<width$}", label, width = SETTINGS_LABEL_W as usize),
                Style::default().fg(label_color),
            ),
            // Belt and braces: `settings_values_fit_their_column` keeps
            // values inside the budget, but if one ever escapes it,
            // degrade to a visible ellipsis rather than a silent shear
            // that reads as a typo.
            Span::styled(
                crate::ui::format::cut_end(value, settings_value_w() as usize),
                Style::default().fg(value_color),
            ),
        ]));
    }
    lines.push(Line::from(""));
    for (i, text) in footer.iter().enumerate() {
        // The warnings line is last and is the only one that reports a
        // problem, so it is the only one that gets a problem's color.
        let color = if i + 1 == footer.len() && !app.config_warnings.is_empty() {
            p::red()
        } else {
            p::dim()
        };
        lines.push(Line::from(Span::styled(
            crate::ui::format::cut_end(text, popup_w.saturating_sub(2) as usize),
            Style::default().fg(color),
        )));
    }

    f.render_widget(Paragraph::new(lines), inner);
}

fn read_host() -> HostInfo {
    HostInfo {
        hostname: System::host_name().unwrap_or_else(|| "localhost".to_string()),
        uptime_secs: System::uptime(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::insights::tests::nas;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;

    /// Note `path` as changing `rate` times a second.
    fn touch(app: &App, path: &str, rate: f64, history: Vec<f64>) {
        let path = PathBuf::from(path);
        app.hot_files.state.lock().unwrap().activity.insert(
            path.clone(),
            collect::hot_files::FileActivity {
                path,
                events_per_sec: rate,
                pending: 0,
                total_events: 777,
                last_kind: collect::hot_files::ActivityKind::Modified,
                last_seen: Instant::now(),
                pushed: history.len() as u64,
                history: history.into(),
            },
        );
    }

    /// A machine with trouble, history and files, so every panel has
    /// something in it.
    fn busy() -> App {
        let mut app = nas();
        app.filesystems[0].used_bytes = 960;
        app.filesystems[0].avail_bytes = 40;
        app.devices[1].smart_ok = Some(false);
        for i in 0..12 {
            touch(
                &app,
                &format!("/srv/data/file-{i}.log"),
                12.0 - i as f64,
                vec![3.0; 40],
            );
        }
        let write = collect::processes::Program {
            write_bps: vec![2e6; 60].into(),
            pids: vec![1, 2],
        };
        app.processes.programs.insert("restic".into(), write);
        app
    }

    fn screen(app: &mut App, w: u16, h: u16) -> Buffer {
        let mut term = Terminal::new(TestBackend::new(w, h)).expect("terminal");
        term.draw(|f| super::draw(f, app)).expect("draw");
        term.backend().buffer().clone()
    }

    fn lines(buf: &Buffer) -> Vec<String> {
        let w = buf.area.width as usize;
        let cells: Vec<&str> = buf.content.iter().map(|c| c.symbol()).collect();
        cells.chunks(w).map(|r| r.concat()).collect()
    }

    fn text(app: &mut App, w: u16, h: u16) -> String {
        lines(&screen(app, w, h)).join("\n")
    }

    fn press(app: &mut App, keys: &str) {
        for c in keys.chars() {
            handle_key(app, KeyCode::Char(c));
        }
    }

    #[test]
    fn every_tab_answers_to_its_number() {
        let mut app = nas();
        for (key, tab) in [
            ("2", TabId::Drives),
            ("3", TabId::Volumes),
            ("4", TabId::Io),
            ("5", TabId::Files),
            ("6", TabId::Insights),
            ("1", TabId::Overview),
        ] {
            press(&mut app, key);
            assert_eq!(app.active_tab, tab, "{key}");
        }
        // There is no seventh tab, and nothing happens on the way to it.
        for key in ["7", "8", "9"] {
            press(&mut app, key);
            assert_eq!(app.active_tab, TabId::Overview, "{key}");
        }
    }

    /// Issue #13: left, right, h and l reach every tab from every tab, wrap
    /// at both ends, and leave each list's selection alone.
    #[test]
    fn left_right_cycle_all_tabs_without_moving_selections() {
        let mut app = busy();
        app.drive = Some("nvme0n1".into());
        app.volume = Some("/".into());
        app.finding = 1;
        for (key, direction) in [
            (KeyCode::Right, 1isize),
            (KeyCode::Left, -1),
            (KeyCode::Char('l'), 1),
            (KeyCode::Char('h'), -1),
        ] {
            app.active_tab = ALL_TABS[0];
            for step in 1..=ALL_TABS.len() * 2 {
                handle_key(&mut app, key);
                let index = (step as isize * direction).rem_euclid(ALL_TABS.len() as isize);
                assert_eq!(app.active_tab, ALL_TABS[index as usize], "{key:?} {step}");
            }
        }
        assert_eq!(app.drive.as_deref(), Some("nvme0n1"));
        assert_eq!(app.volume.as_deref(), Some("/"));
        assert_eq!((app.finding, app.files.sel), (1, None));
    }

    #[test]
    fn up_and_down_move_only_the_list_on_screen() {
        let mut app = busy();
        app.active_tab = TabId::Volumes;
        handle_key(&mut app, KeyCode::Down);
        assert_eq!(app.volume.as_deref(), Some("/"));
        assert_eq!((app.drive.as_deref(), app.finding), (None, 0));

        app.active_tab = TabId::Files;
        let list = files::selectable(&app);
        handle_key(&mut app, KeyCode::Down);
        assert_eq!(app.files.sel, Some(list[1].clone()));
        handle_key(&mut app, KeyCode::End);
        handle_key(&mut app, KeyCode::Down);
        assert_eq!(app.files.sel, list.last().cloned());
        assert_eq!(app.drive, None);

        // The failing drive is first here, whatever order it's found in.
        app.active_tab = TabId::Drives;
        handle_key(&mut app, KeyCode::Down);
        assert!(app.drive.is_some() && app.drive.as_deref() != Some("sdb"));
        handle_key(&mut app, KeyCode::Up);
        assert_eq!(app.drive.as_deref(), Some("sdb"));
    }

    #[test]
    fn a_selection_stays_on_its_file_when_the_order_changes() {
        let mut app = nas();
        touch(&app, "/srv/a.log", 9.0, vec![]);
        touch(&app, "/srv/b.log", 5.0, vec![]);
        app.active_tab = TabId::Files;
        app.refresh_model();
        let list = files::selectable(&app);
        app.files.sel = Some(list[1].clone());
        touch(&app, "/srv/b.log", 50.0, vec![]);
        app.refresh_model();
        let list = files::selectable(&app);
        assert_eq!(files::position(&app, &list), 0);
    }

    #[test]
    fn enter_goes_to_the_drive_or_volume_behind_a_finding() {
        let mut app = busy();
        app.refresh_model();
        for i in 0..app.model.findings.len() {
            app.active_tab = TabId::Overview;
            app.finding = i;
            let target = app.model.findings[i].target.clone();
            handle_key(&mut app, KeyCode::Enter);
            assert_eq!(app.active_tab, target.tab());
            match target {
                Target::Drive(d) | Target::Io(d) => assert_eq!(app.drive, Some(d)),
                Target::Volume(v) => assert_eq!(app.volume, Some(v)),
                Target::Volumes => {}
            }
        }
        // From a volume, to the drive under it.
        app.active_tab = TabId::Volumes;
        app.volume = Some("/".into());
        handle_key(&mut app, KeyCode::Enter);
        assert_eq!(app.active_tab, TabId::Drives);
        assert_eq!(app.drive.as_deref(), Some("nvme0n1"));
    }

    #[test]
    fn the_trouble_is_on_every_screen() {
        trouble_shows_everywhere(busy());
    }

    /// A Mac in CI had a name this long, and in Dense at 80 columns it left
    /// no room to say what was wrong.
    #[test]
    fn a_long_host_name_does_not_push_the_trouble_off() {
        let mut app = busy();
        app.host.hostname =
            "rack22-bm204-0a1b2c3d-115a-4cad-8807-0a1b2c3d4e5f-0A1B2C3D4E5F.local".into();
        trouble_shows_everywhere(app);
        let mut app = busy();
        app.host.hostname = "storage-1.a-long-domain.example.com".into();
        app.view = ViewMode::Dense;
        let out = text(&mut app, 80, 24);
        let top = out.lines().next().unwrap();
        assert!(top.contains("storage-1  "), "{top}");
    }

    fn trouble_shows_everywhere(mut app: App) {
        for (view, w, h) in [
            (ViewMode::Full, 150, 42),
            (ViewMode::Full, 80, 24),
            (ViewMode::Lite, 80, 24),
            (ViewMode::Dense, 80, 24),
            (ViewMode::Dense, 171, 41),
        ] {
            app.view = view;
            for tab in ALL_TABS {
                app.active_tab = *tab;
                let out = text(&mut app, w, h);
                let top: String = out.lines().take(3).collect();
                assert!(
                    top.contains("sdb") || top.contains("/srv"),
                    "{view:?} {tab:?} {w}x{h}:\n{out}"
                );
            }
        }
    }

    /// Boxes run down to the footer at every size, and the footer is the
    /// last row.
    #[test]
    fn no_tab_leaves_rows_empty_above_the_footer() {
        for (w, h) in [(80, 24), (100, 30), (145, 42), (171, 41), (200, 60)] {
            for fixture in [nas as fn() -> App, busy] {
                let mut app = fixture();
                for tab in ALL_TABS {
                    app.active_tab = *tab;
                    let out = lines(&screen(&mut app, w, h));
                    // IO has a line of its own under the boxes.
                    let above = out.len() - if *tab == TabId::Io { 3 } else { 2 };
                    assert!(
                        out[above].contains('\u{2570}'),
                        "{tab:?} {w}x{h}:\n{}",
                        out.join("\n")
                    );
                    assert!(out.last().unwrap().contains("quit"), "{tab:?} {w}x{h}");
                }
            }
        }
    }

    #[test]
    fn dense_and_lite_ignore_tab_numbers() {
        let mut app = busy();
        app.view = ViewMode::Lite;
        press(&mut app, "3");
        assert_eq!((app.active_tab, app.zoomed), (TabId::Overview, None));
        press(&mut app, "L");
        assert_eq!(app.view, ViewMode::Full);
        press(&mut app, "L");
        assert_eq!(app.view, ViewMode::Lite);

        app.view = ViewMode::Dense;
        press(&mut app, "4");
        assert_eq!((app.active_tab, app.zoomed), (TabId::Overview, Some(4)));
        press(&mut app, "1");
        assert_eq!(app.zoomed, Some(1), "another number switches box");
        press(&mut app, "1");
        assert_eq!(app.zoomed, None);
    }

    #[test]
    fn typing_a_filter_takes_every_letter() {
        for view in [ViewMode::Full, ViewMode::Lite, ViewMode::Dense] {
            let mut app = busy();
            app.view = view;
            let sort = app.files.sort;
            press(&mut app, "/pqs1V");
            assert_eq!(app.filter, "pqs1V");
            assert_eq!((app.live, app.view), (LiveState::Live, view));
            assert_eq!(app.files.sort, sort);
            assert!(!app.should_quit);
            handle_key(&mut app, KeyCode::Esc);
            assert!(app.filter.is_empty() && !app.filter_input && !app.should_quit);
        }
    }

    #[test]
    fn matches_are_listed_while_the_filter_is_typed() {
        for view in [ViewMode::Full, ViewMode::Lite, ViewMode::Dense] {
            let mut app = nas();
            for n in ["atlas-access.log", "atlas-error.log", "other.db"] {
                touch(&app, &format!("/srv/{n}"), 3.0, vec![]);
            }
            app.view = view;
            press(&mut app, "/atlas");
            assert!(app.filter_input, "still typing");
            let out = text(&mut app, 140, 46);
            assert!(out.contains("/ atlas"), "{view:?}: the prompt is gone");
            assert!(out.contains("atlas-access.log"), "{view:?}\n{out}");
            assert!(out.contains("atlas-error.log"), "{view:?}\n{out}");
            assert!(!out.contains("other.db"), "{view:?}\n{out}");
        }
    }

    #[test]
    fn esc_closes_one_thing_at_a_time_then_quits() {
        let mut app = busy();
        app.view = ViewMode::Dense;
        app.filter = "file".into();
        press(&mut app, "6");
        handle_key(&mut app, KeyCode::Enter);
        assert!(app.files.detail);

        handle_key(&mut app, KeyCode::Esc);
        assert!(!app.files.detail && !app.filter.is_empty());
        handle_key(&mut app, KeyCode::Esc);
        assert!(app.filter.is_empty() && app.zoomed.is_some());
        handle_key(&mut app, KeyCode::Esc);
        assert!(app.zoomed.is_none() && !app.should_quit);
        handle_key(&mut app, KeyCode::Esc);
        assert!(app.should_quit);
    }

    /// Each key a footer offers has to do something on that screen.
    #[test]
    fn every_key_in_a_footer_works() {
        let state = |a: &App| {
            format!(
                "{:?} {:?} {:?} {} {:?} {:?} {:?} {} {} {} {} {} {}",
                a.active_tab,
                a.view,
                a.live,
                a.finding,
                a.drive,
                a.volume,
                a.files,
                a.raw_open,
                a.filter_input,
                a.show_settings,
                a.show_help,
                a.smart_refresh_requested,
                a.io_sort.label(),
            )
        };
        for tab in ALL_TABS {
            let mut app = busy();
            app.active_tab = *tab;
            app.refresh_model();
            for (key, what) in tabs::keys(&app) {
                let code = match key {
                    "\u{2191}\u{2193}" => KeyCode::Down,
                    "\u{2190}\u{2192}" => KeyCode::Right,
                    "Enter" => KeyCode::Enter,
                    k => KeyCode::Char(k.chars().next().unwrap()),
                };
                let mut app = busy();
                app.active_tab = *tab;
                app.refresh_model();
                let before = state(&app);
                handle_key(&mut app, code);
                assert_ne!(before, state(&app), "{tab:?}: {key} {what}");
            }
        }
    }

    /// A file name is the one string on screen any local user can choose,
    /// and some people run this as root.
    #[test]
    fn hostile_file_names_never_reach_a_cell() {
        let hostile = "evil\u{1b}[31mRED\u{1b}]0;pwned\u{7}\u{202E}.log";
        for view in [ViewMode::Full, ViewMode::Lite, ViewMode::Dense] {
            let mut app = nas();
            touch(&app, &format!("/srv/{hostile}"), 9.0, vec![]);
            app.view = view;
            for tab in ALL_TABS {
                app.active_tab = *tab;
                for detail in [false, true] {
                    app.files.detail = detail;
                    let buf = screen(&mut app, 170, 44);
                    assert!(crate::sanitize::is_clean(&buf), "{view:?} {tab:?}");
                }
            }
            app.active_tab = TabId::Files;
            let out = text(&mut app, 170, 44);
            assert!(out.contains("evil"), "{view:?} should still show the file");
        }
    }

    #[test]
    fn a_files_graph_follows_its_history() {
        for view in [ViewMode::Full, ViewMode::Lite, ViewMode::Dense] {
            let row = |level: f64| {
                let mut app = nas();
                touch(&app, "/srv/drawn-row.log", 5.0, vec![level; 300]);
                app.view = view;
                app.active_tab = TabId::Files;
                let all = lines(&screen(&mut app, 170, 44));
                all.into_iter()
                    .find(|l| l.contains("drawn-row.log"))
                    .unwrap_or_default()
            };
            let quiet = row(0.0);
            assert!(!quiet.is_empty(), "{view:?} should draw the row");
            assert_ne!(quiet, row(150.0), "{view:?} ignored the history");
        }
    }

    /// Dense once drew `日本語のファイル名テスト.log` as `日           log`. The
    /// column after a name starts at the same cell on every row.
    #[test]
    fn wide_file_names_keep_the_columns_aligned() {
        let names = [
            "plain-name.log",
            "日本語のファイル名テスト.log",
            "😀🎉 party.log",
        ];
        for view in [ViewMode::Full, ViewMode::Dense, ViewMode::Lite] {
            let mut app = nas();
            for n in names {
                touch(&app, &format!("/srv/{n}"), 777.0, vec![]);
            }
            app.view = view;
            app.active_tab = TabId::Files;
            let buf = screen(&mut app, 170, 44);
            let is_777 = |x: u16, y: u16| (0..3).all(|i| buf[(x + i, y)].symbol() == "7");
            let at: Vec<u16> = (0..buf.area.height)
                .filter_map(|y| (0..buf.area.width - 3).find(|x| is_777(*x, y)))
                .collect();
            assert_eq!(at.len(), 3, "{view:?}: a row lost its rate");
            assert!(at.windows(2).all(|w| w[0] == w[1]), "{view:?}: {at:?}");
        }
    }

    #[test]
    fn a_drive_nobody_read_is_never_called_good() {
        let mut app = nas();
        app.devices[0].smart_ok = None;
        app.active_tab = TabId::Drives;
        app.drive = Some("sda".into());
        let out = text(&mut app, 150, 42);
        assert!(out.contains("Its health isn't known."), "{out}");
        assert!(!out.contains("Nothing wrong with this drive"), "{out}");
    }

    #[test]
    fn settings_rows_match_their_action_dispatch() {
        // The overlay builds its row list in one place and dispatches on
        // the cursor index in another. If they drift, the last rows
        // become unreachable — silently, because the cursor still moves
        // over them. This pins the two together.
        let app = App::new(TabId::Overview, ViewMode::Full);
        let backend = TestBackend::new(130, 36);
        let mut term = Terminal::new(backend).expect("terminal");
        term.draw(|f| super::draw_settings_overlay(f, Rect::new(0, 0, 130, 36), &app))
            .expect("draw");

        // Every index the cursor can reach must do something. `handle_
        // settings_key` is the only place that knows, so exercise it:
        // Space on the last row has to change observable state.
        let mut app = App::new(TabId::Overview, ViewMode::Full);
        app.settings_cursor = SETTINGS_ROWS - 1;
        let before = crate::ui::graph::fade_enabled();
        handle_settings_key(&mut app, KeyCode::Char(' '));
        assert_ne!(
            crate::ui::graph::fade_enabled(),
            before,
            "the last settings row is unreachable — SETTINGS_ROWS and the \
             dispatch arms have drifted apart"
        );
        // Leave the global as we found it.
        crate::ui::graph::set_fade(before);
    }

    /// The overlay is where someone goes to change a setting, so it has to
    /// answer "how do I keep this?" — and report a config file it could not
    /// fully read, which otherwise only exists in stderr the alternate
    /// screen has already covered.
    #[test]
    fn the_settings_overlay_names_the_config_file_and_its_problems() {
        let mut app = App::new(TabId::Overview, ViewMode::Full);
        app.show_settings = true;

        // No config file yet: point at the flag that makes one.
        let render = |app: &App| {
            let backend = TestBackend::new(130, 40);
            let mut term = Terminal::new(backend).expect("terminal");
            term.draw(|f| super::draw_settings_overlay(f, Rect::new(0, 0, 130, 40), app))
                .expect("draw");
            let buf = term.backend().buffer().clone();
            (0..buf.area.height)
                .map(|y| {
                    (0..buf.area.width)
                        .map(|x| buf[(x, y)].symbol())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("\n")
        };

        let out = render(&app);
        assert!(
            out.contains("S saves to"),
            "with no config file the overlay should say where S writes"
        );

        app.config_source = Some(std::path::PathBuf::from("/etc/diskwatch/config.toml"));
        app.config_warnings = vec!["line 3: unknown key \"colours\"".to_string()];
        let out = render(&app);
        assert!(
            out.contains("S saves to /etc/diskwatch/config.toml"),
            "S writes back to the file the settings came from"
        );
        assert!(
            out.contains("1 problem"),
            "a config warning has to be visible somewhere the user will look"
        );
        // The popup grows with the footer; if the height math drifts, the
        // last line falls outside the border and vanishes silently.
        assert!(
            out.contains("--diag"),
            "the last footer line was clipped by the popup border"
        );
    }

    #[test]
    fn settings_values_fit_their_column() {
        // The row renderer pads the label to a fixed width and lets the
        // value take the rest, with no wrapping — an over-long value is
        // silently sheared mid-word. This shipped that way on the SMART
        // row ("5m (r refreshes n") and nothing caught it, so pin it.
        let mut app = App::new(TabId::Overview, ViewMode::Full);
        let budget = settings_value_w() as usize;

        // Exercise the states that produce the longest values: the
        // widest temperature unit, every theme, and both fade states.
        let _theme = crate::ui::theme::exclusive_theme("dark");
        for theme in crate::ui::theme::THEME_NAMES {
            crate::ui::theme::set_by_name(theme);
            for unit in [TempUnit::Celsius, TempUnit::Fahrenheit] {
                app.temp_unit = unit;
                for fade in [true, false] {
                    crate::ui::graph::set_fade(fade);
                    for (label, value) in settings_rows(&app) {
                        assert!(
                            value.chars().count() <= budget,
                            "settings value {value:?} for {label:?} is {} cols, \
                             but the column is {budget} — it will render truncated",
                            value.chars().count()
                        );
                    }
                }
            }
        }
        crate::ui::theme::set_by_name("dark");
        crate::ui::graph::set_fade(false);
    }

    #[test]
    fn settings_row_count_matches_the_rendered_rows() {
        // SETTINGS_ROWS drives cursor bounds and popup height; the row
        // list drives what's drawn. If they disagree the cursor either
        // walks off the visible list or can't reach the last row.
        let app = App::new(TabId::Overview, ViewMode::Full);
        assert_eq!(settings_rows(&app).len(), SETTINGS_ROWS);
    }

    #[test]
    fn graph_style_survives_a_round_trip_through_the_settings_overlay() {
        let mut app = App::new(TabId::Overview, ViewMode::Full);
        let start = crate::ui::graph::name();
        app.settings_cursor = SETTINGS_ROWS - 2; // Graph style
        handle_settings_key(&mut app, KeyCode::Char(' '));
        assert_ne!(crate::ui::graph::name(), start);
        handle_settings_key(&mut app, KeyCode::Char(' '));
        assert_eq!(crate::ui::graph::name(), start);
    }

    #[test]
    fn devices_collector_returns_something() {
        // Smoke test on whichever platform `cargo test` runs on. We don't
        // assert specific counts — CI VMs vary — only that it doesn't
        // panic and (on a real workstation) it sees at least one disk.
        let devs = crate::collect::devices::collect();
        if !devs.is_empty() {
            let d = &devs[0];
            assert!(!d.name.is_empty(), "device name should not be empty");
            // On macOS we expect model + protocol to be filled in.
            #[cfg(target_os = "macos")]
            {
                assert!(d.size_bytes > 0, "macOS device should report size");
                assert!(
                    !d.model.is_empty() && d.model != "Unknown",
                    "macOS device should have a model"
                );
            }
        }
    }

    #[test]
    fn v_cycles_every_view_and_returns_to_where_it_started() {
        // netwatch's convention: one key walks full → lite → dense → full,
        // from whichever view is on screen. `L` stays as the direct jump to
        // Lite, and the cycle has to come home or a view becomes a trap.
        for start in [ViewMode::Full, ViewMode::Lite, ViewMode::Dense] {
            let mut app = App::new(TabId::Overview, start);
            let mut seen = vec![app.view];
            for _ in 0..VIEW_MODE_NAMES.len() {
                super::handle_key(&mut app, KeyCode::Char('V'));
                seen.push(app.view);
            }
            assert_eq!(app.view, start, "V did not return to {start:?}");
            assert_eq!(
                seen.len() - 1,
                VIEW_MODE_NAMES.len(),
                "the cycle skipped a view"
            );
            for m in [ViewMode::Full, ViewMode::Lite, ViewMode::Dense] {
                assert!(seen.contains(&m), "{m:?} is unreachable from {start:?}");
            }
        }
        // Lowercase does the same thing, as it does in netwatch.
        let mut app = App::new(TabId::Overview, ViewMode::Full);
        super::handle_key(&mut app, KeyCode::Char('v'));
        assert_eq!(app.view, ViewMode::Lite);
    }

    #[test]
    fn the_settings_menu_reaches_the_views_and_names_them_as_the_cli_does() {
        // Found through the menu rather than the keybinding: the View row
        // has to cycle the same list, and print the spelling `--lite` and
        // `--dense` accept.
        let mut app = App::new(TabId::Overview, ViewMode::Dense);
        super::handle_key(&mut app, KeyCode::Char(','));
        assert!(app.show_settings, "`,` does not open settings from dense");
        let view_row = settings_rows(&app)
            .into_iter()
            .position(|(label, _)| label == "View")
            .expect("a View row");
        app.settings_cursor = view_row;
        let before = app.view;
        super::handle_key(&mut app, KeyCode::Enter);
        assert_ne!(app.view, before, "the View row did not cycle");
        assert!(app.show_settings, "the overlay closed on a cycle");
        assert!(
            VIEW_MODE_NAMES.contains(&app.view.name()),
            "{} is not a spelling the CLI accepts",
            app.view.name()
        );
        // And the dialog still owns the keyboard while it is open: `s`
        // must not sort the file list behind it.
        app.view = ViewMode::Dense;
        let sort = app.files.sort;
        super::handle_key(&mut app, KeyCode::Char('s'));
        assert_eq!(app.files.sort, sort, "a key leaked past the open dialog");
    }

    #[test]
    fn s_under_no_config_writes_nothing() {
        let dir = std::env::temp_dir().join(format!("diskwatch-nc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        let original = "theme = \"nord\"\nsmart_interval_secs = 60\n";
        std::fs::write(&path, original).unwrap();

        let mut app = App::new_for_test(TabId::Overview, ViewMode::Full);
        app.no_config = true;
        app.config_source = Some(path.clone());
        assert_eq!(super::settings_save_path(&app), None);
        assert!(super::settings_footer(&app)[0].contains("--no-config"));

        super::handle_key(&mut app, KeyCode::Char(','));
        app.temp_unit = TempUnit::Fahrenheit;
        super::handle_key(&mut app, KeyCode::Char('S'));

        let status = app
            .settings_status
            .as_ref()
            .map(|(m, _)| m.as_str())
            .unwrap_or("");
        assert!(status.contains("--no-config"), "{status}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn s_in_settings_saves_what_the_overlay_shows() {
        let dir = std::env::temp_dir().join(format!("diskwatch-s-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        std::fs::write(
            &path,
            "# mine\nwatch_paths = [\"~/src\"]\ntemp_unit = \"celsius\"\n",
        )
        .unwrap();

        let mut app = App::new_for_test(TabId::Overview, ViewMode::Full);
        app.config_source = Some(path.clone());
        super::handle_key(&mut app, KeyCode::Char(','));
        assert!(app.show_settings);
        app.temp_unit = TempUnit::Fahrenheit;
        app.smart_interval_secs = 60;
        app.visible_columns.toggle(VisibleColumns::FREE);
        super::handle_key(&mut app, KeyCode::Char('S'));

        let status = app
            .settings_status
            .as_ref()
            .map(|(m, _)| m.as_str())
            .unwrap_or("");
        assert!(status.starts_with("\u{2713} Saved to"), "{status}");
        assert!(super::settings_footer(&app)[0].contains("Saved to"));
        assert!(app.show_settings, "saving leaves the overlay open");

        let cfg = crate::config::Config::load_from(&path);
        assert!(cfg.warnings.is_empty(), "{:?}", cfg.warnings);
        assert_eq!(cfg.temp_unit, Some(TempUnit::Fahrenheit));
        assert_eq!(cfg.smart_interval_secs, Some(60));
        assert!(!cfg.columns.unwrap().contains(VisibleColumns::FREE));
        assert_eq!(
            cfg.watch_paths.map(|p| p.len()),
            Some(1),
            "untouched keys stay"
        );
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("# mine\n"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_save_says_why() {
        let mut app = App::new_for_test(TabId::Overview, ViewMode::Full);
        // A directory where the file should be: the write can't succeed.
        let dir = std::env::temp_dir().join(format!("diskwatch-sfail-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("config.toml")).unwrap();
        app.config_source = Some(dir.join("config.toml"));
        app.show_settings = true;
        super::handle_key(&mut app, KeyCode::Char('S'));
        let status = app
            .settings_status
            .as_ref()
            .map(|(m, _)| m.as_str())
            .unwrap_or("");
        assert!(status.starts_with("\u{2717} Save failed"), "{status}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Every view, tab and overlay at sizes down to 1×1, then with keys
    /// pressed at each size. A small terminal must never panic.
    #[test]
    fn no_panic_at_any_terminal_size() {
        use crossterm::event::KeyCode as K;
        const W: &[u16] = &[
            1, 2, 3, 4, 5, 8, 10, 12, 15, 16, 20, 30, 39, 40, 41, 80, 170,
        ];
        const H: &[u16] = &[1, 2, 3, 4, 5, 6, 8, 10, 11, 12, 13, 15, 24, 44];
        let keys = [
            K::Down,
            K::Char('j'),
            K::End,
            K::Up,
            K::Home,
            K::Enter,
            K::Enter,
            K::Char('/'),
            K::Char('x'),
            K::Backspace,
            K::Enter,
            K::Esc,
            K::Char('s'),
            K::Char('1'),
            K::Char('3'),
            K::Char('6'),
            K::Esc,
            K::Char('g'),
            K::Tab,
            K::BackTab,
            K::Char('?'),
            K::Char('a'),
            K::Char(','),
            K::Down,
            K::Char(' '),
            K::Esc,
            K::Char(','),
        ];
        let mut configs: Vec<(ViewMode, TabId)> =
            ALL_TABS.iter().map(|t| (ViewMode::Full, *t)).collect();
        configs.push((ViewMode::Lite, TabId::Overview));
        configs.push((ViewMode::Dense, TabId::Overview));
        let mut app = busy();
        let mut failures = Vec::new();
        for &(view, tab) in &configs {
            for &w in W {
                for &h in H {
                    for overlay in 0..3 {
                        app.view = view;
                        app.active_tab = tab;
                        app.files = Default::default();
                        app.filter.clear();
                        app.filter_input = false;
                        app.zoomed = None;
                        app.raw_open = false;
                        app.show_help = overlay == 1;
                        app.show_settings = overlay == 2;
                        let mut term = Terminal::new(TestBackend::new(w, h)).expect("terminal");
                        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            term.draw(|f| super::draw(f, &mut app)).expect("draw");
                        }));
                        if r.is_err() {
                            failures.push(format!("{view:?}/{tab:?} overlay {overlay} at {w}x{h}"));
                        }
                    }
                    app.view = view;
                    app.active_tab = tab;
                    app.show_help = false;
                    app.show_settings = false;
                    let mut term = Terminal::new(TestBackend::new(w, h)).expect("terminal");
                    for (i, k) in keys.iter().enumerate() {
                        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            handle_key(&mut app, *k);
                            app.view = view;
                            term.draw(|f| super::draw(f, &mut app)).expect("draw");
                        }));
                        if r.is_err() {
                            failures.push(format!("{view:?}/{tab:?} key {i} {k:?} at {w}x{h}"));
                            break;
                        }
                    }
                    app.should_quit = false;
                }
            }
        }
        assert!(
            failures.is_empty(),
            "{} panics:\n{}",
            failures.len(),
            failures.join("\n")
        );
    }

    #[test]
    fn full_view_says_when_the_terminal_is_too_small() {
        let mut app = App::new(TabId::Overview, ViewMode::Full);
        let text = |app: &mut App, w, h| {
            let mut term = Terminal::new(TestBackend::new(w, h)).expect("terminal");
            let frame = term.draw(|f| super::draw(f, app)).expect("draw");
            frame
                .buffer
                .content
                .iter()
                .map(|c| c.symbol())
                .collect::<String>()
        };
        for (w, h) in [(FULL_MIN_W - 1, FULL_MIN_H), (FULL_MIN_W, FULL_MIN_H - 1)] {
            assert!(text(&mut app, w, h).contains("too small"), "{w}x{h}");
        }
        let fits = text(&mut app, FULL_MIN_W, FULL_MIN_H);
        assert!(
            !fits.contains("too small") && fits.contains("diskwatch"),
            "{fits}"
        );
        app.view = ViewMode::Lite;
        assert!(!text(&mut app, 30, 10).contains("too small"));
    }
}
