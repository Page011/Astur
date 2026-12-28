//! The command line: public commands, their options, and the hidden test
//! flags a measurement run uses. Everything here is a pure function of the
//! argument list, so the whole grammar is unit-tested without a process.

use std::path::PathBuf;

use rsb_core::ipc;
use rsb_core::preset::Scheme;

/// Narrowest and widest preview picture, logical px.
const PREVIEW_WIDTH: std::ops::RangeInclusive<u32> = 200..=7680;
/// Smallest and largest preview scale.
const PREVIEW_SCALE: std::ops::RangeInclusive<f32> = 0.5..=4.0;

pub const USAGE: &str = "\
rsb: a status bar for Windows

usage:
  rsb                          run the bar (or say it is already running)
  rsb reload                   re-read bar.toml, style.css and every widget file
  rsb quit                     stop the bar and give the screen space back
  rsb toggle [bar]             hide or show every bar, or one bar by name
  rsb status [--json]          widgets, services, bars and memory as a table (--json: one line
                               of JSON, for scripts)
  rsb trigger <event> [json]   send an event to rsb.events.on(<event>)
  rsb popup <name> [open|close|toggle]
                               open, close or toggle the popup with that name on the monitor
                               under the pointer (toggle when left out)
  rsb eject <widget>           copy a built-in widget into widgets\\ so you can change it
  rsb eject --preset <preset>  copy a built-in preset into presets\\custom.toml and .css to
                               change everything about it (then: preset = \"custom\")
  rsb types                   write types\\rsb.d.luau for luau-lsp
  rsb render --out <file.png> [--width N] [--scale S] [--theme dark|light]
             [--preset NAME] [--live | --no-io] [--wait-ms N]
                               draw the bar to a PNG without a window (sample data;
                               --live reads this PC; --preset draws that preset as shipped;
                               --no-io refuses every program, web request and file read)
  rsb inspect [widget] [--bar NAME] [--style] [--depth N] [--redact] [--json]
                               what each widget draws and costs: element tree, services,
                               timings and memory (--style adds the computed style)
  rsb settings get [--bar NAME]    the settings in effect and where each came from
  rsb settings presets             the presets, with what a gallery page shows
  rsb settings preview <preset>|--all [--theme dark|light|both] [--width N] [--scale S] [--mine [--zones mine|preset]]
  rsb settings widgets             every widget, its options and where it is used
  rsb settings schema              every key these commands may change, with types and limits
  rsb settings set <key> <value>   e.g. preset glass, bar.main.height 40, color.accent #e5a50a,
                                   bar.main.right '[\"status\",\"clock\"]'
  rsb settings unset <key>         back to the preset's value (removes your line)
  rsb settings move <widget> <bar>.<zone>[:<index>] [--from BAR[.ZONE[:INDEX]]]
  rsb settings add <widget> <bar>.<zone>[:<index>]
  rsb settings remove <widget> [--from BAR[.ZONE[:INDEX]]]
  rsb settings change <file.json | ->   several changes at once, all or none (- reads stdin)
  rsb settings undo [N]            undo the last settings change (N must be the newest)
  rsb settings restore <bar.toml|style.css>   put back the last copy that loaded clean
  rsb settings log [--last N]      the settings changes that can be undone, newest first
  rsb install --check <file.rsblook> [--theme dark|light|both] [--width N] [--scale S]
                               check a shared look and say what it asks for; keeps a copy
  rsb install <hash> [--approve <widget>=<item>]... [--developer]
                               install the copy --check kept, with only the items approved
  rsb uninstall <id> [--force] remove an installed look's files (--force: changed ones too)
  rsb --help | --version

options:
  --config-dir <dir>           where bar.toml, style.css and widgets\\ live
                               (default: %APPDATA%\\rsb, or RSB_CONFIG_DIR)
  --log-dir <dir>              where rsb.log is written (default: %LOCALAPPDATA%\\rsb\\logs)

settings verbs also take --contract N. The ones that write also take --expect
bar.toml=<version> or style.css=<version>, --dry-run and --no-wait; set takes
--reset; preview takes --cache-dir <dir>. Each prints one line of JSON, as do
install and uninstall once their arguments are read.

exit codes: 0 done, 1 the command failed, 2 bad usage, 3 no bar is running,
4 the bar could not be reached, 5 the bar could not start
(the settings verbs, install and uninstall answer 0, 1 or 2 only)";

/// What the user asked for.
#[derive(Debug, Clone, PartialEq)]
pub enum Cmd {
    Run(Box<RunOpts>),
    /// reload, quit, toggle, trigger, popup: sent to the running bar.
    Send(ipc::Command),
    /// `status`: asked of the running bar and shown as a table, or as the raw JSON line.
    Status {
        json: bool,
    },
    Eject(String),
    /// `eject --preset`: a built-in preset copied as the user's own.
    EjectPreset(String),
    Types,
    Render(RenderOpts),
    /// `render --timeline`: a scripted run with no window, captured to pictures.
    Timeline(TimelineOpts),
    /// `settings <verb>`: read or change the settings, answered in this process.
    Settings(crate::settings::grammar::SettingsCmd),
    /// `inspect`: what the running bar's widgets draw and cost.
    Inspect(crate::inspect::InspectOpts),
    /// `install --check <file>`: validate a `.rsblook`, keep a copy of its
    /// bytes, and say what it asks for.
    InstallCheck {
        file: PathBuf,
        picture: PictureOpts,
    },
    /// `install <hash>`: install the copy `--check` kept. `approve` holds
    /// (widget ref, item id) pairs.
    Install {
        hash: String,
        approve: Vec<(String, String)>,
        developer: bool,
    },
    /// `uninstall <id> [--force]`.
    Uninstall {
        id: String,
        force: bool,
    },
    /// `look-sandbox <folder>-<pid>` (not in `--help`): the Low-integrity child
    /// of `install --check` that runs the look's Luau.
    LookSandbox {
        run: String,
        picture: PictureOpts,
    },
    Help,
    Version,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Parsed {
    pub config_dir: Option<PathBuf>,
    pub log_dir: Option<PathBuf>,
    pub cmd: Cmd,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RenderOpts {
    pub out: PathBuf,
    pub width: u32,
    pub scale: f32,
    pub dark: bool,
    pub preset: Option<String>,
    pub live: bool,
    pub wait_ms: Option<u64>,
    /// Draw as if the local time were this (the clock and date then look
    /// the same in every run). Not in `--help`.
    pub now: Option<rsb_core::time::LocalTime>,
    /// `--no-io`: every widget's programs, web requests and file reads are
    /// refused softly (what an installed look's preview gets).
    pub no_io: bool,
}

/// The pictures a preview, `install --check` and its sandbox child draw.
#[derive(Debug, Clone, PartialEq)]
pub struct PictureOpts {
    pub themes: Vec<Scheme>,
    pub width: u32,
    pub scale: f32,
}

impl Default for PictureOpts {
    fn default() -> PictureOpts {
        PictureOpts { themes: Scheme::ALL.to_vec(), width: 1440, scale: 1.0 }
    }
}

/// `rsb render --timeline <file> --out-dir <dir>` (not in `--help`).
#[derive(Debug, Clone, PartialEq)]
pub struct TimelineOpts {
    pub file: PathBuf,
    pub out_dir: PathBuf,
    /// The one screen the bars and popups sit on, physical px.
    pub screen: (u32, u32),
    pub scale: f32,
    pub dark: bool,
    pub preset: Option<String>,
    /// A PNG path or `#rrggbb`; None = a flat grey.
    pub background: Option<String>,
    /// The wall clock for the whole run.
    pub now: rsb_core::time::LocalTime,
    /// Stats lines (a `frame` line per presented frame, `popup` lines, one `timeline` line per capture).
    pub stats_out: Option<PathBuf>,
}

/// The wall time a timeline run uses when `--now` is not given.
pub const DEFAULT_NOW: &str = "2026-11-25T11:10:00";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClockKind {
    Time,
    Resume,
}

/// The hidden flags (not in `--help`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RunOpts {
    pub seconds: Option<f64>,
    pub no_reserve: bool,
    pub stats_out: Option<PathBuf>,
    pub stats_frames: bool,
    pub probe_ui: bool,
    pub fake_services: bool,
    pub fake_glazewm: bool,
    /// `--wm-port <port>`: the port of the window manager's GlazeWM WebSocket, when not 6123. Astur passes its
    /// own when it starts the bar. A normal run: it gates nothing.
    pub wm_port: Option<u16>,
    pub service_storm: Option<(f64, f64)>,
    pub simulate_taskbar_created: Vec<u64>,
    pub simulate_dpi: Vec<(u64, u32)>,
    pub simulate_display_change: Vec<u64>,
    pub simulate_theme: Vec<(u64, bool)>,
    pub simulate_fullscreen: Vec<(u64, bool)>,
    pub simulate_clock_change: Vec<(u64, ClockKind)>,
    pub test_fullscreen_window: Option<(u64, u64)>,
    pub simulate_pointer: Option<PathBuf>,
    pub test_script_stall: Option<(String, u64)>,
    pub test_offscreen: bool,
    pub test_render_failure: Option<u64>,
    pub test_panic: Option<u64>,
    /// `--simulate-key <file>`: keys, text and IME events for popup windows.
    pub simulate_key: Option<PathBuf>,
    /// `--simulate-popup <ms>:<name>:open|close|toggle`: as `rsb popup`.
    pub simulate_popup: Vec<(u64, String, rsb_core::popup::PopupAction)>,
    /// `--simulate-outside-press <ms>`: a press outside every window.
    pub simulate_outside_press: Vec<u64>,
    /// `--simulate-deactivate <ms>:<popup>`: focus goes to another app.
    pub simulate_deactivate: Vec<(u64, String)>,
    /// `--simulate-session <ms>:lock|unlock`.
    pub simulate_session: Vec<(u64, bool)>,
    /// `--simulate-popup-dpi <ms>:<popup>:<dpi>`.
    pub simulate_popup_dpi: Vec<(u64, String, u32)>,
    /// `--test-ui-stall <ms>:<for ms>`: the UI thread sleeps, so the watchdog's overlay check can be seen.
    pub test_ui_stall: Option<(u64, u64)>,
    /// `--no-hook`: never install the outside-press hook.
    pub no_hook: bool,
    /// `--no-activate`: never give a popup keyboard focus.
    pub no_activate: bool,
    /// `--capture <dir>`: every presented frame written there (offscreen runs with fake services only).
    pub capture: Option<PathBuf>,
    /// `--simulate-monitors <WxH@dpi>[,...]`: monitors that do not exist, for offscreen runs
    /// (width, height, dpi).
    pub simulate_monitors: Vec<(u32, u32, u32)>,
    /// Some flag drives the bar for a test (see `gates_commands`): service
    /// commands are recorded and the power actions are stubbed.
    pub gated: bool,
}

/// Flags that exist for tests and measurements that click, type or change
/// the environment: every one of them keeps commands away from the real
/// services. `--seconds`, `--no-reserve`, `--stats-*` and `--probe-ui` only
/// measure a normal run.
pub fn gates_commands(flag: &str) -> bool {
    flag.starts_with("--simulate-")
        || flag.starts_with("--test-")
        || matches!(
            flag,
            "--fake-services" | "--fake-glazewm" | "--service-storm" | "--no-hook" | "--no-activate" | "--capture"
        )
}

/// `1920x1080@144` (the `@dpi` part is optional and defaults to 96).
fn monitor_spec(flag: &str, text: &str) -> Result<(u32, u32, u32), String> {
    let bad = || format!("{flag}: '{text}' is not <width>x<height>[@dpi]");
    let (size, dpi) = text.split_once('@').map_or((text, None), |(s, d)| (s, Some(d)));
    let (w, h) = size.split_once('x').ok_or_else(bad)?;
    let (w, h): (u32, u32) = (w.parse().map_err(|_| bad())?, h.parse().map_err(|_| bad())?);
    let dpi: u32 = dpi.map_or(Ok(96), |d| d.parse().map_err(|_| bad()))?;
    if !(320..=16384).contains(&w) || !(200..=16384).contains(&h) || !(48..=960).contains(&dpi) {
        return Err(format!("{flag}: '{text}' is outside 320x200 to 16384x16384 at 48 to 960 dpi"));
    }
    Ok((w, h, dpi))
}

/// `YYYY-MM-DDTHH:MM[:SS]`, read as local time.
fn local_time(flag: &str, text: &str) -> Result<rsb_core::time::LocalTime, String> {
    let bad = || format!("{flag}: '{text}' is not YYYY-MM-DDTHH:MM[:SS]");
    let (date, time) = text.split_once('T').ok_or_else(bad)?;
    let d: Vec<&str> = date.split('-').collect();
    let t: Vec<&str> = time.split(':').collect();
    if d.len() != 3 || !(2..=3).contains(&t.len()) {
        return Err(bad());
    }
    let num = |s: &str, lo: u32, hi: u32| s.parse::<u32>().ok().filter(|n| (lo..=hi).contains(n)).ok_or_else(bad);
    let t = rsb_core::time::LocalTime {
        year: num(d[0], 1970, 9999)? as i32,
        month: num(d[1], 1, 12)? as u8,
        day: num(d[2], 1, 31)? as u8,
        hour: num(t[0], 0, 23)? as u8,
        minute: num(t[1], 0, 59)? as u8,
        second: t.get(2).map_or(Ok(0), |s| num(s, 0, 59))? as u8,
        ..Default::default()
    };
    // Normalises the weekday (and rejects 31 February by changing it).
    let n = rsb_core::time::LocalTime::from_epoch_ms(t.to_epoch_ms(), 0);
    if (n.year, n.month, n.day) != (t.year, t.month, t.day) {
        return Err(bad());
    }
    Ok(n)
}

fn number<T: std::str::FromStr>(flag: &str, text: &str) -> Result<T, String> {
    text.parse().map_err(|_| format!("{flag}: '{text}' is not a valid number"))
}

/// `ms:value[,ms:value...]` with `value` parsed by `f`.
fn timed<T>(flag: &str, text: &str, f: impl Fn(&str) -> Option<T>) -> Result<Vec<(u64, T)>, String> {
    text.split(',')
        .map(|part| {
            let (ms, value) = part.split_once(':').ok_or_else(|| format!("{flag}: '{part}' is not <ms>:<value>"))?;
            let value = f(value).ok_or_else(|| format!("{flag}: '{value}' is not a valid value"))?;
            Ok((number::<u64>(flag, ms)?, value))
        })
        .collect()
}

fn parse_run_flag(opts: &mut RunOpts, flag: &str, next: &mut dyn FnMut() -> Option<String>) -> Result<bool, String> {
    let mut value = |flag: &str| next().ok_or_else(|| format!("{flag} needs a value"));
    match flag {
        "--seconds" => opts.seconds = Some(number(flag, &value(flag)?)?),
        "--no-reserve" => opts.no_reserve = true,
        "--stats-out" => opts.stats_out = Some(PathBuf::from(value(flag)?)),
        "--stats-frames" => opts.stats_frames = true,
        "--probe-ui" => opts.probe_ui = true,
        "--fake-services" => opts.fake_services = true,
        "--fake-glazewm" => opts.fake_glazewm = true,
        "--wm-port" => {
            let v = value(flag)?;
            let port = v.parse::<u16>().ok().filter(|p| *p != 0);
            opts.wm_port = Some(port.ok_or_else(|| format!("{flag}: '{v}' is not a port (1 to 65535)"))?);
        }
        "--service-storm" => {
            let v = value(flag)?;
            let (hz, secs) = v.split_once(':').ok_or_else(|| format!("{flag}: use <hz>:<secs>"))?;
            opts.service_storm = Some((number(flag, hz)?, number(flag, secs)?));
        }
        "--simulate-taskbar-created" => opts.simulate_taskbar_created.push(number(flag, &value(flag)?)?),
        "--simulate-display-change" => opts.simulate_display_change.push(number(flag, &value(flag)?)?),
        "--simulate-dpi" => {
            opts.simulate_dpi.extend(timed(flag, &value(flag)?, |v| v.parse::<u32>().ok().filter(|d| *d >= 48))?)
        }
        "--simulate-theme" => opts.simulate_theme.extend(timed(flag, &value(flag)?, |v| match v {
            "dark" => Some(true),
            "light" => Some(false),
            _ => None,
        })?),
        "--simulate-fullscreen" => opts.simulate_fullscreen.extend(timed(flag, &value(flag)?, |v| match v {
            "on" => Some(true),
            "off" => Some(false),
            _ => None,
        })?),
        "--simulate-clock-change" => opts.simulate_clock_change.extend(timed(flag, &value(flag)?, |v| match v {
            "time" => Some(ClockKind::Time),
            "resume" => Some(ClockKind::Resume),
            _ => None,
        })?),
        "--test-fullscreen-window" => {
            let v = value(flag)?;
            let (at, dur) = v.split_once(':').ok_or_else(|| format!("{flag}: use <ms>:<duration ms>"))?;
            opts.test_fullscreen_window = Some((number(flag, at)?, number::<u64>(flag, dur)?.min(1000)));
        }
        "--simulate-pointer" => opts.simulate_pointer = Some(PathBuf::from(value(flag)?)),
        "--test-script-stall" => {
            let v = value(flag)?;
            let (widget, ms) = v.rsplit_once(':').ok_or_else(|| format!("{flag}: use <widget>:<ms>"))?;
            opts.test_script_stall = Some((widget.to_string(), number(flag, ms)?));
        }
        "--test-offscreen" => opts.test_offscreen = true,
        "--test-render-failure" => opts.test_render_failure = Some(number(flag, &value(flag)?)?),
        "--test-panic" => opts.test_panic = Some(number(flag, &value(flag)?)?),
        "--simulate-key" => opts.simulate_key = Some(PathBuf::from(value(flag)?)),
        "--simulate-popup" => {
            for part in value(flag)?.split(',') {
                let (ms, rest) =
                    part.split_once(':').ok_or_else(|| format!("{flag}: '{part}' is not <ms>:<name>:<action>"))?;
                let (name, action) =
                    rest.rsplit_once(':').ok_or_else(|| format!("{flag}: '{part}' is not <ms>:<name>:<action>"))?;
                let action = rsb_core::popup::PopupAction::from_name(action)
                    .ok_or_else(|| format!("{flag}: '{action}' is not open, close or toggle"))?;
                opts.simulate_popup.push((number(flag, ms)?, name.to_string(), action));
            }
        }
        "--simulate-outside-press" => {
            for part in value(flag)?.split(',') {
                opts.simulate_outside_press.push(number(flag, part)?);
            }
        }
        "--simulate-deactivate" => {
            opts.simulate_deactivate.extend(timed(flag, &value(flag)?, |v| (!v.is_empty()).then(|| v.to_string()))?)
        }
        "--simulate-session" => opts.simulate_session.extend(timed(flag, &value(flag)?, |v| match v {
            "lock" => Some(true),
            "unlock" => Some(false),
            _ => None,
        })?),
        "--simulate-popup-dpi" => {
            for part in value(flag)?.split(',') {
                let (ms, rest) =
                    part.split_once(':').ok_or_else(|| format!("{flag}: '{part}' is not <ms>:<popup>:<dpi>"))?;
                let (name, dpi) =
                    rest.rsplit_once(':').ok_or_else(|| format!("{flag}: '{part}' is not <ms>:<popup>:<dpi>"))?;
                let dpi: u32 = number(flag, dpi)?;
                if dpi < 48 {
                    return Err(format!("{flag}: '{dpi}' is not a valid dpi"));
                }
                opts.simulate_popup_dpi.push((number(flag, ms)?, name.to_string(), dpi));
            }
        }
        "--test-ui-stall" => {
            let v = value(flag)?;
            let (at, dur) = v.split_once(':').ok_or_else(|| format!("{flag}: use <ms>:<duration ms>"))?;
            opts.test_ui_stall = Some((number(flag, at)?, number::<u64>(flag, dur)?.min(10_000)));
        }
        "--no-hook" => opts.no_hook = true,
        "--no-activate" => opts.no_activate = true,
        "--capture" => opts.capture = Some(PathBuf::from(value(flag)?)),
        "--simulate-monitors" => {
            for part in value(flag)?.split(',') {
                opts.simulate_monitors.push(monitor_spec(flag, part)?);
            }
            if opts.simulate_monitors.len() > 4 {
                return Err(format!("{flag}: at most 4 monitors"));
            }
        }
        _ => return Ok(false),
    }
    Ok(true)
}

fn parse_render(rest: &[String]) -> Result<RenderOpts, String> {
    let mut out = None;
    let mut opts = RenderOpts {
        out: PathBuf::new(),
        width: 1920,
        scale: 1.0,
        dark: true,
        preset: None,
        live: false,
        wait_ms: None,
        now: None,
        no_io: false,
    };
    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        let mut value = |flag: &str| it.next().cloned().ok_or_else(|| format!("{flag} needs a value"));
        match arg.as_str() {
            "--out" => out = Some(PathBuf::from(value("--out")?)),
            "--width" => opts.width = number("--width", &value("--width")?)?,
            "--scale" => opts.scale = number("--scale", &value("--scale")?)?,
            "--theme" => {
                opts.dark = match value("--theme")?.as_str() {
                    "dark" => true,
                    "light" => false,
                    other => return Err(format!("--theme: '{other}' is not dark or light")),
                }
            }
            "--preset" => opts.preset = Some(value("--preset")?),
            "--wait-ms" => opts.wait_ms = Some(number("--wait-ms", &value("--wait-ms")?)?),
            "--live" => opts.live = true,
            "--no-io" => opts.no_io = true,
            "--now" => opts.now = Some(local_time("--now", &value("--now")?)?),
            other => return Err(format!("render: unknown option '{other}'")),
        }
    }
    if opts.live && opts.no_io {
        return Err("--no-io cannot be used with --live: --live reads this PC, --no-io reads nothing".into());
    }
    opts.out = out.ok_or("render needs --out <file.png>")?;
    if !(64..=16384).contains(&opts.width) {
        return Err("--width must be 64 to 16384".into());
    }
    if !(0.5..=4.0).contains(&opts.scale) {
        return Err("--scale must be 0.5 to 4".into());
    }
    Ok(opts)
}

fn parse_timeline(rest: &[String]) -> Result<TimelineOpts, String> {
    let (mut file, mut out_dir) = (None, None);
    let mut opts = TimelineOpts {
        file: PathBuf::new(),
        out_dir: PathBuf::new(),
        screen: (1920, 1200),
        scale: 1.0,
        dark: true,
        preset: None,
        background: None,
        now: local_time("--now", DEFAULT_NOW)?,
        stats_out: None,
    };
    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        let mut value = |flag: &str| it.next().cloned().ok_or_else(|| format!("{flag} needs a value"));
        match arg.as_str() {
            "--timeline" => file = Some(PathBuf::from(value("--timeline")?)),
            "--out-dir" => out_dir = Some(PathBuf::from(value("--out-dir")?)),
            "--screen" => {
                let text = value("--screen")?;
                let (w, h, _) = monitor_spec("--screen", &text)?;
                opts.screen = (w, h);
            }
            "--scale" => opts.scale = number("--scale", &value("--scale")?)?,
            "--theme" => {
                opts.dark = match value("--theme")?.as_str() {
                    "dark" => true,
                    "light" => false,
                    other => return Err(format!("--theme: '{other}' is not dark or light")),
                }
            }
            "--preset" => opts.preset = Some(value("--preset")?),
            "--background" => opts.background = Some(value("--background")?),
            "--now" => opts.now = local_time("--now", &value("--now")?)?,
            "--stats-out" => opts.stats_out = Some(PathBuf::from(value("--stats-out")?)),
            "--live" => return Err("--live cannot be used with --timeline: a timeline reads fake services only".into()),
            "--out" | "--width" | "--wait-ms" => {
                return Err(format!("{arg} belongs to a single picture; a timeline uses --out-dir and --screen"));
            }
            other => return Err(format!("render --timeline: unknown option '{other}'")),
        }
    }
    opts.file = file.ok_or("--timeline needs a file")?;
    opts.out_dir = out_dir.ok_or("render --timeline needs --out-dir <folder>")?;
    if !crate::capture::dir_allowed(&opts.out_dir) {
        return Err("--out-dir writes only under a scratch or target folder".into());
    }
    if !(0.5..=4.0).contains(&opts.scale) {
        return Err("--scale must be 0.5 to 4".into());
    }
    Ok(opts)
}

