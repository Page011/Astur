//! What a widget may do beyond drawing and reading services.
//!
//! A widget declares its needs in `permissions = { ... }`:
//!
//! - `exec = { "git", "C:/Tools/x.exe" }`: bare program names looked up on
//!   PATH (`.exe` only; `git` and `git.exe` are the same entry, case does not
//!   matter), or exact absolute paths to an `.exe`. `"$option:exec"` grants
//!   the program named by the widget's own `exec` option, but only when the
//!   user set that option in `bar.toml` (a widget's own default never grants
//!   anything): the first element of an array, or the first word of a string
//!   split by the Windows argument rules (`io::split_command_line`); no shell
//!   is involved. The built-in `text` widget uses this. Programs that can run
//!   any other program (`BROAD_PROGRAMS`: cmd, powershell, explorer, ...)
//!   are marked as such in the grant log line. A nested list is one fixed
//!   command line, program first (`exec = { {"tasklist", "/fo", "csv"} }`):
//!   only exactly those arguments run.
//! - `file = { "~/notes.txt", "%APPDATA%/app/*.json" }`: read and watch.
//!   Patterns start with `~`, `%APPDATA%`, `%LOCALAPPDATA%`, `%TEMP%` or a
//!   drive (`D:/data/*.csv`); `*` matches within one folder level, `**`
//!   across levels (never directly under a drive root). Network paths
//!   (`\\server\share`), device paths (`\\?\`, `\\.\`), alternate data
//!   streams (`a.txt:s`), short 8.3 names (`PROGRA~1`), trailing dots or
//!   spaces and device names (`NUL`, `COM1`) are refused, both in patterns
//!   and in the paths a widget asks for. A widget in its own folder
//!   (`widgets/<name>/`) can always read that folder; built-ins and files
//!   directly in `widgets\` have none. The services crate checks the final path of the opened file
//!   again (junctions and links), from the same handle it reads.
//! - `net = { "api.open-meteo.com", "*.example.org", "localhost:8080" }`:
//!   HTTPS hosts, lower case. A non-default port is part of the entry
//!   (`host:8443`); IP literals are listed exactly (`192.168.1.10`,
//!   `[::1]:3000`); a leading `*.` covers every host under the rest, so it
//!   is refused over a whole top-level domain or a public suffix such as
//!   `co.uk`; loopback entries (`localhost`, `127.0.0.1`, `[::1]`) must
//!   name a port. Plain `http://` is allowed only to loopback.
//! - `control = { "audio", "media", "workspaces" }`: service commands
//!   (change volume, pause media, switch workspace).
//! - `read = { "window", "media", "network" }`: services whose values are
//!   private (window titles, track names, Wi-Fi names). User widgets in the
//!   config folder get all three without declaring them (logged); built-ins
//!   declare what they use. An installed look's widgets (`.rsblook`) get
//!   only what they declare and the user approved at install
//!   (`Permissions::approved_only`), with no free reads.
//!
//! An undeclared call fails, is logged, and shows a plate such as
//! `PERMISSION - my/weather needs net:api.open-meteo.com; add it to permissions`.

use std::collections::BTreeSet;
use std::fmt;
use std::path::{Path, PathBuf};

use crate::io::{ProgramRef, quote_arg, split_command_line};
use crate::services::ServiceId;
use crate::value::Value;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Permissions {
    pub exec: Vec<String>,
    /// Full command lines (program first): a nested list in `exec`, or what
    /// a user wrote in `bar.toml` for an `$option:` entry with arguments.
    /// Only exactly these run.
    pub exec_exact: Vec<Vec<String>>,
    pub file: Vec<String>,
    /// Lower case, as written after validation.
    pub net: Vec<String>,
    pub control: Vec<ServiceId>,
    pub read: Vec<ServiceId>,
    /// `control = { "session" }`: restart, shut down and sign out, apart
    /// from `control:power` (power mode, lock, sleep), so a lock button
    /// never also holds shutdown.
    pub session: bool,
    /// `overlay = true`: may open a popup with `placement = "screen"` that
    /// covers the whole monitor, taskbar included.
    pub overlay: bool,
    /// `popups = { "name" }`: may open and close another user widget's
    /// popup by these names (its own and the built-ins' need nothing).
    pub popups: Vec<String>,
}

/// A missing permission, written the way the plate and docs write it:
/// `exec:git`, `file:~/notes.txt`, `net:api.open-meteo.com`, `control:audio`,
/// `read:window`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Need {
    Exec(String),
    File(String),
    Net(String),
    Control(ServiceId),
    Read(ServiceId),
    /// `control:session`.
    Session,
    /// `overlay`.
    Overlay,
    /// `popups:<name>`.
    Popup(String),
}

impl fmt::Display for Need {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Need::Exec(p) => write!(f, "exec:{p}"),
            Need::File(p) => write!(f, "file:{p}"),
            Need::Net(h) => write!(f, "net:{h}"),
            Need::Control(s) => write!(f, "control:{}", s.name()),
            Need::Read(s) => write!(f, "read:{}", s.name()),
            Need::Session => f.write_str("control:session"),
            Need::Overlay => f.write_str("overlay"),
            Need::Popup(n) => write!(f, "popups:{n}"),
        }
    }
}

impl Need {
    /// The same need with an absolute program path shown relative to a known
    /// folder, so a log line does not carry the user name.
    pub fn folded(self, env: &PathEnv) -> Need {
        match self {
            Need::Exec(p) if is_absolute_text(&p) => Need::Exec(fold_known_folder(&p, env)),
            other => other,
        }
    }

    /// `"<widget> needs <need>; add it to permissions"`.
    pub fn message(&self, widget: &str) -> String {
        format!("{widget} needs {self}; add it to permissions")
    }
}

/// Folders the `file` patterns may name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PathEnv {
    pub home: PathBuf,
    pub appdata: PathBuf,
    pub local_appdata: PathBuf,
    pub temp: PathBuf,
}

/// Services `control` may name.
pub const CONTROL_SERVICES: &[ServiceId] = &[
    ServiceId::Audio,
    ServiceId::Media,
    ServiceId::Workspaces,
    ServiceId::Microphone,
    ServiceId::Bluetooth,
    ServiceId::Apps,
    ServiceId::Power,
    ServiceId::Wifi,
];
/// Services `read` may name.
pub const READ_SERVICES: &[ServiceId] =
    &[ServiceId::Window, ServiceId::Media, ServiceId::Network, ServiceId::Bluetooth, ServiceId::Apps, ServiceId::Wifi];
/// What user widgets may read without declaring it. Services added to
/// `READ_SERVICES` later (device names, the app list, network names) must
/// be declared, so the grant line shows them.
pub const USER_DEFAULT_READS: &[ServiceId] = &[ServiceId::Window, ServiceId::Media, ServiceId::Network];
/// Keys of the `permissions` table.
const PERMISSION_KEYS: &str = "exec, file, net, control, read, overlay, popups";

/// What the grant line adds after a broad `control` or a private `read`.
fn control_note(id: ServiceId) -> Option<&'static str> {
    match id {
        ServiceId::Audio => Some("can change volume, mute and the default output device"),
        ServiceId::Power => Some("can lock or sleep this PC and change its power mode"),
        ServiceId::Apps => Some("can start any app in the Start menu"),
        ServiceId::Bluetooth => Some("can turn Bluetooth off and remove pairings"),
        _ => None,
    }
}

fn read_note(id: ServiceId) -> Option<&'static str> {
    match id {
        ServiceId::Wifi => Some("network names reveal where this PC is"),
        ServiceId::Bluetooth => Some("names of paired devices"),
        ServiceId::Apps => Some("every installed app"),
        _ => None,
    }
}

/// One thing an installed look's widget asks for, as the install screen
/// lists it. `id` is a `Need`'s text, canonical and stable: Settings echoes
/// it back to `rsb install --approve` and never parses it.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Item {
    pub id: String,
    pub text: String,
    /// Needs a tick: not approved unless the user ticks it.
    pub risky: bool,
    /// Why an installed look may not have it without developer mode.
    pub blocked: Option<&'static str>,
}

/// The `read:` and `control:` items: id, plain words, risky. The website's
/// `RISKY` list (`rsb-showcase/tools/build.js`) is kept the same by hand.
const SERVICE_ITEMS: &[(&str, &str, bool)] = &[
    ("read:window", "See the active window's title and app", false),
    ("read:media", "See what's playing", false),
    ("read:network", "See your connection and Wi-Fi name", true),
    ("read:wifi", "See Wi-Fi network names (they show where this PC is)", true),
    ("read:bluetooth", "See your Bluetooth device names", true),
    ("read:apps", "See every installed app", true),
    ("control:audio", "Change volume and the output device", false),
    ("control:media", "Play, pause and skip tracks", false),
    ("control:workspaces", "Switch workspaces", false),
    ("control:microphone", "Mute or unmute the microphone", true),
    ("control:bluetooth", "Turn Bluetooth off and remove devices", true),
    ("control:wifi", "Connect to or leave Wi-Fi networks", true),
    ("control:apps", "Start any app in the Start menu", true),
    ("control:power", "Lock or sleep this PC and change its power mode", true),
    ("control:session", "Restart, shut down or sign out", true),
];

/// The item an id names, in plain words. Program paths are shown folded to
/// the known folders; the id keeps them as written.
pub fn item(id: String, env: &PathEnv) -> Item {
    if let Some((_, text, risky)) = SERVICE_ITEMS.iter().find(|(i, ..)| *i == id) {
        return Item { id, text: text.to_string(), risky: *risky, blocked: None };
    }
    let show = |p: &str| if is_absolute_text(p) { fold_known_folder(p, env) } else { p.to_string() };
    let (kind, rest) = id.split_once(':').unwrap_or((&id, ""));
    let (text, blocked) = match kind {
        "net" => (
            format!("Connect to {rest}. It can send your audio device names and microphone use there."),
            net_block(rest),
        ),
        "file" => (format!("Read {rest}"), file_block(rest, env)),
        "exec" => match serde_json::from_str::<Vec<String>>(rest).unwrap_or_default().split_first() {
            Some((program, args)) => {
                let words: Vec<String> = std::iter::once(&show(program)).chain(args).map(|w| quote_arg(w)).collect();
                (format!("Run {}", words.join(" ")), program_block(program, env))
            }
            None => (format!("Run {} with any arguments", show(rest)), Some("any arguments")),
        },
        "overlay" => ("Cover the whole screen".into(), None),
        "popups" => (format!("Open the {rest} popup"), None),
        // A service the table does not know yet: its id, and a tick.
        _ => (id.clone(), None),
    };
    Item { id, text, risky: true, blocked }
}

/// `["tasklist","/fo","csv"]`: how a fixed command line reads in an item id.
fn line_json(line: &[String]) -> String {
    serde_json::to_string(line).unwrap_or_default()
}

/// Why an installed look may never run `program` (a name or a path), by the
/// lists below.
pub fn listed_block(program: &str) -> Option<&'static str> {
    let key = program_key(program.rsplit(['/', '\\']).next().unwrap_or(program));
    if BROAD_PROGRAMS.contains(&key.as_str()) {
        return Some("can run any program");
    }
    if LOOK_BLOCKED_PROGRAMS.contains(&key.as_str()) {
        return Some("can run scripts or send files");
    }
    ASTUR_PROGRAMS.contains(&key.as_str()).then_some("can change Astur")
}

/// Why an installed look may not run `program` (a bare name or an absolute
/// `.exe`) even on a fixed command line, if it may not.
fn program_block(program: &str, env: &PathEnv) -> Option<&'static str> {
    listed_block(program).or_else(|| {
        let folded = fold_known_folder(program, env);
        let user_folder = ["~/", "%APPDATA%/", "%LOCALAPPDATA%/", "%TEMP%/"].iter().any(|p| folded.starts_with(p));
        (is_absolute_text(program) && user_folder).then_some("in a folder any app can change")
    })
}

/// Why an installed look may not read `pattern`, if it may not.
fn file_block(pattern: &str, env: &PathEnv) -> Option<&'static str> {
    let broad = reads_every_file_below(pattern)
        || is_absolute_text(pattern) && reads_every_file_below(&fold_known_folder(pattern, env));
    broad.then_some("reads every file there")
}

/// Why an installed look may not connect to `entry` (as `from_value` keeps
/// it), if it may not.
fn net_block(entry: &str) -> Option<&'static str> {
    let (host, _) = parse_net_entry(entry).ok()?;
    if host.starts_with("*.") {
        return Some("covers many sites");
    }
    // `*.localhost` names resolve to this PC too (RFC 6761).
    if is_loopback_host(&host) || host.ends_with(".localhost") {
        return Some("connects to this PC");
    }
    let labels: Vec<&str> = host.split('.').collect();
    (host.starts_with('[') || is_dotted_quad(&labels)).then_some("an address, not a named site")
}

/// Programs that can start any other program. Granting one is granting
/// everything; the grant log and the docs say so.
pub const BROAD_PROGRAMS: &[&str] = &[
    "cmd",
    "powershell",
    "pwsh",
    "explorer",
    "rundll32",
    "mshta",
    "wscript",
    "cscript",
    "conhost",
    "wsl",
    "bash",
    "start",
    // Not shells, but each runs arbitrary code from its arguments (git -c, python -c, ...).
    "git",
    "python",
    "python3",
    "py",
    "node",
    "forfiles",
    "schtasks",
    "wmic",
    "msiexec",
    "regsvr32",
    "certutil",
    "pcalua",
    "msbuild",
];

/// Astur's own programs. An installed look may not run them: they change
/// Astur's settings, looks and approvals.
pub const ASTUR_PROGRAMS: &[&str] = &["rsb", "astur", "astur-settings"];

/// Programs an installed look may not run, on top of `BROAD_PROGRAMS`
/// (compared with `program_key`): interpreters that run scripts from their
/// arguments or a file, tools that move files to or from the network, the
/// LOLBAS that run code or change the system, and launchers that start
/// programs outside the look's job. The list cannot be complete; the tick
/// is the real boundary.
pub const LOOK_BLOCKED_PROGRAMS: &[&str] = &[
    // Interpreters.
    "sh",
    "perl",
    "pythonw",
    "pyw",
    "ruby",
    "php",
    "java",
    "javaw",
    "jrunscript",
    "dotnet",
    "deno",
    "bun",
    "lua",
    "tclsh",
    "wish",
    "awk",
    "gawk",
    "vim",
    "nvim",
    "busybox",
    // Data movers and LOLBAS.
    "ssh",
    "scp",
    "sftp",
    "curl",
    "wget",
    "certreq",
    "bitsadmin",
    "finger",
    "ftp",
    "tftp",
    "hh",
    "cmstp",
    "msdt",
    "regedit",
    "reg",
    "sc",
    "winget",
    "odbcconf",
    "installutil",
    "regasm",
    "regsvcs",
    "msxsl",
    "csc",
    "presentationhost",
    "syncappvpublishingserver",
    "pcwrun",
    "scriptrunner",
    "infdefaultinstall",
    "mavinject",
    // Launchers that start programs outside the job.
    "wslg",
    "wslconfig",
    "runas",
];

const DEVICE_NAMES: &[&str] = &[
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8", "com9", "lpt1", "lpt2",
    "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9", "conin$", "conout$",
];

/// `con`, `NUL.txt`, `com1 `: a name Windows opens as a device, whatever
/// the case or extension.
pub fn is_device_name(segment: &str) -> bool {
    let lower = segment.to_ascii_lowercase();
    let stem = lower.split('.').next().unwrap_or("").trim_end();
    DEVICE_NAMES.contains(&stem)
}

/// `Git.EXE` -> `git`: how program names compare.
pub fn program_key(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    lower.strip_suffix(".exe").map(str::to_string).unwrap_or(lower)
}

/// True for the programs in `BROAD_PROGRAMS` (any case, `.exe` or not).
pub fn is_broad_program(name: &str) -> bool {
    BROAD_PROGRAMS.contains(&program_key(name).as_str())
}

/// A bare program name: no folders, no drive, no `..`, no device name, `.exe`
/// or no extension.
pub fn check_program_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("empty program name".into());
    }
    if name.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(format!("program name '{name}' has spaces or control characters"));
    }
    if name.contains(['/', '\\', ':', '"']) || name.contains("..") {
        return Err(format!("'{name}' is not a bare program name; use a name found on PATH or a full path to an .exe"));
    }
    if is_device_name(name) {
        return Err(format!("'{name}' is a device name"));
    }
    if let Some((_, ext)) = name.rsplit_once('.')
        && !ext.eq_ignore_ascii_case("exe")
    {
        return Err(format!(
            "only .exe programs run; for '{name}' use {{\"cmd\", \"/d\", \"/c\", \"{name}\"}} and the exec permission \"cmd\""
        ));
    }
    Ok(())
}

/// One `exec` entry that is not `$option:`: a bare program name or an
/// absolute path to an `.exe`.
fn check_exec_entry(item: &str) -> Result<(), String> {
    if !is_absolute_text(item) {
        return check_program_name(item);
    }
    check_path_text(item, false)?;
    if !item.to_ascii_lowercase().ends_with(".exe") {
        return Err(format!("'{item}' must be an .exe"));
    }
    Ok(())
}

/// A nested list in `exec`: one fixed command line. The program is checked
/// like a plain entry; the arguments are passed as they are, so only control
/// characters (NUL among them) are refused.
fn fixed_line(line: &[Value]) -> Result<Vec<String>, String> {
    let words: Vec<String> = line
        .iter()
        .map(|w| w.as_str().map(str::to_string).ok_or("a command line holds only strings"))
        .collect::<Result<_, _>>()?;
    let Some((program, args)) = words.split_first() else { return Err("an empty command line".into()) };
    check_exec_entry(program)?;
    if args.iter().any(|a| a.chars().any(char::is_control)) {
        return Err(format!("an argument of '{program}' has control characters"));
    }
    Ok(words)
}

/// Lexical checks shared by file patterns and requested paths. `pattern`
/// allows `*` and the `~` / `%VAR%` first segment.
pub fn check_path_text(text: &str, pattern: bool) -> Result<(), String> {
    if text.is_empty() {
        return Err("empty path".into());
    }
    if text.chars().any(char::is_control) {
        return Err("a path cannot hold control characters".into());
    }
    if text.starts_with("\\\\") || text.starts_with("//") || text.starts_with("\\/") || text.starts_with("/\\") {
        return Err("network and device paths (\\\\server, \\\\?\\, \\\\.\\) are not allowed".into());
    }
    let bytes = text.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b == b':' && !(i == 1 && bytes[0].is_ascii_alphabetic()) {
            return Err("':' is only allowed after a drive letter (no alternate data streams)".into());
        }
    }
    if !pattern && text.contains(['*', '?']) {
        return Err("a path cannot hold * or ?".into());
    }
    if text.contains(['<', '>', '"', '|']) || (pattern && text.contains('?')) {
        return Err("a path cannot hold < > \" | or ?".into());
    }
    for (i, seg) in text.split(['/', '\\']).enumerate() {
        if i == 0 && (seg == "~" || seg.starts_with('%') || (seg.len() == 2 && seg.ends_with(':'))) {
            continue;
        }
        if seg.is_empty() {
            if i == 0 {
                return Err("a path must start with ~, %APPDATA%, %LOCALAPPDATA%, %TEMP% or a drive".into());
            }
            continue;
        }
        if seg == "." || seg == ".." {
            return Err("'.' and '..' are not allowed in a path".into());
        }
        if seg.ends_with('.') || seg.ends_with(' ') {
            return Err(format!("'{seg}' ends with a dot or a space, which Windows drops"));
        }
        if is_device_name(seg) {
            return Err(format!("'{seg}' is a device name"));
        }
        let b = seg.as_bytes();
        if b.windows(2).any(|w| w[0] == b'~' && w[1].is_ascii_digit()) {
            return Err(format!("'{seg}' looks like a short (8.3) name; use the long name"));
        }
    }
    Ok(())
}

/// A URL a widget asked for, as far as permissions care.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedUrl {
    pub https: bool,
    /// Lower case, trailing dot removed; IPv6 literals keep their brackets.
    pub host: String,
    pub port: u16,
    /// The port was written in the URL.
    pub explicit_port: bool,
    /// Everything after the authority (`/v1/forecast?x=1`), `/` when empty.
    pub path_and_query: String,
}

impl ParsedUrl {
    pub fn default_port(&self) -> u16 {
        if self.https { 443 } else { 80 }
    }

    /// `host`, or `host:port` for a non-default port: what a `net` entry
    /// must say.
    pub fn authority(&self) -> String {
        if self.port == self.default_port() { self.host.clone() } else { format!("{}:{}", self.host, self.port) }
    }

    pub fn is_loopback(&self) -> bool {
        is_loopback_host(&self.host)
    }
}

fn is_loopback_host(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "[::1]")
}

fn check_host(host: &str) -> Result<(), String> {
    if host.is_empty() {
        return Err("no host".into());
    }
    if !host.is_ascii() {
        return Err("host names must be ASCII (write internationalised names in their xn-- form)".into());
    }
    if let Some(inner) = host.strip_prefix('[') {
        let inner = inner.strip_suffix(']').ok_or("unclosed '[' in host")?;
        if inner.is_empty() || !inner.bytes().all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.') {
            return Err(format!("bad IPv6 address '{host}'"));
        }
        return Ok(());
    }
    if host.len() > 253 {
        return Err("host name too long".into());
    }
    for label in host.split('.') {
        if label.is_empty() || label.len() > 63 {
            return Err(format!("bad host name '{host}'"));
        }
        if !label.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_') {
            return Err(format!("bad host name '{host}'"));
        }
    }
    // Other spellings of an address (2130706433, 0x7f.1, 127.1) reach hosts a name check would not expect.
    let labels: Vec<&str> = host.split('.').collect();
    if labels.iter().any(|l| l.starts_with("0x")) {
        return Err(format!("'{host}' is not a host name or a dotted IPv4 address"));
    }
    if labels.iter().all(|l| is_numeric_label(l)) && !is_dotted_quad(&labels) {
        return Err(format!("'{host}' is not a dotted IPv4 address like 192.168.1.10"));
    }
    Ok(())
}