/// `inspect [widget] [--bar NAME] [--style] [--depth N] [--redact] [--json]`.
fn parse_inspect(rest: &[String]) -> Result<crate::inspect::InspectOpts, String> {
    const USAGE_LINE: &str = "usage: rsb inspect [widget] [--bar NAME] [--style] [--depth N] [--redact] [--json]";
    let mut opts = crate::inspect::InspectOpts {
        widget: None,
        bar: None,
        style: false,
        depth: ipc::MAX_INSPECT_DEPTH,
        redact: false,
        json: false,
    };
    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        let mut value = |flag: &str| it.next().cloned().ok_or_else(|| format!("{flag} needs a value; {USAGE_LINE}"));
        match arg.as_str() {
            "--bar" => {
                let name = value("--bar")?;
                if !rsb_core::config::is_valid_bar_name(&name) {
                    return Err(format!("--bar: '{name}' is not a bar name"));
                }
                opts.bar = Some(name);
            }
            "--style" => opts.style = true,
            "--redact" => opts.redact = true,
            "--json" => opts.json = true,
            "--depth" => {
                let text = value("--depth")?;
                opts.depth = match text.parse::<u8>() {
                    Ok(d) if (1..=ipc::MAX_INSPECT_DEPTH).contains(&d) => d,
                    _ => return Err(format!("--depth: '{text}' is not 1 to {}", ipc::MAX_INSPECT_DEPTH)),
                };
            }
            flag if flag.starts_with("--") => return Err(format!("inspect: unknown option '{flag}'; {USAGE_LINE}")),
            word if opts.widget.is_none() => {
                opts.widget = Some(rsb_core::config::WidgetRef::parse(word).map_err(|e| format!("inspect: {e}"))?);
            }
            _ => return Err(USAGE_LINE.into()),
        }
    }
    if opts.style && opts.widget.is_none() && opts.bar.is_none() {
        return Err(format!("--style needs a widget or --bar; {USAGE_LINE}"));
    }
    Ok(opts)
}