fn is_numeric_label(label: &str) -> bool {
    !label.is_empty() && label.bytes().all(|b| b.is_ascii_digit())
}

fn is_dotted_quad(labels: &[&str]) -> bool {
    labels.len() == 4
        && labels.iter().all(|l| {
            is_numeric_label(l) && (l.len() == 1 || !l.starts_with('0')) && l.parse::<u16>().is_ok_and(|n| n <= 255)
        })
}

/// Splits `host[:port]` (host already lower case). IPv6 in brackets.
fn split_host_port(auth: &str) -> Result<(String, Option<u16>), String> {
    let (host, port) = if auth.starts_with('[') {
        match auth.find(']') {
            Some(end) => {
                let rest = &auth[end + 1..];
                let port = match rest.strip_prefix(':') {
                    Some(p) => Some(p),
                    None if rest.is_empty() => None,
                    None => return Err(format!("bad host '{auth}'")),
                };
                (&auth[..=end], port)
            }
            None => return Err("unclosed '[' in host".into()),
        }
    } else {
        match auth.rsplit_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (auth, None),
        }
    };
    let port = match port {
        None => None,
        Some(p) => match p.parse::<u16>() {
            Ok(n) if n > 0 && p.bytes().all(|b| b.is_ascii_digit()) => Some(n),
            _ => return Err(format!("bad port '{p}'")),
        },
    };
    let host = host.strip_suffix('.').unwrap_or(host);
    check_host(host)?;
    Ok((host.to_string(), port))
}

/// Strict URL parsing for permission checks. Refuses what URL parsers
/// disagree on: user info (`@`), backslashes, `%` escapes in the host,
/// spaces and control characters anywhere, non-ASCII hosts, and plain
/// `http://` to anything but loopback.
pub fn parse_url(url: &str) -> Result<ParsedUrl, String> {
    if url.len() > 8192 {
        return Err("URL longer than 8192 bytes".into());
    }
    if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("URL has spaces or control characters".into());
    }
    if url.contains('\\') {
        return Err("URL has a backslash; use /".into());
    }
    let starts = |p: &str| url.get(..p.len()).is_some_and(|h| h.eq_ignore_ascii_case(p));
    let (https, rest) = if starts("https://") {
        (true, &url[8..])
    } else if starts("http://") {
        (false, &url[7..])
    } else {
        return Err("URL must start with https:// (or http:// for localhost)".into());
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (auth, tail) = rest.split_at(end);
    if auth.contains('@') {
        return Err("URL user names and passwords ('@') are not allowed".into());
    }
    if auth.contains('%') {
        return Err("'%' escapes are not allowed in the host".into());
    }
    let (host, port) = split_host_port(&auth.to_ascii_lowercase())?;
    let explicit_port = port.is_some();
    let port = port.unwrap_or(if https { 443 } else { 80 });
    if !https && !is_loopback_host(&host) {
        return Err("plain http:// is only allowed to localhost; use https://".into());
    }
    let tail = tail.split('#').next().unwrap_or("");
    let path_and_query = if tail.is_empty() {
        "/".to_string()
    } else if tail.starts_with('?') {
        format!("/{tail}")
    } else {
        tail.to_string()
    };
    Ok(ParsedUrl { https, host, port, explicit_port, path_and_query })
}

/// An address handed to the shell must not carry characters that a browser
/// launcher may read as command-line syntax. Spaces, control characters and
/// backslashes are already refused by `parse_url`.
pub fn open_url_text_ok(url: &str) -> Result<(), String> {
    match url.chars().find(|c| matches!(c, '"' | '\'' | '<' | '>' | '^' | '`' | '{' | '}' | '|')) {
        Some(c) => Err(format!("the address has '{c}'; write it as a % escape")),
        None => Ok(()),
    }
}

/// One `net` entry: `host`, `*.domain`, `host:port`, `[v6]:port`.
/// Two-label public suffixes that a `*.` entry may not stand directly in
/// front of: the entry would grant every registrant under them. Not the
/// whole public suffix list, only the common ones.
const PUBLIC_SUFFIXES: &[&str] = &[
    "co.uk",
    "org.uk",
    "ac.uk",
    "gov.uk",
    "me.uk",
    "ltd.uk",
    "plc.uk",
    "net.uk",
    "sch.uk",
    "com.au",
    "net.au",
    "org.au",
    "edu.au",
    "gov.au",
    "asn.au",
    "id.au",
    "co.nz",
    "org.nz",
    "net.nz",
    "govt.nz",
    "ac.nz",
    "school.nz",
    "co.jp",
    "or.jp",
    "ne.jp",
    "ac.jp",
    "go.jp",
    "co.in",
    "net.in",
    "org.in",
    "co.za",
    "org.za",
    "com.br",
    "com.cn",
    "com.mx",
    "com.sg",
    "com.hk",
    "co.kr",
    "com.tr",
    "com.ar",
    "co.id",
    "co.il",
];

fn parse_net_entry(entry: &str) -> Result<(String, Option<u16>), String> {
    let lower = entry.to_ascii_lowercase();
    if lower.contains(['/', '@', '%', '\\']) || lower.contains("://") {
        return Err(format!("'{entry}' must be a host name like \"api.example.com\", without https:// or a path"));
    }
    let (host, port) = match lower.strip_prefix("*.") {
        Some(rest) => {
            let (h, p) = split_host_port(rest)?;
            (format!("*.{h}"), p)
        }
        None => split_host_port(&lower)?,
    };
    if host == "*" || host.contains('*') && !host.starts_with("*.") {
        return Err(format!("'{entry}': only a leading '*.' is allowed"));
    }
    if let Some(domain) = host.strip_prefix("*.") {
        let labels: Vec<&str> = domain.split('.').collect();
        if domain.starts_with('[') || labels.len() < 2 {
            return Err(format!(
                "'{entry}' would cover a whole top-level domain; name a domain like \"*.example.com\""
            ));
        }
        if PUBLIC_SUFFIXES.contains(&domain) {
            return Err(format!(
                "'{entry}' would cover every site under a public suffix; name a domain like \"*.example.{domain}\""
            ));
        }
        if labels.iter().all(|l| is_numeric_label(l)) {
            return Err(format!("'{entry}': a wildcard cannot be used with an IP address; list the address"));
        }
    }
    if is_loopback_host(&host) && port.is_none() {
        return Err(format!("'{entry}' must name a port, e.g. \"{host}:8080\""));
    }
    Ok((host, port))
}

fn file_prefix(first: &str, env: &PathEnv) -> Option<PathBuf> {
    if first == "~" {
        return Some(env.home.clone());
    }
    match first.to_ascii_uppercase().as_str() {
        "%APPDATA%" => Some(env.appdata.clone()),
        "%LOCALAPPDATA%" => Some(env.local_appdata.clone()),
        "%TEMP%" => Some(env.temp.clone()),
        d if d.len() == 2 && d.ends_with(':') && d.as_bytes()[0].is_ascii_alphabetic() => {
            Some(PathBuf::from(format!("{d}\\")))
        }
        _ => None,
    }
}

/// Lower-case path components, drive first (`c:`), separators dropped.
fn components(path: &Path) -> Vec<String> {
    path.to_string_lossy().split(['/', '\\']).filter(|s| !s.is_empty()).map(str::to_lowercase).collect()
}

fn segment_matches(pat: &str, seg: &str) -> bool {
    match pat.split_once('*') {
        None => pat == seg,
        Some((head, rest)) => {
            let Some(after) = seg.strip_prefix(head) else { return false };
            if rest.is_empty() {
                return true;
            }
            (0..=after.len()).filter(|&i| after.is_char_boundary(i)).any(|i| segment_matches(rest, &after[i..]))
        }
    }
}

fn parts_match(pats: &[String], parts: &[String]) -> bool {
    match pats.split_first() {
        None => parts.is_empty(),
        Some((p, rest)) if p == "**" => (0..=parts.len()).any(|i| parts_match(rest, &parts[i..])),
        Some((p, rest)) => match parts.split_first() {
            Some((s, more)) => segment_matches(p, s) && parts_match(rest, more),
            None => false,
        },
    }
}

/// Appends `entry` unless the list holds it: item ids must not repeat.
fn add<T: PartialEq>(list: &mut Vec<T>, entry: T) {
    if !list.contains(&entry) {
        list.push(entry);
    }
}

impl Permissions {
    /// From the Luau table (as a `Value`). Each key takes a list of strings
    /// (a single string is a list of one). Unknown keys and bad entries are
    /// errors naming the key and entry: `permissions.net[1]: ...`.
    pub fn from_value(v: &Value) -> Result<Permissions, String> {
        let map = match v {
            Value::Nil => return Ok(Permissions::default()),
            Value::Map(m) => m,
            Value::List(l) if l.is_empty() => return Ok(Permissions::default()),
            other => return Err(format!("permissions must be a table, got {}", other.type_name())),
        };
        let mut p = Permissions::default();
        for (key, val) in map {
            if !matches!(key.as_str(), "exec" | "file" | "net" | "control" | "read" | "overlay" | "popups") {
                return Err(format!("unknown permission '{key}' ({PERMISSION_KEYS})"));
            }
            if key == "overlay" {
                match val {
                    Value::Bool(b) => p.overlay = *b,
                    other => {
                        return Err(format!("permissions.overlay must be true or false, got {}", other.type_name()));
                    }
                }
                continue;
            }
            // (position in the list, entry), so errors name the entry even
            // when fixed command lines sit between plain ones.
            let mut items: Vec<(usize, &str)> = Vec::new();
            match val {
                Value::Str(s) => items.push((0, s.as_str())),
                Value::List(l) => {
                    for (i, x) in l.iter().enumerate() {
                        match x {
                            Value::List(line) if key == "exec" => add(
                                &mut p.exec_exact,
                                fixed_line(line).map_err(|e| format!("permissions.exec[{}]: {e}", i + 1))?,
                            ),
                            _ => items.push((
                                i,
                                x.as_str().ok_or_else(|| format!("permissions.{key}[{}] must be a string", i + 1))?,
                            )),
                        }
                    }
                }
                Value::Map(m) if m.is_empty() => {}
                other => return Err(format!("permissions.{key} must be a list of strings, got {}", other.type_name())),
            }
            for (i, item) in items {
                let at = |e: String| format!("permissions.{key}[{}]: {e}", i + 1);
                match key.as_str() {
                    "exec" => {
                        if let Some(opt) = item.strip_prefix("$option:") {
                            if opt.is_empty()
                                || !opt.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
                            {
                                return Err(at(format!("'{item}': option names use a-z, 0-9 and _")));
                            }
                        } else {
                            check_exec_entry(item).map_err(at)?;
                        }
                        add(&mut p.exec, item.to_string());
                    }
                    "file" => {
                        check_path_text(item, true).map_err(at)?;
                        let mut segs = item.split(['/', '\\']);
                        let first = segs.next().unwrap_or("");
                        let known = first == "~"
                            || ["%APPDATA%", "%LOCALAPPDATA%", "%TEMP%"].iter().any(|v| first.eq_ignore_ascii_case(v))
                            || (first.len() == 2 && first.ends_with(':'));
                        if !known {
                            return Err(at(format!(
                                "'{item}' must start with ~, %APPDATA%, %LOCALAPPDATA%, %TEMP% or a drive like D:"
                            )));
                        }
                        let second = segs.find(|s| !s.is_empty());
                        if first.ends_with(':') && second.is_none_or(|s| s.contains('*')) {
                            return Err(at(format!("'{item}' would allow a whole drive; name a folder")));
                        }
                        add(&mut p.file, item.to_string());
                    }
                    "net" => {
                        let (host, port) = parse_net_entry(item).map_err(at)?;
                        let entry = match port {
                            Some(n) => format!("{host}:{n}"),
                            None => host,
                        };
                        add(&mut p.net, entry);
                    }
                    "control" if item == "session" => p.session = true,
                    "popups" => {
                        let ok = !item.is_empty()
                            && item.len() <= 32
                            && item
                                .bytes()
                                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-');
                        if !ok {
                            return Err(at(format!("'{item}': popup names use a-z, 0-9, _ and -, at most 32")));
                        }
                        add(&mut p.popups, item.to_string());
                    }
                    "control" | "read" => {
                        let allowed = if key == "control" { CONTROL_SERVICES } else { READ_SERVICES };
                        let id = ServiceId::from_name(item).filter(|id| allowed.contains(id)).ok_or_else(|| {
                            let mut names: Vec<&str> = allowed.iter().map(|s| s.name()).collect();
                            if key == "control" {
                                names.push("session");
                            }
                            at(format!("'{item}' is not one of {}", names.join(", ")))
                        })?;
                        add(if key == "control" { &mut p.control } else { &mut p.read }, id);
                    }
                    other => {
                        return Err(format!("unknown permission '{other}' ({PERMISSION_KEYS})"));
                    }
                }
            }
        }
        Ok(p)
    }