const INSTALL_USAGE: &str = "usage: rsb install --check <file.rsblook> [--theme dark|light|both] [--width N] [--scale S] | rsb install <hash> [--approve <widget>=<item>]... [--developer]";

/// One of `--theme dark|light|both`, `--width N`, `--scale S`.
pub(crate) fn picture_flag(p: &mut PictureOpts, flag: &str, v: &str) -> Result<(), String> {
    match flag {
        "--theme" if v == "both" => p.themes = Scheme::ALL.to_vec(),
        "--theme" => {
            p.themes = vec![Scheme::from_name(v).ok_or_else(|| format!("--theme: '{v}' is not dark, light or both"))?]
        }
        "--width" => p.width = number(flag, v)?,
        _ => p.scale = number(flag, v)?,
    }
    if !PREVIEW_WIDTH.contains(&p.width) {
        return Err(format!("--width must be {} to {}", PREVIEW_WIDTH.start(), PREVIEW_WIDTH.end()));
    }
    if !PREVIEW_SCALE.contains(&p.scale) {
        return Err("--scale must be 0.5 to 4".into());
    }
    Ok(())
}

/// `install --check <file> [picture options]` or
/// `install <hash> [--approve <ref>=<item>]... [--developer]`. The
/// hash and the items are checked by the install itself, so a mistake there
/// is a JSON refusal like every other.
fn parse_install(rest: &[String]) -> Result<Cmd, String> {
    let mut picture = PictureOpts::default();
    let (mut file, mut hash, mut approve) = (None, None, Vec::new());
    let (mut drawn, mut developer) = (false, false);
    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        let mut value = |flag: &str| it.next().cloned().ok_or_else(|| format!("{flag} needs a value; {INSTALL_USAGE}"));
        match arg.as_str() {
            "--check" => file = Some(PathBuf::from(value(arg)?)),
            "--theme" | "--width" | "--scale" => {
                picture_flag(&mut picture, arg, &value(arg)?)?;
                drawn = true;
            }
            "--approve" => {
                let v = value(arg)?;
                // A widget ref never holds `=`; an item may.
                let pair = v.split_once('=').filter(|(r, i)| !r.is_empty() && !i.is_empty());
                let (r, i) = pair.ok_or_else(|| format!("--approve: '{v}' is not <widget>=<item>"))?;
                approve.push((r.to_string(), i.to_string()));
            }
            "--developer" => developer = true,
            flag if flag.starts_with("--") => return Err(format!("install: unknown option '{flag}'; {INSTALL_USAGE}")),
            word if hash.is_none() => hash = Some(word.to_string()),
            _ => return Err(INSTALL_USAGE.into()),
        }
    }
    match (file, hash) {
        (Some(file), None) if approve.is_empty() && !developer => Ok(Cmd::InstallCheck { file, picture }),
        (None, Some(hash)) if !drawn => Ok(Cmd::Install { hash, approve, developer }),
        _ => Err(INSTALL_USAGE.into()),
    }
}