    /// Replaces each `$option:<key>` exec entry with the program the user
    /// set for that option in `bar.toml` (`user_option(key)`, None when the
    /// user did not set it: then nothing is granted). Returns the resolved
    /// permissions and one note per resolved option for the grant log
    /// (`$option:exec = git`).
    ///
    /// An option that is only a program (`"git"`) grants that program with
    /// any arguments; one with arguments (`"git status"`) grants exactly
    /// that command line, so a user who writes a command does not hand the
    /// widget the whole program.
    pub fn with_options(
        &self,
        env: &PathEnv,
        user_option: &dyn Fn(&str) -> Option<Value>,
    ) -> (Permissions, Vec<String>) {
        let mut out = self.clone();
        let mut notes = Vec::new();
        out.exec.clear();
        for e in &self.exec {
            let Some(key) = e.strip_prefix("$option:") else {
                out.exec.push(e.clone());
                continue;
            };
            let argv: Vec<String> = match user_option(key) {
                Some(Value::Str(s)) => split_command_line(&s),
                // A word that is not a string grants nothing: cut short, the list
                // would be one program and allow it with any arguments.
                Some(Value::List(l)) => {
                    l.iter().map(|v| v.as_str().map(str::to_string)).collect::<Option<Vec<_>>>().unwrap_or_default()
                }
                _ => Vec::new(),
            };
            let Some(program) = argv.first().cloned() else { continue };
            let ok = if is_absolute_text(&program) {
                check_path_text(&program, false).is_ok() && program.to_ascii_lowercase().ends_with(".exe")
            } else {
                check_program_name(&program).is_ok()
            };
            let shown = fold_known_folder(&program, env);
            if ok && argv.len() == 1 {
                notes.push(format!("{e} = {shown}"));
                if !out.exec.contains(&program) {
                    out.exec.push(program);
                }
            } else if ok {
                notes.push(format!("{e} = {shown} with {} argument(s), only that command line", argv.len() - 1));
                out.exec_exact.push(argv);
            } else {
                notes.push(format!("{e} not granted: '{shown}' is not a program name"));
            }
        }
        (out, notes)
    }

    pub fn check_exec(&self, program: &ProgramRef) -> Result<(), Need> {
        match program {
            ProgramRef::Name(name) => {
                let key = program_key(name);
                let ok = check_program_name(name).is_ok()
                    && self.exec.iter().any(|e| !e.starts_with('$') && !is_absolute_text(e) && program_key(e) == key);
                if ok { Ok(()) } else { Err(Need::Exec(key)) }
            }
            ProgramRef::Path(path) => {
                let want = normalise_path_text(&path.to_string_lossy());
                let ok = self.exec.iter().any(|e| is_absolute_text(e) && normalise_path_text(e) == want);
                if ok { Ok(()) } else { Err(Need::Exec(path.to_string_lossy().replace('\\', "/"))) }
            }
        }
    }

    /// `check_exec` plus the fixed command lines (`exec_exact`).
    /// `args` is None when the call is a raw command line (`rsb.exec.shell`),
    /// which only a grant without argument limits can allow.
    pub fn check_exec_args(&self, program: &ProgramRef, args: Option<&[String]>) -> Result<(), Need> {
        let denied = match self.check_exec(program) {
            Ok(()) => return Ok(()),
            Err(need) => need,
        };
        let Some(args) = args else { return Err(denied) };
        let same_program = |first: &str| match program {
            ProgramRef::Name(n) => !is_absolute_text(first) && program_key(first) == program_key(n),
            ProgramRef::Path(p) => {
                is_absolute_text(first) && normalise_path_text(first) == normalise_path_text(&p.to_string_lossy())
            }
        };
        let mut named = false;
        for line in &self.exec_exact {
            let Some((first, rest)) = line.split_first() else { continue };
            if same_program(first) {
                if rest == args {
                    return Ok(());
                }
                named = true;
            }
        }
        match (named, denied) {
            (true, Need::Exec(p)) => {
                Err(Need::Exec(format!("{p} (only the arguments listed in its permissions or in bar.toml)")))
            }
            (_, other) => Err(other),
        }
    }

    /// `url` comes from `parse_url`.
    pub fn check_net(&self, url: &ParsedUrl) -> Result<(), Need> {
        let ok = self.net.iter().any(|e| {
            let Ok((host, port)) = parse_net_entry(e) else { return false };
            let port_ok = port.unwrap_or(url.default_port()) == url.port;
            let host_ok = match host.strip_prefix("*.") {
                Some(domain) => url.host.len() > domain.len() + 1 && url.host.ends_with(&format!(".{domain}")),
                None => host == url.host,
            };
            port_ok && host_ok
        });
        if ok { Ok(()) } else { Err(Need::Net(url.authority())) }
    }

    /// `path` must already be absolute and normalised (no `..`). Refused
    /// outright when it fails `check_path_text`.
    pub fn check_file(&self, path: &Path, widget_dir: &Path, env: &PathEnv) -> Result<(), Need> {
        let text = path.to_string_lossy();
        let need = || Need::File(display_path(path, env));
        if check_path_text(&text, false).is_err() || !is_absolute_text(&text) {
            return Err(need());
        }
        let parts = components(path);
        let dir = components(widget_dir);
        if !dir.is_empty() && parts.len() >= dir.len() && parts[..dir.len()] == dir[..] {
            return Ok(());
        }
        for pattern in &self.file {
            let mut segs = pattern.split(['/', '\\']).filter(|s| !s.is_empty());
            let Some(base) = segs.next().and_then(|f| file_prefix(f, env)) else { continue };
            let mut pats = components(&base);
            pats.extend(segs.map(str::to_lowercase));
            if parts_match(&pats, &parts) {
                return Ok(());
            }
        }
        Err(need())
    }

    pub fn check_control(&self, service: ServiceId) -> Result<(), Need> {
        if self.control.contains(&service) { Ok(()) } else { Err(Need::Control(service)) }
    }

    /// Restart, shut down, sign out.
    pub fn check_session(&self) -> Result<(), Need> {
        if self.session { Ok(()) } else { Err(Need::Session) }
    }

    /// A popup with `placement = "screen"`.
    pub fn check_overlay(&self) -> Result<(), Need> {
        if self.overlay { Ok(()) } else { Err(Need::Overlay) }
    }

    /// Opening or closing another user widget's popup by name.
    pub fn check_popup(&self, name: &str) -> Result<(), Need> {
        if self.popups.iter().any(|n| n == name) { Ok(()) } else { Err(Need::Popup(name.to_string())) }
    }

    /// Reading `window`, `media` or `network` values. Other services need
    /// nothing.
    pub fn check_read(&self, service: ServiceId) -> Result<(), Need> {
        if !READ_SERVICES.contains(&service) || self.read.contains(&service) {
            Ok(())
        } else {
            Err(Need::Read(service))
        }
    }

    /// What user widgets in the config folder get without declaring it.
    pub fn grant_user_defaults(&mut self) {
        for s in USER_DEFAULT_READS {
            if !self.read.contains(s) {
                self.read.push(*s);
            }
        }
    }

    /// The entries whose item id is in `ids`: an installed widget's
    /// declaration against what the user approved. Ids name entries exactly
    /// as `from_value` keeps them, so a file edited after install can only
    /// lose grants.
    pub fn approved_only(&self, ids: &BTreeSet<String>) -> Permissions {
        fn kept<T: Clone>(list: &[T], ids: &BTreeSet<String>, need: impl Fn(T) -> Need) -> Vec<T> {
            list.iter().filter(|x| ids.contains(&need((*x).clone()).to_string())).cloned().collect()
        }
        let has = |need: Need| ids.contains(&need.to_string());
        Permissions {
            exec: kept(&self.exec, ids, Need::Exec),
            exec_exact: kept(&self.exec_exact, ids, |l| Need::Exec(line_json(&l))),
            file: kept(&self.file, ids, Need::File),
            net: kept(&self.net, ids, Need::Net),
            control: kept(&self.control, ids, Need::Control),
            read: kept(&self.read, ids, Need::Read),
            session: self.session && has(Need::Session),
            overlay: self.overlay && has(Need::Overlay),
            popups: kept(&self.popups, ids, Need::Popup),
        }
    }

    /// Every item, as the install screen lists them.
    pub fn items(&self, env: &PathEnv) -> Vec<Item> {
        let mut needs: Vec<Need> = self.read.iter().copied().map(Need::Read).collect();
        needs.extend(self.control.iter().copied().map(Need::Control));
        needs.extend(self.session.then_some(Need::Session));
        needs.extend(self.net.iter().cloned().map(Need::Net));
        needs.extend(self.file.iter().cloned().map(Need::File));
        needs.extend(self.exec_exact.iter().map(|l| Need::Exec(line_json(l))));
        needs.extend(self.exec.iter().cloned().map(Need::Exec));
        needs.extend(self.overlay.then_some(Need::Overlay));
        needs.extend(self.popups.iter().cloned().map(Need::Popup));
        needs.into_iter().map(|n| item(n.to_string(), env)).collect()
    }

    /// The granted list for the log line `granted my/weather: <this>`, e.g.
    /// `net:api.open-meteo.com, exec:cmd (can run any program)`; `nothing`
    /// when empty.
    pub fn describe(&self) -> String {
        self.describe_in(None)
    }

    /// `describe`, with program paths shown relative to the known folders
    /// when `env` is given.
    pub fn describe_in(&self, env: Option<&PathEnv>) -> String {
        let show = |t: &str| match env {
            Some(env) if is_absolute_text(t) => fold_known_folder(t, env),
            _ => t.to_string(),
        };
        let mut parts = Vec::new();
        for e in &self.exec {
            if is_broad_program(e) {
                parts.push(format!("exec:{} (can run any program)", show(e)));
            } else {
                parts.push(format!("exec:{} (any arguments)", show(e)));
            }
        }
        for line in &self.exec_exact {
            let shown: Vec<String> = line.iter().map(|w| show(w)).collect();
            parts.push(format!("exec:{} (only these arguments)", shown.join(" ")));
        }
        parts.extend(self.file.iter().map(|f| {
            // The grant as typed, and as it reads once the home folder and
            // the other known folders are folded: `C:/Users/Pat/**` is `~/**`
            // for the user whose home that is.
            let broad = reads_every_file_below(f)
                || env.is_some_and(|env| is_absolute_text(f) && reads_every_file_below(&fold_known_folder(f, env)));
            if broad { format!("file:{f} (can read every file there)") } else { format!("file:{f}") }
        }));
        parts.extend(self.net.iter().map(|n| format!("net:{n}")));
        parts.extend(self.control.iter().map(|s| match control_note(*s) {
            Some(note) => format!("control:{} ({note})", s.name()),
            None => format!("control:{}", s.name()),
        }));
        if self.session {
            parts.push("control:session (can restart, shut down or sign out this PC)".into());
        }
        parts.extend(self.read.iter().map(|s| match read_note(*s) {
            Some(note) => format!("read:{} ({note})", s.name()),
            None => format!("read:{}", s.name()),
        }));
        if self.overlay {
            parts.push("overlay (can cover the whole screen)".into());
        }
        parts.extend(self.popups.iter().map(|n| format!("popups:{n}")));
        // exec and click may name the same program: say it once.
        let mut seen = std::collections::HashSet::new();
        parts.retain(|p| seen.insert(p.clone()));
        if parts.is_empty() { "nothing".into() } else { parts.join(", ") }
    }
}

/// A pattern that is a known folder (or `C:/Users`, or `~/AppData`, which
/// holds `%APPDATA%` and `%LOCALAPPDATA%`) followed by `**` reaches every file
/// below that folder. So does one whose first level has a `*` anywhere and
/// that has a `**` further down: `~/*.*/**` is every dot folder, `.ssh` and
/// `.aws` among them, and `~/*e*/**` is Desktop, Documents and more. Under `C:/Users` the level after it is a user's home folder
/// (named or wildcarded), so `C:/Users/Pat/**` and `C:/Users/*/AppData/**`
/// read a whole profile just as `~/**` and `~/AppData/**` do.
fn reads_every_file_below(pattern: &str) -> bool {
    let mut segs = pattern.split(['/', '\\']).filter(|s| !s.is_empty());
    let first = segs.next().unwrap_or("").to_ascii_lowercase();
    let mut rest: Vec<&str> = segs.collect();
    let known = ["~", "%appdata%", "%localappdata%", "%temp%"].contains(&first.as_str());
    let users =
        first.len() == 2 && first.ends_with(':') && rest.first().is_some_and(|s| s.eq_ignore_ascii_case("users"));
    if users {
        rest.remove(0);
        if rest.first().is_some_and(|s| *s != "**") {
            rest.remove(0);
            strip_appdata(&mut rest);
        }
    } else if !known {
        return false;
    } else if first == "~" {
        strip_appdata(&mut rest);
    }
    rest.first().is_some_and(|s| s.contains('*')) && rest.contains(&"**")
}

/// `AppData`, `AppData/Local`, `AppData/Roaming`, `AppData/LocalLow` and
/// `AppData/Local/Temp` under the home folder are the known folders by
/// another name: drop them so the rest is judged the same way.
fn strip_appdata(rest: &mut Vec<&str>) {
    let is = |rest: &Vec<&str>, name: &str| rest.first().is_some_and(|s| s.eq_ignore_ascii_case(name));
    if !is(rest, "appdata") {
        return;
    }
    rest.remove(0);
    if is(rest, "local") {
        rest.remove(0);
        if is(rest, "temp") {
            rest.remove(0);
        }
    } else if is(rest, "roaming") || is(rest, "locallow") {
        rest.remove(0);
    }
}

fn is_absolute_text(t: &str) -> bool {
    let b = t.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'/' || b[2] == b'\\')
}

fn normalise_path_text(t: &str) -> String {
    t.replace('/', "\\").to_lowercase()
}

/// A path as a plate shows it: `~/...` under the home folder, else with `/`.
fn display_path(path: &Path, env: &PathEnv) -> String {
    let parts = components(path);
    let home = components(&env.home);
    if !home.is_empty() && parts.len() > home.len() && parts[..home.len()] == home[..] {
        let original: Vec<String> =
            path.to_string_lossy().split(['/', '\\']).filter(|s| !s.is_empty()).map(str::to_string).collect();
        return format!("~/{}", original[home.len()..].join("/"));
    }
    path.to_string_lossy().replace('\\', "/")
}