/// `look-sandbox <folder>-<pid> [picture options]`. The run name is checked by
/// the sandbox itself.
fn parse_sandbox(rest: &[String]) -> Result<Cmd, String> {
    const USAGE_LINE: &str = "usage: rsb look-sandbox <run> [--theme dark|light|both] [--width N] [--scale S]";
    let mut picture = PictureOpts::default();
    let mut run = None;
    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--theme" | "--width" | "--scale" => {
                let v = it.next().ok_or_else(|| format!("{arg} needs a value; {USAGE_LINE}"))?;
                picture_flag(&mut picture, arg, v)?;
            }
            word if run.is_none() && !word.starts_with("--") => run = Some(word.to_string()),
            _ => return Err(USAGE_LINE.into()),
        }
    }
    Ok(Cmd::LookSandbox { run: run.ok_or(USAGE_LINE)?, picture })
}

/// Parses the arguments after the program name. An `Err` is a usage error
/// (exit code 2): the text says what to fix.
pub fn parse(args: &[String]) -> Result<Parsed, String> {
    let mut config_dir = None;
    let mut log_dir = None;
    let mut help = false;
    let mut version = false;
    let mut rest: Vec<String> = Vec::new();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--config-dir" => config_dir = Some(PathBuf::from(it.next().ok_or("--config-dir needs a folder")?)),
            "--log-dir" => log_dir = Some(PathBuf::from(it.next().ok_or("--log-dir needs a folder")?)),
            "--help" | "-h" | "/?" => help = true,
            "--version" | "-V" => version = true,
            _ => rest.push(arg.clone()),
        }
    }
    let done = |cmd| Ok(Parsed { config_dir: config_dir.clone(), log_dir: log_dir.clone(), cmd });
    if help {
        return done(Cmd::Help);
    }
    if version {
        return done(Cmd::Version);
    }
    let command = rest.first().filter(|w| !w.starts_with("--")).cloned();
    match command.as_deref() {
        None => {
            let mut opts = RunOpts::default();
            let mut args = rest.into_iter();
            while let Some(flag) = args.next() {
                let mut next = || args.next();
                if !parse_run_flag(&mut opts, &flag, &mut next)? {
                    return Err(format!("unknown option '{flag}'"));
                }
                opts.gated |= gates_commands(&flag);
            }
            if opts.service_storm.is_some() && !opts.fake_services {
                return Err("--service-storm needs --fake-services".into());
            }
            if let Some(dir) = &opts.capture {
                if !opts.fake_services {
                    return Err("--capture needs --fake-services".into());
                }
                if !opts.test_offscreen {
                    return Err("--capture needs --test-offscreen".into());
                }
                if !crate::capture::dir_allowed(dir) {
                    return Err("--capture writes only under a scratch or target folder".into());
                }
            }
            if !opts.simulate_monitors.is_empty() && !opts.test_offscreen {
                return Err("--simulate-monitors needs --test-offscreen".into());
            }
            done(Cmd::Run(Box::new(opts)))
        }
        Some("status") => match &rest[1..] {
            [] => done(Cmd::Status { json: false }),
            [flag] if flag == "--json" => done(Cmd::Status { json: true }),
            _ => Err("usage: rsb status [--json]".into()),
        },
        Some("reload" | "quit" | "toggle" | "trigger" | "popup") => {
            let cmd = ipc::Command::from_args(&rest).map_err(|e| e.to_string())?;
            done(Cmd::Send(cmd))
        }
        Some("eject") => match &rest[1..] {
            [flag, preset] if flag == "--preset" => done(Cmd::EjectPreset(preset.clone())),
            [name] => done(Cmd::Eject(name.clone())),
            _ => Err("usage: rsb eject <widget> | rsb eject --preset <preset>".into()),
        },
        Some("types") if rest.len() == 1 => done(Cmd::Types),
        Some("types") => Err("usage: rsb types".into()),
        Some("render") if rest.iter().any(|a| a == "--timeline") => done(Cmd::Timeline(parse_timeline(&rest[1..])?)),
        Some("render") => done(Cmd::Render(parse_render(&rest[1..])?)),
        Some("settings") => done(Cmd::Settings(crate::settings::grammar::parse(&rest[1..]))),
        Some("inspect") => done(Cmd::Inspect(parse_inspect(&rest[1..])?)),
        Some("install") => done(parse_install(&rest[1..])?),
        Some("uninstall") => match &rest[1..] {
            [id] if !id.starts_with("--") => done(Cmd::Uninstall { id: id.clone(), force: false }),
            [id, flag] | [flag, id] if flag == "--force" && !id.starts_with("--") => {
                done(Cmd::Uninstall { id: id.clone(), force: true })
            }
            _ => Err("usage: rsb uninstall <id> [--force]".into()),
        },
        // Hidden: not in USAGE and never suggested.
        Some("look-sandbox") => done(parse_sandbox(&rest[1..])?),
        Some(other) => {
            let hint = rsb_core::suggest::hint(
                other,
                [
                    "reload",
                    "quit",
                    "toggle",
                    "status",
                    "trigger",
                    "popup",
                    "eject",
                    "types",
                    "render",
                    "settings",
                    "inspect",
                    "install",
                    "uninstall",
                ],
            );
            Err(format!(
                "unknown command '{other}'{hint} (reload, quit, toggle, status, trigger, popup, eject, types, render, settings, inspect, install, uninstall)"
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(words: &[&str]) -> Result<Parsed, String> {
        parse(&words.iter().map(|w| w.to_string()).collect::<Vec<_>>())
    }

    fn run(words: &[&str]) -> RunOpts {
        match p(words).unwrap().cmd {
            Cmd::Run(o) => *o,
            other => panic!("not a run: {other:?}"),
        }
    }

    #[test]
    fn test_flags_mark_the_run_as_gated_and_measurement_flags_do_not() {
        assert!(!run(&[]).gated);
        for words in [&["--seconds", "2", "--no-reserve", "--stats-frames", "--probe-ui"][..], &["--stats-out", "s"]] {
            assert!(!run(words).gated, "{words:?}");
        }
        for words in [
            &["--fake-services"][..],
            &["--test-offscreen"],
            &["--simulate-dpi", "1:96"],
            &["--simulate-pointer", "p.txt"],
            &["--no-hook"],
            &["--no-activate"],
            &["--test-panic", "5"],
        ] {
            assert!(run(words).gated, "{words:?}");
        }
        let o = run(&["--no-hook", "--no-activate"]);
        assert!(o.no_hook && o.no_activate);
    }

    #[test]
    fn a_capture_needs_the_fakes_and_a_scratch_or_target_folder() {
        let ok = run(&["--capture", "C:\\work\\target\\frames", "--fake-services", "--test-offscreen"]);
        assert_eq!(ok.capture, Some(PathBuf::from("C:\\work\\target\\frames")));
        assert_eq!(p(&["--capture", "C:\\work\\target\\frames"]).unwrap_err(), "--capture needs --fake-services");
        assert_eq!(
            p(&["--capture", "C:\\work\\target\\frames", "--fake-services"]).unwrap_err(),
            "--capture needs --test-offscreen"
        );
        assert!(
            p(&["--capture", "D:\\photos", "--fake-services", "--test-offscreen"])
                .unwrap_err()
                .contains("scratch or target")
        );
        assert!(p(&["--capture"]).unwrap_err().contains("needs a value"));
    }

    #[test]
    fn the_popup_test_flags_parse_and_a_bad_value_is_refused() {
        use rsb_core::popup::PopupAction;
        let o = run(&[
            "--simulate-popup",
            "100:launcher:open,200:power:toggle",
            "--simulate-outside-press",
            "300,400",
            "--simulate-deactivate",
            "500:launcher",
            "--simulate-session",
            "600:lock,700:unlock",
            "--simulate-popup-dpi",
            "800:launcher:144",
            "--simulate-key",
            "keys.txt",
            "--test-ui-stall",
            "900:99999",
        ]);
        assert_eq!(
            o.simulate_popup,
            [(100, "launcher".to_string(), PopupAction::Open), (200, "power".to_string(), PopupAction::Toggle)]
        );
        assert_eq!(o.simulate_outside_press, [300, 400]);
        assert_eq!(o.simulate_deactivate, [(500, "launcher".to_string())]);
        assert_eq!(o.simulate_session, [(600, true), (700, false)]);
        assert_eq!(o.simulate_popup_dpi, [(800, "launcher".to_string(), 144)]);
        assert_eq!(o.simulate_key, Some(PathBuf::from("keys.txt")));
        assert_eq!(o.test_ui_stall, Some((900, 10_000)), "a stall is capped at 10 s");
        assert!(o.gated);
        for (words, needle) in [
            (&["--simulate-popup", "100:x:sideways"][..], "open, close or toggle"),
            (&["--simulate-popup", "100"], "<ms>:<name>:<action>"),
            (&["--simulate-session", "100:sleep"], "not a valid value"),
            (&["--simulate-popup-dpi", "100:x:10"], "not a valid dpi"),
            (&["--simulate-outside-press", "soon"], "not a valid number"),
        ] {
            let e = p(words).unwrap_err();
            assert!(e.contains(needle), "{words:?}: {e}");
        }
    }

    #[test]
    fn rsb_popup_is_a_command_for_the_running_bar_and_a_bad_use_is_a_usage_error() {
        use rsb_core::popup::PopupAction;
        let send = |words: &[&str]| match p(words).unwrap().cmd {
            Cmd::Send(c) => c,
            other => panic!("{other:?}"),
        };
        assert_eq!(
            send(&["popup", "launcher"]),
            ipc::Command::Popup { name: "launcher".into(), action: PopupAction::Toggle }
        );
        assert_eq!(
            send(&["popup", "launcher", "close"]),
            ipc::Command::Popup { name: "launcher".into(), action: PopupAction::Close }
        );
        for words in [&["popup"][..], &["popup", "a", "b"], &["popup", "a", "open", "x"], &["popup", "Bad Name"]] {
            let e = p(words).unwrap_err();
            assert!(!e.is_empty(), "{words:?} is refused (exit 2)");
        }
        assert!(p(&["popup"]).unwrap_err().contains("usage: rsb popup <name> [open|close|toggle]"));
        assert!(USAGE.contains("rsb popup <name> [open|close|toggle]"));
    }

    #[test]
    fn no_arguments_runs_the_bar() {
        assert_eq!(p(&[]).unwrap().cmd, Cmd::Run(Box::default()));
    }

    #[test]
    fn folders_and_help_and_version() {
        let parsed = p(&["--config-dir", "c", "--log-dir", "l", "status"]).unwrap();
        assert_eq!(parsed.config_dir, Some(PathBuf::from("c")));
        assert_eq!(parsed.log_dir, Some(PathBuf::from("l")));
        assert_eq!(parsed.cmd, Cmd::Status { json: false });
        assert_eq!(p(&["status", "--json"]).unwrap().cmd, Cmd::Status { json: true });
        assert!(p(&["status", "--yaml"]).unwrap_err().contains("rsb status [--json]"));
        assert!(p(&["status", "--json", "x"]).is_err());
        assert_eq!(p(&["--help"]).unwrap().cmd, Cmd::Help);
        assert_eq!(p(&["status", "--help"]).unwrap().cmd, Cmd::Help);
        assert_eq!(p(&["-V"]).unwrap().cmd, Cmd::Version);
        assert!(p(&["--config-dir"]).is_err());
    }

    #[test]
    fn pipe_commands_use_the_wire_grammar() {
        assert_eq!(p(&["reload"]).unwrap().cmd, Cmd::Send(ipc::Command::Reload));
        assert_eq!(p(&["quit"]).unwrap().cmd, Cmd::Send(ipc::Command::Quit));
        assert_eq!(p(&["toggle"]).unwrap().cmd, Cmd::Send(ipc::Command::Toggle(None)));
        assert_eq!(p(&["toggle", "top"]).unwrap().cmd, Cmd::Send(ipc::Command::Toggle(Some("top".into()))));
        assert!(p(&["toggle", "Bad Name"]).is_err());
        assert!(p(&["toggle", "a", "b"]).is_err());
        assert!(p(&["reload", "now"]).is_err());
        let t = p(&["trigger", "deploy", "{\"ok\":true}"]).unwrap().cmd;
        assert!(matches!(t, Cmd::Send(ipc::Command::Trigger { json: Some(_), .. })));
        assert!(p(&["trigger", "deploy", "{nope"]).is_err());
        assert!(p(&["trigger"]).is_err());
    }

    #[test]
    fn eject_types_and_unknown_commands() {
        assert_eq!(p(&["eject", "clock"]).unwrap().cmd, Cmd::Eject("clock".into()));
        assert!(p(&["eject"]).is_err());
        assert!(p(&["eject", "a", "b"]).is_err());
        assert_eq!(p(&["eject", "--preset", "glass"]).unwrap().cmd, Cmd::EjectPreset("glass".into()));
        assert_eq!(p(&["types"]).unwrap().cmd, Cmd::Types);
        assert!(p(&["types", "x"]).is_err());
        assert!(p(&["frobnicate"]).unwrap_err().contains("unknown command 'frobnicate'"));
        assert!(p(&["relaod"]).unwrap_err().contains("unknown command 'relaod'; did you mean 'reload'?"));
        assert!(p(&["--bogus"]).unwrap_err().contains("unknown option '--bogus'"));
    }

    #[test]
    fn render_options_and_limits() {
        let Cmd::Render(r) = p(&["render", "--out", "a.png"]).unwrap().cmd else { panic!() };
        assert_eq!(
            (r.width, r.scale, r.dark, r.live, r.preset.clone(), r.wait_ms),
            (1920, 1.0, true, false, None, None)
        );
        let Cmd::Render(r) = p(&[
            "render",
            "--out",
            "a.png",
            "--width",
            "800",
            "--scale",
            "1.5",
            "--theme",
            "light",
            "--preset",
            "glass",
            "--live",
            "--wait-ms",
            "900",
        ])
        .unwrap()
        .cmd
        else {
            panic!()
        };
        assert_eq!((r.width, r.scale, r.dark, r.live, r.wait_ms), (800, 1.5, false, true, Some(900)));
        assert_eq!(r.preset.as_deref(), Some("glass"));
        assert!(p(&["render"]).unwrap_err().contains("--out"));
        assert!(p(&["render", "--out", "a.png", "--width", "10"]).is_err());
        assert!(p(&["render", "--out", "a.png", "--scale", "9"]).is_err());
        assert!(p(&["render", "--out", "a.png", "--theme", "blue"]).is_err());
        assert!(p(&["render", "--out", "a.png", "--seconds", "3"]).is_err());
        let Cmd::Render(r) = p(&["render", "--out", "a.png", "--now", "2026-11-25T11:10"]).unwrap().cmd else {
            panic!()
        };
        let now = r.now.unwrap();
        assert_eq!((now.year, now.month, now.day, now.weekday, now.hour, now.minute), (2026, 11, 25, 3, 11, 10));
        assert!(p(&["render", "--out", "a.png", "--now", "2026-02-31T11:10"]).is_err());
        assert!(p(&["render", "--out", "a.png", "--now", "11:10"]).is_err());
    }

    #[test]
    fn hidden_run_flags() {
        let o = run(&[
            "--seconds",
            "15",
            "--no-reserve",
            "--stats-out",
            "s.jsonl",
            "--stats-frames",
            "--probe-ui",
            "--fake-services",
            "--fake-glazewm",
            "--service-storm",
            "20:5",
            "--simulate-taskbar-created",
            "300",
            "--simulate-dpi",
            "100:120,200:96",
            "--simulate-display-change",
            "400",
            "--simulate-theme",
            "100:light,200:dark",
            "--simulate-fullscreen",
            "100:on,300:off",
            "--simulate-clock-change",
            "100:time,200:resume",
            "--test-fullscreen-window",
            "500:5000",
            "--simulate-pointer",
            "p.txt",
            "--test-script-stall",
            "my/x:4000",
            "--test-offscreen",
            "--test-panic",
            "700",
        ]);
        assert_eq!(o.seconds, Some(15.0));
        assert!(o.no_reserve && o.stats_frames && o.probe_ui && o.fake_services && o.fake_glazewm && o.test_offscreen);
        assert_eq!(o.service_storm, Some((20.0, 5.0)));
        assert_eq!(o.simulate_taskbar_created, [300]);
        assert_eq!(o.simulate_dpi, [(100, 120), (200, 96)]);
        assert_eq!(o.simulate_display_change, [400]);
        assert_eq!(o.simulate_theme, [(100, false), (200, true)]);
        assert_eq!(o.simulate_fullscreen, [(100, true), (300, false)]);
        assert_eq!(o.simulate_clock_change, [(100, ClockKind::Time), (200, ClockKind::Resume)]);
        assert_eq!(o.test_fullscreen_window, Some((500, 1000)), "the window never stays longer than a second");
        assert_eq!(o.simulate_pointer, Some(PathBuf::from("p.txt")));
        assert_eq!(o.test_script_stall, Some(("my/x".into(), 4000)));
        assert_eq!(o.test_panic, Some(700));
    }

    #[test]
    fn bad_hidden_flag_values_are_usage_errors() {
        assert!(p(&["--seconds"]).is_err());
        assert!(p(&["--seconds", "soon"]).is_err());
        assert!(p(&["--simulate-dpi", "100"]).is_err());
        assert!(p(&["--simulate-dpi", "100:5"]).is_err());
        assert!(p(&["--simulate-theme", "100:grey"]).is_err());
        assert!(p(&["--service-storm", "20:5"]).unwrap_err().contains("--fake-services"));
        assert!(p(&["--test-script-stall", "nocolon"]).is_err());
    }

    #[test]
    fn wm_port_is_a_normal_run_on_another_port() {
        let o = run(&["--wm-port", "7000"]);
        assert_eq!(o.wm_port, Some(7000));
        assert!(!o.gated, "the real services stay real");
        assert_eq!(run(&[]).wm_port, None);
        for bad in ["0", "65536", "x", "-1"] {
            assert!(p(&["--wm-port", bad]).unwrap_err().contains("1 to 65535"), "{bad}");
        }
        assert!(p(&["--wm-port"]).unwrap_err().contains("needs a value"));
    }

    #[test]
    fn every_settings_verb_and_inspect_are_in_the_usage_text() {
        for verb in crate::settings::grammar::VERBS {
            assert!(USAGE.contains(&format!("rsb settings {verb}")), "{verb}");
        }
        for line in [
            "rsb settings get [--bar NAME]",
            "rsb settings preview <preset>|--all [--theme dark|light|both] [--width N] [--scale S] [--mine [--zones mine|preset]]",
            "rsb settings move <widget> <bar>.<zone>[:<index>] [--from BAR[.ZONE[:INDEX]]]",
            "rsb settings change <file.json | ->",
            "rsb settings undo [N]",
            "rsb settings restore <bar.toml|style.css>",
            "rsb settings log [--last N]",
            "rsb inspect [widget] [--bar NAME] [--style] [--depth N] [--redact] [--json]",
        ] {
            assert!(USAGE.contains(line), "{line}");
        }
        assert!(USAGE.contains("(the settings verbs, install and uninstall answer 0, 1 or 2 only)"));
    }

    #[test]
    fn install_check_parses_its_options() {
        let Cmd::InstallCheck { file, picture } = p(&["install", "--check", "a.rsblook"]).unwrap().cmd else {
            panic!()
        };
        assert_eq!(file, PathBuf::from("a.rsblook"));
        assert_eq!(picture, PictureOpts { themes: vec![Scheme::Dark, Scheme::Light], width: 1440, scale: 1.0 });
        let words = ["install", "--theme", "light", "--check", "a.rsblook", "--width", "800", "--scale", "2"];
        let Cmd::InstallCheck { picture, .. } = p(&words).unwrap().cmd else { panic!() };
        assert_eq!(picture, PictureOpts { themes: vec![Scheme::Light], width: 800, scale: 2.0 });
        for bad in [
            &["install", "--check"][..],
            &["install", "--check", "a", "--theme", "blue"],
            &["install", "--check", "a", "--width", "10"],
            &["install", "--check", "a", "--scale", "9"],
            &["install", "--check", "a", "--developer"],
            &["install", "--check", "a", "--approve", "x/y=read:media"],
            &["install", "--check", "a", "sha256:0123"],
            &["install", "--check", "a", "--bogus"],
        ] {
            assert!(p(bad).is_err(), "{bad:?}");
        }
        assert!(USAGE.contains("rsb install --check <file.rsblook> [--theme dark|light|both] [--width N] [--scale S]"));
    }

    #[test]
    fn install_takes_a_hash_approvals_and_flags() {
        let hash = "sha256:0123";
        assert_eq!(
            p(&["install", hash]).unwrap().cmd,
            Cmd::Install { hash: hash.into(), approve: Vec::new(), developer: false }
        );
        let words = [
            "install",
            "--approve",
            "page011/np=read:media",
            hash,
            "--approve",
            "page011/np=exec:[\"tasklist\",\"/fo\",\"csv\"]",
            "--approve",
            "page011/np=file:a=b",
            "--developer",
        ];
        let approve = [
            ("page011/np", "read:media"),
            ("page011/np", "exec:[\"tasklist\",\"/fo\",\"csv\"]"),
            ("page011/np", "file:a=b"),
        ]
        .map(|(r, i)| (r.to_string(), i.to_string()))
        .to_vec();
        assert_eq!(p(&words).unwrap().cmd, Cmd::Install { hash: hash.into(), approve, developer: true });
        // The hash is checked by the install (a JSON refusal), not here.
        assert_eq!(
            p(&["install", "nope"]).unwrap().cmd,
            Cmd::Install { hash: "nope".into(), approve: Vec::new(), developer: false }
        );
        for bad in [
            &["install"][..],
            &["install", hash, "--approve"],
            &["install", hash, "--approve", "page011/np"],
            &["install", hash, "--approve", "=read:media"],
            &["install", hash, "--approve", "page011/np="],
            &["install", hash, "another"],
            &["install", hash, "--width", "800"],
            &["install", hash, "--apply"],
        ] {
            assert!(p(bad).is_err(), "{bad:?}");
        }
        assert!(USAGE.contains("rsb install <hash> [--approve <widget>=<item>]... [--developer]"));
    }

    #[test]
    fn uninstall_needs_an_id() {
        let id = "page011-studio";
        for (words, force) in [
            (&["uninstall", id][..], false),
            (&["uninstall", id, "--force"], true),
            (&["uninstall", "--force", id], true),
        ] {
            assert_eq!(p(words).unwrap().cmd, Cmd::Uninstall { id: id.into(), force }, "{words:?}");
        }
        for bad in [&["uninstall"][..], &["uninstall", "a", "b"], &["uninstall", "--all"], &["uninstall", "--force"]] {
            assert!(p(bad).unwrap_err().contains("usage: rsb uninstall <id> [--force]"), "{bad:?}");
        }
        assert!(USAGE.contains("rsb uninstall <id> [--force]"));
        assert!(p(&["unintsall"]).unwrap_err().contains("did you mean 'uninstall'?"));
        assert!(p(&["instal"]).unwrap_err().contains("did you mean 'install'?"));
    }

    #[test]
    fn render_no_io_refuses_live() {
        let Cmd::Render(r) = p(&["render", "--out", "a.png"]).unwrap().cmd else { panic!() };
        assert!(!r.no_io);
        let Cmd::Render(r) = p(&["render", "--out", "a.png", "--no-io", "--preset", "glass"]).unwrap().cmd else {
            panic!()
        };
        assert!(r.no_io && !r.live);
        for bad in
            [&["render", "--out", "a.png", "--no-io", "--live"][..], &["render", "--live", "--no-io", "--out", "a"]]
        {
            assert!(p(bad).unwrap_err().contains("--no-io cannot be used with --live"), "{bad:?}");
        }
        assert!(USAGE.contains("[--live | --no-io]"));
    }

    #[test]
    fn look_sandbox_is_not_in_usage() {
        assert!(!USAGE.contains("look-sandbox"));
        let words = [
            "look-sandbox",
            "0123456789abcdef0123456789abcdef-42",
            "--theme",
            "dark",
            "--width",
            "1440",
            "--scale",
            "1.5",
        ];
        assert_eq!(
            p(&words).unwrap().cmd,
            Cmd::LookSandbox {
                run: "0123456789abcdef0123456789abcdef-42".into(),
                picture: PictureOpts { themes: vec![Scheme::Dark], width: 1440, scale: 1.5 }
            }
        );
        for bad in [&["look-sandbox"][..], &["look-sandbox", "a", "b"], &["look-sandbox", "a", "--live"]] {
            assert!(p(bad).is_err(), "{bad:?}");
        }
        // Never suggested, and not in the list of commands.
        let e = p(&["look-sandbx"]).unwrap_err();
        assert!(!e.contains("look-sandbox"), "{e}");
    }

    #[test]
    fn settings_words_become_a_settings_command_and_a_mistake_stays_in_it() {
        use crate::settings::grammar::Call;
        let Cmd::Settings(cmd) = p(&["--config-dir", "c", "settings", "get", "--bar", "main"]).unwrap().cmd else {
            panic!()
        };
        assert!(matches!(cmd.call, Call::Request(_)));
        // A mistake is still a settings command, so its refusal is the usual JSON line.
        let Cmd::Settings(cmd) = p(&["settings", "gett"]).unwrap().cmd else { panic!() };
        assert!(matches!(cmd.call, Call::Refused(_)));
        let Cmd::Settings(cmd) = p(&["settings"]).unwrap().cmd else { panic!() };
        assert!(matches!(cmd.call, Call::Refused(_)));
        assert!(p(&["setings"]).unwrap_err().contains("unknown command 'setings'; did you mean 'settings'?"));
        assert!(p(&["inspet"]).unwrap_err().contains("did you mean 'inspect'?"));
        assert!(p(&["frobnicate"]).unwrap_err().contains("settings, inspect"));
    }

    #[test]
    fn inspect_arguments() {
        let Cmd::Inspect(o) = p(&["inspect"]).unwrap().cmd else { panic!() };
        assert_eq!(
            (o.widget.clone(), o.bar.clone(), o.style, o.depth, o.redact, o.json),
            (None, None, false, 64, false, false)
        );
        let Cmd::Inspect(o) =
            p(&["inspect", "clock#utc", "--bar", "main", "--style", "--depth", "3", "--redact", "--json"]).unwrap().cmd
        else {
            panic!()
        };
        assert_eq!(o.widget.as_ref().map(|w| (w.name.as_str(), w.instance.as_deref())), Some(("clock", Some("utc"))));
        assert_eq!((o.bar.as_deref(), o.style, o.depth, o.redact, o.json), (Some("main"), true, 3, true, true));
        // `--style` with only a bar shows the bar's own root node.
        assert!(p(&["inspect", "--style", "--bar", "main"]).is_ok());
        for bad in [
            &["inspect", "--style"][..],
            &["inspect", "--depth", "0"],
            &["inspect", "--depth", "65"],
            &["inspect", "--depth", "x"],
            &["inspect", "--depth"],
            &["inspect", "--bar", "Bad Name"],
            &["inspect", "Bad Name"],
            &["inspect", "a", "b"],
            &["inspect", "--yaml"],
        ] {
            assert!(p(bad).is_err(), "{bad:?}");
        }
        assert!(p(&["inspect", "--yaml"]).unwrap_err().contains("usage: rsb inspect"));
    }
}