/// `C:/Users/me/AppData/Local/Temp/x.exe` -> `%TEMP%/x.exe`, and likewise
/// for the other known folders; any other path keeps its text with `/`.
pub fn fold_known_folder(text: &str, env: &PathEnv) -> String {
    let lower = |s: &str| s.replace('/', "\\").to_lowercase();
    let full = lower(text);
    for (prefix, label) in
        [(&env.temp, "%TEMP%"), (&env.local_appdata, "%LOCALAPPDATA%"), (&env.appdata, "%APPDATA%"), (&env.home, "~")]
    {
        let base = lower(&prefix.to_string_lossy());
        let base = base.trim_end_matches('\\');
        if !base.is_empty() && full.len() > base.len() && full.starts_with(base) && full.as_bytes()[base.len()] == b'\\'
        {
            let original = text.replace('\\', "/");
            let rest = original.get(base.len()..).unwrap_or("").trim_start_matches('/');
            return format!("{label}/{rest}");
        }
    }
    text.replace('\\', "/")
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    fn list(items: &[&str]) -> Value {
        Value::List(items.iter().map(|s| Value::Str(s.to_string())).collect())
    }

    fn perms(pairs: &[(&str, &[&str])]) -> Result<Permissions, String> {
        let m: BTreeMap<String, Value> = pairs.iter().map(|(k, v)| (k.to_string(), list(v))).collect();
        Permissions::from_value(&Value::Map(m))
    }

    fn env() -> PathEnv {
        PathEnv {
            home: PathBuf::from("C:\\Users\\Pat"),
            appdata: PathBuf::from("C:\\Users\\Pat\\AppData\\Roaming"),
            local_appdata: PathBuf::from("C:\\Users\\Pat\\AppData\\Local"),
            temp: PathBuf::from("C:\\Users\\Pat\\AppData\\Local\\Temp"),
        }
    }

    #[test]
    fn exec_names_and_paths() {
        let p = perms(&[("exec", &["git", "C:/Tools/x.exe"])]).unwrap();
        assert!(p.check_exec(&ProgramRef::Name("git".into())).is_ok());
        assert!(p.check_exec(&ProgramRef::Name("GIT.exe".into())).is_ok());
        assert_eq!(p.check_exec(&ProgramRef::Name("curl".into())), Err(Need::Exec("curl".into())));
        assert!(p.check_exec(&ProgramRef::Path(PathBuf::from("c:\\tools\\X.EXE"))).is_ok());
        assert!(p.check_exec(&ProgramRef::Path(PathBuf::from("C:\\Tools\\y.exe"))).is_err());
        assert!(p.check_exec(&ProgramRef::Name("..\\git".into())).is_err());
        for bad in ["git.bat", "a/b", "nul", "x:y", "C:/x.bat", "\\\\srv\\x.exe", "two words", ""] {
            assert!(perms(&[("exec", &[bad])]).is_err(), "{bad}");
        }
        assert!(perms(&[("exec", &["git.bat"])]).unwrap_err().contains("cmd"));
    }

    #[test]
    fn option_programs_need_a_user_value() {
        let p = perms(&[("exec", &["$option:exec", "$option:click"])]).unwrap();
        let user = |k: &str| match k {
            "exec" => Some(Value::Str("\"C:/Program Files/Git/bin/git.exe\" status --short".into())),
            "click" => None,
            _ => None,
        };
        let (r, notes) = p.with_options(&env(), &user);
        assert!(r.exec.is_empty(), "arguments were written, so only that command line is granted");
        assert_eq!(
            r.exec_exact,
            vec![vec!["C:/Program Files/Git/bin/git.exe".to_string(), "status".into(), "--short".into()]]
        );
        assert_eq!(notes.len(), 1);
        let (r, _) = p.with_options(&env(), &|_| Some(Value::List(vec![Value::Str("whoami".into())])));
        assert!(r.check_exec(&ProgramRef::Name("whoami".into())).is_ok());
        let (r, notes) = p.with_options(&env(), &|_| Some(Value::Str("..\\evil".into())));
        assert!(r.exec.is_empty() && notes[0].contains("not granted"));
        assert!(perms(&[("exec", &["$option:Bad"])]).is_err());
    }

    #[test]
    fn an_option_with_arguments_grants_only_that_command_line() {
        let p = perms(&[("exec", &["$option:exec"])]).unwrap();
        let word = |s: &str| {
            let s = s.to_string();
            move |_: &str| Some(Value::Str(s.clone()))
        };
        let (r, notes) = p.with_options(&env(), &word("git status --short"));
        assert!(r.exec.is_empty(), "no blanket grant for git");
        let git = ProgramRef::Name("git".into());
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(r.check_exec_args(&git, Some(&args(&["status", "--short"]))).is_ok());
        assert!(r.check_exec_args(&git, Some(&args(&["-c", "core.pager=calc", "log"]))).is_err());
        assert!(r.check_exec_args(&git, Some(&args(&[]))).is_err());
        assert!(r.check_exec_args(&git, None).is_err(), "a raw command line never matches");
        let Err(Need::Exec(why)) = r.check_exec_args(&git, Some(&args(&["log"]))) else { panic!() };
        assert!(why.contains("or in bar.toml"), "{why}");
        assert!(notes[0].contains("only that command line"), "{notes:?}");
        assert!(r.describe().contains("exec:git status --short (only these arguments)"), "{}", r.describe());
        // A program on its own is still the whole program, any arguments.
        let (r, _) = p.with_options(&env(), &word("whoami"));
        assert!(r.check_exec_args(&ProgramRef::Name("whoami".into()), Some(&args(&["/all"]))).is_ok());
        // A list works like the string form.
        let (r, _) =
            p.with_options(&env(), &|_| Some(Value::List(vec![Value::Str("git".into()), Value::Str("log".into())])));
        assert!(r.check_exec_args(&git, Some(&args(&["log"]))).is_ok());
        assert!(r.check_exec_args(&git, Some(&args(&["log", "-p"]))).is_err());
    }

    #[test]
    fn the_same_grant_is_listed_once() {
        let p = perms(&[("exec", &["$option:exec", "$option:click"])]).unwrap();
        let (r, _) = p.with_options(&env(), &|_| Some(Value::Str("cmd".into())));
        assert_eq!(r.describe(), "exec:cmd (can run any program)");
    }

    #[test]
    fn programs_that_run_code_from_their_arguments_are_marked_broad() {
        for name in ["git", "python", "node", "certutil", "msbuild", "regsvr32", "WMIC.exe"] {
            assert!(is_broad_program(name), "{name}");
        }
        assert!(!is_broad_program("whoami"));
        let p = perms(&[("exec", &["git", "whoami"])]).unwrap();
        assert_eq!(p.describe(), "exec:git (can run any program), exec:whoami (any arguments)");
    }

    #[test]
    fn program_paths_in_logs_and_needs_are_folded_to_known_folders() {
        let e = env();
        assert_eq!(fold_known_folder("C:/Users/Pat/AppData/Local/Temp/x.exe", &e), "%TEMP%/x.exe");
        assert_eq!(fold_known_folder("c:/USERS/pat/tools/y.exe", &e), "~/tools/y.exe");
        assert_eq!(fold_known_folder("D:\\Tools\\z.exe", &e), "D:/Tools/z.exe");
        let p = perms(&[("exec", &["C:/Users/Pat/tools/y.exe"])]).unwrap();
        assert_eq!(p.describe_in(Some(&e)), "exec:~/tools/y.exe (any arguments)");
        let need = Need::Exec("C:/Users/Pat/tools/y.exe".into()).folded(&e);
        assert_eq!(need.to_string(), "exec:~/tools/y.exe");
        let (_, notes) = perms(&[("exec", &["$option:exec"])])
            .unwrap()
            .with_options(&e, &|_| Some(Value::Str("\"C:/Users/Pat/tools/y.exe\"".into())));
        assert_eq!(notes, vec!["$option:exec = ~/tools/y.exe".to_string()]);
    }

    #[test]
    fn an_option_list_with_a_word_that_is_not_text_grants_nothing() {
        // Cut short at the 1, it would be just "cmd": cmd with any arguments.
        let list = Value::List(vec![Value::Str("cmd".into()), Value::Int(1), Value::Str("/c".into())]);
        let (p, _) = perms(&[("exec", &["$option:exec"])]).unwrap().with_options(&env(), &|_| Some(list.clone()));
        assert!(p.exec.is_empty() && p.exec_exact.is_empty(), "{}", p.describe());
    }

    #[test]
    fn broad_file_grants_say_so() {
        let p = perms(&[("file", &["~/**", "%APPDATA%/**", "~/Documents/**", "~/a.txt"])]).unwrap();
        let want = [
            "file:~/** (can read every file there)",
            "file:%APPDATA%/** (can read every file there)",
            "file:~/Documents/**",
            "file:~/a.txt",
        ];
        assert_eq!(p.describe(), want.join(", "));
    }

    #[test]
    fn a_double_star_under_a_known_folder_or_the_users_folder_says_so() {
        let p =
            perms(&[("file", &["~/*/**", "C:/Users/**", "c:\\users\\*\\**", "C:/Users/*/notes.txt", "D:/data/**"])])
                .unwrap();
        let want = [
            "file:~/*/** (can read every file there)",
            "file:C:/Users/** (can read every file there)",
            "file:c:\\users\\*\\** (can read every file there)",
            "file:C:/Users/*/notes.txt",
            "file:D:/data/**",
        ];
        assert_eq!(p.describe(), want.join(", "));
    }

    #[test]
    fn appdata_and_dot_folder_patterns_say_so() {
        let every = [
            "~/AppData/**",
            "~/appdata/*/**",
            "~/AppData/Local/**",
            "~/AppData/Roaming/**",
            "~/AppData/LocalLow/**",
            "~/AppData/Local/Temp/**",
            "~/*.*/**",
            "~/.*/**",
            "~/.*/*/**",
            "~/*e*/**",
            "~/*/Documents/**",
            "%LOCALAPPDATA%/*/*/User Data/**",
        ];
        for pat in every {
            let p = perms(&[("file", &[pat])]).unwrap();
            assert_eq!(p.describe(), format!("file:{pat} (can read every file there)"), "{pat}");
        }
        let narrow = [
            "~/AppData/Roaming/Pat/**",
            "~/AppData/Local/Temp/rsb/**",
            "~/.config/**",
            "~/Music/*/**",
            "~/.*/config.toml",
        ];
        for pat in narrow {
            let p = perms(&[("file", &[pat])]).unwrap();
            assert_eq!(p.describe(), format!("file:{pat}"), "{pat}");
        }
    }

    #[test]
    fn a_users_home_by_absolute_path_says_so_like_the_tilde_forms() {
        let e = env();
        let every = [
            "C:/Users/Pat/**",
            "c:\\users\\pat\\**",
            "C:/Users/Pat/*/**",
            "C:/Users/Pat/AppData/**",
            "C:/Users/Pat/AppData/Local/**",
            "C:/Users/Pat/AppData/Roaming/**",
            "C:/Users/Pat/AppData/Local/Temp/**",
            "C:/Users/*/AppData/**",
            "C:/Users/*/AppData/Local/**",
            "C:/Users/*/AppData/Roaming/**",
            "C:/Users/*/AppData/LocalLow/**",
            "C:/Users/*/.*/**",
            "C:/Users/P*/**",
            "C:/Users/*/D*/**",
        ];
        for pat in every {
            let p = perms(&[("file", &[pat])]).unwrap();
            let want = format!("file:{pat} (can read every file there)");
            assert_eq!(p.describe(), want, "{pat}");
            assert_eq!(p.describe_in(Some(&e)), want, "{pat} with the folders known");
        }
        let narrow = [
            "C:/Users/Pat/Documents/**",
            "C:/Users/Pat/AppData/Roaming/Pat/**",
            "C:/Users/Pat/AppData/Local/Temp/rsb/**",
            "C:/Users/*/Documents/**",
            "C:/Users/*/AppData/Roaming/Pat/**",
            "C:/Users/*/notes.txt",
            "C:/Users/Pat/*.txt",
        ];
        for pat in narrow {
            let p = perms(&[("file", &[pat])]).unwrap();
            assert_eq!(p.describe(), format!("file:{pat}"), "{pat}");
            assert_eq!(p.describe_in(Some(&e)), format!("file:{pat}"), "{pat} with the folders known");
        }
    }

    #[test]
    fn a_home_folder_outside_users_is_judged_through_the_known_folders() {
        let e = PathEnv {
            home: PathBuf::from("D:\\home\\Pat"),
            appdata: PathBuf::from("D:\\home\\Pat\\AppData\\Roaming"),
            local_appdata: PathBuf::from("D:\\home\\Pat\\AppData\\Local"),
            temp: PathBuf::from("D:\\home\\Pat\\AppData\\Local\\Temp"),
        };
        for pat in ["D:/home/Pat/**", "D:/home/Pat/*/**", "D:/home/Pat/AppData/**", "D:/home/Pat/.*/**"] {
            let p = perms(&[("file", &[pat])]).unwrap();
            assert_eq!(p.describe_in(Some(&e)), format!("file:{pat} (can read every file there)"), "{pat}");
            assert_eq!(p.describe(), format!("file:{pat}"), "without the folders there is nothing to compare: {pat}");
        }
        let p = perms(&[("file", &["D:/home/Pat/Documents/**", "D:/home/Other/**"])]).unwrap();
        assert_eq!(p.describe_in(Some(&e)), "file:D:/home/Pat/Documents/**, file:D:/home/Other/**");
    }

    #[test]
    fn drive_wide_patterns_are_refused() {
        for bad in ["C:/**", "C:/*/**", "C:/*/**/*", "C:/*", "C:/u*/x", "C:", "C:/"] {
            assert!(perms(&[("file", &[bad])]).is_err(), "{bad}");
        }
        assert!(perms(&[("file", &["C:/Users/*/notes.txt", "D:/data/**/*.csv"])]).is_ok());
    }

    #[test]
    fn the_widgets_own_folder_itself_is_allowed_as_a_working_folder() {
        let e = env();
        let wdir = PathBuf::from("C:\\Users\\Pat\\AppData\\Roaming\\rsb\\widgets\\my");
        let p = Permissions::default();
        assert!(p.check_file(&wdir, &wdir, &e).is_ok());
        assert!(p.check_file(&wdir.join("x.txt"), &wdir, &e).is_ok());
        assert!(p.check_file(wdir.parent().unwrap(), &wdir, &e).is_err());
        assert!(p.check_file(&wdir, Path::new(""), &e).is_err(), "no folder of its own: nothing is implicit");
    }

    #[test]
    fn wildcards_and_numeric_hosts_cannot_reach_what_they_do_not_name() {
        for bad in [
            "*.com",
            "*.uk",
            "*.co.uk",
            "*.com.au",
            "*.CO.NZ:8443",
            "*.1",
            "*.0.0.1",
            "*.127.0.0.1",
            "*.[::1]",
            "2130706433",
            "0x7f.1",
            "0x7f000001",
            "127.1",
            "1.2.3",
            "010.1.1.1",
            "256.1.1.1",
        ] {
            assert!(perms(&[("net", &[bad])]).is_err(), "{bad}");
        }
        for bad in ["https://2130706433/", "https://0x7f.1/", "https://127.1/"] {
            assert!(parse_url(bad).is_err(), "{bad}");
        }
        let p = perms(&[("net", &["192.168.1.10", "*.example.co.uk", "localhost:8080"])]).unwrap();
        assert!(p.check_net(&parse_url("https://192.168.1.10/").unwrap()).is_ok());
        assert!(p.check_net(&parse_url("https://a.example.co.uk/").unwrap()).is_ok());
        assert!(p.check_net(&parse_url("http://127.0.0.1/").unwrap()).is_err());
    }

    #[test]
    fn text_handed_to_the_shell_has_no_command_line_syntax() {
        assert!(open_url_text_ok("https://example.com/a?b=c&d=%22x%22").is_ok());
        for bad in [
            "https://e.com/\"%20--x",
            "https://e.com/a^b",
            "https://e.com/<a>",
            "https://e.com/a|b",
            "https://e.com/`x`",
            "https://e.com/'x'",
        ] {
            assert!(open_url_text_ok(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn net_rules() {
        let p = perms(&[("net", &["API.Example.com", "*.example.org", "localhost:8080", "host:8443", "[::1]:3000"])])
            .unwrap();
        let ok = |u: &str| p.check_net(&parse_url(u).unwrap()).is_ok();
        assert!(ok("https://api.example.com/v1?x=1"));
        assert!(ok("HTTPS://api.example.com./"));
        assert!(ok("https://a.b.example.org"));
        assert!(!ok("https://example.org"), "*.domain is subdomains only");
        assert!(!ok("https://api.example.com:444/"));
        assert!(ok("http://localhost:8080/x"));
        assert!(!ok("http://localhost:8081/x"));
        assert!(ok("https://host:8443"));
        assert!(ok("http://[::1]:3000/"));
        assert_eq!(p.check_net(&parse_url("https://evil.com:8443/").unwrap()), Err(Need::Net("evil.com:8443".into())));
        for bad in [
            "https://user@api.example.com/",
            "https://api.example.com\\@evil.com/",
            "https://api%2eexample.com/",
            "http://example.com/",
            "ftp://x/",
            "https://exa mple.com/",
            "https://b\u{fc}cher.de/",
            "https://:443/",
            "https://host:0/",
            "https://host:99999/",
            "https://[::1/",
        ] {
            assert!(parse_url(bad).is_err(), "{bad}");
        }
        for bad in ["localhost", "127.0.0.1", "*", "a*.b.com", "https://x.com", "x.com/path", "*.", ""] {
            assert!(perms(&[("net", &[bad])]).is_err(), "{bad}");
        }
        let u = parse_url("https://x.com?q").unwrap();
        assert_eq!((u.path_and_query.as_str(), u.port, u.explicit_port), ("/?q", 443, false));
    }

    #[test]
    fn file_rules() {
        let e = env();
        let wdir = PathBuf::from("C:\\Users\\Pat\\AppData\\Roaming\\rsb\\widgets\\my");
        let p = perms(&[("file", &["~/notes.txt", "%APPDATA%/app/*.json", "D:/data/**/*.csv"])]).unwrap();
        let ok = |s: &str| p.check_file(Path::new(s), &wdir, &e).is_ok();
        assert!(ok("C:\\Users\\Pat\\notes.txt"));
        assert!(ok("c:\\users\\pat\\NOTES.txt"));
        assert!(ok("C:\\Users\\Pat\\AppData\\Roaming\\app\\a.json"));
        assert!(!ok("C:\\Users\\Pat\\AppData\\Roaming\\app\\sub\\a.json"));
        assert!(ok("D:\\data\\x.csv") && ok("D:\\data\\a\\b\\x.csv"));
        assert!(ok("C:\\Users\\Pat\\AppData\\Roaming\\rsb\\widgets\\my\\icon.png"), "own folder");
        assert!(!ok("C:\\Users\\Pat\\AppData\\Roaming\\rsb\\widgets\\other.luau"));
        for bad in [
            "C:\\Users\\Pat\\notes.txt:secret",
            "\\\\server\\share\\notes.txt",
            "\\\\?\\C:\\Users\\Pat\\notes.txt",
            "C:\\Users\\Pat\\notes.txt.",
            "C:\\PROGRA~1\\x.txt",
            "C:\\Users\\Pat\\nul",
            "C:\\Users\\Pat\\..\\Pat\\notes.txt",
        ] {
            assert!(!ok(bad), "{bad}");
        }
        assert_eq!(
            p.check_file(Path::new("C:\\Users\\Pat\\secret.txt"), &wdir, &e),
            Err(Need::File("~/secret.txt".into()))
        );
        for bad in ["notes.txt", "C:/**", "\\\\srv\\x", "~/a:b", "~/../x", "%WINDIR%/x", "~/x?"] {
            assert!(perms(&[("file", &[bad])]).is_err(), "{bad}");
        }
    }

    #[test]
    fn control_read_and_describe() {
        let p = perms(&[("control", &["audio"]), ("read", &["window"])]).unwrap();
        assert!(p.check_control(ServiceId::Audio).is_ok());
        assert_eq!(p.check_control(ServiceId::Media), Err(Need::Control(ServiceId::Media)));
        assert!(p.check_read(ServiceId::Window).is_ok() && p.check_read(ServiceId::System).is_ok());
        assert_eq!(p.check_read(ServiceId::Media), Err(Need::Read(ServiceId::Media)));
        assert!(perms(&[("control", &["system"])]).is_err());
        assert!(perms(&[("read", &["audio"])]).is_err());
        assert!(perms(&[("netw", &["x.com"])]).unwrap_err().contains("unknown permission 'netw'"));
        // An unknown key is refused even when its list is empty.
        assert!(perms(&[("nett", &[])]).unwrap_err().contains("unknown permission 'nett'"));
        let mut u = Permissions::default();
        assert_eq!(u.describe(), "nothing");
        u.grant_user_defaults();
        assert_eq!(u.describe(), "read:window, read:media, read:network");
        let b = perms(&[("exec", &["cmd"]), ("net", &["a.com"])]).unwrap();
        assert_eq!(b.describe(), "exec:cmd (can run any program), net:a.com");
        assert_eq!(
            Need::Net("api.open-meteo.com".into()).message("my/weather"),
            "my/weather needs net:api.open-meteo.com; add it to permissions"
        );
        assert_eq!(Permissions::from_value(&Value::Nil), Ok(Permissions::default()));
        assert!(Permissions::from_value(&Value::Str("x".into())).is_err());
    }

    #[test]
    fn session_overlay_and_popups_are_declared_apart_from_control() {
        let map = |pairs: Vec<(&str, Value)>| Value::Map(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect());
        let list = |items: &[&str]| Value::List(items.iter().map(|s| Value::Str(s.to_string())).collect());
        let p = Permissions::from_value(&map(vec![
            ("control", list(&["audio", "session"])),
            ("overlay", Value::Bool(true)),
            ("popups", list(&["my-panel"])),
        ]))
        .unwrap();
        assert!(p.check_session().is_ok() && p.check_overlay().is_ok() && p.check_popup("my-panel").is_ok());
        assert_eq!(p.check_popup("other"), Err(Need::Popup("other".into())));
        assert_eq!(
            p.describe(),
            "control:audio (can change volume, mute and the default output device), \
             control:session (can restart, shut down or sign out this PC), overlay (can cover the whole screen), \
             popups:my-panel"
        );
        let none = Permissions::default();
        assert_eq!(none.check_session().unwrap_err().message("w"), "w needs control:session; add it to permissions");
        assert_eq!(none.check_overlay().unwrap_err().to_string(), "overlay");
        assert!(Permissions::from_value(&map(vec![("overlay", Value::Str("yes".into()))])).is_err());
        assert!(Permissions::from_value(&map(vec![("popups", list(&["Bad Name"]))])).is_err());
        let err = Permissions::from_value(&map(vec![("control", list(&["shutdown"]))])).unwrap_err();
        assert!(err.contains("session"), "{err}");
        // The default grant stays what it was: new private reads must be declared.
        let mut u = Permissions::default();
        u.grant_user_defaults();
        assert_eq!(u.read, USER_DEFAULT_READS);
    }

    fn strings(words: &[&str]) -> Vec<String> {
        words.iter().map(|s| s.to_string()).collect()
    }

    fn exec(entries: Vec<Value>) -> Result<Permissions, String> {
        Permissions::from_value(&Value::Map([("exec".to_string(), Value::List(entries))].into()))
    }

    fn word(s: &str) -> Value {
        Value::Str(s.into())
    }

    /// Every kind of entry, a few of each.
    fn every() -> Permissions {
        let mut m: BTreeMap<String, Value> = BTreeMap::new();
        m.insert("read".into(), list(&["window", "media", "network", "wifi", "bluetooth", "apps"]));
        m.insert(
            "control".into(),
            list(&["audio", "media", "workspaces", "microphone", "bluetooth", "wifi", "apps", "power", "session"]),
        );
        m.insert("net".into(), list(&["api.example.com"]));
        m.insert("file".into(), list(&["~/notes.txt"]));
        m.insert(
            "exec".into(),
            Value::List(vec![list(&["tasklist", "/fo", "csv"]), word("C:/Users/Pat/tools/x.exe"), word("cmd")]),
        );
        m.insert("overlay".into(), Value::Bool(true));
        m.insert("popups".into(), list(&["my-panel"]));
        Permissions::from_value(&Value::Map(m)).unwrap()
    }

    #[test]
    fn exec_nested_list_is_a_fixed_command_line() {
        let p = exec(vec![word("whoami"), list(&["tasklist", "/fo", "csv"])]).unwrap();
        assert_eq!(p.exec, strings(&["whoami"]));
        assert_eq!(p.exec_exact, vec![strings(&["tasklist", "/fo", "csv"])]);
        let tl = ProgramRef::Name("tasklist".into());
        assert!(p.check_exec_args(&tl, Some(&strings(&["/fo", "csv"]))).is_ok());
        let Err(Need::Exec(why)) = p.check_exec_args(&tl, Some(&strings(&["/v"]))) else { panic!() };
        assert_eq!(why, "tasklist (only the arguments listed in its permissions or in bar.toml)");
        assert!(p.check_exec_args(&tl, None).is_err(), "a raw command line never matches a fixed one");
        assert!(p.describe().contains("exec:tasklist /fo csv (only these arguments)"), "{}", p.describe());
        // Arguments may hold spaces; they are passed as they are.
        assert!(exec(vec![list(&["tasklist", "/fi", "STATUS eq running"])]).is_ok());
        let err = exec(vec![word("whoami"), list(&[])]).unwrap_err();
        assert!(err.starts_with("permissions.exec[2]: ") && err.contains("empty"), "{err}");
        for bad in ["a\0b", "a\nb", "\u{1b}[31m"] {
            assert!(exec(vec![list(&["tasklist", bad])]).is_err(), "{bad:?}");
        }
        assert!(exec(vec![Value::List(vec![word("tasklist"), Value::Int(1)])]).is_err());
        // Only exec takes command lines.
        let m = Value::Map([("file".to_string(), Value::List(vec![list(&["~/a.txt"])]))].into());
        assert!(Permissions::from_value(&m).is_err());
    }

    #[test]
    fn exec_nested_list_checks_its_program() {
        assert!(exec(vec![list(&["C:/Tools/x.exe", "--once"])]).is_ok());
        assert!(exec(vec![list(&["GIT.exe", "status"])]).is_ok());
        for bad in ["git.bat", "a/b", "nul", "x:y", "$option:exec", "C:/x.bat", "\\\\srv\\x.exe", "two words", ""] {
            let err = exec(vec![list(&[bad, "x"])]).unwrap_err();
            assert!(err.starts_with("permissions.exec[1]: "), "{bad}: {err}");
        }
    }

    fn ids(ids: &[&str]) -> BTreeSet<String> {
        ids.iter().map(|i| i.to_string()).collect()
    }

    #[test]
    fn approved_only_keeps_the_entries_whose_id_is_approved() {
        let declared = every();
        let got = declared.approved_only(&ids(&[
            "read:window",
            "control:media",
            "net:api.example.com",
            "net:other.example.com",
            "exec:[\"tasklist\",\"/fo\",\"csv\"]",
            "popups:my-panel",
        ]));
        let want = Permissions {
            read: vec![ServiceId::Window],
            control: vec![ServiceId::Media],
            net: strings(&["api.example.com"]),
            exec_exact: vec![strings(&["tasklist", "/fo", "csv"])],
            popups: strings(&["my-panel"]),
            ..Permissions::default()
        };
        assert_eq!(got, want);
        let all = declared.items(&env()).into_iter().map(|i| i.id).collect();
        assert_eq!(declared.approved_only(&all), declared);
        // As written, not as the program compares: an edit cannot widen a match.
        assert!(exec(vec![word("GIT")]).unwrap().approved_only(&ids(&["exec:git"])).exec.is_empty());
        // A plain name cannot be spelled like a fixed line's id.
        assert!(exec(vec![word("[\"tasklist\"]")]).is_err());
    }

    #[test]
    fn repeated_entries_are_one_item() {
        let mut m: BTreeMap<String, Value> = BTreeMap::new();
        m.insert("net".into(), list(&["api.example.com", "API.example.com"]));
        m.insert("file".into(), list(&["~/a.txt", "~/a.txt"]));
        let line = || list(&["tasklist", "/v"]);
        m.insert("exec".into(), Value::List(vec![word("whoami"), line(), word("whoami"), line()]));
        let got: Vec<String> =
            Permissions::from_value(&Value::Map(m)).unwrap().items(&env()).into_iter().map(|i| i.id).collect();
        assert_eq!(got, ["net:api.example.com", "file:~/a.txt", "exec:[\"tasklist\",\"/v\"]", "exec:whoami"]);
    }

    fn blocks_in(p: &Permissions, env: &PathEnv) -> Vec<(String, &'static str)> {
        p.items(env).into_iter().filter_map(|i| i.blocked.map(|why| (i.id, why))).collect()
    }

    fn blocks(p: &Permissions) -> Vec<(String, &'static str)> {
        blocks_in(p, &env())
    }

    fn fixed(words: &[&str]) -> Permissions {
        exec(vec![list(words)]).unwrap()
    }

    #[test]
    fn items_block_plain_exec() {
        let p = exec(vec![word("whoami"), word("cmd"), word("C:/Tools/x.exe"), list(&["whoami", "/all"])]).unwrap();
        assert_eq!(
            blocks(&p),
            vec![
                ("exec:whoami".to_string(), "any arguments"),
                ("exec:cmd".to_string(), "any arguments"),
                ("exec:C:/Tools/x.exe".to_string(), "any arguments"),
            ]
        );
    }

    #[test]
    fn items_block_broad_programs_and_their_fixed_lines() {
        for line in [
            &["cmd", "/c", "dir"][..],
            &["PowerShell.EXE", "-c", "x"],
            &["git", "status"],
            &["C:/Windows/System32/cmd.exe", "/c", "dir"],
            &["C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe"],
        ] {
            let p = fixed(line);
            assert_eq!(blocks(&p), vec![(format!("exec:{}", line_json(&strings(line))), "can run any program")]);
        }
        assert!(blocks(&fixed(&["whoami", "/all"])).is_empty());
        assert!(blocks(&fixed(&["C:/Windows/System32/tasklist.exe", "/fo", "csv"])).is_empty());
    }

    #[test]
    fn items_block_look_blocked_programs() {
        // Written out, not read from the list: a name that drops out of it fails here.
        for name in [
            "reg",
            "sc",
            "winget",
            "ssh",
            "scp",
            "bitsadmin",
            "regedit",
            "dotnet",
            "java",
            "ruby",
            "perl",
            "runas",
            "wslg",
            "curl",
        ] {
            let p = fixed(&[name, "x"]);
            assert_eq!(blocks(&p), vec![(format!("exec:[\"{name}\",\"x\"]"), "can run scripts or send files")]);
        }
        for name in LOOK_BLOCKED_PROGRAMS {
            assert!(!is_broad_program(name), "{name} is in both lists");
        }
        let p = fixed(&["C:/Windows/System32/CURL.EXE", "https://example.com"]);
        assert_eq!(blocks(&p)[0].1, "can run scripts or send files");
    }

    #[test]
    fn items_block_astur_programs() {
        for line in [&["rsb", "settings"][..], &["Astur.exe"], &["astur-settings", "--install", "x"]] {
            assert_eq!(blocks(&fixed(line))[0].1, "can change Astur", "{line:?}");
        }
        let p = fixed(&["C:/Program Files/Astur/rsb.exe", "trigger", "x"]);
        assert_eq!(blocks(&p)[0].1, "can change Astur");
    }

    #[test]
    fn items_block_programs_in_user_folders() {
        for path in [
            "C:/Users/Pat/tools/x.exe",
            "c:\\users\\pat\\AppData\\Roaming\\x.exe",
            "C:/Users/Pat/AppData/Local/Programs/x.exe",
            "C:/Users/Pat/AppData/Local/Temp/x.exe",
        ] {
            let p = fixed(&[path]);
            assert_eq!(
                blocks(&p),
                vec![(format!("exec:{}", line_json(&strings(&[path]))), "in a folder any app can change")]
            );
        }
        for path in ["C:/Program Files/Tools/x.exe", "D:/Tools/x.exe", "C:/Users/Other/x.exe"] {
            assert!(blocks(&fixed(&[path])).is_empty(), "{path}");
        }
        // A home folder outside C:/Users is found through the known folders.
        let e = PathEnv {
            home: PathBuf::from("D:\\home\\Pat"),
            appdata: PathBuf::from("D:\\home\\Pat\\AppData\\Roaming"),
            local_appdata: PathBuf::from("D:\\home\\Pat\\AppData\\Local"),
            temp: PathBuf::from("D:\\home\\Pat\\AppData\\Local\\Temp"),
        };
        assert_eq!(blocks_in(&fixed(&["D:/home/Pat/bin/x.exe"]), &e)[0].1, "in a folder any app can change");
    }

    #[test]
    fn items_block_loopback_ip_and_wildcards() {
        let p = perms(&[(
            "net",
            &[
                "*.example.com",
                "localhost:8080",
                "127.0.0.1:3000",
                "[::1]:3000",
                "dev.localhost:8443",
                "192.168.1.10",
                "[fe80::1]:443",
                "api.example.com",
                "api.example.com:8443",
            ],
        )])
        .unwrap();
        assert_eq!(
            blocks(&p),
            vec![
                ("net:*.example.com".to_string(), "covers many sites"),
                ("net:localhost:8080".to_string(), "connects to this PC"),
                ("net:127.0.0.1:3000".to_string(), "connects to this PC"),
                ("net:[::1]:3000".to_string(), "connects to this PC"),
                ("net:dev.localhost:8443".to_string(), "connects to this PC"),
                ("net:192.168.1.10".to_string(), "an address, not a named site"),
                ("net:[fe80::1]:443".to_string(), "an address, not a named site"),
            ]
        );
    }

    #[test]
    fn items_block_broad_file_patterns() {
        let p = perms(&[(
            "file",
            &["~/**", "%APPDATA%/**", "C:/Users/Pat/**", "~/.*/**", "~/Documents/**", "~/notes.txt", "D:/data/**"],
        )])
        .unwrap();
        let ids: Vec<String> = blocks(&p).into_iter().map(|(id, why)| format!("{id} {why}")).collect();
        assert_eq!(
            ids,
            vec![
                "file:~/** reads every file there",
                "file:%APPDATA%/** reads every file there",
                "file:C:/Users/Pat/** reads every file there",
                "file:~/.*/** reads every file there",
            ]
        );
        // Folded: a home folder outside C:/Users.
        let e = PathEnv {
            home: PathBuf::from("D:\\home\\Pat"),
            appdata: PathBuf::from("D:\\home\\Pat\\AppData\\Roaming"),
            local_appdata: PathBuf::from("D:\\home\\Pat\\AppData\\Local"),
            temp: PathBuf::from("D:\\home\\Pat\\AppData\\Local\\Temp"),
        };
        let p = perms(&[("file", &["D:/home/Pat/**"])]).unwrap();
        assert_eq!(blocks_in(&p, &e), vec![("file:D:/home/Pat/**".to_string(), "reads every file there")]);
    }

    #[test]
    fn items_word_every_permission() {
        let got: Vec<(String, String, bool)> =
            every().items(&env()).into_iter().map(|i| (i.id, i.text, i.risky)).collect();
        let want: Vec<(String, String, bool)> = [
            ("read:window", "See the active window's title and app", false),
            ("read:media", "See what's playing", false),
            ("read:network", "See your connection and Wi-Fi name", true),
            ("read:wifi", "See Wi-Fi network names (they show where this PC is)", true),
            ("read:bluetooth", "See your Bluetooth device names", true),
            ("read:apps", "See every installed app", true),
            ("control:audio", "Change volume and the output device", false),
            ("control:media", "Play, pause and skip tracks", false),
            ("control:workspaces", "Switch workspaces", false),
            ("control:microphone", "Mute or unmute the microphone", true),
            ("control:bluetooth", "Turn Bluetooth off and remove devices", true),
            ("control:wifi", "Connect to or leave Wi-Fi networks", true),
            ("control:apps", "Start any app in the Start menu", true),
            ("control:power", "Lock or sleep this PC and change its power mode", true),
            ("control:session", "Restart, shut down or sign out", true),
            (
                "net:api.example.com",
                "Connect to api.example.com. It can send your audio device names and microphone use there.",
                true,
            ),
            ("file:~/notes.txt", "Read ~/notes.txt", true),
            ("exec:[\"tasklist\",\"/fo\",\"csv\"]", "Run tasklist /fo csv", true),
            ("exec:C:/Users/Pat/tools/x.exe", "Run ~/tools/x.exe with any arguments", true),
            ("exec:cmd", "Run cmd with any arguments", true),
            ("overlay", "Cover the whole screen", true),
            ("popups:my-panel", "Open the my-panel popup", true),
        ]
        .iter()
        .map(|(i, t, r)| (i.to_string(), t.to_string(), *r))
        .collect();
        assert_eq!(got, want);
        // Every service read and control accept has its own words.
        for need in
            READ_SERVICES.iter().map(|s| Need::Read(*s)).chain(CONTROL_SERVICES.iter().map(|s| Need::Control(*s)))
        {
            let i = item(need.to_string(), &env());
            assert_ne!(i.text, i.id);
        }
        // A program's words are quoted where leaving the quotes out would change them.
        let p = fixed(&["C:/Users/Pat/my tools/x.exe", "a b", "", "say \"hi\"", "/c"]);
        assert_eq!(p.items(&env())[0].text, r#"Run "~/my tools/x.exe" "a b" "" "say \"hi\"" /c"#);
    }

    #[test]
    fn risky_items_are_these() {
        // Kept by hand: `RISKY` in rsb-showcase/tools/build.js must match.
        let risky = |id: &str| {
            let (kind, rest) = id.split_once(':').unwrap_or((id, ""));
            matches!(kind, "exec" | "file" | "net" | "overlay" | "popups")
                || kind == "control" && ["apps", "power", "session", "bluetooth", "microphone", "wifi"].contains(&rest)
                || kind == "read" && ["apps", "bluetooth", "wifi", "network"].contains(&rest)
        };
        let items = every().items(&env());
        assert_eq!(items.len(), 22);
        for i in items {
            assert_eq!(i.risky, risky(&i.id), "{}", i.id);
        }
    }
}
